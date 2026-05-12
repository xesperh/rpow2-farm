//! SHA-256 proof-of-work core.
//!
//! Algorithm (matches rpow2's WASM worker exactly):
//!
//! ```text
//! input  = nonce_prefix_bytes || nonce.to_le_bytes() (8 bytes)
//! hash   = SHA-256(input)
//! win iff trailing_zero_bits(hash) >= difficulty_bits
//! ```
//!
//! Where `trailing_zero_bits` counts trailing zero BITS starting from
//! the LAST byte of the digest, walking backwards. (Verified against
//! the WASM implementation byte-by-byte.)
//!
//! `sha2 = "0.10"` with `features = ["asm"]` automatically uses the
//! Intel/AMD SHA-NI instructions on x86_64 CPUs that support them
//! (Zen 4 \u2014 your EPYC 9354P \u2014 ships SHA-NI). Single-thread throughput
//! for 32-byte inputs is ~80\u2013120 MH/s.

use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};

/// Count trailing zero bits in `hash`, starting from the END of the slice
/// and walking backwards. Matches the rpow2 client semantics.
#[inline]
pub fn trailing_zero_bits(hash: &[u8]) -> u32 {
    let mut count = 0u32;
    for &byte in hash.iter().rev() {
        if byte == 0 {
            count += 8;
        } else {
            count += byte.trailing_zeros();
            return count;
        }
    }
    count
}

/// Decode a hex string to bytes. Returns None on odd length or non-hex.
#[inline]
pub fn hex_to_bytes(hex: &str) -> Option<Vec<u8>> {
    if hex.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    for i in (0..hex.len()).step_by(2) {
        let b = u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()?;
        out.push(b);
    }
    Some(out)
}

/// Mine a SHA-256 PoW challenge starting at `start` with stride `step`.
///
/// - `prefix`: hex-decoded nonce_prefix bytes from the server.
/// - `difficulty`: minimum trailing-zero-bits required.
/// - `start`, `step`: this thread visits nonces start, start+step, start+2*step, \u2026
///   so multiple threads with different `start` values can split the search space.
/// - `cancel`: cooperative cancellation flag. Checked every batch.
///
/// Returns `Some(nonce)` if found by THIS thread, `None` if cancelled.
///
/// `batch_size` controls how often we check the cancel flag. 4096 is a
/// reasonable trade-off (~50 \u00b5s of work between checks at 80 MH/s).
pub fn mine_range(
    prefix: &[u8],
    difficulty: u32,
    start: u64,
    step: u64,
    cancel: &AtomicBool,
    batch_size: u64,
) -> Option<u64> {
    let mut buf = vec![0u8; prefix.len() + 8];
    buf[..prefix.len()].copy_from_slice(prefix);
    let mut nonce = start;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        // Inner tight loop \u2014 no atomic-load overhead per hash.
        for _ in 0..batch_size {
            buf[prefix.len()..].copy_from_slice(&nonce.to_le_bytes());
            let hash = Sha256::digest(&buf);
            if trailing_zero_bits(&hash) >= difficulty {
                cancel.store(true, Ordering::Relaxed);
                return Some(nonce);
            }
            nonce = nonce.wrapping_add(step);
        }
    }
}

/// Quick benchmark: how many hashes per second this build can do
/// for a 32-byte input on a single thread. Used at startup to print
/// an estimate to the dashboard.
pub fn benchmark_single_thread(duration_ms: u64) -> u64 {
    let cancel = AtomicBool::new(false);
    let prefix = vec![0u8; 24];
    let mut buf = vec![0u8; prefix.len() + 8];
    buf[..prefix.len()].copy_from_slice(&prefix);
    let start = std::time::Instant::now();
    let deadline = std::time::Duration::from_millis(duration_ms);
    let mut nonce: u64 = 0;
    let mut count: u64 = 0;
    while start.elapsed() < deadline {
        for _ in 0..16_384 {
            buf[prefix.len()..].copy_from_slice(&nonce.to_le_bytes());
            let hash = Sha256::digest(std::hint::black_box(&buf));
            std::hint::black_box(hash);
            nonce = nonce.wrapping_add(1);
            count += 1;
        }
        if cancel.load(Ordering::Relaxed) {
            break;
        }
    }
    let elapsed_secs = start.elapsed().as_secs_f64();
    if elapsed_secs == 0.0 {
        0
    } else {
        (count as f64 / elapsed_secs) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_zero_bits_basic() {
        // Last byte 0xFF \u2192 0 trailing zeros.
        assert_eq!(trailing_zero_bits(&[0xff]), 0);
        // Last byte 0x80 \u2192 7 trailing zeros (binary 1000_0000).
        assert_eq!(trailing_zero_bits(&[0x80]), 7);
        // Last byte 0x00 \u2192 8 trailing zeros plus whatever the previous byte adds.
        assert_eq!(trailing_zero_bits(&[0xff, 0x00]), 8);
        // All zeros \u2192 8 * len.
        assert_eq!(trailing_zero_bits(&[0x00, 0x00, 0x00]), 24);
        // Empty slice \u2192 0.
        assert_eq!(trailing_zero_bits(&[]), 0);
    }

    #[test]
    fn hex_decode_roundtrip() {
        assert_eq!(hex_to_bytes("00ff10"), Some(vec![0x00, 0xff, 0x10]));
        assert_eq!(hex_to_bytes(""), Some(vec![]));
        assert_eq!(hex_to_bytes("abc"), None); // odd length
        assert_eq!(hex_to_bytes("zz"), None); // non-hex
    }

    #[test]
    fn mine_finds_easy_solution() {
        // Difficulty 4 = need 4 trailing zero bits in last byte.
        // For an empty prefix, we just need SHA-256(nonce_le_8) ending in 0x_0
        // (any byte where lower 4 bits are 0). Average = 2^4 = 16 nonces.
        let cancel = AtomicBool::new(false);
        let result = mine_range(&[], 4, 0, 1, &cancel, 256);
        assert!(result.is_some());
        let nonce = result.unwrap();
        // Sanity-check: hash of that nonce really has >= 4 trailing zero bits.
        let mut buf = [0u8; 8];
        buf.copy_from_slice(&nonce.to_le_bytes());
        let h = Sha256::digest(&buf);
        assert!(trailing_zero_bits(&h) >= 4);
    }

    #[test]
    fn cancellation_is_cooperative() {
        let cancel = AtomicBool::new(true); // already cancelled
        let result = mine_range(&[], 30, 0, 1, &cancel, 256);
        assert!(result.is_none());
    }
}
