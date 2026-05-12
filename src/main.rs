//! `rpow2-farm` \u2014 multi-account miner for rpow2.com with auto-registration,
//! email verification, mining pool, auto-pool, and TUI dashboard.
//!
//! This binary is a thin CLI shell over the `rpow2_farm` library crate
//! (`src/lib.rs`). Module declarations live in the library; here we only
//! parse arguments, set up the runtime, and call into the orchestrator.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};
use tokio::sync::broadcast;
use tracing::{info, warn};
use tracing_subscriber::{fmt, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

use rpow2_farm::account::StateStore;
use rpow2_farm::config::{self, Config};
use rpow2_farm::dashboard::{self, events::DashBus};
use rpow2_farm::email::{self, build_provider};
use rpow2_farm::{miner, orchestrator};

#[derive(Parser)]
#[command(name = "rpow2-farm", version, about = "Multi-account rpow2.com farm with auto-register + mining pool", long_about = None)]
struct Cli {
    /// Path to TOML config (default: ./config.toml)
    #[arg(short = 'c', long, default_value = "config.toml")]
    config: PathBuf,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the farm (default if no subcommand given).
    Run {
        /// Force-disable the TUI even if stdout is a terminal.
        #[arg(long)]
        no_dashboard: bool,
    },

    /// Print a single-thread SHA-256 hashrate benchmark and exit.
    Bench {
        /// Duration in milliseconds.
        #[arg(short = 'd', long, default_value_t = 2000)]
        duration_ms: u64,
    },

    /// List accounts in state.json.
    List,

    /// Print effective config (after defaults + validation).
    PrintConfig,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    // Resolve subcommand. Default = Run.
    let cmd = cli.cmd.unwrap_or(Cmd::Run {
        no_dashboard: false,
    });

    match cmd {
        Cmd::Bench { duration_ms } => {
            init_logging_simple();
            let rate = miner::pow::benchmark_single_thread(duration_ms);
            println!(
                "single-thread SHA-256 (32-byte input): {:.2} MH/s ({} hashes in {} ms)",
                rate as f64 / 1e6,
                rate * duration_ms / 1000,
                duration_ms
            );
            return Ok(());
        }
        Cmd::PrintConfig => {
            let cfg = Config::load(&cli.config).context("loading config")?;
            println!(
                "{}",
                toml::to_string_pretty(&cfg).context("re-serialising config")?
            );
            return Ok(());
        }
        Cmd::List => {
            let cfg = Config::load(&cli.config).context("loading config")?;
            let state = StateStore::load_or_init(&cfg.state_path)?;
            let snap = state.snapshot().await;
            println!("# {} accounts in {}", snap.accounts.len(), cfg.state_path);
            for a in &snap.accounts {
                println!(
                    "{:?}\t{}\tbalance={} RPOW\tminted={} RPOW\tcookie={}",
                    a.status,
                    a.email,
                    rpow2_farm::api::types::format_rpow(a.balance),
                    rpow2_farm::api::types::format_rpow(a.minted_total),
                    if a.session_cookie.is_some() {
                        "yes"
                    } else {
                        "no"
                    }
                );
            }
            return Ok(());
        }
        Cmd::Run { no_dashboard } => {
            run_farm(cli.config, no_dashboard).await?;
        }
    }
    Ok(())
}

async fn run_farm(config_path: PathBuf, no_dashboard: bool) -> anyhow::Result<()> {
    let cfg = Config::load(&config_path).context("loading config")?;
    let cfg = Arc::new(cfg);

    init_logging(&cfg.logging, no_dashboard || !cfg.dashboard.enabled)?;

    info!(
        version = env!("CARGO_PKG_VERSION"),
        target = cfg.target_accounts,
        workers = cfg.mining_workers,
        provider = ?cfg.email.provider,
        "rpow2-farm boot"
    );

    let state = StateStore::load_or_init(&cfg.state_path)?;
    info!(state_count = state.count().await, state = %cfg.state_path, "state loaded");

    // Install the global IMAP concurrency cap BEFORE any provider opens
    // a session. Default 1 = strictly serial; tuneable via
    // `email.imap_max_concurrent_logins` in config.toml.
    rpow2_farm::email::imap_common::init_imap_gate(
        cfg.email.imap_max_concurrent_logins,
    );
    info!(
        max_concurrent_logins = cfg.email.imap_max_concurrent_logins,
        "imap concurrency gate installed"
    );

    let email_provider: Arc<dyn email::EmailProvider + Send + Sync> =
        Arc::from(build_provider(&cfg.email)?);
    info!(provider = email_provider.name(), "email backend ready");

    // Probe the Turnstile solver sidecar on startup so the user sees a
    // clear "solver reachable / not reachable" line in the journal.
    // Failures are non-fatal — registrations / refreshes will surface
    // the error per-account when they actually need a token.
    if cfg.turnstile.enabled {
        match rpow2_farm::auth::turnstile::health(&cfg.turnstile).await {
            Ok(true) => info!(
                endpoint = %cfg.turnstile.endpoint_url,
                "turnstile solver reachable"
            ),
            Ok(false) => warn!(
                "turnstile solver disabled or endpoint empty (registrations/refresh will fail)"
            ),
            Err(e) => warn!(
                endpoint = %cfg.turnstile.endpoint_url,
                error = %e,
                "turnstile solver UNREACHABLE — start it on your laptop and open the reverse SSH tunnel"
            ),
        }
    } else {
        info!("turnstile solver disabled (refresh/register will skip token \u{2014} will fail with TURNSTILE_REQUIRED if rpow2 still requires it)");
    }

    // Mining pool
    let queue_depth = cfg.target_accounts.max(8);
    let (mining_handle, mining_join) =
        miner::scheduler::spawn_mining_pool(cfg.mining_workers, queue_depth);

    // Dashboard / notifier bus + receivers setup. Subscribers MUST be
    // created BEFORE any sender publishes (broadcast channels do not
    // replay history). The bus is active when ANY consumer is enabled
    // (TUI dashboard or any notification backend).
    let want_dashboard = cfg.dashboard.enabled && !no_dashboard;
    let want_telegram = cfg.notifications.telegram.enabled;
    let want_panel = cfg.panel.enabled;
    let (bus, dash_rx) = if want_dashboard || want_telegram || want_panel {
        let (b, initial_rx) = DashBus::new(2048);
        let dash = if want_dashboard {
            Some(initial_rx)
        } else {
            drop(initial_rx);
            None
        };
        (b, dash)
    } else {
        (DashBus::disabled(), None)
    };

    // Panel subscribes BEFORE seed so it sees the initial account roster.
    // Telegram intentionally subscribes AFTER seed so it doesn't fire a
    // burst of fake "Active" messages on every restart.
    let panel_rx = if want_panel {
        Some(bus.subscribe().expect("bus active when panel enabled"))
    } else {
        None
    };

    // Seed dashboard + panel with current accounts. The receivers were
    // attached above so these events will reach all subscribers.
    dashboard::seed_from_state(&state, &bus).await;

    // Shutdown signalling.
    let (shutdown_tx, _shutdown_rx) = broadcast::channel::<()>(8);

    // Ctrl-C handler.
    {
        let shutdown_tx = shutdown_tx.clone();
        tokio::spawn(async move {
            if let Ok(()) = tokio::signal::ctrl_c().await {
                info!("ctrl-c received");
                let _ = shutdown_tx.send(());
            }
        });
    }
    // SIGTERM (Unix only).
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let shutdown_tx = shutdown_tx.clone();
        tokio::spawn(async move {
            if let Ok(mut sig) = signal(SignalKind::terminate()) {
                sig.recv().await;
                info!("SIGTERM received");
                let _ = shutdown_tx.send(());
            }
        });
    }

    // Spawn dashboard task if enabled.
    let dashboard_join = if let Some(rx) = dash_rx {
        let refresh = Duration::from_millis(cfg.dashboard.refresh_rate_ms);
        let shutdown_tx = shutdown_tx.clone();
        Some(tokio::spawn(async move {
            if let Err(e) = dashboard::run(rx, refresh, shutdown_tx).await {
                warn!("dashboard exited: {e}");
            }
        }))
    } else {
        None
    };

    // Spawn Telegram notifier task if enabled. Subscribe HERE (post-seed)
    // so we don't replay the seed events as fake "Active" notifications.
    let telegram_join = if want_telegram {
        let rx = bus.subscribe().expect("bus active when telegram enabled");
        let tg_cfg = cfg.notifications.telegram.clone();
        let target_accounts = cfg.target_accounts;
        let shutdown_rx = shutdown_tx.subscribe();
        Some(tokio::spawn(async move {
            rpow2_farm::notifications::telegram::run_notifier(
                tg_cfg,
                target_accounts,
                rx,
                shutdown_rx,
            )
            .await;
        }))
    } else {
        None
    };

    // Spawn IMAP health monitor. Periodically logs in to the configured
    // mailbox so a revoked App Password / expired OAuth token surfaces
    // as a Telegram alert within ~10 minutes instead of silently
    // breaking every refresh attempt. No-op for tempmail.
    let health_monitor_join = if cfg.email.health_check.enabled {
        let provider = email_provider.clone();
        let interval = cfg.email.health_check.interval_secs;
        let cooldown = cfg.email.health_check.alert_cooldown_secs;
        let tg = cfg.notifications.telegram.clone();
        let shutdown_rx = shutdown_tx.subscribe();
        Some(tokio::spawn(async move {
            rpow2_farm::email::health_monitor::run_health_monitor(
                provider, interval, cooldown, tg, shutdown_rx,
            )
            .await;
        }))
    } else {
        None
    };

    // Spawn HTTP monitoring panel task if enabled. panel_rx was subscribed
    // before seed_from_state so it has the initial account roster.
    let panel_join = if let Some(rx) = panel_rx {
        let panel_cfg = cfg.panel.clone();
        let target_accounts = cfg.target_accounts;
        let shutdown_rx = shutdown_tx.subscribe();
        Some(tokio::spawn(async move {
            rpow2_farm::panel::run_panel(
                panel_cfg,
                rx,
                target_accounts,
                shutdown_rx,
            )
            .await;
        }))
    } else {
        None
    };

    // Orchestrator (the main driver).
    let orchestrator = orchestrator::Orchestrator::new(
        cfg.clone(),
        state.clone(),
        email_provider,
        mining_handle.clone(),
        bus.clone(),
        shutdown_tx.clone(),
    );

    if let Err(e) = orchestrator.run().await {
        warn!("orchestrator exited with error: {e}");
    }

    // Final state save.
    if let Err(e) = state.save().await {
        warn!("final state save failed: {e}");
    }

    if let Some(h) = dashboard_join {
        let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
    }
    if let Some(h) = telegram_join {
        // Slightly longer to give the shutdown notification a chance to send.
        let _ = tokio::time::timeout(Duration::from_secs(5), h).await;
    }
    if let Some(h) = panel_join {
        let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
    }
    if let Some(h) = health_monitor_join {
        let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
    }
    drop(mining_handle);
    let _ = tokio::time::timeout(Duration::from_secs(2), mining_join).await;

    info!("shutdown complete");
    Ok(())
}

fn init_logging(cfg: &config::LoggingConfig, allow_stdout: bool) -> anyhow::Result<()> {
    use tracing_subscriber::Layer;

    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(cfg.level.clone()));

    if let Some(parent) = std::path::Path::new(&cfg.file).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).ok();
        }
    }

    let log_path = std::path::Path::new(&cfg.file);
    let file_appender = tracing_appender::rolling::never(
        log_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new(".")),
        log_path
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("farm.log")),
    );

    let file_layer = if cfg.json {
        fmt::layer()
            .with_writer(file_appender)
            .with_ansi(false)
            .json()
            .boxed()
    } else {
        fmt::layer()
            .with_writer(file_appender)
            .with_ansi(false)
            .boxed()
    };

    let stdout_layer = if allow_stdout {
        Some(
            fmt::layer()
                .with_writer(std::io::stdout)
                .with_target(false)
                .with_ansi(true)
                .boxed(),
        )
    } else {
        None
    };

    tracing_subscriber::registry()
        .with(env_filter)
        .with(file_layer)
        .with(stdout_layer)
        .init();

    Ok(())
}

fn init_logging_simple() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .try_init();
}
