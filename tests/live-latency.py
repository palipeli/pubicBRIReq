#!/usr/bin/env python3
"""Latency of live input in ms, from the capture time of Chromium's fake beeps to the
time they leave the output, through the reference preset and BRIR, per setting of
the Live tab. Each must beat what it was with short quanta and a convolver block of
1024 (2.3.2). Exit 1 otherwise.

Usage: python3 tests/live-latency.py [--root DIR] [--hints interactive,balanced]
"""
import argparse, importlib.util, json, os, subprocess, sys, time
from playwright.sync_api import sync_playwright

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
spec = importlib.util.spec_from_file_location("tab_usage", f"{HERE}/tests/tab-usage.py")
usage = importlib.util.module_from_spec(spec); spec.loader.exec_module(usage)
LIMIT_MS = {"interactive": 45, "balanced": 68, "playback": 91}

# Onsets in the captured track (its timestamps) against onsets in a worklet after
# the output gain (context time, mapped by getOutputTimestamp).
PROBE = """async()=>{const ctx=audioEngine.ctx;
  const src=`registerProcessor('on',class extends AudioWorkletProcessor{constructor(){super();this.last=-1e9;this.n=0}process(i){const a=i[0][0];if(a)for(let k=0;k<a.length;k++){if(Math.abs(a[k])>TH&&currentFrame+k-this.last>9600)this.port.postMessage((currentFrame+k)/sampleRate);if(Math.abs(a[k])>TH)this.last=currentFrame+k}return true}})`;
  const an=ctx.createAnalyser();audioEngine.outputGainNode.connect(an);let pk=0;const b=new Float32Array(2048);for(let i=0;i<60;i++){an.getFloatTimeDomainData(b);for(const x of b)pk=Math.max(pk,Math.abs(x));await new Promise(r=>setTimeout(r,25))}
audioEngine.outputGainNode.disconnect(an);
  await ctx.audioWorklet.addModule(URL.createObjectURL(new Blob([src.replace(/TH/g,(pk*.25).toFixed(6))],{type:'text/javascript'})));
  const w=new AudioWorkletNode(ctx,'on',{numberOfOutputs:0});audioEngine.outputGainNode.connect(w);const outs=[],ins=[];
  w.port.onmessage=e=>{const t=ctx.getOutputTimestamp();outs.push(t.performanceTime+(e.data-t.contextTime)*1000)};
  const tr=liveRoutingState.stream.getAudioTracks()[0].clone(),rd=new MediaStreamTrackProcessor({track:tr}).readable.getReader();let last=-1e9,off=null;const end=performance.now()+7000;
  while(performance.now()<end){const{value:v}=await rd.read();const f=new Float32Array(v.numberOfFrames);v.copyTo(f,{planeIndex:0,format:'f32-planar'});const now=performance.now();if(off===null||now-v.timestamp/1000<off)off=now-v.timestamp/1000;for(let k=0;k<f.length;k++)if(Math.abs(f[k])>.1){const t=v.timestamp/1000+k*1000/v.sampleRate;if(t-last>200)ins.push(t);last=t}v.close()}
tr.stop();const d=[];for(const i of ins){const o=outs.find(x=>x>i+off-15&&x<i+off+250);if(o)d.push(o-i-off)}d.sort((a,b)=>a-b);
  return JSON.stringify({q:ctx.renderQuantumSize,base:ctx.baseLatency*1e3,ir:audioEngine.engineInfo.latencyMs,n:d.length,median_ms:d[d.length>>1],min:d[0],max:d.at(-1),off,ins:ins.length,outs:outs.length})}"""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=HERE)
    ap.add_argument("--port", type=int, default=8197)
    ap.add_argument("--hints", default="interactive,balanced,playback")
    args = ap.parse_args()
    server = subprocess.Popen([sys.executable, "-m", "http.server", str(args.port), "--bind", "127.0.0.1"],
                              cwd=args.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    brir = next(f for f in os.listdir(f"{HERE}/test_suite") if f.startswith("BRIR"))
    failed = False
    try:
        time.sleep(0.5)
        with sync_playwright() as p:
            for hint in args.hints.split(","):
                browser = p.chromium.launch(channel="chromium", args=[
                    "--autoplay-policy=no-user-gesture-required", "--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream", "--mute-audio"])
                page = browser.new_page()
                page.add_init_script("""(hint) => localStorage.setItem('pubic.settings.v1',
                    JSON.stringify({ controls: { liveLatencyHintSelect: { v: hint } } }))""".join(["(", f")({json.dumps(hint)})"]))
                page.goto(f"http://127.0.0.1:{args.port}/index.html"); page.wait_for_timeout(2500)
                page.evaluate(usage.SETUP, brir)
                page.wait_for_function("liveRoutingState.active && audioEngine.ctx.state === 'running'")
                page.wait_for_timeout(3000)
                page.evaluate("audioEngine.limiterEnabled && audioLimiterBtn.click()")
                out = json.loads(page.evaluate(PROBE))
                ok = out["n"] > 8 and out["median_ms"] < LIMIT_MS[hint]
                failed |= not ok
                print("PASS" if ok else "FAIL", f"{hint}: {out['median_ms']:.1f} ms (quantum {out['q']}, base latency {out['base']:.1f} ms,"
                      f" convolver {out['ir']:.1f} ms, {out['n']} beeps)", flush=True)
                browser.close()
    finally:
        server.terminate()
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
