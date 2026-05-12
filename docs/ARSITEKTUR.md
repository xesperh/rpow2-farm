# Arsitektur Internal rpow2-farm

Dokumen ini buat kamu yang penasaran cara kerja internalnya, atau yang mau modifikasi/extend code-nya.

---

## Daftar isi

1. [Struktur folder & module](#struktur-folder--module)
2. [Protokol API rpow2 (yang kita reverse)](#protokol-api-rpow2-yang-kita-reverse)
3. [Algoritma PoW](#algoritma-pow)
4. [Mining pool (shared work scheduler)](#mining-pool-shared-work-scheduler)
5. [Auth flow (magic link end-to-end)](#auth-flow-magic-link-end-to-end)
6. [State machine per akun](#state-machine-per-akun)
7. [Event bus & dashboard](#event-bus--dashboard)
8. [Persistensi state.json](#persistensi-statejson)
9. [Diagram interaksi](#diagram-interaksi)
10. [Kenapa Rust (bukan Go/C)](#kenapa-rust-bukan-goc)
11. [Trade-off besar yang dibuat](#trade-off-besar-yang-dibuat)

---

## Struktur folder & module

```
src/
\u251c\u2500\u2500 lib.rs                    # crate root, re-export modul
\u251c\u2500\u2500 main.rs                   # CLI shell tipis
\u251c\u2500\u2500 error.rs                  # FarmError + classifier (transient/dead)
\u251c\u2500\u2500 config.rs                 # TOML schema (Config + sub-structs)
\u251c\u2500\u2500 api/                      # HTTP client untuk rpow2.com
\u2502   \u251c\u2500\u2500 mod.rs                # method-level wrappers (auth_request, mint, dst)
\u2502   \u251c\u2500\u2500 client.rs             # Rpow2Client (reqwest + cookie + retry)
\u2502   \u2514\u2500\u2500 types.rs              # request/response struct serde
\u251c\u2500\u2500 miner/                    # SHA-256 PoW core
\u2502   \u251c\u2500\u2500 mod.rs                # re-export
\u2502   \u251c\u2500\u2500 pow.rs                # mine_range, hex_to_bytes, trailing_zero_bits
\u2502   \u2514\u2500\u2500 scheduler.rs          # MiningHandle, MiningJob, dispatcher
\u251c\u2500\u2500 account/
\u2502   \u251c\u2500\u2500 mod.rs
\u2502   \u2514\u2500\u2500 store.rs              # AccountRecord + StateStore (atomic JSON save)
\u251c\u2500\u2500 email/                    # 3 backend pluggable
\u2502   \u251c\u2500\u2500 mod.rs                # EmailProvider trait + extract_verify_url regex
\u2502   \u251c\u2500\u2500 imap_common.rs        # poll_once_for_recipient + wait_for_link
\u2502   \u251c\u2500\u2500 catchall_imap.rs      # CatchallImapProvider
\u2502   \u251c\u2500\u2500 gmail_alias.rs        # GmailAliasProvider
\u2502   \u2514\u2500\u2500 tempmail.rs           # TempmailProvider (mail.tm REST)
\u251c\u2500\u2500 auth/
\u2502   \u2514\u2500\u2500 mod.rs                # register_new_account + refresh_existing_account
\u251c\u2500\u2500 orchestrator.rs           # top-level coordinator
\u251c\u2500\u2500 pool.rs                   # auto-pool: send tokens ke master
\u2514\u2500\u2500 dashboard/
    \u251c\u2500\u2500 events.rs             # DashBus (broadcast channel)
    \u2514\u2500\u2500 mod.rs                # ratatui TUI render loop
```

Tanggung-jawab modul (single-responsibility):

- **`config`**: parse TOML, validasi.
- **`api`**: bicara HTTP dengan rpow2 \u2014 kasih retry/backoff, parse error envelope.
- **`miner`**: hashing + scheduling, tidak tahu apa-apa soal akun atau HTTP.
- **`account`**: persistence model + state machine state.
- **`email`**: abstrak baca-email-dengan-verify-link, 3 implementasi.
- **`auth`**: orkestrasi register/refresh \u2014 jembatan email + api.
- **`pool`**: side effect transfer balance.
- **`orchestrator`**: glue semuanya jadi 1 sistem yang jalan.
- **`dashboard`**: read-only consumer dari event bus.

---

## Protokol API rpow2 (yang kita reverse)

Di-reverse dari [bundle JS rpow2.com](https://rpow2.com/assets/index-bB58o2jO.js). Semua endpoint pakai JSON-in/JSON-out di `https://api.rpow2.com`:

| Method | Path | Body | Response | Catatan |
|---|---|---|---|---|
| POST | `/auth/request` | `{email}` | `204` | Kirim magic-link ke email. TTL 15 menit. |
| GET | `/auth/verify` | query `?token=...` | redirect 302 + `Set-Cookie: rpow_session=...` | One-shot. Tidak boleh diklik 2x. |
| POST | `/auth/logout` | (none) | `204` | Invalidate cookie. |
| GET | `/me` | (none) | `{email, balance, minted, sent, received}` | Auth via cookie. |
| POST | `/challenge` | (none) | `{challenge_id, nonce_prefix, difficulty_bits}` | nonce_prefix berbentuk hex string. |
| POST | `/mint` | `{challenge_id, solution_nonce}` | `{token: {id}}` | Submit PoW. |
| POST | `/send` | `{recipient_email, amount, idempotency_key}` | `{transfer_id, recipient_email, transferred, pending}` | Transfer token. |
| GET | `/activity` | (none) | feed activity user | Tidak dipake bot. |
| GET | `/ledger` | (none) | history transaksi | Tidak dipake bot. |

Auth = cookie-only (no header bearer). Cookie name `rpow_session`, value = blob random ~50 chars.

Format error envelope:
```json
{ "error": "BAD_REQUEST", "message": "invalid or expired link" }
```

Error class yang ditemui:
- `400 BAD_REQUEST` \u2014 input salah (ditampilkan di response message).
- `401 Unauthorized` \u2014 cookie expired atau invalid \u2192 mark Expired.
- `403 Forbidden` \u2014 same as 401 atau ban (treat as Expired juga).
- `429 Too Many Requests` \u2014 rate-limit. Kita back-off panjang.
- `500\u2013503` \u2014 server error \u2192 retry transient.

---

## Algoritma PoW

Persis sama dengan WASM worker rpow2:

```
input  = nonce_prefix_bytes || nonce.to_le_bytes()    # 8 byte little-endian u64
hash   = SHA-256(input)
win iff trailing_zero_bits(hash) >= difficulty_bits
```

`trailing_zero_bits` = jumlah bit 0 di akhir hash (LAST byte first):

```rust
fn trailing_zero_bits(hash: &[u8]) -> u32 {
    let mut count = 0u32;
    for &byte in hash.iter().rev() {
        if byte == 0 {
            count += 8;
        } else {
            count += byte.trailing_zeros();
            return count;
        }
    }
    count
}
```

Difficulty observasi: ~22\u201326 bits (sesuai dengan UI rpow2 yang nampilin "MH/s").

Expected work:
- 22 bits \u2192 average 4M hash \u2192 \u00b1 50ms di Zen 4 single-thread (80 MH/s).
- 24 bits \u2192 average 16M hash \u2192 \u00b1 200ms.
- 26 bits \u2192 average 67M hash \u2192 \u00b1 800ms.

Karena PoW ringan, bottleneck wall-time = network round-trip ke api.rpow2.com (\u00b1 100\u2013300ms \u00d7 2 untuk challenge + mint).

### SHA-NI hardware acceleration

`Cargo.toml`:
```toml
sha2 = { version = "0.10", features = ["asm"] }
```

Feature `asm` aktifkan inline assembly yang auto-detect SHA-NI (`SHA1`, `SHA256`) di Intel Ice Lake+, AMD Zen+. Throughput single-thread untuk 32-byte input:

| CPU | Tanpa SHA-NI | Dengan SHA-NI |
|---|---|---|
| Single-thread | 25\u201340 MH/s | 80\u2013120 MH/s |
| 4-core paralel | 100\u2013160 MH/s | 320\u2013480 MH/s |

Cek apakah CPU kamu punya:
```bash
grep -o 'sha_ni' /proc/cpuinfo | head -1
```

---

## Mining pool (shared work scheduler)

Layout:

```
                    \u250c\u2500\u2500 mpsc channel \u2500\u2500\u2500\u2500\u2510
account A loop \u2500\u2500\u2500\u2500\u2500\u25b6\u2502  jobs queue       \u2502
account B loop \u2500\u2500\u2500\u2500\u2500\u25b6\u2502  (FIFO, depth=N)  \u2502
account C loop \u2500\u2500\u2500\u2500\u2500\u25b6\u2502                    \u2502
...                  \u2514\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u252c\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2518
                              \u2502
                              \u25bc
                    \u250c\u2500\u2500 dispatcher (1 task) \u2500\u2500\u2510
                    \u2502  pull job, kasih ke    \u2502
                    \u2502  spawn_blocking thread \u2502
                    \u2514\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u252c\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2518
                             \u2502
                             \u25bc
                    \u250c\u2500\u2500 spawn_blocking task \u2500\u2500\u2510
                    \u2502  std::thread::scope    \u2502
                    \u2502  fork N OS thread:     \u2502
                    \u2502    thread 0: nonce 0,4,8...
                    \u2502    thread 1: nonce 1,5,9...
                    \u2502    thread 2: nonce 2,6,10...
                    \u2502    thread 3: nonce 3,7,11...
                    \u2502  saling cancel via    \u2502
                    \u2502  Arc<AtomicBool>      \u2502
                    \u2514\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u252c\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2518
                             \u2502
                             \u25bc oneshot reply
                  account loop receive (nonce, elapsed_ms)
                             \u2502
                             \u25bc
                  POST /mint ke rpow2
```

Kenapa 1 job pakai semua N OS thread (bukan 1 thread per job)?

- **Latency wall-clock**: 1 challenge dengan 4 thread = solved dalam waktu/4. 1 challenge dengan 1 thread, sambil 3 challenge lain juga 1 thread = sama-sama waktu/1 dari sudut pandang account, tapi total throughput agregat sama.
- **Network dominasi**: di rpow2 dengan difficulty ~24 bits, PoW \u00b1 80ms di 4-core, network round-trip \u00b1 200\u2013500ms. Account-loop spend > 80% waktu nunggu network. CPU sebagian besar waktu idle.
- **Scheduling sederhana**: FIFO queue + 1 dispatcher = trivial. Tidak perlu work-stealing antar-job.

**Konsekuensi**: kalau target_accounts > queue_depth, account loop akan block sampai dispatcher pop next slot. Default queue_depth = max(target_accounts, 8). Dengan 100 akun, queue_depth = 100 \u2014 setiap akun bisa submit tanpa block kecuali ada antrian.

### Cooperative cancellation

```rust
// Per job
let cancel = Arc::new(AtomicBool::new(false));

// Tiap thread loop, check cancel tiap 4096 hash:
loop {
    if cancel.load(Ordering::Relaxed) { return None; }
    for _ in 0..4096 {
        // hash, kalau win:
        cancel.store(true, ...);
        return Some(nonce);
    }
}
```

Saat 1 thread temu solution, set cancel \u2192 thread lain bail out batch berikutnya. Latency cancel \u00b1 50 \u00b5s pada 80 MH/s.

---

## Auth flow (magic link end-to-end)

```
        register_new_account()
              \u2502
              \u25bc
        allocate_email()  \u2500\u25b6 EmailProvider (catchall/tempmail/gmail_alias)
              \u2502           generate alamat unik, kalau tempmail bikin mailbox
              \u25bc
        Rpow2Client::new(api_base, user_agent, no_cookie)
              \u2502
              \u25bc
        POST /auth/request {email}
              \u2502
              \u25bc
        wait_for_verify_link(handle, timeout=120s)
              \u2502     loop {
              \u2502       sleep poll_interval_ms;
              \u2502       check inbox (IMAP/REST);
              \u2502       kalau ada email To: <email> dengan URL pattern
              \u2502         https://api.rpow2.com/auth/verify?token=...
              \u2502         break
              \u2502     }
              \u25bc
        verify_link(url)
              \u2502     // pakai one-off client dengan redirect=NONE
              \u2502     // GET url \u2192 server kirim 302 + Set-Cookie
              \u2502     // ekstrak rpow_session=...
              \u25bc
        client.set_session_cookie(cookie)
              \u2502
              \u25bc
        client.me()  \u25b6  capture canonical email + balance awal
              \u2502
              \u25bc
        return AccountRecord { status: Active, cookie, ... }
```

Kenapa `verify_link` pakai client one-off dengan redirect=none?

Default reqwest follow redirect sampai 10x. Verify endpoint mungkin redirect ke `https://rpow2.com/?welcome=true` setelah set cookie. Kalau follow, kita liat response dari rpow2.com (yang TIDAK ada Set-Cookie untuk api.rpow2.com lagi). Dengan redirect=none, kita capture `Set-Cookie` dari respons API langsung sebelum redirect.

### Refresh flow (cookie expired)

```rust
async fn refresh_existing_account(cfg, provider, record: &mut AccountRecord) {
    // Bedanya cuma 1: alamat email tetap (tidak allocate baru),
    // sisanya sama persis seperti register flow.
    POST /auth/request { email: record.email }  // pakai email lama
    wait_for_verify_link(synthetic_handle { address: record.email })
    verify_link(url)
    record.session_cookie = new_cookie
    record.status = Active
}
```

Asumsi: rpow2 itu passwordless \u2014 magic link selalu attach ke email yang sama. Cookie baru = sesi baru, akun tetap.

---

## State machine per akun

```
                  +-----------+
                  |  Pending  |    \u2190 baru add ke state.json
                  +-----------+
                       \u2502 register sukses
                       \u25bc
                  +-----------+
   refresh OK    |  Active   |  \u2500\u2500\u2500\u25b6 mining loop
   \u250c\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u25b6+-----------+
   \u2502                  \u2502
   \u2502                  \u2502 401/403 dari API
   \u2502                  \u25bc
   \u2502             +-----------+
   \u2502             |  Expired  |    \u2190 di-queue untuk refresh
   \u2502             +-----------+
   \u2502                  \u2502 refresh failed terus-menerus (manual intervention)
   \u2502                  \u25bc
   \u2502             +-----------+
   \u2502             |   Dead    |
   \u2502             +-----------+
   \u2502
   \u2502   429 berkali-kali lipat
   \u2514\u2500\u2500\u2500 (otomatis tidak \u2500\u2500\u2500 +-----------+
       digunakan saat ini)     |  Banned   |
                               +-----------+
```

Mapping kode error \u2192 status:

| Error | Status baru |
|---|---|
| `Unauthorized` (401) | `Expired` |
| `Api { status: 403 }` | `Expired` |
| `Api { status: 451 }` (legal reason) | `Banned` |
| `RateLimited` (429) | tetap `Active`, tapi akun-specific back-off |
| `Network`, `Api 5xx` | tetap `Active`, retry |

Kalau status `Dead` atau `Banned`, mining loop sleep 60 detik dan loop ulang \u2014 tidak burn CPU. Akun ini hanya bisa dihidupkan dengan edit `state.json` manual.

---

## Event bus & dashboard

### Bus design: `tokio::sync::broadcast`

```rust
pub enum DashEvent {
    AccountStateChanged { email, status, balance, ... },
    MintCompleted { email, nonce, elapsed_ms, ... },
    Pooled { email, amount, master_email, ... },
    Aggregate { active, pending, expired, dead, total_mints, total_balance, ... },
    Log { level, message, ... },
}

pub struct DashBus {
    sender: Option<broadcast::Sender<DashEvent>>,  // None = dashboard disabled (no-op)
    log_buffer: Arc<Mutex<Vec<DashEvent>>>,         // ring buffer last 200 events
}
```

Setiap account loop, orchestrator, dan auto-pool publish ke bus. Dashboard task subscribe, update mirror state, render frame tiap 250ms.

### Critical bug dihindari

`broadcast` tidak replay event ke subscriber yang attach belakangan \u2014 event lost. Solusinya: receiver dibuat di `main.rs` SEBELUM publish event seed (`seed_from_state`), lalu di-pass ke dashboard task yang spawn belakangan:

```rust
let (bus, dash_rx) = if want_dashboard {
    let (b, rx) = DashBus::new(2048);
    (b, Some(rx))
} else {
    (DashBus::disabled(), None)
};

dashboard::seed_from_state(&state, &bus).await;   // events queue ke channel buffer
// Channel buffer (2048 slot) hold semua sampai dashboard task drain.

if let Some(rx) = dash_rx {
    tokio::spawn(async move {
        dashboard::run(rx, refresh_rate, shutdown_tx).await;
    });
}
```

### Render loop

```rust
loop {
    tokio::select! {
        _ = tick.tick() => {                        // 250ms tick
            while let Ok(ev) = rx.try_recv() {       // drain non-blocking
                state.ingest(ev);
            }
            if event::poll(0)? { /* check 'q' */ }
            terminal.draw(|f| draw(f, state))?;
        }
        _ = shutdown_rx.recv() => return Ok(()),
    }
}
```

Render frame = render header + accounts table + log + hint, semua via ratatui widgets.

---

## Persistensi state.json

### Atomic write (tahan crash mid-write)

```rust
pub async fn save(&self) -> FarmResult<()> {
    let snap = self.snapshot().await;             // clone struct
    let tmp = path.with_extension("json.tmp");
    spawn_blocking(move || {
        let raw = serde_json::to_vec_pretty(&snap)?;
        std::fs::write(&tmp, &raw)?;              // tulis ke tmp
        std::fs::rename(&tmp, &path)?;            // atomic rename
        Ok(())
    }).await
}
```

`rename(tmp \u2192 final)` adalah operasi atomic di filesystem POSIX. Crash bisa terjadi:
- Sebelum rename: tmp ada, final masih versi lama \u2192 OK, restart lihat versi lama.
- Setelah rename: final = versi baru, tmp ilang \u2192 OK.
- Saat rename: tidak mungkin, atomic.

### Trigger save

| Event | Trigger save |
|---|---|
| Account registered | `replenish_accounts` save setelah tiap sukses |
| Mint sukses | dari periodic flusher (30s) |
| Cookie refreshed | save setelah update |
| Error / status change | dari periodic flusher |
| Shutdown (q/Ctrl-C/SIGTERM) | final save sebelum exit |

Periodic flusher:
```rust
loop {
    tokio::select! {
        _ = interval.tick() => state.save().await,    // tiap 30s
        _ = shutdown_rx.recv() => break,
    }
}
```

Worst-case data loss: 30 detik mining progress. Akun + cookie tidak hilang.

---

## Diagram interaksi

```
            config.toml                              state.json
                \u2502                                        \u25b2
                \u25bc                                        \u2502
        \u250c\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2510                            atomic save \u2502
        \u2502   main.rs  \u2502                             every 30s + on event
        \u2514\u2500\u2500\u2500\u2500\u252c\u2500\u2500\u2500\u2500\u2500\u2500\u2518                                    \u2502
             \u2502 spawn                                   \u2502
             \u25bc                                         \u2502
       \u250c\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2510             \u250c\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2510
       \u2502  Orchestrator \u2502\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u25b6\u2502   StateStore   \u2502
       \u2514\u2500\u2500\u2500\u252c\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2518             \u2514\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2518
           \u2502 spawn 1 task per Active account                \u25b2
           \u25bc                                                \u2502
       \u250c\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2510                              update via
       \u2502  Account Loop  \u2502                                  \u2502
       \u2502  (per account) \u2502                              status, balance, last_seen
       \u2514\u2500\u2500\u2500\u2502\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2502\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2510
            \u2502             \u2502                                                           \u2502
            \u2502 submit job  \u2502 HTTP POST /challenge,/mint,/me                               \u2502
            \u25bc             \u25bc                                                           \u2502
       \u250c\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2510      \u250c\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2510                                  \u2502
       \u2502 MiningPool \u2502      \u2502  Rpow2Client  \u2502\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u25b6 api.rpow2.com    publish events
       \u2514\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2518      \u2514\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2518                                  \u2502
            \u25b2                                                                       \u2502
            \u2502 oneshot reply (nonce, elapsed_ms)                                       \u2502
            \u2502                                                                       \u25bc
                                                                              \u250c\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2510
                                                                              \u2502  DashBus    \u2502
                                                                              \u2502 (broadcast) \u2502
                                                                              \u2514\u2500\u2500\u2500\u2500\u2500\u252c\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2518
                                                                                    \u2502
                                                                                    \u25bc
                                                                              \u250c\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2510
                                                                              \u2502 Dashboard   \u2502
                                                                              \u2502 (ratatui)   \u2502
                                                                              \u2514\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2518
```

---

## Kenapa Rust (bukan Go/C)

**Hashing throughput**: PoW di rpow2 = SHA-256 32-byte input, sudah hardware-bound oleh SHA-NI. Setiap bahasa pakai instruksi yang sama:

| Bahasa | SHA-256 single-thread (32-byte) | Network/HTTP | Concurrency |
|---|---|---|---|
| **Rust + sha2 asm** | **80\u2013120 MH/s** | reqwest top-tier, http2 | tokio async/await |
| C + OpenSSL EVP | 80\u2013120 MH/s | libcurl, manual buffer mgmt | pthread + manual select |
| Go + crypto/sha256 | 70\u2013100 MH/s | net/http standard library | goroutine ergonomic |
| Hand-tuned 4\u00d7 SIMD AVX2 | 320\u2013400 MH/s | n/a | n/a |

Rust = sama cepat dengan C untuk hashing, tapi:
1. Memory-safe \u2014 no segfault, no UB.
2. Async/await ergonomic untuk multi-account I/O.
3. Cargo + serde + thiserror = ekosistem dewasa.
4. `sha2 = "asm"` enable SHA-NI otomatis tanpa compile flag tambahan.

C lebih ribet untuk gain 0%. Go 15% lebih lambat, tapi setup lebih simple kalau kamu udah familiar.

Kalau bottleneck-nya CPU (yang TIDAK terjadi di rpow2 saat ini), kita bisa swap `mine_range` ke implementasi 4\u00d7-stream SIMD untuk 4\u00d7 throughput. Architecture mining pool sengaja didesain pluggable.

---

## Trade-off besar yang dibuat

### 1. Cookie management manual (bukan reqwest CookieJar)

Pro: kita bisa persist cookie ke `state.json`, swap fresh setelah verify, bypass ada-tidaknya cookie-Bukti dari domain mismatch.

Con: butuh kode lebih untuk inject cookie tiap request.

### 2. 1 IMAP connection per poll (bukan IMAP IDLE)

Pro: simple. Tiap poll = TLS handshake + LOGIN + SELECT + SEARCH + LOGOUT, all-in-one.

Con: untuk > 50 concurrent registrations, overhead handshake mulai signifikan. v2 plan: 1 shared IDLE listener untuk semua.

### 3. Trait `EmailProvider` dyn (bukan generic)

Pro: bisa pilih backend di runtime via config. Single binary handle 3 backend.

Con: dynamic dispatch via vtable (~1ns overhead per call), tidak bisa inline. Negligible.

### 4. State as JSON, bukan SQLite

Pro: human-readable, gampang manual edit, no schema migration.

Con: full rewrite tiap save (atomic). At 1000 accounts, save ~100KB \u2014 negligible. Beyond 10k akun, mungkin pertimbangkan SQLite.

### 5. 1 challenge sekaligus di mining pool (bukan paralel queue)

Pro: scheduling trivial (FIFO), per-challenge wall-time minimal (\u22484 ngacir bareng).

Con: account loop bisa block kalau queue penuh. Kompensasi: queue_depth = max(target_accounts, 8) \u2014 cukup besar.

### 6. ReqWest dengan rustls (bukan native-tls)

Pro: pure Rust, no OpenSSL system dep di runtime, deterministic TLS behavior.

Con: native-tls support OS trust store dan SNI features yang reqwest+rustls tidak support nativeely. Untuk plain HTTPS biasa-biasa (yang mana case kita), tidak masalah.

---

## Extending: hal-hal yang gampang di-add

### Add provider email keempat (e.g. ProtonMail Bridge)

1. Bikin struct `ProtonProvider` impl `EmailProvider` di `src/email/proton.rs`.
2. Add ke `EmailProviderKind` enum di `src/config.rs`.
3. Add parser di `match` di `src/email/mod.rs::build_provider`.
4. Tambah block `[email.proton]` ke `config.example.toml` dan `KONFIGURASI.md`.

### Add proxy support

1. Tambah field `[proxy]` di `Config`.
2. Modifikasi `Rpow2Client::new` accept `proxy: Option<String>` \u2014 pass ke `reqwest::Client::builder().proxy()`.
3. Per-account proxy stickiness: simpan proxy URL di `AccountRecord`.

### Add multi-master auto-pool

1. Ubah `master_email: String` jadi `master_emails: Vec<String>`.
2. Saat send, pilih random dari list (atau weighted).

### Add web dashboard (read-only)

1. Add `axum` ke deps.
2. Spawn HTTP server task subscribe ke `DashBus`.
3. Endpoint `/api/state` return JSON snapshot dari `StateStore`.
4. Static HTML + JS untuk render.

---

## Kalau mau dive deeper

Source code dokumentasi diri sendiri \u2014 setiap modul punya doc-comment header yang bahas tanggung jawab + decision rationale. Mulai dari:

1. `src/lib.rs` \u2014 daftar modul.
2. `src/orchestrator.rs` \u2014 entry orchestrasi utama.
3. `src/miner/scheduler.rs` \u2014 mining pool internals.
4. `src/auth/mod.rs` \u2014 register flow.

Generate HTML docs dengan:

```bash
cargo doc --release --no-deps --open
```

Buka di browser local \u2014 navigasi visual lebih enak dari baca raw.
