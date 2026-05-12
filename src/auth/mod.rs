//! End-to-end authentication flow.
//!
//! 1. Pick a User-Agent (optionally rotated from a pool).
//! 2. Allocate a fresh email via the configured `EmailProvider`.
//! 3. `POST /auth/request {email}` so rpow2 mails the magic link.
//! 4. Wait for the email to arrive; extract the `https://api.rpow2.com/auth/verify?token=...` URL.
//! 5. `GET <verify_url>` and capture the `Set-Cookie: rpow_session=...`.
//! 6. Persist the cookie + email to `state.json` and return the new account record.
//!
//! If any step fails, the partially-allocated email is released
//! (best-effort) and the function returns an error.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use rand::seq::SliceRandom;
use tracing::{info, warn};

use crate::account::{AccountRecord, AccountStatus};
use crate::api::Rpow2Client;
use crate::config::{Config, RetryConfig};
use crate::email::EmailProvider;
use crate::error::{FarmError, FarmResult};

pub mod turnstile;

/// One-shot registration. Returns a fully-formed AccountRecord with
/// status=Active and a valid session cookie attached.
pub async fn register_new_account(
    cfg: &Config,
    email_provider: &dyn EmailProvider,
) -> FarmResult<AccountRecord> {
    let user_agent = pick_user_agent(cfg);
    let api_base = cfg.rpow2.api_base.clone();
    let retry: RetryConfig = cfg.retry.clone();

    let handle = email_provider.allocate_email().await?;

    // Helper: try-block style. Run the magic-link flow; on any failure,
    // call the provider's release() so we don't leak a tempmail mailbox.
    match register_inner(cfg, email_provider, &handle, &user_agent, &api_base, retry).await {
        Ok(record) => Ok(record),
        Err(e) => {
            if let Err(rel_err) = email_provider.release(&handle).await {
                warn!(address = %handle.address, "post-failure release failed: {rel_err}");
            }
            Err(e)
        }
    }
}

async fn register_inner(
    cfg: &Config,
    email_provider: &dyn EmailProvider,
    handle: &crate::email::EmailHandle,
    user_agent: &str,
    api_base: &str,
    retry: RetryConfig,
) -> FarmResult<AccountRecord> {
    // Build a client so the verify GET shares the same UA + cookie state.
    let client = Rpow2Client::new(api_base, user_agent, None, retry)?;

    // Solve Turnstile up-front when configured; the server now rejects
    // /auth/request without a valid token (400 TURNSTILE_REQUIRED).
    let token = solve_turnstile_if_enabled(cfg, "register").await?;
    info!(address = %handle.address, "POST /auth/request");
    client
        .auth_request(&handle.address, token.as_deref())
        .await
        .map_err(|e| FarmError::Auth(format!("/auth/request for {}: {e}", handle.address)))?;

    let timeout = match cfg.email.provider {
        crate::config::EmailProviderKind::CatchallImap => {
            let c = cfg.email.catchall_imap.as_ref().unwrap();
            Duration::from_secs(c.max_wait_secs)
        }
        crate::config::EmailProviderKind::Tempmail => {
            let c = cfg.email.tempmail.as_ref().unwrap();
            Duration::from_secs(c.max_wait_secs)
        }
        crate::config::EmailProviderKind::GmailAlias => {
            let c = cfg.email.gmail_alias.as_ref().unwrap();
            Duration::from_secs(c.max_wait_secs)
        }
    };

    info!(
        address = %handle.address,
        timeout_secs = timeout.as_secs(),
        "waiting for verify email"
    );
    let verify_url = email_provider
        .wait_for_verify_link(handle, timeout)
        .await?;

    info!(address = %handle.address, url = %verify_url, "GET verify");
    client.verify_link(&verify_url).await?;

    let cookie = client
        .session_cookie()
        .ok_or_else(|| FarmError::Auth("client has no session cookie after verify".into()))?;

    // Best-effort release of mailbox after success.
    if let Err(e) = email_provider.release(handle).await {
        warn!(address = %handle.address, "release email handle failed: {e}");
    }

    let mut record = AccountRecord::new(handle.address.clone(), user_agent.to_string());
    record.session_cookie = Some(format!("rpow_session={cookie}"));
    record.session_acquired_at = Some(Utc::now());
    record.status = AccountStatus::Active;
    record.last_seen = Some(Utc::now());

    // Pull /me to capture starting balance + canonical email.
    // All amount fields are now base units (1 RPOW = 1_000_000_000).
    match client.me().await {
        Ok(me) => {
            record.balance = me.balance();
            record.minted_total = me.minted();
            record.sent_total = me.sent();
            record.received_total = me.received();
            if let Some(e) = me.email.clone() {
                if e != record.email {
                    info!(
                        registered_as = %record.email,
                        canonical = %e,
                        "rpow2 returned different email after verify (likely +alias stripped)"
                    );
                    // Keep the canonical \u2014 that's what the server uses.
                    record.email = e;
                }
            }
        }
        Err(e) => {
            warn!("first /me call failed (account still considered active): {e}");
        }
    }

    info!(email = %record.email, "registration complete");
    Ok(record)
}

