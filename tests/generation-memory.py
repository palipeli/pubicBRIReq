#!/usr/bin/env python3
"""Memory of the tab before and after BRIR generations with live input running and no
debugger attached: DevTools and Playwright keep a copy of every downloaded file in
the tab, 10 to 20 MB here. The page drives itself and tells this server its stages.

Gate: 40 s after three generations the tab is under --limit MB, and again after
another edit. macOS only (footprint); network: the rooms, once.

Usage: python3 tests/generation-memory.py FILE.sofa [--root DIR] [--limit MB]
"""
import argparse, http.server, importlib.util, json, os, shutil, subprocess, sys, tempfile, threading, urllib.parse
from playwright.sync_api import sync_playwright

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
spec = importlib.util.spec_from_file_location("tab_memory", f"{HERE}/tests/tab-memory.py")
memory = importlib.util.module_from_spec(spec); spec.loader.exec_module(memory)
usage = memory.usage
ROOMS = ["AS-043", "AS-003", "AS-036"]
CHOOSE = """async (id) => { ashSpaceSelect.value = id;
  ashSpaceSelect.dispatchEvent(new Event('change', { bubbles: true })); await fetchSelectedRoomFile(); }"""
DRIVE = """<script>if (location.hash === '#drive') (async () => {
  const wait = (s) => new Promise((r) => setTimeout(r, s * 1000));
  const say = (text) => fetch('/stage?' + encodeURIComponent(text));
  await wait(5); await say('idle');
  for (const t = performance.now(); performance.now() - t < 700;);
  await say('busy'); await wait(10);
  if (!liveRoutingState.active || !state.brirLoaded) return say('error: no live input');
  await say('before');
  await wantAshDatasets();
  for (const id of %s) { await (%s)(id); await synthesizeAsh4chBrir(); await wait(1); }
  await say('generated'); await wait(40); await say('settled');
  ashDirectGainSlider.value = '1'; await synthesizeAsh4chBrir();
  await wait(40); await say('settled after an edit'); await say('end');
})();</script>""" % (json.dumps(ROOMS), CHOOSE)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("sofa")
    ap.add_argument("--root", default=HERE)
    ap.add_argument("--port", type=int, default=8221)
    ap.add_argument("--limit", type=int, default=110)
    args = ap.parse_args()
    profile, end = tempfile.mkdtemp(prefix="generation-memory-"), threading.Event()
    before, tab, failed = {}, [0], []

    def processes(kind):
        return [int(x) for x in subprocess.run(["pgrep", "-f", f"type={kind}.*{profile}"], capture_output=True, text=True).stdout.split()]

    def stage(name):
        if name == "idle":
            before.update({p: usage.counters(p)[0] for p in processes("renderer")})
        elif name == "busy":
            tab[0] = max(processes("renderer"), key=lambda p: usage.counters(p)[0] - before.get(p, 0))
        elif name == "end" or name.startswith("error"):
            failed.extend([name] if name != "end" else [])
            end.set()
        else:
            used, gpu = memory.footprint(tab[0]), [round(usage.footprint_mb(p)) for p in processes("gpu-process")]
            good = not name.startswith("settled") or used["total"] < args.limit
            print("    " if not name.startswith("settled") else "PASS" if good else "FAIL", f"{name}: {json.dumps(used)}, GPU process {gpu}", flush=True)
            if not good:
                failed.append(name)

    class Handler(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *a):
            super().__init__(*a, directory=args.root)

        def log_message(self, *_):
            pass

        def do_GET(self):
            path, _, query = self.path.partition("?")
            if path == "/stage":
                stage(urllib.parse.unquote(query))
                body, kind = b"", "text/plain"
            elif path == "/index.html":
                body, kind = open(f"{args.root}/index.html").read().replace("<head>", "<head>" + DRIVE, 1).encode(), "text/html"
            else:
                return super().do_GET()
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = http.server.ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url, chrome = f"http://127.0.0.1:{args.port}/index.html", None
    flags = ["--autoplay-policy=no-user-gesture-required", "--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream",
             "--enable-gpu-rasterization", "--use-angle=metal", "--mute-audio"]
    try:
        with sync_playwright() as p:  # a session to come back to: HRTF, rooms, BRIR, live input
            program = p.chromium.executable_path
            ctx = p.chromium.launch_persistent_context(profile, headless=True, channel="chromium", args=flags)
            page = ctx.pages[0]
            page.goto(url); page.wait_for_timeout(2000)
            page.reload(); page.wait_for_timeout(2500)
            page.evaluate("""() => { loadFactoryPreset(); ashListenerTypeSelect.value = 'user_sofa';
                ashListenerTypeSelect.dispatchEvent(new Event('change', { bubbles: true })); }""")
            usage.pick_file(page, "#ashUserSofaInput", args.sofa)
            page.wait_for_function("ashState.loadedListenerSofa?.loadedListenerKey?.startsWith('user|')", timeout=60000)
            for room in ROOMS:
                page.evaluate(CHOOSE, room)
            page.evaluate("async () => { await synthesizeAsh4chBrir(); startLiveInput(); }")
            page.wait_for_function("state.brirLoaded && liveRoutingState.active", timeout=60000)
            page.wait_for_timeout(2500)
            ctx.close()
        chrome = subprocess.Popen([program, "--headless=new", f"--user-data-dir={profile}", "--no-first-run", "--use-mock-keychain",
                                   "--window-size=1440,860", "--force-device-scale-factor=2", *flags, url + "#drive"],
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if not end.wait(180):
            failed.append("timeout")
    finally:
        if chrome:
            chrome.terminate(); chrome.wait()
        server.shutdown()
        shutil.rmtree(profile, ignore_errors=True)
    if failed:
        print("failed:", failed)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
