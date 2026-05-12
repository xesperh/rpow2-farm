//! Adaptive global backoff for upstream 503 / 502 / 504 waves.
//!
//! When the rpow2 origin server starts rejecting our IP with 5xx responses
//! (typically a per-IP rate limit kicking in after sustained mining
//! traffic), continuing to hammer it at full rate just keeps the IP
//! pinned in the rate-limit window indefinitely. The classic fix is to
//! pause ALL mining for a cooldown period so the server's rate-limit
//! window expires, then resume.
//!
//! [`GlobalThrottle`] implements that pattern:
//!
//! 1. Each completed HTTP request to the rpow2 API is reported via
//!    [`GlobalThrottle::report_success`] or [`GlobalThrottle::report_overload`].
//! 2. The throttle keeps a sliding window of recent outcomes
//!    (`window_secs`, default 60s).
//! 3. When the overload ratio in the window exceeds `trigger_pct`
//!    (default 0.6 = 60%) AND we have at least `min_samples` (default
//!    20) samples in the window, all account loops are paused for
//!    `pause_secs` (default 180s = 3 min) by setting `paused_until`.
//! 4. Account loops call [`GlobalThrottle::wait_if_paused`] at the top
//!    of each mining iteration; they sleep until the pause expires.
//! 5. After the pause, the window resets and detection resumes.
//!
//! The whole design is opt-in via [`ThrottleConfig::enabled`]; when
//! disabled, all methods are zero-cost no-ops so we keep the previous
//! per-account independent behaviour for users who prefer it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};
use tracing::{info, warn};

/// User-tunable knobs for [`GlobalThrottle`].
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ThrottleConfig {
    /// Master switch. When false, all throttle calls are no-ops and
    /// account loops behave exactly as they did pre-throttle.
    #[serde(default = "default_enabled")]
    pub enabled: bool,

    /// Length of the sliding window over which overload ratio is
    /// computed, in seconds. Smaller = faster reaction but noisier.
    #[serde(default = "default_window_secs")]
    pub window_secs: u64,

    /// Minimum number of (overload + success) samples that must fall
    /// inside the window before the throttle is allowed to trigger.
    /// Prevents false positives during the first few seconds after
    /// process start when only a handful of requests have completed.
    #[serde(default = "default_min_samples")]
    pub min_samples: u64,

    /// Fraction of overloads (5xx) over total samples that triggers a
    /// pause. 0.0..=1.0. Default 0.6 means "if more than 60% of the
    /// last `window_secs` worth of requests came back as 5xx, pause".
    #[serde(default = "default_trigger_pct")]
    pub trigger_pct: f64,

    /// How long to pause all mining when the trigger fires, in
    /// seconds. The window is reset on trigger so we can immediately
    /// re-evaluate after the pause expires (instead of carrying
    /// stale 5xx samples into the next decision).
    #[serde(default = "default_pause_secs")]
    pub pause_secs: u64,

    /// Maximum pause duration, in seconds. If the trigger fires again
    /// while still close to a previous pause, `pause_secs` is doubled
    /// (up to this cap) — exponential back-pressure for persistent
    /// blocks. Set equal to `pause_secs` to disable escalation.
    #[serde(default = "default_max_pause_secs")]
    pub max_pause_secs: u64,

    /// Anti-thundering-herd jitter window applied AFTER a pause expires.
    /// Each account loop sleeps an extra random 0..`resume_jitter_secs`
    /// seconds before issuing its first post-pause request, so all N
    /// loops don't slam the upstream simultaneously and instantly
    /// re-trigger the pause. Set to 0 to disable. Default 30 s spreads
    /// 200 accounts at ~7 req/s on resume — well under the rate limit.
    #[serde(default = "default_resume_jitter_secs")]
    pub resume_jitter_secs: u64,

    /// Token-bucket steady-state rate limit for outgoing /challenge
    /// requests, in requests-per-second. The rpow2 nginx edge enforces
    /// `limit_req_zone` at 2 req/s per IP for /challenge with burst 5;
    /// we self-cap below that (default 1.5 rps) so the server never
    /// 503s us in the first place. Set to 0 to disable rate limiting.
    #[serde(default = "default_challenge_rps")]
    pub challenge_rps: f64,

    /// Burst capacity for the /challenge token bucket. Bot can fire
    /// up to this many /challenge requests back-to-back when the
    /// bucket is full (e.g. just after process start), then steady-
    /// state rate kicks in. Should be ≤ nginx burst (5). Default 3.
    #[serde(default = "default_challenge_burst")]
    pub challenge_burst: u64,

    /// Token-bucket steady-state rate limit for outgoing /mint
    /// requests, in requests-per-second. Server has BOTH a 2 rps
    /// nginx limit AND a Fastify in-app limiter (10/min per worker).
    /// With ~4 workers Fastify caps us at ~0.67 rps — we default to
    /// 0.6 rps to stay safely under it. Set to 0 to disable.
    #[serde(default = "default_mint_rps")]
    pub mint_rps: f64,

    /// Burst capacity for the /mint token bucket. Default 2 — small
    /// burst so we don't accidentally trip the Fastify per-process
    /// limiter on process start.
    #[serde(default = "default_mint_burst")]
    pub mint_burst: u64,
}

