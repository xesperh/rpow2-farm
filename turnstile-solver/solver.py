"""Standalone Cloudflare Turnstile solver sidecar.

Launches Camoufox (modified Firefox with real-browser fingerprint) once,
keeps the browser warm, and exposes a tiny HTTP API:

    POST /solve
    Body: {"sitekey": "0x...", "url": "https://rpow2.com", "action": "optional"}
    Response: {"token": "...", "solved_in_ms": 1234}

    GET  /health
    Response: {"status": "ok", "browser_ready": true}

Strategy for solving a DOMAIN-BOUND Turnstile widget:

1. We navigate to the real URL (e.g. rpow2.com) so the origin header /
   TLS fingerprint is legitimate.
2. We intercept the main document and replace it with a minimal HTML
   page that embeds the Turnstile widget with the given sitekey. The
   browser thinks it's on rpow2.com (which Turnstile requires) while
   we control exactly what JS runs.
3. Turnstile's JS auto-solves invisibly for a legitimate browser.
   Camoufox's fingerprint passes the heuristics ~95% of the time.
4. A small JS shim writes the token into a DOM element so Playwright
   can extract it.

Why a sidecar and not in-process:
- Camoufox bundles its own Firefox binary (~120 MB) and Playwright.
- The Rust mining farm is `#![deny(unsafe_code)]` pure Rust; spawning
  a subprocess for every Turnstile solve is a clean boundary.
- One warm browser handles 100+ solves/minute; much cheaper than
  cold-start per call.
"""

from __future__ import annotations

import asyncio
import logging
import os
import time
from contextlib import asynccontextmanager
from typing import Any

import uvicorn
from camoufox.async_api import AsyncCamoufox
from fastapi import FastAPI, HTTPException
from pydantic import BaseModel, Field

LOG = logging.getLogger("turnstile-solver")


# ---------------------------------------------------------------------------
# HTML template
# ---------------------------------------------------------------------------

# The page we inject when intercepting the main document. It loads the
# real Turnstile JS, renders a visible widget (easier for the solver to
# run than invisible mode which sometimes stalls), and exposes the
# resolved token via document.title for robust extraction.
TURNSTILE_HTML = """<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>turnstile-solve-pending</title>
  <script src="https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit&onload=onReady" async defer></script>
</head>
<body style="margin:0;background:#111;color:#eee;font:14px sans-serif;padding:20px;">
  <div>Solving Turnstile for <code>{sitekey}</code>...</div>
  <div id="cf-ts"></div>
  <script>
    window.onReady = function () {{
      turnstile.render("#cf-ts", {{
        sitekey: "{sitekey}",
        callback: function (token) {{
          document.title = "TOKEN:" + token;
        }},
        "error-callback": function (code) {{
          document.title = "ERROR:" + code;
        }},
        "timeout-callback": function () {{
          document.title = "ERROR:timeout";
        }},
        action: "{action}"
      }});
    }};
  </script>
</body>
</html>
"""


# ---------------------------------------------------------------------------
# Shared browser state
# ---------------------------------------------------------------------------


class BrowserHolder:
    """One persistent Camoufox instance shared across HTTP requests.

    Solves are SERIALIZED through an asyncio.Semaphore. Running multiple
    solves in parallel against the same Camoufox instance was observed
    to trigger `TargetClosedError: context has been closed` mid-flight
    (Camoufox's lifecycle cleanup seems to race when several contexts
    exist). Since the Turnstile widget is CPU-heavy anyway, serialising
    also keeps the laptop's thermals / CPU load predictable.

    Concurrency is tunable via env `SOLVER_MAX_PARALLEL`. The default
    of 1 is the safe choice; bump to 2-3 only if you've confirmed your
    laptop can cope.
    """

    def __init__(self) -> None:
        self._browser_ctx: Any = None
        self._browser: Any = None
        self._ready = asyncio.Event()
        self._lock = asyncio.Lock()
        max_parallel = max(1, int(os.getenv("SOLVER_MAX_PARALLEL", "1")))
        self._solve_gate = asyncio.Semaphore(max_parallel)
        self.max_parallel = max_parallel

    async def start(self) -> None:
        async with self._lock:
            if self._browser is not None:
                return
            LOG.info("launching Camoufox...")
            # IMPORTANT: headless=True triggers Cloudflare's Private
            # Access Token (PAT) challenge — even from residential
            # IPs — and the widget never auto-solves (90 s timeout).
            # Visible mode passes the heuristics. The window can be
            # minimised; the same browser stays warm for every solve,
            # so the user only sees ONE persistent window across the
            # entire session. Override via SOLVER_HEADLESS=1 if you
            # want to experiment (it almost certainly won't work).
            headless_env = os.getenv("SOLVER_HEADLESS", "").strip().lower()
            headless = headless_env in {"1", "true", "yes"}
            self._browser_ctx = AsyncCamoufox(
                headless=headless,
                humanize=True,
                os=("windows",),
                # Let Camoufox pick a realistic Windows fingerprint.
                locale=["en-US"],
                geoip=True,
            )
            self._browser = await self._browser_ctx.__aenter__()
            self._ready.set()
            LOG.info(
                "Camoufox ready (headless=%s).", "true" if headless else "false (visible)"
            )

    async def stop(self) -> None:
        async with self._lock:
            if self._browser_ctx is not None:
                try:
                    await self._browser_ctx.__aexit__(None, None, None)
                except Exception as e:  # noqa: BLE001
                    LOG.warning("browser shutdown error: %s", e)
            self._browser = None
            self._browser_ctx = None
            self._ready.clear()

    def is_ready(self) -> bool:
        return self._ready.is_set()

    async def new_context(self) -> Any:
        await self._ready.wait()
        # Camoufox `new_context` is a Playwright BrowserContext with
        # additional fingerprint magic applied per-context.
        return await self._browser.new_context()

    def gate(self) -> asyncio.Semaphore:
        return self._solve_gate


