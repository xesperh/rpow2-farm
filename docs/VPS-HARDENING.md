# Hardening VPS: Bikin User Baru + Disable Root SSH + Setup Akses Aman

Dokumen ini WAJIB dilakukan **sebelum** jalanin farm production. Login VPS sebagai root + password authentication = kombinasi paling tidak aman. Setiap detik VPS kamu kena scan brute-force dari bot internet.

Setelah selesai dokumen ini, VPS kamu akan:

- Punya user normal `farm` dengan akses sudo.
- Login SSH **hanya** lewat SSH key (password disabled).
- Root login lewat SSH **disabled**.
- Firewall UFW aktif (cuma port 22 yang terbuka inbound).
- `fail2ban` ban IP yang nyoba brute-force.
- Auto-security-updates aktif.
- (Opsional) Siap di-akses dari VS Code/Windsurf Remote-SSH \u2014 supaya Cascade AI bisa bantu langsung di VPS.

---

## Daftar isi

1. [Persiapan: SSH key di laptop kamu](#persiapan-ssh-key-di-laptop-kamu)
2. [Login VPS sebagai root (sekarang)](#login-vps-sebagai-root-sekarang)
3. [Bikin user baru `farm`](#bikin-user-baru-farm)
4. [Pasang public key kamu di user `farm`](#pasang-public-key-kamu-di-user-farm)
5. [Test login user baru di terminal kedua](#test-login-user-baru-di-terminal-kedua)
6. [Disable root SSH + password auth](#disable-root-ssh--password-auth)
7. [Setup UFW firewall](#setup-ufw-firewall)
8. [Setup fail2ban](#setup-fail2ban)
9. [Auto-update keamanan](#auto-update-keamanan)
10. [Verifikasi semuanya](#verifikasi-semuanya)
11. [Setup VS Code/Windsurf Remote-SSH (opsional, untuk Cascade AI)](#setup-vs-codewindsurf-remote-ssh-opsional-untuk-cascade-ai)
12. [Checklist akhir](#checklist-akhir)

---

## Persiapan: SSH key di laptop kamu

SSH key pair = 2 file: **private key** (rahasia, jangan dibagi) + **public key** (boleh disebar, dipasang di server).

### Cek apakah kamu sudah punya SSH key

Buka **PowerShell** (Windows) atau **Terminal** (macOS/Linux) di laptop:

```powershell
# Windows PowerShell
ls $env:USERPROFILE\.ssh\
```

```bash
# macOS / Linux
ls -la ~/.ssh/
```

Kalau ada file `id_ed25519` + `id_ed25519.pub` (atau `id_rsa` + `id_rsa.pub`) \u2014 udah ada, **skip ke step berikutnya**.

### Generate SSH key baru (kalau belum ada)

```powershell
# Windows / macOS / Linux \u2014 sama persis
ssh-keygen -t ed25519 -C "rpow2-farm-vps"
```

Output:

```
Generating public/private ed25519 key pair.
Enter file in which to save the key (C:\Users\muham/.ssh/id_ed25519): [tekan ENTER]
Enter passphrase (empty for no passphrase): [BUAT PASSPHRASE \u2014 catat di password manager]
Enter same passphrase again: [ulangi]
Your identification has been saved in C:\Users\muham/.ssh/id_ed25519
Your public key has been saved in C:\Users\muham/.ssh/id_ed25519.pub
```

**WAJIB**: passphrase. Ini password yang nge-encrypt private key kamu. Kalau laptop kamu kena curi, attacker tetep tidak bisa pakai key tanpa passphrase.

### Lihat public key kamu

```powershell
# Windows
type $env:USERPROFILE\.ssh\id_ed25519.pub
```

```bash
# macOS / Linux
cat ~/.ssh/id_ed25519.pub
```

Output 1 baris panjang seperti:

```
ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx rpow2-farm-vps
```

**Salin string ini lengkap** \u2014 kita pasang di VPS sebentar lagi. Ini yang BOLEH disebar (public key).

> **JANGAN SALAH**: yang public key adalah file `.pub`. File `id_ed25519` (tanpa `.pub`) adalah private key \u2014 **JANGAN PERNAH** disebar / paste ke chat / upload ke git.

---

## Login VPS sebagai root (sekarang)

Sambil masih root (last time):

```powershell
# Dari laptop kamu
ssh root@<IP-VPS-KAMU>
# Masukin password root yang dikasih provider VPS.
```

Pertama kali login akan ada prompt:
```
The authenticity of host '...' can't be established.
ED25519 key fingerprint is SHA256:...
Are you sure you want to continue connecting (yes/no/[fingerprint])?
```
Ketik **yes** lalu Enter.

Sekarang kamu di shell VPS sebagai root. Dari sini sampai akhir dokumen, command berjalan di VPS kecuali ditandai "di laptop".

---

## Bikin user baru `farm`

```bash
# Di VPS sebagai root
adduser farm
```

Ada beberapa prompt:

```
Adding user `farm' ...
Adding new group `farm' (1000) ...
Adding new user `farm' (1000) with group `farm' ...
Creating home directory `/home/farm' ...
Copying files from `/etc/skel' ...
New password: [buat password kuat \u2014 catat di password manager]
Retype new password: [ulangi]
passwd: password updated successfully
Changing the user information for farm
Enter the new value, or press ENTER for the default
        Full Name []: [enter aja, biarin kosong]
        Room Number []: [enter]
        Work Phone []: [enter]
        Home Phone []: [enter]
        Other []: [enter]
Is the information correct? [Y/n] y
```

**Kasih user `farm` akses sudo** (supaya bisa `sudo apt install`, `sudo systemctl`, dll):

```bash
usermod -aG sudo farm
```

Verifikasi:

```bash
groups farm
# farm : farm sudo
```

---

## Pasang public key kamu di user `farm`

```bash
# Di VPS sebagai root \u2014 masih
mkdir -p /home/farm/.ssh
chmod 700 /home/farm/.ssh

# Buat file authorized_keys
nano /home/farm/.ssh/authorized_keys
```

**Paste public key kamu** (string `ssh-ed25519 AAAAC3...` yang kamu copy tadi). Pastikan satu baris penuh, tanpa line break di tengah.

Save: `Ctrl+O` Enter, exit: `Ctrl+X`.

Set permission:

```bash
chmod 600 /home/farm/.ssh/authorized_keys
chown -R farm:farm /home/farm/.ssh
```

Verifikasi:

```bash
ls -la /home/farm/.ssh/
# total 12
# drwx------ 2 farm farm 4096 ... .
# drwxr-xr-x 3 farm farm 4096 ... ..
# -rw------- 1 farm farm  120 ... authorized_keys

cat /home/farm/.ssh/authorized_keys
# ssh-ed25519 AAAAC3...
```

Permission yang **TIDAK boleh keliru**:
- `~/.ssh/` = `700` (drwx------)
- `~/.ssh/authorized_keys` = `600` (-rw-------)
- Owner = `farm:farm`

Kalau permission salah, SSH server REFUSE auth via key dan log diam-diam aja (debugging susah).

---

## Test login user baru di terminal kedua

> **PENTING**: jangan close session root pertama. Buka **terminal kedua** di laptop, test login `farm`. Kalau gagal, kamu masih punya akses root untuk fix.

Di **terminal kedua** laptop kamu:

```powershell
ssh farm@<IP-VPS-KAMU>
```

Yang harus terjadi:

```
Enter passphrase for key 'C:\Users\muham/.ssh/id_ed25519': [passphrase SSH key kamu]
Welcome to Ubuntu 24.04 LTS (GNU/Linux ...)
...
farm@vps:~$
```

\u2705 Login pakai SSH key sukses.

Kalau gagal:

| Error | Penyebab | Fix |
|---|---|---|
| `Permission denied (publickey)` | Public key tidak terpasang dengan benar | Cek `cat /home/farm/.ssh/authorized_keys` di terminal pertama (root). Pastikan content sama dengan `cat ~/.ssh/id_ed25519.pub` di laptop. |
| `Permission denied (publickey,password)` | SSH server tidak temu key kamu, jatuh ke password | Cek permission `chmod 700` dan `chmod 600`, ownership `chown -R farm:farm` |
| `Connection timed out` | Firewall block port 22 | Akan kita atur di section UFW. Untuk sementara: `sudo ufw allow 22/tcp` |

Test sudo:

```bash
farm@vps:~$ sudo whoami
[sudo] password for farm: [password farm \u2014 BUKAN passphrase SSH key]
root
```

\u2705 Sudo bekerja.

**Jangan close session farm ini**. Lanjut step berikutnya di session farm (pakai `sudo` untuk command yang butuh privilege).

---

## Disable root SSH + password auth

Tujuan: matikan 2 vector serangan:

1. **Root login**: bot scanner pertama-tama coba `root`. Disable = matikan jalur paling berbahaya.
2. **Password auth**: brute-force impossible kalau auth cuma key.

Edit SSH server config:

```bash
sudo nano /etc/ssh/sshd_config
```

Cari dan ubah baris-baris ini (kemungkinan sudah ada, tapi commented dengan `#`):

```
PermitRootLogin no
PasswordAuthentication no
PubkeyAuthentication yes
ChallengeResponseAuthentication no
UsePAM yes
```

Hapus `#` di awal baris kalau ada. Kalau tidak ada, tambahkan.

> **Tip**: di nano, pakai `Ctrl+W` untuk search.

Save (`Ctrl+O` Enter), exit (`Ctrl+X`).

Cek tidak ada syntax error:

```bash
sudo sshd -t
# (kalau exit 0 tanpa output \u2192 OK)
```

Restart SSH service:

```bash
sudo systemctl restart ssh
```

> **JANGAN CLOSE TERMINAL**. Test login dari **terminal ketiga** dulu sebelum yakin:

```powershell
# Laptop \u2014 terminal ketiga (baru)
ssh farm@<IP-VPS-KAMU>
# Harus sukses tanpa minta password (cuma minta SSH passphrase).

# Test root login \u2014 harus DITOLAK
ssh root@<IP-VPS-KAMU>
# Permission denied (publickey).
```

Kalau yang `farm` sukses dan `root` ditolak, **kamu aman untuk close session root pertama**.

Kalau ada masalah, di session root kamu masih bisa rollback dengan ubah `PermitRootLogin no` jadi `yes` di sshd_config + restart ssh.

---

## Setup UFW firewall

UFW = Uncomplicated Firewall. Layer perlindungan tambahan kalau ada layanan yang gak sengaja listen di port luar.

```bash
# WAJIB allow 22 dulu sebelum enable, atau kamu lock-out diri sendiri
sudo ufw allow 22/tcp comment 'SSH'

# Default policy: deny inbound, allow outbound
sudo ufw default deny incoming
sudo ufw default allow outgoing

# Enable
sudo ufw enable
# Command may disrupt existing ssh connections. Proceed with operation (y|n)? y
# Firewall is active and enabled on system startup.

# Cek status
sudo ufw status verbose
```

Output:

```
Status: active
Logging: on (low)
Default: deny (incoming), allow (outgoing), disabled (routed)
New profiles: skip

To                         Action      From
--                         ------      ----
22/tcp                     ALLOW IN    Anywhere                   # SSH
22/tcp (v6)                ALLOW IN    Anywhere (v6)              # SSH
```

**Catatan**: rpow2-farm itu **outbound-only** (cuma POST ke api.rpow2.com, IMAP outbound, dll). Tidak butuh port inbound apapun selain SSH. Jadi config UFW ini sudah cukup.

Kalau nanti kamu mau jalankan dashboard via web (web UI di port 8080 misalnya), tambah:
```bash
sudo ufw allow 8080/tcp comment 'rpow2-farm web dashboard'
```

---

## Setup fail2ban

`fail2ban` = monitor log SSH, kalau ada IP yang gagal login >5 kali \u2192 ban IP itu di iptables 10 menit.

```bash
sudo apt-get install -y fail2ban
sudo systemctl enable --now fail2ban
```

Default config sudah lumayan, tapi kita tweak dikit:

```bash
sudo nano /etc/fail2ban/jail.local
```

Isi:

```ini
[DEFAULT]
bantime  = 1h
findtime = 10m
maxretry = 5

[sshd]
enabled = true
port    = 22
logpath = %(sshd_log)s
backend = %(sshd_backend)s
```

Save (`Ctrl+O` Enter), exit (`Ctrl+X`).

Restart:

```bash
sudo systemctl restart fail2ban

# Cek status
sudo fail2ban-client status sshd
```

Output kira-kira:

```
Status for the jail: sshd
|- Filter
|  |- Currently failed:	0
|  |- Total failed:	0
|  `- File list:	/var/log/auth.log
`- Actions
   |- Currently banned:	0
   |- Total banned:	0
   `- Banned IP list:
```

Setelah beberapa jam, "Total banned" akan naik (bot internet selalu nyoba). Itu tanda fail2ban kerja.

---

## Auto-update keamanan

Aktifkan unattended-upgrades supaya patch keamanan otomatis ter-install:

```bash
sudo apt-get install -y unattended-upgrades
sudo dpkg-reconfigure --priority=low unattended-upgrades
# Pilih "Yes" saat ditanya enable automatic updates.
```

Verifikasi:

```bash
cat /etc/apt/apt.conf.d/20auto-upgrades
# APT::Periodic::Update-Package-Lists "1";
# APT::Periodic::Unattended-Upgrade "1";
```

Edit policy (opsional, untuk auto-reboot jam 3 pagi kalau dibutuhkan):

```bash
sudo nano /etc/apt/apt.conf.d/50unattended-upgrades
```

Cari line:
```
//Unattended-Upgrade::Automatic-Reboot "false";
//Unattended-Upgrade::Automatic-Reboot-Time "02:00";
```

Hapus `//` di depan kalau mau reboot otomatis. Kalau farm-nya kritis dan kamu gak mau auto-reboot, biarin commented. Kamu bisa apt-get full-upgrade manual berkala.

---

## Verifikasi semuanya

Run smoke check:

```bash
# 1. SSH config
sudo grep -E '^(PermitRootLogin|PasswordAuthentication|PubkeyAuthentication)' /etc/ssh/sshd_config
# PermitRootLogin no
# PasswordAuthentication no
# PubkeyAuthentication yes

# 2. UFW status
sudo ufw status numbered

# 3. fail2ban
sudo fail2ban-client status

# 4. Cek user `farm` punya sudo
sudo -l -U farm | grep ALL

# 5. Cek root SSH benar2 ditolak (test dari laptop)
# ssh root@<IP> harus gagal

# 6. Sistem update
sudo apt-get update && sudo apt-get upgrade -y

# 7. Reboot test (opsional, recommended sekali)
sudo reboot
# Tunggu 30 detik, login lagi pakai farm:
# ssh farm@<IP>
```

\u2705 Kalau semua lulus, VPS kamu sekarang **production-ready** untuk jalanin rpow2-farm.

---

## Setup VS Code/Windsurf Remote-SSH (opsional, untuk Cascade AI)

Kalau kamu mau saya (Cascade AI) bantu langsung di VPS \u2014 build, edit config, debug error \u2014 cara aman-nya: pakai **Remote-SSH** extension. Saya tidak butuh credential apapun, saya tinggal "ride along" dengan koneksi SSH yang udah kamu buka.

### Step 1: Install Remote-SSH extension

Di Windsurf / VS Code:

1. Buka extension panel (`Ctrl+Shift+X`).
2. Search "Remote - SSH".
3. Install extension dari Microsoft (atau OpenVSX kalau di Windsurf).

### Step 2: Setup SSH config

Edit `~/.ssh/config` di laptop kamu (buat kalau belum ada):

```powershell
# Windows
notepad $env:USERPROFILE\.ssh\config
```

```bash
# macOS / Linux
nano ~/.ssh/config
```

Tambahkan:

```ssh-config
Host my-vps
    HostName <IP-VPS-KAMU>
    User farm
    Port 22
    IdentityFile ~/.ssh/id_ed25519
    ServerAliveInterval 60
    ServerAliveCountMax 3
```

Replace `<IP-VPS-KAMU>` dengan IP asli.

Save. Test dari shell:
```powershell
ssh my-vps
# Harus auto-login pakai key + passphrase (tanpa ketik IP/user manual).
```

### Step 3: Connect via Windsurf/VS Code

1. Tekan `F1` (atau `Ctrl+Shift+P`) di Windsurf.
2. Ketik **"Remote-SSH: Connect to Host"**.
3. Pilih **`my-vps`** dari list.
4. Pilih platform: **Linux**.
5. Tunggu 30\u201360 detik (Windsurf install server-side helper di VPS).
6. Setelah connected, ada indikator hijau di pojok kiri bawah: **`SSH: my-vps`**.

### Step 4: Buka folder rpow2-farm

`File \u2192 Open Folder \u2192` ketik `/home/farm/rpow2-farm` (atau path mana pun rpow2-farm kamu). Sekarang Windsurf "tinggal" di VPS.

### Step 5: Pakai Cascade

Buka chat panel Cascade. Tools saya (`run_command`, `edit`, `read_file`, dll) **otomatis** jalan di VPS, bukan laptop. Saya bisa:

- `cargo build --release` (di VPS).
- Edit `config.toml` (di VPS).
- `sudo systemctl status rpow2-farm` (di VPS, butuh sudo password kamu \u2014 saya akan minta lewat prompt).
- Read `state.json` content untuk debug.
- Tail `logs/farm.log`.

**Kredensial tidak pernah saya tahu**. Saya cuma jalan di session SSH yang udah kamu buka.

### Yang TIDAK BOLEH dilakukan

- Jangan paste isi `~/.ssh/id_ed25519` (private key) ke chat.
- Jangan paste password root / sudo ke chat.
- Jangan paste app password Gmail / API keys ke chat \u2014 simpan di config file di VPS, saya bisa baca sebatas yang perlu.

Kalau saya butuh sesuatu yang sensitif (misal app password Gmail untuk debug IMAP), saya akan tunjukkan command yang harus kamu jalankan sendiri \u2014 supaya kamu yang ketik passwordnya, bukan saya yang lihat.

---

## Checklist akhir

- [ ] SSH key generated di laptop dengan passphrase.
- [ ] User baru `farm` dengan akses sudo dibuat.
- [ ] Public key kamu ter-pasang di `/home/farm/.ssh/authorized_keys`.
- [ ] Login `farm` via SSH key sukses dari laptop.
- [ ] `sudo whoami` di session `farm` return `root` (sudo kerja).
- [ ] `PermitRootLogin no`, `PasswordAuthentication no` di `/etc/ssh/sshd_config`.
- [ ] `ssh root@<IP>` ditolak.
- [ ] UFW aktif, default deny incoming, allow port 22.
- [ ] fail2ban running.
- [ ] unattended-upgrades aktif.
- [ ] (Opsional) Remote-SSH dari Windsurf bekerja, bisa buka folder VPS langsung.

Kalau semua \u2705, lanjut ke [`INSTALASI.md`](INSTALASI.md) untuk install Rust dan build farm \u2014 semua command-nya udah pakai user `farm`, jadi tinggal copy-paste.

---

## Pertanyaan keamanan umum

### Q: Bisakah saya pakai password untuk SSH (gak SSH key)?

Boleh secara teknis, tapi **sangat tidak disarankan**. Brute-force bot bisa coba 1000 password/detik. Kalau password kamu di common-list (rockyou.txt dst), VPS bisa kena dalam jam-jam pertama. SSH key 256-bit ed25519 = sangat impossible di-brute.

### Q: Saya lupa passphrase SSH key. Gimana?

Passphrase tidak bisa di-recover. Kamu harus:
1. Generate SSH key BARU di laptop.
2. Login ke VPS pakai console provider (DigitalOcean / Vultr / Hetzner punya web console).
3. Replace `authorized_keys` dengan public key baru.

Pelajaran: simpan passphrase di password manager (Bitwarden, 1Password, KeePassXC).

### Q: Saya lupa password user `farm` (untuk sudo). Gimana?

```bash
# Login ke VPS lewat console provider (tidak butuh password user, langsung root)
passwd farm
# Set password baru.
```

### Q: Bagaimana kalau VPS provider hanya kasih password root, no SSH key support?

Most providers (DigitalOcean, Vultr, Hetzner, Linode) sekarang sudah dukung SSH key saat create droplet/instance. Cek panel provider \u2014 ada section "SSH Keys" untuk paste public key kamu, lalu pilih saat create instance baru.

Kalau provider lama / tidak dukung: login pakai password, langsung step "Pasang public key" di atas \u2014 bahkan untuk root, biar ini step ditambahkan ke `/root/.ssh/authorized_keys` juga (untuk emergency access). Tapi setelah disable PasswordAuth + PermitRootLogin no, root tetep tidak bisa login.

### Q: Kalau saya pakai cloud-init / Terraform untuk provision VPS, apakah ini masih relevan?

Ya, automate-kan langkah-langkah di atas dalam `cloud-init` user-data atau Terraform `remote-exec`. Pattern-nya sama: bikin user, copy public key, hardening sshd, UFW, fail2ban.

Contoh cloud-init `user-data.yml`:

```yaml
#cloud-config
users:
  - name: farm
    groups: sudo
    shell: /bin/bash
    sudo: ALL=(ALL) NOPASSWD:ALL
    ssh_authorized_keys:
      - ssh-ed25519 AAAAC3... rpow2-farm-vps

ssh_pwauth: false
disable_root: true

package_update: true
package_upgrade: true
packages:
  - fail2ban
  - ufw
  - unattended-upgrades

runcmd:
  - ufw allow 22/tcp
  - ufw default deny incoming
  - ufw default allow outgoing
  - ufw --force enable
  - systemctl enable --now fail2ban
```

---

## Setelah hardening selesai

Lanjut:
- [`INSTALASI.md`](INSTALASI.md) \u2014 install Rust + build farm di user `farm`.
- [`EMAIL-SETUP.md`](EMAIL-SETUP.md) \u2014 setup backend email.
- [`PEMAKAIAN.md`](PEMAKAIAN.md) \u2014 jalankan farm via systemd.

Kalau pakai Remote-SSH dengan Cascade AI, dari sini saya bisa langsung bantu run command apa pun di VPS via chat \u2014 tinggal request "tolong build di VPS", "cek log error", dll.
