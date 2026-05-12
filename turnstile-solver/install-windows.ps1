# Windows installer for the Turnstile solver.
#
# Prerequisites:
#   - Python 3.10+ installed and on PATH (check: `python --version`)
#   - Terminal opened in this folder (turnstile-solver\)
#
# Usage:
#   .\install-windows.ps1
#
# Idempotent. Downloads Camoufox Firefox binary (~150 MB) on first run.

$ErrorActionPreference = "Stop"

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$venv = Join-Path $here ".venv"

Write-Host "[install] target folder: $here"

if (-not (Test-Path $venv)) {
    Write-Host "[install] creating venv..."
    python -m venv $venv
}

$pyExe = Join-Path $venv "Scripts\python.exe"
$pipExe = Join-Path $venv "Scripts\pip.exe"

& $pipExe install --upgrade pip wheel
& $pipExe install -r (Join-Path $here "requirements.txt")

Write-Host "[install] fetching Camoufox browser binary (this can take a minute)..."
& $pyExe -m camoufox fetch

Write-Host ""
Write-Host "=== install complete ==="
Write-Host "venv:   $venv"
Write-Host "launch: .\run-solver.ps1"
Write-Host ""
Write-Host "To let the VPS bot use this solver, ALSO open a reverse SSH tunnel:"
Write-Host "  ssh -R 9191:127.0.0.1:9191 <user>@<your-vps-host>"
Write-Host "(keep that SSH session open while the bot refreshes accounts)"
