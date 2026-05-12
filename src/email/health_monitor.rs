//! Periodic IMAP health probe with Telegram alert on credential
//! breakage / recovery.
//!
//! Why this exists: the previous outage was a silently-revoked Gmail
//! App Password. The bot kept solving Turnstile and POSTing
//! `/auth/request` (so magic-link emails were being sent), but every
//! IMAP poll then failed authentication, so no magic link could be
//! read and zero sessions were refreshed. The only signal was
//! `imap poll error: ... AUTHENTICATIONFAILED ...` lines buried in
//! the log alongside thousands of other entries.
//!
//! This monitor calls [`EmailProvider::health_check`] on a timer.
//! The default impl is a no-op (`tempmail` has no auth state); the
//! IMAP-based providers override it to do a real connect + login +
//! select. On transition Ok→Broken (or after `alert_cooldown_secs`
//! while still broken) we fire a Telegram alert. Recovery
//! (Broken→Ok) fires a one-shot "✅ recovered" alert.
//!
//! Telegram is sent directly here (not via the [`DashBus`]) because
//! this is a low-volume, high-priority operational alert that should
//! work even if the dashboard / panel are disabled.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::broadcast;
use tracing::{info, warn};

use crate::config::TelegramConfig;
use crate::email::EmailProvider;
use crate::notifications::telegram::send_throttled;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HealthState {
    Unknown,
    Ok,
    Broken,
}

/// Long-running task. Returns when `shutdown_rx` fires.
pub async fn run_health_monitor(
    provider: Arc<dyn EmailProvider + Send + Sync>,
    interval_secs: u64,
    alert_cooldown_secs: u64,
    telegram: TelegramConfig,
    mut shutdown_rx: broadcast::Receiver<()>,
) {
    // Clamp to a sane minimum so a misconfigured `interval_secs = 0`
    // can't busy-loop the probe.
    let interval = Duration::from_secs(interval_secs.max(60));
    let cooldown = Duration::from_secs(alert_cooldown_secs);

    let mut tick = tokio::time::interval(interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // `interval()` fires immediately on its first tick. We want the
    // first probe AFTER one full interval (the boot already does its
    // own probe via the existing turnstile / provider init logging).
    tick.tick().await;

    let tg_enabled = telegram.enabled
        && !telegram.bot_token.is_empty()
        && !telegram.chat_id.is_empty();

    let mut state = HealthState::Unknown;
    let mut last_alert: Option<Instant> = None;

    info!(
        provider = provider.name(),
        interval_secs = interval.as_secs(),
        cooldown_secs = cooldown.as_secs(),
        telegram = tg_enabled,
        "imap health monitor started"
    );

    loop {
        tokio::select! {
            _ = shutdown_rx.recv() => break,
            _ = tick.tick() => {
                match provider.health_check().await {
                    Ok(()) => {
                        let was_broken = matches!(state, HealthState::Broken);
                        let was_unknown = matches!(state, HealthState::Unknown);
                        state = HealthState::Ok;
                        if was_broken {
                            info!(provider = provider.name(), "imap health recovered");
                            if tg_enabled {
                                let body = format!(
                                    "<b>\u{2705} IMAP recovered</b>\nprovider: <code>{}</code>\nlogin succeeded again \u{2014} refresh flow unblocked.",
                                    provider.name()
                                );
                                if let Err(e) = send_throttled(&telegram, &body).await {
                                    warn!("imap health: telegram recovery alert failed: {e}");
                                }
                            }
                            last_alert = None;
                        } else if was_unknown {
                            // First probe after start \u2014 one info line so the
                            // operator sees the monitor is alive.
                            info!(provider = provider.name(), "imap health ok (first probe)");
                        } else {
                            // Steady-state probe \u2014 keep the log quiet.
                            tracing::debug!(provider = provider.name(), "imap health ok");
                        }
                    }
                    Err(e) => {
                        let now = Instant::now();
                        let cooldown_passed = last_alert
                            .map(|t| now.duration_since(t) >= cooldown)
                            .unwrap_or(true);
                        let just_broke = !matches!(state, HealthState::Broken);
                        warn!(
                            provider = provider.name(),
                            error = %e,
                            "imap health check FAILED"
                        );
                        if just_broke || cooldown_passed {
                            if tg_enabled {
                                let body = format!(
                                    "<b>\u{1f6a8} IMAP login FAILED</b>\nprovider: <code>{}</code>\nerror: <i>{}</i>\n\nRefresh flow is BLOCKED until this is fixed.\n\nLikely fix: regenerate the Gmail App Password (https://myaccount.google.com/apppasswords) and update <code>imap_password</code> in <code>config.toml</code>, then restart the bot.",
                                    provider.name(), e
                                );
                                if let Err(e) = send_throttled(&telegram, &body).await {
                                    warn!("imap health: telegram alert failed: {e}");
                                }
                            }
                            last_alert = Some(now);
                        }
                        state = HealthState::Broken;
                    }
                }
            }
        }
    }

    info!("imap health monitor exited");
}
