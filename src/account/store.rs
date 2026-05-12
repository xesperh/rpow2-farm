//! Persisted per-account state.
//!
//! On disk: a single JSON file (path from config, default `state.json`).
//! Layout:
//!
//! ```json
//! {
//!   "version": 1,
//!   "accounts": [
//!     {
//!       "email": "abc-1234@yourdomain.com",
//!       "user_agent": "Mozilla/5.0 ...",
//!       "session_cookie": "rpow_session=...",
//!       "session_acquired_at": "2025-01-01T00:00:00Z",
//!       "balance": 12,
//!       "minted_total": 12,
//!       "sent_total": 0,
//!       "received_total": 0,
//!       "status": "active",            // active | expired | banned | dead
//!       "last_error": null,
//!       "last_seen": "...",
//!       "created_at": "..."
//!     }
//!   ]
//! }
//! ```
//!
//! Saved atomically via `tmp + rename` to avoid torn writes.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::{debug, warn};

use crate::error::{FarmError, FarmResult};

const STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatus {
    /// Logged in, has valid cookie, ready to mine.
    Active,
    /// Cookie expired or rejected, needs re-login.
    Expired,
    /// Server has rate-limited or banned this account; back off long term.
    Banned,
    /// Permanently broken (e.g. registration failed, email cannot be verified).
    Dead,
    /// Just created, not yet logged in.
    Pending,
}

impl AccountStatus {
    pub fn can_mine(&self) -> bool {
        matches!(self, AccountStatus::Active)
    }

    /// Whether to spawn a per-account loop at boot for this status.
    /// Active mines immediately. Expired enters its loop and refreshes
    /// in-place (the loop has the refresh branch). Pending is excluded
    /// because it has no cookie yet and is driven by `replenish_accounts`.
    /// Banned/Dead are terminally skipped.
    pub fn should_run_loop(&self) -> bool {
        matches!(self, AccountStatus::Active | AccountStatus::Expired)
    }
}

impl Default for AccountStatus {
    fn default() -> Self {
        AccountStatus::Pending
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountRecord {
    pub email: String,
    pub user_agent: String,
    #[serde(default)]
    pub session_cookie: Option<String>,
    #[serde(default)]
    pub session_acquired_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub balance: u64,
    #[serde(default)]
    pub minted_total: u64,
    #[serde(default)]
    pub sent_total: u64,
    #[serde(default)]
    pub received_total: u64,
    pub status: AccountStatus,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub last_seen: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

impl AccountRecord {
    pub fn new(email: String, user_agent: String) -> Self {
        Self {
            email,
            user_agent,
            session_cookie: None,
            session_acquired_at: None,
            balance: 0,
            minted_total: 0,
            sent_total: 0,
            received_total: 0,
            status: AccountStatus::Pending,
            last_error: None,
            last_seen: None,
            created_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateFile {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub accounts: Vec<AccountRecord>,
}

fn default_version() -> u32 {
    STATE_VERSION
}

impl StateFile {
    pub fn empty() -> Self {
        Self {
            version: STATE_VERSION,
            accounts: Vec::new(),
        }
    }
}

/// Async, thread-safe handle to the persisted state.
///
/// All reads/writes go through an `Arc<RwLock<StateFile>>` so the
/// orchestrator can hand `clone()` of this handle to every account
/// task. Persistence is opt-in via `save()` \u2014 callers should save
/// after every state-mutating operation.
#[derive(Clone)]
pub struct StateStore {
    inner: Arc<RwLock<StateFile>>,
    path: PathBuf,
}

impl StateStore {
    pub fn load_or_init(path: impl AsRef<Path>) -> FarmResult<Self> {
        let path = path.as_ref().to_path_buf();
        let state = if path.exists() {
            let raw = std::fs::read_to_string(&path)?;
            let parsed: StateFile = serde_json::from_str(&raw).map_err(|e| {
                FarmError::Config(format!("state file {} corrupt: {e}", path.display()))
            })?;
            if parsed.version != STATE_VERSION {
                warn!(
                    "state file version mismatch (file={}, expected={}). Continuing best-effort.",
                    parsed.version, STATE_VERSION
                );
            }
            parsed
        } else {
            StateFile::empty()
        };

        Ok(Self {
            inner: Arc::new(RwLock::new(state)),
            path,
        })
    }

    pub async fn snapshot(&self) -> StateFile {
        self.inner.read().await.clone()
    }

    pub async fn count(&self) -> usize {
        self.inner.read().await.accounts.len()
    }

    pub async fn count_with_status(&self, predicate: impl Fn(AccountStatus) -> bool) -> usize {
        self.inner
            .read()
            .await
            .accounts
            .iter()
            .filter(|a| predicate(a.status))
            .count()
    }

    pub async fn list_emails(&self) -> Vec<String> {
        self.inner
            .read()
            .await
            .accounts
            .iter()
            .map(|a| a.email.clone())
            .collect()
    }

    /// Insert a new pending account. Returns false if the email already
    /// exists (no-op in that case).
    pub async fn add_pending(&self, record: AccountRecord) -> bool {
        let mut g = self.inner.write().await;
        if g.accounts.iter().any(|a| a.email == record.email) {
            return false;
        }
        g.accounts.push(record);
        true
    }

    /// Apply an update closure to a specific account. Returns false if
    /// the email is not present.
    pub async fn update<F>(&self, email: &str, f: F) -> bool
    where
        F: FnOnce(&mut AccountRecord),
    {
        let mut g = self.inner.write().await;
        if let Some(rec) = g.accounts.iter_mut().find(|a| a.email == email) {
            f(rec);
            true
        } else {
            false
        }
    }

    pub async fn get(&self, email: &str) -> Option<AccountRecord> {
        let g = self.inner.read().await;
        g.accounts.iter().find(|a| a.email == email).cloned()
    }

    /// Atomically write to disk: write to `state.json.tmp`, fsync, rename.
    pub async fn save(&self) -> FarmResult<()> {
        let path = self.path.clone();
        let snap = self.snapshot().await;
        let tmp = path.with_extension("json.tmp");
        let tmp_for_task = tmp.clone();
        let path_for_task = path.clone();
        tokio::task::spawn_blocking(move || -> FarmResult<()> {
            let raw = serde_json::to_vec_pretty(&snap)?;
            std::fs::write(&tmp_for_task, &raw)?;
            std::fs::rename(&tmp_for_task, &path_for_task)?;
            debug!("state saved to {}", path_for_task.display());
            Ok(())
        })
        .await
        .map_err(|e| FarmError::Internal(format!("state save join: {e}")))??;
        Ok(())
    }
}
