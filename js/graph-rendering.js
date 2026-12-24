    /**
     * ============================================================================
     * 9. HIGH-DPI INTERACTIVE GRAPH RENDERING
     * ============================================================================
     */
    // Static-layer cache: bg gradient + zone strip + gridlines depend only
    // on (size, dpr, theme, axis ranges). Rendered once into an offscreen
    // canvas (snapshot after the grid pass) and blitted on later frames —
    // the live-FFT path redraws at ~20 fps and every drag redraws too.
    let graphBgCache = null;
    let wmYCache = null;
    let wmTextWCache = null; // {size, w}: watermark measureText per frame
    // Precomputed log10(freqGrid[i]): xOfF() otherwise re-runs Math.log10
    // per point in every polyline pass (~20 passes x 1024 x 20 fps live
    // FFT). Values are the identical Math.log10 results, so pixels are
    // bit-identical; only the recomputation is removed.
    let logFreqGrid = null;
    function getLogFreqGrid() {
      if (!logFreqGrid) {
        logFreqGrid = new Float64Array(GRID_SIZE);
        for (let i = 0; i < GRID_SIZE; i++) logFreqGrid[i] = Math.log10(freqGrid[i]);
      }
      return logFreqGrid;
    }
    // Curves-layer cache (sections 1-7 of renderCanvas; see curvesKey there).
    let graphCurvesCache = null;
    // Wrapper-size cache: getBoundingClientRect() per render forced a layout
    // flush whenever meter DOM writes had dirtied style (0.6% of a core of
    // self-time on the owner trace). A ResizeObserver maintains the size;
    // renderCanvas remains the only reader. Falls back to measuring when
    // ResizeObserver is unavailable.
    let graphSizeCache = null; // {el, w, h}
    let graphSizeObserver = null;
    let graphObservedEl = null;
    let graphSizeRaf = 0;
    function measureGraphSize(wrapper) {
      const rect = wrapper.getBoundingClientRect();
      graphSizeCache = {
        el: wrapper,
        w: Math.max(300, Math.floor(rect.width)),
        h: Math.max(150, Math.floor(rect.height))
      };
      return graphSizeCache;
    }
    function observeGraphSize(wrapper) {
      if (typeof ResizeObserver === "undefined" || graphObservedEl === wrapper) return;
      graphObservedEl = wrapper;
      if (!graphSizeObserver) {
        graphSizeObserver = new ResizeObserver((entries) => {
          for (const en of entries) {
            if (!graphSizeCache || en.target !== graphSizeCache.el) continue;
            // borderBoxSize matches the getBoundingClientRect() measurement
            // this replaced (contentRect would drop the wrapper border).
            const bb = en.borderBoxSize && en.borderBoxSize[0];
            const w = Math.max(300, Math.floor(bb ? bb.inlineSize : en.contentRect.width));
            const h = Math.max(150, Math.floor(bb ? bb.blockSize : en.contentRect.height));
            if (w === graphSizeCache.w && h === graphSizeCache.h) continue;
            graphSizeCache.w = w; graphSizeCache.h = h;
            if (!graphSizeRaf) {
              graphSizeRaf = requestAnimationFrame(() => {
                graphSizeRaf = 0;
                try { renderCanvas(); } catch (_) {}
              });
            }
          }
        });
      }
      try { graphSizeObserver.observe(wrapper); } catch (_) { graphObservedEl = null; }
    }

    function renderCanvas() {
      const canvas = document.getElementById("frCanvas");
      const wrapper = document.getElementById("canvasWrapper");
      if (!canvas || !wrapper || !state.computed) return;

      const dpr = window.devicePixelRatio || 1;
      if (!graphSizeCache || graphSizeCache.el !== wrapper || typeof ResizeObserver === "undefined") {
        measureGraphSize(wrapper);
        observeGraphSize(wrapper);
      }
      const width = graphSizeCache.w;
      const height = graphSizeCache.h;

      if (canvas.width !== Math.floor(width * dpr) || canvas.height !== Math.floor(height * dpr)) {
        canvas.width = Math.floor(width * dpr);
        canvas.height = Math.floor(height * dpr);
      }

      const ctx = canvas.getContext("2d");
      ctx.save();
      ctx.scale(dpr, dpr);

      // Theme-aware palette (dark = original colours; light = white plot,
      // slate grid/axes, 600-level curve colours for contrast on white).
      const isLight = document.documentElement.getAttribute("data-theme") === "light";
      const P = isLight ? {
        bg: ["#ffffff", "#f8fafc", "#eef2f6"],
        zoneBg: ["rgba(2, 132, 199, 0.10)", "rgba(100, 116, 139, 0.10)", "rgba(234, 88, 12, 0.10)", "rgba(219, 39, 119, 0.08)"],
        zoneFg: ["#0369a1", "#475569", "#c2410c", "#be185d"],
        gridMajor: "rgba(100, 116, 139, 0.30)", gridMinor: "rgba(100, 116, 139, 0.13)",
        zeroLine: "rgba(71, 85, 105, 0.5)",
        axisText: "#475569", border: "rgba(15, 23, 42, 0.28)",
        boundsFill: "rgba(16, 185, 129, 0.16)", boundsStroke: "rgba(5, 150, 105, 0.5)", target: "rgba(5, 150, 105, 0.95)",
        live: ["rgba(2, 132, 199, 0.20)", "rgba(2, 132, 199, 0.08)", "rgba(2, 132, 199, 0.02)"], liveStroke: "rgba(100, 116, 139, 0.4)",
        brirLL: "rgba(219, 39, 119, 0.75)", brirRR: "rgba(225, 29, 72, 0.75)", brirLR: "rgba(147, 51, 234, 0.6)", brirRL: "rgba(79, 70, 229, 0.6)",
        surrAvg: "rgba(190, 24, 93, 0.95)",
        base: "rgba(100, 116, 139, 0.9)", preApo: "rgba(217, 119, 6, 0.95)",
        netL: "rgba(147, 51, 234, 0.95)", netR: "rgba(192, 38, 211, 0.95)",
        finalLGlow: "rgba(2, 132, 199, 0.18)", finalL: "#0284c7",
        finalRGlow: "rgba(234, 88, 12, 0.18)", finalR: "#ea580c",
        bandFill: "rgba(147, 51, 234, 0.15)", bandStroke: "rgba(147, 51, 234, 0.85)",
        handleFill: "rgba(147, 51, 234, 0.9)", handleFocus: "#a855f7",
        badgeBg: "rgba(255, 255, 255, 0.97)", badgeStroke: "rgba(147, 51, 234, 0.8)", badgeText: "#581c87",
        hoverLine: "rgba(71, 85, 105, 0.45)", dotL: "#0891b2", dotR: "#ea580c"
      } : {
        bg: ["#0a1224", "#050916", "#03060f"],
        zoneBg: ["rgba(56, 189, 248, 0.08)", "rgba(148, 163, 184, 0.07)", "rgba(251, 146, 60, 0.11)", "rgba(244, 114, 182, 0.08)"],
        zoneFg: ["#7dd3fc", "#cbd5e1", "#fdba74", "#f9a8d4"],
        gridMajor: "rgba(148, 163, 184, 0.22)", gridMinor: "rgba(148, 163, 184, 0.08)",
        zeroLine: "rgba(226, 232, 240, 0.35)",
        axisText: "#94a3b8", border: "rgba(255, 255, 255, 0.16)",
        boundsFill: "rgba(52, 211, 153, 0.20)", boundsStroke: "rgba(52, 211, 153, 0.45)", target: "rgba(52, 211, 153, 0.85)",
        live: ["rgba(125, 211, 252, 0.14)", "rgba(125, 211, 252, 0.06)", "rgba(125, 211, 252, 0.01)"], liveStroke: "rgba(148, 163, 184, 0.24)",
        brirLL: "rgba(244, 114, 182, 0.65)", brirRR: "rgba(251, 113, 133, 0.65)", brirLR: "rgba(192, 132, 252, 0.45)", brirRL: "rgba(129, 140, 248, 0.45)",
        surrAvg: "rgba(244, 114, 182, 0.95)",
        base: "rgba(148, 163, 184, 0.75)", preApo: "rgba(251, 191, 36, 0.85)",
        netL: "rgba(192, 132, 252, 0.85)", netR: "rgba(232, 121, 249, 0.85)",
        finalLGlow: "rgba(56, 189, 248, 0.24)", finalL: "#38bdf8",
        finalRGlow: "rgba(251, 146, 60, 0.24)", finalR: "#fb923c",
        bandFill: "rgba(192, 132, 252, 0.16)", bandStroke: "rgba(216, 180, 254, 0.75)",
        handleFill: "rgba(192, 132, 252, 0.85)", handleFocus: "#d8b4fe",
        badgeBg: "rgba(15, 23, 42, 0.94)", badgeStroke: "rgba(192, 132, 252, 0.75)", badgeText: "#f3e8ff",
        hoverLine: "rgba(226, 232, 240, 0.4)", dotL: "#22d3ee", dotR: "#fb923c"
      };

      const pad = { top: 28, right: 20, bottom: 36, left: 54 };
      const plotW = Math.max(50, width - pad.left - pad.right);
      const plotH = Math.max(50, height - pad.top - pad.bottom);

      const bgKey = [width, height, dpr, isLight ? 1 : 0, state.fMin, state.fMax, state.yMin, state.yMax].join("|");
      // window.__noGraphCache bypasses the static-layer blit (diagnostic
      // toggle for GPU-process CPU A/B on real hardware, __forceWebAudioEngine
      // precedent). Headless shows the blit winning; real-GPU canvas
      // rasterization may differ.
      const noBgCache = !!window.__noGraphCache;
      const useBg = !noBgCache && !!(graphBgCache && graphBgCache.key === bgKey);
      if (useBg) {
        ctx.drawImage(graphBgCache.canvas, 0, 0, width, height);
      } else {
        const bgGrad = ctx.createRadialGradient(width * 0.22, height * 0.14, 10, width * 0.5, height * 0.5, width * 0.85);
        bgGrad.addColorStop(0, P.bg[0]);
        bgGrad.addColorStop(0.55, P.bg[1]);
        bgGrad.addColorStop(1, P.bg[2]);
        ctx.fillStyle = bgGrad;
        ctx.fillRect(0, 0, width, height);
      }

      const logMin = Math.log10(state.fMin);
      const logMax = Math.log10(state.fMax);
      const xOfF = (f) => pad.left + ((Math.log10(f) - logMin) / (logMax - logMin)) * plotW;
      const lgGrid = getLogFreqGrid();
      const xOfI = (i) => pad.left + ((lgGrid[i] - logMin) / (logMax - logMin)) * plotW;
      const yOfDb = (db) => pad.top + ((state.yMax - db) / (state.yMax - state.yMin)) * plotH;

      // Top Acoustic Region Strip (Bass, Midrange, Ear Gain, Treble)
      const zones = [
        { label: "BASS", f0: 20, f1: 200, bg: P.zoneBg[0], fg: P.zoneFg[0] },
        { label: "MIDRANGE", f0: 200, f1: 2000, bg: P.zoneBg[1], fg: P.zoneFg[1] },
        { label: "EAR GAIN", f0: 2000, f1: 4000, bg: P.zoneBg[2], fg: P.zoneFg[2] },
        { label: "TREBLE", f0: 4000, f1: 20000, bg: P.zoneBg[3], fg: P.zoneFg[3] }
      ];
      if (!useBg) {
      ctx.letterSpacing = "0px";
      wmTextWCache = null;
      ctx.font = "600 9px 'JetBrains Mono', monospace";
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      for (const z of zones) {
        const zf0 = Math.max(state.fMin, z.f0);
        const zf1 = Math.min(state.fMax, z.f1);
        if (zf1 > zf0) {
          const zx0 = xOfF(zf0);
          const zx1 = xOfF(zf1);
          ctx.fillStyle = z.bg;
          ctx.fillRect(zx0, 6, zx1 - zx0, 16);
          if (zx1 - zx0 > 38) {
            ctx.fillStyle = z.fg;
            ctx.fillText(z.label, 0.5 * (zx0 + zx1), 14);
          }
        }
      }
      }

      ctx.save();
      ctx.beginPath();
      ctx.rect(pad.left, pad.top, plotW, plotH);
      ctx.clip();

      const gridFreqs = [
        20, 30, 40, 50, 60, 70, 80, 90, 100,
        200, 300, 400, 500, 600, 700, 800, 900, 1000,
        2000, 3000, 4000, 5000, 6000, 7000, 8000, 9000, 10000, 20000
      ];
      const majorFreqs = new Set([20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000]);
      if (!useBg) for (const gf of gridFreqs) {
        if (gf < state.fMin || gf > state.fMax) continue;
        const x = xOfF(gf);
        ctx.strokeStyle = majorFreqs.has(gf) ? P.gridMajor : P.gridMinor;
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(x, pad.top);
        ctx.lineTo(x, pad.top + plotH);
        ctx.stroke();
      }

      const ySpan = state.yMax - state.yMin;
      const dbStep = ySpan <= 16 ? 1 : ySpan <= 32 ? 2 : ySpan <= 50 ? 3 : 6;
      const firstDb = Math.ceil(state.yMin / dbStep) * dbStep;
      if (!useBg) for (let db = firstDb; db <= state.yMax; db += dbStep) {
        const y = yOfDb(db);
        ctx.strokeStyle = Math.abs(db) < 1e-6 ? P.zeroLine : P.gridMinor;
        ctx.lineWidth = Math.abs(db) < 1e-6 ? 1.25 : 1;
        ctx.beginPath();
        ctx.moveTo(pad.left, y);
        ctx.lineTo(pad.left + plotW, y);
        ctx.stroke();
      }

      // Axis tick labels live in the margins (outside the plot clip), so
      // they are part of the static layer: pop the clip, draw them on
      // static builds, then snapshot bg+zones+grid+labels for blits.
      ctx.restore();
      if (!useBg) {
        // Static text must not inherit the watermark's letterSpacing/font
        // (set outside save/restore for the per-frame cache above).
        ctx.letterSpacing = "0px";
        wmTextWCache = null;
        ctx.fillStyle = P.axisText;
        ctx.font = "11px 'JetBrains Mono', monospace";
        ctx.textAlign = "right";
        ctx.textBaseline = "middle";
        for (let db = firstDb; db <= state.yMax; db += dbStep) {
          const y = yOfDb(db);
          const label = db > 0 ? `+${db}` : `${db}`;
          ctx.fillText(label, pad.left - 8, y);
        }
        ctx.textAlign = "center";
        ctx.textBaseline = "top";
        for (const gf of majorFreqs) {
          if (gf < state.fMin || gf > state.fMax) continue;
          const x = xOfF(gf);
          const label = gf >= 1000 ? `${gf / 1000}k` : `${gf}`;
          ctx.fillText(label, x, pad.top + plotH + 8);
        }
      }

      // Snapshot the static layer (canvas currently holds bg+zones+grid+
      // axis labels) for later blits under the same key.
      if (!useBg && !noBgCache) {
        try {
          const bgCanvas = document.createElement("canvas");
          bgCanvas.width = canvas.width; bgCanvas.height = canvas.height;
          bgCanvas.getContext("2d").drawImage(canvas, 0, 0);
          graphBgCache = { key: bgKey, canvas: bgCanvas };
        } catch (_) { graphBgCache = null; }
      }

      // Re-enter the plot clip for FFT + curves (popped above for labels).
      ctx.save();
      ctx.beginPath();
      ctx.rect(pad.left, pad.top, plotW, plotH);
      ctx.clip();

      const comp = state.computed;

      // 0. Faint Real-Time Processed Playback FFT Spectrum (Background Layer)
      if (state.visibleCurves.liveFft && state.liveFftActive) {
        const fftMinDb = -96.0;
        const fftMaxDb = -6.0;
        const yOfFftDb = (dbfs) => {
          const norm = Math.max(0, Math.min(1, (dbfs - fftMinDb) / (fftMaxDb - fftMinDb)));
          return pad.top + plotH - norm * plotH;
        };

        ctx.save();
        ctx.beginPath();
        const baseBottomY = pad.top + plotH;
        let started = false;
        let firstX = pad.left;
        let lastX = pad.left + plotW;
        for (let i = 0; i < GRID_SIZE; i++) {
          const f = freqGrid[i];
          if (f < state.fMin * 0.95 || f > state.fMax * 1.05) continue;
          const x = xOfI(i);
          const y = yOfFftDb(state.liveFftGrid[i]);
          if (!started) {
            firstX = x;
            ctx.moveTo(x, baseBottomY);
            ctx.lineTo(x, y);
            started = true;
          } else {
            ctx.lineTo(x, y);
          }
          lastX = x;
        }
        if (started) {
          ctx.lineTo(lastX, baseBottomY);
          ctx.closePath();
          const grad = ctx.createLinearGradient(0, pad.top, 0, baseBottomY);
          grad.addColorStop(0.0, P.live[0]);
          grad.addColorStop(0.55, P.live[1]);
          grad.addColorStop(1.0, P.live[2]);
          ctx.fillStyle = grad;
          ctx.fill();

          // Faint top contour stroke
          ctx.beginPath();
          let strokeStarted = false;
          for (let i = 0; i < GRID_SIZE; i++) {
            const f = freqGrid[i];
            if (f < state.fMin * 0.95 || f > state.fMax * 1.05) continue;
            const x = xOfI(i);
            const y = yOfFftDb(state.liveFftGrid[i]);
            if (!strokeStarted) { ctx.moveTo(x, y); strokeStarted = true; }
            else ctx.lineTo(x, y);
          }
          ctx.strokeStyle = P.liveStroke;
          ctx.lineWidth = 1.1;
          ctx.stroke();
        }
        ctx.restore();
      }

      const drawCurveLayers = (c2) => {
      // 1. Single-Line Speaker / Spatial Target Curve (+ shaded +/-2.5 dB bounds,
      //    toggled independently by the "±2.5 dB Bounds" legend button)
      if (state.visibleCurves.speakerTarget && comp.targetCurve) {
        const boundsDb = typeof TARGET_BOUNDS_DB === "number" ? TARGET_BOUNDS_DB : 2.5;
        if (state.visibleCurves.targetBounds !== false) {
          c2.save();
          c2.beginPath();
          for (let i = 0; i < GRID_SIZE; i++) {
            const x = xOfI(i);
            const y = yOfDb(comp.targetCurve[i] + boundsDb);
            if (i === 0) c2.moveTo(x, y);
            else c2.lineTo(x, y);
          }
          for (let i = GRID_SIZE - 1; i >= 0; i--) {
            const x = xOfI(i);
            const y = yOfDb(comp.targetCurve[i] - boundsDb);
            c2.lineTo(x, y);
          }
          c2.closePath();
          c2.fillStyle = P.boundsFill;
          c2.fill();
          c2.strokeStyle = P.boundsStroke;
          c2.lineWidth = 1;
          c2.stroke();
          c2.restore();
        }

        c2.save();
        c2.setLineDash([7, 4]);
        c2.strokeStyle = P.target;
        c2.lineWidth = 2.0;
        c2.beginPath();
        for (let i = 0; i < GRID_SIZE; i++) {
          const x = xOfI(i);
          const y = yOfDb(comp.targetCurve[i]);
          if (i === 0) c2.moveTo(x, y);
          else c2.lineTo(x, y);
        }
        c2.stroke();
        c2.restore();
      }

      const drawPolyline = (arr, color, lineWidth = 2, dash = []) => {
        c2.save();
        if (dash.length) c2.setLineDash(dash);
        c2.strokeStyle = color;
        c2.lineWidth = lineWidth;
        c2.lineJoin = "round";
        c2.beginPath();
        for (let i = 0; i < GRID_SIZE; i++) {
          const x = xOfI(i);
          const y = yOfDb(arr[i]);
          if (i === 0) c2.moveTo(x, y);
          else c2.lineTo(x, y);
        }
        c2.stroke();
        c2.restore();
      };

      // 3. Optional 4ch BRIR Paths
      if (state.visibleCurves.brirPaths && comp.brirPaths) {
        drawPolyline(comp.brirPaths.LL, P.brirLL, 1.2);
        drawPolyline(comp.brirPaths.RR, P.brirRR, 1.2, [3, 3]);
        drawPolyline(comp.brirPaths.LR, P.brirLR, 1.0);
        drawPolyline(comp.brirPaths.RL, P.brirRL, 1.0, [2, 2]);
      }

      // 3b. Virtual Surround diffuse-field average (toggle: Surround DF legend)
      if (comp.surroundDf && state.visibleCurves.surroundDf) {
        drawPolyline(comp.surroundDf.avg, P.surrAvg, 2.4);
      }

      // 4. Base compensated headphone FR
      if (state.visibleCurves.baseIem && state.iemLoaded) {
        drawPolyline(comp.baseR, P.base, 1.5, [3, 3]);
      }

      // 5. Pre-APO Chain
      if (state.visibleCurves.preEqChain) {
        drawPolyline(comp.preApoR, P.preApo, 1.6, [6, 4]);
      }

      // 6. Net EQ + DSP Delta Curve
      if (state.visibleCurves.netEqCurve) {
        drawPolyline(comp.netDspL, P.netL, 1.6);
        drawPolyline(comp.netDspR, P.netR, 1.6, [4, 3]);
      }

      // 7. Primary Final Left (Cyan) & Final Right (Orange) — crisp GPU-friendly strokes
      if (state.visibleCurves.leftFinal) {
        drawPolyline(comp.finalL, P.finalLGlow, 5.2);
        drawPolyline(comp.finalL, P.finalL, 2.35);
      }
      if (state.visibleCurves.rightFinal) {
        drawPolyline(comp.finalR, P.finalRGlow, 5.2);
        drawPolyline(comp.finalR, P.finalR, 2.35);
      }

      };

      // Curves-layer cache: sections 1-7 depend only on (bgKey geometry/
      // theme, state.computed identity, legend flags). On a hit, FFT frames
      // blit this layer instead of re-stroking ~14 polylines; the live FFT
      // fill still draws underneath it each frame. state.computed is
      // replaced wholesale per recalculateAll (no in-place curve mutation),
      // so identity + flags is a sound key. Focus-band preview, handles and
      // hover (below) stay dynamic and are never cached.
      const vc = state.visibleCurves;
      const curvesKey = bgKey + "|" + [vc.speakerTarget, vc.targetBounds, vc.brirPaths,
        vc.surroundDf, vc.baseIem, vc.preEqChain, vc.netEqCurve, vc.leftFinal,
        vc.rightFinal, state.iemLoaded].join("|");
      // The cache only engages during live-FFT animation (the path it
      // exists for): static/drag/hover frames draw live below and stay
      // pixel-identical to the uncached renderer. A blitted curve layer
      // can differ by a few LSB on anti-aliased stroke edges (extra
      // premultiply round-trip through the transparent temp canvas) —
      // invisible on a frame that changes every 50 ms, avoided otherwise.
      // Release the curves backing store (~9 MB at DPR 1.8) as soon as FFT
      // animation ends; it is only ever read while liveFftActive.
      if (!state.liveFftActive && graphCurvesCache) graphCurvesCache = null;
      const useCurvesCache = !noBgCache && vc.liveFft && state.liveFftActive;
      if (useCurvesCache && graphCurvesCache && graphCurvesCache.key === curvesKey
        && graphCurvesCache.comp === comp) {
        ctx.drawImage(graphCurvesCache.canvas, 0, 0, width, height);
      } else if (!useCurvesCache) {
        drawCurveLayers(ctx);
      } else {
        const curvesCanvas = document.createElement("canvas");
        curvesCanvas.width = canvas.width; curvesCanvas.height = canvas.height;
        const cctx = curvesCanvas.getContext("2d");
        cctx.save();
        cctx.scale(dpr, dpr);
        cctx.beginPath();
        cctx.rect(pad.left, pad.top, plotW, plotH);
        cctx.clip();
        drawCurveLayers(cctx);
        cctx.restore();
        if (!noBgCache) graphCurvesCache = { key: curvesKey, comp, canvas: curvesCanvas };
        ctx.drawImage(curvesCanvas, 0, 0, width, height);
      }

      // 8. Active / Hovered Main Corrections Band Preview Curve & Interactive Handles
      const focusEq = eqDragState.active
        ? { stageIdx: eqDragState.stageIdx, bandIdx: eqDragState.bandIdx }
        : hoveredEqHandle
          ? { stageIdx: hoveredEqHandle.stageIdx, bandIdx: hoveredEqHandle.bandIdx }
          : null;

      if (focusEq) {
        const bandCurve = evalSingleBandResponseGrid(focusEq.stageIdx, focusEq.bandIdx);
        if (bandCurve) {
          ctx.save();
          const zeroY = yOfDb(0);
          ctx.beginPath();
          ctx.moveTo(xOfI(0), zeroY);
          for (let i = 0; i < GRID_SIZE; i++) {
            ctx.lineTo(xOfI(i), yOfDb(bandCurve[i]));
          }
          ctx.lineTo(xOfI(GRID_SIZE - 1), zeroY);
          ctx.closePath();
          ctx.fillStyle = P.bandFill;
          ctx.fill();
          ctx.strokeStyle = P.bandStroke;
          ctx.lineWidth = 1.5;
          ctx.setLineDash([4, 3]);
          ctx.beginPath();
          for (let i = 0; i < GRID_SIZE; i++) {
            const x = xOfI(i);
            const y = yOfDb(bandCurve[i]);
            if (i === 0) ctx.moveTo(x, y);
            else ctx.lineTo(x, y);
          }
          ctx.stroke();
          ctx.restore();
        }
      }

      if (state.graphToolMode === "eq") {
        const handles = getMainCorrectionsActiveHandles(pad, plotW, plotH);
        for (const h of handles) {
          const isFocused = focusEq && focusEq.stageIdx === h.stageIdx && focusEq.bandIdx === h.bandIdx;
          ctx.save();
          ctx.beginPath();
          ctx.arc(h.x, h.y, isFocused ? 6.5 : 4.2, 0, Math.PI * 2);
          ctx.fillStyle = isFocused ? P.handleFocus : P.handleFill;
          ctx.fill();
          ctx.lineWidth = isFocused ? 2 : 1.25;
          ctx.strokeStyle = isFocused ? "#ffffff" : "#0f172a";
          ctx.stroke();

          if (isFocused) {
            const fTxt = h.f0 >= 1000 ? `${(h.f0 / 1000).toFixed(2)}k` : `${h.f0.toFixed(h.f0 < 100 ? 1 : 0)}`;
            const tTxt = h.t0.toUpperCase();
            const gTxt = NON_GAIN_FILTER_TYPES.has(h.t0) ? "" : `  ${h.g0 >= 0 ? "+" : ""}${h.g0.toFixed(1)} dB`;
            const qTxt = `Q ${h.q0.toFixed(2)}`;
            const badgeText = `MC #${String(h.bandIdx + 1).padStart(2, "0")} [${tTxt}]  ${fTxt}Hz${gTxt}  ${qTxt}`;
            ctx.letterSpacing = "0px";
            ctx.font = "600 10.5px 'JetBrains Mono', monospace";
            const tw = ctx.measureText(badgeText).width + 14;
            const bx = Math.max(pad.left + 6, Math.min(pad.left + plotW - tw - 6, h.x - tw / 2));
            const by = h.y > pad.top + 34 ? h.y - 28 : h.y + 14;
            ctx.fillStyle = P.badgeBg;
            ctx.strokeStyle = P.badgeStroke;
            ctx.lineWidth = 1;
            ctx.beginPath();
            ctx.roundRect(bx, by, tw, 20, 6);
            ctx.fill();
            ctx.stroke();
            ctx.fillStyle = P.badgeText;
            ctx.textAlign = "left";
            ctx.textBaseline = "middle";
            ctx.fillText(badgeText, bx + 7, by + 10);
          }
          ctx.restore();
        }
      }

      // Hover Crosshair Vertical Guide & Dots
      if (state.hoverIdx >= 0 && state.hoverIdx < GRID_SIZE) {
        const hx = xOfI(state.hoverIdx);
        ctx.strokeStyle = P.hoverLine;
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(hx, pad.top);
        ctx.lineTo(hx, pad.top + plotH);
        ctx.stroke();

        const drawDot = (val, color) => {
          ctx.fillStyle = color;
          ctx.beginPath();
          ctx.arc(hx, yOfDb(val), 4, 0, Math.PI * 2);
          ctx.fill();
        };
        if (state.visibleCurves.leftFinal) drawDot(comp.finalL[state.hoverIdx], P.dotL);
        if (state.visibleCurves.rightFinal) drawDot(comp.finalR[state.hoverIdx], P.dotR);
      }

      ctx.restore();

      // Plot Border
      ctx.strokeStyle = P.border;
      ctx.lineWidth = 1;
      ctx.strokeRect(pad.left, pad.top, plotW, plotH);

      // Watermark: italic site wordmark, half-transparent, top-right inside the
      // plot (below the TREBLE zone label), drawn over the curves. NOTE: the
      // font must be (re)set inside this save block every frame — the outer
      // save/restore pair in renderCanvas reverts it at frame end, so an
      // outside-save cached assignment silently falls back to the default
      // font (caught by pixel-diff, bbox over the watermark glyphs). Only
      // the measured width is cached.
      const wmFontSize = Math.max(10, Math.min(16, width * 0.016));
      const wmText = "dsp.kamikami.eu";
      ctx.save();
      ctx.font = `italic 700 ${wmFontSize}px 'JetBrains Mono', monospace`;
      ctx.letterSpacing = "0.5px";
      if (!wmTextWCache || wmTextWCache.size !== wmFontSize) {
        wmTextWCache = { size: wmFontSize, w: ctx.measureText(wmText).width };
      }
      if (plotW >= 220 && wmTextWCache.w <= plotW * 0.45) {
        // Sit below the empty-chain hint pill while it is visible;
        // otherwise just below the zone strip.
        let wmY = pad.top + 14;
        const wmHint = document.getElementById("emptyCanvasHint");
        const hintShown = !!(wmHint && !wmHint.classList.contains("hidden"));
        // offsetTop/offsetHeight force layout; cache per (width, shown) —
        // the hint position only changes with layout width or visibility.
        if (hintShown) {
          if (!wmYCache || wmYCache.w !== width || !wmYCache.shown) {
            wmYCache = { w: width, shown: true, y: Math.max(wmY, wmHint.offsetTop + wmHint.offsetHeight + 10) };
          }
          wmY = wmYCache.y;
        } else {
          wmYCache = { w: width, shown: false, y: wmY };
        }
        ctx.globalAlpha = 0.5;
        ctx.fillStyle = P.zoneFg[3];
        ctx.textAlign = "right";
        ctx.textBaseline = "middle";
        ctx.fillText(wmText, pad.left + plotW - 14, wmY);
      }
      ctx.letterSpacing = "0px";
      ctx.restore();

      // Axis tick labels are drawn into the static layer above (part of
      // the bg cache snapshot) — not re-drawn per frame here.

      ctx.restore();
    }
