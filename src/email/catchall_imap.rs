//! Catch-all domain over IMAP.
//!
//! Setup walkthrough:
//! 1. Buy a cheap domain (e.g. `xn--mining42-spu.xyz`).
//! 2. Set MX records to Cloudflare Email Routing (free).
//! 3. In Cloudflare dashboard \u2192 Email \u2192 Email Routing \u2192 add a catch-all
//!    rule that forwards `*@yourdomain.com` to a Gmail you control.
//! 4. In that Gmail, enable IMAP and create an "App password" for the
//!    bot (Google account \u2192 Security \u2192 App passwords).
//! 5. Put the values in `[email.catchall_imap]` in `config.toml`.
//!
//! Address generation: random 16-char alphanumeric local-part to avoid
//! collisions and look natural-ish (`x4kqp82lf91vzndj@yourdomain.com`).

use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use rand::distributions::{Alphanumeric, DistString};
use tracing::info;

use crate::config::CatchallImapConfig;
use crate::email::{imap_common, EmailHandle, EmailProvider};
use crate::error::FarmResult;

pub struct CatchallImapProvider {
    cfg: CatchallImapConfig,
}

impl CatchallImapProvider {
    pub fn new(cfg: CatchallImapConfig) -> Self {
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

    fn random_local_part() -> String {
        // 16 chars of [a-z0-9] (force lowercase to look more natural).
        let raw = Alphanumeric.sample_string(&mut rand::thread_rng(), 16);
        raw.to_lowercase()
    }
}

#[async_trait]
impl EmailProvider for CatchallImapProvider {
    fn name(&self) -> &'static str {
        "catchall_imap"
    }

    async fn allocate_email(&self) -> FarmResult<EmailHandle> {
        let local = Self::random_local_part();
        let address = format!("{}@{}", local, self.cfg.domain);
        info!(provider = "catchall_imap", %address, "allocated email");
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
