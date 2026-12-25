#!/usr/bin/env python3
"""R1 rexie IDB gate: the wasm-bindgen artifact in vendor/app-core/idb/
must interoperate with the existing JS IndexedDB layer (same database
`pubicBriqPersistV1`, stores kv/files/brirBlobs) — writes via rexie are
readable via raw indexedDB and vice versa.

Fresh Playwright profile only; probe keys are created and deleted.
Usage: python3 tests/r1-idb.py
"""
import subprocess, sys, time
from playwright.sync_api import sync_playwright

ROOT = "/Users/misel/Public/pubicBRIReq"
PORT = 8157
results, errors = [], []

def check(name, cond, extra=""):
    results.append(bool(cond))
    print(f"{'PASS' if cond else 'FAIL'} {name} :: {extra}" if extra else f"{'PASS' if cond else 'FAIL'} {name}")

server = subprocess.Popen([sys.executable, "-m", "http.server", str(PORT)], cwd=ROOT,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
time.sleep(1.0)
try:
    with sync_playwright() as p:
        browser = p.chromium.launch()
        page = browser.new_page()
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.goto(f"http://127.0.0.1:{PORT}/index.html")
        page.wait_for_timeout(1500)
        out = page.evaluate("""async () => {
          const r = {};
          const idb = await import('/vendor/app-core/idb/app_core.js');
          await idb.default(new URL('/vendor/app-core/idb/app_core_bg.wasm', location.href).href);
          r.hasApi = ['idb_put','idb_get','idb_delete','idb_clear','idb_get_all_keys'].every(k => typeof idb[k] === 'function');
          // rexie write -> raw IDB read
          await idb.idb_put('kv', '__r1probe__', { n: 42, s: 'rexie', arr: [1, 2.5, null] });
          r.rawRead = await new Promise((resolve, reject) => {
            const rq = indexedDB.open('pubicBriqPersistV1', 1);
            rq.onsuccess = () => {
              const tx = rq.result.transaction('kv', 'readonly');
              const g = tx.objectStore('kv').get('__r1probe__');
              g.onsuccess = () => resolve(g.result ?? null);
              g.onerror = () => reject(g.error);
            };
            rq.onerror = () => reject(rq.error);
          });
          // raw IDB write -> rexie read
          await new Promise((resolve, reject) => {
            const rq = indexedDB.open('pubicBriqPersistV1', 1);
            rq.onsuccess = () => {
              const tx = rq.result.transaction('kv', 'readwrite');
              tx.objectStore('kv').put({ fromJs: true }, '__r1probe2__');
              tx.oncomplete = resolve; tx.onerror = () => reject(tx.error);
            };
            rq.onerror = () => reject(rq.error);
          });
          r.rexieRead = await idb.idb_get('kv', '__r1probe2__');
          // ArrayBuffer round-trip via brirBlobs-like store semantics (kv here)
          const buf = new Uint8Array([9, 8, 7, 6]).buffer;
          await idb.idb_put('kv', '__r1probeBuf__', buf);
          const back = await idb.idb_get('kv', '__r1probeBuf__');
          r.bufBytes = back instanceof ArrayBuffer ? [...new Uint8Array(back)] : null;
          // delete + keys
          await idb.idb_delete('kv', '__r1probe2__');
          r.afterDelete = await idb.idb_get('kv', '__r1probe2__');
          r.keys = await idb.idb_get_all_keys('kv');
          await idb.idb_delete('kv', '__r1probe__');
          await idb.idb_delete('kv', '__r1probeBuf__');
          // clear on the (fresh-profile, empty) files store
          await idb.idb_put('files', '__r1probe__', { x: 1 });
          await idb.idb_clear('files');
          r.afterClear = await idb.idb_get('files', '__r1probe__');
          return r;
        }""")
        check("rexie glue exports api", out.get("hasApi") is True)
        check("rexie write readable via raw IDB",
              out.get("rawRead") == {"n": 42, "s": "rexie", "arr": [1, 2.5, None]}, str(out.get("rawRead")))
        check("raw IDB write readable via rexie", out.get("rexieRead") == {"fromJs": True}, str(out.get("rexieRead")))
        check("ArrayBuffer round-trip", out.get("bufBytes") == [9, 8, 7, 6], str(out.get("bufBytes")))
        check("delete removes key (null)", out.get("afterDelete") is None, str(out.get("afterDelete")))
        check("get_all_keys includes probe, excludes deleted",
              "__r1probe__" in (out.get("keys") or []) and "__r1probe2__" not in (out.get("keys") or []),
              str(out.get("keys")))
        check("clear empties store (null after)", out.get("afterClear") is None, str(out.get("afterClear")))
        check("zero pageerrors", len(errors) == 0, " | ".join(errors[:3]))
        browser.close()
finally:
    server.terminate()
print(f"\n{sum(results)}/{len(results)} passed")
sys.exit(0 if all(results) else 1)
