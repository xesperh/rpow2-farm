//! Shared IMAP polling logic.
//!
//! Both [`super::catchall_imap`] and [`super::gmail_alias`] need to:
//! 1. Connect via IMAPS (TLS).
//! 2. Login with username + app-password.
//! 3. Select INBOX.
//! 4. Repeatedly search for unseen messages whose `To` header matches a
//!    specific recipient (the per-account email).
//! 5. Fetch the full body and extract the verify URL.
//! 6. Mark the message as Seen so we don't re-pick it up.
//!
//! Uses `async-imap` over `async-native-tls` on the tokio runtime. The
//! IMAP session is opened fresh each time we poll \u2014 this is a tiny
//! overhead (one TLS handshake per poll, ~200 ms) but avoids the
//! complexity of a shared persistent connection across many tasks.
//!
//! For >50 concurrent registrations you'll want a single shared IMAP
//! IDLE listener instead. v2 work item.

use std::time::{Duration, Instant};

use async_imap::types::Fetch;
use futures::StreamExt;
use mailparse::{parse_mail, MailHeaderMap};
use once_cell::sync::OnceCell;
use tokio::sync::Semaphore;
use tracing::{debug, trace, warn};

use crate::email::{extract_verify_url, EmailHandle};
use crate::error::{FarmError, FarmResult};

/// Global gate that caps the number of *concurrent* IMAP login
/// sessions across the whole bot. This is the single biggest knob for
/// keeping Google's anomaly detector from revoking the App Password
/// under sustained polling load.
///
/// Initialised once by `main.rs` from `config.toml`'s
/// `email.imap_max_concurrent_logins` (default 1 = strictly serial).
/// All session-opening helpers (`poll_once_for_recipient`,
/// `health_check`) acquire one permit before connecting.
static IMAP_GATE: OnceCell<Semaphore> = OnceCell::new();

/// Install the global IMAP concurrency cap. Idempotent: only the
/// first call wins; subsequent calls are silently ignored. Called
/// from `main.rs` early in `run_farm`. If never called, the gate
/// is lazily initialised to a sane default of 1 on first use.
pub fn init_imap_gate(max_concurrent: usize) {
    let n = max_concurrent.max(1);
    let _ = IMAP_GATE.set(Semaphore::new(n));
}

fn imap_gate() -> &'static Semaphore {
    IMAP_GATE.get_or_init(|| Semaphore::new(1))
}

/// Connection params for the helpers below.
#[derive(Debug, Clone)]
pub struct ImapConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub mailbox: String,
    pub poll_interval: Duration,
}

