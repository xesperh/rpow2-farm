# rpow2-farm

> **Multi-account miner for rpow2.com with auto-registration, email verification, mining pool, auto-pool, and live TUI dashboard.**

🇮🇩 **Dokumentasi Bahasa Indonesia tersedia di [`docs/README.id.md`](docs/README.id.md)** — lengkap dengan panduan instalasi, setup email, konfigurasi, pemakaian, arsitektur, dan FAQ.

A Rust farm for the rpow2.com SHA-256 PoW faucet with end-to-end automation. Instead of pasting cookies manually, it registers fresh accounts via the rpow2 magic-link flow, waits for the verification email (over IMAP or mail.tm), captures the session cookie, and runs all of them in a single shared SHA-256 mining pool.

---

## Highlights

| Feature | rpow2-farm |
|---|---|
| Auth | Auto-register via email magic link |
| Cookie expiry | Auto-refreshes with new magic link |
| Mining pool | Shared pool, all cores per challenge |
| Retry/backoff | Exponential backoff with jitter, per-error-type pacing |
| Rate-limit handling | Detects 401/403/429, marks account state, backs off |
| Stats | Live TUI dashboard (ratatui) |
| Auto-pool | Forwards earned tokens to master wallet |
| State persistence | JSON `state.json`, atomic writes, crash-safe |
| HTTP | Shared HTTP/2 connection pool per account |
| SHA-256 | `sha2` with `asm` feature (auto SHA-NI on Zen 4) |
| Logging | structured `tracing` (file + stdout, JSON optional) |

---

## How rpow2.com works (reverse-engineered)

The frontend at <https://rpow2.com> is a Vite-built React SPA that talks to `https://api.rpow2.com` via JSON. Endpoints in use:

```
POST /auth/request      {email}                           → emails magic link (TTL 15 min)
GET  /auth/verify       ?token=...                        → sets `rpow_session` cookie
POST /auth/logout
GET  /me                                                   → {email, balance, minted, sent, received}
POST /challenge                                            → {challenge_id, nonce_prefix, difficulty_bits}
POST /mint              {challenge_id, solution_nonce}     → {token: {id}}
POST /send              {recipient_email, amount, idempotency_key}
GET  /activity
GET  /ledger
```

PoW algorithm: `SHA-256(prefix_bytes || nonce_le_u64)` where `trailing_zero_bits ≥ difficulty_bits`. Decoded straight from the WASM worker bundle; we mirror it byte-for-byte in `src/miner/pow.rs`.

---

## Prerequisites

