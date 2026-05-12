//! `rpow2-farm` library crate.
//!
//! All the actual logic lives here so it can be exercised from
//! integration tests in `tests/` and (later) benchmarks. The binary
//! at `src/main.rs` is just a thin CLI shell that calls into this lib.

pub mod account;
pub mod api;
pub mod auth;
pub mod config;
pub mod dashboard;
pub mod email;
pub mod error;
pub mod miner;
pub mod notifications;
pub mod orchestrator;
pub mod panel;
pub mod pool;
pub mod throttle;
