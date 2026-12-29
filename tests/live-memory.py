#!/usr/bin/env python3
"""Memory and CPU of the tab with live input after a reload, without a debugger: the
page drives itself and tells this server its stages (see generation-memory.py).

A session is saved first (factory preset, reference BRIR, live input), then a new
browser opens it, as after a restart. --extension also loads a small content script that
does to the page what a password manager does: it wraps every element and watches for changes.

Gate: the last stage of every run is under --limit MB. macOS only (footprint).

Usage: python3 tests/live-memory.py [--root DIR] [--at 20,60] [--runs 3] [--limit MB]
           [--hidden [--hide-after S]] [--view analyze|live] [--reloads N] [--extension] [--cpu SECONDS] [--vmmap FILE]
"""
import argparse, http.server, importlib.util, json, os, shutil, statistics, subprocess, sys, tempfile, threading, time, urllib.parse
from playwright.sync_api import sync_playwright

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
spec = importlib.util.spec_from_file_location("tab_memory", f"{HERE}/tests/tab-memory.py")
memory = importlib.util.module_from_spec(spec); spec.loader.exec_module(memory)
usage = memory.usage
DRIVE = """<script>if (location.hash === '#drive') (async () => {
  const wait = (s) => new Promise((r) => setTimeout(r, s * 1000));
  const loads = Number(sessionStorage.getItem('loads') || 0);
  if (loads < RELOADS) { sessionStorage.setItem('loads', loads + 1); await wait(12); return location.reload(); }
  const say = (text) => fetch('/stage?' + encodeURIComponent(text));
  await wait(5); await say('idle');
  for (const t = performance.now(); performance.now() - t < 700;);
  await say('busy'); await wait(1);
  if (!liveRoutingState.active || !state.brirLoaded) return say('error: no live input');
  EVAL;
  if (HIDDEN) await wait(HIDE_AFTER);
  if (HIDDEN) window.open('about:blank', '_blank', 'noopener');
  await wait(1); await say('running ' + document.visibilityState + ', ' + document.getElementsByTagName('*').length + ' elements' + (document.documentElement.dataset.walked ? ', walked' : ''));
})();</script>"""
CONTENT = """const kept = new Map();
const walk = (root) => { const w = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
  for (let n = w.currentNode; n; n = w.nextNode()) if (n.nodeType === 1) kept.set(n, { tag: n.tagName, id: n.id, hidden: n.hidden }); };
walk(document.documentElement);
new MutationObserver((list) => { for (const m of list) for (const n of m.addedNodes) if (n.nodeType === 1) walk(n); })
  .observe(document.documentElement, { childList: true, subtree: true, attributes: true });
document.documentElement.dataset.walked = 1;"""
FLAGS = ["--autoplay-policy=no-user-gesture-required", "--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream",
         "--enable-gpu-rasterization", "--use-angle=metal", "--mute-audio", "--disable-popup-blocking"]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=HERE)
    ap.add_argument("--port", type=int, default=8231)
    ap.add_argument("--at", default="20,60", help="seconds after the start of live input")
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--limit", type=float, default=85)
    ap.add_argument("--hidden", action="store_true")
    ap.add_argument("--hide-after", type=float, default=0, help="seconds in view first; --at counts from then")
    ap.add_argument("--view", default="analyze", help="workspace tab: analyze, live, ...")
    ap.add_argument("--eval", default="", help="JS run in the page before measuring")
    ap.add_argument("--head", default="", help="HTML put first in <head>, to try something out")
    ap.add_argument("--strip", help="text to leave out of index.html; live input is not needed then")
    ap.add_argument("--query", default="", help="query string of the measured page")
    ap.add_argument("--unchecked", action="store_true", help="live input is not needed")
    ap.add_argument("--extension", action="store_true")
    ap.add_argument("--reloads", type=int, default=0, help="reload in the same process first, each after 12 s of live input")
    ap.add_argument("--cpu", type=float, default=0, help="then measure CPU for so many seconds, three times")
    ap.add_argument("--flag", action="append", default=[], help="a further switch for the measured browser")
    ap.add_argument("--vmmap", help="save vmmap and footprint of the last run here")
    args = ap.parse_args()
    profile, before, tab, errors, last, cpu = tempfile.mkdtemp(prefix="live-memory-"), {}, [0], [], [], []
    started = threading.Event()

    def processes(kind):
        return [int(x) for x in subprocess.run(["pgrep", "-f", f"type={kind}.*{profile}"], capture_output=True, text=True).stdout.split()]

    def stage(name):
        if name == "idle":
            before.update({p: usage.counters(p)[0] for p in processes("renderer")})
        elif name == "busy":
            tab[0] = max(processes("renderer"), key=lambda p: usage.counters(p)[0] - before.get(p, 0))
        else:
            if name.startswith("error"):
                errors.append(name)
            print("  " + name, flush=True)
            started.set()

    class Handler(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *a):
            super().__init__(*a, directory=args.root)

        def log_message(self, *_):
            pass

        def do_GET(self):
            path, _, query = self.path.partition("?")
            if "ash-core" in path:
                print("  asked for ash-core", flush=True)
            if path == "/stage":
                stage(urllib.parse.unquote(query))
                body, kind = b"", "text/plain"
            elif path == "/index.html":
                drive = DRIVE.replace("HIDDEN", json.dumps(args.hidden)).replace("EVAL", args.eval).replace("HIDE_AFTER", str(args.hide_after)).replace("RELOADS", str(args.reloads))
                if args.strip is not None or args.unchecked:
                    drive = drive.replace("!liveRoutingState.active || !state.brirLoaded", "false")
                html = open(f"{args.root}/index.html").read()
                for part in filter(None, (args.strip or "").split("|")):
                    html = html.replace(part, "")
                body, kind = html.replace("<head>", "<head>" + drive + args.head, 1).encode(), "text/html"
            else:
                return super().do_GET()
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = http.server.ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url, flags = f"http://127.0.0.1:{args.port}/index.html", FLAGS + args.flag
    if args.extension:
        folder = f"{profile}-extension"
        os.makedirs(folder)
        json.dump({"manifest_version": 3, "name": "walker", "version": "1",
                   "content_scripts": [{"matches": ["<all_urls>"], "js": ["walk.js"], "run_at": "document_end"}]}, open(f"{folder}/manifest.json", "w"))
        open(f"{folder}/walk.js", "w").write(CONTENT)
        flags += [f"--load-extension={folder}", f"--disable-extensions-except={folder}"]
    try:
        with sync_playwright() as p:
            program = p.chromium.executable_path
            ctx = p.chromium.launch_persistent_context(profile, headless=True, channel="chromium", args=FLAGS)
            page = ctx.pages[0]
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.goto(url); page.wait_for_timeout(2000)
            page.reload(); page.wait_for_timeout(2500)
            if args.strip is None:
                page.evaluate(usage.SETUP, next(f for f in os.listdir(f"{HERE}/test_suite") if f.startswith("BRIR")))
                page.wait_for_function("state.brirLoaded && liveRoutingState.active", timeout=60000)
                page.evaluate("(t) => document.getElementById('uiTabBtn-' + t)?.click()", args.view)
                page.wait_for_timeout(5000)  # the analysis is stored after 3 s
            page.wait_for_timeout(2500)
            ctx.close()
        for run in range(args.runs):
            started.clear(); before.clear()
            chrome = subprocess.Popen([program, "--headless=new", f"--user-data-dir={profile}", "--no-first-run", "--use-mock-keychain",
                                       "--window-size=1440,860", "--force-device-scale-factor=2", *flags, url + args.query + "#drive"],
                                      stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            try:
                if not started.wait(60 + args.hide_after + 30 * args.reloads) or errors:
                    errors.append("live input did not start")
                    break
                start = time.time()
                for at in (float(x) for x in args.at.split(",")):
                    time.sleep(max(0, start + at - time.time()))
                    used = memory.footprint(tab[0])
                    used["total"] = round(usage.footprint_mb(tab[0]), 1)
                    print(f"run {run + 1}, {at:.0f} s: {json.dumps(used)}, GPU process {[round(usage.footprint_mb(g)) for g in processes('gpu-process')]}", flush=True)
                last.append(used["total"])
                if args.cpu:
                    m = usage.measure(tab[0], processes("gpu-process")[0], args.cpu, 3)
                    cpu.append(m)
                    print("  ", json.dumps(m), flush=True)
                if args.vmmap and run == args.runs - 1:
                    with open(args.vmmap, "w") as f:
                        for command in (["footprint", "-p"], ["vmmap", "--summary"], ["vmmap", "--interleaved"]):
                            f.write(subprocess.run([*command, str(tab[0])], capture_output=True, text=True).stdout + "\n")
            finally:
                chrome.terminate(); chrome.wait()
    finally:
        server.shutdown()
        shutil.rmtree(profile, ignore_errors=True)
        shutil.rmtree(f"{profile}-extension", ignore_errors=True)
    if last:
        print(f"median {statistics.median(last)} MB of {last}" + (f"; CPU {statistics.median(c['cpu'] for c in cpu)}%, "
              f"{statistics.median(c['Mcycles/s'] for c in cpu)} Mcycles/s, {statistics.median(c['Minstr/s'] for c in cpu)} Minstr/s" if cpu else ""))
        if max(last) > args.limit:
            errors.append(f"over {args.limit} MB")
    if errors:
        print("failed:", errors)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
