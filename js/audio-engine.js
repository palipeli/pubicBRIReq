    /**
     * ============================================================================
     * 12. REAL-TIME WEB AUDIO PLAYER & EFFETUNE + 4CH TRUE-STEREO BRIR DSP ENGINE
     * ============================================================================
     */
    const audioEngine = {
      ctx: null,
      mediaSource: null,
      dspInputBus: null,
      dryBypassGain: null,
      dspMasterGain: null,
      outputGainNode: null,
      limiterNode: null,
      meterSplitter: null,
      analyserL: null,
      analyserR: null,
      fftAnalyser: null,
      fftBinsBuf: null,
      meterTimeBufL: null,
      meterTimeBufR: null,
      activeBranch: null,
      activePatch: null,
      engineInfo: null,
      meterTapConnected: false,
      ctxPrefsApplied: null,
      liveBrirWetGain: null,
      liveBrirDryGain: null,
      brirBufferCacheKey: "",
      brirBufferCache: null,
      dspActive: true,
      limiterEnabled: false,
      outputGainDb: 0.0,
      muted: false,
      clipped: false,
      tracks: [],
      activeTrackIdx: -1,
      objectUrl: null,
      trackLoaded: false,
      rebuildTimer: null,
      rebuildSeq: 0,
      meterRafId: null,
      lastFftDrawTs: 0,
      isScrubbing: false
    };

    const audioEl = document.getElementById("dspAudioElement");

    // Meter numeric readouts update in place via a CSS custom property; the
    // visible text is painted by ::after. Rewriting textContent replaced a
    // text node 10x/s, which made the Tailwind CDN MutationObserver rescan the
    // whole document on every update (~70 ms/s on the Live tab).
    function setMeterReadoutText(el, txt) {
      if (!el) return;
      const val = `"${txt}"`;
      if (el.__meterReadout === val) return;
      el.__meterReadout = val;
      el.style.setProperty("--db", val);
    }

    function formatTimeMMSS(sec) {
      if (!isFinite(sec) || sec < 0) return "00:00";
      const total = Math.floor(sec);
      const mins = Math.floor(total / 60);
      const secs = total % 60;
      return `${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
    }

    // FFT tap is only analyzed while the Analyze tab (graph) is visible.
    // Off-tab, disconnect it so the 8192-pt analyser stops consuming the
    // audio render thread; the meter loop re-syncs this on tab changes.
    function syncFftTap() {
      const ae = audioEngine;
      if (!ae.ctx || !ae.fftAnalyser || !ae.outputGainNode) return;
      const want = (window.__uiActiveTab || "analyze") === "analyze";
      if (want && !ae.fftTapConnected) {
        const finalOut = ae.limiterEnabled ? ae.limiterNode : ae.outputGainNode;
        try { finalOut.connect(ae.fftAnalyser); ae.fftTapConnected = true; } catch (_) {}
      } else if (!want && ae.fftTapConnected) {
        try { ae.outputGainNode.disconnect(ae.fftAnalyser); } catch (_) {}
        try { ae.limiterNode.disconnect(ae.fftAnalyser); } catch (_) {}
        ae.fftTapConnected = false;
      }
    }

    // Peak-meter analysers only feed Analyze/Live readouts. On the MUSHRA
    // tab (no meters visible) disconnect them so they cost no render work;
    // the meter loop and tab switches re-sync this (like syncFftTap).
    function syncMeterTap() {
      const ae = audioEngine;
      if (!ae.ctx || !ae.meterSplitter || !ae.analyserL || !ae.analyserR) return;
      const want = (window.__uiActiveTab || "analyze") !== "mushra";
      if (want && !ae.meterTapConnected) {
        try { ae.meterSplitter.connect(ae.analyserL, 0); } catch (_) {}
        try { ae.meterSplitter.connect(ae.analyserR, 1); } catch (_) {}
        ae.meterTapConnected = true;
      } else if (!want && ae.meterTapConnected) {
        try { ae.meterSplitter.disconnect(ae.analyserL); } catch (_) {}
        try { ae.meterSplitter.disconnect(ae.analyserR); } catch (_) {}
        ae.meterTapConnected = false;
      }
    }

    function wireOutputStage() {
      if (!audioEngine.ctx || !audioEngine.outputGainNode) return;
      const ctx = audioEngine.ctx;
      try { audioEngine.outputGainNode.disconnect(); } catch (_) {}
      try { audioEngine.limiterNode.disconnect(); } catch (_) {}
      audioEngine.fftTapConnected = false;

      const finalOut = audioEngine.limiterEnabled ? audioEngine.limiterNode : audioEngine.outputGainNode;
      if (audioEngine.limiterEnabled) {
        audioEngine.outputGainNode.connect(audioEngine.limiterNode);
      }
      finalOut.connect(ctx.destination);
      finalOut.connect(audioEngine.meterSplitter);
      syncFftTap();
    }

    // Live-routing latency prefs (persisted via pubic.settings.v1 controls,
    // written by js/undo-redo.js). Read directly from localStorage because this module
    // loads before js/undo-redo.js. Applied only at the single context creation below;
    // changing them takes effect on reload (the <audio> element is permanently
    // bound to the first context via createMediaElementSource).
    function readLiveCtxPrefs() {
      const dflt = { sampleRate: 48000, latencyHint: "interactive" };
      try {
        const raw = localStorage.getItem("pubic.settings.v1");
        if (!raw) return dflt;
        const controls = JSON.parse(raw)?.controls || {};
        const sr = parseInt(controls.liveCtxSampleRateSelect?.v, 10);
        const lh = String(controls.liveLatencyHintSelect?.v || "");
        return {
          sampleRate: [44100, 48000, 96000].includes(sr) ? sr : dflt.sampleRate,
          latencyHint: ["interactive", "playback", "balanced", "default"].includes(lh) ? lh : dflt.latencyHint
        };
      } catch (_) { return dflt; }
    }

    function ensureAudioContextInitialized() {
      if (audioEngine.ctx) {
        // No blind resume here: live-path resumes go through the js/live-routing.js
        // recovery coordinator (serialized + verified); file-play callers
        // (js/audio-controls.js) resume explicitly on user gesture.
        return audioEngine.ctx;
      }

      const AudioCtx = window.AudioContext || window.webkitAudioContext;
      const ctxPrefs = readLiveCtxPrefs();
      let ctx;
      try {
        ctx = new AudioCtx({ sampleRate: ctxPrefs.sampleRate, latencyHint: ctxPrefs.latencyHint });
      } catch (_) {
        try { ctx = new AudioCtx({ latencyHint: ctxPrefs.latencyHint }); }
        catch (_) { ctx = new AudioCtx(); }
      }
      audioEngine.ctx = ctx;
      audioEngine.ctxPrefsApplied = { sampleRate: ctx.sampleRate, latencyHint: ctxPrefs.latencyHint };

      try {
        audioEngine.mediaSource = ctx.createMediaElementSource(audioEl);
      } catch (_) {
        // Recovery path: the <audio> element is already bound to a previous
        // (now-closed) context and cannot be re-bound. Keep file playback
        // unavailable but allow DSP/live routing to function.
        const dummy = ctx.createGain();
        dummy.gain.value = 0;
        audioEngine.mediaSource = dummy;
        audioEngine.mediaSourceIsDummy = true;
      }
      audioEngine.dspInputBus = ctx.createGain();
      audioEngine.dryBypassGain = ctx.createGain();
      audioEngine.dspMasterGain = ctx.createGain();
      audioEngine.outputGainNode = ctx.createGain();

      audioEngine.limiterNode = ctx.createDynamicsCompressor();
      audioEngine.limiterNode.threshold.value = -0.5;
      audioEngine.limiterNode.knee.value = 0.0;
      audioEngine.limiterNode.ratio.value = 20.0;
      audioEngine.limiterNode.attack.value = 0.001;
      audioEngine.limiterNode.release.value = 0.06;

      audioEngine.meterSplitter = ctx.createChannelSplitter(2);
      audioEngine.analyserL = ctx.createAnalyser();
      audioEngine.analyserR = ctx.createAnalyser();
      audioEngine.analyserL.fftSize = 1024;
      audioEngine.analyserR.fftSize = 1024;
      audioEngine.meterTimeBufL = new Float32Array(audioEngine.analyserL.fftSize);
      audioEngine.meterTimeBufR = new Float32Array(audioEngine.analyserR.fftSize);
      audioEngine.meterSplitter.connect(audioEngine.analyserL, 0);
      audioEngine.meterSplitter.connect(audioEngine.analyserR, 1);
      audioEngine.meterTapConnected = true;

      audioEngine.fftAnalyser = ctx.createAnalyser();
      audioEngine.fftAnalyser.fftSize = 8192;
      audioEngine.fftAnalyser.smoothingTimeConstant = 0.78;
      audioEngine.fftBinsBuf = new Float32Array(audioEngine.fftAnalyser.frequencyBinCount);

      audioEngine.dryBypassGain.gain.value = audioEngine.dspActive ? 0.0 : 1.0;
      audioEngine.dspMasterGain.gain.value = audioEngine.dspActive ? 1.0 : 0.0;
      audioEngine.outputGainNode.gain.value = audioEngine.muted ? 0.0 : Math.pow(10.0, audioEngine.outputGainDb / 20.0);

      audioEngine.mediaSource.connect(audioEngine.dryBypassGain);
      audioEngine.mediaSource.connect(audioEngine.dspInputBus);
      audioEngine.dryBypassGain.connect(audioEngine.outputGainNode);
      audioEngine.dspMasterGain.connect(audioEngine.outputGainNode);

      wireOutputStage();

      document.getElementById("audioCtxRateBadge").textContent = `AudioCtx: ${(ctx.sampleRate / 1000).toFixed(1)} kHz`;
      startAudioMeterLoop();
      rebuildAudioDspChain();
      return ctx;
    }

    // Last-resort wedge recovery: close the wedged context and build a fresh
    // one. Media-element file playback cannot be rebound (browser limitation),
    // so this is only safe when no file playback is active; caller must
    // reattach live stream / sink / playback state after.
    async function recreateAudioEngineContext() {
      const old = audioEngine.ctx;
      try { if (audioEngine.activeBranch?.dispose) audioEngine.activeBranch.dispose(); } catch (_) {}
      if (old) {
        try {
          if (old.state !== "closed") {
            // Bounded: a wedged renderer must not stall recreation forever.
            await Promise.race([old.close(), new Promise((r) => setTimeout(r, 3000))]);
          }
        } catch (_) {}
      }
      audioEngine.ctx = null;
      audioEngine.mediaSource = null;
      audioEngine.dspInputBus = null;
      audioEngine.dryBypassGain = null;
      audioEngine.dspMasterGain = null;
      audioEngine.outputGainNode = null;
      audioEngine.limiterNode = null;
      audioEngine.meterSplitter = null;
      audioEngine.analyserL = null;
      audioEngine.analyserR = null;
      audioEngine.fftAnalyser = null;
      audioEngine.fftBinsBuf = null;
      audioEngine.meterTimeBufL = null;
      audioEngine.meterTimeBufR = null;
      audioEngine.activeBranch = null;
      audioEngine.activePatch = null;
      audioEngine.engineInfo = null;
      audioEngine.meterTapConnected = false;
      audioEngine.fftTapConnected = false;
      audioEngine.ctxPrefsApplied = null;
      audioEngine.brirBufferCacheKey = "";
      audioEngine.brirBufferCache = null;
      audioEngine.brirOverrideCache = null;
      audioEngine.liveBrirWetGain = null;
      audioEngine.liveBrirDryGain = null;
      audioEngine.mediaSourceIsDummy = false;
      // Reset meter loop id so startAudioMeterLoop() can restart it.
      if (audioEngine.meterRafId) {
        try { cancelAnimationFrame(audioEngine.meterRafId); } catch (_) {}
        audioEngine.meterRafId = null;
      }
      return ensureAudioContextInitialized();
    }

    // opts (MUSHRA BRIR-mode overrides): { channels, srcFs, cacheKey, presetObj }.
    // Without opts this is exactly the previous global-BRIR path.
    async function prepareBrirConvolverBuffers(targetFs, targetCtx = null, opts = null) {
      const rawChs = opts?.channels || state.brirRawChannels;
      if (!rawChs) return null;
      if (!opts?.channels && !state.brirLoaded) return null;
      const irStageParams = getEffeTuneIrStageParams(opts?.presetObj || null);
      const prepKey = irStageParams ? `${irStageParams.dc ? 1 : 0}|${irStageParams.co}|${irStageParams.dt}|${irStageParams.tr}` : "default";
      const srcFs = opts?.srcFs || state.sampleRate || 48000;
      const cacheKey = opts?.cacheKey
        || `${state.brirFileName}|${state.sampleRate}|${targetFs}|${state.channelOrder}|${state.brirTimeWindow}|${prepKey}`;
      const fullCacheKey = `${cacheKey}|${targetFs}|${state.channelOrder}|${state.brirTimeWindow}|${prepKey}`;
      if (opts?.channels) {
        if (!audioEngine.brirOverrideCache) audioEngine.brirOverrideCache = new Map();
        const hit = audioEngine.brirOverrideCache.get(fullCacheKey);
        if (hit) return hit;
      } else if (audioEngine.brirBufferCacheKey === fullCacheKey && audioEngine.brirBufferCache) {
        return audioEngine.brirBufferCache;
      }

      const bufCtx = targetCtx || audioEngine.ctx;
      const idxLL = 0;
      const idxLR = state.channelOrder === "LL_LR_RL_RR" ? 1 : 2;
      const idxRL = state.channelOrder === "LL_LR_RL_RR" ? 2 : 1;
      const idxRR = 3;
      const mapIndices = [idxLL, idxLR, idxRL, idxRR];
      // EffeTune prepareIr (upstream): leading-silence slice, energy
      // normalization, optional direct cut / decay shaping / trim — exactly
      // as the reference EffeTune playback prepares the IR asset.
      const preparedChs = prepareBrirEffeTune(mapIndices.map((idx) => rawChs[idx]), srcFs, irStageParams || {}).channels;

      // Effective convolver length (sound-preserving shortening):
      //  - window mode != "full": truncate at the window cutoff instead of
      //    shipping full-length zero tail (applyAuditoryWindow already zeroes
      //    everything past the cutoff, so this is the same render with a
      //    shorter buffer — large convolver CPU saving at 50/20 ms).
      //  - joint -120 dBFS tail trim: cut trailing samples below 2^-20 across
      //    all channels together (preserves inter-channel timing); only when
      //    it saves >10% of length. Dropped material is < -120 dBFS.
      const windowedChs = preparedChs.map((ch) => applyAuditoryWindow(ch, srcFs, state.brirTimeWindow));
      const SILENCE_EPS = Math.pow(2, -20);
      let jointLastAbove = 0;
      for (const ch of windowedChs) {
        for (let i = ch.length - 1; i >= 0; i--) {
          if (Math.abs(ch[i]) > SILENCE_EPS) { if (i + 1 > jointLastAbove) jointLastAbove = i + 1; break; }
        }
      }
      const fullLen = windowedChs[0] ? windowedChs[0].length : 0;
      const windowCut = state.brirTimeWindow === "20ms" ? Math.round(0.020 * srcFs)
        : state.brirTimeWindow === "50ms" ? Math.round(0.050 * srcFs)
        : Infinity;
      let effLen = fullLen;
      if (jointLastAbove > 0 && fullLen > 0) {
        const cand = Math.min(jointLastAbove, windowCut);
        if (cand < fullLen * 0.9 || windowCut < fullLen) effLen = cand;
      }

      const buildMonoBuffer = async (windowed) => {
        const len = windowed.length;
        const srcBuf = bufCtx.createBuffer(1, len, srcFs);
        const chData = srcBuf.getChannelData(0);
        for (let i = 0; i < len; i++) {
          chData[i] = windowed[i];
        }
        if (Math.abs(srcFs - targetFs) < 1) {
          return srcBuf;
        }
        // High-quality OfflineAudioContext resampling when BRIR fs differs from Web Audio fs
        const dstLen = Math.max(1, Math.ceil((len * targetFs) / srcFs));
        const offCtx = new OfflineAudioContext(1, dstLen, targetFs);
        const srcNode = offCtx.createBufferSource();
        srcNode.buffer = srcBuf;
        srcNode.connect(offCtx.destination);
        srcNode.start(0);
        return await offCtx.startRendering();
      };

      const [bufLL, bufLR, bufRL, bufRR] = await Promise.all(
        windowedChs.map((ch) => buildMonoBuffer(effLen < ch.length ? ch.subarray(0, effLen) : ch))
      );
      const res = { LL: bufLL, LR: bufLR, RL: bufRL, RR: bufRR };
      if (opts?.channels) {
        if (!audioEngine.brirOverrideCache) audioEngine.brirOverrideCache = new Map();
        audioEngine.brirOverrideCache.set(fullCacheKey, res);
      } else {
        audioEngine.brirBufferCacheKey = fullCacheKey;
        audioEngine.brirBufferCache = res;
      }
      return res;
    }

    function computeLiveBrirGains(irStage) {
      // Upstream EffeTune kernel mix: dry = DryEnable ? 10^(dl/20) : 0
      // (dl <= -96 also mutes), wet = 10^(dw/20). When an IR Reverb stage is
      // present in the loaded preset these parameters are authoritative;
      // without a stage the internal dwPercent (100) applies.
      if (irStage) {
        const p = irStage.parameters || {};
        const dwDb = typeof p.dw === "number" ? Math.max(-96, Math.min(12, p.dw)) : -15;
        const dlDb = typeof p.dl === "number" ? Math.max(-96, Math.min(12, p.dl)) : 0;
        const dryEnabled = typeof p.de === "boolean" ? p.de : true;
        return {
          dry: !dryEnabled || dlDb <= -96 ? 0.0 : Math.pow(10.0, dlDb / 20.0),
          wet: dwDb <= -96 ? 0.0 : Math.pow(10.0, dwDb / 20.0)
        };
      }
      const wetFrac = Math.max(0, Math.min(1, state.dwPercent / 100.0));
      return { dry: 1.0 - wetFrac, wet: wetFrac };
    }

    function updateLiveBrirWetDry() {
      if (!audioEngine.ctx || (!audioEngine.liveBrirWetGain && !audioEngine.liveBrirDryGain)) return;
      const irStage = state.preset?.pipeline?.find((s) => s.name === "IR Reverb");
      const { dry, wet } = computeLiveBrirGains(irStage);
      const now = audioEngine.ctx.currentTime;
      // Dry-only branches (wet==0) have no wet gain; patch whichever exists.
      // Callers that raise dw from 0 must rebuild to recreate convolvers.
      if (audioEngine.liveBrirDryGain) audioEngine.liveBrirDryGain.gain.setTargetAtTime(dry, now, 0.012);
      if (audioEngine.liveBrirWetGain) audioEngine.liveBrirWetGain.gain.setTargetAtTime(wet, now, 0.012);
    }

    // Clickless patch of a retained branch AudioParam (continuous
    // Clickless patch of a retained branch AudioParam (continuous
    // controls). Returns false when the param is unavailable, so callers
    // can fall back to a state write + throttled rebuild.
    function patchAudioParam(param, linearValue) {
      if (!audioEngine.ctx || !param || !isFinite(linearValue)) return false;
      param.setTargetAtTime(Math.max(0, linearValue), audioEngine.ctx.currentTime, 0.01);
      return true;
    }

    function buildDspBranch(ctx, brirBuffers, presetOverride = null, extraGainDb = 0.0, branchOpts = null) {
      const activePreset = presetOverride || state.preset;
      const fs = ctx.sampleRate;
      const nodes = [];
      const track = (node) => {
        nodes.push(node);
        return node;
      };

      const entryGain = track(ctx.createGain());
      entryGain.gain.value = 1.0;
      let cur = entryGain;

      const summaryParts = [];
      let liveWetGain = null;
      let liveDryGain = null;
      let brirWired = false;
      // Retained AudioParams for clickless live patching (continuous controls patch
      // these directly instead of rebuilding the whole branch). Identity-valued
      // stages (unity volume/blend/balance, zero crossfeed delay) emit no node:
      // they are exact pass-throughs, and raising them from identity goes
      // through a branch rebuild (recalculateAll), as with the dry-only BRIR.
      const patch = {};

      const appendIirBiquad = (target, type, f0, gainDb, q, clampShelfQ = false) => {
        const rawType = (type || "pk").toLowerCase();
        const isNoGain = NON_GAIN_FILTER_TYPES.has(rawType);
        if (!isNoGain && Math.abs(Number(gainDb) || 0) < 1e-5) return target;
        // Upstream EffeTune kernel: shelf Q <= 2.0, Q floor 0.1 (preset PEQs).
        let qEff = Number(q) || 1.0;
        if (clampShelfQ) {
          qEff = Math.max(0.1, qEff);
          if (rawType === "ls" || rawType === "hs") qEff = Math.min(2.0, qEff);
        }
        const c = computeBiquadCoeffs(rawType, f0, isNoGain ? 0.0 : gainDb, qEff, fs);
        try {
          const iir = track(ctx.createIIRFilter([c.b0, c.b1, c.b2], [1.0, c.a1, c.a2]));
          target.connect(iir);
          return iir;
        } catch (_) {
          return target;
        }
      };

      const appendTrueStereoBrir = (inputNode, irStage) => {
        if (!brirBuffers) return inputNode;
        const { dry, wet } = computeLiveBrirGains(irStage);
        // Dry-only chain (wet exactly 0): skip the 4 convolvers entirely —
        // audio-identical, saves the heaviest nodes' CPU + buffers. Raising
        // dw later goes through a branch rebuild (recalculateAll), which
        // restores the convolvers.
        if (wet <= 1e-9) {
          const dryOnlyGain = track(ctx.createGain());
          dryOnlyGain.gain.value = dry;
          const drySumOut = track(ctx.createGain());
          inputNode.connect(dryOnlyGain);
          dryOnlyGain.connect(drySumOut);
          liveDryGain = dryOnlyGain;
          brirWired = true;
          return drySumOut;
        }
        const dryGain = track(ctx.createGain());
        const wetGain = track(ctx.createGain());
        dryGain.gain.value = dry;
        wetGain.gain.value = wet;
        liveDryGain = dryGain;
        liveWetGain = wetGain;

        const split = track(ctx.createChannelSplitter(2));
        const merge = track(ctx.createChannelMerger(2));
        const convLL = track(ctx.createConvolver());
        const convLR = track(ctx.createConvolver());
        const convRL = track(ctx.createConvolver());
        const convRR = track(ctx.createConvolver());

        convLL.normalize = false; convLL.buffer = brirBuffers.LL;
        convLR.normalize = false; convLR.buffer = brirBuffers.LR;
        convRL.normalize = false; convRL.buffer = brirBuffers.RL;
        convRR.normalize = false; convRR.buffer = brirBuffers.RR;

        // L*LL + R*RL -> Left ear (0); L*LR + R*RR -> Right ear (1)
        inputNode.connect(split);
        split.connect(convLL, 0); convLL.connect(merge, 0, 0);
        split.connect(convRL, 1); convRL.connect(merge, 0, 0);
        split.connect(convLR, 0); convLR.connect(merge, 0, 1);
        split.connect(convRR, 1); convRR.connect(merge, 0, 1);

        const sumOut = track(ctx.createGain());
        inputNode.connect(dryGain);
        dryGain.connect(sumOut);
        merge.connect(wetGain);
        // Upstream wet-only Pre Delay (pd, ms, 0..500) on the convolved path.
        const pdMs = irStage?.parameters?.pd;
        if (typeof pdMs === "number" && pdMs > 0) {
          const wetDelay = track(ctx.createDelay(0.55));
          wetDelay.delayTime.value = Math.min(0.5, pdMs / 1000.0);
          wetGain.connect(wetDelay);
          wetDelay.connect(sumOut);
        } else {
          wetGain.connect(sumOut);
        }

        brirWired = true;
        summaryParts.push(`4ch BRIR`);
        return sumOut;
      };

      if (activePreset && Array.isArray(activePreset.pipeline)) {
        let sectionOn = true;
        for (const stage of activePreset.pipeline) {
          if (stage.name === "Section") {
            sectionOn = stage.enabled !== false;
            continue;
          }
          if (!stage.enabled || !sectionOn) continue;
          const p = stage.parameters || {};

          if (stage.name === "Volume") {
            const vl = Number(p.vl) || 0;
            // Identity volume (0 dB): a unity gain is an exact pass-through,
            // so emit no node (sample-identical, cheaper).
            if (Math.abs(vl) > 1e-5) {
              const g = track(ctx.createGain());
              g.gain.value = Math.pow(10.0, vl / 20.0);
              patch.volumeGain = g.gain;
              cur.connect(g);
              cur = g;
              summaryParts.push(`Vol ${vl >= 0 ? "+" : ""}${vl.toFixed(1)}dB`);
            }
          } else if (stage.name === "IR Reverb") {
            cur = appendTrueStereoBrir(cur, stage);
          } else if (stage.name === "Tilt EQ") {
            const sl = Number(p.sl) || 0;
            const pivot = Math.max(1.0, Number(p.f0) || 1000.0);
            if (Math.abs(sl) > 1e-5) {
              const shelfFreqs = [28, 79, 224, 632, 1789, 5060, 14310];
              const shelfGainDb = Math.max(-24, Math.min(24, 1.5 * sl));
              let cascade1kDb = 0.0;
              for (const fc of shelfFreqs) {
                const c = computeFirstOrderShelfCoeffs(fc, shelfGainDb, fs);
                cascade1kDb += evalFirstOrderIirMagDb(c, 1000.0, fs);
                try {
                  const iir = track(ctx.createIIRFilter([c.b0, c.b1], [1.0, c.a1]));
                  cur.connect(iir);
                  cur = iir;
                } catch (_) {}
              }
              const trimDb = Math.max(-36, Math.min(36, sl * Math.log2(1000.0 / pivot) - cascade1kDb));
              const trimG = track(ctx.createGain());
              trimG.gain.value = Math.pow(10.0, trimDb / 20.0);
              cur.connect(trimG);
              cur = trimG;
              summaryParts.push(`Tilt ${sl >= 0 ? "+" : ""}${sl.toFixed(1)}`);
            }
          } else if (stage.name === "Stereo Blend") {
            const s = Math.max(0, Math.min(2, Number(p.stereo ?? 1)));
            // Identity blend (100%): the 0.5/0.5 matrix is an exact
            // pass-through, so emit no splitter/merger/gains.
            if (Math.abs(s - 1.0) > 1e-4) {
              const split = track(ctx.createChannelSplitter(2));
              const merge = track(ctx.createChannelMerger(2));
              const gSame = 0.5 + 0.5 * s;
              const gCross = 0.5 - 0.5 * s;
              const gLL = track(ctx.createGain()); gLL.gain.value = gSame;
              const gRR = track(ctx.createGain()); gRR.gain.value = gSame;
              const gLR = track(ctx.createGain()); gLR.gain.value = gCross;
              const gRL = track(ctx.createGain()); gRL.gain.value = gCross;
              patch.blendSame = [gLL.gain, gRR.gain];
              patch.blendCross = [gLR.gain, gRL.gain];
              cur.connect(split);
              split.connect(gLL, 0); gLL.connect(merge, 0, 0);
              split.connect(gRL, 1); gRL.connect(merge, 0, 0);
              split.connect(gLR, 0); gLR.connect(merge, 0, 1);
              split.connect(gRR, 1); gRR.connect(merge, 0, 1);
              cur = merge;
              summaryParts.push(`Blend ${Math.round(s * 100)}%`);
            }
          } else if (stage.name === "Crossfeed Filter") {
            const xGain = Math.pow(10.0, (p.lv ?? -7.8) / 20.0);
            const delaySec = Math.max(0, Math.min(0.05, (p.dl ?? 0.3) / 1000.0));
            const lf = Math.max(20, Math.min(fs * 0.45, p.lf ?? 634));
            const split = track(ctx.createChannelSplitter(2));
            const merge = track(ctx.createChannelMerger(2));
            const makeCrossPath = () => {
              const lp = track(ctx.createBiquadFilter());
              lp.type = "lowpass";
              lp.frequency.value = lf;
              lp.Q.value = 0.7071;
              const g = track(ctx.createGain());
              g.gain.value = xGain;
              lp.connect(g);
              // Zero delay is an exact pass-through: skip the DelayNode.
              if (delaySec > 0) {
                const dly = track(ctx.createDelay(0.1));
                dly.delayTime.value = delaySec;
                dly.connect(lp);
                return { in: dly, out: g };
              }
              return { in: lp, out: g };
            };
            const xLR = makeCrossPath();
            const xRL = makeCrossPath();
            patch.crossfeedGain = [xLR.out.gain, xRL.out.gain];
            cur.connect(split);
            split.connect(merge, 0, 0);
            split.connect(merge, 1, 1);
            split.connect(xLR.in, 0); xLR.out.connect(merge, 0, 1);
            split.connect(xRL.in, 1); xRL.out.connect(merge, 0, 0);
            cur = merge;
            summaryParts.push(`XFeed`);
          } else if (stage.name === "15Band PEQ" || stage.name === "PEQ") {
            const ch = stage.channel === "L" || stage.channel === "R" ? stage.channel : "BOTH";
            const activeBands = [];
            for (let b = 0; b < 15; b++) {
              if (p[`e${b}`]) {
                activeBands.push({
                  t: p[`t${b}`] || "pk",
                  f: p[`f${b}`] || 1000,
                  g: p[`g${b}`] || 0,
                  q: p[`q${b}`] || 1.0
                });
              }
            }
            const mg = Number(p.mg) || 0;
            if (activeBands.length > 0 || Math.abs(mg) > 1e-5) {
              if (ch === "BOTH") {
                if (Math.abs(mg) > 1e-5) {
                  const mgNode = track(ctx.createGain());
                  mgNode.gain.value = Math.pow(10.0, mg / 20.0);
                  patch.peqMasterGain = mgNode.gain;
                  cur.connect(mgNode);
                  cur = mgNode;
                }
                for (const b of activeBands) {
                  cur = appendIirBiquad(cur, b.t, b.f, b.g, b.q, true);
                }
                summaryParts.push(`PEQ(L+R:${activeBands.length})`);
              } else {
                const split = track(ctx.createChannelSplitter(2));
                const merge = track(ctx.createChannelMerger(2));
                cur.connect(split);
                // Untouched channel passes straight through (was a unity
                // GainNode — exact pass-through, removed for graph leanness).
                let chCur = track(ctx.createGain());
                if (Math.abs(mg) > 1e-5) chCur.gain.value = Math.pow(10.0, mg / 20.0);
                patch.peqMasterGain = chCur.gain;

                if (ch === "L") {
                  split.connect(chCur, 0);
                  split.connect(merge, 1, 1);
                  for (const b of activeBands) chCur = appendIirBiquad(chCur, b.t, b.f, b.g, b.q, true);
                  chCur.connect(merge, 0, 0);
                } else {
                  split.connect(merge, 0, 0);
                  split.connect(chCur, 1);
                  for (const b of activeBands) chCur = appendIirBiquad(chCur, b.t, b.f, b.g, b.q, true);
                  chCur.connect(merge, 0, 1);
                }
                cur = merge;
                summaryParts.push(`PEQ(${ch}:${activeBands.length})`);
              }
            }
          } else if (stage.name === "Stereo Balance") {
            const bl = Math.max(-1, Math.min(1, Number(p.bl) || 0));
            // Centered balance: identity, emit no splitter/gains/merger.
            if (Math.abs(bl) > 1e-5) {
              const split = track(ctx.createChannelSplitter(2));
              const merge = track(ctx.createChannelMerger(2));
              const gL = track(ctx.createGain());
              const gR = track(ctx.createGain());
              gL.gain.value = bl > 0 ? Math.max(1e-6, 1.0 - bl) : 1.0;
              gR.gain.value = bl < 0 ? Math.max(1e-6, 1.0 + bl) : 1.0;
              patch.balanceL = gL.gain;
              patch.balanceR = gR.gain;
              cur.connect(split);
              split.connect(gL, 0); gL.connect(merge, 0, 0);
              split.connect(gR, 1); gR.connect(merge, 0, 1);
              cur = merge;
              summaryParts.push(`Bal ${bl >= 0 ? "+" : ""}${bl.toFixed(2)}`);
            }
          }
        }
      }

      if (!brirWired && brirBuffers) {
        const irStage = activePreset?.pipeline?.find((s) => s.name === "IR Reverb");
        if (!irStage || isPipelineStageEffectivelyEnabled(irStage, activePreset)) {
          cur = appendTrueStereoBrir(cur, irStage);
        }
      }

      // Equalizer APO Overlay Stage (surround mode: applied post-stage in
      // the js/upmix71.js correction chain instead — HpCF position, upstream order)
      if (!branchOpts?.skipApo && state.apoOverlay && state.apoOverlay.enabled) {
        const pre = Number(state.apoOverlay.preampDb) || 0;
        if (Math.abs(pre) > 1e-5) {
          const gPre = track(ctx.createGain());
          gPre.gain.value = Math.pow(10.0, pre / 20.0);
          cur.connect(gPre);
          cur = gPre;
        }
        const activeApo = state.apoOverlay.filters.filter((f) => f.enabled);
        if (activeApo.length > 0) {
          const bothF = activeApo.filter((f) => f.channel !== "L" && f.channel !== "R");
          const leftF = activeApo.filter((f) => f.channel === "L");
          const rightF = activeApo.filter((f) => f.channel === "R");
          for (const f of bothF) cur = appendIirBiquad(cur, f.type, f.f0, f.gainDb, f.q);
          if (leftF.length > 0 || rightF.length > 0) {
            const split = track(ctx.createChannelSplitter(2));
            const merge = track(ctx.createChannelMerger(2));
            cur.connect(split);
            let lCur = track(ctx.createGain());
            let rCur = track(ctx.createGain());
            split.connect(lCur, 0);
            split.connect(rCur, 1);
            for (const f of leftF) lCur = appendIirBiquad(lCur, f.type, f.f0, f.gainDb, f.q);
            for (const f of rightF) rCur = appendIirBiquad(rCur, f.type, f.f0, f.gainDb, f.q);
            lCur.connect(merge, 0, 0);
            rCur.connect(merge, 0, 1);
            cur = merge;
          }
          summaryParts.push(`APO(${activeApo.length})`);
        }
      }

      if (isFinite(extraGainDb) && Math.abs(extraGainDb) > 1e-4) {
        const matchGainNode = track(ctx.createGain());
        matchGainNode.gain.value = Math.pow(10.0, extraGainDb / 20.0);
        cur.connect(matchGainNode);
        cur = matchGainNode;
        summaryParts.push(`LUFS ${extraGainDb >= 0 ? "+" : ""}${extraGainDb.toFixed(2)}dB`);
      }

      const exitFadeGain = track(ctx.createGain());
      exitFadeGain.gain.value = 0.0;
      cur.connect(exitFadeGain);

      patch.liveWetGain = liveWetGain ? liveWetGain.gain : null;
      patch.liveDryGain = liveDryGain ? liveDryGain.gain : null;
      return {
        input: entryGain,
        output: exitFadeGain,
        nodes,
        patch,
        liveWetGain,
        liveDryGain,
        summaryText: summaryParts.length > 0
          ? `Live DSP: ${summaryParts.join(" → ")}`
          : "Live DSP: flat (0.0 dB)"
      };
    }

    async function rebuildAudioDspChain() {
      if (!audioEngine.ctx) return;
      const seq = ++audioEngine.rebuildSeq;
      const ctx = audioEngine.ctx;

      const mushraOverride =
        typeof mushraState !== "undefined" && mushraState.active && mushraState.auditionKey
          ? getMushraAuditionPreset()
          : null;
      const mushraBrirDesc =
        mushraOverride && typeof getMushraAuditionBrir === "function"
          ? getMushraAuditionBrir()
          : null;
      // Virtual Surround (js/upmix71.js): post-stage replaces the BRIR wet path.
      // Upstream E-APO order: pre-stage (commuting stages only) -> upmix ->
      // BRIR sum -> correction (relocated stages + APO overlay, HpCF spot).
      const upmix71On = typeof isUpmix71ActiveForRebuild === "function" && isUpmix71ActiveForRebuild();
      let upmixPreset = null;
      if (upmix71On && typeof splitSurroundPreset === "function") {
        const split = splitSurroundPreset(mushraOverride || state.preset);
        upmixPreset = split.prePreset;
        upmix71PostSpec = {
          stages: split.postStages,
          apo: state.apoOverlay && state.apoOverlay.enabled ? JSON.parse(JSON.stringify(state.apoOverlay)) : null
        };
      } else if (upmix71On && typeof sanitizePresetForUpmix71 === "function") {
        upmixPreset = sanitizePresetForUpmix71(mushraOverride || state.preset);
        upmix71PostSpec = null;
      } else {
        try { upmix71PostSpec = null; } catch (_) {}
      }

      let brirBuffers = null;
      if (!upmix71On && mushraBrirDesc?.channels) {
        // MUSHRA BRIR mode: per-stimulus BRIR, constant preset.
        try {
          brirBuffers = await prepareBrirConvolverBuffers(ctx.sampleRate, null, {
            channels: mushraBrirDesc.channels,
            srcFs: mushraBrirDesc.fs,
            cacheKey: `mushra:${mushraState.stimulusSetId || 0}:${mushraBrirDesc.id}`,
            presetObj: mushraOverride
          });
        } catch (err) {
          console.warn("MUSHRA per-stimulus BRIR buffer build failed:", err);
        }
      } else if (!upmix71On && state.brirLoaded) {
        try {
          brirBuffers = await prepareBrirConvolverBuffers(ctx.sampleRate);
        } catch (err) {
          console.warn("BRIR convolver buffer build failed:", err);
        }
      }
      if (seq !== audioEngine.rebuildSeq) return;
      const mushraMatchDb =
        mushraOverride && typeof getMushraAuditionGainDb === "function"
          ? getMushraAuditionGainDb()
          : 0.0;
      // Realtime engine: briq WASM worklet when available
      // (js/briq-worklet.js, incl. MUSHRA audition); any failure uses the WebAudio branch.
      let nextBranch = null;
      // Param-only fast path: patch the active worklet node in place.
      if (!mushraOverride && !upmix71On && typeof tryPatchWorkletBranch === "function") {
        let patched = false;
        try { patched = await tryPatchWorkletBranch(ctx); } catch (_) { patched = false; }
        if (patched && seq === audioEngine.rebuildSeq) {
          document.getElementById("audioDspChainSummary").textContent = audioEngine.activeBranch.summaryText;
          const liveSummaryEl = document.getElementById("liveDspChainSummary");
          if (liveSummaryEl) liveSummaryEl.textContent = audioEngine.activeBranch.summaryText;
          return;
        }
      }
      if (typeof tryBuildWorkletBranch === "function") {
        const wkSource = (mushraOverride && mushraBrirDesc?.channels)
          ? {
              channels: mushraBrirDesc.channels,
              srcFs: mushraBrirDesc.fs,
              presetObj: mushraOverride,
              cacheId: `mushra:${mushraState.stimulusSetId || 0}:${mushraBrirDesc.id}`
            }
          : null;
        try { nextBranch = await tryBuildWorkletBranch(ctx, mushraOverride || upmixPreset, wkSource, { bypassBrir: upmix71On }); } catch (_) { nextBranch = null; }
        if (seq !== audioEngine.rebuildSeq) {
          if (nextBranch?.workletNode) { try { nextBranch.workletNode.close(); } catch (_) {} }
          return;
        }
      }
      if (!nextBranch) nextBranch = buildDspBranch(ctx, brirBuffers, mushraOverride || upmixPreset, mushraMatchDb, upmix71On ? { skipApo: true } : null);
      audioEngine.dspInputBus.connect(nextBranch.input);
      nextBranch.output.connect(audioEngine.dspMasterGain);

      const now = ctx.currentTime;
      const fadeSec = 0.025;
      nextBranch.output.gain.setValueAtTime(0.0, now);
      nextBranch.output.gain.linearRampToValueAtTime(1.0, now + fadeSec);

      const prevBranch = audioEngine.activeBranch;
      if (prevBranch) {
        try {
          prevBranch.output.gain.cancelScheduledValues(now);
          prevBranch.output.gain.setValueAtTime(prevBranch.output.gain.value, now);
          prevBranch.output.gain.linearRampToValueAtTime(0.0, now + fadeSec);
        } catch (_) {}
        setTimeout(() => {
          try { audioEngine.dspInputBus.disconnect(prevBranch.input); } catch (_) {}
          for (const n of prevBranch.nodes) {
            try { n.disconnect(); } catch (_) {}
          }
          if (prevBranch.workletNode) { try { prevBranch.workletNode.close(); } catch (_) {} }
        }, 60);
      }

      audioEngine.activeBranch = nextBranch;
      audioEngine.activePatch = nextBranch.patch || null;
      audioEngine.liveBrirWetGain = nextBranch.liveWetGain;
      audioEngine.liveBrirDryGain = nextBranch.liveDryGain;
      document.getElementById("audioDspChainSummary").textContent = nextBranch.summaryText;
      const liveSummaryEl = document.getElementById("liveDspChainSummary");
      if (liveSummaryEl) liveSummaryEl.textContent = nextBranch.summaryText;
      // Virtual-7.1 post-stage wiring (js/upmix71.js; no-op when inactive).
      if (typeof syncUpmix71Wiring === "function") {
        try { syncUpmix71Wiring(); } catch (_) {}
      }
      // Restored enabled=true after refresh: syncUpmix71Wiring alone is a
      // no-op until a stage exists — build + wire it (guarded, async).
      if (typeof ensureUpmix71StageAndWire === "function") {
        try { ensureUpmix71StageAndWire(); } catch (_) {}
      }
    }

    function scheduleAudioDspUpdate() {
      if (!audioEngine.ctx) return;
      if (audioEngine.rebuildTimer) clearTimeout(audioEngine.rebuildTimer);
      audioEngine.rebuildTimer = setTimeout(() => {
        audioEngine.rebuildTimer = null;
        rebuildAudioDspChain();
      }, 45);
    }

    function startAudioMeterLoop() {
      if (audioEngine.meterRafId) return;
      const barL = document.getElementById("meterBarL");
      const barR = document.getElementById("meterBarR");
      const dbL = document.getElementById("meterDbL");
      const dbR = document.getElementById("meterDbR");
      const clipLed = document.getElementById("audioClipLed");
      // Live-tab duplicates of the same readouts (player is Analyze-only).
      const liveBarL = document.getElementById("liveMeterBarL");
      const liveBarR = document.getElementById("liveMeterBarR");
      const liveDbL = document.getElementById("liveMeterDbL");
      const liveDbR = document.getElementById("liveMeterDbR");
      const liveClipLed = document.getElementById("liveClipLed");

      let meterWasPlaying = false;
      const tick = (ts) => {
        audioEngine.meterRafId = requestAnimationFrame(tick);
        if (!audioEngine.ctx || !audioEngine.analyserL) return;
        // Meter cadence from Live power settings (js/live-routing.js sets
        // window.__liveMeterFps; power saver caps it at 10). Default 30 fps
        // is plenty for peak readouts and halves the always-on rAF cost.
        const meterGap = window.__liveMeterFps ? 1000 / window.__liveMeterFps : 33;
        if (ts - (audioEngine.lastMeterTs || 0) < meterGap) return;
        audioEngine.lastMeterTs = ts;

        const isPlaying = (typeof isLiveInputActive === "function" && isLiveInputActive())
          || (!audioEl.paused && !audioEl.ended && audioEngine.trackLoaded);

        // 1. Stereo Peak dBFS Meter — skipped entirely while idle (one final
        //    pass on the playing->stopped transition writes the rest state).
        if (isPlaying || meterWasPlaying) {
        meterWasPlaying = isPlaying;
        audioEngine.analyserL.getFloatTimeDomainData(audioEngine.meterTimeBufL);
        audioEngine.analyserR.getFloatTimeDomainData(audioEngine.meterTimeBufR);
        let peakL = 0, peakR = 0;
        for (let i = 0; i < audioEngine.meterTimeBufL.length; i++) {
          const al = Math.abs(audioEngine.meterTimeBufL[i]);
          const ar = Math.abs(audioEngine.meterTimeBufR[i]);
          if (al > peakL) peakL = al;
          if (ar > peakR) peakR = ar;
        }
        const dbfsL = peakL > 1e-6 ? 20.0 * Math.log10(peakL) : -96.0;
        const dbfsR = peakR > 1e-6 ? 20.0 * Math.log10(peakR) : -96.0;
        const pctL = Math.max(0, Math.min(100, ((dbfsL + 60) / 60) * 100));
        const pctR = Math.max(0, Math.min(100, ((dbfsR + 60) / 60) * 100));

        // Tab-aware writes: only the visible tab's readouts are updated
        // (transform scaleX = compositor-only, no layout). Clip LED below
        // is event-rare and still written for both.
        const meterTab = window.__uiActiveTab || "analyze";
        // Bars (compositor-only transforms) update every meter tick; the
        // numeric readouts write at ~10 fps — text mutations feed the
        // Tailwind observer/layout, the dominant steady-state main cost.
        const writeMeterText = ts - (audioEngine.lastMeterTextTs || 0) >= 100;
        if (writeMeterText) audioEngine.lastMeterTextTs = ts;
        if (meterTab === "analyze") {
          barL.style.transform = `scaleX(${pctL / 100})`;
          barR.style.transform = `scaleX(${pctR / 100})`;
          if (writeMeterText) {
            setMeterReadoutText(dbL, dbfsL <= -90 ? "-∞" : dbfsL.toFixed(1));
            setMeterReadoutText(dbR, dbfsR <= -90 ? "-∞" : dbfsR.toFixed(1));
          }
        } else if (meterTab === "live") {
          if (liveBarL) liveBarL.style.transform = `scaleX(${pctL / 100})`;
          if (liveBarR) liveBarR.style.transform = `scaleX(${pctR / 100})`;
          if (writeMeterText) {
            setMeterReadoutText(liveDbL, dbfsL <= -90 ? "-∞" : dbfsL.toFixed(1));
            setMeterReadoutText(liveDbR, dbfsR <= -90 ? "-∞" : dbfsR.toFixed(1));
          }
        }

        if ((peakL >= 0.99 || peakR >= 0.99) && !audioEngine.clipped) {
          audioEngine.clipped = true;
          clipLed.className = "lg-pill px-2.5 py-1 text-[10px] font-mono font-bold bg-rose-500/40 border-rose-300/60 text-rose-100 shrink-0 transition";
          if (liveClipLed) liveClipLed.className = "lg-pill px-2.5 py-1 text-[10px] font-mono font-bold bg-rose-500/40 border-rose-300/60 text-rose-100 shrink-0 transition cursor-pointer";
        }
        }

        syncFftTap();
        syncMeterTap();

        // 2. Faint Real-Time Post-DSP Playback FFT Spectrum (throttled to ~20 fps).
        // Gated on the Analyze tab being visible: a full graph redraw at
        // 30 fps is the dominant tab CPU while the Live/MUSHRA tab is shown.
        // Meters above keep running; returning to Analyze redraws via js/ui-tabs.js.
        if (state.visibleCurves.liveFft && ts - audioEngine.lastFftDrawTs >= 50
          && (window.__uiActiveTab || "analyze") === "analyze") {
          audioEngine.lastFftDrawTs = ts;
          if (isPlaying) {
            audioEngine.fftAnalyser.getFloatFrequencyData(audioEngine.fftBinsBuf);
            const bins = audioEngine.fftBinsBuf;
            const nBins = bins.length;
            const binHz = audioEngine.ctx.sampleRate / audioEngine.fftAnalyser.fftSize;
            for (let i = 0; i < GRID_SIZE; i++) {
              const exactBin = freqGrid[i] / binHz;
              const b0 = Math.max(0, Math.min(nBins - 1, Math.floor(exactBin)));
              const b1 = Math.min(nBins - 1, b0 + 1);
              const frac = exactBin - b0;
              const val = bins[b0] * (1 - frac) + bins[b1] * frac;
              state.liveFftGrid[i] = isFinite(val) ? val : -120.0;
            }
            state.liveFftActive = true;
            renderCanvas();
          } else if (state.liveFftActive) {
            let maxVal = -120;
            for (let i = 0; i < GRID_SIZE; i++) {
              state.liveFftGrid[i] = Math.max(-120, state.liveFftGrid[i] - 4.5);
              if (state.liveFftGrid[i] > maxVal) maxVal = state.liveFftGrid[i];
            }
            if (maxVal <= -96) state.liveFftActive = false;
            renderCanvas();
          }
        }

        // Sleep: nothing is feeding meters/FFT, so stop the rAF chain
        // entirely instead of waking at display rate forever. Wake points:
        // audioEl play (js/audio-controls.js) and live-input start (js/live-routing.js).
        if (!isPlaying && !meterWasPlaying && !state.liveFftActive) {
          cancelAnimationFrame(audioEngine.meterRafId);
          audioEngine.meterRafId = null;
        }
      };

      audioEngine.meterRafId = requestAnimationFrame(tick);
    }

    function wakeAudioMeterLoop() {
      if (audioEngine.ctx && !audioEngine.meterRafId) startAudioMeterLoop();
    }

