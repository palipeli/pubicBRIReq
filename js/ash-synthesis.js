    // Result of the stages before the EQ design, kept for the next generation
    // (the matching channels stay resident in the main-thread core).
    let ashPrepared = null;

    // Drop the reuse caches and the WebGPU device after two minutes without
    // a generation.
    let ashReuseTimer = null;
    function scheduleAshReuseRelease() {
      clearTimeout(ashReuseTimer);
      ashReuseTimer = setTimeout(() => {
        if (document.getElementById("ashSynthesizeBtn")?.disabled) { scheduleAshReuseRelease(); return; }
        ashPrepared = ashRoomCache = ashTargetFirCache = null;
        releaseAshDatasetCaches();
        if (typeof ashWebGpu !== "undefined") ashWebGpu.stop();
      }, 120000);
    }

    // Zero-pad to n_fft, normalize_brir_band, fade window, early-reflection
    // delay (upstream order). Returns { sectorChs: [nSec][2], customRoomChs: [4] },
    // one of them null; custom WAV/SOFA rooms are a documented deviation.
    let ashRoomCache = null; // { room, key, prepared }
    async function prepareAshRoom(room, p, workerSession) {
      const fs = 44100;
      const key = JSON.stringify([p.nFft, p.fadeStartMs, p.erDelaySmp, room.sofa ? [p.flAzDeg, p.frAzDeg] : null]);
      if (ashRoomCache && ashRoomCache.room === room && ashRoomCache.key === key) return ashRoomCache.prepared;
      await ensureRoomSectorsLoaded(room);
      if (room.sofa && !room.sofa.irFlat) await ensureSofaIrLoaded(room.sofa);
      const padded = (src, srcFs) => {
        const a = new Float32Array(p.nFft);
        const s = src.length && srcFs && srcFs !== fs ? resampleExactMainWasm(src, srcFs, fs) : src;
        if (!s) throw new Error("ash-core unavailable (room resample)");
        a.set(s.subarray(0, Math.min(s.length, p.nFft)));
        return a;
      };
      let sectorChs = null, customRoomChs = null;
      if (room.sectors && room.sectors.length) {
        sectorChs = room.sectors.map((pair) => pair.map((ch) => padded(ch, room.fs)));
      } else if (room.channels) {
        customRoomChs = [0, 1, 2, 3].map((c) => padded(room.channels[c] || room.channels[0], room.fs));
      } else if (room.sofa) {
        const rs = room.sofa;
        customRoomChs = [p.flAzDeg, p.frAzDeg].flatMap((azDeg) => {
          const idx = sofaFindNearestDirectionAsh(rs.sourcePositions, rs.nMeasurements, azDeg, 0, null);
          return [0, 1].map((c) => {
            const base = (idx * rs.nReceivers + Math.min(c, rs.nReceivers - 1)) * rs.irLen;
            return padded(Float64Array.from({ length: rs.irLen }, (_, i) => Number(rs.irFlat[base + i]) || 0), rs.fs);
          });
        });
      }
      const chs = sectorChs ? sectorChs.flat() : customRoomChs;
      if (chs) {
        await workerSession.normalizeBrirBand(chs, fs, p.nFft, 600, 1400, 10000);
        for (const ch of chs) {
          if (!fadeDelayWasm(ch, p.fadeWin, p.erDelaySmp)) throw new Error("ash-core unavailable (room fade/delay)");
        }
      }
      const prepared = { sectorChs, customRoomChs };
      ashRoomCache = { room, key, prepared };
      return prepared;
    }

    // Force symmetry — upstream in-place hemisphere copy semantics.
    function mirrorAshGrid(grid, left) {
      const totalAz = 72, half = Math.trunc(totalAz / 2);
      const tmp = new Float32Array(ASH_TOTAL_SAMPLES_HRIR);
      for (const row of grid) {
        for (let azim = 0; azim < totalAz; azim++) {
          if (!(left ? azim <= half : (azim >= half || azim === 0))) continue;
          const azMirror = (totalAz - azim) % totalAz;
          for (const [src, dst] of [["R", "L"], ["L", "R"]]) {
            tmp.set(row[azMirror][src]);
            row[azim][dst].set(tmp);
          }
        }
      }
    }

    // Room target, driver ear, HP roll-off and loudness FIRs as one filter.
    let ashTargetFirCache = null;
    function ashTargetFir(parts) {
      const used = parts.filter((p) => p && p.length > 1);
      const c = ashTargetFirCache;
      if (c && c.used.length === used.length && c.used.every((p, i) => p === used[i])) return c.fir;
      const fir = Float32Array.from(used.length ? used.reduce((acc, p) => convolveF32MainWasm(acc, p)) : []);
      ashTargetFirCache = { used, fir };
      return fir;
    }

    /**
     * ASH-Toolset binaural BRIR synthesis — 1:1 port of upstream
     * brir_generation.generate_integrated_brir (spatial_res Low/Medium/High)
     * + brir_export.export_brir true-stereo scaling, at native 44.1 kHz
     * (CN.FS / CN.N_FFT). The UI sample-rate select is the EXPORT rate:
     * upstream resamples only the final scaled/cropped true-stereo WAV.
     * Canonical target is upstream GUI-cold semantics (SOFA-built HRIR
     * datasets; precompiled NPY only for gdrive_url_high listeners).
     * Documented local deviations: custom room WAV/SOFA inputs (upstream
     * equivalent is AS-Import sector datasets), local bk1974/tilt1db room
     * targets, and baked-in LF suppression of precompiled ASH NPY listeners
     * for anechoic spaces (upstream GUI rebuilds those from SOFA).
     */
    async function synthesizeAsh4chBrir(opts = null) {
      const captureDirs = Array.isArray(opts?.captureDirs) && opts.captureDirs.length ? opts.captureDirs : null;
      let captureResult = null;
      const tStart = performance.now();
      const progWrap = document.getElementById("ashSynthProgressWrap");
      const progBar = document.getElementById("ashSynthProgressBar");
      const stageTxt = document.getElementById("ashSynthStageText");
      const timerTxt = document.getElementById("ashSynthTimerText");
      const synBtn = document.getElementById("ashSynthesizeBtn");
      let workerSession = null;
      let lastYieldAt = tStart;
      const yieldUi = () => {
        const now = performance.now();
        if (now - lastYieldAt < 50) return Promise.resolve();
        lastYieldAt = now;
        // Not setTimeout: nested timers are clamped to 4 ms each.
        return new Promise((r) => {
          const { port1, port2 } = new MessageChannel();
          port1.onmessage = () => { port1.close(); r(); };
          port2.postMessage(0);
        });
      };
      // Progress DOM writes are throttled to ~10 fps: worker progress ticks
      // arrive far more often, and every write forced style/layout work on
      // the main thread (the Tailwind observer re-scans on each mutation —
      // the top main-thread cost during generation in heap/CPU traces).
      // The final 100% update always flushes.
      let lastProgDomAt = 0;
      let pendingProg = null;
      const flushProgDom = () => {
        if (!pendingProg) return;
        const { pct, label } = pendingProg;
        pendingProg = null;
        lastProgDomAt = performance.now();
        if (progWrap) progWrap.classList.remove("hidden");
        const sec = ((lastProgDomAt - tStart) / 1000).toFixed(1);
        if (progBar) progBar.style.width = `${Math.min(100, Math.max(0, pct))}%`;
        if (stageTxt) stageTxt.textContent = label;
        if (timerTxt) timerTxt.textContent = `${sec}s (${Math.round(pct)}%)`;
      };
      const updateProg = async (pct, label) => {
        pendingProg = { pct, label };
        if (pct >= 100 || performance.now() - lastProgDomAt >= 100) flushProgDom();
        try { if (opts && typeof opts.onProgress === "function") opts.onProgress(Math.min(100, Math.max(0, pct)) / 100, label); } catch (_) {}
        await yieldUi();
      };
      const db2mag = (v) => Math.pow(10.0, v / 20.0);
      const fs = 44100; // CN.FS — upstream synthesis rate, always

      if (synBtn) synBtn.disabled = true;
      try {
        const exportFs = parseInt(document.getElementById("ashSampleRateSelect").value, 10) || 44100;
        // Parameter domains mirror the upstream GUI widgets (clamps in __main__.py).
        const clampNum = (v, lo, hi, dflt) => (isFinite(v) ? Math.max(lo, Math.min(hi, v)) : dflt);
        const firLen = Math.trunc(clampNum(parseInt(document.getElementById("advGeneralFirLen").value, 10), 256, 8192, 4096));
        const directGainDbRaw = parseFloat(document.getElementById("ashDirectGainSlider").value) || 0;
        const spatialResEl = document.getElementById("advSpatialRes");
        const spatialRes = clampNum(spatialResEl ? parseInt(spatialResEl.value, 10) : 0, 0, 2, 0);
        // Per-speaker export config (upstream fde_* defaults: FL az -30/elev 0/gain 0, FR +30/0/0).
        const readSpk = (azId, elId, gId, azDflt) => ({
          azDeg: clampNum(parseInt(document.getElementById(azId)?.value, 10), 0, 355, azDflt),
          elevDeg: clampNum(parseInt(document.getElementById(elId)?.value, 10), -60, 60, 0),
          gainDb: clampNum(parseFloat(document.getElementById(gId)?.value), -100, 20, 0)
        });
        const spkFl = readSpk("ashFlAzimSelect", "ashFlElevSelect", "ashFlGainInput", 30);
        const spkFr = readSpk("ashFrAzimSelect", "ashFrElevSelect", "ashFrGainInput", 330);
        const forceSym = document.getElementById("advForceSymmetry").value;
        const directPol = document.getElementById("advDirectPolarity").value;
        const lfNoiseSupp = document.getElementById("advLfNoiseSupp").checked;
        const suppCutoffHz = Math.max(20, Math.min(200, parseFloat(document.getElementById("advSuppCutoff").value) || 120));
        const zeroPhaseSupp = document.getElementById("advZeroPhaseSupp").checked;
        const earlyReflDelayRaw = parseFloat(document.getElementById("advEarlyReflDelay").value);
        const earlyReflDelayMs = Math.round(clampNum(earlyReflDelayRaw, 0, 10, 0.5) * 10) / 10;
        const hrtfDfCalMode = document.getElementById("advDfCalib").value; // upstream hrtf_df_cal_mode
        const calibMethod = document.getElementById("advCalibMethod")?.value || "Min. Phase FIR - Enhanced";
        const calibFactorRaw = parseFloat(document.getElementById("advCalibFactor").value);
        const calibFactor = clampNum(calibFactorRaw, 0, 1, 1.0);
        const calibSmoothN = Math.trunc(clampNum(parseInt(document.getElementById("advCalibSmoothN").value, 10), 1, 48, 6));
        const calibLowHz = clampNum(parseFloat(document.getElementById("advCalibLowHz").value), 1, 500, 10);
        const calibHighHz = clampNum(parseFloat(document.getElementById("advCalibHighHz").value), 5000, 22050, 19500);
        const tailCropDb = Math.round(clampNum(parseFloat(document.getElementById("advTailCropDb").value), -120, -60, -90.0) * 10) / 10;
        const maxOutLen = Math.trunc(clampNum(parseInt(document.getElementById("advMaxOutLen").value, 10), 128, 131072, 131072));
        const zeroPhaseLfExt = document.getElementById("advZeroPhaseLfExt").checked;
        const lfExt = document.getElementById("ashLfExtSelect").value;
        const lfXover = parseFloat(document.getElementById("ashLfXoverSlider").value) || 0;
        const roomTarget = document.getElementById("ashRoomTargetSelect").value;

        // ---- Start the worker session and EQ/LF prefetches up front so
        // worker spawn + importScripts + cache latency overlap listener /
        // room staging instead of serializing after it (cold first
        // Generate after a hard reload). The finally block releases the
        // session on the early returns below. Prefetch failures still
        // surface (fail-closed) when awaited at their stages.
        // When the last result is still on the GPU, one worker (spectra) will
        // most likely do; the full set is claimed later if not.
        const gpu = typeof ashWebGpu !== "undefined" && ashWebGpu.ready() ? ashWebGpu : null;
        const gpuReuseLikely = Boolean(gpu && ashPrepared && gpu.holds(ashPrepared) && !captureDirs);
        workerSession = typeof createAshWorkerSession === "function" ? createAshWorkerSession(gpuReuseLikely ? 1 : undefined) : null;
        if (!workerSession || workerSession.failed) throw new Error("ASH WASM worker session unavailable (ash-core required)");
        const eqFirPrefetch = {
          room: fetchAshEqFir("room", roomTarget),
          pinna: fetchAshEqFir("pinna", document.getElementById("ashDriverEarSelect").value),
          elf: fetchAshEqFir("elf", document.getElementById("ashLoudnessSelect").value),
          lfComp: fetchAshHpRolloffFir(document.getElementById("ashHpRolloffCheck").checked)
        };
        for (const p of Object.values(eqFirPrefetch)) p.catch(() => {});
        const lfBrirPrefetch = lfXover >= 8 && lfExt !== "none" ? fetchAshLfBrir(lfExt) : null;
        if (lfBrirPrefetch) lfBrirPrefetch.catch(() => {});

        // ---- Ensure listener + room data are loaded for current selections
        await updateProg(3, "Loading listener HRTF dataset...");
        const lType = document.getElementById("ashListenerTypeSelect").value;
        if (lType !== "user_sofa") {
          const list = lType === "human" ? ashState.datasets.human : ashState.datasets.dummy;
          const dsId = document.getElementById("ashDatasetSelect").value;
          const ds = list.find((d) => d.id === dsId) || list[0];
          const lIdx = parseInt(document.getElementById("ashListenerSelect").value, 10);
          const listener = ds?.listeners?.[lIdx];
          const have = ashState.loadedListenerSofa;
          if (listener && (!have || !String(have.loadedListenerKey || "").startsWith(listener.id + "|"))) {
            await fetchSelectedListenerSofa();
          }
        }
        const sofa = ashState.loadedListenerSofa;
        if (!sofa) {
          showToast("No listener HRTF loaded — select a listener (or upload a .sofa) and generate again.", "error");
          return;
        }
        const selectedSpaceId = document.getElementById("ashSpaceSelect").value;
        if (!ashState.loadedRoomIr || ashState.loadedRoomIr.id !== selectedSpaceId) {
          await fetchSelectedRoomFile();
        }
        const room = ashState.loadedRoomIr || { id: "AS-148", name: "Anechoic Chamber - AS-148", rt60: 0, channels: null };
        const spaceRec = ashState.spaces.find((s) => s.id === selectedSpaceId) || null;
        const measRt60Ms = Math.round((room.rt60 || 0) * 1000);
        if (measRt60Ms > 0 && !room.channels && !room.sectors && !room.sofa) {
          showToast(`Room data for ${room.name} is unavailable (fetch failed?) — generation aborted.`, "error");
          return;
        }
        // Upstream: short mode if space in AC_SPACE_LIST_LOWRT60 else long mode
        const nFft = spaceRec && spaceRec.lowRt60 === false ? 131072 : 65536;
        const orderCrossover = (spaceRec && spaceRec.orderCrossover) || 9;
        const fadeStartMs = (spaceRec && spaceRec.fadeStart) || 0;

        // ---- Stage 1/2: HRIR grid dataset (upstream load_hrirs_list +
        // sofa_workflow_new_dataset). Anechoic spaces: upstream GUI disables
        // HRIR LF suppression for that generation (name contains "anechoic").
        await updateProg(8, "Stage 1/6: Building HRIR grid dataset (25x72)... ");
        const isAnechoicSpace = /anechoic/i.test(spaceRec?.name || room.name || "");
        const hrirPreprocessed = Boolean(sofa.ashPreprocessed);
        const lfSuppression = lfNoiseSupp && !isAnechoicSpace && !hrirPreprocessed;
        const core = await initAshMainCore();
        if (!core) throw new Error("ASH WASM core unavailable (ash-core required)");

        // Direct gain (GUI %.1f rounding, then generation round 2dp, clamp +-10 dB)
        let directGainDb = Math.round(Math.round(directGainDbRaw * 10) / 10 * 100) / 100;
        directGainDb = Math.max(-10, Math.min(10, directGainDb));
        // Polarity: catalog flip already applied at fetch; net flip per mode
        const fetchFlipApplied = Boolean(sofa.catalogFlipApplied);
        let globalFlip = false;
        if (directPol === "Reversed" || directPol === "Invert") globalFlip = !fetchFlipApplied;
        else if (directPol === "Original") globalFlip = fetchFlipApplied;
        const gridScale = db2mag(directGainDb) * (globalFlip ? -1 : 1);
        const flAzIdx = Math.trunc(spkFl.azDeg / 5) * 5;
        const frAzIdx = Math.trunc(spkFr.azDeg / 5) * 5;
        const fbFiltering = zeroPhaseLfExt || lfXover < 45;
        const useSub = lfXover >= 8 && lfExt !== "none";
        const erDelaySmp = Math.trunc((earlyReflDelayMs / 1000) * fs);
        const processElevs = ashProcessElevs(spatialRes);
        const postGrid = ashPostGrid(spatialRes);
        const dfNf = 65536, dfHalf = (dfNf >> 1) + 1;

        // Everything up to the DF average depends only on these inputs; when
        // none changed since the last generation, only the EQ design, peak
        // and export below run again.
        const subRows = useSub ? await (lfBrirPrefetch || fetchAshLfBrir(lfExt)) : null;
        if (useSub && !subRows) throw new Error(`ASH LF-extension dataset unavailable for ${lfExt} — generation aborted (fail-closed).`);
        const prepRefs = [sofa, room, subRows];
        const prepKey = JSON.stringify([
          document.getElementById("ashDirCorrectionSelect").value, lfSuppression, suppCutoffHz, zeroPhaseSupp, hrirPreprocessed,
          gridScale, forceSym, nFft, measRt60Ms > 0, fadeStartMs, erDelaySmp, flAzIdx, frAzIdx, spkFl.azDeg, spkFr.azDeg,
          spkFl.elevDeg, spkFr.elevDeg, useSub ? [lfXover, orderCrossover, fbFiltering] : null, spatialRes, tailCropDb]);
        let prep = ashPrepared;
        const reuse = Boolean(prep) && prep.key === prepKey && prep.refs.every((ref, i) => ref === prepRefs[i]);
        const allWorkers = !reuse || Boolean(captureDirs) || !(gpu && gpu.holds(prep));
        if (allWorkers && gpuReuseLikely) {
          workerSession.release();
          workerSession = createAshWorkerSession();
          if (!workerSession || workerSession.failed) throw new Error("ASH WASM worker session unavailable (ash-core required)");
        }

        // Worker state is staged without waiting: each worker handles its
        // messages in order, and `staged` is awaited before results are used.
        const staged = [];
        const stage = (p) => { p.catch(() => {}); staged.push(p); };
        const neededEis = [...new Set([...processElevs, ...postGrid.elevs,
          ...(captureDirs || []).map((d) => clampNum(Number(d.elevDeg), -60, 60, 0))].map((e) => Math.trunc((e + 60) / 5)))];
        const roomPayload = () => ({ ...prep.room, flAzDeg: spkFl.azDeg, frAzDeg: spkFr.azDeg, nFft });
        const stageRoom = () => {
          stage(workerSession.setRoom(roomPayload()));
          stage(workerSession.setLf(prep.lf));
        };
        let gridStaged = false;
        const stageGrid = () => {
          if (!gridStaged) stage(workerSession.setGridShards(prep.grid, neededEis));
          gridStaged = true;
        };

        if (reuse) {
          if (allWorkers) { stageRoom(); stageGrid(); }
        } else {
          ashPrepared = null;
          prep = { key: prepKey, refs: prepRefs };
          const builtPromise = buildAshHrirGridDataset(sofa, {
            dirFixUi: document.getElementById("ashDirCorrectionSelect").value,
            lfSuppression,
            suppCutoffHz,
            suppZeroPhase: zeroPhaseSupp,
            preprocessed: hrirPreprocessed,
            workerSession,
            onProgress: async (frac, label) => { await updateProg(8 + frac * 16, label); }
          });
          // ---- Room preparation is independent of the HRIR grid, so it runs
          // while the workers build that.
          const fadeWin = buildAshFadeWindow(nFft, fadeStartMs, fs);
          const [built, roomPrep] = await Promise.all([
            builtPromise,
            measRt60Ms > 0
              ? prepareAshRoom(room, { nFft, fadeStartMs, fadeWin, erDelaySmp, flAzDeg: spkFl.azDeg, frAzDeg: spkFr.azDeg }, workerSession)
              : { sectorChs: null, customRoomChs: null }
          ]);
          prep.room = roomPrep;
          prep.ctf = built.ctf;
          const grid = prep.grid = built.grid; // [25 elev][72 azim] {L,R} 256 smp @44100
          if (gridScale !== 1) {
            const gf = grid._flat;
            for (let i = 0; i < gf.length; i++) gf[i] *= gridScale;
          }
          if (forceSym === "Mirror Left" || forceSym === "Mirror Right") mirrorAshGrid(grid, forceSym === "Mirror Left");

          // Custom-room deviation: a 4ch WAV/SOFA room has only FL/FR ear pairs,
          // so every direction takes the nearer speaker's pair. This keeps the
          // DF-calibration and post-peak grids consistent with the TS sum
          // (previously they excluded the custom room entirely).
          const circDistDeg = (a, b) => { const x = Math.abs((((a - b) % 360) + 360) % 360); return Math.min(x, 360 - x); };
          const roomPairForAz = (azDeg) => {
            const { sectorChs, customRoomChs: cr } = roomPrep;
            if (sectorChs) return sectorChs[ashRoomSectorIdx(azDeg, sectorChs.length)];
            if (cr) return circDistDeg(azDeg, spkFl.azDeg) <= circDistDeg(azDeg, spkFr.azDeg) ? cr.slice(0, 2) : cr.slice(2);
            return null;
          };

          // ---- True-stereo channels (upstream fde FL/FR elev/azim), LF level
          // alignment, LF-extension (sub) integration and crop index. Upstream
          // always uses the elev0/az30 LL sample for LF division, sub
          // alignment and crop, regardless of the exported positions.
          await updateProg(34, "Stage 4/6: Integrating HRIRs and reverberation...");
          const n256 = ASH_TOTAL_SAMPLES_HRIR;
          const cells = new Float32Array(5 * n256);
          const roomFlat = roomPairForAz(0) ? new Float32Array(5 * nFft) : null;
          [[spkFl.elevDeg, flAzIdx, 0], [spkFr.elevDeg, frAzIdx, 2], [0, 30, 4]].forEach(([elevDeg, azDeg, c]) => {
            const cell = grid[Math.trunc((elevDeg + 60) / 5)][Math.trunc(azDeg / 5)];
            const pair = roomPairForAz(azDeg);
            cells.set(cell.L, c * n256);
            if (pair) roomFlat.set(pair[0], c * nFft);
            if (c === 4) return;
            cells.set(cell.R, (c + 1) * n256);
            if (pair) roomFlat.set(pair[1], (c + 1) * nFft);
          });
          const lfOrder = fbFiltering ? Math.max(1, Math.trunc(orderCrossover / 2)) : orderCrossover;
          const sos = useSub ? [
            designButterworthMainWasm(lfXover, fs, Math.max(1, Math.trunc(orderCrossover / 2)), false), // alignment
            designButterworthMainWasm(lfXover, fs, lfOrder, false),
            designButterworthMainWasm(lfXover, fs, lfOrder, true)
          ] : [[], [], []];
          if (!sos.every(Boolean)) throw new Error("ash-core unavailable (Butterworth design)");
          let subIr = null;
          withAshMainHeap((ex, heap) => {
            let subPtr = 0;
            if (useSub) {
              const sub = new Float32Array(2 * nFft);
              const avail = Math.min(65536, subRows[0].length, nFft); // upstream CN.N_FFT fill quirk
              for (let c = 0; c < 2; c++) sub.set(subRows[c].subarray(0, avail), c * nFft);
              subPtr = heap.put(sub);
            }
            const flat = Float64Array.from(sos.flat().flatMap((q) => [q.b0, q.b1, q.b2, q.a1, q.a2]));
            const outPtr = heap.out(Float64Array, 2);
            ex.ts_stage(heap.put(cells), roomFlat ? heap.put(roomFlat) : 0, subPtr, heap.put(fadeWin), heap.put(flat),
              sos[0].length, sos[1].length, sos[2].length, fbFiltering ? 1 : 0, lfXover, nFft, tailCropDb, outPtr);
            [prep.avgMagB, prep.cropIndex] = heap.read(Float64Array, outPtr, 2);
            if (useSub) subIr = heap.read(Float32Array, ex.ts_sub_ptr(), 2 * nFft);
          });
          prep.lf = {
            subIr, hpSos: useSub ? sos[2] : null, fbFiltering, subActive: useSub,
            invAvgB: prep.avgMagB > 0 ? 1.0 / prep.avgMagB : 1.0
          };

          // ---- Integrated DF calibration over the exact process grid: WebGPU
          // when available, otherwise tiled over the ash-core workers (each
          // holding only its own azimuths of the grid).
          await updateProg(58, "Stage 5/6: Integrated DF calibration (648-dir grid)...");
          stageRoom();
          if (gpu) {
            try {
              prep.avgDb = await gpu.calibrate(prep, workerSession, processElevs, roomPayload());
            } catch (err) {
              console.warn("WebGPU calibration failed, using WASM:", err);
            }
          }
          if (!prep.avgDb) {
            const dfProgress = (frac, label) => {
              updateProg(58 + Math.round(14 * frac), label || "Stage 5/6: Integrated DF calibration (648-dir grid)...").catch(() => {});
            };
            stageGrid();
            try { prep.avgDb = await workerSession.dfCalibMean(processElevs); } catch (_) {}
            if (!prep.avgDb) {
              // Elevation-partitioned fallback: needs the whole grid and room.
              await workerSession.setRoom({ ...roomPayload(), replicate: true });
              await workerSession.setGrid(grid, neededEis);
              const elevResults = await workerSession.dfCalib(processElevs, dfProgress);
              if (!elevResults || elevResults.some((r) => !r)) throw new Error("ASH DF calibration failed in worker");
              const avgDb = prep.avgDb = new Float64Array(dfHalf);
              for (const res of elevResults) for (let b = 0; b < dfHalf; b++) avgDb[b] += res[b] / elevResults.length;
            }
          }
          ashPrepared = prep;
        }
        await Promise.all(staged);
        const { ctf, avgMagB } = prep;

        // ---- Crop length from the post-LF LL sample (upstream order)
        let cropSamples = prep.cropIndex;
        {
          let outMax = measRt60Ms <= 0 ? 512 : measRt60Ms <= 400 ? 33075 : measRt60Ms <= 1250 ? 64500 : measRt60Ms <= 1500 ? 99225 : 127890;
          if (outMax > nFft) outMax = Math.max(nFft, 4000);
          if (cropSamples < 2000 || cropSamples > outMax) cropSamples = outMax;
          if (cropSamples > maxOutLen) cropSamples = maxOutLen;
        }

        // ---- EQ FIR: DF average -> level ends -> 1/12- and 1/N-octave
        // smoothing -> inverse -> minimum phase -> target/ear/loudness FIRs.
        const [roomTargetFir, pinnaFir, lfCompFir, elfFir] = await Promise.all(
          [eqFirPrefetch.room, eqFirPrefetch.pinna, eqFirPrefetch.lfComp, eqFirPrefetch.elf]);
        if (!pinnaFir || !elfFir) throw new Error("ASH EQ dataset missing (driver-ear/loudness FIR) — generation aborted (fail-closed).");
        const targetFir = ashTargetFir([roomTargetFir, pinnaFir, lfCompFir, elfFir]);
        // HRIR CTF reversal modes (upstream hrtf_df_cal_mode)
        let ctfDb = null;
        if (hrtfDfCalMode === "Retain Diffuse-field" || hrtfDfCalMode === "Retain and level spectrum ends") {
          ctfDb = (hrtfDfCalMode === "Retain Diffuse-field" ? ctf && ctf.plainDb : ctf && ctf.leDb) || null;
          if (!ctfDb) showToast("CTF retain mode needs a SOFA-built HRIR dataset (precompiled NPY has no CTF); using Enable Calibration.", "warn");
        }
        const isParametricCalib = calibMethod.includes("Parametric");
        const eqParams = Float64Array.of(calibLowHz, calibHighHz, fs, calibSmoothN, Math.max(0.05, calibFactor), firLen,
          isParametricCalib ? 2 : calibMethod.includes("Simple") ? 1 : 0);
        const designed = withAshMainHeap((ex, heap) => {
          const invPtr = isParametricCalib ? heap.out(Float64Array, dfHalf) : 0;
          const len = ex.eq_design(heap.put(prep.avgDb), heap.put(eqParams), ctf && ctf.adjDb ? heap.put(ctf.adjDb) : 0,
            ctfDb ? heap.put(ctfDb) : 0, heap.put(targetFir), targetFir.length, invPtr);
          return isParametricCalib ? heap.read(Float64Array, invPtr, dfHalf) : heap.read(Float32Array, ex.eq_ptr(), len);
        });
        let eqFilter = designed;
        if (isParametricCalib) {
          const base = Float32Array.from(await workerSession.buildParametricEq(designed, calibLowHz, calibHighHz));
          eqFilter = withAshMainHeap((ex, heap) => {
            const len = ex.eq_finish(heap.put(base), base.length, heap.put(targetFir), targetFir.length);
            return heap.read(Float32Array, ex.eq_ptr(), len);
          });
        }

        // Legacy local-only room targets (not in upstream ROOM_TARGETS)
        const legacyEqBiquads = [];
        if (roomTarget === "bk1974") {
          legacyEqBiquads.push(computeBiquadCoeffs("ls", 120, 2.5, 0.707, fs));
          legacyEqBiquads.push(computeBiquadCoeffs("hs", 4000, -2.0, 0.45, fs));
        } else if (roomTarget === "tilt1db") {
          legacyEqBiquads.push(computeBiquadCoeffs("ls", 250, 3.0, 0.45, fs));
          legacyEqBiquads.push(computeBiquadCoeffs("hs", 4000, -3.0, 0.45, fs));
        }

        // ---- max_amp over the exact post-process grid (upstream export). It
        // runs on the GPU or in the workers while the true-stereo channels
        // are equalized here.
        const stageEq = () => stage(workerSession.setEq({ eqFilter, cropSamples, legacyBiquads: legacyEqBiquads }));
        const postPeakPromise = (async () => {
          if (gpu && gpu.holds(prep)) {
            try {
              const peak = await gpu.peak(prep, postGrid, eqFilter, cropSamples, legacyEqBiquads);
              if (peak !== null) return peak;
            } catch (err) {
              console.warn("WebGPU peak scan failed, using WASM:", err);
            }
            if (!allWorkers) stageRoom();
          }
          stageGrid();
          stageEq();
          return workerSession.postPeak(postGrid, (frac, label) => {
            updateProg(84 + Math.round(12 * frac), label || "Stage 6/6: Computing export peak over post grid...").catch(() => {});
          });
        })();
        postPeakPromise.catch(() => {});

        // ---- Apply EQ to true-stereo channels (upstream: convolve the
        // crop-length slice, crop to crop_samples). Upstream
        // apply_eq_to_brirs zeroes every non-post direction in the exported
        // array; a speaker position outside the post grid therefore exports
        // as silence. Mirror that for the TS channels.
        await updateProg(84, "Stage 6/6: Applying EQ chain & export scaling...");
        const inPostGrid = (elev, az) => postGrid.elevs.includes(elev) && postGrid.azims.includes(az);
        const keepMask = (inPostGrid(spkFl.elevDeg, flAzIdx) ? 3 : 0) | (inPostGrid(spkFr.elevDeg, frAzIdx) ? 12 : 0);
        const tsPeak = withAshMainHeap((ex, heap) => {
          const legacy = Float64Array.from(legacyEqBiquads.flatMap((q) => [q.b0, q.b1, q.b2, q.a1, q.a2]));
          return ex.ts_apply_eq(cropSamples, heap.put(legacy), legacy.length, keepMask);
        });
        let peakGlobal = Math.max(tsPeak, await postPeakPromise);
        if (!(peakGlobal > 0)) peakGlobal = 1e-12;

        // ---- Export scaling (upstream brir_export), float32, resample to UI rate.
        // Per-speaker gains (fde_gain_*) apply here, after max_amp, as upstream.
        const reductionGain = db2mag((10 - directGainDb) * -0.5);
        const exportScale = reductionGain / peakGlobal;
        const scales = Float64Array.of(spkFl.gainDb, spkFl.gainDb, spkFr.gainDb, spkFr.gainDb).map((g) => exportScale * db2mag(g));
        let finalChs = withAshMainHeap((ex, heap) => {
          const outPtr = heap.out(Float32Array, 4 * cropSamples);
          ex.ts_export(heap.put(scales), outPtr, cropSamples);
          return [0, 1, 2, 3].map((c) => heap.read(Float32Array, outPtr + c * cropSamples * 4, cropSamples));
        });
        if (exportFs !== fs) finalChs = finalChs.map((ch) => resampleExactMainWasm(ch, fs, exportFs));

        // Opt-in multi-direction capture (js/upmix71-synth.js surround set): each extra
        // direction runs the identical per-pair chain as the true-stereo
        // channels above (LF division/stage, EQ convolution, legacy EQ,
        // post-grid zeroing, export scaling) at 0 dB pair gain. All shared
        // stages (grid, DF calibration, EQ FIR, crop, max_amp) ran once.
        // The no-opts path below is unchanged (golden-gated).
        if (captureDirs) {
          const pairGainsDb = Array.isArray(opts?.capturePairGainsDb) ? opts.capturePairGainsDb : null;
          const items = captureDirs.map((dir, idx) => {
            const elevDeg = clampNum(Number(dir.elevDeg), -60, 60, 0);
            const azDeg = clampNum(Number(dir.azimDeg), 0, 355, 0);
            const azIdx = Math.trunc(azDeg / 5) * 5;
            return {
              ei: Math.trunc((elevDeg + 60) / 5),
              azDeg: azIdx,
              inPost: inPostGrid(elevDeg, azIdx),
              pairGain: pairGainsDb ? db2mag(Number(pairGainsDb[idx]) || 0) : 1.0,
            };
          });
          stageGrid();
          stageEq();
          await Promise.all(staged);
          const pairs = await workerSession.capturePairs(items, exportScale, exportFs, cropSamples);
          if (!pairs || pairs.length !== captureDirs.length) throw new Error("ASH capture failed in worker");
          captureResult = { fs: exportFs, taps: pairs[0][0].length, pairs, exportScale, peakGlobal, cropSamples };
        }

        state.sampleRate = exportFs;
        state.brirNumChannels = 4;
        state.brirLengthSamples = finalChs[0].length;
        state.brirRawChannels = finalChs;
        state.brirLoaded = true;
        state.brirExportScale = exportScale;
        state.brirMaxAmpEst = peakGlobal;
        state.brirAvgMagBLf = avgMagB;
        state.brirCropSamples = cropSamples;
        if (typeof persistGeneratedBrir === "function") persistGeneratedBrir();
        state.brirProvenance = {
          upstreamCommit: ASH_UPSTREAM_COMMIT,
          spatialRes,
          spaceId: selectedSpaceId,
          listenerKind: sofa.loadedKind || (sofa.ashPreprocessed ? "npy" : "sofa"),
          listenerViaProxy: Boolean(sofa.loadedViaProxy),
          gdriveHigh: ASH_GDRIVE_HIGH_IDS.has(sofa.name) || Boolean(sofa.ashPreprocessed && ASH_GDRIVE_HIGH_IDS.has(String(sofa.loadedListenerKey || "").split("|")[0])),
          fl: { ...spkFl }, fr: { ...spkFr },
          calibMethod, directGainDb, exportFs
        };
        {
          const metaBoxEl = document.getElementById("ashSofaMetaBox");
          if (metaBoxEl) {
            const p = state.brirProvenance;
            metaBoxEl.textContent += ` | Synth: upstream@${ASH_UPSTREAM_COMMIT.slice(0, 7)} res${spatialRes} ${p.listenerKind}${p.listenerViaProxy ? " via proxy" : ""} FL(${spkFl.azDeg}°/${spkFl.elevDeg}°/${spkFl.gainDb}dB) FR(${spkFr.azDeg}°/${spkFr.elevDeg}°/${spkFr.gainDb}dB)`;
          }
        }
        const lSel = document.getElementById("ashListenerSelect");
        const lName = document.getElementById("ashListenerTypeSelect").value === "user_sofa"
          ? (ashState.loadedListenerSofa?.name || "UserSOFA")
          : (lSel.options[lSel.selectedIndex]?.text || "HATS");
        state.brirFileName = `ASH_${room.name.replace(/[^a-z0-9]+/gi, "_")}_${lName.replace(/[^a-z0-9]+/gi, "_")}.wav`;
        audioEngine.brirBufferCacheKey = "";

        await applyWorkerBrirSpectra(workerSession);
        syncSlotCardVisuals();
        recalculateAll();

        const elapsedSec = ((performance.now() - tStart) / 1000).toFixed(2);
        updateProg(100, `Complete: ${room.name} (${finalChs[0].length.toLocaleString()} samples @ ${exportFs} Hz)`);
        if (timerTxt) timerTxt.textContent = `${elapsedSec}s (100%)`;
        showToast(`BRIR ready: ${finalChs[0].length.toLocaleString()} samples @ ${exportFs} Hz (${elapsedSec}s).`, "success");
        return captureResult;
      } catch (err) {
        console.error("ASH synthesis failed:", err);
        showToast(`ASH synthesis failed: ${err.message || err}`, "error");
      } finally {
        if (synBtn) synBtn.disabled = false;
        if (workerSession) workerSession.release();
        if (typeof ashWebGpu !== "undefined") ashWebGpu.start(); // for the next generation
        scheduleAshReuseRelease();
        // Idle-memory lifecycle: listener/room IRs are re-derivable from
        // the parsed IDB cache (or persisted user blob), so drop the
        // resident Float32Arrays until the next generation reloads them.
        try { if (typeof releaseSofaIr === "function") releaseSofaIr(ashState.loadedListenerSofa); } catch (_) {}
        try { if (typeof releaseSofaIr === "function") releaseSofaIr(ashState.loadedRoomIr?.sofa); } catch (_) {}
        // Room sectors reload on demand next synth; skipped for capture
        // synths (js/upmix71-synth.js reads sector count for its meta after capture).
        try { if (typeof releaseRoomSectors === "function" && !captureDirs) releaseRoomSectors(ashState.loadedRoomIr); } catch (_) {}
      }
    }

    // Shared 4ch WAV encoder. clampToUnit preserves the historical download
    // behavior; the MUSHRA synth cache passes false for an exact roundtrip.
    // WAV encoding lives in ash-core (wav_encode_4ch via
    // encode4chWavMainWasm, js/ash-worker-pool.js) — byte-identical output
    // to the former JS loop (gated by tests/ash-wav.mjs). Async: the
    // main-thread core loads async; all call sites are in async flows.
    async function encode4chWavBuffer(channels, sampleRate, bitFormat = "32f", clampToUnit = true) {
      if (!channels || channels.length < 4 || !channels[0]?.length) return null;
      return encode4chWavMainWasm(channels, sampleRate, bitFormat === "32f", clampToUnit);
    }

    async function encode4chWavAndDownload(channels, sampleRate, fileName, bitFormat = "32f") {
      const buffer = await encode4chWavBuffer(channels, sampleRate, bitFormat, true);
      if (!buffer) {
        showToast("No 4-channel BRIR loaded or synthesized to export.", "warn");
        return;
      }
      const outName = fileName && fileName.toLowerCase().endsWith(".wav")
        ? fileName
        : `${fileName || "BRIR_True_Stereo_4ch"}.wav`;
      triggerDownload(new Blob([buffer], { type: "audio/wav" }), outName);
      showToast(`Exported 4ch True-Stereo BRIR: ${outName}`, "success");
    }

    // Populate curated ASH-Toolset rooms & listeners immediately on page load, then sync live GitHub catalog
    ashState.datasets = ASH_CURATED_DATASETS;
    populateAshSpaceSelect();
    populateAshDatasetSelect();
    try { if (typeof warmAshCoreModule === "function") warmAshCoreModule(); } catch (_) {}
    fetchSelectedRoomFile().then(() => {
      try { if (typeof releaseSofaIr === "function") releaseSofaIr(ashState.loadedRoomIr?.sofa); } catch (_) {}
      try { if (typeof releaseRoomSectors === "function") releaseRoomSectors(ashState.loadedRoomIr); } catch (_) {}
    }).catch(() => {});
    fetchAshCatalog(false).then(() => fetchSelectedListenerSofa()).then(() => {
      // Startup auto-load leaves only the descriptor resident; generation
      // reloads the IR from the parsed cache on demand (ensureSofaIrLoaded).
      try { if (typeof releaseSofaIr === "function") releaseSofaIr(ashState.loadedListenerSofa); } catch (_) {}
    }).catch(() => {});

    // Wire ASH Toolset Dropdown Click / Focus Fetching & Controls
    ["ashSpaceSelect", "ashSpaceCategorySelect", "ashListenerTypeSelect", "ashDatasetSelect", "ashListenerSelect", "ashRoomTargetSelect", "ashDriverEarSelect", "ashLfExtSelect"].forEach((id) => {
      const el = document.getElementById(id);
      if (el) {
        el.addEventListener("pointerdown", () => {
          if (!ashState.catalogLoaded && !ashState.catalogLoading) {
            fetchAshCatalog(false);
          }
        });
      }
    });

    document.getElementById("ashSyncCatalogBtn").addEventListener("click", () => fetchAshCatalog(true));
    document.getElementById("ashSpaceCategorySelect").addEventListener("change", populateAshSpaceSelect);
    document.getElementById("ashSpaceSelect").addEventListener("change", fetchSelectedRoomFile);
    // Warm EQ-FIR/sub caches for the current selections while the user is
    // still choosing settings (js/ash-worker-pool.js prefetchAshEqSub), so Generate does
    // not stall on fetches with all workers idle at a stage barrier.
    ["ashRoomTargetSelect", "ashDriverEarSelect", "ashLoudnessSelect", "ashLfExtSelect", "ashHpRolloffCheck"].forEach((id) => {
      document.getElementById(id)?.addEventListener("change", () => { try { if (typeof prefetchAshEqSub === "function") prefetchAshEqSub(); } catch (_) {} });
    });
    document.getElementById("ashLfXoverSlider")?.addEventListener("change", () => { try { if (typeof prefetchAshEqSub === "function") prefetchAshEqSub(); } catch (_) {} });
    document.getElementById("ashListenerTypeSelect").addEventListener("change", populateAshDatasetSelect);
    document.getElementById("ashDatasetSelect").addEventListener("change", populateAshListenerSelect);
    document.getElementById("ashListenerSelect").addEventListener("change", fetchSelectedListenerSofa);

    document.getElementById("ashDirectGainSlider").addEventListener("input", (e) => {
      const v = parseFloat(e.target.value) || 0;
      document.getElementById("ashDirectGainVal").textContent = `${v >= 0 ? "+" : ""}${v.toFixed(1)} dB`;
    });
    document.getElementById("ashLfXoverSlider").addEventListener("input", (e) => {
      document.getElementById("ashLfAutoCheck").checked = false;
      document.getElementById("ashLfXoverVal").textContent = `${e.target.value} Hz`;
    });

    document.getElementById("ashUserSofaInput").addEventListener("change", async (e) => {
      const file = e.target.files?.[0];
      if (!file) return;
      try {
        const buf = await file.arrayBuffer();
        const sofa = await parseSofaArrayBuffer(buf, file.name);
        sofa.loadedListenerKey = `user|${file.name}`;
        sofa.loadedKind = "sofa";
        ashState.loadedListenerSofa = sofa;
        if (typeof persistUploadedBlob === "function") persistUploadedBlob("userSofa", file);
        document.getElementById("ashListenerStatusPill").textContent = `User SOFA (${sofa.irLen} smp)`;
        document.getElementById("ashSofaMetaBox").textContent = `User SOFA: ${sofa.name} | ${sofa.nMeasurements} dirs × ${sofa.nReceivers} ears × ${sofa.irLen} smp @ ${sofa.fs} Hz`;
        showToast(`Loaded local listener SOFA: ${file.name}`, "success");
      } catch (err) {
        showToast(`SOFA parse error: ${err.message}`, "error");
      }
      e.target.value = "";
    });

    document.getElementById("ashCustomRoomInput").addEventListener("change", async (e) => {
      const file = e.target.files?.[0];
      if (!file) return;
      try {
        const buf = await file.arrayBuffer();
        if (file.name.toLowerCase().endsWith(".sofa")) {
          const sofa = await parseSofaArrayBuffer(buf, file.name);
          ashState.loadedRoomIr = { name: file.name, fs: sofa.fs, rt60: 0.4, sofa };
          document.getElementById("ashRoomStatusPill").textContent = `Custom SOFA (${sofa.nMeasurements} pts)`;
        } else {
          const wav = await parseWavBuffer(buf);
          ashState.loadedRoomIr = { name: file.name, fs: wav.sampleRate, rt60: wav.numFrames / wav.sampleRate, channels: wav.fourCh };
          document.getElementById("ashRoomStatusPill").textContent = `Custom WAV (${wav.numFrames} smp)`;
        }
        if (typeof persistUploadedBlob === "function") persistUploadedBlob("customRoom", file);
        showToast(`Loaded custom room IR: ${file.name}`, "success");
      } catch (err) {
        showToast(`Room IR error: ${err.message}`, "error");
      }
      e.target.value = "";
    });

    // ---- Speaker config / spatial-res / proxy / user-.npy wiring ----
    const ASH_ELEV_LISTS = {
      0: [-30, -15, 0, 15, 30],
      1: [-45, -30, -15, -10, -5, 0, 5, 10, 15, 30, 45],
      2: [-50, -45, -40, -35, -30, -25, -20, -15, -10, -5, 0, 5, 10, 15, 20, 25, 30, 35, 40, 45, 50]
    };
    function populateAshElevSelects() {
      const res = parseInt(document.getElementById("advSpatialRes")?.value || "0", 10) || 0;
      const list = ASH_ELEV_LISTS[res] || ASH_ELEV_LISTS[0];
      for (const id of ["ashFlElevSelect", "ashFrElevSelect"]) {
        const el = document.getElementById(id);
        if (!el) continue;
        const prev = el.value;
        el.innerHTML = list.map((v) => `<option value="${v}">${v > 0 ? "+" : ""}${v}°</option>`).join("");
        el.value = list.includes(Number(prev)) ? prev : "0";
      }
    }
    function syncSpeakerPresetFromIndependent() {
      const preset = document.getElementById("ashSpeakerAngleSelect");
      const fl = parseInt(document.getElementById("ashFlAzimSelect")?.value || "30", 10);
      const fr = parseInt(document.getElementById("ashFrAzimSelect")?.value || "330", 10);
      if (!preset) return;
      const sym = ((360 - fl) % 360) === fr ? String(fl) : "custom";
      preset.value = [...preset.options].some((o) => o.value === sym) ? sym : "custom";
    }
    document.getElementById("ashSpeakerAngleSelect")?.addEventListener("change", (e) => {
      if (e.target.value === "custom") return;
      const a = parseInt(e.target.value, 10);
      if (!isFinite(a)) return;
      const fl = document.getElementById("ashFlAzimSelect"), fr = document.getElementById("ashFrAzimSelect");
      if (fl) fl.value = String(a);
      if (fr) fr.value = String((360 - a) % 360);
    });
    for (const id of ["ashFlAzimSelect", "ashFrAzimSelect"]) {
      document.getElementById(id)?.addEventListener("change", syncSpeakerPresetFromIndependent);
    }
    document.getElementById("advSpatialRes")?.addEventListener("change", populateAshElevSelects);
    populateAshElevSelects();
    syncSpeakerPresetFromIndependent();
    {
      const proxyEl = document.getElementById("advCorsProxy");
      if (proxyEl) {
        try { proxyEl.value = localStorage.getItem("ashCorsProxy") || proxyEl.value || ""; } catch (_) {}
        proxyEl.addEventListener("change", () => {
          try {
            if (proxyEl.value.trim()) localStorage.setItem("ashCorsProxy", proxyEl.value.trim());
            else localStorage.removeItem("ashCorsProxy");
          } catch (_) {}
        });
      }
    }
    document.getElementById("ashUserRoomTargetInput")?.addEventListener("change", async (e) => {
      const file = e.target.files?.[0];
      if (!file) return;
      try {
        const npy = await parseNpyArrayBuffer(await file.arrayBuffer());
        const rowLen = npy.shape[npy.shape.length - 1];
        const vals = npy.values.length > rowLen && npy.shape.length > 1 ? npy.values.subarray(0, rowLen) : npy.values;
        ashState.userRoomTargetFir = Float64Array.from(vals, Number);
        if (typeof persistUploadedBlob === "function") persistUploadedBlob("userRoomTarget", file);
        const sel = document.getElementById("ashRoomTargetSelect");
        let opt = sel.querySelector('option[value="user"]');
        if (!opt) { opt = document.createElement("option"); opt.value = "user"; sel.appendChild(opt); }
        opt.textContent = `User .npy (${file.name})`;
        sel.value = "user";
        showToast(`Loaded user room target FIR: ${file.name} (${ashState.userRoomTargetFir.length} taps)`, "success");
      } catch (err) {
        showToast(`User room-target .npy error: ${err.message}`, "error");
      }
      e.target.value = "";
    });
    document.getElementById("ashUserSubInput")?.addEventListener("change", async (e) => {
      const file = e.target.files?.[0];
      if (!file) return;
      try {
        const npy = await parseNpyArrayBuffer(await file.arrayBuffer());
        const perCh = npy.shape[npy.shape.length - 1];
        let chs;
        if (npy.shape.length >= 2 && npy.values.length >= 2 * perCh) {
          chs = [0, 1].map((c) => Float64Array.from(npy.values.subarray(c * perCh, (c + 1) * perCh), Number));
        } else {
          const mono = Float64Array.from(npy.values, Number);
          chs = [mono, Float64Array.from(mono)];
        }
        ashState.userSubChs = chs;
        if (typeof persistUploadedBlob === "function") persistUploadedBlob("userSub", file);
        const sel = document.getElementById("ashLfExtSelect");
        let opt = sel.querySelector('option[value="user"]');
        if (!opt) { opt = document.createElement("option"); opt.value = "user"; sel.appendChild(opt); }
        opt.textContent = `User .npy (${file.name})`;
        sel.value = "user";
        showToast(`Loaded user LF-extension BRIR: ${file.name} (${chs[0].length} smp/ch)`, "success");
      } catch (err) {
        showToast(`User LF-extension .npy error: ${err.message}`, "error");
      }
      e.target.value = "";
    });

    document.getElementById("ashSynthesizeBtn").addEventListener("click", synthesizeAsh4chBrir);

    document.getElementById("ashExport4chBtn").addEventListener("click", async () => {
      if (!state.brirLoaded || !state.brirRawChannels) {
        await synthesizeAsh4chBrir();
      }
      const fmt = document.getElementById("ashExportBitDepthSelect").value;
      await encode4chWavAndDownload(state.brirRawChannels, state.sampleRate, state.brirFileName || "ASH_True_Stereo_4ch.wav", fmt);
    });