/// Refresh an expired account by re-running the magic-link flow.
///
/// We try to re-use the same email address (rpow2 is passwordless, so a
/// new magic link should attach to the same account). If the provider's
/// implementation allows, this avoids burning a new email.
pub async fn refresh_existing_account(
    cfg: &Config,
    email_provider: Arc<dyn EmailProvider + Send + Sync>,
    record: &mut AccountRecord,
) -> FarmResult<()> {
    info!(email = %record.email, "refreshing session via magic link");
    let api_base = cfg.rpow2.api_base.clone();
    let retry = cfg.retry.clone();
    let client = Rpow2Client::new(&api_base, &record.user_agent, None, retry)?;

    // Build a synthetic handle pointing at the same address. Provider
    // implementations only use `secret`/`mailbox_id` for tempmail; for
    // IMAP-based ones the address+allocated_at is enough.
    let handle = crate::email::EmailHandle {
        address: record.email.clone(),
        secret: None,
        mailbox_id: None,
        allocated_at: Utc::now(),
    };

    // Drain any leftover UNSEEN verify emails for this address BEFORE
    // requesting a new magic link. rpow2 invalidates all prior magic
    // links the moment a new one is requested, so an old email left
    // unread in the mailbox would otherwise be returned by the next
    // IMAP search and rejected by /auth/verify as "expired or already
    // used". Best-effort: errors are logged but do not abort refresh.
    if let Err(e) = email_provider.drain_inbox(&handle).await {
        warn!(email = %record.email, "drain_inbox failed: {e} (continuing)");
    }

    // Solve Turnstile up-front (server rejects /auth/request without it).
    let token = solve_turnstile_if_enabled(cfg, "refresh").await?;
    client
        .auth_request(&record.email, token.as_deref())
        .await?;

    let timeout = Duration::from_secs(120);
    let verify_url = email_provider.wait_for_verify_link(&handle, timeout).await?;
    client.verify_link(&verify_url).await?;

    let cookie = client
        .session_cookie()
        .ok_or_else(|| FarmError::Auth("client has no session cookie after refresh".into()))?;
    record.session_cookie = Some(format!("rpow_session={cookie}"));
    record.session_acquired_at = Some(Utc::now());
    record.status = AccountStatus::Active;
    record.last_error = None;
    info!(email = %record.email, "session refreshed");
    Ok(())
}

fn pick_user_agent(cfg: &Config) -> String {
    let pool = &cfg.rpow2.user_agent_pool;
    if pool.is_empty() {
        return cfg.rpow2.user_agent.clone();
    }
    pool.choose(&mut rand::thread_rng())
        .cloned()
        .unwrap_or_else(|| cfg.rpow2.user_agent.clone())
}

/// Resolve a Turnstile token if the solver sidecar is enabled. Returns
/// `Ok(None)` when the user has explicitly disabled Turnstile (the
/// caller will then send `/auth/request` without a token, useful for
/// regression testing if the operator ever rolls Turnstile back).
async fn solve_turnstile_if_enabled(cfg: &Config, action: &str) -> FarmResult<Option<String>> {
    if !cfg.turnstile.enabled {
        return Ok(None);
    }
    let t0 = std::time::Instant::now();
    let resp = turnstile::solve(&cfg.turnstile, action).await?;
    let elapsed = t0.elapsed();
    info!(
        action = action,
        solved_in_ms = resp.solved_in_ms,
        wall_ms = elapsed.as_millis() as u64,
        token_len = resp.token.len(),
        "turnstile solved"
    );
    Ok(Some(resp.token))
}