fn default_enabled() -> bool {
    true
}
fn default_window_secs() -> u64 {
    60
}
fn default_min_samples() -> u64 {
    20
}
fn default_trigger_pct() -> f64 {
    0.6
}
fn default_pause_secs() -> u64 {
    180
}
fn default_max_pause_secs() -> u64 {
    900
}
fn default_resume_jitter_secs() -> u64 {
    30
}
fn default_challenge_rps() -> f64 {
    1.5
}
fn default_challenge_burst() -> u64 {
    3
}
fn default_mint_rps() -> f64 {
    0.6
}
fn default_mint_burst() -> u64 {
    2
}

impl Default for ThrottleConfig {
    fn default() -> Self {
        Self {
            enabled: default_enabled(),
            window_secs: default_window_secs(),
            min_samples: default_min_samples(),
            trigger_pct: default_trigger_pct(),
            pause_secs: default_pause_secs(),
            max_pause_secs: default_max_pause_secs(),
            resume_jitter_secs: default_resume_jitter_secs(),
            challenge_rps: default_challenge_rps(),
            challenge_burst: default_challenge_burst(),
            mint_rps: default_mint_rps(),
            mint_burst: default_mint_burst(),
        }
    }
}

/// Internal mutable state guarded by the RwLock.
struct State {
    /// Start of the current sliding window. Reset on trigger or on
    /// natural window expiry.
    window_start: Instant,
    /// Count of 5xx responses observed inside the current window.
    overload: u64,
    /// Count of successful (2xx) responses observed inside the current
    /// window. Other errors (4xx auth issues, network timeouts) are
    /// not counted in either bucket since they don't indicate
    /// upstream-overload state.
    success: u64,
    /// If `Some`, no account loop should make another request until
    /// this instant. None = no active pause.
    paused_until: Option<Instant>,
    /// Last `pause_secs` actually applied. Doubled on consecutive
    /// triggers up to `max_pause_secs` (exponential back-pressure).
    /// Reset to `cfg.pause_secs` after a successful window passes
    /// without re-triggering.
    last_pause_secs: u64,
    /// How many times we've triggered a pause since process start.
    /// Surfaced via [`GlobalThrottle::stats`] for diagnostics.
    pause_count: u64,
}

impl State {
    fn new(cfg: &ThrottleConfig) -> Self {
        Self {
            window_start: Instant::now(),
            overload: 0,
            success: 0,
            paused_until: None,
            last_pause_secs: cfg.pause_secs,
            pause_count: 0,
        }
    }

    fn reset_window(&mut self) {
        self.window_start = Instant::now();
        self.overload = 0;
        self.success = 0;
    }
}

/// Snapshot view of throttle state for observability.
#[derive(Debug, Clone)]
pub struct ThrottleStats {
    pub enabled: bool,
    pub overload_in_window: u64,
    pub success_in_window: u64,
    pub window_age_secs: u64,
    pub paused_remaining_secs: u64,
    pub pause_count: u64,
    pub last_pause_secs: u64,
}

