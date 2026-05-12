//! Inter-task communication bus for the dashboard.
//!
//! Every per-account mining task and the orchestrator publish events
//! to this channel; the dashboard task is the single consumer. We use
//! `tokio::sync::broadcast` so that:
//! - Multiple senders are cheap (Sender is Clone).
//! - If the dashboard is disabled (headless mode), publishing is still
//!   a no-op rather than a panic.
//! - We can later add additional subscribers (e.g. metrics exporter)
//!   without changing publishers.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use tokio::sync::broadcast;

use crate::account::AccountStatus;

#[derive(Debug, Clone)]
pub enum DashEvent {
    /// An account's lifecycle state changed.
    AccountStateChanged {
        email: String,
        status: AccountStatus,
        balance: u64,
        minted_total: u64,
        last_error: Option<String>,
        timestamp: DateTime<Utc>,
    },
    /// A successful mint just completed.
    MintCompleted {
        email: String,
        nonce: u64,
        difficulty_bits: u32,
        elapsed_ms: u128,
        balance_after: u64,
        minted_total: u64,
        timestamp: DateTime<Utc>,
    },
    /// Auto-pool transferred tokens to the master wallet.
    Pooled {
        email: String,
        amount: u64,
        master_email: String,
        timestamp: DateTime<Utc>,
    },
    /// A new challenge was fetched from rpow2 \u2014 surfaces current
    /// server-side difficulty so we can detect drops and log over time.
    DifficultyObserved {
        difficulty_bits: u32,
        email: String,
        timestamp: DateTime<Utc>,
    },
    /// Aggregate stats updated.
    Aggregate {
        active_accounts: usize,
        pending_accounts: usize,
        expired_accounts: usize,
        dead_accounts: usize,
        total_mints: u64,
        total_balance: u64,
        timestamp: DateTime<Utc>,
    },
    /// Plain log line (info/warn/error).
    Log {
        level: LogLevel,
        message: String,
        timestamp: DateTime<Utc>,
    },
}

#[derive(Debug, Clone, Copy)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

#[derive(Clone)]
pub struct DashBus {
    /// `None` when the dashboard is disabled \u2014 sends become no-ops.
    sender: Option<broadcast::Sender<DashEvent>>,
    /// Optional in-memory ring buffer of recent log lines.
    /// The dashboard renders the last N entries.
    log_buffer: Arc<Mutex<Vec<DashEvent>>>,
    log_capacity: usize,
}

impl DashBus {
    /// Build a working bus with a backing broadcast channel of `capacity`.
    pub fn new(capacity: usize) -> (Self, broadcast::Receiver<DashEvent>) {
        let (tx, rx) = broadcast::channel(capacity);
        (
            Self {
                sender: Some(tx),
                log_buffer: Arc::new(Mutex::new(Vec::with_capacity(200))),
                log_capacity: 200,
            },
            rx,
        )
    }

    /// Build a no-op bus for headless mode.
    pub fn disabled() -> Self {
        Self {
            sender: None,
            log_buffer: Arc::new(Mutex::new(Vec::new())),
            log_capacity: 0,
        }
    }

    pub fn send(&self, event: DashEvent) {
        // Update log buffer for UI scrollback.
        if matches!(event, DashEvent::Log { .. }) && self.log_capacity > 0 {
            let mut buf = self.log_buffer.lock();
            if buf.len() >= self.log_capacity {
                buf.remove(0);
            }
            buf.push(event.clone());
        }
        if let Some(tx) = &self.sender {
            // No subscribers \u2192 SendError ignored.
            let _ = tx.send(event);
        }
    }

    pub fn subscribe(&self) -> Option<broadcast::Receiver<DashEvent>> {
        self.sender.as_ref().map(|s| s.subscribe())
    }

    pub fn snapshot_logs(&self) -> Vec<DashEvent> {
        self.log_buffer.lock().clone()
    }

    pub fn log_info(&self, msg: impl Into<String>) {
        self.send(DashEvent::Log {
            level: LogLevel::Info,
            message: msg.into(),
            timestamp: Utc::now(),
        });
    }

    pub fn log_warn(&self, msg: impl Into<String>) {
        self.send(DashEvent::Log {
            level: LogLevel::Warn,
            message: msg.into(),
            timestamp: Utc::now(),
        });
    }

    pub fn log_error(&self, msg: impl Into<String>) {
        self.send(DashEvent::Log {
            level: LogLevel::Error,
            message: msg.into(),
            timestamp: Utc::now(),
        });
    }
}
