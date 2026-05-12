//! Pluggable email backends for receiving rpow2 magic-link emails.
//!
//! Three implementations live in submodules:
//! - [`catchall_imap`]: own a domain, forward catch-all to a Gmail you
//!   already have, fetch via IMAP. Most reliable.
//! - [`tempmail`]: disposable mailbox via mail.tm REST API. Zero-setup
//!   but rpow2 may block disposable domains.
//! - [`gmail_alias`]: single Gmail with `+` plus-alias (`you+acc1@gmail.com`).
//!   Risky \u2014 rpow2 might canonicalise away the alias and detect duplicates.
//!
//! All implement the [`EmailProvider`] trait, so the orchestrator only
//! cares about: "give me an email address" and "wait for the verify link".

use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::config::{EmailConfig, EmailProviderKind};
use crate::error::{FarmError, FarmResult};

pub mod catchall_imap;
pub mod gmail_alias;
pub mod health_monitor;
pub mod imap_common;
pub mod tempmail;

/// Identifies a single allocated mailbox.
///
/// Different providers attach different metadata:
/// - tempmail: the `secret` field stores the JWT token for the mailbox.
/// - imap-based: `secret` is unused; we filter by the To header.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailHandle {
    pub address: String,
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default)]
    pub mailbox_id: Option<String>,
    pub allocated_at: chrono::DateTime<chrono::Utc>,
}

/// Trait every email backend implements.
///
/// `Send + Sync` so a single provider instance can be shared across
/// account tasks via `Arc`.
#[async_trait]
pub trait EmailProvider: Send + Sync {
    /// Allocate a new mailbox / email address that will receive rpow2's
    /// verify email. Address must be unique across the active session.
    async fn allocate_email(&self) -> FarmResult<EmailHandle>;

    /// Block (with internal polling + timeout) until a message arrives
    /// at `handle` containing a verify link. Returns the absolute URL.
    async fn wait_for_verify_link(
        &self,
        handle: &EmailHandle,
        timeout: Duration,
    ) -> FarmResult<String>;

    /// Best-effort cleanup: delete the mailbox / mark messages read.
    /// Called after successful verification so the inbox stays tidy.
    /// Implementations may be no-ops (e.g. for plus-aliases).
    async fn release(&self, handle: &EmailHandle) -> FarmResult<()> {
        let _ = handle;
        Ok(())
    }

    /// Mark all currently-unseen messages addressed to this handle's
    /// recipient as Seen, WITHOUT consuming them. Called BEFORE
    /// requesting a new magic link so we don't pick up a stale (now-
    /// invalidated) verify link from a previous registration / refresh
    /// attempt — rpow2 invalidates all prior magic links the moment a
    /// new one is requested, and IMAP would otherwise return the older
    /// (already-invalidated) link first. Default impl is a no-op.
    async fn drain_inbox(&self, handle: &EmailHandle) -> FarmResult<()> {
        let _ = handle;
        Ok(())
    }

    /// Lightweight liveness probe. Returns Ok if the backend can
    /// authenticate and reach its inbox. Default impl is a no-op
    /// (suitable for tempmail which has nothing stateful to verify).
    /// IMAP-based providers override this to do a real
    /// connect+login+select.
    ///
    /// Used by the periodic health monitor (`health_monitor.rs`) to
    /// surface revoked App Passwords / expired tokens before they
    /// silently break every refresh attempt.
    async fn health_check(&self) -> FarmResult<()> {
        Ok(())
    }

    /// Human-readable name for logs.
    fn name(&self) -> &'static str;
}

/// Construct the backend chosen via config.
pub fn build_provider(
    cfg: &EmailConfig,
) -> FarmResult<Box<dyn EmailProvider + Send + Sync>> {
    match cfg.provider {
        EmailProviderKind::CatchallImap => {
            let inner = cfg
                .catchall_imap
                .clone()
                .ok_or_else(|| FarmError::Config("missing [email.catchall_imap]".into()))?;
            Ok(Box::new(catchall_imap::CatchallImapProvider::new(inner)))
        }
        EmailProviderKind::Tempmail => {
            let inner = cfg
                .tempmail
                .clone()
                .ok_or_else(|| FarmError::Config("missing [email.tempmail]".into()))?;
            Ok(Box::new(tempmail::TempmailProvider::new(inner)))
        }
        EmailProviderKind::GmailAlias => {
            let inner = cfg
                .gmail_alias
                .clone()
                .ok_or_else(|| FarmError::Config("missing [email.gmail_alias]".into()))?;
            Ok(Box::new(gmail_alias::GmailAliasProvider::new(inner)))
        }
    }
}

/// Regex used by all backends to extract the verify URL from email body.
///
/// The link format observed in rpow2 emails is:
/// `https://api.rpow2.com/auth/verify?token=<base64url>`
pub fn extract_verify_url(body: &str) -> Option<String> {
    use once_cell::sync::Lazy;
    use regex::Regex;
    static RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r#"https?://[^\s"'<>]+/auth/verify\?token=[A-Za-z0-9_\-]+"#).unwrap()
    });
    RE.find(body).map(|m| m.as_str().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_verify_url_plain() {
        let body = "Click https://api.rpow2.com/auth/verify?token=abc-_1230 to confirm.";
        assert_eq!(
            extract_verify_url(body).as_deref(),
            Some("https://api.rpow2.com/auth/verify?token=abc-_1230")
        );
    }

    #[test]
    fn extracts_verify_url_html() {
        let body = r#"<a href="https://api.rpow2.com/auth/verify?token=4IEOqrr1-F_R0eLT">verify</a>"#;
        assert_eq!(
            extract_verify_url(body).as_deref(),
            Some("https://api.rpow2.com/auth/verify?token=4IEOqrr1-F_R0eLT")
        );
    }

    #[test]
    fn rejects_non_verify_link() {
        let body = "https://rpow2.com/some-other-page";
        assert!(extract_verify_url(body).is_none());
    }
}
