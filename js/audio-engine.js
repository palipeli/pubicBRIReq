    /**
     * ============================================================================
     * 12. REAL-TIME WEB AUDIO PLAYER & EFFETUNE + 4CH TRUE-STEREO BRIR DSP ENGINE
     * ============================================================================
     */
    const audioEngine = {
      ctx: null,
      mediaSource: null,
      dspInputBus: null,
      // Files and live input each enter through their own bus, so that briq-surround
      // can take one and leave the other on the BRIR. Sound that is binaural already
      // (briq-surround, spatial player) goes through binauralBus: the same chain,
      // without its BRIR (syncBinauralChain).
      fileInputBus: null,
      liveInputBus: null,
      binauralBus: null,
      binauralBranch: null,
      binauralSeq: 0,
      dryBypassGain: null,
      dspMasterGain: null,
      outputGainNode: null,
      limiterNode: null,
      meterSplitter: null,
      analyserL: null,
      analyserR: null,
      fftAnalyser: null,
      fftBinsBuf: null,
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
      isScrubbing: false
    };

    const audioEl = document.getElementById("dspAudioElement");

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
      const want = (window.__uiActiveTab || "analyze") === "analyze"
        && !document.hidden
        && !!(typeof state !== "undefined" && state.visibleCurves && state.visibleCurves.liveFft);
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
      // Paused/idle: no meter loop is running, so keep the peak analysers
      // disconnected instead of capturing every quantum for nobody. The
      // meter loop's first tick after play/live-start re-syncs this before
      // reading (passive tap: audio path itself is unaffected).
      const playingNow = (typeof isLiveInputActive === "function" && isLiveInputActive())
        || window.__spatialPlaying
        || (typeof audioEl !== "undefined" && !audioEl.paused && !audioEl.ended && ae.trackLoaded);
      const want = (window.__uiActiveTab || "analyze") !== "mushra" && playingNow && !document.hidden;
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
        if (typeof appLiveCtxPrefs === "function") {
          const rustPrefs = appLiveCtxPrefs(localStorage.getItem("pubic.settings.v1"));
          if (rustPrefs) return rustPrefs;
        }
      } catch (_) {}
      return dflt;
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
      // The audio thread wakes once per quantum and once per device buffer, which
      // costs more than the DSP. The BRIR convolver runs in step with the quantum
      // and adds no latency of its own, so both can be 512 frames and the sound
      // still comes sooner than with 256 and a convolver block of 1024: 40 instead
      // of 45 ms from microphone to output (tests/live-latency.py). A shorter
      // "IR latency" (Live tab, or the preset's) keeps them short.
      const quantumSupported = (() => {
        try { return !!(window.BaseAudioContext && "renderQuantumSize" in window.BaseAudioContext.prototype); }
        catch (_) { return false; }
      })();
      const hintOpts = { latencyHint: ctxPrefs.latencyHint };
      if (quantumSupported) {
        const { sampleRate, latencyHint } = ctxPrefs;
        const short = Math.max(256, Math.min(512, wantedIrLatency()));
        const [quantum, device] = { balanced: [1024, 512], playback: [1024, 1024] }[latencyHint] ?? [short, short];
        const scale = sampleRate > 48000 ? 2 : 1;
        hintOpts.renderSizeHint = quantum * scale;
        // In seconds: Chrome's own sizes for the names do not match the quantum.
        if (latencyHint !== "default") hintOpts.latencyHint = device * scale / sampleRate;
      }
      let ctx;
      try {
        ctx = new AudioCtx({ sampleRate: ctxPrefs.sampleRate, ...hintOpts });
      } catch (_) {
        try { ctx = new AudioCtx({ ...hintOpts }); }
        catch (_) { ctx = new AudioCtx(); }
      }
      audioEngine.ctx = ctx;
      audioEngine.ctxPrefsApplied = {
        sampleRate: ctx.sampleRate,
        latencyHint: ctxPrefs.latencyHint,
        renderQuantumSize: typeof ctx.renderQuantumSize === "number" ? ctx.renderQuantumSize : null
      };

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
      audioEngine.fileInputBus = ctx.createGain();
      audioEngine.liveInputBus = ctx.createGain();
      audioEngine.binauralBus = ctx.createGain();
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
      audioEngine.meterSplitter.connect(audioEngine.analyserL, 0);
      audioEngine.meterSplitter.connect(audioEngine.analyserR, 1);
      audioEngine.meterTapConnected = true;

      audioEngine.fftAnalyser = ctx.createAnalyser();
      audioEngine.fftAnalyser.fftSize = 8192;

      audioEngine.dryBypassGain.gain.value = audioEngine.dspActive ? 0.0 : 1.0;
      audioEngine.dspMasterGain.gain.value = audioEngine.dspActive ? 1.0 : 0.0;
      audioEngine.outputGainNode.gain.value = audioEngine.muted ? 0.0 : Math.pow(10.0, audioEngine.outputGainDb / 20.0);

      audioEngine.mediaSource.connect(audioEngine.fileInputBus);
      for (const bus of [audioEngine.fileInputBus, audioEngine.liveInputBus]) {
        bus.connect(audioEngine.dryBypassGain);
        bus.connect(audioEngine.dspInputBus);
      }
      audioEngine.binauralBus.connect(audioEngine.dryBypassGain);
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
      try { audioEngine.binauralBranch?.dispose(); } catch (_) {}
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
      audioEngine.fileInputBus = audioEngine.liveInputBus = audioEngine.binauralBus = null;
      audioEngine.binauralBranch = null;
      audioEngine.binauralSeq++;
      audioEngine.dryBypassGain = null;
      audioEngine.dspMasterGain = null;
      audioEngine.outputGainNode = null;
      audioEngine.limiterNode = null;
      audioEngine.meterSplitter = null;
      audioEngine.analyserL = null;
      audioEngine.analyserR = null;
      audioEngine.fftAnalyser = null;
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
        try { clearTimeout(audioEngine.meterRafId); } catch (_) {}
        audioEngine.meterRafId = null;
      }
      return ensureAudioContextInitialized();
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

    // Crossfade from one branch to the next (either may be missing).
    function swapDspBranch(bus, prev, next) {
      const now = audioEngine.ctx.currentTime;
      const fadeSec = 0.025;
      if (next) {
        bus.connect(next.input);
        next.output.connect(audioEngine.dspMasterGain);
        next.output.gain.setValueAtTime(0.0, now);
        next.output.gain.linearRampToValueAtTime(1.0, now + fadeSec);
      }
      if (!prev) return;
      try {
        prev.output.gain.cancelScheduledValues(now);
        prev.output.gain.setValueAtTime(prev.output.gain.value, now);
        prev.output.gain.linearRampToValueAtTime(0.0, now + fadeSec);
      } catch (_) {}
      setTimeout(() => {
        try { bus.disconnect(prev.input); } catch (_) {}
        for (const n of prev.nodes) {
          try { n.disconnect(); } catch (_) {}
        }
        if (prev.workletNode) { try { prev.workletNode.close(); } catch (_) {} }
      }, 60);
    }

    // The chain behind binauralBus exists only while something feeds the bus.
    async function syncBinauralChain() {
      const ctx = audioEngine.ctx;
      if (!ctx) return;
      const seq = ++audioEngine.binauralSeq;
      const prev = audioEngine.binauralBranch;
      let next = null;
      if (window.__spatialPlaying || (typeof isUpmix71Wired === "function" && isUpmix71Wired())) {
        try {
          if (prev && await tryPatchWorkletBranch(ctx, prev, false)) return;
          next = await tryBuildWorkletBranch(ctx, null, null, { bypassBrir: true });
        } catch (err) {
          showToast(`Effects for spatial/surround sound unavailable: ${err?.message || err}`, "error", "dspErrorToast");
          return;
        }
      }
      if (seq !== audioEngine.binauralSeq) { next?.dispose(); return; }
      audioEngine.binauralBranch = next;
      swapDspBranch(audioEngine.binauralBus, prev, next);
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
      if (seq !== audioEngine.rebuildSeq) return;
      const mushraMatchDb =
        mushraOverride && typeof getMushraAuditionGainDb === "function"
          ? getMushraAuditionGainDb()
          : 0.0;
      // Realtime engine: briq WASM worklet, mandatory (owner decision
      // 2026-12-24; the WebAudio mirror branch was deleted). On build
      // failure the previous branch keeps playing untouched (no cut)
      // and the error is surfaced via a toast and engineInfo.
      let nextBranch = null;
      // Param-only fast path: patch the active worklet node in place.
      if (!mushraOverride && typeof tryPatchWorkletBranch === "function") {
        let patched = false;
        try { patched = await tryPatchWorkletBranch(ctx); } catch (_) { patched = false; }
        if (patched && seq === audioEngine.rebuildSeq) {
          document.getElementById("audioDspChainSummary").textContent = audioEngine.activeBranch.summaryText;
          const liveSummaryEl = document.getElementById("liveDspChainSummary");
          if (liveSummaryEl) liveSummaryEl.textContent = audioEngine.activeBranch.summaryText;
          if (typeof syncUpmix71Wiring === "function") syncUpmix71Wiring();
          await syncBinauralChain();
          return;
        }
      }
      const wkSource = (mushraOverride && mushraBrirDesc?.channels)
        ? {
            channels: mushraBrirDesc.channels,
            srcFs: mushraBrirDesc.fs,
            presetObj: mushraOverride,
            cacheId: `mushra:${mushraState.stimulusSetId || 0}:${mushraBrirDesc.id}`
          }
        : null;
      try {
        nextBranch = await tryBuildWorkletBranch(ctx, mushraOverride, wkSource, { matchGainDb: mushraMatchDb });
      } catch (err) {
        if (seq !== audioEngine.rebuildSeq) return;
        const reason = String(err?.message || err).slice(0, 120);
        audioEngine.engineInfo = { kind: "error", version: "briq 1.0.0", reason };
        const msg = `DSP error (briq): ${reason}${audioEngine.activeBranch ? " — previous chain kept" : ""}`;
        console.warn(msg);
        showToast(msg, "error", "dspErrorToast");
        for (const id of ["audioDspChainSummary", "liveDspChainSummary"]) {
          const el = document.getElementById(id);
          if (el) el.textContent = msg;
        }
        return;
      }
      if (seq !== audioEngine.rebuildSeq) {
        if (nextBranch?.workletNode) { try { nextBranch.workletNode.close(); } catch (_) {} }
        return;
      }
      swapDspBranch(audioEngine.dspInputBus, audioEngine.activeBranch, nextBranch);

      audioEngine.activeBranch = nextBranch;
      audioEngine.activePatch = nextBranch.patch || null;
      audioEngine.liveBrirWetGain = nextBranch.liveWetGain;
      audioEngine.liveBrirDryGain = nextBranch.liveDryGain;
      document.getElementById("audioDspChainSummary").textContent = nextBranch.summaryText;
      const liveSummaryEl = document.getElementById("liveDspChainSummary");
      if (liveSummaryEl) liveSummaryEl.textContent = nextBranch.summaryText;
      // Virtual-7.1 post-stage wiring (js/briq-surround.js; no-op when inactive).
      if (typeof syncUpmix71Wiring === "function") {
        try { syncUpmix71Wiring(); } catch (_) {}
      }
      // Restored enabled=true after refresh: syncUpmix71Wiring alone is a
      // no-op until a stage exists — build + wire it (guarded, async).
      if (typeof ensureUpmix71StageAndWire === "function") {
        try { ensureUpmix71StageAndWire(); } catch (_) {}
      }
      await syncBinauralChain();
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
      const clipLed = document.getElementById("audioClipLed");
      const liveClipLed = document.getElementById("liveClipLed");

      let meterWasPlaying = false;
      let spectrumShown = false;
      let lastTickTs = 0;
      // Silence-adaptive cadence: while playing but below -90 dBFS for
      // >2 s (or while the document is hidden) the chain drops to 10 fps
      // instead of the configured meter rate — nobody can see 30 fps
      // meters on silence or on a background tab.
      let lastAudibleTs = performance.now();
      // Timeout chain at the meter cadence instead of a display-rate rAF
      // loop gate-checking timestamps (120 Hz screens woke it 4x/step).
      // Meter cadence from Live power settings (js/live-routing.js sets
      // window.__liveMeterFps; power saver caps it at 5). Default 10 fps.
      const tick = () => {
        const ts = performance.now();
        if (!audioEngine.ctx || !audioEngine.analyserL) { audioEngine.meterRafId = null; return; }
        const meterGap = window.__liveMeterFps ? 1000 / window.__liveMeterFps : 100;
        audioEngine.lastMeterTs = ts;

        const isPlaying = (typeof isLiveInputActive === "function" && isLiveInputActive()) || !!window.__spatialPlaying
          || (!audioEl.paused && !audioEl.ended && audioEngine.trackLoaded);
        const meterTab = window.__uiActiveTab || "analyze";
        // All readouts and the Live icon change in the same frame, five
        // times a second.
        const repaint = ts - (audioEngine.lastMeterTextTs || 0) >= 190 || !isPlaying;
        if (repaint) audioEngine.lastMeterTextTs = ts;

        // Re-sync analyser taps BEFORE reading them: on the first tick
        // after play/live-start this connects the meter tap (paused-gated),
        // and with the FFT curve hidden it keeps the FFT tap disconnected.
        syncFftTap();
        syncMeterTap();

        // 1. Stereo Peak dBFS Meter — skipped entirely while idle (one final
        //    pass on the playing->stopped transition writes the rest state)
        //    and while hidden (taps are disconnected then; reads resume on
        //    the first visible tick, incl. the pending rest-state pass).
        if ((isPlaying || meterWasPlaying) && !document.hidden) {
        meterWasPlaying = isPlaying;
        // Peaks and player-bar meters in Rust (ui-core meters.rs): a loop over
        // the samples here made V8 optimize and drop this function forever.
        // The meters show on every tab except the blind test.
        const peak = typeof drawPlayerMeters === "function"
          ? drawPlayerMeters(audioEngine.analyserL, audioEngine.analyserR, meterTab !== "mushra", repaint) : 0;
        if (peak > 3.2e-5) lastAudibleTs = ts;
        if (peak >= 0.99 && !audioEngine.clipped) {
          audioEngine.clipped = true;
          clipLed.className = "lg-pill px-2.5 py-1 text-[10px] font-mono font-bold bg-rose-500/40 border-rose-300/60 text-rose-100 shrink-0 transition";
          if (liveClipLed) liveClipLed.className = "lg-pill px-2.5 py-1 text-[10px] font-mono font-bold bg-rose-500/40 border-rose-300/60 text-rose-100 shrink-0 transition cursor-pointer";
        }
        }

        // Live-input readout shares this timer chain (js/live-routing.js):
        // one wake-up per meter frame instead of a second parallel chain.
        if (typeof window.__liveInputMeterTick === "function") window.__liveInputMeterTick(ts, repaint);
        if (isPlaying) detectAndRecoverWedge(ts);
        if (window.__spatialPlaying) spatialTick();

        // 2. Playback spectrum (graph only), drawn by ui-core spectrum.rs in
        // the same page redraw as the meters. It fades out after playback.
        const showSpectrum = audioEngine.fftTapConnected || (!isPlaying && spectrumShown);
        spectrumShown = typeof drawPlaybackSpectrum === "function"
          && drawPlaybackSpectrum(showSpectrum ? audioEngine.fftAnalyser : null, isPlaying, Math.min(200, ts - lastTickTs));
        lastTickTs = ts;

        // Sleep: nothing is feeding the meters, so stop the timeout chain
        // entirely instead of waking forever. Wake points:
        // audioEl play (js/audio-controls.js) and live-input start (js/live-routing.js).
        if (!isPlaying && !meterWasPlaying && !spectrumShown) {
          audioEngine.meterRafId = null;
        } else {
          const silentLong = isPlaying && ts - lastAudibleTs > 2000;
          const rustGap = (typeof appMeterGapMs === "function")
            ? appMeterGapMs(window.__liveMeterFps || 0, document.hidden || !document.hasFocus(), silentLong) : null;
          const gap = rustGap !== null ? rustGap : meterGap;
          audioEngine.meterRafId = setTimeout(tick, gap);
        }
      };

      audioEngine.meterRafId = setTimeout(tick, 0);
    }

    function wakeAudioMeterLoop() {
      if (audioEngine.ctx && !audioEngine.meterRafId) startAudioMeterLoop();
    }

