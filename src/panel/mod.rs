//! HTTP monitoring panel for the rpow2 farm.
//!
//! A long-running async task that:
//! 1. Subscribes to the `DashBus` event stream and maintains an in-memory
//!    snapshot of farm state (aggregate, recent mints, recent log lines,
//!    accounts table, current observed difficulty).
//! 2. Serves a small HTTP API + a single-page HTML dashboard:
//!    - `GET  /`              — embedded HTML dashboard (vanilla JS poller)
//!    - `GET  /api/stats`     — JSON: aggregate, rolling stats, difficulty,
//!                              farm uptime, last error counts
//!    - `GET  /api/mints?n=N` — JSON list of last N successful mints
//!    - `GET  /api/log?n=N`   — JSON list of last N log lines
//!    - `GET  /api/accounts`  — JSON list of accounts (status, balance, ...)
//!    - `GET  /api/health`    — `{"status": "ok"}` for uptime checks
//!
//! Authentication is intentionally minimal: an optional `auth_token` config
//! field (Bearer token in `Authorization` header OR `?token=` query param).
//! For production, run this behind nginx with TLS + basic auth.

mod state;

use std::future::IntoFuture;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use parking_lot::RwLock;
use serde::Deserialize;
use tokio::sync::broadcast;
use tracing::{error, info, warn};

use crate::config::PanelConfig;

pub use state::PanelState;

const DASHBOARD_HTML: &str = include_str!("./index.html");

/// Long-running task that owns the in-memory `PanelState`, drains the
/// `DashBus`, and serves the HTTP API. Returns when `shutdown_rx` fires
/// or the bind/listen call fails. The `bus_rx` MUST be subscribed before
/// any seed events are published so the panel sees the initial roster.
pub async fn run_panel(
    cfg: PanelConfig,
    mut bus_rx: tokio::sync::broadcast::Receiver<crate::dashboard::events::DashEvent>,
    target_accounts: usize,
    mut shutdown_rx: broadcast::Receiver<()>,
) {
    let panel_state = Arc::new(RwLock::new(PanelState::new(target_accounts)));

    // Event ingest task. Lives for the panel's lifetime.
    let ingest_state = panel_state.clone();
    let ingest_handle = tokio::spawn(async move {
        loop {
            match bus_rx.recv().await {
                Ok(ev) => {
                    ingest_state.write().ingest(&ev);
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    warn!("panel ingest lagged by {n} events; some history dropped");
                }
                Err(broadcast::error::RecvError::Closed) => {
                    info!("panel ingest: bus closed, exiting");
                    break;
                }
            }
        }
    });

    // Run server until shutdown.
    tokio::select! {
        _ = run_server(cfg.clone(), panel_state.clone(), shutdown_rx.resubscribe()) => {}
        _ = shutdown_rx.recv() => {
            info!("panel: shutdown signal received");
        }
    }

    ingest_handle.abort();
}

/// Bind and serve the HTTP router. Separated so the disabled-bus path can
/// reuse it.
async fn run_server(
    cfg: PanelConfig,
    state: Arc<RwLock<PanelState>>,
    mut shutdown_rx: broadcast::Receiver<()>,
) {
    let addr: SocketAddr = match format!("{}:{}", cfg.bind, cfg.port).parse() {
        Ok(a) => a,
        Err(e) => {
            error!("panel: invalid bind address {}:{}: {e}", cfg.bind, cfg.port);
            return;
        }
    };

    let auth_token = if cfg.auth_token.trim().is_empty() {
        None
    } else {
        Some(cfg.auth_token.clone())
    };

    let app_state = AppState {
        panel: state,
        auth_token,
    };

    let router = Router::new()
        .route("/", get(index_handler))
        .route("/api/stats", get(stats_handler))
        .route("/api/mints", get(mints_handler))
        .route("/api/log", get(log_handler))
        .route("/api/accounts", get(accounts_handler))
        .route("/api/health", get(health_handler))
        .with_state(app_state);

    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            error!("panel: failed to bind {addr}: {e}");
            return;
        }
    };

    info!(%addr, "panel: HTTP server listening");

    let serve = axum::serve(listener, router);
    tokio::select! {
        res = serve.into_future() => {
            if let Err(e) = res {
                error!("panel: server exited with error: {e}");
            }
        }
        _ = shutdown_rx.recv() => {
            info!("panel: shutdown signal received, stopping server");
        }
    }
}

#[derive(Clone)]
struct AppState {
    panel: Arc<RwLock<PanelState>>,
    auth_token: Option<String>,
}

#[derive(Deserialize)]
struct LimitParams {
    n: Option<usize>,
    /// Optional auth token via query string (e.g. for browser bookmarks
    /// where setting custom headers is awkward).
    token: Option<String>,
}

fn check_auth(state: &AppState, headers: &HeaderMap, query_token: Option<&str>) -> Result<(), Response> {
    let Some(expected) = state.auth_token.as_deref() else {
        return Ok(());
    };
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .or(query_token);
    match provided {
        Some(t) if t == expected => Ok(()),
        _ => Err((
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            "unauthorized",
        )
            .into_response()),
    }
}

async fn index_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LimitParams>,
) -> Response {
    if let Err(r) = check_auth(&state, &headers, q.token.as_deref()) {
        return r;
    }
    Html(DASHBOARD_HTML).into_response()
}

async fn stats_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LimitParams>,
) -> Response {
    if let Err(r) = check_auth(&state, &headers, q.token.as_deref()) {
        return r;
    }
    let snap = state.panel.read().stats_snapshot();
    Json(snap).into_response()
}

async fn mints_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LimitParams>,
) -> Response {
    if let Err(r) = check_auth(&state, &headers, q.token.as_deref()) {
        return r;
    }
    let n = q.n.unwrap_or(50).min(500);
    let mints = state.panel.read().recent_mints(n);
    Json(mints).into_response()
}

async fn log_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LimitParams>,
) -> Response {
    if let Err(r) = check_auth(&state, &headers, q.token.as_deref()) {
        return r;
    }
    let n = q.n.unwrap_or(100).min(1000);
    let lines = state.panel.read().recent_log(n);
    Json(lines).into_response()
}

async fn accounts_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LimitParams>,
) -> Response {
    if let Err(r) = check_auth(&state, &headers, q.token.as_deref()) {
        return r;
    }
    let accts = state.panel.read().accounts_snapshot();
    Json(accts).into_response()
}

async fn health_handler() -> Json<serde_json::Value> {
    Json(serde_json::json!({"status": "ok"}))
}