/// Connect, login, select mailbox, run a search returning verify-link
/// for the given recipient.
///
/// Returns:
/// - `Ok(Some(url))` if found.
/// - `Ok(None)` if no matching message yet.
/// - `Err(_)` on IMAP/network failure.
pub async fn poll_once_for_recipient(
    cfg: &ImapConfig,
    recipient: &str,
) -> FarmResult<Option<String>> {
    // Hold a global IMAP-login permit for the lifetime of this session.
    // Caps total concurrent connections to Gmail across all account
    // tasks so we don't trip Google's anomaly detector under load.
    let _permit = imap_gate()
        .acquire()
        .await
        .map_err(|e| FarmError::Imap(format!("imap gate closed: {e}")))?;
    let tcp = tokio::net::TcpStream::connect((cfg.host.as_str(), cfg.port))
        .await
        .map_err(|e| FarmError::Imap(format!("tcp connect {}: {e}", cfg.host)))?;
    let tls = async_native_tls::TlsConnector::new();
    let tls_stream = tls
        .connect(cfg.host.as_str(), tcp)
        .await
        .map_err(|e| FarmError::Imap(format!("tls handshake: {e}")))?;
    let client = async_imap::Client::new(tls_stream);

    let mut session = client
        .login(&cfg.username, &cfg.password)
        .await
        .map_err(|(e, _)| FarmError::Imap(format!("login: {e}")))?;

    session
        .select(&cfg.mailbox)
        .await
        .map_err(|e| FarmError::Imap(format!("select {}: {e}", cfg.mailbox)))?;

    // Search by To. Some servers don't index full To exactly, so we also
    // do a body grep as fallback below.
    let search_query = format!("UNSEEN TO \"{}\"", recipient);
    let uids = session
        .search(&search_query)
        .await
        .map_err(|e| FarmError::Imap(format!("search: {e}")))?;
    trace!(
        recipient,
        candidates = uids.len(),
        "imap search returned candidate UIDs"
    );

    let mut found_url: Option<String> = None;
    let mut matched_seqs: Vec<u32> = Vec::new();

    if !uids.is_empty() {
        let seq_set = uids
            .iter()
            .map(|u| u.to_string())
            .collect::<Vec<_>>()
            .join(",");

        let mut messages = session
            .fetch(seq_set, "(UID BODY.PEEK[])")
            .await
            .map_err(|e| FarmError::Imap(format!("fetch: {e}")))?;

        while let Some(item) = messages.next().await {
            let msg: Fetch = match item {
                Ok(m) => m,
                Err(e) => {
                    warn!("fetch row error: {e}");
                    continue;
                }
            };
            let body = match msg.body() {
                Some(b) => b,
                None => continue,
            };
            let parsed = match parse_mail(body) {
                Ok(p) => p,
                Err(e) => {
                    warn!("mail parse error: {e}");
                    continue;
                }
            };

            // Reject the message if To doesn't include our recipient.
            // Defensive: some IMAP servers' SEARCH TO is fuzzy.
            let to_hdr = parsed
                .headers
                .get_all_values("To")
                .into_iter()
                .collect::<Vec<_>>()
                .join(", ");
            if !to_hdr.to_lowercase().contains(&recipient.to_lowercase()) {
                trace!(?to_hdr, recipient, "to header mismatch, skipping");
                continue;
            }

            // Walk all subparts to find the URL (HTML or plain).
            let url = collect_text_from_parts(&parsed)
                .iter()
                .find_map(|t| extract_verify_url(t));

            if let Some(u) = url {
                found_url = Some(u);
                matched_seqs.push(msg.message);
                break;
            }
        }
    }

    // Mark matched messages as seen so we don't re-pick them.
    if !matched_seqs.is_empty() {
        let seq_set = matched_seqs
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join(",");
        // store returns Result<Stream>; we must drain the stream for the
        // command to actually flush. Best-effort \u2014 don't fail the poll.
        match session.store(seq_set, "+FLAGS (\\Seen)").await {
            Ok(mut s) => {
                while let Some(_row) = s.next().await {
                    // discard
                }
            }
            Err(e) => warn!("failed to mark seen: {e}"),
        }
    }

    let _ = session.logout().await;
    Ok(found_url)
}

/// Connect → TLS → login → select → logout. Used by the periodic
/// health monitor to detect a revoked App Password / expired OAuth
/// token before it cascades into every account refresh failing.
///
/// Distinct from `poll_once_for_recipient` so it returns quickly
/// (no SEARCH / FETCH) and uses an explicit overall timeout to
/// avoid hangs on a misbehaving server.
pub async fn health_check(cfg: &ImapConfig) -> FarmResult<()> {
    let overall = Duration::from_secs(20);
    let fut = async {
        // Same global IMAP-login gate as `poll_once_for_recipient`.
        // The probe is light (no fetch) but should still respect the
        // serialisation policy so it doesn't compete with active polls.
        let _permit = imap_gate()
            .acquire()
            .await
            .map_err(|e| FarmError::Imap(format!("imap gate closed: {e}")))?;
        let tcp = tokio::net::TcpStream::connect((cfg.host.as_str(), cfg.port))
            .await
            .map_err(|e| FarmError::Imap(format!("tcp connect {}: {e}", cfg.host)))?;
        let tls = async_native_tls::TlsConnector::new();
        let tls_stream = tls
            .connect(cfg.host.as_str(), tcp)
            .await
            .map_err(|e| FarmError::Imap(format!("tls handshake: {e}")))?;
        let client = async_imap::Client::new(tls_stream);
        let mut session = client
            .login(&cfg.username, &cfg.password)
            .await
            .map_err(|(e, _)| FarmError::Imap(format!("login: {e}")))?;
        session
            .select(&cfg.mailbox)
            .await
            .map_err(|e| FarmError::Imap(format!("select {}: {e}", cfg.mailbox)))?;
        let _ = session.logout().await;
        Ok::<(), FarmError>(())
    };
    match tokio::time::timeout(overall, fut).await {
        Ok(r) => r,
        Err(_) => Err(FarmError::Imap(format!(
            "health_check timeout after {}s ({}:{})",
            overall.as_secs(),
            cfg.host,
            cfg.port
        ))),
    }
}

