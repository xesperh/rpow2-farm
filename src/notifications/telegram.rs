//! Telegram bot notifier.
//!
//! Subscribes to the [`DashBus`] broadcast channel and forwards relevant
//! events to a Telegram chat via the Bot API.
//!
//! # Setup
//!
//! 1. Talk to [@BotFather](https://t.me/BotFather), `/newbot`, copy the bot token.
//! 2. Send `/start` to your new bot, then talk to [@userinfobot](https://t.me/userinfobot)
//!    to get your numeric chat_id (or invite the bot to a group / channel and
//!    use its chat_id).
//! 3. Put `bot_token` and `chat_id` into `[notifications.telegram]` in `config.toml`,
//!    set `enabled = true`, and restart.
//!
//! # Throttling
//!
//! Telegram allows ~1 message/second per private chat sustained, with bursts
//! up to ~20 in a few seconds before triggering a long (1500-1700s) 429
//! cooldown. The bot enforces a token bucket via [`send_throttled`]:
//!
//! - **Min gap** between sends: `min_send_interval_ms` (default 1100ms).
//! - **Dedup**: byte-identical message bodies within `dedup_window_secs`
//!   (default 60s) are silently dropped \u2014 catches identical "Active"
//!   floods during recovery bursts.
//! - **429 backoff**: on a `Too Many Requests` response, `retry_after` is
//!   parsed and honoured for all subsequent sends.
//!
//! Throttle state is global (one [`tokio::sync::Mutex`]), so the IMAP
//! health monitor and the main notifier share the same rate budget.

use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use once_cell::sync::Lazy;
use reqwest::Client;
use tokio::sync::{broadcast, Mutex};
use tracing::{debug, error, info, warn};

use crate::account::AccountStatus;
use crate::config::TelegramConfig;
use crate::dashboard::events::DashEvent;

/// Rolling window entry of a recent successful mint, used to compute
/// hashrate / mint-rate over the last hour.
#[derive(Clone, Copy)]
struct MintRecord {
    timestamp: DateTime<Utc>,
    difficulty_bits: u32,
    elapsed_ms: u128,
}

const TELEGRAM_API: &str = "https://api.telegram.org";

/// Shared throttle state. One global instance keeps the rate budget
/// consistent across `run_notifier` and any other caller (e.g. the
/// IMAP health monitor) that uses [`send_throttled`].
#[derive(Default)]
struct ThrottleState {
    /// Wall-clock instant of the last successfully-attempted send
    /// (used to enforce `min_send_interval_ms`).
    last_send: Option<Instant>,
    /// If set, no send may be attempted before this instant. Updated
    /// from `retry_after` in a 429 response.
    backoff_until: Option<Instant>,
    /// Recent (sent_at, body_hash) pairs, used for dedup.
    recent: VecDeque<(Instant, u64)>,
    /// Counters for diagnostics (logged at warn level once per hit
    /// or via the periodic summary in `run_notifier`).
    dropped_dedup: u64,
    dropped_429: u64,
}

static THROTTLE: Lazy<Mutex<ThrottleState>> =
    Lazy::new(|| Mutex::new(ThrottleState::default()));

/// Lazily-built shared HTTP client. Re-using one avoids the per-send
/// TLS handshake. 15s timeout matches the original `run_notifier`.
fn http_client() -> &'static Client {
    static CLIENT: Lazy<Client> = Lazy::new(|| {
        Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .expect("reqwest Client::build")
    });
    &CLIENT
}

fn body_hash(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// Parse the `retry_after` integer (seconds) from a Telegram 429
/// response body. Falls back to 30s if the body is malformed.
fn parse_retry_after(body: &str) -> u64 {
    // Body shape: {"ok":false,"error_code":429,"description":"...",
    //              "parameters":{"retry_after":1573}}
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(n) = v
            .get("parameters")
            .and_then(|p| p.get("retry_after"))
            .and_then(|n| n.as_u64())
        {
            return n;
        }
    }
    30
}

