//! Per-account HTTP client wrapper around `reqwest`.
//!
//! Each `Rpow2Client` owns:
//! - A `reqwest::Client` configured with HTTP/2 + cookie store + the
//!   account's User-Agent.
//! - A handle to a `cookie_store::CookieStoreMutex` so we can serialise
//!   the `rpow_session` cookie back into `state.json` after login.
//!
//! The client retries transient errors (5xx + network timeouts) using
//! exponential backoff with jitter. 401/403/429 are surfaced verbatim
//! so the orchestrator can react (mark dead / back off).

use std::sync::Arc;
use std::time::Duration;

use reqwest::{
    header::{HeaderMap, HeaderValue, COOKIE, USER_AGENT},
    Client, Method, Response, StatusCode,
};
use serde::{de::DeserializeOwned, Serialize};

use crate::config::RetryConfig;
use crate::error::{FarmError, FarmResult};

use super::types::ApiErrorBody;

#[derive(Clone)]
pub struct Rpow2Client {
    inner: Client,
    api_base: Arc<str>,
    user_agent: Arc<str>,
    /// rpow_session cookie value (without the `rpow_session=` prefix).
    /// Wrapped so we can swap it after a successful login without
    /// rebuilding the underlying `Client`.
    session_cookie: Arc<parking_lot::RwLock<Option<String>>>,
    retry: RetryConfig,
}

impl Rpow2Client {
    pub fn new(
        api_base: &str,
        user_agent: &str,
        initial_cookie: Option<String>,
        retry: RetryConfig,
    ) -> FarmResult<Self> {
        let inner = Client::builder()
            .user_agent(user_agent)
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            .pool_idle_timeout(Some(Duration::from_secs(90)))
            .http2_keep_alive_interval(Some(Duration::from_secs(30)))
            .http2_keep_alive_while_idle(true)
            // We do NOT use reqwest's cookie jar because the api server
            // sets the cookie under domain=api.rpow2.com but we want to
            // also persist it ourselves. We manage the cookie manually.
            .build()
            .map_err(FarmError::Network)?;
        Ok(Self {
            inner,
            api_base: Arc::from(api_base.trim_end_matches('/')),
            user_agent: Arc::from(user_agent),
            session_cookie: Arc::new(parking_lot::RwLock::new(initial_cookie)),
            retry,
        })
    }

    /// Replace the active session cookie (e.g. after fresh login).
    pub fn set_session_cookie(&self, value: Option<String>) {
        *self.session_cookie.write() = value;
    }

    /// Snapshot the current session cookie value.
    pub fn session_cookie(&self) -> Option<String> {
        self.session_cookie.read().clone()
    }

    pub fn user_agent(&self) -> &str {
        &self.user_agent
    }

