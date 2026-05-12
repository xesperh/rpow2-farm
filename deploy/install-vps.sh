#!/usr/bin/env bash
# Bootstrap script for a fresh Ubuntu / Debian VPS.
# Run as a regular user (not root). Will sudo when needed.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/<your-fork>/main/deploy/install-vps.sh | bash
# or after cloning:
#   bash deploy/install-vps.sh

set -euo pipefail

readonly INSTALL_DIR="${HOME}/rpow2-farm"

log() { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
err() { printf '\033[1;31m!!\033[0m %s\n' "$*" >&2; }

if [[ "$(id -u)" -eq 0 ]]; then
  err "Don't run this as root. Run as a normal user; sudo will be invoked when required."
  exit 1
fi

# 1. APT deps.
log "Installing build deps via apt"
sudo apt-get update -y
sudo apt-get install -y --no-install-recommends \
  build-essential \
  pkg-config \
  libssl-dev \
  ca-certificates \
  curl \
  git \
  htop

# 2. Rust toolchain (skip if already installed).
if ! command -v cargo >/dev/null 2>&1; then
  log "Installing Rust toolchain via rustup"
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable
  # shellcheck disable=SC1091
  . "${HOME}/.cargo/env"
else
  log "Rust already installed: $(cargo --version)"
fi

# 3. Clone / pull the repo.
if [[ ! -d "${INSTALL_DIR}" ]]; then
  log "Cloning repo to ${INSTALL_DIR}"
  if [[ -n "${RPOW2_FARM_REPO:-}" ]]; then
    git clone "${RPOW2_FARM_REPO}" "${INSTALL_DIR}"
  else
    err "RPOW2_FARM_REPO env var not set; clone manually then re-run this script."
    exit 1
  fi
else
  log "Repo present, pulling"
  git -C "${INSTALL_DIR}" pull --ff-only || true
fi

cd "${INSTALL_DIR}"

# 4. Build release binary.
log "Building release binary (this takes ~3-5 min on a 4-vCPU VPS)"
cargo build --release

# 5. Bootstrap config + state.
if [[ ! -f config.toml ]]; then
  cp config.example.toml config.toml
  log "Created config.toml from example. EDIT BEFORE FIRST RUN: ${INSTALL_DIR}/config.toml"
fi
if [[ ! -f state.json ]]; then
  printf '{ "version": 1, "accounts": [] }\n' > state.json
fi
mkdir -p logs

# 6. Run the bench so user knows their hashrate.
log "Hashrate benchmark"
./target/release/rpow2-farm bench --duration-ms 1500 || true

cat <<EOF

\u2728  rpow2-farm built at ${INSTALL_DIR}/target/release/rpow2-farm

Next steps:
  1) Edit ${INSTALL_DIR}/config.toml \u2014 fill in [email] backend.
  2) Test foreground:
       cd ${INSTALL_DIR}
       ./target/release/rpow2-farm
     (press q to quit, then check state.json)
  3) Install systemd service:
       sudo cp deploy/rpow2-farm.service /etc/systemd/system/
       sudo systemctl daemon-reload
       sudo systemctl enable --now rpow2-farm
       sudo journalctl -u rpow2-farm -f

Tip: set RUST_LOG=debug for verbose logs (defaults to info).
EOF
