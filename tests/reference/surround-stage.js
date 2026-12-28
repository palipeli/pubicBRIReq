// What tests/briq-surround-wasm.py compares the page with: the WebAudio stage and the
// measurements of the former js/briq-surround.js, unchanged, and the names the test
// uses for them and for the page's own functions.
(() => {
    const UPMIX71_SLOT_UNION = [[0, 2, 3, 4, 6], [1, 2, 3, 5, 7], [0, 1, 2, 3], [0, 1, 3], [0, 1, 4], [0, 1, 5], [0, 1, 4, 6], [0, 1, 5, 7]];
    function upmix71SignedToAshAzimuth(azDeg) {
      const a = Number(azDeg) || 0;
      return ((-a) % 360 + 360) % 360;
    }
    function measureDirectWindow(absArr, searchN) {
      const len = absArr.length;
      const n = Math.max(1, Math.min(searchN, len));
      let peak = 0, pk = -1;
      for (let i = 0; i < n; i++) { const a = absArr[i]; if (a > pk) { pk = a; peak = i; } }
      if (!(pk > 0)) return { peak, lo: 0, hi: Math.min(len - 1, 16) };
      const thr = pk * 0.1;
      let lo = peak;
      while (lo > 0 && absArr[lo - 1] > thr) lo--;
      let hi = peak;
      while (hi < len - 1 && absArr[hi + 1] > thr) hi++;
      const capHalf = Math.max(16, Math.round(n * 0.15));
      const halfL = Math.min(capHalf, Math.max(16, Math.ceil((peak - lo) * 6)));
      const halfR = Math.min(capHalf, Math.max(16, Math.ceil((hi - peak) * 6)));
      lo = Math.max(0, peak - halfL);
      hi = Math.min(len - 1, peak + halfR);
      return { peak, lo, hi };
    }
    function measureTailBoundary(seg, fs) {
      const len = seg.length;
      const searchN = Math.max(32, Math.min(len, Math.round(0.010 * fs)));
      let peak = 0, pk = -1;
      for (let i = 0; i < searchN; i++) { const a = Math.abs(seg[i]); if (a > pk) { pk = a; peak = i; } }
      const block = Math.max(8, Math.round(0.005 * fs));
      const nBlocks = Math.max(1, Math.floor((len - peak) / block));
      const env = new Float64Array(nBlocks);
      for (let b = 0; b < nBlocks; b++) {
        let e = 0; const s0 = peak + b * block;
        for (let i = s0; i < Math.min(len, s0 + block); i++) e += seg[i] * seg[i];
        env[b] = Math.sqrt(e / block);
      }
      let ref = 0;
      for (let b = 0; b < Math.min(3, nBlocks); b++) ref = Math.max(ref, env[b]);
      const loBound = peak + Math.round(0.005 * fs);
      const hiBound = Math.min(len, peak + Math.round(0.120 * fs));
      if (!(ref > 0)) return Math.min(hiBound, loBound);
      for (let b = 1; b + 3 < nBlocks; b++) {
        if (env[b] < ref * 0.1 && env[b + 1] < ref * 0.178 && env[b + 2] < ref * 0.178 && env[b + 3] < ref * 0.178) {
          return Math.max(loBound, Math.min(hiBound, peak + b * block));
        }
      }
      return hiBound;
    }
    function buildUpmix71MirrorStage(ctx, hrirBuffers, params128) {
      const nodes = [];
      const track = (n) => { nodes.push(n); return n; };
      const setExplicit8 = (n) => {
        try { n.channelCount = 8; n.channelCountMode = "explicit"; n.channelInterpretation = "discrete"; } catch (_) {}
        return n;
      };
      const input = setExplicit8(track(ctx.createGain()));
      const preamp = setExplicit8(track(ctx.createGain()));
      preamp.gain.value = Math.max(0, params128[80]);
      input.connect(preamp);
      const split = track(ctx.createChannelSplitter(8));
      preamp.connect(split);
      const merge = track(ctx.createChannelMerger(2));
      const fs = ctx.sampleRate;
      const speakers = [];
      for (let s = 0; s < 8; s++) {
        const sum = track(ctx.createGain());
        const coeffNodes = [];
        for (const slot of UPMIX71_SLOT_UNION[s]) {
          const cg = track(ctx.createGain());
          cg.gain.value = params128[s * 8 + slot] || 0;
          split.connect(cg, slot);
          cg.connect(sum);
          coeffNodes.push({ slot, gain: cg.gain });
        }
        const trim = track(ctx.createGain());
        trim.gain.value = Math.max(0, params128[64 + s]);
        if (s === 3) {
          // Enhanced LFE row: 120 Hz lowpass between sum and trim (core parity).
          let lpNode = null;
          try {
            const hasLp = params128.length > 95 && (params128[91] || params128[92] || params128[93]);
            const c = hasLp
              ? { b0: params128[91], b1: params128[92], b2: params128[93], a1: params128[94], a2: params128[95] }
              : computeBiquadCoeffs("lp", 120, 0, 0.7071, fs);
            lpNode = track(ctx.createIIRFilter([c.b0, c.b1, c.b2], [1.0, c.a1, c.a2]));
          } catch (_) { lpNode = null; }
          if (lpNode) { sum.connect(lpNode); lpNode.connect(trim); }
          else sum.connect(trim);
        } else {
          sum.connect(trim);
        }
        const delayNode = track(ctx.createDelay(0.02));
        delayNode.delayTime.value = Math.max(0, params128[72 + s] + (params128[83 + s] || 0)) / fs;
        trim.connect(delayNode);
        const convL = track(ctx.createConvolver());
        const convR = track(ctx.createConvolver());
        convL.normalize = false; convR.normalize = false;
        convL.buffer = hrirBuffers[s * 2];
        convR.buffer = hrirBuffers[s * 2 + 1];
        delayNode.connect(convL); convL.connect(merge, 0, 0);
        delayNode.connect(convR); convR.connect(merge, 0, 1);
        speakers.push({ sum, coeffNodes, trim, delayNode, convL, convR });
      }
      const output = track(ctx.createGain());
      merge.connect(output);
      const applyParam = (param, value, exact, now) => {
        if (exact) { try { param.cancelScheduledValues(now); } catch (_) {} param.setValueAtTime(value, now); }
        else param.setTargetAtTime(value, now, 0.010);
      };
      const stage = {
        backend: "mirror", ctx, input, output, nodes,
        setParams(p) {
          const now = ctx.currentTime;
          const exact = p[81] > 0.5;
          applyParam(preamp.gain, Math.max(0, p[80]), exact, now);
          for (let s = 0; s < 8; s++) {
            const sp = speakers[s];
            for (const cn of sp.coeffNodes) applyParam(cn.gain, p[s * 8 + cn.slot] || 0, exact, now);
            applyParam(sp.trim.gain, Math.max(0, p[64 + s]), exact, now);
            applyParam(sp.delayNode.delayTime, Math.max(0, p[72 + s] + (p[83 + s] || 0)) / fs, exact, now);
          }
        },
        setIr(bufs) {
          const now = ctx.currentTime;
          output.gain.setTargetAtTime(0, now, 0.005);
          setTimeout(() => {
            for (let s = 0; s < 8; s++) {
              speakers[s].convL.buffer = bufs[s * 2];
              speakers[s].convR.buffer = bufs[s * 2 + 1];
            }
            output.gain.setTargetAtTime(1.0, ctx.currentTime, 0.005);
          }, 40);
        },
        dispose() {
          for (const n of nodes) { try { n.disconnect(); } catch (_) {} }
        }
      };
      stage.setParams(params128);
      output.gain.setValueAtTime(1.0, ctx.currentTime);
      return stage;
    }
    function upmix71BuffersFromFloats(ctx, floats, taps) {
      const bufs = [];
      for (let i = 0; i < 16; i++) {
        const b = ctx.createBuffer(1, taps, ctx.sampleRate);
        b.getChannelData(0).set(floats.subarray(i * taps, (i + 1) * taps));
        bufs.push(b);
      }
      return bufs;
    }

    const page = window.__upmix71;
    // The kernels the page calls, straight from its core.
    const core = fetch("vendor/briq-surround/briq-surround-128simd.wasm").then((r) => r.arrayBuffer())
      .then((b) => WebAssembly.instantiate(b, {})).then((m) => m.instance.exports);
    const searchLength = (n, fs) => Math.max(32, Math.min(n, Math.round(0.010 * fs)));
    const put = (ex, a) => { const p = ex.alloc_bytes(a.byteLength); new Float32Array(ex.memory.buffer, p, a.length).set(a); return p; };
    Object.assign(page, {
      signedToAshAzimuth: upmix71SignedToAshAzimuth, measureDirectWindow, measureTailBoundary,
      buildMirrorStage: buildUpmix71MirrorStage, buffersFromFloats: upmix71BuffersFromFloats,
      async buildWasmStage(ctx, floats, params, opts = {}) {
        const large = opts.variant === "512", st = await page.buildStage(ctx, floats, params, large);
        return { ctx, input: st.input, output: st.output, partition: st.partition, variant: String(st.partition), dispose() { st.output.disconnect(); } };
      },
      getStageRenderData: (set) => page.render(set.floats, set.taps, set.rate),
      async blendNeighborPair(main, neigh, w, fs) {
        const ex = await core, n = main[0].length;
        return main.map((m, ear) => {
          const out = ex.alloc_bytes(4 * n);
          if (!ex.blend_neighbor_pair(put(ex, m), put(ex, neigh[ear]), n, searchLength(n, fs), w, out)) throw new Error("blend_neighbor_pair");
          return new Float32Array(ex.memory.buffer, out, n).slice();
        });
      },
      async computeCalibTrims({ floats, taps, rate }) {
        const ex = await core, input = put(ex, floats), peaks = ex.alloc_bytes(64), trims = ex.alloc_bytes(64);
        const median = ex.calib_trims(input, taps, searchLength(taps, rate), peaks, trims);
        if (!isFinite(median)) throw new Error("calib_trims");
        return { peaks: new Float64Array(ex.memory.buffer, peaks, 8).slice(), trims: new Float64Array(ex.memory.buffer, trims, 8).slice(), median };
      },
      setTestBrirSet: (floats, fs) => setUpmix71BrirSetData(floats, fs),
    });
    window.prepUpmix71IrSet = async (floats, taps, from, rate) => {
      if (from !== rate) throw new Error("same rate only");
      return { floats: await page.prepare(floats, taps, rate), taps, rate };
    };
})();