    fn build_headers(&self) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(USER_AGENT, HeaderValue::from_str(&self.user_agent).unwrap());
        if let Some(value) = self.session_cookie.read().clone() {
            // Cookie header expects `name=value`. We accept either form
            // from the user (`rpow_session=xxx` or just `xxx`).
            let header_val = if value.contains('=') {
                value
            } else {
                format!("rpow_session={value}")
            };
            if let Ok(hv) = HeaderValue::from_str(&header_val) {
                h.insert(COOKIE, hv);
            }
        }
        h
    }

    async fn request_inner<B: Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> FarmResult<Response> {
        let url = format!("{}{}", self.api_base, path);
        let mut req = self
            .inner
            .request(method, &url)
            .headers(self.build_headers());
        if let Some(body) = body {
            req = req.json(body);
        }
        Ok(req.send().await?)
    }

    /// Execute an API call and decode JSON body. Retries transient errors.
    pub async fn call_json<B, R>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> FarmResult<R>
    where
        B: Serialize + ?Sized,
        R: DeserializeOwned,
    {
        let resp = self.call(method, path, body).await?;
        let status = resp.status();
        if status == StatusCode::NO_CONTENT {
            // Empty body \u2014 try to deserialise from `null`. Caller decides.
            return serde_json::from_str("null").map_err(FarmError::Json);
        }
        let bytes = resp.bytes().await?;
        serde_json::from_slice(&bytes).map_err(FarmError::Json)
    }

    /// Execute an API call and return the raw response (after retry logic).
    pub async fn call<B: Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> FarmResult<Response> {
        let mut attempt: u32 = 0;
        let mut backoff_ms = self.retry.initial_backoff_ms;
        loop {
            attempt += 1;
            match self.request_inner(method.clone(), path, body).await {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        return Ok(resp);
                    }
                    // Decode rpow2's error envelope verbatim.
                    let bytes = resp.bytes().await?;
                    let raw = String::from_utf8_lossy(&bytes).to_string();
                    let parsed: Option<ApiErrorBody> = serde_json::from_slice(&bytes).ok();
                    let summary = parsed
                        .as_ref()
                        .and_then(|e| e.message.clone().or_else(|| e.error.clone()))
                        .unwrap_or_else(|| raw.clone());

                    let err = match status.as_u16() {
                        401 => FarmError::Unauthorized,
                        429 => FarmError::RateLimited {
                            retry_after_ms: 30_000,
                        },
                        s if s >= 500 => FarmError::Api {
                            status: s,
                            body: summary,
                        },
                        s => FarmError::Api {
                            status: s,
                            body: summary,
                        },
                    };
                    if err.is_transient() && attempt < self.retry.max_attempts {
                        sleep_with_jitter(backoff_ms, self.retry.backoff_jitter).await;
                        backoff_ms = bump_backoff(backoff_ms, &self.retry);
                        continue;
                    }
                    return Err(err);
                }
                Err(err) => {
                    if attempt < self.retry.max_attempts && err.is_transient() {
                        sleep_with_jitter(backoff_ms, self.retry.backoff_jitter).await;
                        backoff_ms = bump_backoff(backoff_ms, &self.retry);
                        continue;
                    }
                    return Err(err);
                }
            }
        }
    }

    /// Special-case: GET /auth/verify is the only endpoint where we WANT
    /// to capture the `Set-Cookie` response. We do it here so the cookie
    /// is bound to the same client instance that will be used for mining.
    ///
    /// We use a separate one-off client with `redirect=none` because
    /// rpow2 may 302-redirect to `https://rpow2.com/` after a successful
    /// verify, and following the redirect would lose the original
    /// response's `Set-Cookie` header.
    pub async fn verify_link(&self, full_url: &str) -> FarmResult<String> {
        let one_off = Client::builder()
            .user_agent(self.user_agent.as_ref())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(FarmError::Network)?;
        let resp = one_off
            .get(full_url)
            .header(USER_AGENT, self.user_agent.as_ref())
            .send()
            .await?;

        let status = resp.status();
        // Capture cookies from the response BEFORE we consume the body.
        let cookie_value = resp
            .headers()
            .get_all("set-cookie")
            .iter()
            .find_map(|h| {
                let s = h.to_str().ok()?;
                let first = s.split(';').next()?.trim();
                if let Some(rest) = first.strip_prefix("rpow_session=") {
                    Some(rest.to_string())
                } else {
                    None
                }
            });

        if !status.is_success() && status != StatusCode::FOUND && status != StatusCode::SEE_OTHER {
            let bytes = resp.bytes().await.unwrap_or_default();
            let raw = String::from_utf8_lossy(&bytes).to_string();
            let parsed: Option<ApiErrorBody> = serde_json::from_slice(&bytes).ok();
            let summary = parsed
                .and_then(|e| e.message.or(e.error))
                .unwrap_or_else(|| raw.clone());
            if status.as_u16() == 400 && summary.to_lowercase().contains("invalid") {
                return Err(FarmError::VerifyLinkExpired);
            }
            return Err(FarmError::Api {
                status: status.as_u16(),
                body: summary,
            });
        }

        let cookie =
            cookie_value.ok_or_else(|| FarmError::Auth("verify response had no Set-Cookie".into()))?;
        self.set_session_cookie(Some(cookie.clone()));
        Ok(cookie)
    }
}

fn bump_backoff(current: u64, cfg: &RetryConfig) -> u64 {
    let next = (current as f64 * cfg.backoff_multiplier).round() as u64;
    next.min(cfg.max_backoff_ms)
}

async fn sleep_with_jitter(base_ms: u64, jitter: f64) {
    use rand::Rng;
    let jitter = jitter.clamp(0.0, 1.0);
    let delta = (base_ms as f64 * jitter) as u64;
    let span = delta.saturating_mul(2);
    let extra = if span == 0 {
        0
    } else {
        rand::thread_rng().gen_range(0..=span)
    };
    let total = base_ms.saturating_add(extra).saturating_sub(delta);
    tokio::time::sleep(Duration::from_millis(total)).await;
}
