# Panduan Pemakaian rpow2-farm

Dokumen ini ngebahas pemakaian sehari-hari setelah farm udah ter-install dan email backend udah siap.

---

## Daftar isi

1. [CLI subcommands](#cli-subcommands)
2. [Mode jalanin](#mode-jalanin)
3. [Membaca dashboard TUI](#membaca-dashboard-tui)
4. [Membaca state.json](#membaca-statejson)
5. [Membaca log file](#membaca-log-file)
6. [Estimasi kapasitas](#estimasi-kapasitas)
7. [Scaling: dari 10 ke 300 akun](#scaling-dari-10-ke-300-akun)
8. [Operasi rutin](#operasi-rutin)
9. [Backup & recovery](#backup--recovery)

---

## CLI subcommands

```bash
./target/release/rpow2-farm --help
```

| Command | Fungsi |
|---|---|
| `rpow2-farm` (no args) | Run farm dengan dashboard. Default. |
| `rpow2-farm run` | Idem. Eksplisit. |
| `rpow2-farm run --no-dashboard` | Run tanpa TUI (untuk systemd / Docker / pipe ke file). |
| `rpow2-farm bench` | Benchmark hashrate SHA-256 single-thread. |
| `rpow2-farm bench --duration-ms 5000` | Benchmark 5 detik (lebih akurat). |
| `rpow2-farm list` | Dump semua akun di state.json (status, balance, dll). |
| `rpow2-farm print-config` | Echo config setelah apply default + validasi. |

Global flag:

```bash
./target/release/rpow2-farm --config /path/to/config.toml [subcommand]
```

---

## Mode jalanin

### A) Foreground dengan TUI dashboard (paling enak buat tuning)

```bash
cd ~/rpow2-farm
./target/release/rpow2-farm
```

- Ctrl+C atau **`q` / `Esc`** untuk berhenti graceful.
- State otomatis di-flush ke disk.
- Cocok untuk **debugging** dan **tuning awal**.

### B) Background via `nohup`

```bash
nohup ./target/release/rpow2-farm --no-dashboard >> logs/farm.out 2>&1 &
echo $! > farm.pid

# Cek progress
tail -f logs/farm.out
tail -f logs/farm.log

# Stop
kill -TERM $(cat farm.pid)
```

Cocok untuk **lab / staging**, tapi tidak survive reboot. Untuk production pakai systemd.

### C) Background via systemd (production)

Edit `deploy/rpow2-farm.service` dulu — ubah `User`, `Group`, `WorkingDirectory` sesuai user kamu. Misal kalau username VPS-mu `farm` (sesuai [`VPS-HARDENING.md`](VPS-HARDENING.md)):

```ini
User=farm
Group=farm
WorkingDirectory=/home/farm/rpow2-farm
ExecStart=/home/farm/rpow2-farm/target/release/rpow2-farm --config /home/farm/rpow2-farm/config.toml run --no-dashboard
ReadWritePaths=/home/farm/rpow2-farm
```

Ganti `farm` ke username VPS kamu kalau pakai nama lain (misal `ubuntu`, `debian`, dll).

Install + enable:

```bash
sudo cp deploy/rpow2-farm.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable rpow2-farm
sudo systemctl start rpow2-farm
```

Operasi:

```bash
sudo systemctl status rpow2-farm           # cek status + last log lines
sudo systemctl restart rpow2-farm          # restart graceful
sudo systemctl stop rpow2-farm             # stop
sudo journalctl -u rpow2-farm -f           # tail log live
sudo journalctl -u rpow2-farm --since "1 hour ago"
sudo journalctl -u rpow2-farm -p err       # error level only
```

Auto-restart kalau crash udah dikonfigurasi di unit (`Restart=on-failure`, `RestartSec=10s`).

### D) Docker

Build image:

```bash
docker build -t rpow2-farm .
```

Run:

```bash
mkdir -p logs
touch state.json
docker run -d \
  --name rpow2-farm \
  --restart unless-stopped \
  -v $(pwd)/config.toml:/app/config.toml:ro \
  -v $(pwd)/state.json:/app/state.json \
  -v $(pwd)/logs:/app/logs \
  rpow2-farm

# Operasi
docker logs -f rpow2-farm
docker stop rpow2-farm
docker start rpow2-farm
docker rm -f rpow2-farm
```

Catatan Docker:

- Tidak ada TUI (no TTY). Otomatis pakai `--no-dashboard`.
- State + log harus di-mount sebagai volume biar tidak ilang saat container di-recreate.
- Image final \~50 MB (debian-slim + binary stripped).

---

## Membaca dashboard TUI

Layout 4-bagian dari atas ke bawah:

### 1. Header (4 baris)

```text
\u250c rpow2-farm v0.2.0 \u2014 uptime 02h14m \u2500\u2510
\u2502 ACTIVE   47  PENDING  1 EXPIRED  2 DEAD  0
\u2502 MINTS  1284  BALANCE 1284 RATE 12.4 mints/min
\u2514\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2518
```

| Field | Arti |
|---|---|
| `ACTIVE` | Akun valid + sedang mining. |
| `PENDING` | Akun baru dibuat, belum login. |
| `EXPIRED` | Cookie expired, sedang di-queue untuk refresh. |
| `DEAD` | Permanent failure (jangan dimine lagi). Jarang. |
| `MINTS` | Total mint sukses sejak farm start. |
| `BALANCE` | Sum balance semua akun (dari `/me`). |
| `RATE` | Mints per menit dalam 60 detik terakhir. Angka real-throughput. |

### 2. Tabel akun (mengisi sisa layar atas)

```text
\u250c Accounts (50) \u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2510
\u2502 EMAIL                STATUS BAL MINTED LAST MINT ERR \u2502
\u2502 a8j2x9...@dom.click  ACTIVE  12     12     2s ago   - \u2502
\u2502 b7k1p3...@dom.click  ACTIVE   7      7     5s ago   - \u2502
\u2502 c1d2e3...@dom.click  EXPIRED  3      3   45m ago 401 \u2502
\u2502 ...                                                  \u2502
\u2514\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2518
```

Sorted by `MINTED` desc, lalu alphabetical email. Kalau total akun > tinggi terminal, sebagian tidak terlihat (scroll TUI belum di-implement \u2014 v2).

| Kolom | Arti |
|---|---|
| EMAIL | Alamat email (truncate kalau panjang). |
| STATUS | ACTIVE / PENDING / EXPIRED / BANNED / DEAD. Color-coded. |
| BAL | Balance saat ini. |
| MINTED | Total mints semua waktu. |
| LAST MINT | Relatif: `5s ago`, `2m ago`, `1h ago`, `-` kalau belum pernah. |
| ERR | Pesan error terakhir (truncate 18 char). |

### 3. Log scrollback (8 baris fixed)

```text
\u250c Log \u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2510
\u2502 21:04:32 INFO  registered: dddd@dom.click  \u2502
\u2502 21:04:35 INFO  aaaa@... mint nonce=12345    \u2502
\u2502 21:05:12 WARN  bbbb@... rate-limited        \u2502
\u2502 21:06:01 ERROR cccc@... cookie expired      \u2502
\u2514\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2500\u2518
```

Last 200 events di-buffer in-memory. Untuk full history pakai `logs/farm.log`.

### 4. Hint bar (1 baris)

```text
 [q] quit    sort: minted desc
```

Keyboard:

| Key | Action |
|---|---|
| `q`, `Q`, `Esc` | Graceful shutdown. State di-flush, lalu exit. |

---

## Membaca state.json

Layout file:

```json
{
  "version": 1,
  "accounts": [
    {
      "email": "k7q3xm21vbnpf80a@yourdomain.click",
      "user_agent": "Mozilla/5.0 ...",
      "session_cookie": "rpow_session=...",
      "session_acquired_at": "2026-01-15T08:23:14Z",
      "balance": 12,
      "minted_total": 12,
      "sent_total": 0,
      "received_total": 0,
      "status": "active",
      "last_error": null,
      "last_seen": "2026-01-15T09:14:02Z",
      "created_at": "2026-01-15T08:21:00Z"
    },
    ...
  ]
}
```

### Operasi via CLI

```bash
# Hitung jumlah akun
./target/release/rpow2-farm list | wc -l

# Tampilkan ringkas
./target/release/rpow2-farm list
# Active   k7q3xm...@yourdomain.click   balance=12    minted=12   cookie=yes
# Expired  c1d2e3...@yourdomain.click   balance=3     minted=3    cookie=yes

# Filter pakai jq
jq '.accounts[] | select(.status == "active") | .email' state.json
jq '[.accounts[] | .balance] | add' state.json    # total balance
jq '.accounts | length' state.json                 # total akun
jq '.accounts | group_by(.status) | map({status: .[0].status, count: length})' state.json
# [
#   {"status": "active", "count": 47},
#   {"status": "expired", "count": 2},
#   {"status": "pending", "count": 1}
# ]
```

### Edit manual

Kamu bisa edit `state.json` saat farm OFF:

- **`status`**: ubah ke `"dead"` untuk permanent-skip akun, atau `"active"` untuk paksa coba mining lagi.
- **`session_cookie`**: paste cookie dari browser kalau mau import akun manual yang udah register pakai email asli kamu.
- Tambah entry baru dengan `status: "active"` + cookie + email + user_agent untuk import bulk.

JANGAN edit saat farm jalan \u2014 file akan di-overwrite tiap 30 detik dan saat shutdown, perubahan kamu hilang.

---

## Membaca log file

Default path: `logs/farm.log`. Plain-text human-readable kecuali `[logging] json = true`.

```bash
# Tail live
tail -f logs/farm.log

# Filter error
grep -E '(WARN|ERROR)' logs/farm.log | tail -20

# Per-akun filter (kalau email akun jelas di-log)
grep '@yourdomain.click' logs/farm.log | grep ERROR

# JSON mode + jq filter
tail -f logs/farm.log | jq 'select(.level == "ERROR")'
```

### Logrotate setup (untuk production)

Bot tidak rotate log otomatis. Setup `logrotate` system:

```bash
sudo tee /etc/logrotate.d/rpow2-farm <<'EOF'
/home/farm/rpow2-farm/logs/*.log {
  daily
  rotate 14
  compress
  delaycompress
  missingok
  notifempty
  copytruncate
}
EOF
```

`copytruncate` penting karena bot keep file handle terbuka \u2014 tanpa ini, after rotate, log baru masuk ke file lama.

Test:

```bash
sudo logrotate -d /etc/logrotate.d/rpow2-farm  # dry-run
sudo logrotate -f /etc/logrotate.d/rpow2-farm  # force run
```

---

## Estimasi kapasitas

Untuk VPS AMD EPYC 9354P 4-vCPU, 15 GB RAM (spec kamu):

| `target_accounts` | CPU usage | RAM | Bottleneck | Risk IP-ban |
|---|---|---|---|---|
| 10\u201320 | < 3% | \u00b1 50 MB | Server per-account rate-limit | sangat rendah |
| 30\u201360 | 3\u20138% | \u00b1 100 MB | Server per-account rate-limit | rendah |
| **80\u2013150** | **5\u201315%** | **\u00b1 200 MB** | **Network round-trip** | **medium** |
| 200\u2013300 | 10\u201320% | \u00b1 350 MB | Per-IP rate-limit + pattern detection | tinggi (tanpa proxy) |
| 400+ | 20\u201340% | \u00b1 500 MB | Per-IP cap | sangat tinggi \u2014 wajib proxy |

**Sweet spot untuk single VPS tanpa proxy: 80\u2013150 akun**.

Asumsi:

- Mining cycle (challenge \u2192 PoW \u2192 mint): \u00b1 1\u20131.5 detik per akun.
- Per-akun throughput: \u00b1 0.5\u20131 mint/menit.
- 100 akun \u2192 50\u2013100 mints/menit aggregate.
- 4 core mining 100% paralel pakai semua waktu compute = \u00b1 20\u201380 ms per challenge (PoW di rpow2 ringan).

### Cek bottleneck real-time

Sambil farm jalan, di terminal kedua:

```bash
htop
# Cek %CPU per core. Kalau semua core <= 30%, bottleneck-nya I/O (network/IMAP).

ss -tan | grep -c ':443.*ESTAB'
# Jumlah koneksi TCP keluar ke port 443 (rpow2 + mail.tm + Cloudflare).

ss -tan | grep -c ':993.*ESTAB'
# Jumlah koneksi IMAP aktif. Kalau > 5 simultan, throttle IMAP polling.
```

---

## Scaling: dari 10 ke 300 akun

Jangan langsung jump ke 300. Ramp-up bertahap:

### Hari 1: 5 akun (smoke test)

```toml
target_accounts = 5
[loop_pacing]
sleep_after_mint_ms = 2000
sleep_jitter_ms     = 1000
```

Tujuan: konfirmasi pipeline jalan. Cek 5 akun mining 1 jam tanpa error 401/429.

### Hari 2\u20133: 30 akun

```toml
target_accounts = 30
[loop_pacing]
sleep_after_mint_ms = 1500
sleep_jitter_ms     = 750
```

Watch error pattern di log. Kalau > 5% rate kena 429, naikkan pacing.

### Minggu 1\u20132: 100 akun

```toml
target_accounts = 100
[loop_pacing]
sleep_after_mint_ms = 1000
sleep_jitter_ms     = 500
```

Sweet spot untuk VPS tunggal. Monitor `RATE` di dashboard \u2014 idealnya stabil 50\u2013100 mints/menit.

### Minggu 3+: 200\u2013300 akun (kalau IP belum ke-flag)

```toml
target_accounts = 250
[loop_pacing]
sleep_after_mint_ms = 800
sleep_jitter_ms     = 400
sleep_on_rate_limit_ms = 60000
```

Risk pattern detection naik di sini. Kalau banyak akun masuk EXPIRED tanpa pola jelas \u2192 IP udah ke-soft-ban. Stop, ganti VPS atau pakai proxy.

---

## Operasi rutin

### Restart graceful

```bash
# Kalau pakai systemd
sudo systemctl restart rpow2-farm

# Kalau pakai nohup
kill -TERM $(cat farm.pid)
sleep 5
nohup ./target/release/rpow2-farm --no-dashboard >> logs/farm.out 2>&1 &
echo $! > farm.pid
```

State auto-restored dari `state.json`. Akun-akun yang sudah Active akan langsung lanjut mining tanpa register ulang.

### Update binary tanpa kehilangan state

```bash
git pull
cargo build --release

# State + cookie tetap di state.json. Tidak perlu register ulang.
sudo systemctl restart rpow2-farm
```

### Reset total (delete semua akun + start fresh)

```bash
sudo systemctl stop rpow2-farm
mv state.json state.json.bak
sudo systemctl start rpow2-farm
# Akan register target_accounts akun baru dari awal.
```

### Increase target_accounts mid-run

1. Edit `config.toml` \u2192 `target_accounts = 150`.
2. Restart bot. Bot lihat state.json punya 100 \u2192 register 50 baru \u2192 lanjut mining 150 akun.

### Decrease target_accounts

1. Edit `config.toml` \u2192 `target_accounts = 50`.
2. Restart bot. Bot TIDAK delete akun \u2014 cuma stop register baru. 100 akun lama tetap mining.

   Untuk benar-benar buang akun, edit state.json manual: hapus entry, atau set `status: "dead"`.

---

## Backup & recovery

### Yang harus di-backup

- **`config.toml`** \u2014 settings + email backend creds. Sensitif (IMAP password). Jangan upload ke git public!
- **`state.json`** \u2014 cookie sesi semua akun. Kalau ilang, harus register ulang dari nol.
- **`logs/`** \u2014 opsional, untuk forensic.

### Backup script harian

```bash
#!/usr/bin/env bash
# /home/farm/rpow2-farm/backup.sh
set -e
TS=$(date +%Y%m%d-%H%M%S)
DEST=/home/farm/backups
mkdir -p "$DEST"
tar czf "$DEST/rpow2-farm-$TS.tar.gz" \
  --exclude='target/*' \
  --exclude='logs/*.log' \
  -C /home/farm rpow2-farm/state.json rpow2-farm/config.toml
# Keep last 14 backups
ls -1t "$DEST"/rpow2-farm-*.tar.gz | tail -n +15 | xargs -r rm
```

Cron:

```bash
crontab -e
# Tambahkan:
0 3 * * * /home/farm/rpow2-farm/backup.sh >> /home/farm/rpow2-farm/logs/backup.log 2>&1
```

### Restore dari backup

```bash
sudo systemctl stop rpow2-farm
cd /home/farm
tar xzf backups/rpow2-farm-20260108-030000.tar.gz
sudo systemctl start rpow2-farm
```

### Pindah ke VPS baru

1. **VPS lama**: backup `config.toml` + `state.json`.
2. **VPS baru**: install rpow2-farm fresh (lihat [`INSTALASI.md`](INSTALASI.md)).
3. Copy `config.toml` + `state.json` ke VPS baru.
4. Edit `config.toml` kalau ada path berbeda.
5. Start farm.

   Akun lama dengan cookie valid akan lanjut mining dari VPS baru. **Tapi awas**: mining dari IP berbeda pakai cookie yang sama \u2014 server bisa flag pattern ini sebagai session-hijack. Untuk safer, set semua status ke `"expired"` dulu di state.json supaya bot trigger refresh dengan magic link baru dari IP baru.

---

## Lanjut

- **[`FAQ.md`](FAQ.md)** \u2014 kalau ada error / hal aneh.
- **[`ARSITEKTUR.md`](ARSITEKTUR.md)** \u2014 mau paham cara kerja internalnya.
