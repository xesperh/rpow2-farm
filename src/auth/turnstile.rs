//! Client for the Turnstile solver sidecar.
//!
//! The bot farm itself runs on a VPS IP which Cloudflare distrusts, so
//! in-process captcha solving is not feasible. Instead we rely on an
//! external HTTP service (typically `turnstile-solver/solver.py` run on
//! a residential / home IP) that launches Camoufox, lets the Turnstile
//! widget auto-solve with a real browser fingerprint, and hands the
//! token back over HTTP.
//!
//! Expected contract (see `turnstile-solver/solver.py`):
//!
//! ```http
//! POST /solve
//! Content-Type: application/json
//! { "sitekey": "0x4AAA...", "url": "https://rpow2.com", "timeout_ms": 60000 }
//!
//! => 200 OK
//! { "token": "0.xxxxx", "solved_in_ms": 2345 }
//! ```
//!
//! The endpoint is configured via `[turnstile]` in `config.toml`. Empty
//! `endpoint_url` disables integration (registration / refresh then
//! fails cleanly with an error the caller can log).

use std::time::Duration;

use reqwest::Client;
use serde::{Deserialize, Serialize};

use crate::config::TurnstileConfig;
use crate::error::{FarmError, FarmResult};

#[derive(Debug, Clone, Serialize)]
struct SolveRequest<'a> {
    sitekey: &'a str,
    url: &'a str,
    action: &'a str,
    timeout_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SolveResponse {
    pub token: String,
    #[serde(default)]
    pub solved_in_ms: u64,
}

/// Acquire a Turnstile token from the configured solver sidecar.
///
/// Short-circuits with `FarmError::Config` if the endpoint is not set;
/// returns `FarmError::Network`/`Auth` on HTTP / parsing failures.
pub async fn solve(cfg: &TurnstileConfig, action: &str) -> FarmResult<SolveResponse> {
    if !cfg.enabled {
        return Err(FarmError::Config(
            "turnstile solver not enabled (set turnstile.enabled = true and point endpoint_url at the sidecar)".into(),
        ));
    }
    let endpoint = cfg.endpoint_url.trim();
    if endpoint.is_empty() {
        return Err(FarmError::Config(
            "turnstile.endpoint_url is empty".into(),
        ));
    }

    // Build an HTTP client with a request timeout big enough for one
    // slow Camoufox cold-start (reuse across calls kept hot by the
    // sidecar is typically < 5 s; we give a generous ceiling).
    let client = Client::builder()
        .timeout(Duration::from_millis(cfg.client_timeout_ms))
        .build()
        .map_err(|e| FarmError::Auth(format!("turnstile client build: {e}")))?;

    let body = SolveRequest {
        sitekey: &cfg.sitekey,
        url: &cfg.page_url,
        action,
        timeout_ms: cfg.solve_timeout_ms,
    };

    let url = format!("{}/solve", endpoint.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .map_err(FarmError::Network)?;

    let status = resp.status();
    let text = resp.text().await.map_err(FarmError::Network)?;
    if !status.is_success() {
        return Err(FarmError::Auth(format!(
            "turnstile solver returned {}: {}",
            status.as_u16(),
            trim_body(&text, 300)
        )));
    }

    let parsed: SolveResponse = serde_json::from_str(&text).map_err(|e| {
        FarmError::Auth(format!(
            "turnstile solver response not JSON ({e}): {}",
            trim_body(&text, 300)
        ))
    })?;
    if parsed.token.len() < 20 {
        return Err(FarmError::Auth(format!(
            "turnstile solver returned suspiciously short token (len {})",
            parsed.token.len()
        )));
    }
    Ok(parsed)
}

/// Quick health probe against the sidecar; used for startup logging so
/// the user sees a clear "solver is reachable / not reachable" message.
pub async fn health(cfg: &TurnstileConfig) -> FarmResult<bool> {
    if !cfg.enabled || cfg.endpoint_url.trim().is_empty() {
        return Ok(false);
    }
    let client = Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| FarmError::Auth(format!("turnstile client build: {e}")))?;
    let url = format!(
        "{}/health",
        cfg.endpoint_url.trim().trim_end_matches('/')
    );
    match client.get(&url).send().await {
        Ok(resp) if resp.status().is_success() => Ok(true),
        Ok(resp) => Err(FarmError::Auth(format!(
            "turnstile health returned {}",
            resp.status().as_u16()
        ))),
        Err(e) => Err(FarmError::Network(e)),
    }
}

fn trim_body(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        format!("{}...", &s[..max])
    }
}
