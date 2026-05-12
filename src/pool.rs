//! Auto-pool: forward mined tokens to a master wallet.
//!
//! Strategy:
//! - After every successful mint, the per-account loop calls
//!   [`maybe_pool`].
//! - If the account's balance is `>= threshold` and auto-pool is enabled,
//!   we sleep for a randomised jitter window (avoid lockstep visible to
//!   server) and then `POST /send` with a fresh idempotency key.
//! - The amount sent is `balance - keep_balance` (clamped to 0).
//!
//! Edge cases handled:
//! - `master_email` is one of the bot's own accounts \u2192 still works,
//!   server doesn't care.
//! - `RATE_LIMITED` from /send \u2192 caller backs off without crashing.
//! - Idempotency key is a fresh UUID per attempt; if the request times
//!   out and we retry, the server should return 200 with the original
//!   transfer_id (the rpow2 SPA passes `crypto.randomUUID()` per click,
//!   so the server presumably indexes idempotency-key against the
//!   sender_id+key tuple \u2014 retries with the same key are deduped).

use std::time::Duration;

use chrono::Utc;
use rand::Rng;
use tracing::{info, warn};
use uuid::Uuid;

use crate::account::{AccountRecord, StateStore};
use crate::api::Rpow2Client;
use crate::config::AutoPool;
use crate::dashboard::events::{DashBus, DashEvent};
use crate::error::FarmResult;

pub async fn maybe_pool(
    cfg: &AutoPool,
    client: &Rpow2Client,
    state: &StateStore,
    record: &AccountRecord,
    bus: &DashBus,
) -> FarmResult<()> {
    if !cfg.enabled {
        return Ok(());
    }
    // Config thresholds are expressed in whole RPOW for user clarity;
    // multiply by BASE_UNITS_PER_RPOW to compare against the base-unit
    // balances in state.
    use crate::api::types::BASE_UNITS_PER_RPOW;
    let threshold_bu = cfg.threshold.saturating_mul(BASE_UNITS_PER_RPOW);
    let keep_bu = cfg.keep_balance.saturating_mul(BASE_UNITS_PER_RPOW);
    if record.balance < threshold_bu {
        return Ok(());
    }
    let amount = record.balance.saturating_sub(keep_bu);
    if amount == 0 {
        return Ok(());
    }

    // Stagger \u00b1 jitter_secs/2 around 0 to avoid lockstep when many accounts cross
    // threshold at once.
    if cfg.send_jitter_secs > 0 {
        let jitter_ms: u64 = rand::thread_rng().gen_range(0..=cfg.send_jitter_secs * 1000);
        tokio::time::sleep(Duration::from_millis(jitter_ms)).await;
    }

    // Re-fetch the latest balance before send so we don't double-spend
    // in case another concurrent send modified state.
    let me = client.me().await?;
    let live_balance = me.balance();
    let amount = live_balance.saturating_sub(keep_bu);
    if live_balance < threshold_bu || amount == 0 {
        return Ok(());
    }

    let idem = Uuid::new_v4().to_string();
    info!(
        from = %record.email,
        to = %cfg.master_email,
        amount,
        "auto-pool sending"
    );

    match client
        .send_tokens(&cfg.master_email, amount, &idem)
        .await
    {
        Ok(resp) => {
            // Update local state — server is authoritative on balance, so
            // also pull /me again for accuracy.
            let me_after = client.me().await.ok();
            let new_balance = me_after.as_ref().map(|m| m.balance()).unwrap_or(0);
            let new_sent = me_after
                .as_ref()
                .map(|m| m.sent())
                .unwrap_or(record.sent_total.saturating_add(resp.transferred()));
            state
                .update(&record.email, |r| {
                    r.balance = new_balance;
                    r.sent_total = new_sent;
                    r.last_seen = Some(Utc::now());
                })
                .await;
            let transferred = resp.transferred();
            bus.send(DashEvent::Pooled {
                email: record.email.clone(),
                amount: transferred,
                master_email: cfg.master_email.clone(),
                timestamp: Utc::now(),
            });
            info!(
                from = %record.email,
                to = %cfg.master_email,
                transferred,
                pending = resp.pending,
                "auto-pool sent"
            );
        }
        Err(e) => {
            warn!(from = %record.email, "auto-pool send failed: {e}");
            return Err(e);
        }
    }
    Ok(())
}
