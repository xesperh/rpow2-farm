//! Centralised error types for rpow2-farm.
//!
//! We use `thiserror` for typed errors at module boundaries and `anyhow`
//! at the binary entry-point. The orchestrator decides whether to retry
//! based on the variant.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum FarmError {
    #[error("config error: {0}")]
    Config(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("toml parse: {0}")]
    Toml(#[from] toml::de::Error),

    #[error("json: {0}")]
    Json(#[from] serde_json::Error),

    #[error("api error ({status}): {body}")]
    Api { status: u16, body: String },

    #[error("rate-limited (retry after ~{retry_after_ms} ms)")]
    RateLimited { retry_after_ms: u64 },

    #[error("unauthorized \u{2014} cookie expired or invalid")]
    Unauthorized,

    #[error("network error: {0}")]
    Network(#[from] reqwest::Error),

    #[error("email backend: {0}")]
    Email(String),

    #[error("imap: {0}")]
    Imap(String),

    #[error("auth flow: {0}")]
    Auth(String),

    #[error("verify-link expired or already used (server returned BAD_REQUEST)")]
    VerifyLinkExpired,

    #[error("timed-out waiting for verification email (over {0}s)")]
    EmailTimeout(u64),

    #[error("mining cancelled")]
    MiningCancelled,

    #[error("internal: {0}")]
    Internal(String),
}

impl FarmError {
    /// True if the error is likely transient and the caller should retry
    /// after backoff.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            FarmError::Network(_)
                | FarmError::RateLimited { .. }
                | FarmError::Imap(_)
                | FarmError::EmailTimeout(_)
        ) || matches!(self, FarmError::Api { status, .. } if *status >= 500)
    }

    /// True if the account is dead and should not retry without re-login.
    pub fn is_account_dead(&self) -> bool {
        matches!(self, FarmError::Unauthorized)
            || matches!(self, FarmError::Api { status: 401 | 403, .. })
    }

    /// True if the upstream is overloaded / behind a CDN throttle and the
    /// caller should back off aggressively to avoid making it worse.
    pub fn is_server_overloaded(&self) -> bool {
        matches!(self, FarmError::Api { status, .. } if *status == 503 || *status == 502 || *status == 504)
    }
}

pub type FarmResult<T> = Result<T, FarmError>;
