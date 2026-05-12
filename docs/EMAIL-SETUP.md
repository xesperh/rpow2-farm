# Panduan Setup Email Backend

rpow2-farm butuh akses ke inbox email karena setiap akun didaftarkan via **magic-link** \u2014 bot kirim `POST /auth/request {email}` ke rpow2, server kirim email berisi link `https://api.rpow2.com/auth/verify?token=...`, bot harus baca email itu dan klik link-nya dalam 15 menit.

Ada 3 backend yang bisa kamu pakai. Pilih satu sesuai kebutuhan.

---

## Daftar isi

1. [Perbandingan 3 backend](#perbandingan-3-backend)
2. [Backend 1: Cloudflare catch-all + IMAP (RECOMMENDED)](#backend-1-cloudflare-catch-all--imap-recommended)
3. [Backend 2: Tempmail (mail.tm)](#backend-2-tempmail-mailtm)
4. [Backend 3: Gmail plus-alias](#backend-3-gmail-plus-alias)
5. [Tes backend tanpa farm penuh](#tes-backend-tanpa-farm-penuh)
6. [Troubleshooting umum](#troubleshooting-umum)

---

## Perbandingan 3 backend

| Aspek | Cloudflare catchall + IMAP | Mail.tm tempmail | Gmail + plus-alias |
|---|---|---|---|
| **Setup waktu** | \u00b1 1\u20132 jam (sekali setup) | 0 menit | 5 menit |
| **Biaya** | \u00b1 $1\u201310/tahun (domain) | Gratis | Gratis |
| **Reliability** | \u2b50\u2b50\u2b50\u2b50\u2b50 | \u2b50\u2b50 | \u2b50\u2b50\u2b50 |
| **Risk dideteksi** | Rendah | Tinggi (rpow2 mungkin block disposable) | Sedang-Tinggi (alias ditolak banyak situs) |
| **Cocok untuk** | Production, 100\u2013300+ akun | Testing cepat, < 30 akun | Eksperimen, < 50 akun |
| **Bisa receive multiple per email** | Ya (catch-all) | Ya (per akun mailbox) | Ya (semua masuk inbox utama) |

**Saran**:

- **Pertama kali coba**: pakai mail.tm untuk verifikasi pipeline-nya jalan.
- **Production / serius**: pakai Cloudflare catch-all.
- **Tidak rekomen**: Gmail plus-alias, kecuali untuk eksperimen.

---

## Backend 1: Cloudflare catch-all + IMAP (RECOMMENDED)

Konsep: kamu beli domain (misal `mining42.click`), set MX records ke Cloudflare Email Routing (gratis), forward `*@mining42.click` ke 1 alamat Gmail. Bot generate alamat random per akun (`a8j2x9...@mining42.click`), kirim ke rpow2, baca email yang masuk Gmail kamu via IMAP.

### Step 1: Beli domain murah

Penyedia murah:

- [Namecheap](https://www.namecheap.com/) \u2014 sering ada `.xyz`, `.click`, `.live` di harga $1\u20133/tahun.
- [Porkbun](https://porkbun.com/) \u2014 mirip, kadang ada promo $1.
- [Cloudflare Registrar](https://www.cloudflare.com/products/registrar/) \u2014 harga at-cost (no markup), tapi pilihan TLD-nya terbatas dan butuh domain udah pindah ke CF dulu.

> **Tip**: domain dengan TLD `.com / .net / .org` lebih kredibel di mata anti-fraud. Tapi `.xyz`, `.click`, `.live` lebih murah dan untuk farm tujuan kita ini sudah cukup.

### Step 2: Tambah domain ke Cloudflare

1. Sign up / login [Cloudflare dashboard](https://dash.cloudflare.com).
2. Klik **Add a Site** \u2192 isi nama domain kamu \u2192 pilih plan **Free**.
3. Cloudflare scan DNS records dari registrar lama (kalau domain baru beli, biasanya kosong).
4. Cloudflare kasih 2 nameserver (misal `bart.ns.cloudflare.com` dan `lola.ns.cloudflare.com`).
5. Buka panel registrar (Namecheap/Porkbun) \u2192 ganti nameserver domain ke 2 nameserver Cloudflare itu.
6. Tunggu propagasi DNS (5 menit \u2013 24 jam, biasanya < 1 jam).

Verifikasi:

```bash
dig +short NS yourdomain.click
# bart.ns.cloudflare.com.
# lola.ns.cloudflare.com.
```

### Step 3: Aktifkan Cloudflare Email Routing

1. Di Cloudflare dashboard, pilih domain kamu.
2. Sidebar kiri \u2192 **Email** \u2192 **Email Routing**.
3. Klik **Get started** \u2192 Cloudflare otomatis tambah MX + TXT records yang dibutuhkan.
4. **Destination addresses**: tambah email Gmail kamu (misal `your.gmail@gmail.com`). Cloudflare kirim email verifikasi \u2014 klik link di email itu.
5. **Routing rules**:
   - Klik **Catch-all address**.
   - **Action**: Send to an email \u2192 pilih Gmail tadi.
   - Save \u2192 **Enable Email Routing**.

Tes: kirim email manual ke alamat random `apapun@yourdomain.click`. Email harus masuk Gmail kamu dalam 30 detik. Kalau tidak, cek MX records:

```bash
dig +short MX yourdomain.click
# 51 route1.mx.cloudflare.net.
# 38 route2.mx.cloudflare.net.
# 90 route3.mx.cloudflare.net.
```

### Step 4: Aktifkan IMAP di Gmail

1. **Gmail \u2192 Settings (gear) \u2192 See all settings**.
2. Tab **Forwarding and POP/IMAP**.
3. Bagian **IMAP access**: pilih **Enable IMAP** \u2192 **Save Changes**.

### Step 5: Bikin Google App Password

App password = password 16-karakter khusus untuk aplikasi pihak ketiga. Bot pakai ini, BUKAN password Gmail asli kamu.

1. Login [Google Account \u2192 Security](https://myaccount.google.com/security).
2. **2-Step Verification** harus AKTIF dulu (kalau belum, aktifkan dengan ponsel sebagai 2FA).
3. Cari **App passwords** (sub-section dari 2-Step Verification).
4. **Select app**: pilih **Mail**.
5. **Select device**: pilih **Other** \u2192 isi nama bebas (misal `rpow2-farm`).
6. **Generate** \u2192 Google kasih 16 karakter dengan format `abcd efgh ijkl mnop`. **Salin tepat seperti itu (dengan spasi-spasi).**

> **Important**: app password cuma muncul SEKALI. Salin langsung. Kalau ilang, generate baru, yang lama auto-revoked.

### Step 6: Edit `config.toml`

```toml
[email]
provider = "catchall_imap"

[email.catchall_imap]
domain        = "yourdomain.click"          # domain kamu
imap_host     = "imap.gmail.com"
imap_port     = 993
imap_username = "your.gmail@gmail.com"      # Gmail destination kamu
imap_password = "abcd efgh ijkl mnop"       # app password 16-char (bukan password asli!)
mailbox       = "INBOX"
poll_interval_ms = 5000
max_wait_secs    = 120
```

### Step 7: Tes flow registrasi

```bash
# Set target hanya 2 akun dulu (test mode)
sed -i 's/^target_accounts = .*/target_accounts = 2/' config.toml

./target/release/rpow2-farm
```

Yang akan terjadi:

1. Bot generate 2 alamat random (misal `a8j2x9...@yourdomain.click`).
2. Bot POST ke `/auth/request` 2 kali.
3. rpow2 server kirim 2 email magic-link \u2192 lewat Cloudflare \u2192 masuk Gmail kamu.
4. Bot poll IMAP, cari pesan dengan To: `a8j2x9...@yourdomain.click`.
5. Bot klik link verify \u2192 dapat cookie \u2192 mulai mining.

Kalau gagal step 4 (timeout setelah 120 detik), masalah biasanya di:

- Cloudflare Email Routing belum aktif / domain belum propagate.
- IMAP login Gmail salah (cek app password).
- Gmail filter / spam folder \u2014 cek inbox manual.

### Variasi: pakai Mailbox.org / Fastmail / Yandex Mail

Selain Gmail, IMAP server lain juga bisa. Yang harus diubah cuma `imap_host`, `imap_port`, dan format password (kebanyakan butuh app password juga):

```toml
# Mailbox.org
imap_host = "imap.mailbox.org"
imap_port = 993

# Fastmail
imap_host = "imap.fastmail.com"
imap_port = 993

# Yandex
imap_host = "imap.yandex.com"
imap_port = 993
```

---

## Backend 2: Tempmail (mail.tm)

Konsep: bot pakai API publik [mail.tm](https://mail.tm) untuk bikin mailbox sekali pakai, baca email lewat REST API mereka, lalu hapus mailbox setelah selesai.

### Setup

**Tidak ada setup**. Cuma edit `config.toml`:

```toml
[email]
provider = "tempmail"

[email.tempmail]
api_base = "https://api.mail.tm"
poll_interval_ms = 4000
max_wait_secs    = 120
```

Dan jalanin farm. Itu aja.

### Cara kerja

Bot melakukan flow ini per akun yang mau dibikin:

1. `GET /domains` \u2192 dapat list domain aktif (misal `lukezhz.com`, `xinbox.com`).
2. Generate username random + password random.
3. `POST /accounts {address, password}` \u2192 bikin mailbox.
4. `POST /token {address, password}` \u2192 dapat JWT auth.
5. Pakai address itu untuk register di rpow2.
6. Poll `GET /messages` sampai email masuk.
7. Parse body \u2192 ekstrak verify URL \u2192 klik.
8. (Cleanup) `DELETE /accounts/{id}` \u2192 hapus mailbox.

### Trade-off

**Pro**:
- Zero-setup.
- Gratis.
- Banyak domain rotasi otomatis.

**Cons**:
- mail.tm sendiri rate-limit IP yang request `/accounts` >\u00b18/detik. Kalau target_accounts > 30, kamu akan kena 429. Solusi: kecilin `REGISTER_PARALLELISM` di code (default 4) atau tambah `sleep_after_mint_ms` jadi 5\u201310 detik.
- rpow2 (atau anti-fraud-nya) **mungkin** block disposable email domain. Domain mail.tm sering ada di blacklist umum. Test dulu dengan 1\u20132 akun \u2014 kalau registrasi sukses, baru scale.

### Test cepat tanpa farm

Cek apakah mail.tm hidup dan domain tersedia:

```bash
curl -s https://api.mail.tm/domains | head -c 500
# {"@context":"/contexts/Domain","@id":"/domains","@type":"hydra:Collection","hydra:totalItems":4,"hydra:member":[{"@id":"/domains/abc...","@type":"Domain","id":"abc...","domain":"lukezhz.com","isActive":true,...
```

---

## Backend 3: Gmail plus-alias

Konsep: kamu pakai 1 Gmail (misal `you@gmail.com`). Bot generate alias `you+abc1@gmail.com`, `you+abc2@gmail.com`, dst. Gmail anggap semua itu = `you@gmail.com` dan masuk inbox yang sama. Bot baca lewat IMAP, filter by To header.

### Setup

```toml
[email]
provider = "gmail_alias"

[email.gmail_alias]
base_email    = "you@gmail.com"
imap_host     = "imap.gmail.com"
imap_port     = 993
imap_username = "you@gmail.com"
imap_password = "abcd efgh ijkl mnop"   # app password (sama seperti backend 1)
mailbox       = "INBOX"
poll_interval_ms = 5000
max_wait_secs    = 120
```

Persiapan: sama dengan backend 1 step **Aktifkan IMAP** + **App password**.

### Risiko detection

Banyak situs sekarang **canonicalize** email sebelum disimpan:

- `you+anything@gmail.com` \u2192 server simpan sebagai `you@gmail.com`.
- Lihat akun ke-2 register dengan canonical sama \u2192 deteksi sebagai duplikat \u2192 reject atau ban.

Apakah rpow2 melakukan ini? **Belum diketahui pasti**. Test dengan 5\u201310 akun dulu sebelum scale. Kalau akun ke-3 dst gagal `auth/request` dengan error "already registered", berarti rpow2 strip alias \u2192 backend ini tidak cocok untuk kasus kamu.

### Variasi: dot trick

Selain `+`, Gmail ngabaikan titik di local-part. `y.o.u@gmail.com` = `you@gmail.com`. Tapi ini juga gampang di-canonicalize sama sistem anti-fraud, dan code di repo ini pakai `+` saja.

---

## Tes backend tanpa farm penuh

Untuk debug isolated, kamu bisa pakai snippet Rust kecil. Contoh:

```bash
# Cek IMAP connection bisa login
cat > /tmp/test_imap.rs <<'EOF'
fn main() {
    println!("Pakai script bawaan farm sebagai gantinya");
}
EOF
```

Atau lebih praktis: jalankan farm dengan `target_accounts = 1` dan `RUST_LOG=debug`:

```bash
RUST_LOG=debug ./target/release/rpow2-farm 2>&1 | tee /tmp/farm-debug.log
```

Log debug akan tunjukkan tiap langkah:

- `POST /auth/request` \u2192 lihat status.
- `waiting for verify email` \u2192 lihat tiap poll IMAP.
- Kalau email masuk, log akan bilang `verify link found`.

---

## Troubleshooting umum

### "Login authentication failed"

```
[!] imap: login: BAD [AUTHENTICATIONFAILED] Invalid credentials
```

Penyebab:

1. Pakai password Gmail asli, bukan app password \u2192 ganti ke app password 16-char.
2. 2FA Gmail belum aktif \u2192 aktifkan dulu.
3. App password salah copy/paste (kelebihan/kurang spasi) \u2192 generate ulang.
4. IMAP belum di-enable di Gmail settings.

### "tcp connect imap.gmail.com: connection timed out"

Firewall VPS block port 993. Buka:

```bash
sudo ufw allow out 993/tcp
sudo iptables -L -n | grep 993  # cek aturan
```

Provider VPS yang membatasi outbound IMAP biasanya cloud provider gratisan/trial. Cek policy mereka.

### "timed out waiting for verification email (over 120s)"

Email tidak masuk dalam 2 menit. Penyebab:

1. **Cloudflare Email Routing belum aktif** \u2014 cek di dashboard.
2. **MX records belum propagate** \u2014 `dig +short MX yourdomain.click` harus return `route*.mx.cloudflare.net`.
3. **Gmail filter agresif** \u2014 cek folder Spam manual. Kalau email masuk Spam, tambahkan `@rpow2.com` ke whitelist Gmail (Settings \u2192 Filters \u2192 Create filter \u2192 From: `@rpow2.com` \u2192 Never send to spam).
4. **Gmail penuh / over quota** \u2014 cek storage Gmail.
5. **rpow2 server delay** \u2014 jarang, tapi bisa coba `max_wait_secs = 240`.

### "mail.tm /accounts 429: Too Many Requests"

Kamu spam mail.tm terlalu cepat. Solusi:

- Kurangi `target_accounts` per run.
- Edit `src/orchestrator.rs` \u2192 ubah `REGISTER_PARALLELISM = 4` jadi `2`. Recompile.
- Atau pause sebentar, lalu run lagi \u2014 mail.tm akan reset rate-limit dalam beberapa menit.

### Email masuk tapi link tidak ke-extract

Lihat log debug \u2014 bot pakai regex untuk cari URL `https://api.rpow2.com/auth/verify?token=...`. Kalau rpow2 ubah format link, regex bisa miss. Update `src/email/mod.rs:extract_verify_url` regex.

---

## Setelah email backend siap

Lanjut ke **[`KONFIGURASI.md`](KONFIGURASI.md)** untuk fine-tune parameter lain di config.toml, lalu **[`PEMAKAIAN.md`](PEMAKAIAN.md)** untuk run di mode production.
