//! Diagnostic probe for the rpow2 origin from the bot's VPS.
//!
//! Performs a single full mint cycle on ONE account (loaded from
//! state.json) so we can see, end-to-end, exactly which step the
//! origin starts rejecting at — and whether it's request-pattern,
//! cookie, or IP-level. Intentionally does NOT use the orchestrator
//! or rate limiter; we want raw, unobstructed signal.
//!
//! Each step prints its HTTP status and timing. If the cycle succeeds,
//! we then call /challenge AGAIN to test whether the origin will
//! create a fresh challenge (the operation that's been failing for
//! the bot at scale).
//!
//! Usage:
//!   rpow2-probe --state /path/to/state.json [--account EMAIL] [--cycles N]

use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use clap::Parser;
use rpow2_farm::api::Rpow2Client;
use rpow2_farm::config::RetryConfig;
use rpow2_farm::miner::{hex_to_bytes, mine_range};
use serde::Deserialize;

#[derive(Parser, Debug)]
#[command(version, about = "rpow2 origin probe — single-account mint cycle", long_about = None)]
struct Args {
    /// Path to state.json (the bot's account store).
    #[arg(long, default_value = "state.json")]
    state: String,

    /// Optional email to probe. Defaults to the first Active account.
    #[arg(long)]
    account: Option<String>,

    /// Number of full cycles (challenge → mint → /me) to run, with a
    /// short pause between cycles. Useful to see if the origin tightens
    /// after the first successful mint.
    #[arg(long, default_value_t = 1)]
    cycles: u32,

    /// Sleep (seconds) between cycles. The server enforces a 5 s
    /// per-account cooldown after solving, so default 6 covers that.
    #[arg(long, default_value_t = 6)]
    cycle_pause_secs: u64,

    /// Number of mining workers (OS threads).
    #[arg(long, default_value_t = 4)]
    workers: usize,

    /// API base URL.
    #[arg(long, default_value = "https://api.rpow2.com")]
    api_base: String,
}

#[derive(Debug, Deserialize)]
struct StateFile {
    accounts: Vec<StateAccount>,
}

#[derive(Debug, Deserialize, Clone)]
struct StateAccount {
    email: String,
    user_agent: String,
    #[serde(default)]
    session_cookie: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let raw = std::fs::read_to_string(&args.state)?;
    let state: StateFile = serde_json::from_str(&raw)?;

    let acct = pick_account(&state.accounts, args.account.as_deref())?;
    println!("=== probe target ===");
    println!("  email: {}", acct.email);
    println!(
        "  status: {} | UA: {}",
        acct.status.as_deref().unwrap_or("?"),
        acct.user_agent
    );
    let cookie_preview = acct
        .session_cookie
        .as_deref()
        .map(|c| format!("{}…(len={})", &c[..c.len().min(30)], c.len()))
        .unwrap_or_else(|| "<missing>".into());
    println!("  cookie: {}", cookie_preview);

    // Single retry so we see the first server response, not a retry-laundered one.
    let retry = RetryConfig {
        max_attempts: 1,
        initial_backoff_ms: 0,
        max_backoff_ms: 0,
        backoff_multiplier: 1.0,
        backoff_jitter: 0.0,
    };
    let client = Rpow2Client::new(
        &args.api_base,
        &acct.user_agent,
        acct.session_cookie.clone(),
        retry,
    )?;

    // Step 0: /me sanity check.
    println!("\n=== step 0: /me (auth sanity) ===");
    timed("/me", async { client.me().await }).await;

    for cycle in 1..=args.cycles {
        println!("\n=========================================");
        println!("=== cycle {}/{} ===", cycle, args.cycles);
        println!("=========================================");
        run_cycle(&client, args.workers).await;

        if cycle < args.cycles {
            println!(
                "\n... pausing {}s before next cycle (covers 5s server cooldown) ...",
                args.cycle_pause_secs
            );
            tokio::time::sleep(Duration::from_secs(args.cycle_pause_secs)).await;
        }
    }

