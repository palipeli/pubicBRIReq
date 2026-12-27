    function syncPlayPauseIcons() {
      const playing = !audioEl.paused && !audioEl.ended;
      document.getElementById("iconPlay").classList.toggle("hidden", playing);
      document.getElementById("iconPause").classList.toggle("hidden", !playing);
      document.getElementById("audioTrackDot").className = playing
        ? "w-2.5 h-2.5 rounded-full bg-emerald-400 shadow-[0_0_10px_rgba(52,211,153,0.9)] shrink-0"
        : audioEngine.trackLoaded
          ? "w-2.5 h-2.5 rounded-full bg-sky-400 shrink-0"
          : "w-2.5 h-2.5 rounded-full bg-slate-500 shrink-0";
      const mBtn = document.getElementById("mushraPlayPauseBtn");
      if (mBtn) {
        mBtn.textContent = playing ? "Pause Track" : "Play Track";
      }
    }

    // Everything that names the tracks: the title (itself a select), the MUSHRA
    // select and the list in the Files drawer (ui-core track_list.rs).
    function syncAudioTrackSelectors() {
      const topSel = document.getElementById("audioTrackSelect");
      const mushraSel = document.getElementById("mushraTrackSelect");
      const { tracks, activeTrackIdx: active } = audioEngine;
      const cur = tracks[active];
      document.getElementById("audioTrackName").textContent = !cur
        ? "No track loaded"
        : tracks.length > 1 ? `[${active + 1}/${tracks.length}] ${cur.name}` : cur.name;
      if (topSel) {
        topSel.disabled = tracks.length === 0;
        topSel.replaceChildren(...tracks.map((t, i) => new Option(`${i + 1}. ${t.name}`, i, i === active, i === active)));
      }
      if (mushraSel) {
        mushraSel.replaceChildren(...(tracks.length === 0
          ? [new Option("No track loaded", "-1")]
          : tracks.map((t, i) => new Option(`Track ${i + 1}/${tracks.length}: ${t.name}`, i, i === active, i === active))));
      }
      window.onAudioTracksChanged?.();
    }

    // A track in the <audio> element costs 10 to 15 MB of decoder and buffers even
    // when silent, most of it for good. So one of known length is only shown
    // ("parked" at a position) until it is played, and again during live input.
    let parkedAt = null;
    const currentTrack = () => audioEngine.tracks[audioEngine.activeTrackIdx];
    const trackSeconds = () => (isFinite(audioEl.duration) && audioEl.duration > 0 ? audioEl.duration : currentTrack()?.seconds || 0);
    function parkAudioFile() {
      if (parkedAt !== null || !audioEl.paused || !audioEl.src || !liveRoutingState.active) return;
      parkedAt = audioEl.currentTime;
      audioEl.removeAttribute("src");
      audioEl.load();
    }
    async function wakeAudioFile() {
      if (parkedAt === null) return;
      const track = currentTrack();
      const file = await trackFile(track);
      if (parkedAt === null || track !== currentTrack()) return;
      audioEl.src = audioEngine.objectUrl = track.url ??= URL.createObjectURL(file);
      audioEl.currentTime = parkedAt;
      parkedAt = null;
    }
    function seekAudioFile(seconds) {
      if (parkedAt === null) audioEl.currentTime = seconds;
      else {
        parkedAt = seconds;
        syncAllScrubbersUI(seconds / (trackSeconds() || 1), trackSeconds());
      }
    }
    // The bundled track has a `source` to load instead of a file.
    async function trackFile(track) {
      track.loading ??= track.file ? null : fetch(track.source).then(async (res) => {
        if (!res.ok) throw new Error(`${track.name}: ${res.status}`);
        track.file = new File([await res.blob()], track.name, { type: track.type });
      }).finally(() => { track.loading = null; });
      await track.loading;
      return track.file;
    }
    function showTrackSeconds() {
      const text = formatTimeMMSS(trackSeconds());
      for (const id of ["audioDuration", "mushraDuration"]) {
        const el = document.getElementById(id);
        if (el) el.textContent = text;
      }
    }

    async function selectAudioTrack(idx, autoPlayIfWasPlaying = true) {
      if (idx < 0 || idx >= audioEngine.tracks.length) return;
      const wasPlaying = autoPlayIfWasPlaying && !audioEl.paused && !audioEl.ended;
      audioEngine.activeTrackIdx = idx;
      // Release cached decodes of non-active tracks: AudioBuffer backing
      // stores are native memory (invisible to JS-heap accounting) and
      // each is ~0.4 MB/s of stereo audio retained forever otherwise.
      // Non-active tracks re-decode on demand (getDecodedTrackBuffer).
      audioEngine.tracks.forEach((t, i) => { if (i !== idx) t.decodedBuffer = null; });
      const track = audioEngine.tracks[idx];
      parkedAt = 0;
      audioEl.removeAttribute("src");
      audioEl.load();
      audioEngine.trackLoaded = true;
      showTrackSeconds();
      if (!track.seconds) wakeAudioFile(); // its metadata tell

      document.getElementById("unloadAudioBtn").classList.remove("hidden");
      document.getElementById("audioScrubber").disabled = false;
      document.getElementById("audioCurrentTime").textContent = "00:00";
      document.getElementById("audioScrubFill").style.width = "0%";
      document.getElementById("audioScrubber").value = "0";
      const mScrub = document.getElementById("mushraScrubber");
      if (mScrub) {
        mScrub.disabled = false;
        mScrub.value = "0";
      }
      const mFill = document.getElementById("mushraScrubFill");
      if (mFill) mFill.style.width = "0%";
      const mCur = document.getElementById("mushraCurrentTime");
      if (mCur) mCur.textContent = "00:00";
      syncAudioTrackSelectors();
      syncPlayPauseIcons();

      // The context is made once, with the saved rate and latency, which app-core reads.
      await initAppCore();
      const ctx = ensureAudioContextInitialized();
      if (typeof mushraState !== "undefined" && mushraState.active && typeof loudnessMatchMushraStimuli === "function") {
        loudnessMatchMushraStimuli();
      }
      if (wasPlaying) {
        if (ctx.state === "suspended") await ctx.resume().catch(() => {});
        await wakeAudioFile();
        audioEl.play().then(() => syncPlayPauseIcons()).catch(() => {});
      }
    }

    // saved: {id, seconds} of tracks restored from storage (ui-core track_list.rs).
    function addAudioTrackFiles(fileList, saved = null) {
      const files = Array.from(fileList || []).filter((f) => f && (f.type.startsWith("audio/") || /\.(flac|mp3|wav|ogg|m4a|aac|opus|webm)$/i.test(f.name)));
      if (files.length === 0) return;
      const firstNewIdx = audioEngine.tracks.length;
      files.forEach((file, i) => {
        audioEngine.tracks.push({
          name: file.name,
          type: file.type,
          file: file.source ? null : file,
          source: file.source,
          savedId: saved?.[i].id,
          seconds: saved?.[i].seconds
        });
      });
      if (audioEngine.activeTrackIdx < 0) {
        selectAudioTrack(firstNewIdx, false);
      } else {
        syncAudioTrackSelectors();
      }
      if (!saved) showToast(`Added ${files.length} audio test track${files.length === 1 ? "" : "s"} (${audioEngine.tracks.length} total).`, "success");
    }

    document.getElementById("audioFileInput").addEventListener("change", (e) => {
      if (e.target.files?.length) addAudioTrackFiles(e.target.files);
      e.target.value = "";
    });
    document.getElementById("mushraAddTracksInput").addEventListener("change", (e) => {
      if (e.target.files?.length) addAudioTrackFiles(e.target.files);
      e.target.value = "";
    });
    document.getElementById("audioTrackSelect").addEventListener("change", (e) => {
      selectAudioTrack(parseInt(e.target.value, 10), true);
    });
    document.getElementById("mushraTrackSelect").addEventListener("change", (e) => {
      const idx = parseInt(e.target.value, 10);
      if (idx >= 0) selectAudioTrack(idx, true);
    });
    bindDropZone("audioPlayerSection", (files) => {
      if (files?.length) addAudioTrackFiles(files);
    });
    bindDropZone("mushraStudioSection", (files) => {
      if (files?.length) addAudioTrackFiles(files);
    });

    document.getElementById("unloadAudioBtn").addEventListener("click", () => removeAudioTrack(audioEngine.activeTrackIdx));

    function removeAudioTrack(idx) {
      const removed = audioEngine.tracks.splice(idx, idx >= 0 ? 1 : 0)[0];
      if (removed?.url) URL.revokeObjectURL(removed.url);
      if (removed && idx !== audioEngine.activeTrackIdx) {
        if (idx < audioEngine.activeTrackIdx) audioEngine.activeTrackIdx--;
        syncAudioTrackSelectors();
        return;
      }
      if (audioEngine.tracks.length > 0) {
        const nextIdx = Math.min(audioEngine.activeTrackIdx, audioEngine.tracks.length - 1);
        selectAudioTrack(nextIdx, false);
        showToast("Removed track; switched to next loaded test track.", "info");
        return;
      }
      audioEl.pause();
      parkedAt = null;
      audioEl.removeAttribute("src");
      audioEl.load();
      audioEngine.activeTrackIdx = -1;
      audioEngine.objectUrl = null;
      audioEngine.trackLoaded = false;
      document.getElementById("unloadAudioBtn").classList.add("hidden");
      document.getElementById("audioScrubber").disabled = true;
      document.getElementById("audioScrubber").value = "0";
      document.getElementById("audioScrubFill").style.width = "0%";
      document.getElementById("audioCurrentTime").textContent = "00:00";
      document.getElementById("audioDuration").textContent = "00:00";
      const mScrubU = document.getElementById("mushraScrubber");
      if (mScrubU) { mScrubU.disabled = true; mScrubU.value = "0"; }
      const mFillU = document.getElementById("mushraScrubFill");
      if (mFillU) mFillU.style.width = "0%";
      const mCurU = document.getElementById("mushraCurrentTime");
      if (mCurU) mCurU.textContent = "00:00";
      const mDurU = document.getElementById("mushraDuration");
      if (mDurU) mDurU.textContent = "00:00";
      syncAudioTrackSelectors();
      syncPlayPauseIcons();
      renderCanvas();
      showToast("Unloaded all audio tracks.", "info");
    }

    // One player at a time.
    audioEl.addEventListener("play", () => window.stopSpatial?.());

    async function toggleAudioPlayPause() {
      if (!audioEngine.trackLoaded) {
        showToast("Upload an audio file (FLAC, MP3, WAV, etc.) to play.", "warn");
        return;
      }
      const ctx = ensureAudioContextInitialized();
      if (ctx.state === "suspended") await ctx.resume();
      if (audioEl.paused) {
        try {
          await wakeAudioFile();
          await audioEl.play();
        } catch (err) {
          showToast(`Audio playback error: ${err.message}`, "error");
        }
      } else {
        audioEl.pause();
      }
      syncPlayPauseIcons();
    }

    function syncAllScrubbersUI(frac, duration) {
      const pctStr = `${(frac * 100).toFixed(2)}%`;
      const valStr = String(Math.round(frac * 1000));
      const curStr = formatTimeMMSS(frac * duration);
      document.getElementById("audioScrubFill").style.width = pctStr;
      document.getElementById("audioScrubber").value = valStr;
      document.getElementById("audioCurrentTime").textContent = curStr;
      const mFill = document.getElementById("mushraScrubFill");
      if (mFill) mFill.style.width = pctStr;
      const mScrub = document.getElementById("mushraScrubber");
      if (mScrub) mScrub.value = valStr;
      const mCur = document.getElementById("mushraCurrentTime");
      if (mCur) mCur.textContent = curStr;
    }

    function syncLoopButtonsUI() {
      document.getElementById("audioLoopBtn").className = audioEl.loop
        ? "lg-btn lg-btn-sky p-2 shrink-0"
        : "lg-btn p-2 text-slate-300 shrink-0";
      const mLoop = document.getElementById("mushraLoopBtn");
      if (mLoop) {
        mLoop.className = audioEl.loop
          ? "lg-btn lg-btn-sky p-1.5 shrink-0"
          : "lg-btn p-1.5 text-slate-300 shrink-0";
      }
    }

    document.getElementById("audioPlayPauseBtn").addEventListener("click", toggleAudioPlayPause);
    document.getElementById("audioRestartBtn").addEventListener("click", () => {
      if (!audioEngine.trackLoaded) return;
      seekAudioFile(0);
    });
    document.getElementById("mushraRestartBtn").addEventListener("click", () => {
      if (!audioEngine.trackLoaded) return;
      seekAudioFile(0);
    });
    document.getElementById("audioLoopBtn").addEventListener("click", () => {
      audioEl.loop = !audioEl.loop;
      syncLoopButtonsUI();
    });
    document.getElementById("mushraLoopBtn").addEventListener("click", () => {
      audioEl.loop = !audioEl.loop;
      syncLoopButtonsUI();
    });

    audioEl.addEventListener("loadedmetadata", () => {
      showTrackSeconds();
      const track = currentTrack();
      if (track && track.seconds !== audioEl.duration && isFinite(audioEl.duration)) {
        track.seconds = audioEl.duration;
        window.onAudioTracksChanged?.(); // saves it
      }
      parkAudioFile();
    });
    audioEl.addEventListener("timeupdate", () => {
      if (audioEngine.isScrubbing || !isFinite(audioEl.duration) || audioEl.duration <= 0) return;
      const frac = Math.max(0, Math.min(1, audioEl.currentTime / audioEl.duration));
      syncAllScrubbersUI(frac, audioEl.duration);
    });
    audioEl.addEventListener("play", () => {
      syncPlayPauseIcons();
      if (typeof wakeAudioMeterLoop === "function") wakeAudioMeterLoop();
    });
    audioEl.addEventListener("pause", syncPlayPauseIcons);
    audioEl.addEventListener("ended", syncPlayPauseIcons);

    function bindScrubberElement(el) {
      if (!el) return;
      el.addEventListener("pointerdown", () => { audioEngine.isScrubbing = true; });
      el.addEventListener("input", () => {
        if (!trackSeconds()) return;
        const frac = Math.max(0, Math.min(1, parseFloat(el.value) / 1000.0));
        syncAllScrubbersUI(frac, trackSeconds());
      });
      const commitSeek = () => {
        if (trackSeconds()) {
          const frac = Math.max(0, Math.min(1, parseFloat(el.value) / 1000.0));
          seekAudioFile(frac * trackSeconds());
          syncAllScrubbersUI(frac, trackSeconds());
        }
        audioEngine.isScrubbing = false;
      };
      el.addEventListener("change", commitSeek);
      el.addEventListener("pointerup", () => { audioEngine.isScrubbing = false; });
      el.addEventListener("pointercancel", () => { audioEngine.isScrubbing = false; });
    }
    bindScrubberElement(document.getElementById("audioScrubber"));
    bindScrubberElement(document.getElementById("mushraScrubber"));

    // Clickless Instant A/B DSP Bypass Toggle
    document.getElementById("audioDspToggleBtn").addEventListener("click", () => {
      audioEngine.dspActive = !audioEngine.dspActive;
      const btn = document.getElementById("audioDspToggleBtn");
      const dot = document.getElementById("audioDspToggleDot");
      const lbl = document.getElementById("audioDspToggleLabel");
      if (audioEngine.dspActive) {
        btn.className = "lg-btn lg-btn-emerald px-3.5 py-1.5 text-xs font-semibold flex items-center gap-1.5";
        dot.className = "w-2 h-2 rounded-full bg-emerald-300 shadow-[0_0_8px_rgba(110,231,183,0.9)]";
        lbl.textContent = "DSP on";
      } else {
        btn.className = "lg-btn lg-btn-amber px-3.5 py-1.5 text-xs font-semibold flex items-center gap-1.5";
        dot.className = "w-2 h-2 rounded-full bg-amber-300";
        lbl.textContent = "DSP bypassed";
      }
      if (audioEngine.ctx) {
        const now = audioEngine.ctx.currentTime;
        audioEngine.dspMasterGain.gain.setTargetAtTime(audioEngine.dspActive ? 1.0 : 0.0, now, 0.012);
        audioEngine.dryBypassGain.gain.setTargetAtTime(audioEngine.dspActive ? 0.0 : 1.0, now, 0.012);
      }
    });

    // Safety Limiter Toggle
    document.getElementById("audioLimiterBtn").addEventListener("click", () => {
      audioEngine.limiterEnabled = !audioEngine.limiterEnabled;
      const btn = document.getElementById("audioLimiterBtn");
      btn.textContent = audioEngine.limiterEnabled ? "Limiter on" : "Limiter off";
      btn.className = audioEngine.limiterEnabled
        ? "lg-btn lg-btn-emerald px-3 py-1.5 text-xs font-mono"
        : "lg-btn px-3 py-1.5 text-xs font-mono text-slate-300";
      wireOutputStage();
    });

    // Output Gain Slider & Mute Button
    function syncAudioOutputGain() {
      const lbl = document.getElementById("audioOutputVolLabel");
      lbl.textContent = audioEngine.muted
        ? "MUTE"
        : `${audioEngine.outputGainDb >= 0 ? "+" : ""}${audioEngine.outputGainDb.toFixed(1)} dB`;
      document.getElementById("iconVolOn").classList.toggle("hidden", audioEngine.muted);
      document.getElementById("iconVolMute").classList.toggle("hidden", !audioEngine.muted);
      if (audioEngine.ctx && audioEngine.outputGainNode) {
        const lin = audioEngine.muted ? 0.0 : Math.pow(10.0, audioEngine.outputGainDb / 20.0);
        audioEngine.outputGainNode.gain.setTargetAtTime(lin, audioEngine.ctx.currentTime, 0.01);
      }
    }

    document.getElementById("audioOutputVolSlider").addEventListener("input", (e) => {
      audioEngine.outputGainDb = parseFloat(e.target.value);
      if (audioEngine.muted) audioEngine.muted = false;
      syncAudioOutputGain();
    });
    document.getElementById("audioMuteBtn").addEventListener("click", () => {
      audioEngine.muted = !audioEngine.muted;
      syncAudioOutputGain();
    });
    document.getElementById("audioClipLed").addEventListener("click", () => {
      audioEngine.clipped = false;
      document.getElementById("audioClipLed").className =
        "lg-pill px-2.5 py-1 text-[10px] font-mono font-bold text-slate-400 shrink-0 transition";
    });

    // Spacebar Play/Pause shortcut when not typing in an input
    document.addEventListener("keydown", (e) => {
      if (e.code !== "Space") return;
      const tag = document.activeElement?.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || document.activeElement?.isContentEditable) return;
      if (audioEngine.trackLoaded) {
        e.preventDefault();
        toggleAudioPlayPause();
      }
    });

    /**
     * ============================================================================
     * 13. ECO GLASS SEGMENTED CONTROL THUMB SYNC
     * ============================================================================
     */
    function syncSegmentedThumb(containerId, activeBtn, tint) {
      const container = document.getElementById(containerId);
      if (!container || !activeBtn) return;
      const thumb = container.querySelector(".lg-seg-thumb");
      if (!thumb) return;
      const x = activeBtn.offsetLeft;
      const w = activeBtn.offsetWidth;
      if (w <= 0) return;
      if (tint) thumb.setAttribute("data-tint", tint);
      thumb.style.width = `${w}px`;
      thumb.style.transform = `translate3d(${x}px, 0, 0)`;
      thumb.style.opacity = "1";
    }

    function syncAllSegmentedThumbs() {
      syncSegmentedThumb(
        "anchorModeSeg",
        document.getElementById(
          state.anchorMode === "linked"
            ? "btnNormLinked"
            : state.anchorMode === "independent"
              ? "btnNormIndep"
              : "btnRawSpl"
        ),
        "emerald"
      );
      syncSegmentedThumb(
        "workbenchTabSeg",
        document.getElementById(state.activeWorkbenchTab === "effetune" ? "tabEffeTuneWorkbench" : "tabApoWorkbench"),
        state.activeWorkbenchTab === "effetune" ? "purple" : "amber"
      );
      syncSegmentedThumb(
        "toolModeSeg",
        document.getElementById(state.graphToolMode === "eq" ? "toolModeEqBtn" : "toolModePanBtn"),
        state.graphToolMode === "eq" ? "purple" : "sky"
      );
    }

    window.addEventListener("resize", () => {
      syncAllSegmentedThumbs();
    }, { passive: true });

    window.addEventListener("load", () => {
      requestAnimationFrame(() => syncAllSegmentedThumbs());
    });

    // Resync on any geometry change of a segmented container: popover
    // show/hide, late Tailwind class generation, font swap. The thumb is
    // absolutely positioned, so syncing cannot retrigger the observer.
    if (typeof ResizeObserver === "function") {
      const segObserver = new ResizeObserver(() => syncAllSegmentedThumbs());
      document.querySelectorAll(".lg-segmented").forEach((el) => segObserver.observe(el));
    }
    if (document.fonts && document.fonts.ready) {
      document.fonts.ready.then(() => syncAllSegmentedThumbs()).catch(() => {});
    }

