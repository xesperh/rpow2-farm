//! Per-account persisted state and lifecycle.

pub mod store;

pub use store::{AccountRecord, AccountStatus, StateFile, StateStore};