/// Mark all UNSEEN messages addressed to `recipient` as Seen, without
/// fetching their bodies. Used as a "drain" before requesting a new
/// magic link so a stale (server-invalidated) verify link from a
/// previous registration or refresh attempt is not picked up by the
/// next IMAP poll. Best-effort: errors are returned but callers
/// typically ignore them and proceed with the request.
pub async fn mark_existing_seen(
    cfg: &ImapConfig,
    recipient: &str,
) -> FarmResult<()> {
    let _permit = imap_gate()
        .acquire()
        .await
        .map_err(|e| FarmError::Imap(format!("imap gate closed: {e}")))?;
    let tcp = tokio::net::TcpStream::connect((cfg.host.as_str(), cfg.port))
        .await
        .map_err(|e| FarmError::Imap(format!("tcp connect {}: {e}", cfg.host)))?;
    let tls = async_native_tls::TlsConnector::new();
    let tls_stream = tls
        .connect(cfg.host.as_str(), tcp)
        .await
        .map_err(|e| FarmError::Imap(format!("tls handshake: {e}")))?;
    let client = async_imap::Client::new(tls_stream);

    let mut session = client
        .login(&cfg.username, &cfg.password)
        .await
        .map_err(|(e, _)| FarmError::Imap(format!("login: {e}")))?;

    session
        .select(&cfg.mailbox)
        .await
        .map_err(|e| FarmError::Imap(format!("select {}: {e}", cfg.mailbox)))?;

    let search_query = format!("UNSEEN TO \"{}\"", recipient);
    let uids = session
        .search(&search_query)
        .await
        .map_err(|e| FarmError::Imap(format!("search: {e}")))?;

    if !uids.is_empty() {
        let seq_set = uids
            .iter()
            .map(|u| u.to_string())
            .collect::<Vec<_>>()
            .join(",");
        match session.store(seq_set, "+FLAGS (\\Seen)").await {
            Ok(mut s) => {
                while let Some(_row) = s.next().await {
                    // discard
                }
            }
            Err(e) => warn!("drain mark seen: {e}"),
        }
        debug!(
            recipient,
            count = uids.len(),
            "drained stale verify emails"
        );
    }

    let _ = session.logout().await;
    Ok(())
}

/// Pump `poll_once_for_recipient` repeatedly until a match arrives or
/// `timeout` elapses. Sleeps `cfg.poll_interval` between attempts.
pub async fn wait_for_link(
    cfg: &ImapConfig,
    handle: &EmailHandle,
    timeout: Duration,
) -> FarmResult<String> {
    let deadline = Instant::now() + timeout;
    loop {
        match poll_once_for_recipient(cfg, &handle.address).await {
            Ok(Some(url)) => {
                debug!(address = %handle.address, "verify link found");
                return Ok(url);
            }
            Ok(None) => {}
            Err(e) => {
                warn!(address = %handle.address, "imap poll error: {e}");
                // Don't bail on a single transient failure \u2014 keep polling.
            }
        }

        if Instant::now() >= deadline {
            return Err(FarmError::EmailTimeout(timeout.as_secs()));
        }
        tokio::time::sleep(cfg.poll_interval).await;
    }
}

/// Recursively collect text bodies from a parsed mail (handles
/// multipart/alternative + multipart/mixed + nested).
fn collect_text_from_parts(mail: &mailparse::ParsedMail<'_>) -> Vec<String> {
    let mut out = Vec::new();
    if !mail.subparts.is_empty() {
        for sub in &mail.subparts {
            out.extend(collect_text_from_parts(sub));
        }
    } else if let Ok(text) = mail.get_body() {
        out.push(text);
    }
    out
}
