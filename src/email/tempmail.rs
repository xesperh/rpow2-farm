//! Disposable mailbox via mail.tm REST API.
//!
//! mail.tm flow:
//! 1. `GET /domains` \u2192 list of currently-active disposable domains.
//! 2. `POST /accounts` `{address, password}` \u2192 create a mailbox. Returns
//!    `{id, address, ...}`.
//! 3. `POST /token` `{address, password}` \u2192 returns `{token: "JWT"}` used
//!    in subsequent requests as `Authorization: Bearer JWT`.
//! 4. `GET /messages?page=1` \u2192 returns `{ "hydra:member": [...] }` listing
//!    inbox. We poll this until our verify email arrives.
//! 5. `GET /messages/{id}` \u2192 full message with `text` + `html` + `from` etc.
//! 6. `DELETE /accounts/{id}` \u2192 cleanup (auth required).
//!
//! NOTE: mail.tm has a soft rate-limit (~8 req/s/IP). At >50 concurrent
//! registrations you'll hit it. Stagger your account allocations.

use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use rand::distributions::{Alphanumeric, DistString};
use serde::Deserialize;
use serde_json::json;
use tracing::{debug, info, warn};

use crate::config::TempmailConfig;
use crate::email::{extract_verify_url, EmailHandle, EmailProvider};
use crate::error::{FarmError, FarmResult};

pub struct TempmailProvider {
    cfg: TempmailConfig,
    http: reqwest::Client,
}

impl TempmailProvider {
    pub fn new(cfg: TempmailConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .expect("reqwest client build");
        Self { cfg, http }
    }

    async fn pick_domain(&self) -> FarmResult<String> {
        #[derive(Deserialize)]
        struct DomainItem {
            domain: String,
            #[serde(default, rename = "isActive")]
            is_active: bool,
        }
        #[derive(Deserialize)]
        struct DomainsResp {
            #[serde(rename = "hydra:member")]
            members: Vec<DomainItem>,
        }

        let url = format!("{}/domains", self.cfg.api_base);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| FarmError::Email(format!("mail.tm /domains: {e}")))?;
        if !resp.status().is_success() {
            return Err(FarmError::Email(format!(
                "mail.tm /domains status {}",
                resp.status()
            )));
        }
        let body: DomainsResp = resp
            .json()
            .await
            .map_err(|e| FarmError::Email(format!("mail.tm /domains json: {e}")))?;
        body.members
            .into_iter()
            .find(|d| d.is_active)
            .map(|d| d.domain)
            .ok_or_else(|| FarmError::Email("mail.tm has no active domains right now".into()))
    }

    async fn create_account(&self, address: &str, password: &str) -> FarmResult<String> {
        #[derive(Deserialize)]
        struct CreateResp {
            id: String,
        }
        let url = format!("{}/accounts", self.cfg.api_base);
        let resp = self
            .http
            .post(&url)
            .json(&json!({"address": address, "password": password}))
            .send()
            .await
            .map_err(|e| FarmError::Email(format!("mail.tm /accounts: {e}")))?;

        if !resp.status().is_success() {
            let st = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(FarmError::Email(format!(
                "mail.tm /accounts {st}: {body}"
            )));
        }
        let body: CreateResp = resp
            .json()
            .await
            .map_err(|e| FarmError::Email(format!("mail.tm /accounts json: {e}")))?;
        Ok(body.id)
    }

    async fn get_token(&self, address: &str, password: &str) -> FarmResult<String> {
        #[derive(Deserialize)]
        struct TokenResp {
            token: String,
        }
        let url = format!("{}/token", self.cfg.api_base);
        let resp = self
            .http
            .post(&url)
            .json(&json!({"address": address, "password": password}))
            .send()
            .await
            .map_err(|e| FarmError::Email(format!("mail.tm /token: {e}")))?;
        if !resp.status().is_success() {
            let st = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(FarmError::Email(format!("mail.tm /token {st}: {body}")));
        }
        let body: TokenResp = resp
            .json()
            .await
            .map_err(|e| FarmError::Email(format!("mail.tm /token json: {e}")))?;
        Ok(body.token)
    }

    async fn poll_messages(&self, token: &str) -> FarmResult<Vec<MessageStub>> {
        #[derive(Deserialize)]
        struct ListResp {
            #[serde(rename = "hydra:member")]
            members: Vec<MessageStub>,
        }
        let url = format!("{}/messages?page=1", self.cfg.api_base);
        let resp = self
            .http
            .get(&url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| FarmError::Email(format!("mail.tm /messages: {e}")))?;
        if !resp.status().is_success() {
            return Err(FarmError::Email(format!(
                "mail.tm /messages {}",
                resp.status()
            )));
        }
        let body: ListResp = resp
            .json()
            .await
            .map_err(|e| FarmError::Email(format!("mail.tm /messages json: {e}")))?;
        Ok(body.members)
    }

    async fn fetch_message(&self, token: &str, id: &str) -> FarmResult<MessageFull> {
        let url = format!("{}/messages/{}", self.cfg.api_base, id);
        let resp = self
            .http
            .get(&url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| FarmError::Email(format!("mail.tm /messages/{id}: {e}")))?;
        if !resp.status().is_success() {
            return Err(FarmError::Email(format!(
                "mail.tm /messages/{id} {}",
                resp.status()
            )));
        }
        resp.json::<MessageFull>()
            .await
            .map_err(|e| FarmError::Email(format!("mail.tm message json: {e}")))
    }

    async fn delete_account(&self, token: &str, id: &str) -> FarmResult<()> {
        let url = format!("{}/accounts/{}", self.cfg.api_base, id);
        let resp = self
            .http
            .delete(&url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| FarmError::Email(format!("mail.tm DELETE: {e}")))?;
        if !resp.status().is_success() {
            warn!("mail.tm DELETE returned {}", resp.status());
        }
        Ok(())
    }
}

