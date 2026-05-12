# Launches the Turnstile solver on the local machine.
# Run this FIRST, then open the reverse SSH tunnel in a second terminal.

$ErrorActionPreference = "Stop"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$pyExe = Join-Path $here ".venv\Scripts\python.exe"
$solver = Join-Path $here "solver.py"

if (-not (Test-Path $pyExe)) {
    Write-Error "venv missing. Run .\install-windows.ps1 first."
    exit 1
}

# Bind ONLY to localhost; reverse SSH tunnel does the exposure.
$env:SOLVER_BIND = "127.0.0.1"
$env:SOLVER_PORT = "9191"
$env:LOG_LEVEL = "INFO"
# Parallel solves: keep at 1. Tested SOLVER_MAX_PARALLEL=2 on 2026-05-12
# and it caused TargetClosedError / 500 / 504 crashes — Camoufox doesn't
# handle two concurrent contexts reliably. Do NOT bump above 1.
$env:SOLVER_MAX_PARALLEL = "1"

Write-Host "[solver] starting on 127.0.0.1:9191 (Ctrl+C to stop)"
Write-Host "[solver] A Firefox-style window will pop up - that is Camoufox."
Write-Host "[solver] You may MINIMISE it; do NOT close it. The same window"
Write-Host "[solver] handles every solve so it must stay open."
Write-Host ""
Write-Host "[solver] To expose to VPS, open another terminal and run:"
Write-Host "          ssh -R 9191:127.0.0.1:9191 <user>@<your-vps-host>"
Write-Host ""

& $pyExe $solver