/// Async token bucket. Refills at a constant `rate_per_sec`, capped at
/// `capacity`. [`RateBucket::acquire`] consumes one token, blocking if
/// necessary until one is available. Designed to be shared across many
/// tasks via `Arc<RateBucket>` — the internal `Mutex` is held during
/// the sleep so token emission is strictly serialised, which is what
/// we want when enforcing a server-imposed per-IP rate limit.
///
/// When `rate_per_sec <= 0.0` the bucket is disabled and `acquire` is a
/// zero-cost no-op (used to opt out of rate limiting in tests / dev).
struct RateBucket {
    /// Maximum number of tokens the bucket holds. A "burst" of up to
    /// this many requests can fire back-to-back when the bucket is
    /// full; the steady-state rate is `rate_per_sec`.
    capacity: f64,
    /// Continuous refill rate. 0.0 means "disabled".
    rate_per_sec: f64,
    /// Mutable state. `tokio::sync::Mutex` is intentional — we sleep
    /// while holding the lock to serialise emission across tasks.
    state: Mutex<RateBucketState>,
}

struct RateBucketState {
    /// Current token count. Float so partial-token refill works.
    tokens: f64,
    /// Last time we recomputed `tokens`. On every `acquire` we refill
    /// `(now - last_refill) * rate_per_sec` tokens and bump this.
    last_refill: Instant,
}

impl RateBucket {
    fn new(rate_per_sec: f64, capacity: u64) -> Self {
        let capacity = capacity.max(1) as f64;
        let rate_per_sec = rate_per_sec.max(0.0);
        Self {
            capacity,
            rate_per_sec,
            state: Mutex::new(RateBucketState {
                tokens: capacity, // start full so first burst goes through immediately
                last_refill: Instant::now(),
            }),
        }
    }

    /// Block until one token is available, then consume it.
    /// No-op when the bucket is disabled (`rate_per_sec == 0`).
    async fn acquire(&self) {
        if self.rate_per_sec <= 0.0 {
            return;
        }
        let mut s = self.state.lock().await;
        loop {
            let now = Instant::now();
            let elapsed = now.duration_since(s.last_refill).as_secs_f64();
            // Refill: clamp at capacity so idle time doesn't grow tokens unboundedly.
            s.tokens = (s.tokens + elapsed * self.rate_per_sec).min(self.capacity);
            s.last_refill = now;
            if s.tokens >= 1.0 {
                s.tokens -= 1.0;
                return;
            }
            // Not enough tokens. Sleep until we'll have exactly one.
            // Holding the mutex during the sleep is intentional — it
            // serialises all callers, which is what enforces the
            // aggregate rate limit across the whole bot.
            let need = 1.0 - s.tokens;
            let wait_secs = need / self.rate_per_sec;
            tokio::time::sleep(Duration::from_secs_f64(wait_secs)).await;
            // Loop back: recompute (now will have advanced by wait_secs).
        }
    }
}

/// Thread-safe shared throttle. Hand `Arc<GlobalThrottle>` to every
/// account-loop task; calls are non-blocking on the hot path (a single
/// RwLock read for `wait_if_paused`).
///
/// Owns two [`RateBucket`]s — one for /challenge, one for /mint — so
/// the bot self-limits its outgoing request rate to stay under the
/// rpow2 origin's per-IP nginx rate limits and Fastify in-app limits.
pub struct GlobalThrottle {
    cfg: ThrottleConfig,
    state: RwLock<State>,
    challenge_bucket: RateBucket,
    mint_bucket: RateBucket,
}

impl GlobalThrottle {
    pub fn new(cfg: ThrottleConfig) -> Arc<Self> {
        let state = State::new(&cfg);
        let challenge_bucket = RateBucket::new(cfg.challenge_rps, cfg.challenge_burst);
        let mint_bucket = RateBucket::new(cfg.mint_rps, cfg.mint_burst);
        Arc::new(Self {
            cfg,
            state: RwLock::new(state),
            challenge_bucket,
            mint_bucket,
        })
    }

