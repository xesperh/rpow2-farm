//! Single Gmail mailbox with `+`-style plus-aliases.
//!
//! `you+anything@gmail.com` lands in `you@gmail.com`. The bot generates
//! a random alias per account and reads from one inbox, filtering by
//! the To header.
//!
//! WARNING (already shouted at you in the config comments): Gmail
//! canonicalises the address to `you@gmail.com` for many purposes, and
//! lots of services strip `+aliases` server-side and detect the
//! duplicate. rpow2 may or may not do this. Test with 5 accounts first.

use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use rand::distributions::{Alphanumeric, DistString};
use tracing::info;

use crate::config::GmailAliasConfig;
use crate::email::{imap_common, EmailHandle, EmailProvider};
use crate::error::{FarmError, FarmResult};

pub struct GmailAliasProvider {
    cfg: GmailAliasConfig,
}

impl GmailAliasProvider {
    pub fn new(cfg: GmailAliasConfig) -> Self {
        Self { cfg }
    }

    fn imap_cfg(&self) -> imap_common::ImapConfig {
        imap_common::ImapConfig {
            host: self.cfg.imap_host.clone(),
            port: self.cfg.imap_port,
            username: self.cfg.imap_username.clone(),
            password: self.cfg.imap_password.clone(),
            mailbox: self.cfg.mailbox.clone(),
            poll_interval: Duration::from_millis(self.cfg.poll_interval_ms),
        }
    }

    /// Insert `+tag` between local-part and `@`.
    fn build_alias(base: &str, tag: &str) -> FarmResult<String> {
        let (local, domain) = base.split_once('@').ok_or_else(|| {
            FarmError::Config(format!("base_email '{base}' is not a valid address"))
        })?;
        Ok(format!("{local}+{tag}@{domain}"))
    }

    fn random_tag() -> String {
        let raw = Alphanumeric.sample_string(&mut rand::thread_rng(), 12);
        raw.to_lowercase()
    }
}

#[async_trait]
impl EmailProvider for GmailAliasProvider {
    fn name(&self) -> &'static str {
        "gmail_alias"
    }

    async fn allocate_email(&self) -> FarmResult<EmailHandle> {
        let tag = Self::random_tag();
        let address = Self::build_alias(&self.cfg.base_email, &tag)?;
        info!(provider = "gmail_alias", %address, "allocated email");
        Ok(EmailHandle {
            address,
            secret: None,
            mailbox_id: None,
            allocated_at: Utc::now(),
        })
    }

    async fn wait_for_verify_link(
        &self,
        handle: &EmailHandle,
        timeout: Duration,
    ) -> FarmResult<String> {
        let cfg = self.imap_cfg();
        imap_common::wait_for_link(&cfg, handle, timeout).await
    }

    async fn health_check(&self) -> FarmResult<()> {
        let cfg = self.imap_cfg();
        imap_common::health_check(&cfg).await
    }

    async fn drain_inbox(&self, handle: &EmailHandle) -> FarmResult<()> {
        let cfg = self.imap_cfg();
        imap_common::mark_existing_seen(&cfg, &handle.address).await
    }
}
