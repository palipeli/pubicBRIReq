    /**
     * ============================================================================
     * 4. 4-CHANNEL TRUE-STEREO BRIR WAV PARSER & RADIX-2 COOLEY-TUKEY FFT ENGINE
     * ============================================================================
     */
    function nextPowerOf2(n) {
      let p = 1;
      while (p < n) p <<= 1;
      return p;
    }

    function computeRadix2FFT(re, im) {
      const n = re.length;
      let j = 0;
      for (let i = 0; i < n; i++) {
        if (i < j) {
          const tr = re[i]; re[i] = re[j]; re[j] = tr;
          const ti = im[i]; im[i] = im[j]; im[j] = ti;
        }
        let m = n >> 1;
        while (m >= 1 && j >= m) {
          j -= m;
          m >>= 1;
        }
        j += m;
      }

      for (let size = 2; size <= n; size <<= 1) {
        const half = size >> 1;
        const theta = (-2.0 * Math.PI) / size;
        const wStepRe = Math.cos(theta);
        const wStepIm = Math.sin(theta);

        for (let start = 0; start < n; start += size) {
          let wRe = 1.0;
          let wIm = 0.0;
          for (let k = 0; k < half; k++) {
            const evenIdx = start + k;
            const oddIdx = evenIdx + half;
            const tRe = wRe * re[oddIdx] - wIm * im[oddIdx];
            const tIm = wRe * im[oddIdx] + wIm * re[oddIdx];

            re[oddIdx] = re[evenIdx] - tRe;
            im[oddIdx] = im[evenIdx] - tIm;
            re[evenIdx] += tRe;
            im[evenIdx] += tIm;

            const nextWRe = wRe * wStepRe - wIm * wStepIm;
            wIm = wRe * wStepIm + wIm * wStepRe;
            wRe = nextWRe;
          }
        }
      }
    }

    function applyAuditoryWindow(samples, fs, windowMode) {
      const len = samples.length;
      const out = new Float64Array(len);
      if (windowMode === "full") {
        out.set(samples);
        return out;
      }
      const cutoffSec = windowMode === "20ms" ? 0.020 : 0.050;
      const fadeSec = windowMode === "20ms" ? 0.003 : 0.005;
      const cutoffSamples = Math.min(len, Math.round(cutoffSec * fs));
      const fadeSamples = Math.max(1, Math.round(fadeSec * fs));
      const fadeStart = Math.max(0, cutoffSamples - fadeSamples);

      for (let i = 0; i < cutoffSamples; i++) {
        if (i < fadeStart) {
          out[i] = samples[i];
        } else {
          const u = (i - fadeStart) / fadeSamples;
          const w = 0.5 * (1.0 + Math.cos(Math.PI * u));
          out[i] = samples[i] * w;
        }
      }
      return out;
    }

    // WAV decoding lives in ash-core (wav_info/wav_decode, js/ash-worker-pool.js
    // decodeWavMainWasm); this wrapper only maps decoded channels to the
    // app's 4ch layout. Async because the main-thread core loads async
    // (disk-cached after first fetch); all call sites are in async flows.
    async function parseWavBuffer(arrayBuffer) {
      const decoded = await decodeWavMainWasm(arrayBuffer);
      const { sampleRate, numChannels, numFrames, channels } = decoded;
      let fourCh;
      if (numChannels >= 4) {
        fourCh = [channels[0], channels[1], channels[2], channels[3]];
      } else if (numChannels === 2) {
        fourCh = [channels[0], new Float32Array(numFrames), new Float32Array(numFrames), channels[1]];
        showToast("2ch stereo WAV detected; mapped to ipsilateral LL/RR with zero cross-terms.", "warn");
      } else {
        fourCh = [channels[0], new Float32Array(numFrames), new Float32Array(numFrames), new Float32Array(channels[0])];
        showToast("1ch mono WAV detected; duplicated to LL/RR.", "warn");
      }
      return { sampleRate, numChannels, numFrames, fourCh };
    }

    /**
     * Maps dense linear FFT spectrum onto the 1024-point log-frequency grid using
     * energy-conserving fractional-bin pooling so high-frequency comb energy is exact.
     */
    function mapComplexFftToLogGrid(re, im, nFft, fs, freqGridArr) {
      const gridSize = freqGridArr.length;
      const halfBins = nFft >> 1;
      const binHz = fs / nFft;
      const outRe = new Float64Array(gridSize);
      const outIm = new Float64Array(gridSize);
      const outMagSq = new Float64Array(gridSize);

      for (let i = 0; i < gridSize; i++) {
        const fCenter = freqGridArr[i];
        const fLo = i === 0 ? fCenter * 0.98 : Math.sqrt(freqGridArr[i - 1] * fCenter);
        const fHi = i === gridSize - 1 ? fCenter * 1.02 : Math.sqrt(fCenter * freqGridArr[i + 1]);

        const exactBin = fCenter / binHz;
        const b0 = Math.floor(exactBin);
        const b1 = Math.min(halfBins, b0 + 1);
        const frac = exactBin - b0;
        const cRe = re[b0] * (1 - frac) + re[b1] * frac;
        const cIm = im[b0] * (1 - frac) + im[b1] * frac;
        outRe[i] = cRe;
        outIm[i] = cIm;

        const loBin = Math.max(1, Math.floor(fLo / binHz));
        const hiBin = Math.min(halfBins, Math.ceil(fHi / binHz));
        if (hiBin <= loBin) {
          outMagSq[i] = cRe * cRe + cIm * cIm;
        } else {
          let sumSq = 0.0;
          let count = 0;
          for (let b = loBin; b <= hiBin; b++) {
            sumSq += re[b] * re[b] + im[b] * im[b];
            count++;
          }
          outMagSq[i] = count > 0 ? sumSq / count : cRe * cRe + cIm * cIm;
        }
      }

      return { re: outRe, im: outIm, magSq: outMagSq };
    }

    /**
     * Computes exact zero-padded FFT spectra and ISO 3382 acoustic telemetry for the loaded BRIR.
     */
    // Pure compute half of analyzeBrirSpectraAndTelemetry (no state/DOM):
    // identical arithmetic, runnable in a worker. `irParams` is the resolved
    // getEffeTuneIrStageParams() result or null; freqGridArr is the log grid.
    function computeBrirSpectraData(params) {
      const { rawChs, fs, channelOrder, timeWindow, irParams, freqGridArr } = params;
      // ash-core main instance (js/ash-worker-pool.js) when ready: windowed FFT spectra +
      // telemetry in Rust; JS radix-2 path below is the bootstrap fallback.
      if (typeof analyzeBrirMainWasm === "function") {
        const wasmData = analyzeBrirMainWasm(rawChs, fs, channelOrder, timeWindow, irParams, freqGridArr);
        if (wasmData) return wasmData;
      }
      const L = rawChs[0].length;
      const nFft = nextPowerOf2(Math.max(2 * L, 65536));

      const energy = rawChs.map((ch) => {
        let e = 0;
        for (let i = 0; i < ch.length; i++) e += ch[i] * ch[i];
        return e;
      });
      const outerEner = energy[0] + energy[3];
      const innerEner = energy[1] + energy[2];
      const outerGreater = outerEner >= innerEner;

      const idxLL = 0;
      const idxLR = channelOrder === "LL_LR_RL_RR" ? 1 : 2;
      const idxRL = channelOrder === "LL_LR_RL_RR" ? 2 : 1;
      const idxRR = 3;
      const mapIndices = [idxLL, idxLR, idxRL, idxRR];

      // When an enabled EffeTune IR Reverb stage is loaded, spectra describe
      // the EffeTune-prepared IR (leading-silence slice + energy
      // normalization + cut/decay/trim), matching the audible wet path.
      const mappedRawForSpectra = mapIndices.map((idx) => rawChs[idx]);
      const spectraSourceChs = irParams
        ? prepareBrirEffeTune(mappedRawForSpectra, fs, irParams).channels
        : mappedRawForSpectra;

      const spectra = [];
      for (let m = 0; m < 4; m++) {
        const winSamples = applyAuditoryWindow(spectraSourceChs[m], fs, timeWindow);
        const re = new Float64Array(nFft);
        const im = new Float64Array(nFft);
        re.set(winSamples);
        computeRadix2FFT(re, im);
        spectra.push(mapComplexFftToLogGrid(re, im, nFft, fs, freqGridArr));
      }

      const spectraByKey = {
        LL: spectra[0],
        LR: spectra[1],
        RL: spectra[2],
        RR: spectra[3]
      };

      const findPeakSample = (arr) => {
        let maxV = 0, maxI = 0;
        for (let i = 0; i < arr.length; i++) {
          const a = Math.abs(arr[i]);
          if (a > maxV) { maxV = a; maxI = i; }
        }
        return maxI;
      };
      const peakLL = findPeakSample(rawChs[idxLL]);
      const peakRR = findPeakSample(rawChs[idxRR]);
      const itdMs = ((peakRR - peakLL) / fs) * 1000.0;

      const calcC50 = (arr) => {
        const split = Math.min(arr.length, Math.round(0.050 * fs));
        let eEarly = 0, eLate = 0;
        for (let i = 0; i < arr.length; i++) {
          const sq = arr[i] * arr[i];
          if (i < split) eEarly += sq;
          else eLate += sq;
        }
        return eLate > 1e-24 ? 10.0 * Math.log10(Math.max(1e-24, eEarly) / eLate) : 40.0;
      };
      const c50L = calcC50(rawChs[idxLL]);
      const c50R = calcC50(rawChs[idxRR]);

      const ll = rawChs[idxLL];
      let totE = 0;
      for (let i = 0; i < ll.length; i++) totE += ll[i] * ll[i];
      let remE = totE;
      let idxM5 = -1, idxM25 = -1;
      for (let i = 0; i < ll.length; i++) {
        remE -= ll[i] * ll[i];
        const db = 10.0 * Math.log10(Math.max(1e-30, remE) / Math.max(1e-30, totE));
        if (idxM5 < 0 && db <= -5.0) idxM5 = i;
        if (idxM25 < 0 && db <= -25.0) { idxM25 = i; break; }
      }
      const rt60Ms = idxM5 >= 0 && idxM25 > idxM5 ? ((idxM25 - idxM5) / fs) * 3.0 * 1000.0 : (L / fs) * 1000.0;

      let eL1k = 0, eR1k = 0, cnt1k = 0;
      for (let i = 0; i < freqGridArr.length; i++) {
        if (freqGridArr[i] >= 891.0 && freqGridArr[i] <= 1122.0) {
          eL1k += spectra[0].magSq[i] + spectra[2].magSq[i];
          eR1k += spectra[3].magSq[i] + spectra[1].magSq[i];
          cnt1k++;
        }
      }
      const gain1kDb = 10.0 * Math.log10(Math.max(1e-24, (eL1k + eR1k) / Math.max(1, 2 * cnt1k)));
      const ild1kDb = 10.0 * Math.log10(Math.max(1e-24, eR1k) / Math.max(1e-24, eL1k));

      return {
        spectraByKey,
        spectraList: spectra,
        telemetry: { itdMs, ild1kDb, c50L, c50R, gain1kDb, binRes: fs / nFft, rt60Ms },
        nFft,
        preparedFromPreset: Boolean(irParams),
        outerGreater
      };
    }

    function applyBrirSpectraData(data, fs) {
      state.brirFftSize = data.nFft;
      state.brirPreparedFromPreset = data.preparedFromPreset;
      state.brirGridSpectra = data.spectraByKey;
      state.brirTelemetry = data.telemetry;
      const t = data.telemetry;
      const mapHintEl = document.getElementById("brirAutoMapHint");
      mapHintEl.textContent = data.outerGreater
        ? "Outer ch0/3 > Inner ch1/2 (LL,LR,RL,RR)"
        : "Inner ch1/2 > Outer ch0/3 (check LL,RL,LR,RR)";
      document.getElementById("brirTelemetryCard").classList.remove("hidden");
      document.getElementById("telItd").textContent = `${t.itdMs >= 0 ? "+" : ""}${t.itdMs.toFixed(2)} ms`;
      document.getElementById("telIld").textContent = `${t.ild1kDb >= 0 ? "+" : ""}${t.ild1kDb.toFixed(2)} dB`;
      document.getElementById("telC50").textContent = `${t.c50L.toFixed(1)} / ${t.c50R.toFixed(1)} dB`;
      document.getElementById("telGain1k").textContent = `${t.gain1kDb >= 0 ? "+" : ""}${t.gain1kDb.toFixed(2)} dB`;
      document.getElementById("telBinRes").textContent = `${(fs / data.nFft).toFixed(2)} Hz`;
      document.getElementById("telRt60").textContent = `${Math.round(t.rt60Ms)} ms`;
      document.getElementById("fftStatusBadge").textContent = `FFT: ${data.nFft.toLocaleString()} pts (${(fs / data.nFft).toFixed(2)} Hz/bin)`;
    }

    function analyzeBrirSpectraAndTelemetry() {
      if (!state.brirLoaded || !state.brirRawChannels) {
        state.brirGridSpectra = null;
        state.brirTelemetry = null;
        document.getElementById("brirTelemetryCard").classList.add("hidden");
        document.getElementById("fftStatusBadge").textContent = "FFT: Standby";
        return;
      }
      const fs = state.sampleRate;
      const data = computeBrirSpectraData({
        rawChs: state.brirRawChannels,
        fs,
        channelOrder: state.channelOrder,
        timeWindow: state.brirTimeWindow,
        irParams: getEffeTuneIrStageParams(),
        freqGridArr: freqGrid
      });
      applyBrirSpectraData(data, fs);
    }

    /**
     * ============================================================================
     * 5. FILE PARSERS (COMPENSATED HEADPHONE FR, EFFETUNE PRESET JSON, EQUALIZER APO)
     * ============================================================================
     */
    /**
     * ============================================================================
     * 1:1 PORT OF EFFETUNE IR PREPARATION (upstream js/ir-library/
     * ir-preparation.js prepareIr + utils/measurement-dsp/onset.js):
     * leading-silence slice, optional direct cut, energy normalization
     * (true-stereo: single gain sqrt(channels/totalEnergy)), RT60-based
     * decay shaping, trim with Hann fade-out, final renormalization.
     * Used for both the live audio convolver buffers and, when an EffeTune
     * preset with an enabled IR Reverb stage is loaded, the analyzer spectra.
     * ============================================================================
     */
    function detectEffeTuneLeadingSilence(frameEnergies, sampleRate) {
      let leading = 0;
      while (leading < frameEnergies.length && frameEnergies[leading] <= 1e-20) leading++;
      if (leading === frameEnergies.length) return { onsetFrame: 0, leadingSilenceFrames: 0 };
      const windowFrames = Math.max(8, Math.round(sampleRate * 0.001));
      const windowEnergy = new Float64Array(frameEnergies.length);
      let running = 0, peak = 0;
      for (let f = 0; f < frameEnergies.length; f++) {
        running += frameEnergies[f];
        if (f >= windowFrames) running -= frameEnergies[f - windowFrames];
        windowEnergy[f] = running;
        if (running > peak) peak = running;
      }
      const threshold = peak * 0.01;
      let onset = leading;
      while (onset < windowEnergy.length && windowEnergy[onset] < threshold) onset++;
      if (onset === windowEnergy.length) onset = leading;
      return { onsetFrame: onset, leadingSilenceFrames: leading };
    }

    function effeTuneFrameEnergies(channels, channelGains = null) {
      const energies = new Float64Array(channels[0].length);
      for (let ci = 0; ci < channels.length; ci++) {
        const gain = channelGains ? channelGains[ci] : 1;
        const ch = channels[ci];
        for (let f = 0; f < ch.length; f++) { const s = ch[f] * gain; energies[f] += s * s; }
      }
      return energies;
    }

    function effeTuneChannelEnergies(channels) {
      return channels.map((ch) => { let e = 0; for (let i = 0; i < ch.length; i++) e += ch[i] * ch[i]; return e; });
    }

    function effeTuneNormGainsFromEnergies(energies, trueStereo) {
      if (trueStereo) {
        let total = 0;
        for (const e of energies) total += e;
        const g = total > 0 ? Math.sqrt(energies.length / total) : 1;
        return new Float64Array(energies.length).fill(g);
      }
      return Float64Array.from(energies, (e) => (e > 0 ? 1 / Math.sqrt(e) : 1));
    }

    function estimateEffeTuneRt60(channels, sampleRate, channelGains = null) {
      const energies = effeTuneFrameEnergies(channels, channelGains);
      const accumulated = new Float64Array(energies.length);
      let total = 0;
      for (let f = energies.length - 1; f >= 0; f--) { total += energies[f]; accumulated[f] = total; }
      if (!(total > 0)) return null;
      let count = 0, sumT = 0, sumDb = 0, sumTDb = 0, sumT2 = 0;
      for (let f = 0; f < accumulated.length; f++) {
        const db = 10 * Math.log10(accumulated[f] / total);
        if (db > -5 || db < -35) continue;
        const t = f / sampleRate;
        count++; sumT += t; sumDb += db; sumTDb += t * db; sumT2 += t * t;
      }
      const den = count * sumT2 - sumT * sumT;
      if (count < 8 || den === 0) return null;
      const slope = (count * sumTDb - sumT * sumDb) / den;
      return slope < 0 ? -60 / slope : null;
    }

    function effeTuneDecayShape(frames, sampleRate, decayPercent, rt60Seconds) {
      if (decayPercent === 100 || !(rt60Seconds > 0)) return null;
      const extraSlope = (-60 / rt60Seconds) * (100 / decayPercent - 1);
      const endDb = extraSlope * (frames - 1) / sampleRate;
      return { extraSlope, offsetDb: endDb > 0 ? endDb : 0 };
    }

    function effeTuneDecayGain(shape, frame, sampleRate) {
      return shape ? Math.pow(10, (shape.extraSlope * frame / sampleRate - shape.offsetDb) / 20) : 1;
    }

    function effeTuneFadeOutGain(index, fadeFrames) {
      const phase = fadeFrames === 1 ? 1 : index / (fadeFrames - 1);
      return 0.5 + 0.5 * Math.cos(Math.PI * phase);
    }

    // Resolved EffeTune IR Reverb parameters from the loaded preset (null when
    // no effectively-enabled IR Reverb stage exists).
    function getEffeTuneIrStageParams(presetObj = null) {
      const pr = presetObj || state.preset;
      const st = pr?.pipeline?.find((s) => s.name === "IR Reverb") || null;
      if (!st || !isPipelineStageEffectivelyEnabled(st, pr)) return null;
      const p = st.parameters || {};
      return {
        stage: st,
        cm: typeof p.cm === "string" ? p.cm : "auto",
        dw: typeof p.dw === "number" ? Math.max(-96, Math.min(12, p.dw)) : -15,
        de: typeof p.de === "boolean" ? p.de : true,
        dl: typeof p.dl === "number" ? Math.max(-96, Math.min(12, p.dl)) : 0,
        pd: typeof p.pd === "number" ? Math.max(0, Math.min(500, p.pd)) : 0,
        dc: Boolean(p.dc),
        co: typeof p.co === "number" ? Math.max(-20, Math.min(50, p.co)) : 0,
        dt: typeof p.dt === "number" ? Math.max(10, Math.min(400, p.dt)) : 100,
        tr: typeof p.tr === "number" ? Math.max(1, Math.min(100, p.tr)) : 100
      };
    }

    // Single-entry memo: analyzer spectra and the live convolver both prepare
    // the same BRIR with the same IR params back-to-back. Source channel arrays
    // are never mutated in place after load (this function copies before
    // scaling), and callers only read the prepared channels, so reuse is exact.
    let _prepareBrirEffeTuneCache = null;
    function prepareBrirEffeTune(mappedChs, fs, irParams) {
      const dcNorm = Boolean(irParams?.dc);
      const coNorm = irParams?.co ?? 0;
      const dtNorm = irParams?.dt ?? 100;
      const trNorm = irParams?.tr ?? 100;
      const cacheHit = _prepareBrirEffeTuneCache;
      if (
        cacheHit &&
        cacheHit.fs === fs &&
        cacheHit.dc === dcNorm && cacheHit.co === coNorm && cacheHit.dt === dtNorm && cacheHit.tr === trNorm &&
        cacheHit.srcs.length === mappedChs.length &&
        cacheHit.srcs.every((s, i) => s === mappedChs[i])
      ) {
        return cacheHit.result;
      }
      // ash-core prepare_ir (js/ash-worker-pool.js) when the main instance is ready; the JS
      // implementation below remains the bootstrap fallback mirroring it.
      if (typeof prepareIrMainWasm === "function") {
        const wasmResult = prepareIrMainWasm(mappedChs, fs, { dc: dcNorm, co: coNorm, dt: dtNorm, tr: trNorm });
        if (wasmResult) {
          _prepareBrirEffeTuneCache = { srcs: Array.from(mappedChs), fs, dc: dcNorm, co: coNorm, dt: dtNorm, tr: trNorm, result: wasmResult };
          return wasmResult;
        }
      }
      const fullFrames = mappedChs[0].length;
      const maxFrames = fullFrames;
      const trueStereo = mappedChs.length === 4;
      const dc = dcNorm;
      const co = coNorm;
      const dt = dtNorm;
      const tr = trNorm;
      const detected = detectEffeTuneLeadingSilence(effeTuneFrameEnergies(mappedChs), fs);
      const leading = detected.leadingSilenceFrames;
      let startFrame = leading;
      if (dc) {
        const cutFrame = detected.onsetFrame + Math.round((co * fs) / 1000);
        const afterCut = cutFrame + 1;
        if (afterCut > startFrame) startFrame = afterCut;
      }
      if (startFrame >= fullFrames) startFrame = fullFrames - 1;

      let reference = null;
      if (dc) {
        const refChs = mappedChs.map((c) => c.subarray(leading));
        const initialGains = effeTuneNormGainsFromEnergies(effeTuneChannelEnergies(refChs), trueStereo);
        const rt60 = estimateEffeTuneRt60(refChs, fs, initialGains);
        let outFramesReq = Math.round((refChs[0].length * tr) / 100);
        if (outFramesReq < 1) outFramesReq = 1;
        if (outFramesReq > maxFrames) outFramesReq = maxFrames;
        const shape = effeTuneDecayShape(refChs[0].length, fs, dt, rt60);
        const truncated = outFramesReq < refChs[0].length;
        const fadeFrames = truncated ? Math.min(2048, outFramesReq) : 0;
        const fadeStart = outFramesReq - fadeFrames;
        const energies = new Float64Array(refChs.length);
        for (let f = 0; f < outFramesReq; f++) {
          const dg = effeTuneDecayGain(shape, f, fs);
          let fg = 1;
          if (truncated && f >= fadeStart) fg = effeTuneFadeOutGain(f - fadeStart, fadeFrames);
          for (let ci = 0; ci < refChs.length; ci++) {
            const s = refChs[ci][f] * initialGains[ci] * dg * fg;
            energies[ci] += s * s;
          }
        }
        reference = {
          initialGains,
          finalGains: effeTuneNormGainsFromEnergies(Array.from(energies), trueStereo),
          shape
        };
      }

      let channels = mappedChs.map((c) => Float64Array.from(c.subarray(startFrame)));
      if (dc) {
        const fadeFrames = Math.min(64, channels[0].length);
        for (let f = 0; f < fadeFrames; f++) {
          const phase = fadeFrames === 1 ? 1 : f / (fadeFrames - 1);
          const g = 0.5 - 0.5 * Math.cos(Math.PI * phase);
          for (const ch of channels) ch[f] *= g;
        }
      }
      const initialGains = reference ? reference.initialGains : effeTuneNormGainsFromEnergies(effeTuneChannelEnergies(channels), trueStereo);
      channels.forEach((ch, i) => {
        const g = initialGains[i];
        if (g !== 1) for (let f = 0; f < ch.length; f++) ch[f] *= g;
      });

      const shape = reference ? reference.shape : effeTuneDecayShape(channels[0].length, fs, dt, estimateEffeTuneRt60(channels, fs));
      const decayOffset = reference ? startFrame - leading : 0;
      if (shape) {
        for (let f = 0; f < channels[0].length; f++) {
          const g = effeTuneDecayGain(shape, f + decayOffset, fs);
          for (const ch of channels) ch[f] *= g;
        }
      }

      let outputFrames = Math.round((channels[0].length * tr) / 100);
      if (outputFrames < 1) outputFrames = 1;
      if (outputFrames > maxFrames) outputFrames = maxFrames;
      const truncated = outputFrames < channels[0].length;
      if (truncated) {
        channels = channels.map((c) => c.slice(0, outputFrames));
        const fadeFrames = Math.min(2048, channels[0].length);
        const fadeStart = channels[0].length - fadeFrames;
        for (let idx = 0; idx < fadeFrames; idx++) {
          const g = effeTuneFadeOutGain(idx, fadeFrames);
          for (const ch of channels) ch[fadeStart + idx] *= g;
        }
      }
      const finalGains = reference ? reference.finalGains : effeTuneNormGainsFromEnergies(effeTuneChannelEnergies(channels), trueStereo);
      channels.forEach((ch, i) => {
        const g = finalGains[i];
        if (g !== 1) for (let f = 0; f < ch.length; f++) ch[f] *= g;
      });
      const result = { channels, leadingSilenceFrames: leading, startFrame, initialGains, finalGains };
      _prepareBrirEffeTuneCache = { srcs: Array.from(mappedChs), fs, dc: dcNorm, co: coNorm, dt: dtNorm, tr: trNorm, result };
      return result;
    }

    function parseCompensatedIemText(rawText, targetChannel = "BOTH", label = "Compensated headphone FR") {
      const lines = rawText.split(/\r?\n/);
      const ptsL = [];
      const ptsR = [];
      let hasThreeCols = false;

      for (const line of lines) {
        const trimmed = line.trim();
        if (!trimmed || trimmed.startsWith("#") || trimmed.startsWith("*") || trimmed.startsWith(";")) continue;
        const parts = trimmed.split(/[\s,;|\t]+/).map(Number);
        if (parts.length >= 2 && isFinite(parts[0]) && parts[0] > 0 && isFinite(parts[1])) {
          const f = parts[0];
          const v1 = parts[1];
          if (parts.length >= 3 && isFinite(parts[2])) {
            hasThreeCols = true;
            ptsL.push({ f, db: v1 });
            ptsR.push({ f, db: parts[2] });
          } else {
            ptsL.push({ f, db: v1 });
          }
        }
      }

      if (ptsL.length < 2) {
        throw new Error("Could not find at least 2 valid (Frequency, dB) data rows.");
      }

      if (hasThreeCols) {
        state.iemPointsL = ptsL;
        state.iemPointsR = ptsR;
      } else if (targetChannel === "L") {
        state.iemPointsL = ptsL;
      } else if (targetChannel === "R") {
        state.iemPointsR = ptsL;
      } else {
        state.iemPointsL = ptsL;
        state.iemPointsR = ptsL.map((p) => ({ ...p }));
      }

      state.iemLoaded = true;
      state.iemLabel = label;
      syncSlotCardVisuals();
      recalculateAll();
    }

    function parseEqualizerApoText(rawText, fileName = "APO Overlay.txt") {
      const lines = rawText.split(/\r?\n/);
      let preampDb = 0.0;
      let currentChannel = "BOTH";
      const filters = [];

      const typeMap = {
        pk: "pk", peaking: "pk",
        ls: "ls", lsc: "ls", lowshelf: "ls",
        hs: "hs", hsc: "hs", highshelf: "hs",
        lp: "lp", lpq: "lp", lowpass: "lp",
        hp: "hp", hpq: "hp", highpass: "hp",
        bp: "bp", bandpass: "bp",
        no: "no", notch: "no",
        ap: "ap", allpass: "ap"
      };

      for (const rawLine of lines) {
        const line = rawLine.split("#")[0].trim();
        if (!line) continue;

        const preMatch = line.match(/^Preamp:\s*([+-]?\d+(?:\.\d+)?)\s*dB/i);
        if (preMatch) {
          preampDb += parseFloat(preMatch[1]);
          continue;
        }

        const chMatch = line.match(/^Channel:\s*(.+)$/i);
        if (chMatch) {
          const chTok = chMatch[1].trim().toUpperCase();
          if (chTok === "L" || chTok === "LEFT" || chTok === "1") currentChannel = "L";
          else if (chTok === "R" || chTok === "RIGHT" || chTok === "2") currentChannel = "R";
          else currentChannel = "BOTH";
          continue;
        }

        const filtMatch = line.match(
          /^Filter(?:\s+\d+)?:\s*(ON|OFF)\s+([A-Za-z]+)\s+Fc\s+(\d+(?:\.\d+)?)\s*Hz(?:\s+Gain\s+([+-]?\d+(?:\.\d+)?)\s*dB)?(?:\s+Q\s+(\d+(?:\.\d+)?))?/i
        );
        if (filtMatch) {
          const enabled = filtMatch[1].toUpperCase() === "ON";
          const rawType = filtMatch[2].toLowerCase();
          const type = typeMap[rawType] || "pk";
          const f0 = parseFloat(filtMatch[3]) || 1000;
          const gainDb = filtMatch[4] !== undefined ? parseFloat(filtMatch[4]) : 0.0;
          const q = filtMatch[5] !== undefined ? parseFloat(filtMatch[5]) : 0.7071;
          filters.push({
            id: `apo_${Date.now()}_${filters.length}`,
            enabled,
            type,
            f0,
            gainDb,
            q,
            channel: currentChannel
          });
        }
      }

      state.apoOverlay = {
        enabled: true,
        preampDb,
        filters,
        fileName
      };
      syncSlotCardVisuals();
      renderPeqWorkbench();
      recalculateAll();
    }

    function normalizePeqStageParameters(stage) {
      if (!stage.parameters) stage.parameters = {};
      const p = stage.parameters;
      if (typeof p.mg !== "number") p.mg = 0;
      for (let b = 0; b < 15; b++) {
        if (typeof p[`f${b}`] !== "number") p[`f${b}`] = DEFAULT_15_BAND_FREQS[b];
        if (typeof p[`g${b}`] !== "number") p[`g${b}`] = 0;
        if (typeof p[`q${b}`] !== "number") p[`q${b}`] = 1.0;
        if (typeof p[`t${b}`] !== "string") p[`t${b}`] = "pk";
        if (typeof p[`e${b}`] !== "boolean") p[`e${b}`] = false;
      }
      if (!stage._origParams) {
        stage._origParams = JSON.parse(JSON.stringify(p));
      }
    }

    function loadEffeTunePresetObject(parsed, fileName = "Preset.effetune_preset") {
      if (!parsed || !Array.isArray(parsed.pipeline)) {
        throw new Error("Invalid EffeTune preset JSON: missing 'pipeline' array.");
      }

      const cloned = JSON.parse(JSON.stringify(parsed));
      let repairedLegacyIrDw = false;
      for (const stage of cloned.pipeline) {
        if (typeof stage.enabled !== "boolean") stage.enabled = true;
        if (stage.name === "15Band PEQ" || stage.name === "PEQ") {
          normalizePeqStageParameters(stage);
        } else if (stage.name === "IR Reverb") {
          if (!stage.parameters) stage.parameters = {};
          // EffeTune IR Reverb `dw` is Wet Level in dB (-96 to +12 dB), clamped
          // to that range by the upstream kernel parameter limits.
          if (typeof stage.parameters.dw === "number" && (stage.parameters.dw > 12 || stage.parameters.dw < -96)) {
            stage.parameters.dw = Math.max(-96, Math.min(12, stage.parameters.dw));
            repairedLegacyIrDw = true;
          }
          stage._origIrParams = JSON.parse(JSON.stringify(stage.parameters));
        }
      }

      state.preset = cloned;
      state.presetFileName = fileName;

      // Preserve `irStage.parameters` untouched so exported presets keep their exact original wet gain.
      if (repairedLegacyIrDw) {
        showToast("Detected out-of-range IR Reverb wet level (legacy export) and clamped it to the EffeTune range (-96 to +12 dB).", "warn");
      }

      syncSlotCardVisuals();
      renderUtilityPipelineList();
      renderPeqWorkbench();
      // IR preparation (cut/decay/trim/normalization) depends on the preset's
      // IR Reverb stage, so refresh prepared BRIR spectra when one loads.
      if (state.brirLoaded) analyzeBrirSpectraAndTelemetry();
      recalculateAll();
    }

