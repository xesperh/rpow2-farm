//! SHA-256 mining engine.
//!
//! - [`pow`]: pure hashing core (PoW algorithm + benchmark).
//! - [`scheduler`]: shared mining pool that coordinates N OS threads
//!   solving one challenge at a time on behalf of any account.

pub mod pow;
pub mod scheduler;

pub use pow::{benchmark_single_thread, hex_to_bytes, mine_range, trailing_zero_bits};
pub use scheduler::{spawn_mining_pool, MiningHandle, MiningJob, MiningOutcome};
