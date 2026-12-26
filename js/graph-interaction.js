    // Smoothing, Calibration, BRIR & Utility Controls
    document.querySelectorAll(".smooth-pill").forEach((btn) => {
      btn.addEventListener("click", () => setSmoothingOctaves(parseFloat(btn.dataset.oct)));
    });
    document.getElementById("smoothSlider").addEventListener("input", (e) => {
      setSmoothingOctaves(parseFloat(e.target.value));
    });

    function setAnchorMode(mode) {
      state.anchorMode = mode;
      const activeCls = "lg-seg-btn px-2 py-1.5 text-[11px] font-semibold text-white";
      const idleCls = "lg-seg-btn px-2 py-1.5 text-[11px] font-semibold text-slate-300 hover:text-white";
      const btnLinked = document.getElementById("btnNormLinked");
      const btnIndep = document.getElementById("btnNormIndep");
      const btnRaw = document.getElementById("btnRawSpl");
      btnLinked.className = mode === "linked" ? activeCls : idleCls;
      btnIndep.className = mode === "independent" ? activeCls : idleCls;
      btnRaw.className = mode === "raw" ? activeCls : idleCls;
      const activeBtn = mode === "linked" ? btnLinked : mode === "independent" ? btnIndep : btnRaw;
      syncSegmentedThumb("anchorModeSeg", activeBtn, "emerald");
      recalculateAll();
    }

    document.getElementById("btnNormLinked").addEventListener("click", () => setAnchorMode("linked"));
    document.getElementById("btnNormIndep").addEventListener("click", () => setAnchorMode("independent"));
    document.getElementById("btnRawSpl").addEventListener("click", () => setAnchorMode("raw"));

    document.getElementById("offsetTrimSlider").addEventListener("input", (e) => {
      state.offsetTrimDb = parseFloat(e.target.value);
      document.getElementById("offsetTrimVal").textContent = `${state.offsetTrimDb >= 0 ? "+" : ""}${state.offsetTrimDb.toFixed(1)} dB`;
      recalculateAll();
    });
    document.getElementById("resetTrimBtn").addEventListener("click", () => {
      state.offsetTrimDb = 0.0;
      document.getElementById("offsetTrimSlider").value = "0";
      document.getElementById("offsetTrimVal").textContent = "0.0 dB";
      recalculateAll();
    });

    document.getElementById("brirSumMode").addEventListener("change", (e) => {
      state.brirSumMode = e.target.value;
      recalculateAll();
    });
    document.getElementById("channelMapSelect").addEventListener("change", (e) => {
      state.channelOrder = e.target.value;
      audioEngine.brirBufferCacheKey = "";
      analyzeBrirSpectraAndTelemetry();
      recalculateAll();
    });
    document.getElementById("brirTimeWindow").addEventListener("change", (e) => {
      state.brirTimeWindow = e.target.value;
      audioEngine.brirBufferCacheKey = "";
      analyzeBrirSpectraAndTelemetry();
      recalculateAll();
    });
    document.getElementById("smoothDomainMode").addEventListener("change", (e) => {
      state.smoothDomain = e.target.value;
      recalculateAll();
    });
    document.getElementById("brirNorm1kToggle").addEventListener("change", (e) => {
      state.brirNorm1k = e.target.checked;
      audioEngine.brirBufferCacheKey = "";
      recalculateAll();
    });

    document.getElementById("bypassAllDspBtn").addEventListener("click", () => {
      if (!state.preset?.pipeline) return;
      state.preset.pipeline.forEach((s) => { if (s.name !== "Section") s.enabled = false; });
      renderUtilityPipelineList();
      renderPeqWorkbench();
      recalculateAll();
    });
    document.getElementById("enableAllDspBtn").addEventListener("click", () => {
      if (!state.preset?.pipeline) return;
      state.preset.pipeline.forEach((s) => { s.enabled = true; });
      renderUtilityPipelineList();
      renderPeqWorkbench();
      recalculateAll();
    });

    // Graph Y-Scale, Zoom, Pan & Legend Toggles
    document.querySelectorAll(".yscale-btn").forEach((btn) => {
      btn.addEventListener("click", () => {
        const [ymin, ymax] = btn.dataset.yscale.split(",").map(Number);
        state.yMin = ymin;
        state.yMax = ymax;
        document.querySelectorAll(".yscale-btn").forEach((b) => {
          b.className = b === btn
            ? "yscale-btn lg-btn lg-btn-sky px-2.5 py-1 text-xs font-mono"
            : "yscale-btn lg-btn px-2.5 py-1 text-xs font-mono text-slate-200";
        });
        renderCanvas();
      });
    });

    document.getElementById("zoomInBtn").addEventListener("click", () => {
      const rz = (typeof appGraphZoomY === "function") ? appGraphZoomY(state.yMin, state.yMax, true) : null;
      if (rz) { state.yMin = rz[0]; state.yMax = rz[1]; }
      renderCanvas();
    });
    document.getElementById("zoomOutBtn").addEventListener("click", () => {
      const rz = (typeof appGraphZoomY === "function") ? appGraphZoomY(state.yMin, state.yMax, false) : null;
      if (rz) { state.yMin = rz[0]; state.yMax = rz[1]; }
      renderCanvas();
    });
    function resetGraphView() {
      state.yMin = -30;
      state.yMax = 30;
      state.fMin = 20;
      state.fMax = 20000;
      document.querySelectorAll(".yscale-btn").forEach((b) => {
        b.className = b.dataset.yscale === "-30,30"
          ? "yscale-btn lg-btn lg-btn-sky px-2.5 py-1 text-xs font-mono"
          : "yscale-btn lg-btn px-2.5 py-1 text-xs font-mono text-slate-200";
      });
      renderCanvas();
    }
    document.getElementById("resetViewBtn").addEventListener("click", resetGraphView);

    const eqHelpHtml = document.getElementById("canvasHelpPill").innerHTML;
    function setGraphToolMode(mode) {
      state.graphToolMode = mode;
      const eq = mode === "eq";
      const eqBtn = document.getElementById("toolModeEqBtn");
      const panBtn = document.getElementById("toolModePanBtn");
      const on = "lg-seg-btn px-2.5 py-1 text-xs font-semibold text-white";
      const off = "lg-seg-btn px-2.5 py-1 text-xs font-medium text-slate-300 hover:text-white";
      eqBtn.className = eq ? on : off;
      panBtn.className = eq ? off : on;
      syncSegmentedThumb("toolModeSeg", eq ? eqBtn : panBtn, eq ? "purple" : "sky");
      document.getElementById("frCanvas").style.cursor = eq ? "crosshair" : "grab";
      document.getElementById("canvasHelpPill").innerHTML = eq
        ? eqHelpHtml
        : "<span>Drag: Pan</span><span>•</span><span>Dbl-Click: Reset</span>";
      closeEqDotTypeMenu();
      hoveredEqHandle = null;
      renderCanvas();
    }
    document.getElementById("toolModeEqBtn").addEventListener("click", () => setGraphToolMode("eq"));
    document.getElementById("toolModePanBtn").addEventListener("click", () => setGraphToolMode("pan"));

    document.querySelectorAll(".legend-toggle").forEach((btn) => {
      btn.addEventListener("click", () => {
        const key = btn.dataset.curve;
        state.visibleCurves[key] = !state.visibleCurves[key];
        btn.classList.toggle("opacity-45", !state.visibleCurves[key]);
        if (key === "preEqChain" || key === "brirPaths") {
          recalculateAll();
        } else {
          renderCanvas();
        }
      });
    });

    // Direct Canvas Click-Drag EQ Drawing (Shift: shelf, Scroll: Q), Panning & Hover HUD
    const frCanvas = document.getElementById("frCanvas");
    let isDraggingCanvas = false;
    let suppressNextContextMenu = false;
    let dragStartX = 0, dragStartY = 0;
    let dragStartLogMin = 0, dragStartLogMax = 0;
    let dragStartYMin = 0, dragStartYMax = 0;
    let canvasMoveRafPending = false;
    let latestCanvasPointerEvent = null;

    function getPlotGeometry(rect) {
      const pad = { top: 28, right: 20, bottom: 36, left: 54 };
      return {
        pad,
        plotW: Math.max(50, rect.width - pad.left - pad.right),
        plotH: Math.max(50, rect.height - pad.top - pad.bottom)
      };
    }

    function hitTestMainCorrectionsHandle(mx, my, rect) {
      if (state.graphToolMode !== "eq") return null;
      const { pad, plotW, plotH } = getPlotGeometry(rect);
      const handles = getMainCorrectionsActiveHandles(pad, plotW, plotH);
      const rustIdx = (typeof appGraphNearest === "function") ? appGraphNearest(mx, my, handles) : null;
      return rustIdx !== null && rustIdx >= 0 ? (handles[rustIdx] || null) : null;
    }

    frCanvas.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      suppressNextContextMenu = false;
    });

    frCanvas.addEventListener("wheel", (e) => {
      // Adjust Q factor only when dragging an EQ band or hovering a Main Corrections dot;
      // never zoom or alter graph scale on scroll.
      const qTarget = eqDragState.active
        ? { stageIdx: eqDragState.stageIdx, bandIdx: eqDragState.bandIdx }
        : hoveredEqHandle
          ? { stageIdx: hoveredEqHandle.stageIdx, bandIdx: hoveredEqHandle.bandIdx }
          : null;

      if (!qTarget) return;
      e.preventDefault();
      const stage = state.preset?.pipeline?.[qTarget.stageIdx];
      if (stage && stage.parameters) {
        const p = stage.parameters;
        const curQ = Number(p[`q${qTarget.bandIdx}`]) || 1.41;
        const mult = e.deltaY < 0 ? 1.15 : 1 / 1.15;
        const nextQ = Math.max(0.1, Math.min(25.0, Math.round(curQ * mult * 1000) / 1000));
        p[`q${qTarget.bandIdx}`] = nextQ;
        if (eqDragState.active) eqDragState.qChanged = true;
        syncPeqBandRowDomInPlace(qTarget.stageIdx, qTarget.bandIdx);
        recalculateAll();
      }
    }, { passive: false });

    function deleteEqHandle(hit) {
      const p = state.preset?.pipeline?.[hit.stageIdx]?.parameters;
      if (!p) return;
      p[`e${hit.bandIdx}`] = false;
      p[`g${hit.bandIdx}`] = 0;
      hoveredEqHandle = null;
      closeEqDotTypeMenu();
      syncPeqBandRowDomInPlace(hit.stageIdx, hit.bandIdx);
      recalculateAll();
    }

    // Shelf with a neutral slope; the corner stays where the node is.
    function setEqBandShelf(p, bandIdx, shelfType) {
      if (p[`t${bandIdx}`] === shelfType) return;
      p[`t${bandIdx}`] = shelfType;
      p[`q${bandIdx}`] = 0.71;
    }

    function closeEqDotTypeMenu() {
      const menu = document.getElementById("eqDotTypeMenu");
      if (menu) menu.classList.add("hidden");
    }

    function openEqDotTypeMenu(hit, mx, my, rect) {
      const menu = document.getElementById("eqDotTypeMenu");
      const header = document.getElementById("eqDotTypeMenuHeader");
      const list = document.getElementById("eqDotTypeMenuList");
      const stage = state.preset?.pipeline?.[hit.stageIdx];
      if (!menu || !header || !list || !stage || !stage.parameters) return;

      const p = stage.parameters;
      const curType = (p[`t${hit.bandIdx}`] || "pk").toLowerCase();
      header.textContent = hit.f0 >= 1000 ? `${(hit.f0 / 1000).toFixed(2)} kHz` : `${hit.f0} Hz`;

      // Names and response shapes come from ui-core, as on the node badges.
      list.innerHTML = window.eqNodeShapes.map(({ id, name, path }) => {
        const active = id === curType;
        return `
          <button type="button" data-filter-type="${id}" class="w-full flex items-center justify-between gap-2 px-2.5 py-1.5 rounded-xl text-left transition ${active ? "bg-purple-500/30 text-white border border-purple-300/40" : "text-slate-200 hover:bg-white/10 border border-transparent"}">
            <span class="flex items-center gap-3"><svg width="20" height="14" viewBox="-11 -8 22 16" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" aria-hidden="true"><path d="${path}"/></svg>${name}</span>
            ${active ? '<span class="text-purple-200 text-[10px]">✓</span>' : ""}
          </button>
        `;
      }).join("") + `
          <button type="button" data-filter-delete class="w-full px-2.5 py-1.5 rounded-xl text-left text-rose-300 hover:bg-white/10 border border-transparent">Delete</button>
        `;
      list.querySelector("[data-filter-delete]").addEventListener("click", (ev) => {
        ev.stopPropagation();
        deleteEqHandle(hit);
      });

      list.querySelectorAll("button[data-filter-type]").forEach((btn) => {
        btn.addEventListener("click", (ev) => {
          ev.stopPropagation();
          const nextType = btn.dataset.filterType;
          p[`t${hit.bandIdx}`] = nextType;
          if (hoveredEqHandle && hoveredEqHandle.stageIdx === hit.stageIdx && hoveredEqHandle.bandIdx === hit.bandIdx) {
            hoveredEqHandle.t0 = nextType;
          }
          syncPeqBandRowDomInPlace(hit.stageIdx, hit.bandIdx);
          recalculateAll();
          closeEqDotTypeMenu();
        });
      });

      menu.classList.remove("hidden");
      const menuW = menu.offsetWidth || 180;
      const menuH = menu.offsetHeight || 260;
      const left = Math.max(8, Math.min(rect.width - menuW - 8, mx + 8));
      const top = Math.max(8, Math.min(rect.height - menuH - 8, my + 8));
      menu.style.left = `${left}px`;
      menu.style.top = `${top}px`;
    }

    document.addEventListener("pointerdown", (e) => {
      const menu = document.getElementById("eqDotTypeMenu");
      if (menu && !menu.classList.contains("hidden") && !menu.contains(e.target) && e.target !== frCanvas) {
        closeEqDotTypeMenu();
      }
    });
    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape") closeEqDotTypeMenu();
      if ((e.key === "Delete" || e.key === "Backspace") && hoveredEqHandle && !eqDragState.active) {
        if (e.target.closest("input, select, textarea")) return;
        e.preventDefault();
        deleteEqHandle(hoveredEqHandle);
      }
    });

    frCanvas.addEventListener("pointerdown", (e) => {
      const rect = frCanvas.getBoundingClientRect();
      const { pad, plotW, plotH } = getPlotGeometry(rect);
      const mx = e.clientX - rect.left;
      const my = e.clientY - rect.top;
      const inPlot = mx >= pad.left && mx <= pad.left + plotW && my >= pad.top && my <= pad.top + plotH;

      closeEqDotTypeMenu();

      if (e.button === 2 && inPlot) {
        const hit = hitTestMainCorrectionsHandle(mx, my, rect);
        if (hit) {
          suppressNextContextMenu = true;
          openEqDotTypeMenu(hit, mx, my, rect);
          return;
        }
      }

      const wantsPan =
        state.graphToolMode === "pan" ||
        e.button === 1 ||
        e.button === 2 ||
        e.altKey ||
        !inPlot;

      if (!wantsPan && e.button === 0 && inPlot) {
        const cursorFreq = (typeof appGraphXToFreq === "function") ? appGraphXToFreq(mx, state.fMin, state.fMax, rect.width) : null;
        const cursorDb = (typeof appGraphYToDb === "function") ? appGraphYToDb(my, state.yMin, state.yMax, rect.height) : null;
        if (cursorFreq === null || cursorDb === null) return;

        const hit = hitTestMainCorrectionsHandle(mx, my, rect);
        eqDragState.shelfType = (hit ? hit.f0 : cursorFreq) < 632 ? "ls" : "hs";
        if (hit) {
          eqDragState.active = true;
          eqDragState.isNew = false;
          eqDragState.stageIdx = hit.stageIdx;
          eqDragState.bandIdx = hit.bandIdx;
          eqDragState.startX = mx;
          eqDragState.startY = my;
          eqDragState.startDb = cursorDb;
          eqDragState.startGain = hit.g0;
          eqDragState.moved = false;
          eqDragState.qChanged = false;
          eqDragState.snapshot = null;
        } else {
          const alloc = allocateMainCorrectionsBand(cursorFreq);
          eqDragState.active = true;
          eqDragState.isNew = true;
          eqDragState.stageIdx = alloc.stageIdx;
          eqDragState.bandIdx = alloc.bandIdx;
          eqDragState.startX = mx;
          eqDragState.startY = my;
          // A new node takes the gain under the cursor.
          eqDragState.startDb = 0.0;
          eqDragState.startGain = 0.0;
          eqDragState.moved = false;
          eqDragState.qChanged = false;
          eqDragState.snapshot = alloc.snapshot;
        }
        if (e.shiftKey) {
          setEqBandShelf(state.preset.pipeline[eqDragState.stageIdx].parameters, eqDragState.bandIdx, eqDragState.shelfType);
          syncPeqBandRowDomInPlace(eqDragState.stageIdx, eqDragState.bandIdx);
        }

        frCanvas.setPointerCapture(e.pointerId);
        recalculateAll();
        return;
      }

      if (e.button === 2) suppressNextContextMenu = true;
      isDraggingCanvas = true;
      dragStartX = e.clientX;
      dragStartY = e.clientY;
      dragStartLogMin = Math.log10(state.fMin);
      dragStartLogMax = Math.log10(state.fMax);
      dragStartYMin = state.yMin;
      dragStartYMax = state.yMax;
      frCanvas.setPointerCapture(e.pointerId);
    });

    function processCanvasPointerMove(e) {
      canvasMoveRafPending = false;
      if (!e) return;
      const rect = frCanvas.getBoundingClientRect();
      const { pad, plotW, plotH } = getPlotGeometry(rect);
      const mx = e.clientX - rect.left;
      const my = e.clientY - rect.top;

      if (eqDragState.active) {
        if (Math.hypot(mx - eqDragState.startX, my - eqDragState.startY) > 3) eqDragState.moved = true;
        // A click or double-click must not nudge the node.
        if (!eqDragState.moved) return;
        const stage = state.preset?.pipeline?.[eqDragState.stageIdx];
        if (stage && stage.parameters) {
          const p = stage.parameters;
          const b = eqDragState.bandIdx;
          const rustFreqDrag = (typeof appGraphXToFreq === "function")
            ? appGraphXToFreq(
                Math.max(pad.left, Math.min(pad.left + plotW, mx)),
                state.fMin, state.fMax, rect.width) : null;
          if (rustFreqDrag === null) return;
          const clampedFreq = Math.max(20, Math.min(20000, rustFreqDrag));
          const cleanFreq = clampedFreq < 100 ? Math.round(clampedFreq * 2) / 2 : Math.round(clampedFreq);

          const cursorDb = (typeof appGraphYToDb === "function")
            ? appGraphYToDb(
                Math.max(pad.top - 0.25 * plotH, Math.min(pad.top + 1.25 * plotH, my)),
                state.yMin, state.yMax, rect.height) : null;
          if (cursorDb === null) return;
          const deltaDb = cursorDb - eqDragState.startDb;
          const newGain = Math.max(-30, Math.min(30, Math.round((eqDragState.startGain + deltaDb) * 10) / 10));

          p[`f${b}`] = cleanFreq;
          p[`g${b}`] = newGain;
          p[`e${b}`] = true;
          if (e.shiftKey) setEqBandShelf(p, b, eqDragState.shelfType);

          syncPeqBandRowDomInPlace(eqDragState.stageIdx, b);
          recalculateAll();
        }
        return;
      }

      if (isDraggingCanvas) {
        const dx = e.clientX - dragStartX;
        const dy = e.clientY - dragStartY;
        const rustPan = (typeof appGraphPan === "function")
          ? appGraphPan(Math.pow(10, dragStartLogMin), Math.pow(10, dragStartLogMax), dragStartYMin, dragStartYMax, dx, dy, plotW, plotH)
          : null;
        if (rustPan) {
          state.fMin = rustPan[0];
          state.fMax = rustPan[1];
          state.yMin = rustPan[2];
          state.yMax = rustPan[3];
        }
        renderCanvas();
        return;
      }

      const tooltip = document.getElementById("hoverTooltip");
      if (mx < pad.left || mx > pad.left + plotW || my < pad.top || my > pad.top + plotH || !state.computed) {
        state.hoverIdx = -1;
        hoveredEqHandle = null;
        tooltip.classList.add("hidden");
        renderCanvas();
        return;
      }

      hoveredEqHandle = hitTestMainCorrectionsHandle(mx, my, rect);
      frCanvas.style.cursor = hoveredEqHandle ? "move" : state.graphToolMode === "eq" ? "crosshair" : "grab";

      const hoverF = (typeof appGraphXToFreq === "function") ? appGraphXToFreq(mx, state.fMin, state.fMax, rect.width) : null;
      if (hoverF === null) return;
      let bestIdx = Math.round((Math.log(hoverF / 20.0) / Math.log(1000.0)) * (GRID_SIZE - 1));
      bestIdx = Math.max(0, Math.min(GRID_SIZE - 1, bestIdx));
      state.hoverIdx = bestIdx;
      const comp = state.computed;
      const f = freqGrid[bestIdx];
      document.getElementById("ttFreq").textContent = f >= 1000 ? `${(f / 1000).toFixed(2)} kHz` : `${f.toFixed(1)} Hz`;

      const fmt = (v) => `${v >= 0 ? "+" : ""}${v.toFixed(2)} dB`;
      const tgtDb = comp.targetCurve[bestIdx];
      const boundsDb = typeof TARGET_BOUNDS_DB === "number" ? TARGET_BOUNDS_DB : 2.5;
      document.getElementById("ttRows").innerHTML = `
        <div class="flex justify-between gap-4"><span class="text-cyan-400">Final Left:</span><span class="text-white font-semibold">${fmt(comp.finalL[bestIdx])}</span></div>
        <div class="flex justify-between gap-4"><span class="text-orange-400">Final Right:</span><span class="text-white font-semibold">${fmt(comp.finalR[bestIdx])}</span></div>
        <div class="flex justify-between gap-4"><span class="text-purple-300">Net DSP+BRIR:</span><span>${fmt(comp.netDspL[bestIdx])} / ${fmt(comp.netDspR[bestIdx])}</span></div>
        <div class="flex justify-between gap-4"><span class="text-emerald-300">${getActiveSpeakerTargetLabel()}:</span><span>${fmt(tgtDb)}</span></div>
        ${state.visibleCurves.targetBounds !== false ? `<div class="flex justify-between gap-4"><span class="text-emerald-200/70">Target Bounds (&plusmn;${boundsDb} dB):</span><span>${fmt(tgtDb - boundsDb)} / ${fmt(tgtDb + boundsDb)}</span></div>` : ""}
      `;
      tooltip.classList.remove("hidden");
      renderCanvas();
    }

    frCanvas.addEventListener("pointermove", (e) => {
      latestCanvasPointerEvent = { clientX: e.clientX, clientY: e.clientY, shiftKey: e.shiftKey };
      if (!canvasMoveRafPending) {
        canvasMoveRafPending = true;
        requestAnimationFrame(() => { if (canvasMoveRafPending) processCanvasPointerMove(latestCanvasPointerEvent); });
      }
    }, { passive: true });

    function finishEqDrag() {
      if (!eqDragState.active) return;
      const { isNew, stageIdx, bandIdx, moved, qChanged, snapshot } = eqDragState;
      const stage = state.preset?.pipeline?.[stageIdx];
      const p = stage?.parameters;
      const finalGain = p ? Number(p[`g${bandIdx}`]) || 0 : 0;

      eqDragState.active = false;
      eqDragState.snapshot = null;

      if (isNew && !moved && !qChanged && Math.abs(finalGain) < 0.05) {
        rollbackMainCorrectionsAllocation(stageIdx, bandIdx, snapshot);
        return;
      }

      renderCanvas();
    }

    frCanvas.addEventListener("pointerup", () => {
      // Apply a move still waiting for its frame, or a quick drag loses its end.
      if (canvasMoveRafPending) processCanvasPointerMove(latestCanvasPointerEvent);
      finishEqDrag();
      isDraggingCanvas = false;
    });
    frCanvas.addEventListener("pointercancel", () => {
      finishEqDrag();
      isDraggingCanvas = false;
    });
    frCanvas.addEventListener("pointerleave", () => {
      if (!eqDragState.active) {
        isDraggingCanvas = false;
        hoveredEqHandle = null;
        state.hoverIdx = -1;
        document.getElementById("hoverTooltip").classList.add("hidden");
        renderCanvas();
      }
    });
    // Double-click deletes a node, or resets the view on empty graph.
    frCanvas.addEventListener("dblclick", (e) => {
      const rect = frCanvas.getBoundingClientRect();
      const hit = hitTestMainCorrectionsHandle(e.clientX - rect.left, e.clientY - rect.top, rect);
      if (hit) deleteEqHandle(hit);
      else resetGraphView();
    });