    /// Block (sleep) if the throttle is currently in a pause window.
    /// Returns immediately if not paused. This is the hot path: every
    /// mining loop iteration calls it before issuing any HTTP request.
    ///
    /// When a pause is active, each waiting task sleeps until the pause
    /// expires PLUS a small per-task random jitter (0..`resume_jitter_secs`).
    /// Without this jitter, all N account loops would resume on the same
    /// millisecond and slam the upstream with N concurrent /challenge
    /// requests, instantly re-triggering the throttle (thundering herd).
    /// The jitter spreads resumes over a short window so the re-warm is
    /// gradual, giving the server's per-IP rate-limit window a chance to
    /// fully drain before traffic ramps back up.
    pub async fn wait_if_paused(&self) {
        if !self.cfg.enabled {
            return;
        }
        // Snapshot under read lock — release the lock before sleeping
        // so other tasks can keep reading concurrently.
        let until_opt = {
            let s = self.state.read().await;
            s.paused_until
        };
        if let Some(until) = until_opt {
            let now = Instant::now();
            if now < until {
                let remaining = until - now;
                tokio::time::sleep(remaining).await;
            }
            // Post-resume staggered ramp-up: anti-thundering-herd jitter.
            let jitter_secs = self.cfg.resume_jitter_secs;
            if jitter_secs > 0 {
                let jitter_ms = {
                    use rand::Rng;
                    let max_ms = jitter_secs.saturating_mul(1000);
                    rand::thread_rng().gen_range(0..=max_ms)
                };
                if jitter_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(jitter_ms)).await;
                }
            }
        }
    }

    /// Acquire a slot to perform a /challenge request. Blocks until
    /// the global pause is clear AND a token is available in the
    /// /challenge rate bucket. Call this immediately before
    /// `client.challenge().await`.
    ///
    /// We check the pause BOTH before and after acquiring a bucket
    /// token. Reason: with 200 account loops queueing for the shared
    /// bucket, many tasks can be blocked inside `bucket.acquire` when
    /// a 5xx-wave pause triggers. Without the second check, those
    /// queued tasks would wake up with a token and immediately fire
    /// requests during the pause window — defeating the whole point
    /// of pausing. The post-acquire re-check ensures no request is
    /// emitted once the pause is active, at the cost of "wasting"
    /// a few bucket tokens (which is fine — bucket refills during
    /// the pause anyway).
    pub async fn acquire_challenge_slot(&self) {
        if !self.cfg.enabled {
            return;
        }
        // 1. Honour any active 5xx-wave pause.
        self.wait_if_paused().await;
        // 2. Queue for a token under the steady-state rate limit.
        self.challenge_bucket.acquire().await;
        // 3. Re-check pause: it may have triggered WHILE we were
        //    blocked at (2). See doc-comment rationale above.
        self.wait_if_paused().await;
    }

    /// Acquire a slot to perform a /mint request. Blocks until the
    /// global pause is clear AND a token is available in the /mint
    /// rate bucket. Call this immediately before `client.mint().await`.
    /// Same pre/post pause-check pattern as [`acquire_challenge_slot`].
    pub async fn acquire_mint_slot(&self) {
        if !self.cfg.enabled {
            return;
        }
        self.wait_if_paused().await;
        self.mint_bucket.acquire().await;
        self.wait_if_paused().await;
    }

    /// Report a successful (HTTP 2xx) request to the rpow2 API.
    pub async fn report_success(&self) {
        if !self.cfg.enabled {
            return;
        }
        let mut s = self.state.write().await;
        Self::roll_window_if_needed(&mut s, &self.cfg);
        s.success = s.success.saturating_add(1);
        // Successful samples never trigger a pause, but they DO count
        // toward `min_samples` so the trigger evaluation has enough
        // data. Re-evaluate just in case (cheap).
        Self::maybe_trigger(&mut s, &self.cfg);
    }

    /// Report an overload (HTTP 5xx) response from the rpow2 API.
    pub async fn report_overload(&self) {
        if !self.cfg.enabled {
            return;
        }
        let mut s = self.state.write().await;
        Self::roll_window_if_needed(&mut s, &self.cfg);
        s.overload = s.overload.saturating_add(1);
        Self::maybe_trigger(&mut s, &self.cfg);
    }

    /// Diagnostic snapshot. Cheap; takes the read lock briefly.
    pub async fn stats(&self) -> ThrottleStats {
        let s = self.state.read().await;
        let now = Instant::now();
        let paused_remaining_secs = s
            .paused_until
            .map(|t| t.saturating_duration_since(now).as_secs())
            .unwrap_or(0);
        ThrottleStats {
            enabled: self.cfg.enabled,
            overload_in_window: s.overload,
            success_in_window: s.success,
            window_age_secs: s.window_start.elapsed().as_secs(),
            paused_remaining_secs,
            pause_count: s.pause_count,
            last_pause_secs: s.last_pause_secs,
        }
    }

    /// If the current sliding window has aged out, reset its counters.
    /// Called from inside the write-lock, so no extra synchronisation
    /// needed.
    fn roll_window_if_needed(s: &mut State, cfg: &ThrottleConfig) {
        if s.window_start.elapsed() >= Duration::from_secs(cfg.window_secs) {
            // Natural window expiry without any trigger means upstream
            // is healthy — reset escalation back to the configured
            // baseline so the next pause (if it happens) starts at the
            // shortest duration.
            s.last_pause_secs = cfg.pause_secs;
            s.reset_window();
        }
    }

    /// Decide whether to enter (or extend) a pause based on current
    /// window stats. Called on every report_*. Cheap when we're not
    /// near the threshold.
    fn maybe_trigger(s: &mut State, cfg: &ThrottleConfig) {
        // Already paused → don't stack pauses on top of an existing
        // one. The next trigger evaluation only happens after the
        // pause expires and the window has accumulated fresh samples.
        if let Some(until) = s.paused_until {
            if Instant::now() < until {
                return;
            }
            // Pause has expired; clear it and let the next sample
            // start a fresh evaluation.
            s.paused_until = None;
            s.reset_window();
            return;
        }

        let total = s.overload.saturating_add(s.success);
        if total < cfg.min_samples {
            return;
        }

        let pct = s.overload as f64 / total as f64;
        if pct < cfg.trigger_pct {
            return;
        }

        // Trigger! Decide pause duration with exponential back-pressure
        // — if we just paused recently and we're triggering again,
        // double the pause up to `max_pause_secs`. Note: `last_pause_secs`
        // is only reset back to baseline when a window passes without
        // a trigger (see `roll_window_if_needed`).
        let pause_secs = if s.pause_count == 0 {
            cfg.pause_secs
        } else {
            // `last_pause_secs` was set on the previous trigger; double it.
            (s.last_pause_secs.saturating_mul(2)).min(cfg.max_pause_secs)
        };
        let pause_until = Instant::now() + Duration::from_secs(pause_secs);
        s.paused_until = Some(pause_until);
        s.last_pause_secs = pause_secs;
        s.pause_count = s.pause_count.saturating_add(1);
        let overload = s.overload;
        let success = s.success;
        // Reset window so the post-pause re-evaluation starts fresh.
        s.reset_window();
        warn!(
            overload,
            success,
            overload_pct = format!("{:.1}%", pct * 100.0),
            pause_secs,
            pause_count = s.pause_count,
            "global throttle: triggering pause due to upstream 5xx wave"
        );
    }

    /// Force-clear any active pause. Useful for testing and for
    /// graceful shutdown when we want loops to wake up immediately.
    pub async fn clear_pause(&self) {
        let mut s = self.state.write().await;
        if s.paused_until.is_some() {
            info!("global throttle: pause manually cleared");
            s.paused_until = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fast_cfg() -> ThrottleConfig {
        ThrottleConfig {
            enabled: true,
            window_secs: 60,
            min_samples: 4,
            // Use 0.6 (not 0.5) so a transient 2/4 = 50% mid-sequence
            // doesn't accidentally cross threshold during interleaved
            // success/overload tests below.
            trigger_pct: 0.6,
            // Use a multi-second pause so `paused_remaining_secs` doesn't
            // truncate to 0 due to the (small but nonzero) elapsed time
            // between trigger and stats() call.
            pause_secs: 5,
            max_pause_secs: 20,
            // Disable jitter in tests so timing assertions don't flake.
            resume_jitter_secs: 0,
            // Disable rate buckets in trigger tests — those tests only
            // exercise window/trigger behaviour, not request pacing.
            challenge_rps: 0.0,
            challenge_burst: 1,
            mint_rps: 0.0,
            mint_burst: 1,
        }
    }

    #[tokio::test]
    async fn does_not_trigger_below_min_samples() {
        let t = GlobalThrottle::new(fast_cfg());
        for _ in 0..3 {
            t.report_overload().await;
        }
        assert_eq!(t.stats().await.paused_remaining_secs, 0);
    }

    #[tokio::test]
    async fn triggers_above_threshold() {
        let t = GlobalThrottle::new(fast_cfg());
        // 4 samples, all overload → 100% > 50% → trigger.
        for _ in 0..4 {
            t.report_overload().await;
        }
        let s = t.stats().await;
        assert_eq!(s.pause_count, 1);
        assert!(s.paused_remaining_secs > 0);
    }

    #[tokio::test]
    async fn skips_trigger_when_disabled() {
        let mut cfg = fast_cfg();
        cfg.enabled = false;
        let t = GlobalThrottle::new(cfg);
        for _ in 0..10 {
            t.report_overload().await;
        }
        assert_eq!(t.stats().await.pause_count, 0);
    }

    #[tokio::test]
    async fn success_below_threshold_no_trigger() {
        let t = GlobalThrottle::new(fast_cfg());
        // 2 overload + 4 success = 33% overload < 50% → no trigger.
        for _ in 0..2 {
            t.report_overload().await;
        }
        for _ in 0..4 {
            t.report_success().await;
        }
        assert_eq!(t.stats().await.pause_count, 0);
    }

    #[tokio::test]
    async fn rate_bucket_disabled_is_noop() {
        let b = RateBucket::new(0.0, 1);
        let start = Instant::now();
        for _ in 0..100 {
            b.acquire().await;
        }
        // Disabled bucket: 100 acquires should be effectively instantaneous
        // (well under 100ms).
        assert!(start.elapsed() < Duration::from_millis(100));
    }

    #[tokio::test]
    async fn rate_bucket_burst_then_throttled() {
        // 10 rps, burst 3. First 3 acquires instant (full bucket); 4th must
        // wait at least ~100 ms (1 token / 10 rps = 0.1 s).
        let b = RateBucket::new(10.0, 3);
        let start = Instant::now();
        for _ in 0..3 {
            b.acquire().await;
        }
        let burst_elapsed = start.elapsed();
        assert!(burst_elapsed < Duration::from_millis(50), "burst should be ~instant; got {:?}", burst_elapsed);

        // 4th acquire: bucket empty, must wait ~100ms.
        let t = Instant::now();
        b.acquire().await;
        let waited = t.elapsed();
        assert!(
            waited >= Duration::from_millis(80) && waited <= Duration::from_millis(200),
            "expected ~100ms wait for next token, got {:?}",
            waited
        );
    }

    #[tokio::test]
    async fn rate_bucket_enforces_aggregate_rate() {
        // 20 rps, burst 1, so steady-state. 10 acquires should take ~450 ms
        // (9 inter-token gaps of 50 ms each; first acquire is free).
        let b = Arc::new(RateBucket::new(20.0, 1));
        let start = Instant::now();
        for _ in 0..10 {
            b.acquire().await;
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_millis(400),
            "10 acquires at 20 rps should take >=400ms; got {:?}",
            elapsed
        );
        assert!(
            elapsed <= Duration::from_millis(700),
            "10 acquires at 20 rps should take <=700ms; got {:?}",
            elapsed
        );
    }
}
