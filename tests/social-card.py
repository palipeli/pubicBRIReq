#!/usr/bin/env python3
"""Renders the link-preview image media/social-card.png (1200 x 630).

The lines are the left and right responses, target and ±2.5 dB bounds the app
draws for the factory preset and reference BRIR:
  python3 tests/readme-shots.py --only "" --curves /tmp/curves.json
  python3 tests/social-card.py /tmp/curves.json
"""
import base64, json, os, sys
from PIL import Image
from playwright.sync_api import sync_playwright

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "media", "social-card.png")
W, H, MID, DB = 1200, 630, 474, 7.6  # y of 0 dB, pixels per dB


def points(values, offset=0.0):
    n = len(values) - 1
    return [(i * W / n, MID - (v + offset) * DB) for i, v in enumerate(values)]


def line(pts):
    return "M" + "L".join(f"{x:.1f} {y:.1f}" for x, y in pts)


def main():
    c = json.load(open(sys.argv[1]))
    logo = base64.b64encode(open(os.path.join(ROOT, "media", "favicon.png"), "rb").read()).decode()
    left, right, target = line(points(c["finalL"])), line(points(c["finalR"])), line(points(c["target"]))
    band = line(points(c["target"], 2.5) + points(c["target"], -2.5)[::-1]) + "Z"
    grid = "".join(f'<path d="M0 {MID - d * DB:.1f}H{W}"/>' for d in range(-18, 19, 6))
    grid += "".join(f'<path d="M{i * W / 12:.0f} 330V{H}"/>' for i in range(1, 12))
    html = f"""<!DOCTYPE html><meta charset="utf-8"><style>
* {{ margin: 0; box-sizing: border-box; }}
body {{ width: {W}px; height: {H}px; overflow: hidden; color: #f8fafc; position: relative;
  font-family: -apple-system, "SF Pro Display", Inter, "Segoe UI", sans-serif;
  background: radial-gradient(900px 420px at 88% -6%, #0c4a6e88, transparent 70%),
    radial-gradient(760px 420px at 4% 108%, #7c2d1255, transparent 70%), linear-gradient(#0a1022, #03050c); }}
svg {{ position: absolute; inset: 0; }}
.top {{ position: absolute; left: 64px; top: 50px; display: flex; align-items: center; gap: 30px; }}
.top img {{ width: 124px; height: 124px; border-radius: 30px; box-shadow: 0 0 0 1.5px #ffffff30, 0 14px 50px #38bdf840; }}
h1 {{ font-size: 112px; line-height: 1; font-weight: 800; letter-spacing: -4px; }}
h1 b {{ color: #38bdf8; font-weight: 800; }}
h2 {{ position: absolute; left: 64px; top: 204px; font-size: 45px; font-weight: 700; letter-spacing: -1px; }}
h2 b {{ color: #fb923c; font-weight: 700; }}
p {{ position: absolute; left: 65px; top: 267px; font-size: 26px; color: #b6c3d6; }}
</style><body>
<svg viewBox="0 0 {W} {H}" fill="none"><defs>
<linearGradient id="fade" x1="0" y1="0" x2="0" y2="1"><stop offset=".5" stop-color="#000"/><stop offset=".68" stop-color="#fff"/></linearGradient>
<mask id="m"><rect width="{W}" height="{H}" fill="url(#fade)"/></mask>
<filter id="glow" x="-5%" y="-40%" width="110%" height="180%"><feGaussianBlur stdDeviation="9"/></filter></defs>
<g stroke="#94a3b8" stroke-opacity=".13" mask="url(#m)">{grid}</g>
<path d="{band}" fill="#10b981" fill-opacity=".15"/>
<path d="{target}" stroke="#34d399" stroke-opacity=".75" stroke-width="2.5" stroke-dasharray="11 9"/>
<g stroke-width="9" stroke-opacity=".6" filter="url(#glow)"><path d="{right}" stroke="#fb923c"/><path d="{left}" stroke="#38bdf8"/></g>
<g stroke-width="5" stroke-linejoin="round" stroke-linecap="round"><path d="{right}" stroke="#fb923c"/><path d="{left}" stroke="#38bdf8"/></g>
</svg>
<div class="top"><img src="data:image/png;base64,{logo}"><h1>My<b>BRIR</b></h1></div>
<h2>High-performance <b>Rust</b> DSP engine</h2>
<p>Headphone EQ · room synthesis · live audio routing · blind tests, in your browser</p>
</body>"""
    with sync_playwright() as p:
        browser = p.chromium.launch(channel="chromium")
        page = browser.new_context(viewport={"width": W, "height": H}, device_scale_factor=2).new_page()
        page.set_content(html)
        page.wait_for_timeout(300)
        page.screenshot(path=OUT)
        browser.close()
    Image.open(OUT).convert("RGB").resize((W, H), Image.LANCZOS).save(OUT, optimize=True)
    print(OUT, os.path.getsize(OUT))


if __name__ == "__main__":
    main()