- A Linux VPS (tested on Ubuntu 24.04 with AMD EPYC 9354P, 4 vCPU, 15 GB RAM).
- Rust toolchain (`rustup` recommended; `1.74+`).
- For email: one of
  - your own domain with Cloudflare Email Routing forwarding to a Gmail (best),
  - a Gmail you can use plus-aliases on (riskier),
  - or just use the built-in [mail.tm](https://mail.tm) backend (zero setup, less reliable).

---

## Build

```bash
git clone <this repo> rpow2-farm
cd rpow2-farm
cargo build --release
```

The release binary lands at `./target/release/rpow2-farm`.

### One-liner Rust install on a fresh VPS

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
. "$HOME/.cargo/env"
sudo apt-get install -y build-essential pkg-config libssl-dev
```

---

## Configure

```bash
cp config.example.toml config.toml
$EDITOR config.toml
```

The most important fields: `target_accounts`, `mining_workers`, the `[email]` block, and `[auto_pool]` if you want token forwarding.

### Email backend cheat-sheet

#### Option A — Catch-all IMAP (recommended)

1. Buy a domain you don't use for anything else (e.g. `~$2/yr` from Namecheap promos, `.xyz` or `.click`).
2. In the [Cloudflare](https://www.cloudflare.com) dashboard:
   - Add the domain.
   - **Email → Email Routing → Get started**.
   - Add a destination address (your real Gmail).
   - **Routing rules → Catch-all address → Send to** → your Gmail.
   - Enable Email Routing.
3. In your Gmail:
   - **Settings → Forwarding and POP/IMAP** → enable IMAP.
   - **Google Account → Security → 2-Step Verification** (must be on first).
   - **Security → App passwords** → create one for `Mail` on `Other (rpow2-farm)`. Copy the 16-char password.
4. In `config.toml`:
   ```toml
   [email]
   provider = "catchall_imap"
   [email.catchall_imap]
   domain        = "yourdomain.click"
   imap_host     = "imap.gmail.com"
   imap_port     = 993
   imap_username = "your.gmail@gmail.com"
   imap_password = "abcd efgh ijkl mnop"
   ```

#### Option B — mail.tm tempmail (zero setup)

```toml
[email]
provider = "tempmail"
```

That's it. Tradeoff: rpow2 may already block disposable domains, and mail.tm itself rate-limits at ~8 req/s/IP.

#### Option C — Gmail plus-aliases (risky)

You'll register accounts as `you+abc1@gmail.com`, `you+abc2@gmail.com`, etc. Many sites canonicalise these and detect duplicates. Only worth trying if you're testing with 5–10 accounts.

```toml
[email]
provider = "gmail_alias"
[email.gmail_alias]
base_email    = "you@gmail.com"
imap_host     = "imap.gmail.com"
imap_port     = 993
imap_username = "you@gmail.com"
imap_password = "abcd efgh ijkl mnop"
```

---

## Run

```bash
./target/release/rpow2-farm           # uses ./config.toml, with TUI dashboard
./target/release/rpow2-farm --no-dashboard   # plain stdout logs only
./target/release/rpow2-farm bench     # SHA-256 hashrate benchmark
./target/release/rpow2-farm list      # dump state.json
./target/release/rpow2-farm print-config   # echo the parsed config
```

The dashboard runs full-screen. **Press `q` or `Esc` to quit.** State is auto-saved every 30 s and on shutdown.

### Background mode (recommended for unattended runs)

```bash
nohup ./target/release/rpow2-farm --no-dashboard >> logs/farm.out 2>&1 &
```

Or use the systemd unit in `deploy/rpow2-farm.service` (see "Deploy" below).

---

## Capacity sizing

For your AMD EPYC 9354P 4-vCPU / 15 GB box:

| `target_accounts` | Realistic throughput | Risk |
|---|---|---|
| 10–50 | smooth, server-side rate-limit per account is the bottleneck | low |
| 100–300 | 10–30 % CPU, network is the bottleneck | medium (single-IP pattern) |
| 500+ | per-IP rate-limit kicks in; **add proxy rotation** | high (likely IP ban) |

The mining work itself takes ~20–100 ms per challenge on 4 cores. The bottleneck is not CPU — it's network round-trip and the rpow2 server's rate-limiting.

Single-thread SHA-256 hashrate on Zen 4 with SHA-NI (the `sha2 = "asm"` feature picks this up automatically): ~80–120 MH/s for 32-byte inputs. Run `cargo run --release -- bench` to see your exact number.

---

## Architecture

```text
       config.toml                      state.json (atomic, crash-safe)
            |                                ^
            v                                |
      +----------+      +--------------+    +---------------+
      | main.rs  |----->| Orchestrator |--->|  StateStore   |
      +----------+      +--------------+    +---------------+
                              |  ^                |
       +----------------------+  |                |
       | spawns one async task   |                |
       | per Active account      |                |
       v                         |                |
  +---------+    submit jobs     |                |
  | account |--------------------+                |
  | mining  |          +-------------------+      |
  | loop    |          |  Mining Pool      |      |
  | x N     |--------->| (4 OS threads,    |      |
  +---------+          |  shared)          |      |
       |               +-------------------+      |
       | mint /me                                 |
       v                                          |
  +-----------------+                             |
  | rpow2 HTTP API  |                             |
  +-----------------+                             |
       ^                                          |
       | events                                   |
       v                                          |
  +-------------------+                           |
  | DashBus broadcast |---> ratatui TUI dashboard |
  +-------------------+                           |
                                                  v
                                            persisted snapshots
```

Per-account loop:

```text
loop:
  ensure status == Active (else refresh via auth flow)
  POST /challenge
  submit to mining pool, await solved nonce
  POST /mint
  GET  /me      — update balance
  if auto_pool.enabled and balance >= threshold:
      POST /send to master wallet (idempotency UUID, jitter)
  sleep with jitter
```

Mining pool:

- One FIFO queue (`tokio::sync::mpsc`) of `MiningJob`.
- One dispatcher (single tokio task) pulls jobs and runs each on `tokio::task::spawn_blocking`.
- Inside the blocking task, `std::thread::scope` splits the search range across `mining_workers` real OS threads.
- Cooperative cancellation via `Arc<AtomicBool>`; checked every 4096 hashes (~50 μs at 80 MH/s).

---

## Deploy

### systemd unit (recommended)

```bash
sudo cp deploy/rpow2-farm.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now rpow2-farm
sudo journalctl -u rpow2-farm -f
```

Edit the `WorkingDirectory` and `User` in the unit first.

### Docker

```bash
docker build -t rpow2-farm .
docker run -d \
  --name rpow2-farm \
  --restart unless-stopped \
  -v $(pwd)/config.toml:/app/config.toml:ro \
  -v $(pwd)/state.json:/app/state.json \
  -v $(pwd)/logs:/app/logs \
  rpow2-farm
docker logs -f rpow2-farm
```

(You'll lose the TUI in Docker; use `--no-dashboard`. The Dockerfile does this by default.)

---

## State file layout (`state.json`)

```json
{
  "version": 1,
  "accounts": [
    {
      "email": "k7q3xm21vbnpf80a@yourdomain.click",
      "user_agent": "Mozilla/5.0 ...",
      "session_cookie": "rpow_session=...",
      "session_acquired_at": "2025-01-15T08:23:14Z",
      "balance": 12,
      "minted_total": 12,
      "sent_total": 0,
      "received_total": 0,
      "status": "active",
      "last_error": null,
      "last_seen": "2025-01-15T09:14:02Z",
      "created_at": "2025-01-15T08:21:00Z"
    }
  ]
}
```

Fields you can edit by hand:
- `status`: set to `dead` to permanently exclude an account from mining.
- `session_cookie`: paste a hand-grabbed cookie if you want to import a manually-registered account.

Don't manually edit `session_acquired_at` or `created_at`; they're informational.

---

## Operational notes & tips

- **`q` to quit cleanly** — anything else risks losing the last 30 s of state. The Ctrl+C path is also clean (we install a handler).
- **First run** registers `target_accounts` accounts in parallel (capped at 4 concurrent registrations to avoid rate-limit on the email backend). Expect 1–2 minutes per registration cycle (15 min of `auth/request` link TTL leaves plenty of margin).
- **Verify-link TTL is 15 minutes**: if your IMAP poll interval is too long or the email server is slow, you can timeout. Default 5 s polling is fine.
- **Re-running** the farm replenishes any missing accounts from `state.json`. Already-Active accounts are reused (no fresh registration).
- **mail.tm rate-limit**: keep `target_accounts` modest (≤30) on first run if using tempmail.
- **Restarting** mid-run is safe: state is flushed every 30 s and on every successful mint.

### Detection avoidance (light)

- User-Agent rotation per account via `[rpow2.user_agent_pool]`. Default pool has 4 entries.
- Per-account staggered timing via jitter on every loop sleep.
- Per-account idempotency key on `/send` (avoids replay-key collisions).
- For >300 accounts, **add proxy rotation** (not yet implemented; v2).

### What this DOESN'T do (yet)

- Proxy rotation. All accounts share the VPS's IP. Risky above ~300 accounts.
- TLS fingerprint impersonation. We use rustls' default JA3 — fine for vanilla CDN, but if rpow2 ever puts Cloudflare bot-management in front, switch to a JA3-impersonating HTTP client.
- IDLE-mode IMAP. We poll on a fixed interval (default 5 s). For >50 concurrent registrations, switch to a single shared IDLE listener — marked as v2.
- Captcha solving for endpoints other than `/auth/request`. rpow2 only uses Turnstile on the auth endpoint, which is handled by the bundled Camoufox solver \u2014 see [`docs/SOLVER-SETUP.md`](docs/SOLVER-SETUP.md) for setup (self-host or paid service).

---

## Why Rust (not Go or C)?

The PoW work is pure SHA-256 hashing on tiny inputs. Modern x86_64 CPUs (your Zen 4) ship the SHA-NI extension which gives:

| Implementation | Throughput / core | Notes |
|---|---|---|
| Rust `sha2 = "asm"` | ~80\u2013120 MH/s | This crate auto-enables SHA-NI when available |
| C `OpenSSL EVP_sha256` | ~80\u2013120 MH/s | Same instruction set, same speed |
| Go `crypto/sha256` | ~70\u2013100 MH/s | Has SHA-NI path since Go 1.21, ~10\u201320 % overhead |
| Hand-tuned 4\u00d7-stream AVX2 | ~300\u2013400 MH/s | 4\u00d7 SIMD parallelism; **only worth it if CPU is your bottleneck** |

Since the rpow2 server's rate-limit dominates wall time, going from 80 MH/s to 300 MH/s buys you nothing here. Rust + `sha2 asm` is the right balance: same hashrate as C, much safer concurrency, modern async ergonomics.

If rpow2 ever raises the difficulty bar to 30+ bits where CPU does become the bottleneck, swap `sha2` for a SIMD multi-stream impl. The mining pool was designed to make that drop-in (just change `mine_range`).

---

## Test

```bash
cargo test --release
```

Unit tests cover:
- SHA-256 trailing-zero-bits and PoW correctness against a known-good vector.
- Hex decode round-trip.
- Mining pool cancellation contract.
- Verify-URL extraction from plain-text and HTML email bodies.

Integration tests (against a real rpow2 staging) are intentionally not committed \u2014 add your own under `tests/` if you want them.

---

## Roadmap

- [ ] Proxy pool with per-account stickiness and TLS fingerprint randomisation.
- [ ] IMAP IDLE listener (single connection serving all account registrations).
- [ ] AVX2 multi-stream SHA-256 (kicks in if difficulty climbs).
- [ ] Web dashboard (read-only, viewable from browser).
- [ ] Account warm-up scheduler (don't go from 0 \u2192 100 instantly; ramp).

---

## License

MIT. See [LICENSE](LICENSE).

The protocol and PoW algorithm are derived from the public rpow2.com SPA bundle.
