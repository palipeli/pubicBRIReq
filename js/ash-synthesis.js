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
        if (now - lastYieldAt < 16) return Promise.resolve();
        lastYieldAt = now;
        return new Promise((r) => setTimeout(r, 0));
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
      const mag2db = (v) => 20.0 * Math.log10(Math.max(v, 1e-12));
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

        // Never overlap the background HRIR-grid build (js/upmix71.js): both share
        // the worker pool, whose session reset would corrupt the other
        // (mirrors the js/upmix71-synth.js surround-synth guard).
        try { if (typeof upmix71GridBuildPromise !== "undefined" && upmix71GridBuildPromise) await upmix71GridBuildPromise; } catch (_) {}

        // ---- Start the worker session and EQ/LF prefetches up front so
        // worker spawn + importScripts + cache latency overlap listener /
        // room staging instead of serializing after it (cold first
        // Generate after a hard reload). The finally block releases the
        // session on the early returns below. Prefetch failures still
        // surface (fail-closed) when awaited at their stages.
        workerSession = typeof createAshWorkerSession === "function" ? createAshWorkerSession() : null;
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
          } else if (have && !have.irFlat && typeof ensureSofaIrLoaded === "function") {
            await ensureSofaIrLoaded(have);
          }
        }
        const sofa = ashState.loadedListenerSofa;
        if (!sofa) {
          showToast("No listener HRTF loaded — select a listener (or upload a .sofa) and generate again.", "error");
          return;
        }
        const selectedSpaceId = opts?.spaceId || document.getElementById("ashSpaceSelect").value;
        if (!ashState.loadedRoomIr || ashState.loadedRoomIr.id !== selectedSpaceId) {
          if (typeof loadRoomById === "function") await loadRoomById(selectedSpaceId, document.getElementById("ashRoomStatusPill"));
          else await fetchSelectedRoomFile();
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
        // Worker session + EQ/LF prefetches were started above, before
        // listener/room staging, so all of it overlaps the grid build.
        const built = await buildAshHrirGridDataset(sofa, {
          dirFixUi: document.getElementById("ashDirCorrectionSelect").value,
          lfSuppression,
          suppCutoffHz,
          suppZeroPhase: zeroPhaseSupp,
          preprocessed: hrirPreprocessed,
          workerSession,
          onProgress: async (frac, label) => { await updateProg(8 + frac * 16, label); }
        });
        const grid = built.grid; // [25 elev][72 azim] {L,R} 256 smp @44100

        // Direct gain (GUI %.1f rounding, then generation round 2dp, clamp +-10 dB)
        let directGainDb = Math.round(Math.round(directGainDbRaw * 10) / 10 * 100) / 100;
        directGainDb = Math.max(-10, Math.min(10, directGainDb));
        const directGainLin = db2mag(directGainDb);
        // Polarity: catalog flip already applied at fetch; net flip per mode
        const fetchFlipApplied = Boolean(sofa.catalogFlipApplied);
        let globalFlip = false;
        if (directPol === "Reversed" || directPol === "Invert") globalFlip = !fetchFlipApplied;
        else if (directPol === "Original") globalFlip = fetchFlipApplied;
        const gridScale = directGainLin * (globalFlip ? -1 : 1);
        if (gridScale !== 1) {
          if (grid._flat) {
            const gf = grid._flat;
            for (let i = 0; i < gf.length; i++) gf[i] *= gridScale;
          } else {
            for (let e = 0; e < grid.length; e++) for (let a = 0; a < grid[e].length; a++) {
              for (const arr of [grid[e][a].L, grid[e][a].R]) for (let i = 0; i < arr.length; i++) arr[i] *= gridScale;
            }
          }
        }
        // Force symmetry — upstream in-place hemisphere copy semantics (preserves grid._flat backing)
        if (forceSym === "Mirror Left" || forceSym === "Mirror Right") {
          const totalAz = 72;
          const tmpSym = new Float32Array(ASH_TOTAL_SAMPLES_HRIR);
          for (let e = 0; e < grid.length; e++) {
            for (let azim = 0; azim < totalAz; azim++) {
              const active = forceSym === "Mirror Left" ? azim <= Math.trunc(totalAz / 2) : (azim >= Math.trunc(totalAz / 2) || azim === 0);
              if (!active) continue;
              let azMirror = totalAz - azim;
              if (azMirror === totalAz) azMirror = 0;
              for (let chan = 0; chan < 2; chan++) {
                const srcKey = chan === 0 ? "R" : "L";
                const dstKey = chan === 0 ? "L" : "R";
                tmpSym.set(grid[e][azMirror][srcKey]);
                grid[e][azim][dstKey].set(tmpSym);
              }
            }
          }
        }
        // Mirror the same grid transforms into the workers' resident rows.
        if (gridScale !== 1) await workerSession.scaleRows(gridScale);
        if (forceSym === "Mirror Left" || forceSym === "Mirror Right") await workerSession.forceSymmetry(forceSym);

        // ---- Room preparation: zero-pad to n_fft, normalize_brir_band,
        // fade window, early-reflection delay (upstream order, in-place).
        await updateProg(26, "Stage 3/6: Preparing reverberation data...");
        const fadeWin = buildAshFadeWindow(nFft, fadeStartMs, fs);
        const erDelaySmp = Math.trunc((earlyReflDelayMs / 1000) * fs);
        const applyFadeDelayInPlace = (ch) => {
          for (let i = nFft - 1; i >= erDelaySmp; i--) {
            const srcIdx = i - erDelaySmp;
            ch[i] = ch[srcIdx] * (srcIdx < fadeWin.length ? fadeWin[srcIdx] : 0);
          }
          ch.fill(0, 0, Math.min(erDelaySmp, nFft));
          return ch;
        };
        let sectorChs = null; // [nSec][2] of Float64Array(nFft), ASH NPY rooms
        let customRoomChs = null; // [4] for custom WAV/SOFA rooms (documented deviation)
        if (measRt60Ms > 0) {
          if (typeof ensureRoomSectorsLoaded === "function") await ensureRoomSectorsLoaded(room);
          if (room.sectors && room.sectors.length) {
            sectorChs = room.sectors.map((pair) => pair.map((ch) => {
              const a = new Float32Array(nFft);
              const srcArr = ch.length && room.fs && room.fs !== fs ? resamplePolyAsh(ch, room.fs, fs) : ch;
              a.set(srcArr.subarray(0, Math.min(srcArr.length, nFft)));
              return a;
            }));
            await workerSession.normalizeBrirBand(sectorChs.flat(), fs, nFft, 600, 1400, 10000);
            for (const pair of sectorChs) { applyFadeDelayInPlace(pair[0]); applyFadeDelayInPlace(pair[1]); }
          } else if (room.channels) {
            customRoomChs = [0, 1, 2, 3].map((c) => {
              const a = new Float32Array(nFft);
              const srcRaw = room.channels[c] || room.channels[0];
              const srcArr = srcRaw.length && room.fs && room.fs !== fs ? resamplePolyAsh(srcRaw, room.fs, fs) : srcRaw;
              a.set(srcArr.subarray(0, Math.min(srcArr.length, nFft)));
              return a;
            });
            await workerSession.normalizeBrirBand(customRoomChs, fs, nFft, 600, 1400, 10000);
            for (let c = 0; c < customRoomChs.length; c++) applyFadeDelayInPlace(customRoomChs[c]);
          } else if (room.sofa) {
            const rs = room.sofa;
            if (!rs.irFlat && typeof ensureSofaIrLoaded === "function") await ensureSofaIrLoaded(rs);
            const rsPos = rs.sourcePositions;
            const pickPair = (azDeg) => {
              const idx = sofaFindNearestDirectionAsh(rsPos, rs.nMeasurements, azDeg, 0, null);
              return [0, 1].map((c) => {
                const recIdx = Math.min(c, rs.nReceivers - 1);
                const raw = new Float64Array(rs.irLen);
                const base = (idx * rs.nReceivers + recIdx) * rs.irLen;
                for (let i = 0; i < rs.irLen; i++) raw[i] = Number(rs.irFlat[base + i]) || 0;
                return rs.fs !== fs ? resamplePolyAsh(raw, rs.fs, fs) : raw;
              });
            };
            const fl = pickPair(spkFl.azDeg);
            const fr = pickPair(spkFr.azDeg);
            customRoomChs = [fl[0], fl[1], fr[0], fr[1]].map((ch) => {
              const a = new Float32Array(nFft);
              a.set(ch.subarray(0, Math.min(ch.length, nFft)));
              return a;
            });
            await workerSession.normalizeBrirBand(customRoomChs, fs, nFft, 600, 1400, 10000);
            for (let c = 0; c < customRoomChs.length; c++) applyFadeDelayInPlace(customRoomChs[c]);
          }
        }

        // Custom-room deviation: a 4ch WAV/SOFA room has only FL/FR ear pairs,
        // so every direction takes the nearer speaker's pair. This keeps the
        // DF-calibration and post-peak grids consistent with the TS sum
        // (previously they excluded the custom room entirely).
        const circDistDeg = (a, b) => { const x = Math.abs((((a - b) % 360) + 360) % 360); return Math.min(x, 360 - x); };
        const customPairForAz = (azDeg) => {
          if (!customRoomChs) return null;
          return circDistDeg(azDeg, spkFl.azDeg) <= circDistDeg(azDeg, spkFr.azDeg)
            ? [customRoomChs[0], customRoomChs[1]]
            : [customRoomChs[2], customRoomChs[3]];
        };

        await workerSession.setRoom({ sectorChs, customRoomChs, flAzDeg: spkFl.azDeg, frAzDeg: spkFr.azDeg, nFft });

        // Raw (pre-LF-division) BRIR pair for one grid direction. Callers
        // that consume the pair immediately may pass reusePair=[bufL,bufR]
        // (zero-filled then rewritten here) to avoid per-direction allocation.
        const rawDirBrir = (elevDeg, azDeg, reusePair) => {
          const eIdx = Math.trunc((elevDeg + 60) / 5);
          const aIdx = Math.trunc(azDeg / 5);
          const cell = grid[eIdx][aIdx];
          const sigL = reusePair ? reusePair[0] : new Float64Array(nFft);
          const sigR = reusePair ? reusePair[1] : new Float64Array(nFft);
          if (reusePair) { sigL.fill(0); sigR.fill(0); }
          sigL.set(cell.L);
          sigR.set(cell.R);
          if (sectorChs) {
            const sec = sectorChs[ashRoomSectorIdx(azDeg, sectorChs.length)];
            const sL = sec[0], sR = sec[1];
            for (let i = 0; i < nFft; i++) { sigL[i] += sL[i]; sigR[i] += sR[i]; }
          }
          const cp = customPairForAz(azDeg);
          if (cp) for (let i = 0; i < nFft; i++) { sigL[i] += cp[0][i]; sigR[i] += cp[1][i]; }
          return [sigL, sigR];
        };

        // ---- True-stereo channels (upstream fde FL/FR elev/azim selections)
        await updateProg(34, "Stage 4/6: Integrating HRIRs and reverberation...");
        const flAzIdx = Math.trunc(spkFl.azDeg / 5) * 5;
        const frAzIdx = Math.trunc(spkFr.azDeg / 5) * 5;
        let ts = [...rawDirBrir(spkFl.elevDeg, flAzIdx), ...rawDirBrir(spkFr.elevDeg, frAzIdx)];

        // ---- LF level alignment. Upstream always uses the elev0/az30 LL
        // sample (brir_sample) for LF division, sub alignment and crop,
        // regardless of the exported speaker positions.
        const lfSamplePre = new Float64Array(rawDirBrir(0, 30)[0]);
        // Room sector arrays are staged in workers and no longer needed on main thread.
        sectorChs = null;
        customRoomChs = null;
        let avgMagB = 1.0;
        {
          const magB = await workerSession.rfftMagnitude(lfSamplePre, nFft);
          const fb0 = Math.trunc((50 * nFft) / fs), fb1 = Math.trunc((180 * nFft) / fs);
          let sumB = 0, cntB = 0;
          for (let b = fb0; b < fb1 && b < magB.length; b++) { sumB += magB[b]; cntB++; }
          avgMagB = cntB ? sumB / cntB : 0;
          if (avgMagB > 0) for (let c = 0; c < 4; c++) for (let i = 0; i < nFft; i++) ts[c][i] /= avgMagB;
        }
        const invAvgB = avgMagB > 0 ? 1.0 / avgMagB : 1.0;

        // ---- LF-extension (sub) integration
        const fbFiltering = zeroPhaseLfExt || lfXover < 45;
        let subIr = null;
        let hpSos = null;
        if (lfXover >= 8 && lfExt !== "none") {
          const subChs = await (lfBrirPrefetch || fetchAshLfBrir(lfExt));
          if (subChs) {
            subIr = [new Float64Array(nFft), new Float64Array(nFft)];
            const avail = Math.min(65536, subChs[0].length); // upstream CN.N_FFT fill quirk
            subIr[0].set(subChs[0].subarray(0, avail));
            subIr[1].set(subChs[1].subarray(0, avail));
            await updateProg(46, "Stage 5/6: Aligning LF-extension BRIR...");
            subIr = await workerSession.alignSubBrir(subIr, lfSamplePre, lfXover, orderCrossover, nFft);
            const lpSos = designButterworthSosAsh(lfXover, fs, fbFiltering ? Math.max(1, Math.trunc(orderCrossover / 2)) : orderCrossover, "lp");
            for (let c = 0; c < 2; c++) {
              const wasmFiltered = typeof sosFilterMainWasm === "function" ? sosFilterMainWasm(subIr[c], lpSos, fbFiltering) : null;
              subIr[c] = wasmFiltered || (fbFiltering ? sosFiltfiltAsh(subIr[c], lpSos) : sosFilterAsh(subIr[c], lpSos));
              for (let i = 0; i < nFft; i++) subIr[c][i] *= fadeWin[i];
            }
            hpSos = designButterworthSosAsh(lfXover, fs, fbFiltering ? Math.max(1, Math.trunc(orderCrossover / 2)) : orderCrossover, "hp");
          } else {
            throw new Error(`ASH LF-extension dataset unavailable for ${lfExt} — generation aborted (fail-closed).`);
          }
        }
        const subActive = Boolean(subIr);
        const applyLfStage = (sig, ear) => {
          const wasmOut = typeof sosFilterMainWasm === "function" ? sosFilterMainWasm(sig, hpSos, fbFiltering) : null;
          let out = wasmOut || (fbFiltering ? sosFiltfiltAsh(sig, hpSos) : sosFilterAsh(sig, hpSos));
          const subEar = subIr[ear];
          for (let i = 0; i < Math.min(out.length, subEar.length); i++) out[i] += subEar[i];
          return out;
        };
        if (subActive) for (let c = 0; c < 4; c++) ts[c] = applyLfStage(ts[c], c % 2);
        // Upstream crop sample: post-LF elev0/az30 LL (divided), not ts[0].
        const cropSampleSig = (() => {
          const s = new Float64Array(lfSamplePre);
          if (avgMagB > 0) for (let i = 0; i < s.length; i++) s[i] /= avgMagB;
          return subActive ? applyLfStage(s, 0) : s;
        })();

        // ---- Crop length from the post-LF LL sample (upstream order)
        let cropSamples;
        {
          const sampleAbs = new Float64Array(cropSampleSig.length);
          let pk = 0;
          for (let i = 0; i < sampleAbs.length; i++) { const a = Math.abs(cropSampleSig[i]); sampleAbs[i] = a; if (a > pk) pk = a; }
          if (pk > 0) for (let i = 0; i < sampleAbs.length; i++) sampleAbs[i] /= pk * 2.0;
          cropSamples = getCropIndexRelativeAsh(sampleAbs, tailCropDb, 8000, 100);
          let outMax = measRt60Ms <= 0 ? 512 : measRt60Ms <= 400 ? 33075 : measRt60Ms <= 1250 ? 64500 : measRt60Ms <= 1500 ? 99225 : 127890;
          if (outMax > nFft) outMax = Math.max(nFft, 4000);
          if (cropSamples < 2000 || cropSamples > outMax) cropSamples = outMax;
          if (cropSamples > maxOutLen) cropSamples = maxOutLen;
        }

        // ---- Integrated DF calibration over the exact process grid
        await updateProg(58, "Stage 5/6: Integrated DF calibration (648-dir grid)...");
        const dfNf = 65536, dfHalf = (dfNf >> 1) + 1;
        const processElevs = ashProcessElevs(spatialRes);
        await workerSession.setLf({ subIr, hpSos, fbFiltering, invAvgB, subActive });
        const dfProgress = (frac, label) => {
          updateProg(58 + Math.round(14 * frac), label || "Stage 5/6: Integrated DF calibration (648-dir grid)...").catch(() => {});
        };
        // Direction-tiled DF calibration over the replicated grid (all
        // workers busy even at res0); elevation-owner partition if the
        // tiled path is unavailable. Both paths are ash-core WASM.
        const postGrid = ashPostGrid(spatialRes);
        const neededEis = (() => {
          const s = new Set();
          for (const e of processElevs) s.add(Math.trunc((e + 60) / 5));
          for (const e of postGrid.elevs) s.add(Math.trunc((e + 60) / 5));
          if (captureDirs) for (const d of captureDirs) s.add(Math.trunc((clampNum(Number(d.elevDeg), -60, 60, 0) + 60) / 5));
          return [...s];
        })();
        let elevResults = null;
        try {
          await workerSession.setGrid(grid, neededEis);
          const tiled = await workerSession.dfCalibTiles(processElevs, dfProgress);
          if (tiled && !tiled.some((r) => !r)) elevResults = tiled;
        } catch (_) { elevResults = null; }
        if (!elevResults) {
          elevResults = await workerSession.dfCalib(processElevs, dfProgress);
          if (!elevResults || elevResults.some((r) => !r)) throw new Error("ASH DF calibration failed in worker");
        }
        const avgDbAll = new Float64Array(dfHalf);
        let numResultsAvg = 0;
        for (const res of elevResults) {
          let s = 0;
          for (let b = 0; b < dfHalf; b++) s += Math.abs(res[b]);
          if (s > 0) { numResultsAvg++; for (let b = 0; b < dfHalf; b++) avgDbAll[b] += res[b]; }
        }
        if (numResultsAvg > 0) for (let b = 0; b < dfHalf; b++) avgDbAll[b] /= numResultsAvg;
        const sortedDb = Float64Array.from(avgDbAll).sort();
        const medianDb = sortedDb[dfHalf >> 1];
        for (let b = 0; b < dfHalf; b++) avgDbAll[b] = Math.min(medianDb + 40.0, Math.max(medianDb - 20.0, avgDbAll[b]));
        const avgMagDf = new Float64Array(dfHalf);
        for (let b = 0; b < dfHalf; b++) avgMagDf[b] = db2mag(avgDbAll[b]);
        const flattenedDf = await workerSession.levelSpectrumEnds(avgMagDf, calibLowHz, calibHighHz, dfNf, fs, 0);
        const lvlDfW = await workerSession.smoothGaussianOctave(flattenedDf, 12);
        const smDf = await workerSession.smoothGaussianOctave(lvlDfW, calibSmoothN);
        const ctf = built.ctf;
        if (ctf && ctf.adjDb) {
          for (let b = 0; b < dfHalf; b++) smDf[b] = db2mag(mag2db(smDf[b]) + ctf.adjDb[b] * 0.8);
        }
        const calibFactorUp = Math.max(0.05, calibFactor);
        const invDf = new Float64Array(dfHalf);
        for (let b = 0; b < dfHalf; b++) invDf[b] = db2mag(-mag2db(smDf[b]) * calibFactorUp);
        // HRIR CTF reversal modes (upstream hrtf_df_cal_mode)
        if (hrtfDfCalMode === "Retain Diffuse-field" || hrtfDfCalMode === "Retain and level spectrum ends") {
          const ctfDb = hrtfDfCalMode === "Retain Diffuse-field" ? (ctf && ctf.plainDb) : (ctf && ctf.leDb);
          if (ctfDb) {
            for (let b = 0; b < dfHalf; b++) invDf[b] = db2mag(mag2db(invDf[b]) + ctfDb[b]);
          } else {
            showToast("CTF retain mode needs a SOFA-built HRIR dataset (precompiled NPY has no CTF); using Enable Calibration.", "warn");
          }
        }
        const isParametricCalib = calibMethod.includes("Parametric");
        const calibModeUp = calibMethod.includes("Simple") ? "simple" : "enhanced";
        let eqFilter = isParametricCalib
          ? await workerSession.buildParametricEq(invDf, calibLowHz, calibHighHz)
          : await workerSession.buildMinPhaseFilter(invDf, dfNf, firLen, calibModeUp);
        const roomTargetFir = await eqFirPrefetch.room;
        const pinnaFir = await eqFirPrefetch.pinna;
        const elfFir = await eqFirPrefetch.elf;
        const lfCompFir = await eqFirPrefetch.lfComp;
        if (!pinnaFir || !elfFir) throw new Error("ASH EQ dataset missing (driver-ear/loudness FIR) — generation aborted (fail-closed).");
        for (const firPart of [roomTargetFir, pinnaFir, lfCompFir, elfFir]) {
          if (firPart && firPart.length > 1) {
            const wasmConv = typeof convolveF32MainWasm === "function" ? convolveF32MainWasm(eqFilter, firPart) : null;
            if (wasmConv) {
              eqFilter = wasmConv;
            } else {
              const firPlan = convolveFftPlan(firPart, nextPowerOf2(eqFilter.length + firPart.length - 1));
              eqFilter = convolveFftPlanned(eqFilter, firPlan);
            }
          }
        }

        // ---- Apply EQ to true-stereo channels (upstream: convolve the
        // crop-length slice, crop to crop_samples)
        await updateProg(78, "Stage 6/6: Applying EQ chain & export scaling...");
        let tsEq;
        if (typeof convolveF32MainWasm === "function" && ashMainCoreState.ex) {
          tsEq = ts.map((ch) => convolveF32MainWasm(ch.subarray(0, cropSamples), eqFilter, cropSamples));
        } else {
          const eqPlan = convolveFftPlan(eqFilter, nextPowerOf2(cropSamples + eqFilter.length - 1));
          tsEq = ts.map((ch) => {
            const conv = convolveFftPlanned(ch.subarray(0, cropSamples), eqPlan);
            const out = new Float64Array(cropSamples);
            out.set(conv.subarray(0, Math.min(cropSamples, conv.length)));
            return out;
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
        const applyLegacyEq = (data) => {
          if (!legacyEqBiquads.length) return data;
          const tmp = new Float32Array(data.length);
          let cur = data;
          for (const bq of legacyEqBiquads) {
            applyBiquadBuffer(cur, tmp, bq);
            cur = Float64Array.from(tmp);
          }
          return cur;
        };
        if (legacyEqBiquads.length > 0) {
          for (let c = 0; c < 4; c++) tsEq[c] = applyLegacyEq(tsEq[c]);
        }

        // Upstream apply_eq_to_brirs zeroes every non-post direction in the
        // exported array; a speaker position outside the post grid therefore
        // exports as silence. Mirror that for the TS channels.
        const inPostGrid = (elev, az) => postGrid.elevs.includes(elev) && postGrid.azims.includes(az);
        if (!inPostGrid(spkFl.elevDeg, flAzIdx)) { tsEq[0].fill(0); tsEq[1].fill(0); }
        if (!inPostGrid(spkFr.elevDeg, frAzIdx)) { tsEq[2].fill(0); tsEq[3].fill(0); }

        // ---- max_amp over the exact post-process grid (upstream export)
        await updateProg(84, "Stage 6/6: Computing export peak over post grid...");
        let peakGlobal = 0;
        for (let c = 0; c < 4; c++) for (let i = 0; i < cropSamples; i++) {
          const a = Math.abs(tsEq[c][i]);
          if (a > peakGlobal) peakGlobal = a;
        }
        await workerSession.setEq({ eqFilter, cropSamples, legacyBiquads: legacyEqBiquads });
        const postPeakWorker = await workerSession.postPeak(postGrid, grid, (frac, label) => {
          updateProg(84 + Math.round(12 * frac), label || "Stage 6/6: Computing export peak over post grid...").catch(() => {});
        });
        if (postPeakWorker > peakGlobal) peakGlobal = postPeakWorker;
        if (!(peakGlobal > 0)) peakGlobal = 1e-12;

        // ---- Export scaling (upstream brir_export), float32, resample to UI rate.
        // Per-speaker gains (fde_gain_*) apply here, after max_amp, as upstream.
        const reductionGain = db2mag((10 - directGainDb) * -0.5);
        const exportScale = reductionGain / peakGlobal;
        const pairGains = [db2mag(spkFl.gainDb), db2mag(spkFl.gainDb), db2mag(spkFr.gainDb), db2mag(spkFr.gainDb)];
        let finalChs = tsEq.map((ch, c) => {
          const o = new Float32Array(cropSamples);
          const s = exportScale * pairGains[c];
          for (let i = 0; i < cropSamples; i++) o[i] = ch[i] * s;
          return o;
        });
        if (exportFs !== fs) {
          finalChs = finalChs.map((ch) => {
            const wasmRs = typeof resampleExactMainWasm === "function" ? resampleExactMainWasm(ch, fs, exportFs) : null;
            if (wasmRs) return wasmRs;
            const rs = resampleSignalExactLenAsh(Float64Array.from(ch), fs, exportFs);
            const o = new Float32Array(rs.length);
            o.set(rs);
            return o;
          });
        }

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
        await updateProg(100, `Complete: ${room.name} (${finalChs[0].length.toLocaleString()} samples @ ${exportFs} Hz)`);
        if (timerTxt) timerTxt.textContent = `${elapsedSec}s (100%)`;
        showToast(`BRIR ready: ${finalChs[0].length.toLocaleString()} samples @ ${exportFs} Hz (${elapsedSec}s).`, "success");
        return captureResult;
      } catch (err) {
        // Capture callers (Atmos/VS sets) consume `pairs` out-of-band: a
        // failure in post-capture steps (worker spectra, graph refresh)
        // must not discard a completed capture.
        if (captureResult) {
          console.warn("ASH synthesis post-capture step failed; returning capture:", err);
          return captureResult;
        }
        console.error("ASH synthesis failed:", err);
        showToast(`ASH synthesis failed: ${err.message || err}`, "error");
      } finally {
        if (synBtn) synBtn.disabled = false;
        if (workerSession) workerSession.release();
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
    function encode4chWavBuffer(channels, sampleRate, bitFormat = "32f", clampToUnit = true) {
      if (!channels || channels.length < 4 || !channels[0]?.length) return null;

      const numFrames = channels[0].length;
      const numChannels = 4;
      const isFloat = bitFormat === "32f";
      const bitsPerSample = isFloat ? 32 : 24;
      const bytesPerSample = bitsPerSample >> 3;
      const blockAlign = numChannels * bytesPerSample;
      const dataSize = numFrames * blockAlign;
      const buffer = new ArrayBuffer(44 + dataSize);
      const view = new DataView(buffer);

      const writeStr = (off, str) => {
        for (let i = 0; i < str.length; i++) view.setUint8(off + i, str.charCodeAt(i));
      };

      writeStr(0, "RIFF");
      view.setUint32(4, 36 + dataSize, true);
      writeStr(8, "WAVE");
      writeStr(12, "fmt ");
      view.setUint32(16, 16, true);
      view.setUint16(20, isFloat ? 3 : 1, true); // 3 = IEEE Float, 1 = PCM
      view.setUint16(22, numChannels, true);
      view.setUint32(24, sampleRate, true);
      view.setUint32(28, sampleRate * blockAlign, true);
      view.setUint16(32, blockAlign, true);
      view.setUint16(34, bitsPerSample, true);
      writeStr(36, "data");
      view.setUint32(40, dataSize, true);

      let ptr = 44;
      for (let f = 0; f < numFrames; f++) {
        for (let c = 0; c < 4; c++) {
          const rawVal = channels[c][f] || 0.0;
          const val = clampToUnit ? Math.max(-1.0, Math.min(1.0, rawVal)) : rawVal;
          if (isFloat) {
            view.setFloat32(ptr, val, true);
            ptr += 4;
          } else {
            const iv = Math.round(val * 8388607.0);
            view.setUint8(ptr, iv & 0xff);
            view.setUint8(ptr + 1, (iv >> 8) & 0xff);
            view.setUint8(ptr + 2, (iv >> 16) & 0xff);
            ptr += 3;
          }
        }
      }

      return buffer;
    }

    function encode4chWavAndDownload(channels, sampleRate, fileName, bitFormat = "32f") {
      const buffer = encode4chWavBuffer(channels, sampleRate, bitFormat, true);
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
          const wav = parseWavBuffer(buf);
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
        const npy = parseNpyArrayBuffer(await file.arrayBuffer());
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
        const npy = parseNpyArrayBuffer(await file.arrayBuffer());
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
      encode4chWavAndDownload(state.brirRawChannels, state.sampleRate, state.brirFileName || "ASH_True_Stereo_4ch.wav", fmt);
    });

