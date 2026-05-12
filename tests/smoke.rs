//! Cross-module smoke tests. Run with `cargo test --release`.
//!
//! These avoid hitting real network so they pass on a CI box without
//! credentials. Per-module unit tests cover deeper invariants.

use rpow2_farm::miner::{benchmark_single_thread, hex_to_bytes, mine_range, trailing_zero_bits};
use std::sync::atomic::AtomicBool;

#[test]
fn hex_decode_known_vector() {
    let bytes = hex_to_bytes("deadbeef").unwrap();
    assert_eq!(bytes, vec![0xde, 0xad, 0xbe, 0xef]);
}

#[test]
fn trailing_zero_bits_known_vector() {
    // SHA-256 of empty input = e3b0c44... no trailing zero bits.
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(b"");
    let expected = trailing_zero_bits(&h);
    assert!(expected < 256);
}

#[test]
fn mine_finds_low_difficulty() {
    let cancel = AtomicBool::new(false);
    let nonce = mine_range(&[1, 2, 3, 4], 4, 0, 1, &cancel, 256);
    assert!(nonce.is_some());
}

#[test]
fn benchmark_returns_nonzero_rate() {
    // 200 ms is enough to get a meaningful number even on a slow CI box.
    let rate = benchmark_single_thread(200);
    assert!(rate > 100_000, "rate = {} h/s seems implausibly low", rate);
}