#[derive(Deserialize, Debug)]
struct MessageStub {
    id: String,
    #[serde(default)]
    seen: bool,
    #[serde(default)]
    intro: Option<String>,
}

#[derive(Deserialize, Debug)]
struct MessageFull {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    html: Option<Vec<String>>,
}

impl MessageFull {
    fn collect_bodies(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(t) = &self.text {
            out.push(t.clone());
        }
        if let Some(h) = &self.html {
            out.extend(h.clone());
        }
        out
    }
}

#[async_trait]
impl EmailProvider for TempmailProvider {
    fn name(&self) -> &'static str {
        "tempmail"
    }

    async fn allocate_email(&self) -> FarmResult<EmailHandle> {
        let domain = self.pick_domain().await?;
        // 14 lowercase chars to look like a normal username.
        let local = Alphanumeric
            .sample_string(&mut rand::thread_rng(), 14)
            .to_lowercase();
        let address = format!("{local}@{domain}");
        // Random 24-char password (mail.tm requires \u22658 chars).
        let password = Alphanumeric.sample_string(&mut rand::thread_rng(), 24);

        let id = self.create_account(&address, &password).await?;
        let token = self.get_token(&address, &password).await?;

        info!(
            provider = "tempmail",
            %address,
            mailbox_id = %id,
            "allocated email"
        );
        // Stash the JWT in `secret` so we can authorise polls + cleanup later.
        Ok(EmailHandle {
            address,
            secret: Some(token),
            mailbox_id: Some(id),
            allocated_at: Utc::now(),
        })
    }

    async fn wait_for_verify_link(
        &self,
        handle: &EmailHandle,
        timeout: Duration,
    ) -> FarmResult<String> {
        let token = handle
            .secret
            .as_deref()
            .ok_or_else(|| FarmError::Email("tempmail handle has no token".into()))?;
        let deadline = Instant::now() + timeout;

        loop {
            let messages = match self.poll_messages(token).await {
                Ok(m) => m,
                Err(e) => {
                    warn!(address = %handle.address, "tempmail poll error: {e}");
                    Vec::new()
                }
            };

            // The list intros sometimes contain the URL directly; check first.
            for m in &messages {
                if let Some(intro) = &m.intro {
                    if let Some(url) = extract_verify_url(intro) {
                        debug!(address = %handle.address, "verify URL found in intro");
                        return Ok(url);
                    }
                }
            }

            // Otherwise fetch full bodies.
            for m in &messages {
                let full = match self.fetch_message(token, &m.id).await {
                    Ok(f) => f,
                    Err(e) => {
                        warn!("tempmail fetch error: {e}");
                        continue;
                    }
                };
                for body in full.collect_bodies() {
                    if let Some(url) = extract_verify_url(&body) {
                        return Ok(url);
                    }
                }
            }

            if Instant::now() >= deadline {
                return Err(FarmError::EmailTimeout(timeout.as_secs()));
            }
            tokio::time::sleep(Duration::from_millis(self.cfg.poll_interval_ms)).await;
        }
    }

    async fn release(&self, handle: &EmailHandle) -> FarmResult<()> {
        let token = match &handle.secret {
            Some(t) => t,
            None => return Ok(()),
        };
        let id = match &handle.mailbox_id {
            Some(i) => i,
            None => return Ok(()),
        };
        self.delete_account(token, id).await
    }
}
