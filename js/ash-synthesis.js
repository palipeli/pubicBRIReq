    let ashGenerating = 0; // syntheses in progress

    // Drop the reuse caches and dataset IRs after two minutes without a
    // generation.
    let ashReuseTimer = null;
    function scheduleAshReuseRelease() {
      clearTimeout(ashReuseTimer);
      ashReuseTimer = setTimeout(() => {
        if (ashGenerating) { scheduleAshReuseRelease(); return; }
        try { ashHost.releaseCaches(); } catch (_) {}
        releaseAshDatasetCaches();
        // Reloaded from the parsed IDB cache (or the persisted user blob).
        releaseSofaIr(ashState.loadedListenerSofa);
        releaseSofaIr(ashState.loadedRoomIr?.sofa);
        releaseRoomSectors(ashState.loadedRoomIr);
      }, 120000);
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
      // Nothing is written in the first 100 ms: a DOM change queues a frame,
      // which would run before the workers' replies.
      let lastProgDomAt = tStart;
      let pendingProg = null;
      const flushProgDom = () => {
        if (!pendingProg) return;
        const { pct, label } = pendingProg;
        pendingProg = null;
        lastProgDomAt = performance.now();
        if (progWrap) progWrap.classList.remove("hidden");
        const ms = Math.round(lastProgDomAt - tStart);
        if (progBar) progBar.style.width = `${Math.min(100, Math.max(0, pct))}%`;
        if (stageTxt) stageTxt.textContent = label;
        if (timerTxt) timerTxt.textContent = `${ms} ms (${Math.round(pct)}%)`;
      };
      const updateProg = async (pct, label) => {
        pendingProg = { pct, label };
        if (pct >= 100 || performance.now() - lastProgDomAt >= 100) flushProgDom();
        try { if (opts && typeof opts.onProgress === "function") opts.onProgress(Math.min(100, Math.max(0, pct)) / 100, label); } catch (_) {}
        await yieldUi();
      };
      const db2mag = (v) => Math.pow(10.0, v / 20.0);
      const fs = 44100; // CN.FS — upstream synthesis rate, always

      ashGenerating++;
      const busyTimer = setTimeout(() => { if (synBtn) synBtn.disabled = true; }, 100);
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

        // ---- Start the EQ/LF prefetches up front. Failures still surface
        // (fail-closed) when awaited at their stages.
        const host = await ashHostReady;
        const eqFirPrefetch = {
          room: fetchAshEqFir("room", roomTarget),
          pinna: fetchAshEqFir("pinna", document.getElementById("ashDriverEarSelect").value),
          elf: fetchAshEqFir("elf", document.getElementById("ashLoudnessSelect").value),
          lfComp: fetchAshHpRolloffFir(document.getElementById("ashHpRolloffCheck").checked)
        };
        for (const p of Object.values(eqFirPrefetch)) p.catch(() => {});
        const eqFirs = Promise.all([eqFirPrefetch.room, eqFirPrefetch.pinna, eqFirPrefetch.lfComp, eqFirPrefetch.elf]);
        eqFirs.catch(() => {});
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

        // Upstream GUI disables HRIR LF suppression for anechoic spaces
        // (name contains "anechoic").
        const isAnechoicSpace = /anechoic/i.test(spaceRec?.name || room.name || "");
        const hrirPreprocessed = Boolean(sofa.ashPreprocessed);
        const lfSuppression = lfNoiseSupp && !isAnechoicSpace && !hrirPreprocessed;
        if (!(await initAshMainCore())) throw new Error("ASH WASM core unavailable (ash-core required)");

        // Direct gain (GUI %.1f rounding, then generation round 2dp, clamp +-10 dB)
        let directGainDb = Math.round(Math.round(directGainDbRaw * 10) / 10 * 100) / 100;
        directGainDb = Math.max(-10, Math.min(10, directGainDb));
        // Polarity: catalog flip already applied at fetch; net flip per mode
        const fetchFlipApplied = Boolean(sofa.catalogFlipApplied);
        let globalFlip = false;
        if (directPol === "Reversed" || directPol === "Invert") globalFlip = !fetchFlipApplied;
        else if (directPol === "Original") globalFlip = fetchFlipApplied;
        const gridScale = db2mag(directGainDb) * (globalFlip ? -1 : 1);
        const fbFiltering = zeroPhaseLfExt || lfXover < 45;
        const useSub = lfXover >= 8 && lfExt !== "none";
        const erDelaySmp = Math.trunc((earlyReflDelayMs / 1000) * fs);

        // Legacy local-only room targets (not in upstream ROOM_TARGETS)
        const legacyEqBiquads = [];
        if (roomTarget === "bk1974") {
          legacyEqBiquads.push(computeBiquadCoeffs("ls", 120, 2.5, 0.707, fs));
          legacyEqBiquads.push(computeBiquadCoeffs("hs", 4000, -2.0, 0.45, fs));
        } else if (roomTarget === "tilt1db") {
          legacyEqBiquads.push(computeBiquadCoeffs("ls", 250, 3.0, 0.45, fs));
          legacyEqBiquads.push(computeBiquadCoeffs("hs", 4000, -3.0, 0.45, fs));
        }

        const subRows = useSub ? await (lfBrirPrefetch || fetchAshLfBrir(lfExt)) : null;
        if (useSub && !subRows) throw new Error(`ASH LF-extension dataset unavailable for ${lfExt} — generation aborted (fail-closed).`);
        const dirFixUi = document.getElementById("ashDirCorrectionSelect").value;

        // Grid, room, DF calibration, EQ design, peak and export scaling
        // (native/ash-host). Per-speaker gains apply after max_amp, as upstream;
        // `captureDirs` also returns each direction's pair for the surround set.
        const result = await host.synthesize({
          sofa, room, subRows, eqFirs, progress: updateProg,
          nFft, orderCrossover, fadeStartMs, measRt60Ms, erDelaySmp,
          spkFl, spkFr, spatialRes, forceSym,
          directGainDb, gridScale, fbFiltering, useSub, lfXover, tailCropDb, maxOutLen,
          grid: {
            dirFixUi, dirFix: ashDirFixFromUi(dirFixUi), preprocessed: hrirPreprocessed,
            lfSuppression, suppCutoffHz, suppZeroPhase: zeroPhaseSupp
          },
          dfMode: hrtfDfCalMode, calibMethod, calibLowHz, calibHighHz, calibSmoothN, calibFactor, firLen,
          legacy: Float64Array.from(legacyEqBiquads.flatMap((q) => [q.b0, q.b1, q.b2, q.a1, q.a2])),
          exportFs,
          captureDirs,
          capturePairGainsDb: Array.isArray(opts?.capturePairGainsDb) ? opts.capturePairGainsDb : null
        });
        const { channels: finalChs, exportScale, peakGlobal, avgMagB, cropSamples } = result;
        captureResult = result.capture || null;

        state.sampleRate = exportFs;
        state.brirNumChannels = 4;
        state.brirLengthSamples = finalChs[0].length;
        state.brirRawChannels = finalChs;
        state.brirLoaded = true;
        state.brirExportScale = exportScale;
        state.brirMaxAmpEst = peakGlobal;
        state.brirAvgMagBLf = avgMagB;
        state.brirCropSamples = cropSamples;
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
            metaBoxEl.textContent = metaBoxEl.textContent.split(" | Synth:")[0] + ` | Synth: upstream@${ASH_UPSTREAM_COMMIT.slice(0, 7)} res${spatialRes} ${p.listenerKind}${p.listenerViaProxy ? " via proxy" : ""} FL(${spkFl.azDeg}°/${spkFl.elevDeg}°/${spkFl.gainDb}dB) FR(${spkFr.azDeg}°/${spkFr.elevDeg}°/${spkFr.gainDb}dB)`;
          }
        }
        const lSel = document.getElementById("ashListenerSelect");
        const lName = document.getElementById("ashListenerTypeSelect").value === "user_sofa"
          ? (ashState.loadedListenerSofa?.name || "UserSOFA")
          : (lSel.options[lSel.selectedIndex]?.text || "HATS");
        state.brirFileName = `ASH_${room.name.replace(/[^a-z0-9]+/gi, "_")}_${lName.replace(/[^a-z0-9]+/gi, "_")}.wav`;
        audioEngine.brirBufferCacheKey = "";

        syncSlotCardVisuals();
        scheduleAudioDspUpdate();
        // Curves, telemetry and the copy for the next page load follow later;
        // `background` callers put the previous BRIR back instead.
        if (!opts?.background) {
          deferBrirAnalysis(() => {
            if (state.brirRawChannels === finalChs && typeof persistGeneratedBrir === "function") persistGeneratedBrir();
          });
        }

        const elapsedMs = (performance.now() - tStart).toFixed(1);
        updateProg(100, `Complete: ${room.name} (${finalChs[0].length.toLocaleString()} samples @ ${exportFs} Hz)`);
        if (timerTxt) timerTxt.textContent = `${elapsedMs} ms (100%)`;
        showToast(`BRIR ready: ${finalChs[0].length.toLocaleString()} samples @ ${exportFs} Hz (${elapsedMs} ms).`, "success", "ashReadyToast");
        return captureResult;
      } catch (err) {
        console.error("ASH synthesis failed:", err);
        showToast(`ASH synthesis failed: ${err.message || err}`, "error");
      } finally {
        clearTimeout(busyTimer);
        if (!--ashGenerating && synBtn?.disabled) synBtn.disabled = false;
        scheduleAshReuseRelease();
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
    fetchSelectedRoomFile().catch(() => {});
    fetchAshCatalog(false).then(() => fetchSelectedListenerSofa()).then(scheduleAshReuseRelease).catch(() => {});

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
        syncRoomFileSlot();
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

    document.getElementById("ashSynthesizeBtn").addEventListener("click", () => { if (!ashGenerating) synthesizeAsh4chBrir(); });

    document.getElementById("ashExport4chBtn").addEventListener("click", async () => {
      if (!state.brirLoaded || !state.brirRawChannels) {
        await synthesizeAsh4chBrir();
      }
      const fmt = document.getElementById("ashExportBitDepthSelect").value;
      await encode4chWavAndDownload(state.brirRawChannels, state.sampleRate, state.brirFileName || "ASH_True_Stereo_4ch.wav", fmt);
    });

