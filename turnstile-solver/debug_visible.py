"""Visible debug run: launch Camoufox with a window visible, navigate
to a controlled page that embeds rpow2's Turnstile sitekey, observe
how Cloudflare reacts in real time.

Usage:
    .\.venv\Scripts\python.exe debug_visible.py
"""

import asyncio
import sys

from camoufox.async_api import AsyncCamoufox

SITEKEY = "0x4AAAAAADLyZ9ztTUV1Pm1F"
ORIGIN = "https://rpow2.com"

HTML = """<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>turnstile-pending</title>
  <script src="https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit&onload=onReady" async defer></script>
  <style>
    body { background:#222; color:#eee; font:16px sans-serif; padding:30px; }
    #status { padding:12px; margin-top:18px; background:#333; border-left:4px solid #6cf; }
  </style>
</head>
<body>
  <h1>Turnstile debug for """ + SITEKEY + """</h1>
  <div class="cf-turnstile" id="cf-ts"></div>
  <div id="status">init...</div>
  <script>
    function set(s) { document.getElementById('status').innerText = s; }
    window.onReady = function () {
      set('rendering widget...');
      try {
        turnstile.render("#cf-ts", {
          sitekey: """ + repr(SITEKEY) + """,
          callback: function (token) {
            set('TOKEN len=' + token.length);
            document.title = "TOKEN:" + token;
          },
          "error-callback": function (code) {
            set('ERROR code=' + code);
            document.title = "ERROR:" + code;
          },
          "timeout-callback": function () {
            set('timeout-callback fired');
            document.title = "ERROR:timeout-callback";
          },
          appearance: 'always',
        });
        set('widget rendered');
      } catch (e) {
        set('render exception: ' + e);
        document.title = "ERROR:exception";
      }
    };
  </script>
</body>
</html>
"""


async def main() -> int:
    print("[boot] launching visible Camoufox (window will pop up)...")
    async with AsyncCamoufox(
        headless=False,
        humanize=True,
        os=("windows",),
        locale=["en-US"],
        geoip=True,
    ) as browser:
        ctx = await browser.new_context()
        page = await ctx.new_page()

        page.on(
            "console",
            lambda msg: print(f"  [{msg.type}] {msg.text[:200]}"),
        )

        async def route_handler(route, request):
            url = request.url.split("#", 1)[0].rstrip("/")
            target = ORIGIN.rstrip("/")
            if url == target or url == target + "/":
                print(f"[route] intercepted main doc: {request.url}")
                await route.fulfill(
                    status=200,
                    content_type="text/html; charset=utf-8",
                    body=HTML,
                )
            else:
                await route.continue_()

        await ctx.route("**/*", route_handler)
        await page.goto(ORIGIN, wait_until="domcontentloaded", timeout=60000)

        print("[wait] waiting 90s for token (look at the browser window!)...")
        try:
            await page.wait_for_function(
                """() => { const t = document.title || ""; return t.startsWith("TOKEN:") || t.startsWith("ERROR:"); }""",
                timeout=90000,
            )
            title = await page.title()
            print(f"[result] title: {title[:80]}")
        except Exception as e:
            print(f"[timeout] no resolution: {e}")
            title = await page.title()
            print(f"[timeout] final title: {title!r}")
            try:
                status = await page.locator("#status").inner_text()
                print(f"[timeout] #status: {status!r}")
            except Exception:
                pass

        # Take screenshot for diagnostics
        path = "debug_screenshot.png"
        await page.screenshot(path=path, full_page=True)
        print(f"[screenshot] saved to {path}")

        print("[debug] window will close in 5s; press Ctrl+C to keep open")
        await asyncio.sleep(5)
        await ctx.close()

    return 0


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
