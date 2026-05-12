# SOLVER-SETUP.md — Setup Cloudflare Turnstile solver

rpow2.com memproteksi endpoint `/auth/request` dengan **Cloudflare Turnstile**.
Setiap kali bot mendaftarkan akun baru atau me-refresh sesi expired, perlu
token Turnstile yang valid. Token ini cuma bisa didapat dengan mengeksekusi
JS widget di browser nyata (atau service berbayar).

Tanpa solver yang berjalan, semua flow `/auth/request` akan ditolak HTTP 403.

---

## Daftar isi

1. [Pilihan setup](#pilihan-setup)
2. [Opsi A — Self-host Camoufox di laptop/desktop](#opsi-a--self-host-camoufox-di-laptopdesktop)
3. [Opsi B — Beli layanan auto-solver](#opsi-b--beli-layanan-auto-solver)
4. [Perbandingan](#perbandingan)
5. [Troubleshooting](#troubleshooting)

---

## Pilihan setup

| Opsi | Biaya | Setup | Reliability | Cocok untuk |
|---|---|---|---|---|
| A. Self-host Camoufox (gratis) | $0 | ~10 menit | 90–95 % | Hobby, <300 akun, ada PC nyala 24/7 |
| B. 2Captcha / AntiCaptcha / CapSolver / NopeCHA | ~$0.5–3 / 1000 solve | ~3 menit | 95–99 % | Produksi, >300 akun, atau tidak ada PC home |

Kamu **bisa mix**: pakai self-host sebagai default, fallback ke service berbayar
kalau Camoufox down (logika fallback belum diimplementasikan di v0.2 — di-roadmap).

---

## Opsi A — Self-host Camoufox di laptop/desktop

Camoufox = Firefox fork yang sudah patch anti-detection. Kita jalankan FastAPI
HTTP server kecil di laptop/desktop home, expose ke VPS via **reverse SSH
tunnel**. Bot di VPS request `POST http://127.0.0.1:9191/solve`, request
itu lewat tunnel ke laptop, browser di laptop bukain Turnstile widget, ambil
token, kirim balik ke bot.

### Persyaratan

- PC home/laptop yang **nyala 24/7 selama bot mining** (karena setiap auth
  butuh solver hidup).
- Python 3.10+ terinstal.
- Koneksi internet residential stabil (Cloudflare lebih percaya residential IP
  daripada datacenter IP).
- Akses SSH ke VPS dengan key-based auth (tidak password).

### Install di Windows

```powershell
cd C:\path\to\repo\turnstile-solver
.\install-windows.ps1
```

Script ini:
1. Bikin venv di `turnstile-solver/.venv/`
2. Install `requirements.txt` (FastAPI, uvicorn, camoufox)
3. Download binary Camoufox Firefox (~150 MB, sekali saja)

Catatan: jangan jalankan `install-windows.ps1` sebagai admin. Pakai user biasa.

### Install di Linux/macOS

```bash
cd turnstile-solver
bash install.sh
```

### Jalankan solver

```powershell
# Windows
.\run-solver.ps1
```

```bash
# Linux/macOS
.venv/bin/python solver.py
```

Output yang diharapkan:

```
[solver] starting on 127.0.0.1:9191 (Ctrl+C to stop)
[solver] A Firefox-style window will pop up — that is Camoufox.
[solver] You may MINIMISE it; do NOT close it.
```

Window Camoufox akan muncul (terlihat seperti Firefox biasa). **Minimize**,
jangan close. Window sama dipakai untuk semua solve sepanjang sesi.

Tes dari mesin yang sama (laptop):

```bash
curl -s http://127.0.0.1:9191/health
# {"status":"ok","browser_ready":true}
```

### Expose ke VPS via reverse SSH tunnel

Dari laptop (PowerShell / bash):

```bash
ssh -N -R 9191:127.0.0.1:9191 <user>@<your-vps-host>
```

Flag yang dipakai:
- `-N` : tidak buka shell interaktif (cuma tunnel)
- `-R 9191:127.0.0.1:9191` : VPS port 9191 → forward ke laptop port 9191

Tes dari **VPS**:

```bash
ssh <user>@<your-vps-host>
curl -s http://127.0.0.1:9191/health
# {"status":"ok","browser_ready":true}
```

Kalau hasil sama, tunnel kerja. Sekarang `config.toml` di VPS bisa pakai
`endpoint_url = "http://127.0.0.1:9191"` di `[turnstile]` block — bot akan
request solver via tunnel.

### Jaga tunnel tetap hidup (opsional)

SSH tunnel mati kalau koneksi internet putus atau laptop tidur. Untuk
auto-reconnect, pakai `autossh`:

```bash
# Install autossh (Linux/macOS)
sudo apt install autossh  # Debian/Ubuntu
brew install autossh      # macOS

# Jalankan dengan auto-reconnect
autossh -M 0 -N -R 9191:127.0.0.1:9191 \
  -o "ServerAliveInterval=30" \
  -o "ServerAliveCountMax=3" \
  -o "ExitOnForwardFailure=yes" \
  <user>@<your-vps-host>
```

Di Windows, gunakan `Restart-AfterDisconnect.ps1` wrapper (belum termasuk di
repo; bisa pakai Task Scheduler dengan trigger "on event 4624" untuk restart
SSH manual).

### Jalankan solver sebagai layanan (Linux home server)

Kalau home server-mu Linux, install solver sebagai systemd user service:

```bash
cp turnstile-solver/turnstile-solver.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now turnstile-solver
loginctl enable-linger $USER  # supaya jalan tanpa user login
journalctl --user -u turnstile-solver -f
```

### Konfigurasi bot

Di `config.toml` di VPS:

```toml
[turnstile]
enabled         = true
endpoint_url    = "http://127.0.0.1:9191"   # reachable via reverse tunnel
sitekey         = "0x4AAAAAADLyZ9ztTUV1Pm1F"  # rpow2's public sitekey
page_url        = "https://rpow2.com"
solve_timeout_ms  = 60000
client_timeout_ms = 90000
```

### Throughput & batas

- Camoufox berjalan SERIAL (1 solve per ~10–20 detik). Jangan bump
  `SOLVER_MAX_PARALLEL` di atas 1 — TargetClosedError race dengan Camoufox.
- 1 solve = ~10 detik avg. Jadi maks ~360 solve/jam = cukup untuk farm
  ~200–300 akun dengan refresh tiap 24–30 hari.

---

## Opsi B — Beli layanan auto-solver

Kalau tidak punya PC home, atau mau yang plug-and-play.

### Daftar provider yang support Cloudflare Turnstile

| Provider | Harga / 1000 solve | Endpoint | Speed |
|---|---|---|---|
| **CapSolver** | $0.80 | `https://api.capsolver.com/createTask` | 10–30 s |
| **2Captcha** | $1.50–2.99 | `https://2captcha.com/in.php` | 15–60 s |
| **AntiCaptcha** | $2.00 | `https://api.anti-captcha.com/createTask` | 15–40 s |
| **NopeCHA** | $0.50 (subscription) | `https://api.nopecha.com/token` | 5–15 s |
| **CapMonster Cloud** | $0.60 | `https://api.capmonster.cloud/createTask` | 10–30 s |

Harga per Oktober 2025. Cek halaman resmi masing-masing untuk update.

### Integrasi (custom — belum termasuk di v0.2)

Sekarang bot **cuma support** endpoint solver lokal yang ekspos `POST /solve`
dengan response `{"token": "...", "solved_in_ms": int}`. Untuk pakai
2Captcha/CapSolver dll, kamu perlu **bikin adapter shim** kecil yang:

1. Terima `POST /solve` dengan body `{sitekey, url, action}`
2. Forward ke API provider sesuai dokumentasi mereka
3. Polling result, return `{"token": "...", "solved_in_ms": ...}` ke bot

Contoh shim minimal Python (untuk CapSolver):

```python
# adapter_capsolver.py — taruh di mana saja, jalankan dengan: uvicorn adapter_capsolver:app --port 9191
import os, time, httpx
from fastapi import FastAPI
from pydantic import BaseModel

API_KEY = os.environ["CAPSOLVER_API_KEY"]
app = FastAPI()

class Req(BaseModel):
    sitekey: str
    url: str = "https://rpow2.com"
    action: str = ""
    timeout_ms: int = 60000

@app.get("/health")
def health():
    return {"status": "ok", "browser_ready": True}

@app.post("/solve")
def solve(r: Req):
    t0 = time.monotonic()
    # 1. submit task
    create = httpx.post("https://api.capsolver.com/createTask", json={
        "clientKey": API_KEY,
        "task": {
            "type": "AntiTurnstileTaskProxyLess",
            "websiteURL": r.url,
            "websiteKey": r.sitekey,
            "metadata": {"action": r.action} if r.action else {},
        },
    }, timeout=30).json()
    if create.get("errorId"):
        raise RuntimeError(f"capsolver create: {create}")
    task_id = create["taskId"]

    # 2. poll result
    deadline = t0 + r.timeout_ms / 1000
    while time.monotonic() < deadline:
        res = httpx.post("https://api.capsolver.com/getTaskResult", json={
            "clientKey": API_KEY, "taskId": task_id,
        }, timeout=15).json()
        if res.get("status") == "ready":
            token = res["solution"]["token"]
            return {"token": token, "solved_in_ms": int((time.monotonic() - t0) * 1000)}
        time.sleep(2)
    raise TimeoutError("capsolver timeout")
```

Jalankan adapter ini di VPS langsung (tidak perlu tunnel — semua remote):

```bash
pip install fastapi uvicorn httpx
export CAPSOLVER_API_KEY=YOUR_KEY_HERE
uvicorn adapter_capsolver:app --host 127.0.0.1 --port 9191
```

Bot pakai config sama persis dengan Opsi A, cuma sekarang `endpoint_url`
beneran lokal di VPS (tidak via tunnel).

### Estimasi biaya pakai service

Untuk farm 200 akun, refresh cookie ~tiap 25 hari:

- 200 akun ÷ 25 hari = **8 refresh/hari rata-rata**
- Tambahan registrasi awal: 200 (sekali saja)
- Per bulan: ~240 solve = **<$1 di CapSolver**, **<$2 di 2Captcha**

Sangat murah dibanding listrik PC home 24/7 (~$5–15/bulan).

---

## Perbandingan

| Aspek | Self-host Camoufox | Paid service |
|---|---|---|
| Biaya | $0 setup, ~$5–15/bln listrik PC | $1–5/bln untuk 200 akun |
| Setup time | ~10 menit | ~3 menit (signup + isi API key) |
| Reliability | 90–95 % (Camoufox kadang stuck) | 95–99 % |
| Speed | 10–20 s avg | 10–30 s avg |
| IP reputation | Residential (lebih baik) | Datacenter (sedikit lebih curiga CF) |
| Maintenance | Update Camoufox, restart Firefox kalau crash | None |
| Privacy | Browser di mesin sendiri | Provider lihat sitekey + URL target |
| Dependency | PC home 24/7 + tunnel SSH | Saldo provider + API uptime |

**Rekomendasi**:
- **<100 akun, hobby**: self-host.
- **100–500 akun, produksi**: paid service (CapSolver atau CapMonster).
- **>500 akun**: kombinasi (self-host sebagai cadangan untuk burst).

---

## Troubleshooting

### `solver unreachable: Connection refused`

Bot di VPS tidak bisa connect ke solver. Cek:

1. **Solver running?** Di laptop: `curl http://127.0.0.1:9191/health`
2. **Tunnel hidup?** Di VPS: `curl http://127.0.0.1:9191/health`. Kalau mati,
   reconnect SSH `-R` dari laptop.
3. **VPS firewall blok loopback?** Sangat jarang, tapi cek
   `iptables -L INPUT -v` jika curiga.

### Camoufox window crash terus

- Update Camoufox: `python -m camoufox fetch --upgrade`
- Pastikan tidak run sebagai admin / di session SSH (Camoufox butuh
  graphical session)
- Cek log: `tail -f turnstile-solver/solver_session.log`

### Cloudflare Turnstile 90 s timeout (no token)

- Setup `headless=False` (default di Camoufox kita). Headless mode trigger
  Cloudflare Private Access Token challenge yang tidak bisa auto-solve.
- Hindari running solver di datacenter VPS. Residential IP jauh lebih
  dipercaya CF.
- Browser fingerprint mungkin di-flag. Restart `solver.py` untuk fresh
  context.

### Paid service balikin `ERROR_NO_SLOT_AVAILABLE` / `INSUFFICIENT_BALANCE`

- Topup saldo provider.
- Pakai provider lain (load-balance multiple service di adapter shim).

### Latency tinggi (>60 s per solve)

- Self-host: PC overloaded. Tutup app lain. Cek RAM/CPU usage Camoufox.
- Paid service: pilih region terdekat (CapSolver punya endpoint EU/US/Asia).
