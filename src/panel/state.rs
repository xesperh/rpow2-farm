//! In-memory state for the HTTP monitoring panel.
//!
//! Mirrors what the TUI dashboard tracks but exposed via plain JSON so it
//! can be polled from a browser. Updated synchronously inside the panel's
//! single ingest task; protected by `RwLock` because read handlers run on
//! tokio worker threads.

use std::collections::{BTreeMap, VecDeque};

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::account::AccountStatus;
use crate::api::types::format_rpow;
use crate::dashboard::events::{DashEvent, LogLevel};

const RECENT_MINTS_CAP: usize = 500;
const RECENT_LOG_CAP: usize = 1000;
const RECENT_ERRORS_CAP: usize = 200;

#[derive(Default, Debug, Clone)]
pub struct AccountRow {
    pub email: String,
    pub status: AccountStatus,
    pub balance: u64,       // base units
    pub minted_total: u64,  // base units
    pub last_mint_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LogLine {
    pub timestamp: DateTime<Utc>,
    pub level: LogLevel,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct ErrorEntry {
    pub timestamp: DateTime<Utc>,
    pub email: String,
    pub message: String,
}

pub struct PanelState {
    target_accounts: usize,
    started_at: DateTime<Utc>,
    accounts: BTreeMap<String, AccountRow>,
    recent_mints_full: VecDeque<RichMint>,
    recent_log: VecDeque<LogLine>,
    recent_errors: VecDeque<ErrorEntry>,
    current_difficulty: Option<u32>,
    last_difficulty_change_at: Option<DateTime<Utc>>,
    aggregate_total_mints: u64,
    aggregate_total_balance: u64,
    last_aggregate_at: Option<DateTime<Utc>>,
    overload_count_24h: u64,
    overload_last_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
struct RichMint {
    timestamp: DateTime<Utc>,
    email: String,
    nonce: u64,
    difficulty_bits: u32,
    elapsed_ms: u128,
    balance_after: u64,
    minted_total: u64,
}

impl PanelState {
    pub fn new(target_accounts: usize) -> Self {
        Self {
            target_accounts,
            started_at: Utc::now(),
            accounts: BTreeMap::new(),
            recent_mints_full: VecDeque::with_capacity(RECENT_MINTS_CAP),
            recent_log: VecDeque::with_capacity(RECENT_LOG_CAP),
            recent_errors: VecDeque::with_capacity(RECENT_ERRORS_CAP),
            current_difficulty: None,
            last_difficulty_change_at: None,
            aggregate_total_mints: 0,
            aggregate_total_balance: 0,
            last_aggregate_at: None,
            overload_count_24h: 0,
            overload_last_at: None,
        }
    }

    pub fn ingest(&mut self, ev: &DashEvent) {
        match ev {
            DashEvent::AccountStateChanged {
                email,
                status,
                balance,
                minted_total,
                last_error,
                timestamp,
            } => {
                let row = self.accounts.entry(email.clone()).or_insert_with(|| AccountRow {
                    email: email.clone(),
                    ..Default::default()
                });
                row.status = *status;
                row.balance = *balance;
                row.minted_total = *minted_total;
                row.last_error = last_error.clone();
                if last_error.is_some() {
                    self.recent_errors.push_back(ErrorEntry {
                        timestamp: *timestamp,
                        email: email.clone(),
                        message: last_error.clone().unwrap_or_default(),
                    });
                    while self.recent_errors.len() > RECENT_ERRORS_CAP {
                        self.recent_errors.pop_front();
                    }
                }
            }
            DashEvent::MintCompleted {
                email,
                nonce,
                difficulty_bits,
                balance_after,
                minted_total,
                elapsed_ms,
                timestamp,
            } => {
                let row = self.accounts.entry(email.clone()).or_insert_with(|| AccountRow {
                    email: email.clone(),
                    ..Default::default()
                });
                row.balance = *balance_after;
                row.minted_total = *minted_total;
                row.last_mint_at = Some(*timestamp);
                row.last_error = None;
                self.recent_mints_full.push_back(RichMint {
                    timestamp: *timestamp,
                    email: email.clone(),
                    nonce: *nonce,
                    difficulty_bits: *difficulty_bits,
                    elapsed_ms: *elapsed_ms,
                    balance_after: *balance_after,
                    minted_total: *minted_total,
                });
                while self.recent_mints_full.len() > RECENT_MINTS_CAP {
                    self.recent_mints_full.pop_front();
                }
            }
            DashEvent::Pooled {
                email,
                amount,
                ..
            } => {
                if let Some(row) = self.accounts.get_mut(email) {
                    row.balance = row.balance.saturating_sub(*amount);
                }
            }
            DashEvent::DifficultyObserved {
                difficulty_bits,
                timestamp,
                ..
            } => {
                if self.current_difficulty != Some(*difficulty_bits) {
                    self.current_difficulty = Some(*difficulty_bits);
                    self.last_difficulty_change_at = Some(*timestamp);
                }
            }
            DashEvent::Aggregate {
                total_mints,
                total_balance,
                ..
            } => {
                self.aggregate_total_mints = *total_mints;
                self.aggregate_total_balance = *total_balance;
                self.last_aggregate_at = Some(Utc::now());
            }
            DashEvent::Log { level, message, timestamp } => {
                self.recent_log.push_back(LogLine {
                    timestamp: *timestamp,
                    level: *level,
                    message: message.clone(),
                });
                while self.recent_log.len() > RECENT_LOG_CAP {
                    self.recent_log.pop_front();
                }
                // Cheap heuristic: count "503" / "overload" lines for surfacing.
                if message.contains("upstream overloaded")
                    || message.contains("503")
                    || message.contains("502")
                {
                    self.overload_count_24h = self.overload_count_24h.saturating_add(1);
                    self.overload_last_at = Some(*timestamp);
                }
            }
            _ => {}
        }
    }

    pub fn stats_snapshot(&self) -> StatsSnapshot {
        let now = Utc::now();
        let uptime_secs = (now - self.started_at).num_seconds().max(0) as u64;

        // Account status counts.
        let mut active = 0;
        let mut pending = 0;
        let mut expired = 0;
        let mut dead = 0;
        for row in self.accounts.values() {
            match row.status {
                AccountStatus::Active => active += 1,
                AccountStatus::Pending => pending += 1,
                AccountStatus::Expired => expired += 1,
                AccountStatus::Banned | AccountStatus::Dead => dead += 1,
            }
        }

        // Rolling stats over last 60 minutes.
        let cutoff_60 = now - chrono::Duration::seconds(3600);
        let cutoff_5 = now - chrono::Duration::seconds(300);
        let mut mints_60 = 0u64;
        let mut mints_5 = 0u64;
        let mut diff_sum = 0u64;
        let mut elapsed_sum = 0u128;
        for m in &self.recent_mints_full {
            if m.timestamp >= cutoff_60 {
                mints_60 += 1;
                diff_sum += m.difficulty_bits as u64;
                elapsed_sum += m.elapsed_ms;
            }
            if m.timestamp >= cutoff_5 {
                mints_5 += 1;
            }
        }
        let avg_difficulty = if mints_60 > 0 {
            diff_sum as f64 / mints_60 as f64
        } else {
            0.0
        };
        let avg_elapsed_ms = if mints_60 > 0 {
            elapsed_sum as f64 / mints_60 as f64
        } else {
            0.0
        };
        // est mints/sec * 2^avg_difficulty
        let est_hashrate_mhs = if mints_60 > 0 {
            (mints_60 as f64 / 3600.0) * 2f64.powf(avg_difficulty) / 1e6
        } else {
            0.0
        };
        // 24h projection from last 5 min (more responsive than 60 min).
        let est_daily_rpow = if mints_5 > 0 {
            // assume 1_000_000 base units = 0.001 RPOW per mint as observed
            (mints_5 as f64 / 300.0) * 86400.0 * 0.001
        } else {
            0.0
        };

        // overload count rolling 1h
        let overload_60 = self
            .recent_log
            .iter()
            .filter(|l| l.timestamp >= cutoff_60)
            .filter(|l| {
                l.message.contains("upstream overloaded")
                    || l.message.contains("503")
                    || l.message.contains("502")
            })
            .count();

        let last_mint_at = self
            .recent_mints_full
            .back()
            .map(|m| m.timestamp);

        StatsSnapshot {
            target_accounts: self.target_accounts,
            uptime_secs,
            farm_started_at: self.started_at,
            now,
            accounts: AccountCounts {
                active,
                pending,
                expired,
                dead,
                total: active + pending + expired + dead,
            },
            difficulty: DifficultyInfo {
                current_bits: self.current_difficulty,
                last_change_at: self.last_difficulty_change_at,
            },
            balances: BalanceInfo {
                total_minted_base_units: self.aggregate_total_mints,
                total_minted_rpow: format_rpow(self.aggregate_total_mints),
                total_balance_base_units: self.aggregate_total_balance,
                total_balance_rpow: format_rpow(self.aggregate_total_balance),
                last_aggregate_at: self.last_aggregate_at,
            },
            performance: PerformanceInfo {
                mints_last_5min: mints_5,
                mints_last_60min: mints_60,
                avg_difficulty,
                avg_elapsed_ms,
                est_hashrate_mhs,
                est_daily_rpow,
                last_mint_at,
            },
            api_health: ApiHealth {
                overload_events_60min: overload_60 as u64,
                last_overload_at: self.overload_last_at,
            },
        }
    }

    pub fn recent_mints(&self, n: usize) -> Vec<MintEntryJson> {
        self.recent_mints_full
            .iter()
            .rev()
            .take(n)
            .map(|m| MintEntryJson {
                timestamp: m.timestamp,
                email: m.email.clone(),
                nonce: m.nonce,
                difficulty_bits: m.difficulty_bits,
                elapsed_ms: m.elapsed_ms as u64,
                balance_after_rpow: format_rpow(m.balance_after),
                minted_total_rpow: format_rpow(m.minted_total),
            })
            .collect()
    }

    pub fn recent_log(&self, n: usize) -> Vec<LogLineJson> {
        self.recent_log
            .iter()
            .rev()
            .take(n)
            .map(|l| LogLineJson {
                timestamp: l.timestamp,
                level: format!("{:?}", l.level),
                message: l.message.clone(),
            })
            .collect()
    }

    pub fn accounts_snapshot(&self) -> Vec<AccountRowJson> {
        self.accounts
            .values()
            .map(|r| AccountRowJson {
                email: r.email.clone(),
                status: format!("{:?}", r.status),
                balance_base_units: r.balance,
                balance_rpow: format_rpow(r.balance),
                minted_total_base_units: r.minted_total,
                minted_total_rpow: format_rpow(r.minted_total),
                last_mint_at: r.last_mint_at,
                last_error: r.last_error.clone(),
            })
            .collect()
    }
}

#[derive(Serialize, Debug, Clone)]
pub struct StatsSnapshot {
    pub target_accounts: usize,
    pub uptime_secs: u64,
    pub farm_started_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub accounts: AccountCounts,
    pub difficulty: DifficultyInfo,
    pub balances: BalanceInfo,
    pub performance: PerformanceInfo,
    pub api_health: ApiHealth,
}

#[derive(Serialize, Debug, Clone, Copy)]
pub struct AccountCounts {
    pub active: usize,
    pub pending: usize,
    pub expired: usize,
    pub dead: usize,
    pub total: usize,
}

#[derive(Serialize, Debug, Clone)]
pub struct DifficultyInfo {
    pub current_bits: Option<u32>,
    pub last_change_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, Debug, Clone)]
pub struct BalanceInfo {
    pub total_minted_base_units: u64,
    pub total_minted_rpow: String,
    pub total_balance_base_units: u64,
    pub total_balance_rpow: String,
    pub last_aggregate_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, Debug, Clone)]
pub struct PerformanceInfo {
    pub mints_last_5min: u64,
    pub mints_last_60min: u64,
    pub avg_difficulty: f64,
    pub avg_elapsed_ms: f64,
    pub est_hashrate_mhs: f64,
    pub est_daily_rpow: f64,
    pub last_mint_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, Debug, Clone)]
pub struct ApiHealth {
    pub overload_events_60min: u64,
    pub last_overload_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, Debug, Clone)]
pub struct MintEntryJson {
    pub timestamp: DateTime<Utc>,
    pub email: String,
    pub nonce: u64,
    pub difficulty_bits: u32,
    pub elapsed_ms: u64,
    pub balance_after_rpow: String,
    pub minted_total_rpow: String,
}

#[derive(Serialize, Debug, Clone)]
pub struct LogLineJson {
    pub timestamp: DateTime<Utc>,
    pub level: String,
    pub message: String,
}

#[derive(Serialize, Debug, Clone)]
pub struct AccountRowJson {
    pub email: String,
    pub status: String,
    pub balance_base_units: u64,
    pub balance_rpow: String,
    pub minted_total_base_units: u64,
    pub minted_total_rpow: String,
    pub last_mint_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}
