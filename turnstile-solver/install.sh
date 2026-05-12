#!/usr/bin/env bash
# Bootstrap the Turnstile solver sidecar.
# Run as the `farm` user on the VPS, from the repo root.
#
#   ./turnstile-solver/install.sh
#
# Idempotent: safe to re-run to update deps.

set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
VENV="$HERE/.venv"

if [ ! -d "$VENV" ]; then
  python3 -m venv "$VENV"
fi

# shellcheck disable=SC1091
source "$VENV/bin/activate"

pip install --upgrade pip wheel
pip install -r "$HERE/requirements.txt"

# Install Camoufox's bundled Firefox binary (~120 MB).
# Safe to re-run; it no-ops if already downloaded.
python -m camoufox fetch

echo ""
echo "=== install complete ==="
echo "venv:      $VENV"
echo "launch:    $VENV/bin/python $HERE/solver.py"
echo "test:      curl http://127.0.0.1:9191/health"