/// Throttled, deduplicated send. This is the only entry point that
/// should be used to write to Telegram \u2014 it enforces:
///
/// 1. A minimum gap between consecutive sends (`min_send_interval_ms`).
/// 2. Skipping a body that was already sent in the last
///    `dedup_window_secs` seconds.
/// 3. Honouring `retry_after` from any 429 response across the
///    entire process.
///
/// Returns:
/// - `Ok(true)` on a successful send.
/// - `Ok(false)` when the message was silently skipped (duplicate or
///   inside a 429 backoff window). Callers usually don't care.
/// - `Err(_)` on transport failure or non-2xx response (other than
///   429, which is treated as a deliberate backoff and reported as
///   `Ok(false)` after updating state).
pub async fn send_throttled(cfg: &TelegramConfig, text: &str) -> anyhow::Result<bool> {
    if !cfg.enabled || cfg.bot_token.is_empty() || cfg.chat_id.is_empty() {
        return Ok(false);
    }

    let min_gap = Duration::from_millis(cfg.min_send_interval_ms.max(50));
    let dedup_window = Duration::from_secs(cfg.dedup_window_secs);
    let h = body_hash(text);

    // ---- Phase 1: dedup + decide how long to sleep. -----------------
    let sleep_for = {
        let mut state = THROTTLE.lock().await;
        let now = Instant::now();

        // Prune old entries.
        if !dedup_window.is_zero() {
            state
                .recent
                .retain(|(t, _)| now.duration_since(*t) < dedup_window);
            if state.recent.iter().any(|(_, hh)| *hh == h) {
                state.dropped_dedup += 1;
                debug!(dropped_dedup = state.dropped_dedup, "telegram dedup skip");
                return Ok(false);
            }
        }

        // Earliest moment we're allowed to send.
        let next_allowed = match (state.last_send, state.backoff_until) {
            (Some(a), Some(b)) => Some(std::cmp::max(a + min_gap, b)),
            (Some(a), None) => Some(a + min_gap),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        // Reserve our slot now so concurrent sends don't all wake up
        // and race for the same instant. We update `last_send` here;
        // a failure later will leave it set, which is acceptable
        // (worst case we under-send for one cycle).
        let target = next_allowed.unwrap_or(now);
        let target = std::cmp::max(target, now);
        state.last_send = Some(target);

        target.saturating_duration_since(now)
    };

    if !sleep_for.is_zero() {
        tokio::time::sleep(sleep_for).await;
    }

    // ---- Phase 2: actually send. ------------------------------------
    let url = format!("{TELEGRAM_API}/bot{}/sendMessage", cfg.bot_token);
    let body = serde_json::json!({
        "chat_id": cfg.chat_id,
        "text": text,
        "parse_mode": "HTML",
        "disable_web_page_preview": true,
    });
    let resp = http_client().post(&url).json(&body).send().await?;
    let status = resp.status();
    let resp_body = resp.text().await.unwrap_or_default();

    if status.as_u16() == 429 {
        let retry_after = parse_retry_after(&resp_body);
        let mut state = THROTTLE.lock().await;
        state.backoff_until = Some(Instant::now() + Duration::from_secs(retry_after));
        state.dropped_429 = state.dropped_429.saturating_add(1);
        warn!(
            retry_after_s = retry_after,
            dropped_429 = state.dropped_429,
            "telegram 429 \u{2014} backing off"
        );
        return Ok(false);
    }
    if !status.is_success() {
        anyhow::bail!("telegram {}: {resp_body}", status.as_u16());
    }

    // Record this body for dedup.
    {
        let mut state = THROTTLE.lock().await;
        let now = Instant::now();
        state.recent.push_back((now, h));
        if state.recent.len() > 64 {
            state.recent.pop_front();
        }
    }

    Ok(true)
}

/// Internal helper retained so the existing `run_notifier` call sites
/// don't have to be touched. Returns `Ok(())` on send-or-skip; only a
/// hard transport / non-429 HTTP error surfaces as `Err`.
async fn send_message(_client: &Client, cfg: &TelegramConfig, text: &str) -> anyhow::Result<()> {
    let _ = send_throttled(cfg, text).await?;
    Ok(())
}

/// Compute rolling-window mining stats from the last hour of mint records.
/// Returns (mints_last_hour, avg_difficulty, avg_elapsed_ms, est_hashrate_mhs).
fn rolling_stats(recent: &VecDeque<MintRecord>) -> (u64, f64, f64, f64) {
    if recent.is_empty() {
        return (0, 0.0, 0.0, 0.0);
    }
    let cutoff = Utc::now() - chrono::Duration::seconds(3600);
    let in_window: Vec<&MintRecord> = recent.iter().filter(|r| r.timestamp >= cutoff).collect();
    let n = in_window.len();
    if n == 0 {
        return (0, 0.0, 0.0, 0.0);
    }
    let avg_diff: f64 =
        in_window.iter().map(|r| r.difficulty_bits as f64).sum::<f64>() / n as f64;
    let avg_elapsed: f64 =
        in_window.iter().map(|r| r.elapsed_ms as f64).sum::<f64>() / n as f64;
    // Effective aggregate hashrate = mints/sec * 2^avg_difficulty.
    // mints/sec computed over actual span (clamped to 60s minimum to avoid
    // div-by-zero on first events).
    let span_secs = (Utc::now() - in_window.first().unwrap().timestamp)
        .num_seconds()
        .max(60) as f64;
    let mints_per_sec = n as f64 / span_secs;
    let est_hashrate = mints_per_sec * 2f64.powf(avg_diff) / 1e6;
    (n as u64, avg_diff, avg_elapsed, est_hashrate)
}

/// Format the periodic summary message with derived performance stats.
#[allow(clippy::too_many_arguments)]
fn format_summary(
    active: usize,
    pending: usize,
    expired: usize,
    dead: usize,
    target: usize,
    total_mints: u64,
    total_balance: u64,
    delta_mints: u64,
    delta_balance: u64,
    interval_secs: u64,
    farm_uptime_secs: i64,
    recent: &VecDeque<MintRecord>,
) -> String {
    let interval_h = interval_secs as f64 / 3600.0;
    let total_accounts = active + pending + expired + dead;
    let (rolling_mints, avg_diff, avg_elapsed_ms, est_hashrate_mhs) = rolling_stats(recent);
    // Project from this interval's actual base-unit delta to a 24h rate.
    let est_daily_rpow = if interval_h > 0.0 {
        (delta_balance as f64 / crate::api::types::BASE_UNITS_PER_RPOW as f64) * 24.0
            / interval_h
    } else {
        0.0
    };
    let uptime_h = farm_uptime_secs as f64 / 3600.0;
    let avg_elapsed_s = avg_elapsed_ms / 1000.0;

    let mut msg = format!(
        "<b>\u{1f4ca} {:.1}h Summary</b>\n",
        interval_h
    );
    msg.push_str(&format!(
        "\n<b>\u{1f465} Accounts</b>  {} / {} target\n  active:   <b>{}</b>\n  pending:  {}\n  expired:  {}\n  dead:     {}\n",
        total_accounts, target, active, pending, expired, dead
    ));
    msg.push_str(&format!(
        "\n<b>\u{23f1}\u{fe0f} Last {:.1}h</b>\n  mints:    <b>+{}</b>\n  RPOW:     +{}\n",
        interval_h,
        delta_mints,
        crate::api::types::format_rpow(delta_balance)
    ));
    if rolling_mints > 0 {
        msg.push_str(&format!(
            "\n<b>\u{26a1} Performance (1h rolling)</b>\n  mints/h:        {}\n  avg diff:       {:.1} bits\n  avg mint time:  {:.1}s\n  est hashrate:   ~{:.1} MH/s\n  est daily:      ~{:.0} RPOW\n",
            rolling_mints, avg_diff, avg_elapsed_s, est_hashrate_mhs, est_daily_rpow
        ));
    }
    msg.push_str(&format!(
        "\n<b>\u{1f4b0} All-time</b>\n  total minted: <b>{}</b>\n  total RPOW:   <b>{}</b>\n  uptime:       {:.1}h\n",
        crate::api::types::format_rpow(total_mints),
        crate::api::types::format_rpow(total_balance),
        uptime_h
    ));
    msg
}

/// Convert a relevant event into a Telegram-formatted message.
/// Returns None when the event type is muted by config.
fn format_event(cfg: &TelegramConfig, ev: &DashEvent) -> Option<String> {
    match ev {
        DashEvent::AccountStateChanged {
            email,
            status,
            balance,
            last_error,
            ..
        } => match status {
            AccountStatus::Active if cfg.notify_account_registered => Some(format!(
                "<b>\u{2705} Active</b>\n<code>{email}</code>\nbalance: {} RPOW",
                crate::api::types::format_rpow(*balance)
            )),
            AccountStatus::Dead if cfg.notify_account_dead => {
                let err = last_error.as_deref().unwrap_or("unknown");
                Some(format!(
                    "<b>\u{1f480} Dead</b>\n<code>{email}</code>\nerror: <i>{err}</i>"
                ))
            }
            AccountStatus::Banned if cfg.notify_account_dead => {
                let err = last_error.as_deref().unwrap_or("banned");
                Some(format!(
                    "<b>\u{1f6ab} Banned</b>\n<code>{email}</code>\nerror: <i>{err}</i>"
                ))
            }
            _ => None,
        },
        DashEvent::Pooled {
            email,
            amount,
            master_email,
            ..
        } if cfg.notify_per_pool => Some(format!(
            "<b>\u{1f4b0} Pooled</b>\nfrom <code>{email}</code>\nto <code>{master_email}</code>\namount: {} RPOW",
            crate::api::types::format_rpow(*amount)
        )),
        DashEvent::MintCompleted {
            email,
            nonce,
            difficulty_bits,
            balance_after,
            minted_total,
            elapsed_ms,
            ..
        } if cfg.notify_per_mint => Some(format!(
            "<b>\u{26cf}\u{fe0f} Minted</b>\n<code>{email}</code>\nthis acct: <b>{}</b> RPOW (bal {})\nnonce: <code>{nonce}</code>\ndifficulty: {difficulty_bits} bits\nmining time: {:.1}s",
            crate::api::types::format_rpow(*minted_total),
            crate::api::types::format_rpow(*balance_after),
            *elapsed_ms as f64 / 1000.0
        )),
        _ => None,
    }
}

/// Long-running notifier task. Subscribe to a [`DashBus`] receiver, forward
/// relevant events, and periodically emit a hourly summary.
///
/// Caller MUST create the receiver BEFORE the orchestrator publishes any
/// events (broadcast channels do not replay history). Mirrors the dashboard
/// task setup in `main.rs`.
pub async fn run_notifier(
    cfg: TelegramConfig,
    target_accounts: usize,
    mut bus_rx: broadcast::Receiver<DashEvent>,
    mut shutdown_rx: broadcast::Receiver<()>,
) {
    if !cfg.enabled {
        return;
    }
    if cfg.bot_token.is_empty() || cfg.chat_id.is_empty() {
        warn!("telegram enabled but bot_token or chat_id empty - skipping");
        return;
    }

    let client = match Client::builder().timeout(Duration::from_secs(15)).build() {
        Ok(c) => c,
        Err(e) => {
            error!("telegram http client init failed: {e}");
            return;
        }
    };

    info!("telegram notifier ready (chat_id redacted)");

    let farm_start = Utc::now();
    // Difficulty tracking state.
    let mut last_seen_difficulty: Option<u32> = None;
    let mut last_alert_bits: Option<u32> = None;
    let mut last_alert_at: Option<DateTime<Utc>> = None;

    // Send startup notification.
    if cfg.notify_farm_lifecycle {
        let msg = format!(
            "<b>\u{1f7e2} Farm started</b>\n<i>{}</i>\ntarget accounts: <b>{}</b>",
            farm_start.format("%Y-%m-%d %H:%M:%S UTC"),
            target_accounts
        );
        if let Err(e) = send_message(&client, &cfg, &msg).await {
            warn!("telegram start notif failed: {e}");
        }
    }

    // Cumulative tracking for delta in summaries.
    let mut last_total_mints: u64 = 0;
    let mut last_total_balance: u64 = 0;
    let mut last_aggregate: Option<DashEvent> = None;
    // Rolling window of recent successful mints (capped at 500 entries / 1h).
    let mut recent_mints: VecDeque<MintRecord> = VecDeque::with_capacity(512);
    let summary_interval = Duration::from_secs(cfg.summary_interval_secs.max(60));
    let mut summary_timer = tokio::time::interval_at(
        tokio::time::Instant::now() + summary_interval,
        summary_interval,
    );
    summary_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = shutdown_rx.recv() => break,
            event = bus_rx.recv() => {
                match event {
                    Ok(ev) => {
                        // Track aggregate snapshot for periodic summary.
                        if matches!(ev, DashEvent::Aggregate { .. }) {
                            last_aggregate = Some(ev.clone());
                        }
                        // Push successful mints into rolling window and prune
                        // anything older than 1 hour or beyond capacity.
                        if let DashEvent::MintCompleted {
                            difficulty_bits,
                            elapsed_ms,
                            timestamp,
                            ..
                        } = &ev
                        {
                            recent_mints.push_back(MintRecord {
                                timestamp: *timestamp,
                                difficulty_bits: *difficulty_bits,
                                elapsed_ms: *elapsed_ms,
                            });
                            let cutoff = Utc::now() - chrono::Duration::seconds(3600);
                            while let Some(front) = recent_mints.front() {
                                if front.timestamp < cutoff || recent_mints.len() > 500 {
                                    recent_mints.pop_front();
                                } else {
                                    break;
                                }
                            }
                        }
                        // Difficulty drop detection. Log every transition at
                        // info level (so journalctl shows the timeline). Send
                        // Telegram alert when the value crosses the threshold
                        // OR drops further while still below threshold,
                        // respecting the cooldown to prevent spam.
                        if let DashEvent::DifficultyObserved {
                            difficulty_bits,
                            timestamp,
                            ..
                        } = &ev
                        {
                            let bits = *difficulty_bits;
                            let now = *timestamp;
                            if last_seen_difficulty != Some(bits) {
                                info!(
                                    from = ?last_seen_difficulty,
                                    to = bits,
                                    "difficulty changed"
                                );
                                last_seen_difficulty = Some(bits);
                            }
                            if cfg.notify_difficulty_drop
                                && bits <= cfg.difficulty_alert_threshold
                            {
                                let cooldown = chrono::Duration::seconds(
                                    cfg.difficulty_alert_cooldown_secs as i64,
                                );
                                let cooldown_passed = last_alert_at
                                    .map(|t| now - t >= cooldown)
                                    .unwrap_or(true);
                                let new_low = last_alert_bits
                                    .map(|prev| bits < prev)
                                    .unwrap_or(true);
                                if cooldown_passed || new_low {
                                    let msg = format!(
                                        "<b>\u{26a1} Difficulty drop</b>\nnow: <b>{} bits</b> (threshold: {})\nwindow may be open \u{2014} mining will be much faster!",
                                        bits, cfg.difficulty_alert_threshold
                                    );
                                    if let Err(e) =
                                        send_message(&client, &cfg, &msg).await
                                    {
                                        warn!("telegram difficulty alert failed: {e}");
                                    } else {
                                        last_alert_bits = Some(bits);
                                        last_alert_at = Some(now);
                                    }
                                }
                            } else if bits > cfg.difficulty_alert_threshold {
                                // Above threshold \u2014 clear last alert state so a
                                // subsequent drop will alert again.
                                last_alert_bits = None;
                            }
                        }
                        if let Some(msg) = format_event(&cfg, &ev) {
                            if let Err(e) = send_message(&client, &cfg, &msg).await {
                                warn!("telegram send failed: {e}");
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        warn!("telegram notifier lagged {n} events");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = summary_timer.tick() => {
                if !cfg.hourly_summary {
                    continue;
                }
                if let Some(DashEvent::Aggregate {
                    active_accounts, pending_accounts, expired_accounts, dead_accounts,
                    total_mints, total_balance, ..
                }) = last_aggregate.as_ref().cloned() {
                    let delta_mints = total_mints.saturating_sub(last_total_mints);
                    let delta_balance = total_balance.saturating_sub(last_total_balance);
                    last_total_mints = total_mints;
                    last_total_balance = total_balance;
                    let uptime_secs = (Utc::now() - farm_start).num_seconds().max(0);
                    let msg = format_summary(
                        active_accounts, pending_accounts, expired_accounts, dead_accounts,
                        target_accounts,
                        total_mints, total_balance,
                        delta_mints, delta_balance,
                        cfg.summary_interval_secs,
                        uptime_secs,
                        &recent_mints,
                    );
                    if let Err(e) = send_message(&client, &cfg, &msg).await {
                        warn!("telegram summary failed: {e}");
                    }
                }
            }
        }
    }

    // Send shutdown notification (best-effort, may fail if socket closing).
    if cfg.notify_farm_lifecycle {
        let msg = format!(
            "<b>\u{1f534} Farm stopped</b>\n<i>{}</i>",
            Utc::now().format("%Y-%m-%d %H:%M:%S UTC")
        );
        let _ = send_message(&client, &cfg, &msg).await;
    }
    info!("telegram notifier exited");
}
