    /**
     * ============================================================================
     * 6. FRACTIONAL-OCTAVE ACOUSTIC SMOOTHING & FULL CHAIN CALCULATION ENGINE
     * ============================================================================
     */
    // JS analyzer math deleted (R7 finale): ash-core analyze_chain is
    // the primary path (see recalculateAll below); octave smoothing and
    // biquad grids live in ash-core kernels.
    // Boot stub for the Rust graph renderer (ui-core graph_render.rs
    // registers window.renderCanvas on init and flushes __graphDirty).
    if (typeof window.renderCanvas !== "function") {
      window.__graphDirty = true;
      window.renderCanvas = () => { window.__graphDirty = true; };
    }

    const INV_LN10 = 1.0 / Math.LN10;
    const fastLog10 = (x) => Math.log(x) * INV_LN10;

    function accumulateBiquadDbGridFreqs(c, freqs, fs, targets) {
      for (const t of targets) {
        if (typeof evalBiquadGridDbFreqsWasm === "function" && evalBiquadGridDbFreqsWasm(c, freqs, fs, t, true)) continue;
        throw new Error("ash-core unavailable (biquad grid evaluation)");
      }
    }

    function isPipelineStageEffectivelyEnabled(targetStage, presetObj = null) {
      const pr = presetObj || state.preset;
      if (!pr?.pipeline || !targetStage) return true;
      let sectionOn = true;
      for (const s of pr.pipeline) {
        if (s.name === "Section") {
          sectionOn = s.enabled !== false;
          continue;
        }
        if (s === targetStage) {
          return !!s.enabled && sectionOn;
        }
      }
      return !!targetStage.enabled;
    }

    // Whether a curve has anything to show with what is loaded now.
    function isCurveAvailable(key) {
      const hasApo = state.apoOverlay.filters.length > 0 || Math.abs(state.apoOverlay.preampDb) > 1e-4;
      switch (key) {
        case "baseIem": return state.iemLoaded;
        case "netEqCurve": return hasApo || Boolean(state.preset);
        case "preEqChain": return hasApo;
        case "brirPaths": return state.brirLoaded;
        case "surroundDf": return Boolean(state.computed?.surroundDf);
        default: return true;
      }
    }

    function syncGraphLegend() {
      for (const btn of document.querySelectorAll(".legend-toggle")) {
        btn.classList.toggle("hidden", !isCurveAvailable(btn.dataset.curve));
      }
    }

    // Shared DOM finish for recalculateAll (JS math path and the Rust
    // analyze_chain primary path below): badges/summaries/render/schedule.
    function evalBand1kDbTop(arr, domain) {
      if (!arr) return 0.0;
      let sum = 0.0;
      let cnt = 0;
      for (let i = 0; i < GRID_SIZE; i++) {
        if (freqGrid[i] >= 891.0 && freqGrid[i] <= 1122.0) {
          sum += domain === "power" ? Math.pow(10.0, arr[i] * 0.1) : arr[i];
          cnt++;
        }
      }
      if (cnt === 0) return 0.0;
      return domain === "power" ? 10.0 * fastLog10(Math.max(1e-30, sum / cnt)) : sum / cnt;
    }

    function finishRecalculateAll(meta, opts) {
      const { leftFilterCount, rightFilterCount, hasBalance, balanceVal, targetRmseDb, targetMatchPct, netDspL, netDspR } = meta;
      const isChainEmpty =
        !state.iemLoaded &&
        !state.brirLoaded &&
        leftFilterCount === 0 &&
        rightFilterCount === 0 &&
        (!state.preset || state.preset.pipeline.every((s) => !s.enabled || s.name === "Section"));

      document.getElementById("emptyCanvasHint").classList.toggle("hidden", !isChainEmpty);
      const surroundAggOn = state.upmix71?.enabled && typeof computeUpmix71AggregateSpectra === "function"
        && (() => { try { return !!computeUpmix71AggregateSpectra(); } catch (_) { return false; } })();
      document.getElementById("complianceBadge").textContent = (isChainEmpty
        ? `Target RMSE: ${targetRmseDb.toFixed(2)} dB (flat)`
        : `Target RMSE: ${targetRmseDb.toFixed(2)} dB (±1.5dB: ${targetMatchPct.toFixed(1)}%)`)
        + (state.upmix71?.enabled ? (surroundAggOn ? " · Virtual Surround DF" : " · Virtual Surround (HRIR)") : "");

      const net1kL = evalBand1kDbTop(netDspL, "logdb");
      const net1kR = evalBand1kDbTop(netDspR, "logdb");
      document.getElementById("leftEqSummaryText").textContent =
        `LEFT (L): ${leftFilterCount} filter${leftFilterCount === 1 ? "" : "s"} | ${net1kL >= 0 ? "+" : ""}${net1kL.toFixed(2)} dB @ 1k`;
      document.getElementById("rightEqSummaryText").textContent =
        `RIGHT (R): ${rightFilterCount} filter${rightFilterCount === 1 ? "" : "s"} | ${net1kR >= 0 ? "+" : ""}${net1kR.toFixed(2)} dB @ 1k`;

      document.getElementById("leftEqDot").className =
        leftFilterCount > 0 ? "w-2 h-2 rounded-full bg-cyan-400" : "w-2 h-2 rounded-full bg-slate-600";
      document.getElementById("rightEqDot").className =
        rightFilterCount > 0 ? "w-2 h-2 rounded-full bg-orange-400" : "w-2 h-2 rounded-full bg-slate-600";

      const symBadge = document.getElementById("symmetryStatusBadge");
      let maxDiff = 0;
      for (let i = 0; i < GRID_SIZE; i++) {
        maxDiff = Math.max(maxDiff, Math.abs(netDspL[i] - netDspR[i]));
      }
      if (leftFilterCount === 0 && rightFilterCount === 0 && !hasBalance) {
        symBadge.textContent = "No Active EQ Filters";
        symBadge.className = "lg-pill inline-flex items-center gap-1.5 px-3 py-1 font-mono text-[11px] text-slate-200";
      } else if (maxDiff < 0.05) {
        symBadge.textContent = "Matched Stereo EQ (L+R Linked)";
        symBadge.className = "lg-pill inline-flex items-center gap-1.5 px-3 py-1 font-mono text-[11px] bg-emerald-400/[0.18] border-emerald-300/40 text-emerald-100";
      } else {
        symBadge.textContent = `Asymmetric L/R EQ Active (Δmax ${maxDiff.toFixed(2)} dB)`;
        symBadge.className = "lg-pill inline-flex items-center gap-1.5 px-3 py-1 font-mono text-[11px] bg-amber-400/20 border-amber-300/45 text-amber-100";
      }

      const balPill = document.getElementById("balanceStatusPill");
      if (hasBalance) {
        balPill.classList.remove("hidden");
        balPill.textContent = `Balance: ${balanceVal > 0 ? "+" : ""}${balanceVal.toFixed(2)} (${balanceVal > 0 ? "L attenuated" : "R attenuated"})`;
      } else {
        balPill.classList.add("hidden");
      }

      const secCount = state.preset ? state.preset.pipeline.filter((s) => s.name === "Section").length : 0;
      const peqCount = state.preset ? state.preset.pipeline.filter((s) => s.name === "15Band PEQ" || s.name === "PEQ").length : 0;
      document.getElementById("sectionCountBadge").textContent = `Sections: ${secCount} | PEQ Blocks: ${peqCount}`;
      document.getElementById("apoTabCount").textContent = String(state.apoOverlay.filters.length);

      syncGraphLegend();
      renderCanvas();

      // opts.skipAudio: analyzer-only refresh (graph follows live param patches
      // without rebuilding the live DSP branch).
      if (!opts?.skipAudio && typeof scheduleAudioDspUpdate === "function") {
        scheduleAudioDspUpdate();
      }
    }

    function recalculateAll(opts = null) {
      if (brirAnalysisPending) analyzeBrirSpectraAndTelemetry();
      // Idle-cost hook (guarded; defined by a later script): bump the undo
      // version counter so the 1 s undo poll can skip stringifying
      // unchanged state.
      try { if (typeof window.__undoBump === "function") window.__undoBump(); } catch (_) {}
      // Sole analyzer path: Rust analyze_chain (ash-core B5 port incl.
      // surround aggregate/post stages, golden-gated in
      // tests/r2-oracle.mjs against tests/analyze-chain-golden.json).
      if (typeof analyzeChainWasm === "function") {
        const __rustChain = analyzeChainWasm();
        if (__rustChain) {
          state.computed = __rustChain.computed;
          state.brirNormLinear = __rustChain.brirNormLinear;
          return finishRecalculateAll(__rustChain.meta, opts);
        }
      }

      // Boot window (ash-core not live yet): the load-gated recalc after
      // core init re-runs this; retain prior computed curves meanwhile.
    }