BROWSER = BrowserHolder()


# ---------------------------------------------------------------------------
# FastAPI app
# ---------------------------------------------------------------------------


@asynccontextmanager
async def lifespan(_app: FastAPI):
    await BROWSER.start()
    try:
        yield
    finally:
        await BROWSER.stop()


app = FastAPI(
    title="Turnstile Solver Sidecar",
    version="0.1.0",
    lifespan=lifespan,
)


class SolveRequest(BaseModel):
    sitekey: str = Field(min_length=10, max_length=64)
    url: str = Field(
        default="https://rpow2.com",
        description="Origin URL the token is bound to; the browser navigates here.",
    )
    action: str = Field(
        default="",
        description="Optional Turnstile action name (customer-side label).",
        max_length=64,
    )
    timeout_ms: int = Field(default=60_000, ge=5_000, le=180_000)


class SolveResponse(BaseModel):
    token: str
    solved_in_ms: int


class HealthResponse(BaseModel):
    status: str
    browser_ready: bool


@app.get("/health", response_model=HealthResponse)
async def health() -> HealthResponse:
    return HealthResponse(
        status="ok" if BROWSER.is_ready() else "warming",
        browser_ready=BROWSER.is_ready(),
    )


@app.post("/solve", response_model=SolveResponse)
async def solve(req: SolveRequest) -> SolveResponse:
    if not BROWSER.is_ready():
        raise HTTPException(503, "browser not ready yet; try /health first")

    # Serialise through the solve gate. Parallel solves against the same
    # Camoufox instance were observed to trigger TargetClosedError.
    async with BROWSER.gate():
        return await _solve_one(req)


async def _solve_one(req: SolveRequest) -> SolveResponse:
    t0 = time.monotonic()
    html = TURNSTILE_HTML.format(sitekey=req.sitekey, action=req.action or "")

    ctx = await BROWSER.new_context()
    try:
        page = await ctx.new_page()

        # Intercept the root URL and hand back our controlled HTML.
        # Everything else (Turnstile JS, fonts) passes through normally
        # so the widget can load its real upstream.
        async def route_handler(route, request):
            url = request.url.split("#", 1)[0].rstrip("/")
            target = req.url.rstrip("/")
            if url == target or url == target + "/":
                await route.fulfill(
                    status=200,
                    content_type="text/html; charset=utf-8",
                    body=html,
                )
            else:
                await route.continue_()

        await ctx.route("**/*", route_handler)
        await page.goto(req.url, wait_until="domcontentloaded", timeout=req.timeout_ms)

        # Wait for Turnstile callback to fire. We look at document.title
        # which our HTML page sets to TOKEN:... or ERROR:...
        try:
            await page.wait_for_function(
                """() => {
                    const t = document.title || "";
                    return t.startsWith("TOKEN:") || t.startsWith("ERROR:");
                }""",
                timeout=req.timeout_ms,
            )
        except Exception as e:  # noqa: BLE001
            raise HTTPException(504, f"turnstile timeout: {e}") from e

        title = await page.title()
        if title.startswith("ERROR:"):
            raise HTTPException(502, f"turnstile reported error: {title[6:]}")
        if not title.startswith("TOKEN:"):
            raise HTTPException(502, f"unexpected title after solve: {title!r}")

        token = title[len("TOKEN:") :]
        if not token or len(token) < 20:
            raise HTTPException(502, f"token looks invalid: {token!r}")

        elapsed = int((time.monotonic() - t0) * 1000)
        LOG.info("solved in %d ms (token len %d)", elapsed, len(token))
        return SolveResponse(token=token, solved_in_ms=elapsed)
    finally:
        try:
            await ctx.close()
        except Exception as e:  # noqa: BLE001
            LOG.debug("context close error: %s", e)


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------


def main() -> None:
    logging.basicConfig(
        level=os.getenv("LOG_LEVEL", "INFO").upper(),
        format="%(asctime)s %(levelname)s %(name)s: %(message)s",
    )
    bind_host = os.getenv("SOLVER_BIND", "127.0.0.1")
    bind_port = int(os.getenv("SOLVER_PORT", "9191"))
    uvicorn.run(
        app,
        host=bind_host,
        port=bind_port,
        log_config=None,
        access_log=False,
    )


if __name__ == "__main__":
    main()
