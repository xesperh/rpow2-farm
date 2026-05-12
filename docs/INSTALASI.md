# Panduan Instalasi rpow2-farm

Panduan ini mengasumsikan kamu punya **VPS Linux fresh** (Ubuntu 22.04 / 24.04 LTS atau Debian 12) dan akses SSH dengan **user normal yang punya `sudo`** (BUKAN root).

> \u26a0\ufe0f **Belum punya user normal? VPS masih root + password?**
> Stop di sini, baca dulu **[`VPS-HARDENING.md`](VPS-HARDENING.md)** untuk bikin user baru, setup SSH key, disable root login, dan harden VPS. Setelah selesai, balik kemari dengan login user `farm` (atau apapun nama user-nya).

---

## Daftar isi

1. [Persiapan VPS](#persiapan-vps)
2. [Install Rust toolchain](#install-rust-toolchain)
3. [Install build dependencies](#install-build-dependencies)
4. [Clone repo](#clone-repo)
5. [Build release binary](#build-release-binary)
6. [Bikin config.toml](#bikin-configtoml)
7. [Smoke test](#smoke-test)
8. [Lanjut ke email setup](#lanjut-ke-email-setup)
9. [Quick install via script](#quick-install-via-script)

---

## Persiapan VPS

### 1. Login sebagai user normal (BUKAN root)

```bash
ssh ubuntu@<ip-vps-kamu>
# atau debian / username apapun yang sudo-able
```

Kalau VPS-nya cuma kasih akses root, bikin user dulu:

```bash
adduser ubuntu
usermod -aG sudo ubuntu
su - ubuntu
```

> **Kenapa bukan root?** Rust toolchain pasang di `$HOME/.rustup` dan `$HOME/.cargo`, bukan system-wide. Jalanin sebagai root bisa bikin kepemilikan file kacau dan dependencies sistem ter-mix.

### 2. Update sistem

```bash
sudo apt-get update
sudo apt-get upgrade -y
```

### 3. Pastikan time sync benar

rpow2 mungkin reject request dengan `future-dated` timestamp. Pasang NTP:

```bash
sudo apt-get install -y ntp
sudo systemctl enable --now ntp
date  # harus sama dengan jam server NTP, beda max 1 menit
```

---

## Install Rust toolchain

Cara resmi via `rustup`:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable
```

Output akhir akan bilang:

```
Rust is installed now. Great!
```

Aktifkan environment di shell saat ini:

```bash
. "$HOME/.cargo/env"
```

Verifikasi:

```bash
cargo --version
# cargo 1.82.0 (8f40fc59f 2024-08-21)  \u2190 versi mungkin beda, asal 1.74+
rustc --version
```

> **Kenapa harus 1.74+?** Beberapa dependency (`tokio 1.40`, `ratatui 0.28`) butuh edition 2021 features yang stabil di 1.74+.

---

## Install build dependencies

Beberapa crate (`reqwest` dengan rustls, `async-native-tls`) butuh OpenSSL headers + pkg-config + build-essential:

```bash
sudo apt-get install -y \
    build-essential \
    pkg-config \
    libssl-dev \
    ca-certificates \
    git \
    htop
```

`htop` opsional, tapi enak buat monitor CPU sambil farm jalan.

> **Note**: Walaupun project ini pakai `rustls-tls` (bukan native OpenSSL), `async-native-tls` (untuk IMAP) tetap butuh `libssl-dev`. Kalau kamu pakai backend tempmail saja dan tidak butuh IMAP, secara teori bisa skip `libssl-dev` \u2014 tapi gampang banget ganti backend nanti, jadi pasang aja sekalian.

---

## Clone repo

```bash
cd $HOME
git clone <YOUR_REPO_URL> rpow2-farm
cd rpow2-farm
```

Kalau repo private, butuh SSH key atau personal access token. Atau zip-upload via `scp`:

```bash
# Dari mesin lokal
scp rpow2-farm.zip ubuntu@<ip-vps>:~/
# Di VPS
unzip rpow2-farm.zip && cd rpow2-farm
```

---

## Build release binary

```bash
cargo build --release
```

**Lama**: 3\u20135 menit di VPS 4-vCPU. Cargo akan:

1. Download \~80 dependency crate dari crates.io.
2. Compile semuanya sekali (cached di `~/.cargo/registry`).
3. Compile binary dengan `opt-level=3`, `lto=fat`, `codegen-units=1`. Ini bikin binary lebih kencang tapi lambat di-compile.

Output: `./target/release/rpow2-farm` (sekitar 15\u201320 MB stripped).

### Kalau build gagal

Common errors:

| Error | Solusi |
|---|---|
| `failed to run custom build command for openssl-sys` | `sudo apt-get install libssl-dev pkg-config` |
| `linker cc not found` | `sudo apt-get install build-essential` |
| `error: cannot find -lssl` | `sudo apt-get install libssl-dev` |
| `error[E0463]: can't find crate for std` | Toolchain corrupt: `rustup self update && rustup update stable` |
| `out of memory` (saat link stage di VPS \u22641 GB RAM) | Tambah swap: `sudo fallocate -l 2G /swapfile && sudo chmod 600 /swapfile && sudo mkswap /swapfile && sudo swapon /swapfile` |

### Verifikasi build

```bash
./target/release/rpow2-farm --version
# rpow2-farm 0.2.0
./target/release/rpow2-farm --help
```

---

## Bikin config.toml

```bash
cp config.example.toml config.toml
```

`config.example.toml` udah lengkap, tapi pakai placeholder. Yang HARUS kamu edit minimal:

1. **`target_accounts`** (default 50) \u2014 berapa akun mau dibikin.
2. **`mining_workers`** (default 0 = auto) \u2014 0 berarti `cpu_cores - 1`. Manual: 3 untuk VPS 4-core kamu.
3. **`[email]`** block \u2014 pilih satu provider (`catchall_imap` / `tempmail` / `gmail_alias`) dan isi block-nya. Detail di [`EMAIL-SETUP.md`](EMAIL-SETUP.md).
4. **`[auto_pool]`** kalau mau auto-collect ke wallet master.

Contoh minimal pakai mail.tm (paling cepat untuk test):

```toml
target_accounts = 5
mining_workers = 0   # auto = num_cpus - 1
state_path = "state.json"

[email]
provider = "tempmail"

# Sisanya pakai default. Lihat config.example.toml.

[rpow2]
api_base = "https://api.rpow2.com"
```

Lebih detail di [`KONFIGURASI.md`](KONFIGURASI.md).

---

## Smoke test

### 1. Cek hashrate CPU

```bash
./target/release/rpow2-farm bench
# single-thread SHA-256 (32-byte input): 95.42 MH/s (190837000 hashes in 2000 ms)
```

Angka ekspektasi:

| CPU | Hashrate single-thread |
|---|---|
| AMD EPYC 9354P (Zen 4) | 100\u2013130 MH/s |
| AMD Ryzen 5/7/9 (Zen 3+) | 90\u2013120 MH/s |
| Intel Xeon Ice Lake+ (SHA-NI) | 80\u2013110 MH/s |
| Intel/AMD lama TANPA SHA-NI | 25\u201340 MH/s |

Kalau angka kamu < 50 MH/s, CPU kemungkinan tidak punya SHA-NI \u2014 tetap jalan, cuma mining 3\u20134\u00d7 lebih lambat. Cek dengan:

```bash
grep -o 'sha_ni' /proc/cpuinfo | head -1
# kalau kosong, CPU tidak support SHA-NI
```

### 2. Cek config valid

```bash
./target/release/rpow2-farm print-config
# Harusnya echo balik config kamu (dengan defaults yang sudah di-fill).
# Kalau ada error parsing/validasi, akan exit dengan pesan jelas.
```

### 3. Cek state file

```bash
./target/release/rpow2-farm list
# # 0 accounts in state.json
```

State masih kosong \u2014 wajar untuk pertama kali. Setelah farm jalan, daftar akun yang berhasil register akan muncul di sini.

---

## Lanjut ke email setup

Sebelum jalanin farm di mode normal, kamu HARUS pilih dan setup email backend. Tanpa ini, auto-registrasi gagal di langkah `wait_for_verify_link`.

\u2192 Lanjut ke **[`EMAIL-SETUP.md`](EMAIL-SETUP.md)**

---

## Quick install via script

Kalau ngga mau ngetik manual, ada `deploy/install-vps.sh` yang otomatis-in semua langkah di atas:

```bash
# Set repo URL kamu
export RPOW2_FARM_REPO=https://github.com/<your-fork>/rpow2-farm

# Run installer (jangan sebagai root!)
bash <(curl -fsSL https://raw.githubusercontent.com/<your-fork>/rpow2-farm/main/deploy/install-vps.sh)
```

Script ini akan:

1. `apt update && install` build deps.
2. Install Rust via rustup.
3. Clone repo ke `~/rpow2-farm`.
4. `cargo build --release`.
5. Bikin `config.toml` dari example.
6. Bikin `state.json` kosong.
7. Run `bench` 1.5 detik biar kamu tau hashrate.

Setelah itu, kamu tinggal edit `config.toml` (terutama `[email]` block) dan jalanin.

---

## Setelah instalasi

Setelah binary terbangun + config terisi:

- **[`PEMAKAIAN.md`](PEMAKAIAN.md)** \u2014 cara jalanin (foreground, systemd, Docker), monitoring, scaling.
- **[`KONFIGURASI.md`](KONFIGURASI.md)** \u2014 fine-tuning angka di config.toml.
- **[`FAQ.md`](FAQ.md)** \u2014 troubleshooting kalau ada error.
