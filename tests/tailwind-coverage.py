#!/usr/bin/env python3
"""Static-Tailwind coverage gate (css/tailwind.css replaces the Play CDN).

Loads the app, exercises the main flows (intro, factory preset, all tabs,
live start/stop, popovers), collects every class token present in the DOM,
and fails if a token is defined neither by the generated stylesheet nor by
the inline <style> custom CSS in index.html. Runtime-constructed classes
that never reach the DOM in these flows are not covered by design — add
the token to tailwind.config content sources (it already scans js/*.js)
or a safelist entry if a flow is missing here.
"""
import os, re, subprocess, sys, time
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PORT = 8144
URL = f"http://127.0.0.1:{PORT}/index.html"

COLLECT = r"""() => {
  const tokens = new Set();
  for (const el of document.querySelectorAll('*')) {
    if (el.classList) for (const t of el.classList) tokens.add(t);
  }
  const custom = new Set();
  for (const st of document.querySelectorAll('style')) {
    for (const m of st.textContent.matchAll(/\.([-\w]+)/g)) custom.add(m[1]);
  }
  return { tokens: [...tokens], custom: [...custom] };
}"""


def _decode_selector_class(raw):
    """Decode a CSS class selector body: \\XX hex escapes (e.g. \\2c = ','),
    \\c literal escapes; stop at an unescaped ':' (pseudo-class)."""
    out, i = [], 0
    while i < len(raw):
        ch = raw[i]
        if ch == "\\" and i + 1 < len(raw):
            j = i + 1
            hexd = ""
            while j < len(raw) and len(hexd) < 6 and raw[j] in "0123456789abcdefABCDEF":
                hexd += raw[j]; j += 1
            if hexd:
                out.append(chr(int(hexd, 16)))
                if j < len(raw) and raw[j] == " ":
                    j += 1
                i = j
            else:
                out.append(raw[i + 1]); i += 2
        elif ch == ":":
            break
        else:
            out.append(ch); i += 1
    return "".join(out)


def css_class_set(css_path):
    css = open(css_path).read()
    out = set()
    for m in re.finditer(r"\.((?:\\[0-9a-fA-F]{1,6} ?|\\.|[-\w%:/\[\]()])+)", css):
        tok = _decode_selector_class(m.group(1))
        if tok:
            out.add(tok)
    return out


def main():
    css_classes = css_class_set(os.path.join(ROOT, "css", "tailwind.css"))
    server = subprocess.Popen(
        [sys.executable, "-m", "http.server", str(PORT), "--bind", "127.0.0.1"],
        cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    tokens, custom = set(), set()
    errors = []
    try:
        time.sleep(1.0)
        with sync_playwright() as p:
            browser = p.chromium.launch(headless=True, args=[
                "--autoplay-policy=no-user-gesture-required",
                "--use-fake-device-for-media-stream",
                "--use-fake-ui-for-media-stream",
            ])
            page = browser.new_page(viewport={"width": 1400, "height": 1100})
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.goto(URL, wait_until="domcontentloaded")
            page.wait_for_timeout(4000)

            def collect():
                r = page.evaluate(COLLECT)
                tokens.update(r["tokens"]); custom.update(r["custom"])

            page.evaluate("document.querySelector('.intro-x')?.click()")
            page.wait_for_timeout(1200); collect()
            page.evaluate("loadFactoryPreset()")
            page.wait_for_timeout(2000); collect()
            for tab in ["live", "mushra", "analyze"]:
                page.evaluate(f"document.getElementById('uiTabBtn-{tab}')?.click()")
                page.wait_for_timeout(900); collect()
            # Live toggle on/off (meter + clip LED class swaps).
            page.evaluate("document.getElementById('uiTabBtn-live')?.click()")
            page.wait_for_timeout(600)
            page.evaluate("document.getElementById('liveInputToggleBtn')?.click()")
            page.wait_for_timeout(2500); collect()
            page.evaluate("document.getElementById('liveInputToggleBtn')?.click()")
            page.wait_for_timeout(800); collect()
            # Popovers (portaled to body).
            page.evaluate("document.getElementById('uiTabBtn-analyze')?.click()")
            page.wait_for_timeout(600)
            for btn in ["displayPopoverBtn", "sumPopoverBtn", "effetunePopoverBtn"]:
                page.evaluate(f"document.getElementById('{btn}')?.click()")
                page.wait_for_timeout(500); collect()
                page.keyboard.press("Escape")
                page.wait_for_timeout(300)
            browser.close()
    finally:
        server.terminate()

    # Non-utility tokens the Play CDN also left undefined: JS hook classes
    # (selected by querySelector, styled via lg-btn etc.) and `w-18`
    # (not in the TW v3 spacing scale — previously unstyled, kept as-is).
    allow = {"hidden", "mushra-fact-eq", "smooth-pill", "yscale-btn",
             "upmix71MuteBtn", "w-18"}
    missing = sorted(t for t in tokens
                     if t not in css_classes and t not in custom and t not in allow)
    print(f"tokens={len(tokens)} cssClasses={len(css_classes)} custom={len(custom)}")
    print(f"missing={len(missing)}")
    for t in missing:
        print("  MISSING", t)
    if errors:
        print("pageerrors:", errors)
    return 1 if (missing or errors) else 0


if __name__ == "__main__":
    sys.exit(main())