    println!("\n=== probe done ===");
    Ok(())
}

async fn run_cycle(client: &Rpow2Client, workers: usize) {
    // Step 1: /challenge.
    println!("\n--- step 1: POST /challenge ---");
    let chall = match timed("/challenge", async { client.challenge().await }).await {
        Some(c) => c,
        None => {
            println!("    -> abort cycle: /challenge failed");
            return;
        }
    };
    println!(
        "    challenge_id: {}\n    nonce_prefix: {} (len {})\n    difficulty_bits: {}",
        chall.challenge_id,
        &chall.nonce_prefix[..chall.nonce_prefix.len().min(40)],
        chall.nonce_prefix.len() / 2,
        chall.difficulty_bits
    );

    // Step 2: solve PoW.
    let prefix = match hex_to_bytes(&chall.nonce_prefix) {
        Some(b) => b,
        None => {
            println!("    -> abort: invalid hex prefix");
            return;
        }
    };
    println!("\n--- step 2: solve PoW ({} workers) ---", workers);
    let solve_start = Instant::now();
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let prefix_arc = std::sync::Arc::new(prefix);
    let difficulty = chall.difficulty_bits;
    let mining = tokio::task::spawn_blocking(move || {
        let cancel_ref: &AtomicBool = &cancel;
        let prefix_ref: &[u8] = &prefix_arc;
        let mut found: Option<u64> = None;
        std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(workers);
            for i in 0..workers {
                handles.push(s.spawn(move || {
                    mine_range(prefix_ref, difficulty, i as u64, workers as u64, cancel_ref, 4096)
                }));
            }
            for h in handles {
                if let Ok(Some(n)) = h.join() {
                    found = Some(n);
                }
            }
        });
        found
    })
    .await
    .unwrap_or(None);
    let solve_ms = solve_start.elapsed().as_millis();
    let nonce = match mining {
        Some(n) => {
            println!("    nonce: {}  ({} ms)", n, solve_ms);
            n
        }
        None => {
            println!("    -> abort: solver returned None");
            return;
        }
    };

    // Step 3: /mint.
    println!("\n--- step 3: POST /mint ---");
    let mint_resp = timed("/mint", async {
        client.mint(&chall.challenge_id, &nonce.to_string()).await
    })
    .await;
    if let Some(mr) = &mint_resp {
        println!(
            "    minted token id={}  value_base_units={:?}",
            mr.token.id, mr.token.value_base_units
        );
    } else {
        println!("    -> /mint failed");
        return;
    }

    // Step 4: /me to confirm balance update.
    println!("\n--- step 4: GET /me (post-mint) ---");
    timed("/me", async { client.me().await }).await;
}

/// Run a future, time it, print whether it succeeded.
/// Returns the Ok value (or None on Err) so callers can chain.
async fn timed<F, T>(label: &str, fut: F) -> Option<T>
where
    F: std::future::Future<Output = rpow2_farm::error::FarmResult<T>>,
{
    let start = Instant::now();
    match fut.await {
        Ok(v) => {
            println!(
                "    {} OK  ({} ms)",
                label,
                start.elapsed().as_millis()
            );
            Some(v)
        }
        Err(e) => {
            println!(
                "    {} ERR ({} ms): {}",
                label,
                start.elapsed().as_millis(),
                e
            );
            None
        }
    }
}

fn pick_account<'a>(
    accounts: &'a [StateAccount],
    want_email: Option<&str>,
) -> anyhow::Result<&'a StateAccount> {
    if let Some(target) = want_email {
        accounts
            .iter()
            .find(|a| a.email == target)
            .ok_or_else(|| anyhow::anyhow!("account {target} not found in state"))
    } else {
        accounts
            .iter()
            .find(|a| {
                a.session_cookie.is_some()
                    && a.status.as_deref().map(|s| s.eq_ignore_ascii_case("active")).unwrap_or(true)
            })
            .ok_or_else(|| anyhow::anyhow!("no active account with cookie in state"))
    }
}
