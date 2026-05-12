# rpow2-farm \u2014 Dokumentasi Bahasa Indonesia

> Multi-account miner untuk [rpow2.com](https://rpow2.com) dengan auto-registrasi, verifikasi email otomatis, mining pool bersama, auto-pool, dan dashboard TUI live.

Dokumentasi ini ditujukan untuk pengguna yang ingin **menjalankan farm mining rpow2** di VPS Linux. Kalau kamu cuma butuh referensi singkat dalam Bahasa Inggris, lihat [`README.md`](../README.md) di root repo.

---

## Daftar isi

1. [Apa itu rpow2-farm?](#apa-itu-rpow2-farm)
2. [Beda dengan miner asli](#beda-dengan-miner-asli)
3. [Cara baca dokumentasi ini](#cara-baca-dokumentasi-ini)
4. [Persyaratan VPS](#persyaratan-vps)
5. [Quick start (5 menit)](#quick-start-5-menit)
6. [File dokumentasi lain](#file-dokumentasi-lain)
7. [Disclaimer / risiko](#disclaimer--risiko)

---

## Apa itu rpow2-farm?

rpow2.com adalah situs faucet/PoW (proof-of-work). Pengguna mining token RPOW dengan menyelesaikan SHA-256 puzzle, dan token bisa dikirim antar akun.

**rpow2-farm** adalah tool yang:

1. **Mendaftarkan banyak akun otomatis** \u2014 bot generate email random, kirim ke endpoint `/auth/request`, baca email verifikasi, klik link, simpan cookie.
2. **Mining paralel di banyak akun** \u2014 satu shared mining pool memakai semua core CPU, di-share antar akun via FIFO queue.
3. **Otomatis refresh sesi** kalau cookie expired.
4. **Auto-pool token** \u2014 otomatis kirim balance dari akun-akun ke 1 wallet master begitu balance >= threshold.
5. **Monitoring real-time** lewat dashboard TUI di terminal.

Protokol API rpow2 di-reverse-engineer dari bundle JS yang publik.

---

## Fitur utama

| Fitur | rpow2-farm |
|---|---|
| Login | Otomatis (email magic link) |
| Akun expired | Auto-refresh dengan magic link baru |
| Mining | Shared pool, semua core fokus 1 challenge sekaligus |
| Retry | Berbeda per jenis error (401 vs 429 vs network) |
| Rate-limit | Terdeteksi, akun di-back-off |
| Status | Dashboard TUI live |
| Auto-collect | Auto-pool ke wallet master |
| State | JSON `state.json`, tahan crash |
| HTTP | HTTP/2 connection pool |
| Logging | structured `tracing` (file + JSON optional) |

---

## Cara baca dokumentasi ini

Urutan baca yang disarankan untuk pengguna baru:

1. **[`VPS-HARDENING.md`](VPS-HARDENING.md)** \u2014 **WAJIB pertama** kalau VPS masih root + password. Bikin user baru, SSH key, disable root login, firewall, fail2ban.
2. **[`INSTALASI.md`](INSTALASI.md)** \u2014 install Rust, build binary, taruh config.
3. **[`EMAIL-SETUP.md`](EMAIL-SETUP.md)** \u2014 pilih dan setup 1 dari 3 backend email.
4. **[`KONFIGURASI.md`](KONFIGURASI.md)** \u2014 fine-tune `config.toml` sesuai target.
5. **[`PEMAKAIAN.md`](PEMAKAIAN.md)** \u2014 jalanin, monitor, scaling.
6. **[`ARSITEKTUR.md`](ARSITEKTUR.md)** \u2014 (opsional, kalau penasaran cara kerja internalnya).
7. **[`FAQ.md`](FAQ.md)** \u2014 buka kalau ada error / hal aneh.

Kalau kamu **udah pernah pakai miner serupa** dan tinggal mau cepat:

```bash
# Asumsi VPS Ubuntu 22.04+, sudah login sebagai user normal (bukan root)
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
. "$HOME/.cargo/env"
sudo apt-get install -y build-essential pkg-config libssl-dev
git clone <repo> rpow2-farm && cd rpow2-farm
cargo build --release
cp config.example.toml config.toml
# Edit config.toml \u2192 isi [email] block
./target/release/rpow2-farm
```

---

## Persyaratan VPS

Spec minimum yang masuk akal:

| Komponen | Minimum | Rekomendasi (untuk 100\u2013300 akun) |
|---|---|---|
| CPU | 2 vCPU | 4+ vCPU dengan SHA-NI (AMD Zen 2+, Intel Ice Lake+) |
| RAM | 1 GB | 4+ GB |
| Storage | 5 GB | 10 GB |
| OS | Linux x86_64 | Ubuntu 22.04 / 24.04 LTS atau Debian 12 |
| Network | IPv4 + outbound HTTPS:443 | + IMAPS:993 kalau pakai email backend IMAP |
| GPU | Tidak perlu | Tidak perlu \u2014 PoW pakai CPU-SHA-NI |

**Catatan**: VPS tester punya AMD EPYC 9354P 4-vCPU, 15 GB RAM, 200 GB disk \u2014 itu jauh lebih dari cukup untuk 100\u2013300 akun. Lihat [`PEMAKAIAN.md \u2192 Estimasi kapasitas`](PEMAKAIAN.md#estimasi-kapasitas) untuk angka detail.

---

## Quick start (5 menit)

Untuk yang udah familiar dengan VPS Linux + Rust:

```bash
# 1. Install Rust toolchain (skip kalau sudah ada)
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
. "$HOME/.cargo/env"

# 2. Install build deps
sudo apt-get update
sudo apt-get install -y build-essential pkg-config libssl-dev

# 3. Clone repo
git clone <YOUR_REPO_URL> rpow2-farm
cd rpow2-farm

# 4. Build release binary (3-5 menit di 4-vCPU VPS)
cargo build --release

# 5. Bikin config dari template
cp config.example.toml config.toml

# 6. Edit config: pilih email backend (lihat EMAIL-SETUP.md)
nano config.toml

# 7. Smoke test \u2014 cek hashrate CPU dulu
./target/release/rpow2-farm bench

# 8. Run foreground (Ctrl+C atau 'q' untuk berhenti)
./target/release/rpow2-farm
```

Kalau semua jalan, kamu akan lihat dashboard TUI seperti ini:

```text
\u250c rpow2-farm v0.2.0 \u2014 uptime 02m31s \u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2510
\u2502 ACTIVE   47 PENDING  1 EXPIRED  2 DEAD  0                    \u2502
\u2502 MINTS   284 BALANCE  284 RATE 12.4 mints/min                  \u2502
\u2514\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2518
\u250c Accounts (50) \u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2510
\u2502 EMAIL                       STATUS  BAL MINTED LAST MINT ERR \u2502
\u2502 a8j2x9...@yourdomain.click   ACTIVE   12     12     2s ago  - \u2502
\u2502 b7k1p3...@yourdomain.click   ACTIVE    7      7     5s ago  - \u2502
\u2502 ...                                                          \u2502
\u2514\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2518
```

---

## File dokumentasi lain

| File | Isi |
|---|---|
| [`VPS-HARDENING.md`](VPS-HARDENING.md) | Bikin user baru, SSH key, disable root login, UFW, fail2ban, setup Remote-SSH |
| [`INSTALASI.md`](INSTALASI.md) | Install dari nol di VPS baru \u2014 Rust, build deps, clone, build, config |
| [`EMAIL-SETUP.md`](EMAIL-SETUP.md) | Setup 3 backend email: Cloudflare catchall, mail.tm, Gmail alias |
| [`SOLVER-SETUP.md`](SOLVER-SETUP.md) | Setup Cloudflare Turnstile solver \u2014 self-host Camoufox di laptop + reverse SSH tunnel, ATAU pakai paid service (2Captcha / CapSolver / AntiCaptcha / NopeCHA) |
| [`KONFIGURASI.md`](KONFIGURASI.md) | Reference tiap field di `config.toml` |
| [`PEMAKAIAN.md`](PEMAKAIAN.md) | Run di foreground, systemd, Docker, monitoring, scaling, hot-reload |
| [`ARSITEKTUR.md`](ARSITEKTUR.md) | Cara kerja internal: PoW, mining pool, state machine, event bus |
| [`FAQ.md`](FAQ.md) | Tanya-jawab + troubleshooting umum |

---

## Disclaimer / risiko

Tool ini melakukan **mass-account creation** terhadap rpow2.com. Sebelum jalanin, paham dulu:

1. **TOS rpow2**: Cek apakah TOS situs melarang multi-account/automated mining. Project ini disediakan untuk **edukasi reverse-engineering & sistem terdistribusi**. Penggunaan komersial / mass-abuse adalah tanggung jawab kamu sendiri.
2. **IP risk**: Semua akun mining dari 1 IP VPS. Server bisa fingerprint pola dan ban IP. Mulai dari 10\u201320 akun dulu, naik bertahap.
3. **Email backend**: Kalau pakai mail.tm, rpow2 bisa block disposable domain. Kalau pakai Gmail plus-alias, kemungkinan besar terdeteksi sebagai duplikat.
4. **Rate-limit**: Kalau IP kena 429 berulang, miner secara otomatis back-off. Tapi kalau persistent, IP udah ke-flag \u2014 ganti VPS atau pakai proxy (belum di-implement, di-roadmap v2).
5. **Token economy**: rpow2 adalah situs faucet eksperimental. Token RPOW belum tentu punya nilai finansial. Jangan harapkan profit besar.

Kontributor proyek ini tidak bertanggung jawab atas konsekuensi dari penggunaan kamu. Pakailah dengan tanggung jawab dan dalam batas TOS situs target.
