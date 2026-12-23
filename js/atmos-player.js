    /**
     * ============================================================================
     * 30. DOLBY ATMOS (E-AC-3 JOC) PLAYER TAB
     * ============================================================================
     * Decodes E-AC-3 JOC with the upstream OpenJOC WASM bridge speaker
     * renderer (vendor/openjoc/, js/atmos-worker.js) into discrete speaker
     * channels, then folds them binaurally through a dedicated generalized
     * upmix71-core stage instance (js/upmix71.js builders, identity routing
     * in canonical slot order FL FR C LFE SL SR RL RR TFL TFR TBL TBR).
     * Playback shares the MAIN AudioContext: decode Worker -> ring-buffer
     * AudioWorklet (js/atmos-ring-processor.js) -> stage -> volume ->
     * dspInputBus (the EffeTune chain), with the IR Reverb stage dry-bypassed
     * by live parameter patch and Virtual Surround forced inactive so the
     * user's EQ/corrections apply exactly once and the BRIR stages zero times.
     * The tab is a full player: a session-only library of named playlists
     * over a shared track pool, metadata/artwork probed from file slices
     * (MP4 ilst tags + dec3/stts/stsz, raw E-AC-3 syncframe header), repeat /
     * shuffle, skim-to-seek and per-speaker solo/mute. The room BRIR set uses
     * the room selected on BRIR & Calibration (mirrored here so it can be
     * changed from either tab). Layouts are the upstream WASM speaker presets
     * 5.1 / 7.1 / 5.1.4 / 7.1.4 (codes 0..3).
     * ============================================================================ */
    const ATMOS_ASSET_V = "20261223-13";
    const ATMOS_SPEAKERS = ["FL", "FR", "C", "LFE", "SL", "SR", "RL", "RR", "TFL", "TFR", "TBL", "TBR"];
    // Canonical slot for every channel label OpenJOC can emit (its own names
    // FC/Ls/Rs/Lb/Rb plus this app's C/SL/SR/RL/RR aliases).
    const ATMOS_SLOT_OF = {
      FL: 0, FR: 1, C: 2, FC: 2, LFE: 3,
      SL: 4, Ls: 4, SR: 5, Rs: 5, RL: 6, Lb: 6, RR: 7, Rb: 7,
      TFL: 8, TFR: 9, TBL: 10, TBR: 11
    };
    const ATMOS_LAYOUTS = {
      "5.1": { code: 0, channels: ["FL", "FR", "FC", "LFE", "Ls", "Rs"] },
      "7.1": { code: 1, channels: ["FL", "FR", "FC", "LFE", "Lb", "Rb", "Ls", "Rs"] },
      "5.1.4": { code: 2, channels: ["FL", "FR", "FC", "LFE", "Ls", "Rs", "TFL", "TFR", "TBL", "TBR"] },
      "7.1.4": { code: 3, channels: ["FL", "FR", "FC", "LFE", "Lb", "Rb", "Ls", "Rs", "TFL", "TFR", "TBL", "TBR"] },
      // 2.0 is the only further upstream preset that fits the 12-slot ring;
      // 9.1.4/22.2 need more channels than the stage carries.
      "2.0": { code: 6, channels: ["FL", "FR"] }
    };
    // Speaker directions follow OpenJOC's virtual-speaker geometry
    // (openjoc-scene SpeakerLayoutPreset::virtual_speaker_direction, +X right,
    // +Y front, +Z up: az = atan2(x, y), el = atan2(z, hypot(x, y))), signed
    // with negative = left like the rest of this app. Heights (|x|=|y|=|z|=1)
    // sit at elevation atan2(1, sqrt 2) = 35.26 deg -> 35 on the HRIR grid.
    // LFE is not spatialized (center pair, lowpassed).
    const ATMOS_DIRS = {
      FL: { azimuthDeg: -45, elevationDeg: 0 }, FR: { azimuthDeg: 45, elevationDeg: 0 },
      C: { azimuthDeg: 0, elevationDeg: 0 }, LFE: { azimuthDeg: 0, elevationDeg: 0 },
      SL: { azimuthDeg: -90, elevationDeg: 0 }, SR: { azimuthDeg: 90, elevationDeg: 0 },
      RL: { azimuthDeg: -135, elevationDeg: 0 }, RR: { azimuthDeg: 135, elevationDeg: 0 },
      TFL: { azimuthDeg: -45, elevationDeg: 35 }, TFR: { azimuthDeg: 45, elevationDeg: 35 },
      TBL: { azimuthDeg: -135, elevationDeg: 35 }, TBR: { azimuthDeg: 135, elevationDeg: 35 }
    };

    let atmosCtx = null;
    let atmosRingNode = null;
    let atmosStage = null;
    let atmosStageConnected = false; // ring->stage->gain graph live (only while playing)
    let atmosGainNode = null;
    let atmosWorker = null;
    let atmosWorkerReady = null;
    let atmosEpoch = 0;
    let atmosStreamRate = 0;
    let atmosDurationSec = null;
    let atmosSampleCount = 0; // demuxed AUs (1536 samples each) for seek/duration
    let atmosForwarded = 0; // source samples forwarded to the ring processor
    let atmosDemandCredit = 0; // frames credited to the worker, not yet received as chunks
    let atmosConsumed = 0; // source samples reported consumed by the processor
    let atmosPlaying = false;
    let atmosLoaded = false;
    let atmosLastFile = null;
    let atmosPendingAutoplay = false;
    let atmosPairsCache = null; // { grid, key, floats }
    let atmosIrCache = null; // { floats, taps, rate, key, fromRoom }
    let atmosBrirSetData = null; // { floats: 12*2*taps, fs, taps } Atmos room set
    let atmosAutoPreampDb = 0; // clipping guard from the summed IR peak
    let atmosPeakCache = null;
    let atmosMeterHold = null; // decay-hold per-channel meter ballistics
    let atmosLevelEls = null; // cached per-speaker meter elements (invalidated on rebuild)
    let atmosMeterRaf = null;
    let atmosIrSaved = null; // saved IR-stage params/gains for bypass restore
    let atmosChainQueue = Promise.resolve(); // serialize enter/exit topology changes
    let atmosRingModuleCtx = null; // ctx the ring worklet module was added to
    let atmosSplitter = null;
    let atmosAnalyserL = null;
    let atmosAnalyserR = null;
    let atmosMeterHoldLR = null;
    let atmosMeterLast = 0; // rAF timestamp of the last meter paint
    let atmosRingConsumed = 0; // source samples consumed by the ring since the last flush
    let atmosConsumedBase = 0; // stream position of the ring's zero after a seek
    let atmosLoadedKey = null; // pool key of the file currently loaded in the worker
    let atmosLoadToken = 0; // invalidates stale async loads
    let atmosSeekPreviewSec = null; // time label preview while skimming
    let atmosLastMetaAt = 0;
    let atmosLastPosStateAt = 0;
    let atmosLastStatsAt = 0; // throttle for on-demand OpenJOC stats requests
    let atmosUnderruns = 0; // ring underruns since the last load (crackle risk)
    let atmosStopToken = 0; // invalidates a queued teardown after a replay
    let atmosIdleTimer = null; // paused-stage disposal after a quiet period
    // Decoded OAMD object positions (TS 103 420 room cube) queued per object
    // and shown when the playhead reaches each record's start sample.
    const atmosObjectQueue = new Map(); // objectIndex -> [{start, ramp, x, y, z, active}]
    const atmosObjectTrails = new Map(); // objectIndex -> [{x, y, z, t}]
    const atmosObjectEnvelope = new Map(); // objectIndex -> {env, at} pulse level (audio-time decay)
    let atmosObjectLevels = null; // latest ring levels {peaks, at} for object sector energy
    let atmosObjectOrigin = null; // first session sample after a seek/load
    let atmosObjectRaf = null;
    let atmosObjectCountShown = -1;
    let atmosConsumedAt = 0; // performance.now() when atmosConsumed last changed
    let atmosSceneProj = null; // projection from the last layout pass
    let atmosRoomSyncing = false; // re-entrancy guard for the two room selects
    let atmosStageSwapChain = Promise.resolve(); // serialize stage rebuilds

    // Playlist library (session only): named playlists share a track pool
    // keyed by file fingerprint (name|size|lastModified), so one file can sit
    // in several playlists without duplicating its blob or artwork.
    const atmosTrackPool = new Map();
    const atmosPlaylists = [{ id: 1, name: "Playlist 1", trackKeys: [] }];
    let atmosActivePlaylistId = 1;
    let atmosNextPlaylistId = 2;
    let atmosCurrentKey = null;
    let atmosLastRandomIdx = -1;
    // Local persistence of the playlist library (IndexedDB, same DB as the
    // preset library): playlists + track metadata under one kv record, each
    // track's blob under a "files" record. Survives reloads and cache clears.
    const ATMOS_LIB_KEY = "atmosLibraryV1";
    const ATMOS_TRACK_PREFIX = "atmosTrack:";
    let atmosPersistTimer = null;
    let atmosPersistChain = Promise.resolve();
    let atmosPersistReady = false; // set once the boot restore finished
    let atmosPersistWarned = false;

    // Atmos shares the main AudioContext: the fold feeds dspInputBus (the
    // EffeTune chain), and only the BRIR stages are bypassed while it plays
    // (IR Reverb dry-patched, Virtual Surround forced inactive - see
    // atmosEnterChain/atmosExitChain below). The main transport and live
    // input keep their own controls untouched.


    function atmosDb2Lin(db) { return Math.pow(10.0, (Number(db) || 0) / 20.0); }
    function atmosFmtTime(sec) {
      if (!isFinite(sec)) return "--:--";
      const t = Math.max(0, Math.round(sec));
      return `${Math.floor(t / 60)}:${String(t % 60).padStart(2, "0")}`;
    }
    function atmosSetStatus(text) {
      const el = document.getElementById("atmosStatusLine");
      if (el && el.textContent !== text) el.textContent = text;
    }
    function atmosSetMeta(text) {
      const el = document.getElementById("atmosStreamMeta");
      if (el && el.textContent !== text) el.textContent = text;
    }

    function ensureAtmosState() {
      if (!state.atmos || typeof state.atmos !== "object") {
        state.atmos = { layout: "7.1.4", preampDb: 0, volumeDb: 0, channels: {} };
      }
      const cfg = state.atmos;
      if (!ATMOS_LAYOUTS[cfg.layout]) cfg.layout = "7.1.4";
      if (!isFinite(Number(cfg.preampDb))) cfg.preampDb = 0;
      if (!isFinite(Number(cfg.volumeDb))) cfg.volumeDb = 0;
      // OpenJOC decoder policies (defaults are the upstream behaviour:
      // unity dialnorm, DRC Line, validation Auto, no OAMD trim override).
      cfg.dialnormMode = cfg.dialnormMode === 0 ? 0 : 1;
      if (!["off", "line", "rf", "custom"].includes(cfg.drcMode)) cfg.drcMode = "line";
      if (!isFinite(Number(cfg.drcBoost))) cfg.drcBoost = 100;
      if (!isFinite(Number(cfg.drcCut))) cfg.drcCut = 100;
      if (!["auto", "etsi", "vendor"].includes(cfg.validationProfile)) cfg.validationProfile = "auto";
      cfg.oamdTrim = Math.max(0, Math.min(8, Number(cfg.oamdTrim) || 0));
      if (typeof cfg.roomId !== "string") cfg.roomId = "";
      if (!["off", "all", "one"].includes(cfg.repeat)) cfg.repeat = "off";
      cfg.shuffle = !!cfg.shuffle;
      cfg.showObjects = cfg.showObjects !== false;
      if (!cfg.channels || typeof cfg.channels !== "object") cfg.channels = {};
      for (const id of ATMOS_SPEAKERS) {
        const ch = cfg.channels[id];
        if (!ch || typeof ch !== "object") cfg.channels[id] = { gainDb: 0, muted: false, solo: false };
        else {
          if (!isFinite(Number(ch.gainDb))) ch.gainDb = 0;
          ch.muted = !!ch.muted;
          ch.solo = !!ch.solo;
        }
      }
      return cfg;
    }

    // One audibility rule for both the live stage parameters and the clipping
    // guard: mute wins on the same channel; any solo restricts to soloed
    // channels.
    function atmosAnySolo() {
      const cfg = ensureAtmosState();
      return ATMOS_SPEAKERS.some((id) => cfg.channels[id].solo);
    }
    function atmosChannelAudible(id) {
      const cfg = ensureAtmosState();
      const ch = cfg.channels[id];
      if (ch.muted) return false;
      return !atmosAnySolo() || ch.solo;
    }
    function atmosEffectiveGain(id) {
      const ch = ensureAtmosState().channels[id];
      return atmosChannelAudible(id) ? atmosDb2Lin(ch.gainDb) : 0;
    }

    // ------------------------------------------------------------------
    // Minimal progressive-MP4 E-AC-3 sample extractor (no dependency).
    // Parses moov>trak>mdia>minf>stbl (stsd/stts/stsz/stsc/stco|co64) and
    // returns per-sample bytes + PTS seconds. Fragmented MP4 (moof) and
    // non-ec-3 sample entries are rejected with an actionable message.
    // ------------------------------------------------------------------
    function atmosDemuxMp4(buf) {
      const u8 = new Uint8Array(buf);
      const dv = new DataView(buf);
      const typeAt = (off) => String.fromCharCode(u8[off], u8[off + 1], u8[off + 2], u8[off + 3]);
      function boxes(start, end) {
        const out = [];
        let p = start;
        while (p + 8 <= end) {
          let size = dv.getUint32(p);
          const type = typeAt(p + 4);
          let header = 8;
          if (size === 1) {
            size = Number(dv.getBigUint64(p + 8));
            header = 16;
          } else if (size === 0) size = end - p;
          if (size < header || p + size > end + 8) break;
          out.push({ type, start: p, size, header, content: p + header, end: Math.min(end, p + size) });
          p += size;
        }
        return out;
      }
      const find = (list, type) => list.find((b) => b.type === type);
      const top = boxes(0, buf.byteLength);
      if (find(top, "moof") || find(top, "mvex")) throw new Error("Fragmented MP4 (fMP4) is not supported — use a progressive .m4a/.mp4 or a raw .ec3 file.");
      const moov = find(top, "moov");
      if (!moov) throw new Error("No moov box found — not a playable MP4/M4A file.");
      const moovKids = boxes(moov.content, moov.end);

      function parseTables(stbl) {
        const kids = boxes(stbl.content, stbl.end);
        const stsd = find(kids, "stsd");
        if (!stsd || stsd.end - stsd.content < 16) return null;
        // stsd content: version/flags (4) + entry_count (4) + sample entry
        // (size 4, format 4, ...).
        const entryFormat = typeAt(stsd.content + 12);
        if (entryFormat !== "ec-3") return null;
        const stsz = find(kids, "stsz");
        const stts = find(kids, "stts");
        const stsc = find(kids, "stsc");
        const stco = find(kids, "stco");
        const co64 = find(kids, "co64");
        if (!stsz || !stts || !stsc || !(stco || co64)) return null;
        // stsz
        let p = stsz.content + 4;
        const uniformSize = dv.getUint32(p); p += 4;
        const sampleCount = dv.getUint32(p); p += 4;
        const sizes = new Array(sampleCount);
        for (let i = 0; i < sampleCount; i++) sizes[i] = uniformSize || dv.getUint32(p + i * 4);
        // stts
        p = stts.content + 4;
        const sttsCount = dv.getUint32(p); p += 4;
        const deltas = [];
        let totalTicks = 0;
        for (let i = 0; i < sttsCount; i++) {
          const cnt = dv.getUint32(p), delta = dv.getUint32(p + 4); p += 8;
          for (let k = 0; k < cnt; k++) { deltas.push(delta); totalTicks += delta; }
        }
        // stsc
        p = stsc.content + 4;
        const stscCount = dv.getUint32(p); p += 4;
        const stscEntries = [];
        for (let i = 0; i < stscCount; i++) {
          stscEntries.push({ first: dv.getUint32(p), per: dv.getUint32(p + 4) }); p += 12;
        }
        // chunk offsets
        const coff = co64 || stco;
        p = coff.content + 4;
        const chunkCount = dv.getUint32(p); p += 4;
        const chunkOffsets = [];
        for (let i = 0; i < chunkCount; i++) {
          chunkOffsets.push(co64 ? Number(dv.getBigUint64(p + i * 8)) : dv.getUint32(p + i * 4));
        }
        // sample file offsets in decode order
        const offsets = new Array(sampleCount);
        let si = 0;
        for (let ci = 0; ci < chunkCount && si < sampleCount; ci++) {
          let per = 1;
          for (const e of stscEntries) if (ci + 1 >= e.first) per = e.per;
          let off = chunkOffsets[ci];
          for (let k = 0; k < per && si < sampleCount; k++) {
            offsets[si++] = off;
            off += sizes[si - 1];
          }
        }
        return { sizes, offsets, deltas, totalTicks, sampleCount };
      }

      for (const trak of moovKids.filter((b) => b.type === "trak")) {
        const mdia = find(boxes(trak.content, trak.end), "mdia");
        if (!mdia) continue;
        const mdiaKids = boxes(mdia.content, mdia.end);
        const mdhd = find(mdiaKids, "mdhd");
        let timescale = 48000;
        if (mdhd) {
          const ver = u8[mdhd.content];
          timescale = dv.getUint32(mdhd.content + (ver === 1 ? 20 : 12)) || 48000;
        }
        const minf = find(mdiaKids, "minf");
        const stbl = minf && find(boxes(minf.content, minf.end), "stbl");
        if (!stbl) continue;
        const tables = parseTables(stbl);
        if (!tables) continue;
        const samples = [];
        let cum = 0;
        for (let i = 0; i < tables.sampleCount; i++) {
          const off = tables.offsets[i], size = tables.sizes[i];
          if (off == null || off + size > buf.byteLength) continue;
          // Own copy per sample (transferable to the decode worker).
          samples.push({ bytes: new Uint8Array(buf, off, size).slice(), ptsSec: cum / timescale });
          cum += tables.deltas[i] || 0;
        }
        if (samples.length) {
          return { samples, durationSec: tables.totalTicks / timescale, timescale };
        }
      }
      throw new Error("No E-AC-3 (ec-3) audio track found in this MP4/M4A file. Atmos JOC tracks are usually .m4a with ec-3; a raw .ec3 elementary stream also works.");
    }

    // ------------------------------------------------------------------
    // Track metadata: tags, artwork and stream parameters, read from slices
    // so importing a playlist never loads whole audio files into memory.
    // ------------------------------------------------------------------
    const ATMOS_ID3_GENRES = "Blues;Classic Rock;Country;Dance;Disco;Funk;Grunge;Hip-Hop;Jazz;Metal;New Age;Oldies;Other;Pop;R&B;Rap;Reggae;Rock;Techno;Industrial;Alternative;Ska;Death Metal;Pranks;Soundtrack;Euro-Techno;Ambient;Trip-Hop;Vocal;Jazz+Funk;Fusion;Trance;Classical;Instrumental;Acid;House;Game;Sound Clip;Gospel;Noise;AlternRock;Bass;Soul;Punk;Space;Meditative;Instrumental Pop;Instrumental Rock;Ethnic;Gothic;Darkwave;Techno-Industrial;Electronic;Pop-Folk;Eurodance;Dream;Southern Rock;Comedy;Cult;Gangsta;Top 40;Christian Rap;Pop/Funk;Jungle;Native American;Cabaret;New Wave;Psychadelic;Rave;Showtunes;Trailer;Lo-Fi;Tribal;Acid Punk;Acid Jazz;Polka;Retro;Musical;Rock & Roll;Hard Rock";

    function atmosFingerprint(file) {
      return `${file.name}|${file.size}|${file.lastModified || 0}`;
    }
    function atmosFmtBytes(n) {
      if (!isFinite(n) || n <= 0) return "--";
      if (n >= 1024 * 1024 * 1024) return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GB`;
      if (n >= 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
      if (n >= 1024) return `${(n / 1024).toFixed(0)} kB`;
      return `${n} B`;
    }
    function atmosFmtBitrate(bps) {
      if (!isFinite(bps) || bps <= 0) return "--";
      return bps >= 1e6 ? `${(bps / 1e6).toFixed(2)} Mbps` : `${Math.round(bps / 1000)} kbps`;
    }
    function atmosFmtRate(hz) {
      return hz ? `${(hz / 1000).toFixed(1)} kHz` : "--";
    }
    // Layout label from a channel count (E-AC-3 is 5.1 or 7.1 in practice).
    function atmosLayoutLabel(channels) {
      if (!channels) return "";
      if (channels === 1) return "1.0";
      if (channels === 2) return "2.0";
      if (channels === 6) return "5.1";
      if (channels === 8) return "7.1";
      if (channels === 10) return "5.1.4";
      if (channels === 12) return "7.1.4";
      return `${channels}ch`;
    }
    function atmosParseName(name) {
      const base = String(name || "Untitled").replace(/\.[^.]+$/, "");
      const m = base.match(/^\s*(.+?)\s+-\s+(.+)$/);
      return m ? { artist: m[1], title: m[2] } : { artist: "", title: base };
    }

    // Generic ISO-BMFF box walker over [start, end) in an in-memory buffer.
    function atmosBoxList(u8, dv, start, end) {
      const out = [];
      let p = start;
      while (p + 8 <= end) {
        let size = dv.getUint32(p);
        const type = String.fromCharCode(u8[p + 4], u8[p + 5], u8[p + 6], u8[p + 7]);
        let header = 8;
        if (size === 1) {
          if (p + 16 > end) break;
          size = Number(dv.getBigUint64(p + 8));
          header = 16;
        } else if (size === 0) size = end - p;
        if (size < header || p + size > end) break;
        out.push({ type, start: p, size, header, content: p + header, end: p + size });
        p += size;
      }
      return out;
    }

    async function atmosTopBoxes(file) {
      const out = [];
      let pos = 0;
      while (pos + 8 <= file.size) {
        const head = new Uint8Array(await file.slice(pos, Math.min(file.size, pos + 16)).arrayBuffer());
        const dv = new DataView(head.buffer);
        let size = dv.getUint32(0);
        const type = String.fromCharCode(head[4], head[5], head[6], head[7]);
        let header = 8;
        if (size === 1) {
          if (head.length < 16) break;
          size = Number(dv.getBigUint64(8));
          header = 16;
        } else if (size === 0) size = file.size - pos;
        if (size < header) break;
        out.push({ type, start: pos, size, content: pos + header });
        pos += size;
      }
      return out;
    }

    function atmosIlstData(u8, dv, item) {
      return atmosBoxList(u8, dv, item.content, item.end).find((b) => b.type === "data") || null;
    }
    function atmosIlstText(u8, data) {
      if (!data || data.content + 8 > data.end) return "";
      try { return new TextDecoder().decode(u8.subarray(data.content + 8, data.end)).replace(/\0+$/, ""); } catch (_) { return ""; }
    }

    function atmosParseIlst(u8, dv, ilst, meta) {
      for (const item of atmosBoxList(u8, dv, ilst.content, ilst.end)) {
        const data = atmosIlstData(u8, dv, item);
        switch (item.type) {
          case "\u00A9nam": meta.title = atmosIlstText(u8, data); break;
          case "\u00A9ART": meta.artist = atmosIlstText(u8, data); break;
          case "aART": meta.albumArtist = atmosIlstText(u8, data); break;
          case "\u00A9alb": meta.album = atmosIlstText(u8, data); break;
          case "\u00A9gen": meta.genre = atmosIlstText(u8, data); break;
          case "\u00A9day": meta.year = atmosIlstText(u8, data).slice(0, 10); break;
          case "\u00A9wrt": meta.composer = atmosIlstText(u8, data); break;
          case "\u00A9too": meta.encoder = atmosIlstText(u8, data); break;
          case "gnre": {
            if (data && data.content + 10 <= data.end) {
              const idx = (u8[data.content + 8] << 8) | u8[data.content + 9];
              const g = ATMOS_ID3_GENRES.split(";")[idx - 1];
              if (g) meta.genre = g;
            }
            break;
          }
          case "trkn": {
            if (data && data.content + 12 <= data.end) meta.trackNo = (u8[data.content + 10] << 8) | u8[data.content + 11];
            break;
          }
          case "covr": {
            if (data && !meta.artBytes && data.content + 8 < data.end) {
              const start = data.content + 8;
              meta.artBytes = u8.slice(start, data.end);
              meta.artMime = u8[start] === 0xFF && u8[start + 1] === 0xD8 ? "image/jpeg"
                : u8[start] === 0x89 && u8[start + 1] === 0x50 ? "image/png" : "image/jpeg";
            }
            break;
          }
          default: break;
        }
      }
    }

    async function atmosProbeMp4(file) {
      const top = await atmosTopBoxes(file);
      const moov = top.find((b) => b.type === "moov");
      if (!moov) throw new Error("no moov box");
      const buf = await file.slice(moov.start, moov.start + moov.size).arrayBuffer();
      const u8 = new Uint8Array(buf);
      const dv = new DataView(buf);
      const kids = atmosBoxList(u8, dv, moov.content - moov.start, buf.byteLength);
      const meta = { container: "MP4/M4A", codec: "" };

      for (const trak of kids.filter((b) => b.type === "trak")) {
        const mdia = atmosBoxList(u8, dv, trak.content, trak.end).find((b) => b.type === "mdia");
        if (!mdia) continue;
        const mdiaKids = atmosBoxList(u8, dv, mdia.content, mdia.end);
        const minf = mdiaKids.find((b) => b.type === "minf");
        const stbl = minf && atmosBoxList(u8, dv, minf.content, minf.end).find((b) => b.type === "stbl");
        if (!stbl) continue;
        const stblKids = atmosBoxList(u8, dv, stbl.content, stbl.end);
        const stsd = stblKids.find((b) => b.type === "stsd");
        if (!stsd) continue;
        const entryStart = stsd.content + 8;
        if (entryStart + 36 > stsd.end) continue;
        const format = String.fromCharCode(u8[entryStart + 4], u8[entryStart + 5], u8[entryStart + 6], u8[entryStart + 7]);
        if (format !== "ec-3" && format !== "ac-3") continue;
        meta.format = format;
        meta.codec = format === "ec-3" ? "E-AC-3" : "AC-3";
        // AudioSampleEntry: channelcount at +24, 16.16 samplerate at +32.
        meta.channels = dv.getUint16(entryStart + 24) || 0;
        meta.sampleRate = dv.getUint32(entryStart + 32) >>> 16 || 0;
        const entryKids = atmosBoxList(u8, dv, entryStart + 8 + 28, stsd.end);
        const dec3 = entryKids.find((b) => b.type === "dec3");
        if (dec3 && dec3.content + 4 <= dec3.end) {
          // dec3: data_rate(13) num_ind_sub(3), then per substream
          // fscod(2) bsid(5) reserved(1) asvc(1) bsmod(3) acmod(3) lfeon(1)…
          const w0 = dv.getUint16(dec3.content);
          meta.nominalBitrate = (w0 >>> 3) * 1000;
          meta.substreams = 1 + (w0 & 0x7);
          const w1 = dv.getUint16(dec3.content + 2);
          const acmod = (w1 >>> 1) & 0x7;
          const lfeon = w1 & 0x1;
          const bedCh = [2, 1, 2, 3, 3, 4, 4, 5][acmod] + lfeon;
          if (bedCh) { meta.channels = bedCh; meta.channelLayout = atmosLayoutLabel(bedCh); }
        }
        const mdhd = mdiaKids.find((b) => b.type === "mdhd");
        let timescale = meta.sampleRate || 48000;
        if (mdhd) {
          const ver = u8[mdhd.content];
          timescale = dv.getUint32(mdhd.content + (ver === 1 ? 20 : 12)) || timescale;
        }
        const stts = stblKids.find((b) => b.type === "stts");
        if (stts && stts.content + 8 <= stts.end) {
          let p = stts.content + 4;
          const n = dv.getUint32(p); p += 4;
          let ticks = 0;
          for (let i = 0; i < n && p + 8 <= stts.end; i++) { ticks += dv.getUint32(p) * dv.getUint32(p + 4); p += 8; }
          if (ticks) meta.durationSec = ticks / timescale;
        }
        const stsz = stblKids.find((b) => b.type === "stsz");
        if (stsz && stsz.content + 12 <= stsz.end) {
          let p = stsz.content + 4;
          const uniform = dv.getUint32(p); p += 4;
          const count = dv.getUint32(p); p += 4;
          if (uniform) meta.audioBytes = uniform * count;
          else {
            let sum = 0;
            for (let i = 0; i < count && p + i * 4 + 4 <= stsz.end; i++) sum += dv.getUint32(p + i * 4);
            meta.audioBytes = sum;
          }
          meta.sampleCount = count;
        }
        break; // first audio track wins
      }
      if (!meta.codec) throw new Error("no E-AC-3 track");

      const tagSources = [];
      const udta = kids.find((b) => b.type === "udta");
      if (udta) {
        const m = atmosBoxList(u8, dv, udta.content, udta.end).find((b) => b.type === "meta");
        if (m) tagSources.push(m);
      }
      const directMeta = kids.find((b) => b.type === "meta");
      if (directMeta) tagSources.push(directMeta);
      for (const m of tagSources) {
        // meta is a full box: children start after version/flags.
        const ilst = atmosBoxList(u8, dv, m.content + 4, m.end).find((b) => b.type === "ilst");
        if (ilst) { atmosParseIlst(u8, dv, ilst, meta); break; }
      }
      if (meta.durationSec && meta.audioBytes) meta.bitrate = meta.audioBytes * 8 / meta.durationSec;
      else if (meta.nominalBitrate) meta.bitrate = meta.nominalBitrate;
      meta.sizeBytes = file.size;
      return meta;
    }

    async function atmosProbeEac3(file) {
      const head = new Uint8Array(await file.slice(0, Math.min(file.size, 65536)).arrayBuffer());
      let p = 0;
      while (p + 8 <= head.length && !(head[p] === 0x0B && head[p + 1] === 0x77)) p++;
      if (p + 8 > head.length) throw new Error("no E-AC-3 syncframe");
      let bit = (p + 2) * 8;
      const readBits = (n) => {
        let v = 0;
        for (let i = 0; i < n; i++) {
          const byte = head[bit >> 3];
          v = (v << 1) | ((byte >> (7 - (bit & 7))) & 1);
          bit++;
        }
        return v;
      };
      readBits(2); readBits(3); // strmtyp, substreamid
      const frmsiz = readBits(11); // frame size in 16-bit words, minus one
      const fscod = readBits(2);
      let sampleRate = [48000, 44100, 32000][fscod];
      let numBlocks = 6;
      if (fscod === 3) {
        const fscod2 = readBits(2);
        sampleRate = [24000, 22050, 16000][fscod2] || 24000;
      } else {
        numBlocks = [1, 2, 3, 6][readBits(2)];
      }
      const acmod = readBits(3);
      const lfeon = readBits(1);
      readBits(5); // bsid
      const channels = [2, 1, 2, 3, 3, 4, 4, 5][acmod] + (lfeon ? 1 : 0);
      const frameBytes = (frmsiz + 1) * 2;
      const samples = numBlocks * 256;
      const bitrate = sampleRate ? frameBytes * 8 * sampleRate / samples : 0;
      return {
        container: "EC-3", codec: "E-AC-3", format: "ec-3",
        sampleRate, channels, channelLayout: atmosLayoutLabel(channels),
        bitrate, nominalBitrate: bitrate,
        durationSec: bitrate ? file.size * 8 / bitrate : null,
        sizeBytes: file.size
      };
    }

    function atmosCompleteMeta(meta, file) {
      const fb = atmosParseName(file.name);
      const out = Object.assign({
        title: "", artist: "", album: "", genre: "", year: "", trackNo: null,
        sampleRate: 0, channels: 0, channelLayout: "", bitrate: 0, nominalBitrate: 0,
        durationSec: null, sizeBytes: file.size, container: "", codec: ""
      }, meta || {});
      if (!out.title) out.title = fb.title;
      if (!out.artist) out.artist = fb.artist;
      if (!out.channelLayout) out.channelLayout = atmosLayoutLabel(out.channels);
      return out;
    }

    async function atmosProbeFile(file) {
      const ext = String(file.name || "").toLowerCase();
      let isMp4 = /\.(m4a|mp4|mov|m4v)$/.test(ext) || String(file.type || "").includes("mp4");
      if (!isMp4 && !/\.(ec3|eac3|ac3)$/.test(ext)) {
        const head = new Uint8Array(await file.slice(0, 12).arrayBuffer());
        isMp4 = head.length >= 8 && head[4] === 0x66 && head[5] === 0x74 && head[6] === 0x79 && head[7] === 0x70;
      }
      try {
        return atmosCompleteMeta(isMp4 ? await atmosProbeMp4(file) : await atmosProbeEac3(file), file);
      } catch (err) {
        return atmosCompleteMeta({ probeError: err.message || String(err) }, file);
      }
    }

    // ------------------------------------------------------------------
    // Decode worker + credit pump
    // ------------------------------------------------------------------
    function atmosForwardChunkToRing(samples, buffer) {
      atmosForwarded += samples;
      atmosDemandCredit = Math.max(0, atmosDemandCredit - samples);
      try {
        atmosRingNode.port.postMessage(
          { type: "chunk", data: new Float32Array(buffer), samples },
          [buffer]
        );
      } catch (_) {}
    }

    function atmosDemandPump() {
      if (!atmosWorker || !atmosStreamRate) return;
      // No decode-ahead while paused/stopped (the initial load/seek demand
      // is posted directly by those paths), and a hysteresis band so the
      // worker is credited in bursts instead of on every chunk message.
      if (!atmosPlaying && !atmosPendingAutoplay) return;
      const lead = atmosStreamRate * 3;
      // Credit only the shortfall counting frames already credited but not
      // yet received: posting the raw shortfall on every chunk would
      // accumulate unbounded demand in the worker (decode raced seconds
      // ahead and kept the main thread busy after pause).
      const inFlight = atmosForwarded + atmosDemandCredit - atmosRingConsumed;
      const needed = lead - inFlight;
      if (needed >= 2048) {
        atmosDemandCredit += Math.ceil(needed);
        try { atmosWorker.postMessage({ type: "demand", frames: Math.ceil(needed) }); } catch (_) {}
      }
    }

    function atmosOnWorkerMessage(e) {
      const msg = e.data || {};
      if (msg.type === "chunk") {
        if (msg.epoch !== atmosEpoch || !atmosRingNode) return;
        if (!atmosStreamRate) atmosStreamRate = msg.rate;
        atmosForwardChunkToRing(msg.samples, msg.data);
        atmosDemandPump();
      } else if (msg.type === "info") {
        if (msg.epoch !== atmosEpoch) return;
        atmosStreamRate = msg.rate;
        if (atmosRingNode) {
          atmosRingNode.port.postMessage({ type: "config", slotCount: 12, srcRate: msg.rate });
        }
        const cfg = ensureAtmosState();
        atmosSetMeta(`${atmosLastFile ? atmosLastFile.name + " · " : ""}${cfg.layout} · ${msg.channels}ch · ${(msg.rate / 1000).toFixed(1)} kHz · latency ${msg.latency} spl`);
        const entry = atmosCurrentEntry();
        if (entry && atmosLoadedKey === entry.key) {
          // The decoder output is the render layout (12 slots); keep the
          // stream's own channel count from the file probe.
          if (msg.rate) entry.sampleRate = msg.rate;
          entry.decoderLatency = msg.latency || 0;
          if (typeof msg.objects === "number") entry.objects = msg.objects;
          if (typeof msg.complexity === "number") entry.complexity = msg.complexity;
          atmosRefreshEntry(entry);
        }
        atmosDemandPump();
        // E-AC-3 AUs are a fixed 1536 samples: prefer the codec-derived
        // duration once the stream rate is known (container stts can be
        // wrong for passthrough E-AC-3).
        if (atmosSampleCount && msg.rate) atmosDurationSec = atmosSampleCount * 1536 / msg.rate;
        atmosRefreshTransport();
        if (atmosPendingAutoplay) {
          atmosPendingAutoplay = false;
          playAtmos();
        }
      } else if (msg.type === "eos") {
        if (msg.epoch !== atmosEpoch) return;
        if (atmosDurationSec == null && msg.rate) atmosDurationSec = msg.totalSamples / msg.rate;
        if (atmosRingNode) atmosRingNode.port.postMessage({ type: "eos" });
        atmosRefreshTransport();
      } else if (msg.type === "error") {
        if (msg.epoch && msg.epoch !== atmosEpoch) return;
        atmosPlaying = false;
        atmosSetStatus(`Decode stopped: ${msg.message || "OpenJOC error"}`);
        atmosRefreshTransport();
      } else if (msg.type === "positions") {
        if (msg.epoch !== atmosEpoch) return;
        atmosIngestObjectPositions(new Float64Array(msg.values), msg.stride || 0);
      } else if (msg.type === "stats") {
        if (msg.epoch !== atmosEpoch) return;
        atmosRenderDecoderStats(msg);
      }
    }

    function atmosOnRingMessage(e) {
      const msg = e.data || {};
      if (msg.type === "position") {
        if (msg.epoch != null && msg.epoch !== atmosEpoch) return; // stale after a seek/flush
        atmosRingConsumed = msg.sourceSamples;
        atmosConsumed = atmosConsumedBase + msg.sourceSamples;
        atmosConsumedAt = performance.now();
        atmosOnPlaybackPosition();
        atmosDemandPump();
        // On-demand decoder stats, at most once per second while playing.
        if (atmosPlaying && atmosWorker && performance.now() - atmosLastStatsAt > 1000) {
          atmosLastStatsAt = performance.now();
          try { atmosWorker.postMessage({ type: "stats" }); } catch (_) {}
        }
        // Re-assert the IR bypass: a chain rebuild during playback (preset
        // edit, VS toggle, BRIR load) recreates the IR stage active.
        if (window.__atmosChainActive) atmosEnsureIrBypass();
      } else if (msg.type === "flushed") {
        atmosRingConsumed = 0;
        atmosForwarded = 0;
        atmosDemandPump();
      } else if (msg.type === "ended") {
        // A stale end from a previous track/seek must not skip the new one.
        if (msg.epoch != null && msg.epoch !== atmosEpoch) return;
        pauseAtmos();
        atmosHandleTrackEnd();
      } else if (msg.type === "levels") {
        // Snapshot for object pulse sizing (sector energy at this timestamp).
        if (msg.epoch == null || msg.epoch === atmosEpoch) {
          atmosObjectLevels = {
            peaks: msg.peaks,
            at: atmosConsumedBase + (msg.sourceSamples || 0),
          };
        }
        // Per-speaker peak meters (pre-fold feeds) with decay-hold ballistics.
        const n = ATMOS_SPEAKERS.length;
        if (!atmosMeterHold || atmosMeterHold.length !== n) atmosMeterHold = new Float32Array(n);
        if (!atmosLevelEls) atmosLevelEls = ATMOS_SPEAKERS.map((id) => document.querySelector(`[data-atmos-meter="${id}"]`));
        const paintLevels = atmosTabActive();
        for (let s = 0; s < n; s++) {
          const v = Math.max(msg.peaks[s] || 0, atmosMeterHold[s] * 0.85);
          atmosMeterHold[s] = v;
          if (!paintLevels) continue;
          const el = atmosLevelEls[s];
          if (!el) continue;
          const pct = Math.max(0, Math.min(100, (20 * Math.log10(v + 1e-9) + 60) / 60 * 100));
          el.style.width = `${pct}%`;
        }
      } else if (msg.type === "underrun") {
        // Rate-limited by the processor; surface once in a while via status.
        atmosUnderruns = msg.count || atmosUnderruns;
        atmosSetStatus(`Buffer underrun x${msg.count} (decode fell behind)`);
      }
    }

    async function ensureAtmosWorker() {
      if (atmosWorker) return atmosWorker;
      if (!atmosWorkerReady) {
        atmosWorkerReady = (async () => {
          const url = new URL(`vendor/openjoc/openjoc.wasm?v=${ATMOS_ASSET_V}`, document.baseURI).href;
          const bytes = (typeof fetchWasmBytes === "function")
            ? await fetchWasmBytes(url)
            : await (await fetch(url)).arrayBuffer();
          const w = new Worker(new URL(`js/atmos-worker.js?v=${ATMOS_ASSET_V}`, document.baseURI).href);
          w.onmessage = atmosOnWorkerMessage;
          w.onerror = (ev) => atmosSetStatus(`Decode worker error: ${ev.message || "unknown"}`);
          atmosWorker = w;
          const copy = bytes.slice(0);
          await new Promise((resolve, reject) => {
            const timer = setTimeout(() => reject(new Error("OpenJOC worker init timeout")), 15000);
            const prev = w.onmessage;
            w.onmessage = (e) => {
              if (e.data && e.data.type === "ready") {
                clearTimeout(timer);
                w.onmessage = prev;
                resolve();
              } else prev(e);
            };
            w.postMessage({ type: "init", wasm: copy }, [copy]);
          });
          return w;
        })();
      }
      return atmosWorkerReady;
    }

    // ------------------------------------------------------------------
    // Own 48 kHz context, ring node, generalized stage
    // ------------------------------------------------------------------
    // Atmos shares the MAIN AudioContext (and therefore its output device and
    // the user's EffeTune chain): fold -> atmosGainNode -> dspInputBus.
    async function ensureAtmosCtx() {
      if (atmosCtx) return atmosCtx;
      atmosCtx = ensureAudioContextInitialized();
      if (!atmosCtx) throw new Error("Audio engine unavailable");
      if (atmosRingModuleCtx !== atmosCtx) {
        const url = new URL(`js/atmos-ring-processor.js?v=${ATMOS_ASSET_V}`, document.baseURI).href;
        await atmosCtx.audioWorklet.addModule(url);
        atmosRingModuleCtx = atmosCtx;
      }
      atmosRingNode = new AudioWorkletNode(atmosCtx, "atmos-ring", {
        numberOfInputs: 0, numberOfOutputs: 1, outputChannelCount: [12],
        channelCount: 12, channelCountMode: "explicit", channelInterpretation: "discrete"
      });
      atmosRingNode.port.onmessage = atmosOnRingMessage;
      // Ring starts with the known stream rate (reconfigured by the worker's
      // info message before any chunk is forwarded).
      atmosRingNode.port.postMessage({ type: "config", slotCount: 12, srcRate: atmosStreamRate || 48000 });
      atmosGainNode = atmosCtx.createGain();
      atmosGainNode.gain.value = atmosDb2Lin(ensureAtmosState().volumeDb);
      // No dynamics processing: the fold is level-neutral (unit-energy
      // speaker paths) and the chain stays linear end to end. Real L/R meters
      // tap the stereo fold output through a splitter.
      atmosSplitter = atmosCtx.createChannelSplitter(2);
      atmosAnalyserL = atmosCtx.createAnalyser();
      atmosAnalyserR = atmosCtx.createAnalyser();
      atmosAnalyserL.fftSize = 1024;
      atmosAnalyserR.fftSize = 1024;
      atmosGainNode.connect(atmosSplitter);
      atmosSplitter.connect(atmosAnalyserL, 0);
      atmosSplitter.connect(atmosAnalyserR, 1);
      return atmosCtx;
    }

    async function atmosEnsurePairs44100() {
      ensureAtmosState();
      const dirsKey = ATMOS_SPEAKERS.map((id) => `${ATMOS_DIRS[id].azimuthDeg},${ATMOS_DIRS[id].elevationDeg}`).join(";");
      if (upmix71TestHrirs) {
        // Test hook (window.__upmix71.setTestHrirs): flat [spk][ear][256].
        if (atmosPairsCache && atmosPairsCache.key === `test|${dirsKey}`) return atmosPairsCache.floats;
        if (upmix71TestHrirs.length < ATMOS_SPEAKERS.length * 2 * 256) return null;
        atmosPairsCache = { key: `test|${dirsKey}`, floats: upmix71TestHrirs };
        return upmix71TestHrirs;
      }
      const grid = (typeof getUpmix71GridIfReady === "function") ? getUpmix71GridIfReady() : null;
      if (!grid) {
        if (typeof buildUpmix71GridBackground === "function") {
          buildUpmix71GridBackground().catch(() => {});
        }
        return null;
      }
      if (atmosPairsCache && atmosPairsCache.grid === grid && atmosPairsCache.key === dirsKey) {
        return atmosPairsCache.floats;
      }
      const pairs = new Float32Array(ATMOS_SPEAKERS.length * 2 * 256);
      ATMOS_SPEAKERS.forEach((id, s) => {
        const ch = ATMOS_DIRS[id];
        const el = Math.max(-60, Math.min(60, Number(ch.elevationDeg) || 0));
        const eIdx = Math.round((el + 60) / 5);
        const azN = upmix71SignedToAshAzimuth(ch.azimuthDeg);
        const aIdx = Math.round(azN / 5) % 72;
        const cell = grid[eIdx][aIdx];
        pairs.set(cell.L, (s * 2) * 256);
        pairs.set(cell.R, (s * 2 + 1) * 256);
      });
      atmosPairsCache = { grid, key: dirsKey, floats: pairs };
      return pairs;
    }

    // Unit-energy per virtual speaker (both ears summed): a speaker at power P
    // then reaches the ears at power P, so the fold is level-neutral for any
    // panning distribution. Spectral shape, ITD and ILD within a direction are
    // untouched; only the direction's overall gain is equalized.
    function atmosNormalizePaths(floats, taps) {
      const nS = Math.floor(floats.length / (2 * taps));
      for (let s = 0; s < nS; s++) {
        let e = 0;
        for (let ear = 0; ear < 2; ear++) {
          const seg = floats.subarray((s * 2 + ear) * taps, (s * 2 + ear + 1) * taps);
          for (let i = 0; i < taps; i++) e += seg[i] * seg[i];
        }
        if (!(e > 1e-20)) continue;
        const g = 1 / Math.sqrt(e);
        for (let ear = 0; ear < 2; ear++) {
          const seg = floats.subarray((s * 2 + ear) * taps, (s * 2 + ear + 1) * taps);
          for (let i = 0; i < taps; i++) seg[i] *= g;
        }
      }
      return floats;
    }

    function atmosPrepIrSet(floatsIn, tapsIn, srcFs, rate) {
      const nPaths = Math.floor(floatsIn.length / tapsIn);
      let floats, taps;
      if (Math.abs(srcFs - rate) < 1) {
        taps = tapsIn;
        floats = Float32Array.from(floatsIn.subarray(0, nPaths * tapsIn));
      } else {
        const rs0 = resampleSignalExactLenAsh(Float64Array.from(floatsIn.subarray(0, tapsIn)), srcFs, rate);
        taps = rs0.length;
        floats = new Float32Array(nPaths * taps);
        floats.set(rs0, 0);
        for (let i = 1; i < nPaths; i++) {
          const rs = resampleSignalExactLenAsh(Float64Array.from(floatsIn.subarray(i * tapsIn, (i + 1) * tapsIn)), srcFs, rate);
          floats.set(rs.subarray(0, taps), i * taps);
        }
      }
      atmosNormalizePaths(floats, taps);
      return { floats, taps };
    }

    function computeAtmosParams(taps) {
      const cfg = ensureAtmosState();
      const p = new Float32Array(352);
      for (let s = 0; s < ATMOS_SPEAKERS.length; s++) upmix71ParamSetCoef(p, s, s, 1.0);
      ATMOS_SPEAKERS.forEach((id, s) => {
        p[upmix71ParamGainIdx(s)] = atmosEffectiveGain(id);
      });
      p[80] = atmosDb2Lin(Number(cfg.preampDb));
      p[81] = 0; // enhanced: dezippered gains
      p[82] = taps;
      const lp = computeBiquadCoeffs("lp", 120, 0, 0.7071, atmosCtx ? atmosCtx.sampleRate : 48000);
      p[91] = lp.b0; p[92] = lp.b1; p[93] = lp.b2; p[94] = lp.a1; p[95] = lp.a2;
      return p;
    }

    function atmosApplyParamsLive() {
      if (!atmosStage || !atmosCtx) return;
      atmosAutoPreampDb = atmosPeakGuardDb(atmosIrCache);
      try { atmosStage.setParams(computeAtmosParams(atmosStage.taps || 256)); } catch (_) {}
    }

    // Coherent per-ear worst case of the gain-weighted IR sum: only guards
    // against clipping (never boosts). Cached by IR-set key + gains.
    function atmosPeakGuardDb(irSet) {
      if (!irSet) return 0;
      const gainsKey = ATMOS_SPEAKERS.map((id) => atmosEffectiveGain(id).toFixed(4)).join(",");
      const key = `${irSet.key}|${gainsKey}`;
      if (atmosPeakCache && atmosPeakCache.key === key) return atmosPeakCache.db;
      const { floats, taps } = irSet;
      let peak = 0;
      for (let ear = 0; ear < 2; ear++) {
        const acc = new Float64Array(taps);
        ATMOS_SPEAKERS.forEach((id, s) => {
          const g = atmosEffectiveGain(id);
          if (!g) return;
          const seg = floats.subarray((s * 2 + ear) * taps, (s * 2 + ear + 1) * taps);
          for (let i = 0; i < taps; i++) acc[i] += seg[i] * g;
        });
        for (let i = 0; i < taps; i++) { const a = Math.abs(acc[i]); if (a > peak) peak = a; }
      }
      const db = peak > 1 ? -20 * Math.log10(peak) - 1 : 0;
      atmosPeakCache = { key, db };
      return db;
    }

    async function atmosEnsureIrSet(rate) {
      ensureAtmosState();
      atmosInvalidateBrirSetIfStale();
      if (state.atmos.brirSetMeta && !atmosBrirSetData && !atmosBrirSetIsStale() && typeof restoreAtmosBrirSet === "function") {
        await restoreAtmosBrirSet();
      }
      if (atmosBrirSetData) {
        const key = `brir:${state.atmos.brirSetMeta?.key || ""}|${rate}`;
        if (atmosIrCache && atmosIrCache.key === key) return atmosIrCache;
        const prep = atmosPrepIrSet(atmosBrirSetData.floats, atmosBrirSetData.taps, atmosBrirSetData.fs, rate);
        atmosIrCache = { ...prep, rate, key, fromRoom: true };
        return atmosIrCache;
      }
      const pairs = await atmosEnsurePairs44100();
      if (!pairs) return null;
      const key = `hrir:${atmosPairsCache?.key || ""}|${rate}`;
      if (atmosIrCache && atmosIrCache.key === key) return atmosIrCache;
      const prep = atmosPrepIrSet(pairs, 256, 44100, rate);
      atmosIrCache = { ...prep, rate, key, fromRoom: false };
      return atmosIrCache;
    }

    // Builds a fold stage for the current IR set without touching the live
    // one (callers decide when to connect/swap it).
    async function atmosBuildStageObject() {
      await ensureAtmosCtx();
      const irSet = await atmosEnsureIrSet(atmosCtx.sampleRate);
      if (!irSet) {
        throw new Error("HRTF grid not ready yet — load an ASH listener in the BRIR & Calibration tab first (the grid builds in the background), then try again.");
      }
      // Readout only (the limiter bounds peaks; no static attenuation).
      atmosAutoPreampDb = atmosPeakGuardDb(irSet);
      const params = computeAtmosParams(irSet.taps);
      let stage = null;
      try {
        stage = await buildUpmix71WasmStage(atmosCtx, irSet.floats, params, { slotCount: 12, spkCount: 12, variant: "128" });
      } catch (err) {
        console.warn("atmos WASM stage failed, using mirror:", err);
        stage = buildUpmix71MirrorStage(atmosCtx, upmix71BuffersFromFloats(atmosCtx, irSet.floats, irSet.taps), params, { spkCount: 12, slotCount: 12 });
      }
      stage.taps = irSet.taps;
      stage.fromRoom = irSet.fromRoom;
      return stage;
    }
    function atmosStageReadyStatus(stage) {
      atmosSetStatus(`Stage ready (${stage.backend === "wasm" ? "WASM" : "WebAudio mirror"}) · ${stage.fromRoom ? "room BRIR set" : "HRIR preview"}${atmosAutoPreampDb < -0.1 ? ` · worst-case fold peak ${(-atmosAutoPreampDb).toFixed(1)} dB over FS (typical content far below)` : ""}`);
    }

    async function ensureAtmosStage() {
      await ensureAtmosCtx();
      if (atmosStage) return atmosStage;
      const stage = await atmosBuildStageObject();
      atmosStage = stage;
      atmosStageConnected = false;
      // Only pull the graph into the render while actually playing: when
      // paused/stopped the still-connected worklet convolver would process
      // silence every quantum (via the analyser tap) forever.
      if (atmosPlaying) atmosConnectStageGraph();
      atmosStageReadyStatus(stage);
      return stage;
    }

    function atmosRampGain(target, seconds) {
      if (!atmosGainNode || !atmosCtx) return;
      const now = atmosCtx.currentTime;
      try {
        const g = atmosGainNode.gain;
        g.cancelScheduledValues(now);
        g.setValueAtTime(g.value, now);
        g.linearRampToValueAtTime(target, now + seconds);
      } catch (_) {
        try { atmosGainNode.gain.value = target; } catch (_) {}
      }
    }

    function atmosConnectStageGraph() {
      if (!atmosStage || atmosStageConnected || !atmosRingNode || !atmosGainNode) return;
      try { atmosRingNode.connect(atmosStage.input); } catch (_) {}
      try { atmosStage.output.connect(atmosGainNode); } catch (_) {}
      atmosStageConnected = true;
    }
    function atmosDisconnectStageGraph() {
      if (!atmosStage || !atmosStageConnected) return;
      try { atmosRingNode?.disconnect(atmosStage.input); } catch (_) {}
      try { atmosStage.output?.disconnect(atmosGainNode); } catch (_) {}
      atmosStageConnected = false;
    }

    function disposeAtmosStage() {
      if (!atmosStage) return;
      try { atmosRingNode?.disconnect(atmosStage.input); } catch (_) {}
      try { atmosStage.dispose?.(); } catch (_) {}
      atmosStage = null;
      atmosStageConnected = false;
    }

    // Terminate the decode worker (frees its WASM linear memory and the
    // demuxed session buffers). The next play re-creates it via
    // ensureAtmosWorker + loadAtmosFile.
    function atmosTerminateWorker() {
      if (!atmosWorker) return;
      try { atmosWorker.terminate(); } catch (_) {}
      atmosWorker = null;
      atmosWorkerReady = null;
    }

    // Build a fresh fold stage from the current IR set and swap it in without
    // interrupting playback: the old stage keeps rendering while the new one
    // is built, then the connections swap synchronously in one task (no
    // silent gap or click mid-track). Serialized so a room change during
    // generation cannot race the swap. A failed rebuild while playing pauses
    // cleanly instead of leaving the transport playing into a dead stage.
    async function atmosRebuildStageNow(opts = {}) {
      const force = !!(opts && opts.force);
      if (!force && !atmosStage && !atmosPlaying) return atmosStage;
      const old = atmosStage;
      const oldConnected = atmosStageConnected;
      try {
        if (!atmosBrirSetData && !upmix71TestHrirs && typeof getUpmix71GridIfReady === "function" && !getUpmix71GridIfReady()) {
          atmosSetStatus("Preparing HRIR grid from the loaded listener…");
          try { await buildUpmix71GridBackground(); } catch (_) {}
        }
        const stage = await atmosBuildStageObject();
        atmosStage = stage;
        atmosStageConnected = false;
        if (atmosPlaying && oldConnected) {
          atmosConnectStageGraph(); // ring now fans out to both stages
          try { atmosRingNode?.disconnect(old.input); } catch (_) {}
          try { old.output?.disconnect(atmosGainNode); } catch (_) {}
        } else {
          try { atmosRingNode?.disconnect(old?.input); } catch (_) {}
        }
        try { old?.dispose?.(); } catch (_) {}
        atmosStageReadyStatus(stage);
        syncAtmosPanelFromState();
        return stage;
      } catch (err) {
        if (atmosPlaying) pauseAtmos();
        const msg = `Atmos stage rebuild failed: ${err.message || err}`;
        console.warn(msg);
        atmosSetStatus(msg);
        if (typeof showToast === "function") showToast(msg, "error");
        syncAtmosPanelFromState();
        return null;
      }
    }
    function atmosQueueStageRebuild(opts = {}) {
      const run = () => atmosRebuildStageNow(opts);
      atmosStageSwapChain = atmosStageSwapChain.then(run, run);
      return atmosStageSwapChain;
    }

    // ------------------------------------------------------------------
    // Atmos room BRIR set (full ASH synthesis, 12 speaker directions)
    // ------------------------------------------------------------------
    function atmosDirOf(id) {
      const ch = ATMOS_DIRS[id];
      return {
        azimDeg: Math.round(upmix71SignedToAshAzimuth(ch.azimuthDeg) / 5) * 5 % 360,
        elevDeg: Math.max(-60, Math.min(60, Math.round((Number(ch.elevationDeg) || 0) / 5) * 5))
      };
    }
    function atmosEscapeHtml(s) {
      return String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
    }
    // The BRIR & Calibration room select is canonical: it is the persisted
    // selection (settings in js/undo-redo.js) and the Atmos select mirrors
    // it. state.atmos.roomId is only a derived cache / one-time legacy seed.
    function atmosRoomId() {
      return document.getElementById("ashSpaceSelect")?.value || ensureAtmosState().roomId || "";
    }
    function atmosSpaceById(id) {
      return (typeof ashState !== "undefined" && Array.isArray(ashState.spaces))
        ? ashState.spaces.find((sp) => sp.id === id) || null
        : null;
    }
    function atmosBrirSetIsStale() {
      const meta = state.atmos?.brirSetMeta;
      const roomId = atmosRoomId();
      return !!(meta?.spaceId && roomId && meta.spaceId !== roomId);
    }
    // A generated set for another room must not keep playing after the
    // canonical room changes: drop the in-memory set (meta stays so the
    // panel can say which room it was generated for) and report whether a
    // live room stage has to be rebuilt onto the HRIR fallback.
    function atmosInvalidateBrirSetIfStale() {
      if (!atmosBrirSetIsStale()) return false;
      const hadRoomStage = !!(atmosStage && atmosStage.fromRoom);
      const hadData = !!atmosBrirSetData;
      atmosBrirSetData = null;
      atmosIrCache = null;
      atmosPeakCache = null;
      return hadData || hadRoomStage;
    }
    function atmosPopulateRoomSelect() {
      const sel = document.getElementById("atmosRoomSelect");
      if (!sel) return "";
      const spaces = (typeof ashState !== "undefined" && Array.isArray(ashState.spaces)) ? ashState.spaces : [];
      const current = atmosRoomId();
      sel.innerHTML = spaces.map((sp) =>
        `<option value="${atmosEscapeHtml(sp.id)}">${atmosEscapeHtml(sp.id)} — ${atmosEscapeHtml(String(sp.name || "").replace(/\s*-\s*AS-\d+\s*$/, ""))}${sp.rt60 > 0 ? ` (RT60 ~${sp.rt60.toFixed(2)}s)` : ""}</option>`
      ).join("");
      if (spaces.some((sp) => sp.id === current)) sel.value = current;
      else if (spaces.length) sel.value = spaces[0].id;
      ensureAtmosState().roomId = sel.value || current || "";
      atmosUpdateRoomInfo();
      return sel.value || "";
    }
    function atmosUpdateRoomInfo() {
      const el = document.getElementById("atmosRoomInfo");
      if (!el) return;
      const roomId = document.getElementById("atmosRoomSelect")?.value || atmosRoomId();
      const sp = atmosSpaceById(roomId);
      el.textContent = sp
        ? `Linked · RT60 ~${(sp.rt60 || 0).toFixed(2)}s · crossover ${sp.fCrossover || 0} Hz · ${sp.category || "space"}`
        : "Linked · RT60 --";
    }
    // Reflect the canonical (BRIR & Calibration) room in this tab: refresh
    // the option list, invalidate a stale generated set, and update every
    // room-dependent readout. Called from ashSpaceSelect/ashSpaceCategorySelect
    // changes, from populateAshSpaceSelect, and after persisted restore.
    function syncAtmosRoomFromAsh() {
      if (atmosRoomSyncing) return;
      const sel = document.getElementById("atmosRoomSelect");
      if (!sel) return;
      atmosRoomSyncing = true;
      try {
        atmosPopulateRoomSelect();
        ensureAtmosState().roomId = atmosRoomId();
        const invalidated = atmosInvalidateBrirSetIfStale();
        atmosUpdateRoomInfo();
        syncAtmosPanelFromState();
        if (invalidated && (atmosStage || atmosPlaying)) {
          atmosQueueStageRebuild().catch(() => null);
        }
      } finally {
        atmosRoomSyncing = false;
      }
    }
    // Write an Atmos-tab room choice through to the canonical BRIR-tab
    // select (expanding its category filter when needed) so both tabs, the
    // persisted settings and the room fetch all see the same room.
    async function atmosSetCanonicalRoom(id) {
      if (!id) { syncAtmosRoomFromAsh(); return; }
      if (atmosRoomSyncing) return;
      atmosRoomSyncing = true;
      try {
        const ashSel = document.getElementById("ashSpaceSelect");
        const hasOption = () => !!ashSel && [...ashSel.options].some((o) => o.value === id);
        if (ashSel && !hasOption()) {
          if (typeof ashState !== "undefined" && !ashState.catalogLoaded && typeof fetchAshCatalog === "function") {
            try { await fetchAshCatalog(false); } catch (_) {}
          }
          if (typeof populateAshSpaceSelect === "function") {
            try { populateAshSpaceSelect(); } catch (_) {}
          }
        }
        if (ashSel && !hasOption()) {
          const catSel = document.getElementById("ashSpaceCategorySelect");
          if (catSel) {
            catSel.value = "all";
            catSel.dispatchEvent(new Event("change", { bubbles: true }));
          }
        }
        if (ashSel && hasOption()) {
          const prev = ashSel.value;
          ashSel.value = id;
          if (ashSel.value !== prev) ashSel.dispatchEvent(new Event("change", { bubbles: true }));
        }
        ensureAtmosState().roomId = document.getElementById("ashSpaceSelect")?.value || id;
      } finally {
        atmosRoomSyncing = false;
      }
      syncAtmosRoomFromAsh();
    }
    function atmosBrirKeyNow() {
      const dirs = ATMOS_SPEAKERS.map((id) => { const d = atmosDirOf(id); return `${d.azimDeg},${d.elevDeg}`; }).join(";");
      return [
        "atmos-v1",
        atmosRoomId(),
        typeof upmix71ListenerIdentity === "function" ? upmix71ListenerIdentity() : "",
        dirs,
        document.getElementById("ashDirectGainSlider")?.value || "",
        document.getElementById("ashRoomTargetSelect")?.value || "",
        document.getElementById("ashDriverEarSelect")?.value || "",
        document.getElementById("ashLoudnessSelect")?.value || "",
        document.getElementById("ashLfExtSelect")?.value || "",
        document.getElementById("ashLfXoverSlider")?.value || "",
        document.getElementById("ashDirCorrectionSelect")?.value || "",
        document.getElementById("ashSampleRateSelect")?.value || "",
        document.getElementById("advSpatialRes")?.value || "",
        document.getElementById("ashFlGainInput")?.value || "",
        document.getElementById("ashFrGainInput")?.value || ""
      ].join("|");
    }
    function setAtmosBrirSetData(floats, fs) {
      const nPaths = ATMOS_SPEAKERS.length * 2;
      const taps = Math.floor(floats.length / nPaths);
      atmosBrirSetData = { floats: Float32Array.from(floats.subarray(0, nPaths * taps)), fs: fs || 48000, taps };
      atmosIrCache = null;
      atmosPeakCache = null;
      return atmosBrirSetData;
    }
    function getAtmosBrirSet() { return atmosBrirSetData; }
    async function persistAtmosBrirSet() {
      try {
        if (!atmosBrirSetData || !state.atmos?.brirSetMeta) return;
        if (typeof persistIdbPut !== "function") return;
        const { floats, fs, taps } = atmosBrirSetData;
        await persistIdbPut("kv", "atmosBrirV1", { key: state.atmos.brirSetMeta.key, fs, taps, data: floats.buffer.slice(0) });
      } catch (_) {}
    }
    let atmosRestorePromise = null;
    function restoreAtmosBrirSet() {
      if (atmosRestorePromise) return atmosRestorePromise;
      const flight = (async () => {
        try {
          const meta = state.atmos?.brirSetMeta;
          if (!meta?.key || typeof persistIdbGet !== "function") return false;
          if (atmosBrirSetIsStale()) { atmosBrirSetData = null; return false; }
          const rec = await persistIdbGet("kv", "atmosBrirV1");
          if (!rec || rec.key !== meta.key || !rec.data) { state.atmos.brirSetMeta = null; return false; }
          setAtmosBrirSetData(new Float32Array(rec.data), rec.fs || meta.fs || 48000);
          return true;
        } catch (e) {
          console.warn("atmos BRIR restore threw:", e);
          return false;
        }
      })();
      atmosRestorePromise = flight;
      flight.then(() => { if (atmosRestorePromise === flight) atmosRestorePromise = null; });
      return flight;
    }

    async function generateAtmosBrirSet(onStatus = null) {
      ensureAtmosState();
      await ensureAtmosCtx();
      const roomId = atmosRoomId();
      if (!roomId) throw new Error("No room selected for the Atmos BRIR set.");
      const captureIds = ATMOS_SPEAKERS.filter((id) => id !== "LFE"); // 11 dirs; LFE reuses C
      const captureDirs = captureIds.map(atmosDirOf);
      const STATE_KEYS = ["sampleRate", "brirNumChannels", "brirLengthSamples", "brirRawChannels", "brirLoaded",
        "brirFileName", "brirExportScale", "brirMaxAmpEst", "brirAvgMagBLf", "brirCropSamples", "brirProvenance",
        "brirGridSpectra", "brirTelemetry", "brirNormLinear", "brirFftSize", "brirPreparedFromPreset", "brirTimeWindow"];
      const savedState = {};
      for (const k of STATE_KEYS) savedState[k] = state[k];
      const savedAsh = { room: ashState.loadedRoomIr, listener: ashState.loadedListenerSofa };
      const savedCache = { key: audioEngine.brirBufferCacheKey, buf: audioEngine.brirBufferCache };
      const rateSel = document.getElementById("ashSampleRateSelect");
      const savedRate = rateSel?.value;
      const spaceSel = document.getElementById("ashSpaceSelect");
      const savedSpace = spaceSel?.value;
      const xoverEl = document.getElementById("ashLfXoverSlider");
      const savedXover = xoverEl?.value;
      const xoverValEl = document.getElementById("ashLfXoverVal");
      const savedXoverText = xoverValEl?.textContent;
      const pillRoom = document.getElementById("ashRoomStatusPill");
      const pillListener = document.getElementById("ashListenerStatusPill");
      const metaBox = document.getElementById("ashSofaMetaBox");
      const savedText = { room: pillRoom?.textContent, listener: pillListener?.textContent, meta: metaBox?.textContent };
      const origToast = window.showToast;
      const origPersist = window.persistGeneratedBrir;
      let capture = null;
      // Record (don't display) inner error toasts: synthesis failures are
      // caught inside synthesizeAsh4chBrir and reported only via showToast,
      // so without this the caller sees a generic "no capture" message.
      let innerErrorToast = "";
      try { undoSuppressPoll = true; } catch (_) {}
      window.showToast = (msg, type) => { if (type === "error") innerErrorToast = String(msg); };
      if (typeof origPersist === "function") window.persistGeneratedBrir = () => {};
      try {
        const ctxRate = atmosCtx?.sampleRate || 48000;
        if (rateSel && [...rateSel.options].some((o) => Number(o.value) === ctxRate)) rateSel.value = String(ctxRate);
        if (onStatus) onStatus(0, "Synthesizing 12-speaker Atmos BRIR set (full ASH pipeline)…");
        // Stage the Atmos room without touching the BRIR tab's visible
        // selection (all staged DOM is restored in the finally block).
        if (typeof loadRoomById === "function") await loadRoomById(roomId);
        const roomRec = atmosSpaceById(roomId);
        if (xoverEl && document.getElementById("ashLfAutoCheck")?.checked && roomRec) {
          xoverEl.value = String(roomRec.fCrossover || 0);
          if (xoverValEl) xoverValEl.textContent = `${roomRec.fCrossover || 0} Hz`;
        }
        // One capture job at a time on the shared ASH worker pool.
        try { if (typeof upmix71GridBuildPromise !== "undefined" && upmix71GridBuildPromise) await upmix71GridBuildPromise; } catch (_) {}
        capture = await synthesizeAsh4chBrir({
          captureDirs,
          spaceId: roomId,
          capturePairGainsDb: [
            parseFloat(document.getElementById("ashFlGainInput")?.value) || 0,
            parseFloat(document.getElementById("ashFrGainInput")?.value) || 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0
          ],
          onProgress: (frac, label) => { if (onStatus) onStatus(frac, label || "Synthesizing…"); }
        });
        if (!capture || !Array.isArray(capture.pairs) || capture.pairs.length < captureDirs.length) {
          throw new Error(innerErrorToast
            ? `ASH synthesis failed: ${innerErrorToast}`
            : "ASH synthesis produced no Atmos capture (check listener/room fetch above).");
        }
      } finally {
        for (const k of STATE_KEYS) state[k] = savedState[k];
        ashState.loadedRoomIr = savedAsh.room;
        ashState.loadedListenerSofa = savedAsh.listener;
        audioEngine.brirBufferCacheKey = savedCache.key;
        audioEngine.brirBufferCache = savedCache.buf;
        if (rateSel && savedRate !== undefined) rateSel.value = savedRate;
        if (spaceSel && savedSpace !== undefined) spaceSel.value = savedSpace;
        if (xoverEl && savedXover !== undefined) xoverEl.value = savedXover;
        if (xoverValEl && savedXoverText !== undefined) xoverValEl.textContent = savedXoverText;
        if (typeof populateAshElevSelects === "function") populateAshElevSelects();
        if (typeof syncSpeakerPresetFromIndependent === "function") syncSpeakerPresetFromIndependent();
        if (pillRoom && savedText.room !== undefined) pillRoom.textContent = savedText.room;
        if (pillListener && savedText.listener !== undefined) pillListener.textContent = savedText.listener;
        if (metaBox && savedText.meta !== undefined) metaBox.textContent = savedText.meta;
        window.showToast = origToast;
        if (typeof origPersist === "function") window.persistGeneratedBrir = origPersist;
        try { undoSuppressPoll = false; } catch (_) {}
      }
      const P = capture.pairs;
      const cIdx = captureIds.indexOf("C");
      const ordered = ATMOS_SPEAKERS.map((id) => id === "LFE" ? P[cIdx] : P[captureIds.indexOf(id)]);
      let taps = Infinity;
      for (const pair of ordered) for (const ch of pair) taps = Math.min(taps, ch.length);
      if (!isFinite(taps) || taps < 16) throw new Error("Captured BRIR set too short.");
      const floats = new Float32Array(ATMOS_SPEAKERS.length * 2 * taps);
      ordered.forEach((pair, s) => {
        floats.set(pair[0].subarray(0, taps), (s * 2) * taps);
        floats.set(pair[1].subarray(0, taps), (s * 2 + 1) * taps);
      });
      setAtmosBrirSetData(floats, capture.fs);
      const sofa = ashState.loadedListenerSofa;
      state.atmos.brirSetMeta = {
        key: atmosBrirKeyNow(), fs: capture.fs, taps,
        spaceId: roomId,
        listenerName: sofa?.name || sofa?.loadedListenerKey || "",
        generatedAt: Date.now(),
        spatialRes: parseInt(document.getElementById("advSpatialRes")?.value, 10) || 0
      };
      await persistAtmosBrirSet();
      try { if (typeof releaseRoomSectors === "function") releaseRoomSectors(ashState.loadedRoomIr); } catch (_) {}
      // The live stage is swapped by atmosQueueStageRebuild in the Generate
      // handler (old stage keeps playing until the new set is ready).
      syncAtmosPanelFromState();
      return atmosBrirSetData;
    }

    // ------------------------------------------------------------------
    // File loading + transport
    // ------------------------------------------------------------------
    function atmosIsMp4(buf, name) {
      const n = String(name || "").toLowerCase();
      if (/\.(m4a|mp4|mov|m4v)$/.test(n)) return true;
      if (/\.(ec3|eac3|ac3)$/.test(n)) return false;
      const u8 = new Uint8Array(buf, 0, Math.min(12, buf.byteLength));
      return u8.length >= 8 && u8[4] === 0x66 && u8[5] === 0x74 && u8[6] === 0x79 && u8[7] === 0x70; // ftyp
    }

    // ------------------------------------------------------------------
    // Playlist library (session only): named playlists over a shared pool
    // ------------------------------------------------------------------
    function atmosActivePlaylist() {
      return atmosPlaylists.find((p) => p.id === atmosActivePlaylistId) || atmosPlaylists[0];
    }
    function atmosCurrentEntry() {
      return atmosCurrentKey ? atmosTrackPool.get(atmosCurrentKey) || null : null;
    }
    function atmosEntryLabel(entry) {
      return entry ? entry.title || entry.name || "Untitled" : "";
    }
    function atmosPlaylistDuration(pl) {
      return pl.trackKeys.reduce((s, k) => s + (atmosTrackPool.get(k)?.durationSec || 0), 0);
    }
    function atmosPlaylistIndex(key = atmosCurrentKey) {
      return atmosActivePlaylist().trackKeys.indexOf(key);
    }

    // ------------------------------------------------------------------
    // Library persistence (IndexedDB via the app's persistIdb helpers)
    // ------------------------------------------------------------------
    function atmosPersistSnapshot() {
      const tracks = {};
      for (const [k, e] of atmosTrackPool) {
        tracks[k] = {
          name: e.name, title: e.title, artist: e.artist, album: e.album, genre: e.genre,
          year: e.year, trackNo: e.trackNo, container: e.container, codec: e.codec,
          sampleRate: e.sampleRate, channels: e.channels, channelLayout: e.channelLayout,
          bitrate: e.bitrate, nominalBitrate: e.nominalBitrate, durationSec: e.durationSec,
          sizeBytes: e.sizeBytes, lastModified: e.file.lastModified || 0
        };
      }
      return {
        playlists: atmosPlaylists.map((p) => ({ id: p.id, name: p.name, trackKeys: p.trackKeys.slice() })),
        activeId: atmosActivePlaylistId,
        nextId: atmosNextPlaylistId,
        currentKey: atmosCurrentKey,
        tracks,
        savedAt: Date.now()
      };
    }

    function atmosStorageLine() {
      const el = document.getElementById("atmosStorageLine");
      if (!el) return;
      let bytes = 0;
      for (const e of atmosTrackPool.values()) bytes += e.sizeBytes || 0;
      el.textContent = atmosTrackPool.size
        ? `Library: ${atmosTrackPool.size} track${atmosTrackPool.size === 1 ? "" : "s"} · ${atmosFmtBytes(bytes)} saved in this browser`
        : "Library: empty";
    }

    function atmosSchedulePersist() {
      if (!atmosPersistReady) return; // never overwrite the stored library before restore
      if (atmosPersistTimer) clearTimeout(atmosPersistTimer);
      atmosPersistTimer = setTimeout(() => {
        atmosPersistTimer = null;
        atmosPersistChain = atmosPersistChain.then(() => atmosPersistNow(), () => atmosPersistNow());
      }, 400);
    }

    async function atmosPersistNow() {
      if (typeof persistIdbPut !== "function") return;
      try {
        // Blobs first (new tracks only), then the small index record.
        for (const [k, e] of atmosTrackPool) {
          if (e.stored) continue;
          await persistIdbPut("files", ATMOS_TRACK_PREFIX + k, {
            name: e.name,
            type: e.file.type || "",
            lastModified: e.file.lastModified || 0,
            blob: e.file,
            artType: e.artMime || "",
            art: e.artBytes || null
          });
          e.stored = true;
        }
        await persistIdbPut("kv", ATMOS_LIB_KEY, atmosPersistSnapshot());
        atmosStorageLine();
      } catch (err) {
        if (!atmosPersistWarned && typeof showToast === "function") {
          atmosPersistWarned = true;
          showToast(`Could not save the Atmos library: ${err.message || err}`, "error");
        }
      }
    }

    // Drop pool entries no playlist references anymore (memory, artwork
    // object URLs and their stored blobs).
    function atmosPrunePool() {
      const stillUsed = new Set(atmosPlaylists.flatMap((p) => p.trackKeys));
      for (const [k, e] of atmosTrackPool) {
        if (stillUsed.has(k)) continue;
        if (e.artUrl) URL.revokeObjectURL(e.artUrl);
        atmosTrackPool.delete(k);
        if (typeof persistIdbPut === "function") persistIdbPut("files", ATMOS_TRACK_PREFIX + k, null);
      }
    }

    let atmosLibraryRestorePromise = null;
    function restoreAtmosLibrary() {
      if (atmosLibraryRestorePromise) return atmosLibraryRestorePromise;
      atmosLibraryRestorePromise = (async () => {
        try {
          if (typeof persistIdbGet !== "function") return false;
          const rec = await persistIdbGet("kv", ATMOS_LIB_KEY);
          if (!rec || !Array.isArray(rec.playlists) || !rec.playlists.length) return false;
          // A fast user could import before the restore lands; never wipe that.
          if (atmosPlaylists.some((p) => p.trackKeys.length)) return false;
          for (const [k, meta] of Object.entries(rec.tracks || {})) {
            const stored = await persistIdbGet("files", ATMOS_TRACK_PREFIX + k);
            if (!stored || !stored.blob) continue;
            const file = new File([stored.blob], stored.name || meta.name || "track", {
              type: stored.type || "",
              lastModified: stored.lastModified || meta.lastModified || 0
            });
            const entry = {
              key: k, file, name: file.name, stored: true,
              objects: null, complexity: null, decoderLatency: 0, probeError: "",
              artUrl: "", ...meta
            };
            if (stored.art) {
              entry.artBytes = stored.art;
              entry.artMime = stored.artType || "image/jpeg";
              entry.artUrl = URL.createObjectURL(new Blob([stored.art], { type: entry.artMime }));
            }
            atmosTrackPool.set(k, entry);
          }
          atmosPlaylists.length = 0;
          for (const p of rec.playlists) {
            atmosPlaylists.push({ id: p.id, name: p.name, trackKeys: (p.trackKeys || []).filter((k) => atmosTrackPool.has(k)) });
          }
          atmosActivePlaylistId = atmosPlaylists.some((p) => p.id === rec.activeId) ? rec.activeId : atmosPlaylists[0].id;
          atmosNextPlaylistId = Math.max(rec.nextId || 2, ...atmosPlaylists.map((p) => p.id + 1));
          atmosRenderPlaylist();
          const pl = atmosActivePlaylist();
          const idx = rec.currentKey ? pl.trackKeys.indexOf(rec.currentKey) : -1;
          if (pl.trackKeys.length) atmosSelectTrack(idx >= 0 ? idx : 0, false);
          atmosStorageLine();
          return true;
        } catch (err) {
          console.warn("atmos library restore failed:", err);
          return false;
        } finally {
          atmosPersistReady = true;
        }
      })();
      return atmosLibraryRestorePromise;
    }

    async function atmosImportFiles(fileList) {
      const files = Array.from(fileList || []);
      if (!files.length) return;
      const pl = atmosActivePlaylist();
      for (const file of files) {
        const key = atmosFingerprint(file);
        let entry = atmosTrackPool.get(key);
        if (!entry) {
          const fb = atmosParseName(file.name);
          entry = {
            key, file, name: file.name,
            title: fb.title, artist: fb.artist, album: "", genre: "", year: "", trackNo: null,
            container: "", codec: "", sampleRate: 0, channels: 0, channelLayout: "",
            bitrate: 0, nominalBitrate: 0, durationSec: null, sizeBytes: file.size,
            artUrl: "", objects: null, complexity: null, decoderLatency: 0, probeError: "", stored: false
          };
          atmosTrackPool.set(key, entry);
          atmosProbeFile(file).then((meta) => {
            Object.assign(entry, meta);
            if (meta.artBytes) {
              // Keep the raw art bytes: they are persisted with the track.
              entry.artUrl = URL.createObjectURL(new Blob([meta.artBytes], { type: meta.artMime || "image/jpeg" }));
            }
            atmosRefreshEntry(entry);
            atmosSchedulePersist();
          }).catch(() => atmosRefreshEntry(entry));
        }
        if (!pl.trackKeys.includes(key)) pl.trackKeys.push(key);
      }
      atmosRenderPlaylist();
      if (!atmosCurrentKey || !pl.trackKeys.includes(atmosCurrentKey)) atmosSelectTrack(0, false);
      atmosSetStatus(`Imported ${files.length} track${files.length === 1 ? "" : "s"} into ${pl.name}.`);
      atmosStorageLine();
      atmosSchedulePersist();
    }

    function atmosRefreshEntry(entry) {
      if (!entry) return;
      atmosRenderPlaylist();
      if (entry.key === atmosCurrentKey) {
        atmosRenderNowPlaying(entry);
        if (entry.key === atmosLoadedKey) {
          if (atmosDurationSec == null && entry.durationSec != null) atmosDurationSec = entry.durationSec;
          atmosRefreshTransport();
        }
      }
    }

    function atmosSelectTrack(index, autoplay = false) {
      const pl = atmosActivePlaylist();
      const key = pl.trackKeys[index];
      const entry = key ? atmosTrackPool.get(key) : null;
      if (!entry) return;
      if (key === atmosCurrentKey && atmosLoadedKey === key) {
        atmosRenderPlaylist();
        if (autoplay && !atmosPlaying) atmosTogglePlay();
        return;
      }
      if (atmosPlaying) pauseAtmos();
      // Not autoplaying the new track: release the previous decode session
      // instead of holding its WASM memory/samples while idle.
      if (!autoplay) atmosTerminateWorker();
      atmosCurrentKey = key;
      atmosLoadedKey = null;
      atmosLoaded = false;
      atmosDurationSec = entry.durationSec ?? null;
      atmosStreamRate = 0;
      atmosForwarded = 0;
      atmosDemandCredit = 0;
      atmosRingConsumed = 0;
      atmosConsumedBase = 0;
      atmosConsumed = 0;
      atmosSeekPreviewSec = null;
      atmosRenderPlaylist();
      atmosRenderNowPlaying(entry);
      atmosUpdateMediaSession(entry);
      atmosRefreshTransport();
      atmosSchedulePersist();
      if (autoplay) loadAtmosFile(entry.file, { autoplay: true });
    }

    function atmosTogglePlay() {
      if (atmosPlaying) { pauseAtmos(); return; }
      const entry = atmosCurrentEntry();
      if (!entry) return;
      if (atmosLoadedKey !== entry.key) loadAtmosFile(entry.file, { autoplay: true });
      else playAtmos();
    }

    function atmosStepTrack(delta) {
      const pl = atmosActivePlaylist();
      if (!pl.trackKeys.length) return;
      const cur = atmosPlaylistIndex();
      let idx;
      if (cur < 0) idx = delta > 0 ? 0 : pl.trackKeys.length - 1;
      else {
        idx = cur + delta;
        if (idx < 0) idx = pl.trackKeys.length - 1;
        if (idx >= pl.trackKeys.length) idx = 0;
      }
      atmosSelectTrack(idx, atmosPlaying);
    }

    function atmosRandomTrackIndex(exclude = -1) {
      const n = atmosActivePlaylist().trackKeys.length;
      if (n <= 1) return 0;
      let idx = atmosLastRandomIdx;
      while (idx === atmosLastRandomIdx || idx === exclude) idx = Math.floor(Math.random() * n);
      atmosLastRandomIdx = idx;
      return idx;
    }

    function atmosHandleTrackEnd() {
      const cfg = ensureAtmosState();
      const pl = atmosActivePlaylist();
      if (!pl.trackKeys.length) return;
      if (cfg.repeat === "one") {
        seekAtmos(0, true);
        playAtmos();
        return;
      }
      let next = cfg.shuffle && pl.trackKeys.length > 1 ? atmosRandomTrackIndex(atmosPlaylistIndex()) : atmosPlaylistIndex() + 1;
      if (next >= pl.trackKeys.length) {
        if (cfg.repeat !== "all") { atmosRefreshTransport(); return; }
        next = 0;
      }
      atmosSelectTrack(next, true);
    }

    function atmosRemoveTrack(key) {
      const pl = atmosActivePlaylist();
      const idx = pl.trackKeys.indexOf(key);
      if (idx < 0) return;
      pl.trackKeys.splice(idx, 1);
      if (key === atmosCurrentKey) {
        if (atmosPlaying) pauseAtmos();
        atmosTerminateWorker();
        atmosCurrentKey = null;
        atmosLoadedKey = null;
        atmosLoaded = false;
        atmosRenderNowPlaying(null);
      }
      atmosPrunePool();
      atmosRenderPlaylist();
      if (!atmosCurrentKey && pl.trackKeys.length) atmosSelectTrack(Math.min(idx, pl.trackKeys.length - 1), false);
      atmosRefreshTransport();
      atmosStorageLine();
      atmosSchedulePersist();
    }

    function atmosSwitchPlaylist(id) {
      if (id === atmosActivePlaylistId) return;
      if (atmosPlaying) pauseAtmos();
      atmosTerminateWorker();
      atmosActivePlaylistId = id;
      atmosCurrentKey = null;
      atmosLoadedKey = null;
      atmosLoaded = false;
      atmosDurationSec = null;
      atmosRenderPlaylist();
      atmosRenderNowPlaying(null);
      if (atmosActivePlaylist().trackKeys.length) atmosSelectTrack(0, false);
      atmosRefreshTransport();
      atmosSchedulePersist();
    }

    function atmosNewPlaylist() {
      const name = window.prompt("Playlist name:", `Playlist ${atmosNextPlaylistId}`);
      if (name == null) return;
      const pl = { id: atmosNextPlaylistId++, name: name.trim() || `Playlist ${atmosNextPlaylistId}`, trackKeys: [] };
      atmosPlaylists.push(pl);
      atmosSwitchPlaylist(pl.id);
    }

    function atmosRenamePlaylist() {
      const pl = atmosActivePlaylist();
      const name = window.prompt("Playlist name:", pl.name);
      if (name == null) return;
      pl.name = name.trim() || pl.name;
      atmosRenderPlaylist();
      atmosSchedulePersist();
    }

    function atmosDeletePlaylist() {
      if (atmosPlaylists.length <= 1) { if (typeof showToast === "function") showToast("Keep at least one playlist.", "warn"); return; }
      const pl = atmosActivePlaylist();
      if (pl.trackKeys.length && !window.confirm(`Delete playlist "${pl.name}" (${pl.trackKeys.length} tracks)?`)) return;
      if (atmosPlaying) pauseAtmos();
      atmosTerminateWorker();
      const idx = atmosPlaylists.indexOf(pl);
      atmosPlaylists.splice(idx, 1);
      atmosCurrentKey = null;
      atmosLoadedKey = null;
      atmosLoaded = false;
      atmosActivePlaylistId = atmosPlaylists[Math.max(0, idx - 1)].id;
      atmosPrunePool();
      atmosRenderPlaylist();
      atmosRenderNowPlaying(null);
      atmosRefreshTransport();
      atmosStorageLine();
      atmosSchedulePersist();
    }

    function atmosClearPlaylist() {
      const pl = atmosActivePlaylist();
      if (!pl.trackKeys.length) return;
      if (!window.confirm(`Remove all ${pl.trackKeys.length} tracks from "${pl.name}"?`)) return;
      if (atmosPlaying) pauseAtmos();
      atmosTerminateWorker();
      pl.trackKeys = [];
      atmosCurrentKey = null;
      atmosLoadedKey = null;
      atmosLoaded = false;
      atmosPrunePool();
      atmosRenderPlaylist();
      atmosRenderNowPlaying(null);
      atmosRefreshTransport();
      atmosStorageLine();
      atmosSchedulePersist();
    }

    async function loadAtmosFile(file, opts = {}) {
      if (!file) return;
      const cfg = ensureAtmosState();
      const entry = opts.entry || atmosCurrentEntry();
      const token = ++atmosLoadToken;
      atmosLastFile = file;
      atmosEpoch++;
      const epoch = atmosEpoch;
      atmosLoaded = false;
      atmosLoadedKey = null;
      atmosStreamRate = 0;
      atmosSampleCount = 0;
      atmosDurationSec = entry?.durationSec ?? null;
      atmosForwarded = 0;
      atmosDemandCredit = 0;
      atmosRingConsumed = 0;
      atmosConsumedBase = 0;
      atmosConsumed = 0;
      atmosSeekPreviewSec = null;
      atmosPendingAutoplay = !!opts.autoplay;
      atmosUnderruns = 0;
      atmosClearObjects();
      atmosSetStatus(`Loading ${file.name}…`);
      atmosSetMeta(`${file.name} · ${cfg.layout}`);
      atmosRefreshTransport();
      try {
        await ensureAtmosWorker();
        // Ring processor exists before any decode: chunks produced while the
        // context is still suspended (pre-Play) queue up instead of being lost.
        await ensureAtmosCtx();
        if (!atmosPlaying && atmosRingNode) atmosRingNode.port.postMessage({ type: "running", value: false });
        const buf = await file.arrayBuffer();
        if (token !== atmosLoadToken) return; // a newer load superseded this one
        const work = atmosWorker;
        try { work.postMessage({ type: "stop" }); } catch (_) {}
        if (atmosRingNode) atmosRingNode.port.postMessage({ type: "flush", epoch });
        const slotMap = ATMOS_LAYOUTS[cfg.layout].channels.map((ch) => {
          const slot = ATMOS_SLOT_OF[ch];
          if (slot === undefined) throw new Error(`Unmapped OpenJOC channel label "${ch}" (layout ${cfg.layout})`);
          return slot;
        });
        const common = {
          epoch, layoutCode: ATMOS_LAYOUTS[cfg.layout].code, slotMap, slotCount: ATMOS_SPEAKERS.length,
          dialnorm: cfg.dialnormMode, drc: cfg.drcMode, drcBoost: cfg.drcBoost, drcCut: cfg.drcCut,
          validation: cfg.validationProfile, oamdTrim: cfg.oamdTrim
        };
        if (atmosIsMp4(buf, file.name)) {
          const demuxed = atmosDemuxMp4(buf);
          atmosDurationSec = demuxed.durationSec;
          atmosSampleCount = demuxed.samples.length;
          const samples = demuxed.samples.map((s) => ({ bytes: s.bytes, ptsSec: s.ptsSec }));
          work.postMessage({ type: "load", mode: "samples", samples, ...common }, samples.map((s) => s.bytes.buffer));
        } else {
          work.postMessage({ type: "load", mode: "raw", buffer: buf, ...common }, [buf]);
        }
        atmosLoaded = true;
        atmosLoadedKey = entry ? entry.key : null;
        // Initial demand so the worker decodes the first access units and
        // reports stream info (rate cannot be known before first AU).
        atmosDemandCredit = 48000 * 3;
        work.postMessage({ type: "demand", frames: 48000 * 3 });
        atmosSetStatus(`Loaded ${file.name}${atmosPendingAutoplay ? " — starting…" : " — pressing Play starts decoding."}`);
        atmosRefreshTransport();
      } catch (err) {
        if (token !== atmosLoadToken) return;
        atmosSetStatus(`Load failed: ${err.message || err}`);
        if (typeof showToast === "function") showToast(`Atmos load failed: ${err.message || err}`, "error");
      }
    }

    // ------------------------------------------------------------------
    // EffeTune chain integration: the Atmos fold feeds the main chain input
    // (dspInputBus), so EQ, PEQ, corrections, volume and the APO overlay all
    // apply. Only the BRIR stages are bypassed: the IR Reverb stage is
    // dry-bypassed by live-patching its parameters (preset untouched), and
    // Virtual Surround is forced inactive while Atmos plays (its post-stage
    // would fold a second time).
    // ------------------------------------------------------------------
    function atmosQueueChain(task) {
      atmosChainQueue = atmosChainQueue.then(task, task);
      return atmosChainQueue;
    }

    function atmosFindIrBypassTarget() {
      const branch = audioEngine.activeBranch;
      if (branch?.workletNode && Array.isArray(branch.chainDoc?.chain)) {
        const fx = branch.chainDoc.chain.find((e) => e.type === "IRReverb");
        if (fx) return { engine: "briq", node: branch.workletNode, fx };
      }
      const patch = audioEngine.activePatch;
      if (patch && (patch.liveWetGain || patch.liveDryGain)) return { engine: "mirror", patch };
      return null;
    }

    // Idempotent: also re-asserted periodically while Atmos plays, because a
    // chain rebuild (preset edit, VS toggle, BRIR change) recreates the IR
    // stage from the preset with the BRIR active again.
    async function atmosEnsureIrBypass(force = false) {
      if (!audioEngine.ctx) return;
      const hit = atmosFindIrBypassTarget();
      if (!hit) return;
      if (hit.engine === "briq") {
        const branch = audioEngine.activeBranch;
        // setParam updates the node's internal doc, not branch.chainDoc, so
        // "already bypassed" is tracked by branch identity rather than by
        // re-reading possibly stale parameters.
        if (!force && atmosIrSaved?.engine === "briq" && atmosIrSaved.branch === branch) return;
        const p = hit.fx.parameters || {};
        atmosIrSaved = { engine: "briq", branch, id: hit.fx.id, wetLevel: p.wetLevel, dryEnabled: p.dryEnabled, dryLevel: p.dryLevel };
        try {
          await hit.node.setParam(hit.fx.id, "wetLevel", -96);
          await hit.node.setParam(hit.fx.id, "dryEnabled", true);
          await hit.node.setParam(hit.fx.id, "dryLevel", 0);
        } catch (err) { console.warn("atmos IR bypass failed:", err); }
      } else {
        const now = audioEngine.ctx.currentTime;
        const wet = hit.patch.liveWetGain, dry = hit.patch.liveDryGain;
        if (!force && atmosIrSaved?.engine === "mirror" && atmosIrSaved.patch === hit.patch) return;
        atmosIrSaved = { engine: "mirror", patch: hit.patch, wet: wet?.value, dry: dry?.value };
        if (wet) wet.setTargetAtTime(0, now, 0.01);
        if (dry) dry.setTargetAtTime(1, now, 0.01);
      }
    }

    async function atmosRestoreIrBypass() {
      const saved = atmosIrSaved;
      atmosIrSaved = null;
      if (!saved || !audioEngine.ctx) return;
      try {
        if (saved.engine === "briq") {
          const branch = saved.branch;
          if (!branch?.workletNode || branch !== audioEngine.activeBranch) return;
          await branch.workletNode.setParam(saved.id, "wetLevel", saved.wetLevel ?? 0);
          await branch.workletNode.setParam(saved.id, "dryEnabled", saved.dryEnabled !== false);
          await branch.workletNode.setParam(saved.id, "dryLevel", saved.dryLevel ?? 0);
        } else {
          const now = audioEngine.ctx.currentTime;
          if (saved.wet != null && saved.patch?.liveWetGain) saved.patch.liveWetGain.setTargetAtTime(saved.wet, now, 0.01);
          if (saved.dry != null && saved.patch?.liveDryGain) saved.patch.liveDryGain.setTargetAtTime(saved.dry, now, 0.01);
        }
      } catch (err) { console.warn("atmos IR restore failed:", err); }
    }

    async function atmosEnterChain() {
      const ctx = await ensureAtmosCtx();
      try { if (typeof audioEl !== "undefined" && audioEl && !audioEl.paused) audioEl.pause(); } catch (_) {}
      try { if (typeof stopUpmix71McTransport === "function") stopUpmix71McTransport(); } catch (_) {}
      window.__atmosChainActive = true;
      try { await rebuildAudioDspChain(); } catch (_) {}
      await atmosEnsureIrBypass(true);
      // Re-assert after any queued exit chain (fast pause->play toggles):
      // the exit fades and disconnects, this runs after it in the queue.
      atmosConnectStageGraph();
      // Live input (and its gain control) is deliberately left untouched:
      // it stays under the user's control while Atmos plays.
      try { atmosGainNode.connect(audioEngine.dspInputBus); } catch (_) {}
      atmosRampGain(atmosDb2Lin(ensureAtmosState().volumeDb), 0.02);
      if (ctx.state === "suspended") await ctx.resume().catch(() => {});
    }

    async function atmosExitChain() {
      // Short fade before cutting the graph so pause/stop never clicks.
      atmosRampGain(0, 0.012);
      await new Promise((r) => setTimeout(r, 30));
      atmosDisconnectStageGraph();
      try { atmosGainNode?.disconnect(audioEngine.dspInputBus); } catch (_) {}
      await atmosRestoreIrBypass();
      if (!window.__atmosChainActive) return;
      window.__atmosChainActive = false;
      try { await rebuildAudioDspChain(); } catch (_) {}
    }

    async function playAtmos() {
      const entry = atmosCurrentEntry();
      if (!entry) return;
      atmosStopToken++; // a pending stop teardown must not cut this session
      clearTimeout(atmosIdleTimer);
      atmosIdleTimer = null;
      // Explicit play supersedes an idle auto-suspend; resume before any await
      // so the initiating user gesture still applies.
      if (typeof resumeAutoSuspendedContext === "function") resumeAutoSuspendedContext();
      if (typeof liveRoutingState !== "undefined") liveRoutingState.lastActivityTs = performance.now();
      if (atmosLoadedKey !== entry.key) { loadAtmosFile(entry.file, { autoplay: true }); return; }
      try {
        await ensureAtmosCtx();
        // Room set absent: make sure the HRIR grid is actually built before
        // failing (it builds on intent, same as Virtual Surround).
        if (!atmosBrirSetData && !upmix71TestHrirs && !getUpmix71GridIfReady()) {
          atmosSetStatus("Preparing HRIR grid from the loaded listener…");
          try { await buildUpmix71GridBackground(); } catch (_) {}
        }
        await ensureAtmosStage();
      } catch (err) {
        atmosSetStatus(err.message || String(err));
        if (typeof showToast === "function") showToast(`Atmos stage unavailable: ${err.message || err}`, "error");
        return;
      }
      atmosPlaying = true;
      atmosPendingAutoplay = false;
      atmosConnectStageGraph();
      atmosConsumedAt = performance.now();
      atmosRingNode?.port.postMessage({ type: "running", value: true });
      await atmosQueueChain(() => atmosEnterChain());
      atmosDemandPump();
      atmosStartMeters();
      atmosStartObjectTicker();
      atmosRefreshTransport();
      atmosUpdateMediaSession(entry);
    }

    function pauseAtmos() {
      atmosPlaying = false;
      atmosPendingAutoplay = false;
      atmosRingNode?.port.postMessage({ type: "running", value: false });
      // The exit chain fades the gain out, then breaks ring->stage->gain so
      // the convolver worklet stops rendering silence (the analyser tap
      // would otherwise keep it alive forever).
      atmosQueueChain(() => atmosExitChain());
      atmosStopMeters();
      atmosStopObjectTicker();
      atmosRefreshTransport();
      atmosUpdateMediaSession(atmosCurrentEntry());
      // Release the fold stage (WASM memory) after a long pause; the IR
      // cache and worker stay so resume rebuilds in milliseconds.
      clearTimeout(atmosIdleTimer);
      atmosIdleTimer = setTimeout(() => {
        atmosIdleTimer = null;
        if (atmosPlaying) return;
        disposeAtmosStage();
      }, 60000);
    }

    function stopAtmos() {
      const token = ++atmosStopToken;
      clearTimeout(atmosIdleTimer);
      atmosIdleTimer = null;
      pauseAtmos();
      // Full teardown so nothing keeps rendering/decoding or holding the
      // session buffers while stopped: dispose the stage, terminate the
      // decode worker (WASM memory + demuxed samples), flush the ring and
      // drop the in-memory IR copies (the generated set persists in
      // IndexedDB and is restored on the next play). The selected track
      // stays in the playlist; Play reloads it from the start.
      atmosLoadToken++;
      atmosEpoch++;
      atmosRingNode?.port.postMessage({ type: "flush", epoch: atmosEpoch });
      atmosBrirSetData = null;
      atmosIrCache = null;
      atmosPeakCache = null;
      atmosPairsCache = null;
      atmosClearObjects();
      atmosLoaded = false;
      atmosLoadedKey = null;
      atmosStreamRate = 0;
      atmosSampleCount = 0;
      atmosDurationSec = atmosCurrentEntry()?.durationSec ?? null;
      atmosForwarded = 0;
      atmosDemandCredit = 0;
      atmosRingConsumed = 0;
      atmosConsumedBase = 0;
      atmosConsumed = 0;
      atmosSeekPreviewSec = null;
      atmosPendingAutoplay = false;
      atmosRefreshTransport();
      atmosUpdateMediaSession(atmosCurrentEntry());
      const statsEl = document.getElementById("atmosDecoderStats");
      if (statsEl) statsEl.innerHTML = "";
      atmosSetStatus("Stopped.");
      // Teardown runs after the pause fade in the chain queue; a replay in
      // the meantime bumps the token and keeps the session.
      atmosQueueChain(async () => {
        if (token !== atmosStopToken || atmosPlaying) return;
        disposeAtmosStage();
        atmosTerminateWorker();
      });
    }

    function seekAtmos(seconds, silent = false) {
      if (!atmosLoaded || !atmosWorker) return;
      const target = Math.max(0, atmosDurationSec != null ? Math.min(atmosDurationSec, Number(seconds) || 0) : Number(seconds) || 0);
      atmosEpoch++;
      const epoch = atmosEpoch;
      atmosRingNode?.port.postMessage({ type: "flush", epoch });
      atmosForwarded = 0;
      atmosDemandCredit = 48000 * 3; // matches the demand post below (worker seek zeroes its own)
      atmosRingConsumed = 0;
      atmosConsumedBase = atmosStreamRate ? Math.round(target * atmosStreamRate) : 0;
      atmosConsumed = atmosConsumedBase;
      atmosSeekPreviewSec = null;
      atmosClearObjects();
      atmosWorker.postMessage({ type: "seek", epoch, seconds: target });
      atmosWorker.postMessage({ type: "demand", frames: 48000 * 3 });
      if (!silent) atmosSetStatus(`Seeking to ${atmosFmtTime(target)}…`);
      atmosRefreshTransport();
    }

    function atmosSeekBy(delta) {
      if (!atmosLoaded) return;
      const cur = atmosStreamRate ? atmosConsumed / atmosStreamRate : 0;
      seekAtmos(cur + delta);
    }

    // ------------------------------------------------------------------
    // Meters + transport UI refresh
    // ------------------------------------------------------------------
    function atmosStartMeters() {
      if (atmosMeterRaf != null) return;
      const bufL = new Float32Array(1024);
      const bufR = new Float32Array(1024);
      atmosMeterHoldLR = { L: 0, R: 0 };
      const w = (v) => `${Math.max(0, Math.min(100, (20 * Math.log10(v + 1e-9) + 60) / 60 * 100))}%`;
      const tickMeter = (ts) => {
        atmosMeterRaf = requestAnimationFrame(tickMeter);
        if (!atmosPlaying || !atmosAnalyserL || !atmosAnalyserR) return;
        if (!atmosTabActive()) return; // hidden tab: no DOM work for meters
        if (ts - atmosMeterLast < 32) return; // ~30 fps
        atmosMeterLast = ts;
        atmosAnalyserL.getFloatTimeDomainData(bufL);
        atmosAnalyserR.getFloatTimeDomainData(bufR);
        let pkL = 0, pkR = 0;
        for (let i = 0; i < bufL.length; i++) {
          const a = Math.abs(bufL[i]);
          if (a > pkL) pkL = a;
          const b = Math.abs(bufR[i]);
          if (b > pkR) pkR = b;
        }
        atmosMeterHoldLR.L = Math.max(pkL, atmosMeterHoldLR.L * 0.8);
        atmosMeterHoldLR.R = Math.max(pkR, atmosMeterHoldLR.R * 0.8);
        const elL = document.getElementById("atmosMeterL");
        const elR = document.getElementById("atmosMeterR");
        if (elL) elL.style.width = w(atmosMeterHoldLR.L);
        if (elR) elR.style.width = w(atmosMeterHoldLR.R);
      };
      atmosMeterRaf = requestAnimationFrame(tickMeter);
    }
    function atmosStopMeters() {
      if (atmosMeterRaf != null) { cancelAnimationFrame(atmosMeterRaf); atmosMeterRaf = null; }
      const elL = document.getElementById("atmosMeterL");
      const elR = document.getElementById("atmosMeterR");
      if (elL) elL.style.width = "0%";
      if (elR) elR.style.width = "0%";
      atmosMeterHold = null;
      atmosMeterHoldLR = null;
      document.querySelectorAll("[data-atmos-meter]").forEach((el) => { el.style.width = "0%"; });
    }

    function atmosPositionSec() {
      if (atmosSeekPreviewSec != null) return atmosSeekPreviewSec;
      if (!atmosLoadedKey) return 0;
      return atmosStreamRate ? atmosConsumed / atmosStreamRate : 0;
    }
    function atmosCurrentDuration() {
      if (atmosLoadedKey && atmosDurationSec != null) return atmosDurationSec;
      return atmosCurrentEntry()?.durationSec ?? null;
    }

    function atmosUpdateMediaSession(entry) {
      if (!("mediaSession" in navigator)) return;
      try {
        const ms = navigator.mediaSession;
        if (entry) {
          ms.metadata = new MediaMetadata({
            title: atmosEntryLabel(entry),
            artist: entry.artist || "",
            album: entry.album || "",
            artwork: entry.artUrl ? [{ src: entry.artUrl, sizes: "512x512" }] : []
          });
        } else ms.metadata = null;
        ms.playbackState = atmosPlaying ? "playing" : (atmosLoadedKey ? "paused" : "none");
      } catch (_) {}
    }
    function atmosUpdateMediaSessionPosition(duration, position) {
      if (!("mediaSession" in navigator) || !navigator.mediaSession.setPositionState) return;
      if (!atmosLoadedKey || !(duration > 0)) return;
      const now = performance.now();
      if (now - atmosLastPosStateAt < 1000) return;
      atmosLastPosStateAt = now;
      try {
        navigator.mediaSession.setPositionState({
          duration,
          playbackRate: 1,
          position: Math.max(0, Math.min(duration, position || 0))
        });
      } catch (_) {}
    }

    // Cheap tick from the ring's ~12 Hz position reports: only the widgets
    // that actually change with time. Full atmosRefreshTransport() stays on
    // state changes (play/pause/seek/load).
    function atmosOnPlaybackPosition() {
      const duration = atmosCurrentDuration();
      const cur = Math.min(atmosPositionSec(), duration || Infinity);
      const timeEl = document.getElementById("atmosTimeLabel");
      if (timeEl) timeEl.textContent = `${atmosFmtTime(cur)} / ${duration != null ? atmosFmtTime(duration) : "--:--"}`;
      const seek = document.getElementById("atmosSeekRange");
      if (seek && !seek.disabled && document.activeElement !== seek) {
        if (duration) seek.max = String(Math.floor(duration));
        seek.value = String(Math.floor(cur));
      }
      const entry = atmosCurrentEntry();
      const now = performance.now();
      if (entry && now - atmosLastMetaAt > 500) {
        atmosLastMetaAt = now;
        const cfg = ensureAtmosState();
        const buffered = atmosStreamRate ? Math.max(0, atmosForwarded - atmosRingConsumed) / atmosStreamRate : 0;
        atmosSetMeta(`${entry.name} · ${cfg.layout} · ${atmosStreamRate ? `${(atmosStreamRate / 1000).toFixed(1)} kHz` : "…"} · buffer ${buffered.toFixed(1)}s`);
      }
      atmosUpdateMediaSessionPosition(duration, cur);
    }

    function atmosRefreshTransport() {
      const entry = atmosCurrentEntry();
      const duration = atmosCurrentDuration();
      const cur = Math.min(atmosPositionSec(), duration || Infinity);
      const loaded = !!entry && atmosLoadedKey === entry.key;
      const btn = document.getElementById("atmosPlayPauseBtn");
      if (btn) {
        btn.disabled = !entry;
        btn.setAttribute("aria-label", atmosPlaying ? "Pause" : "Play");
        const label = document.getElementById("atmosPlayPauseLabel");
        if (label) label.textContent = atmosPlaying ? "Pause" : "Play";
        document.getElementById("atmosPlayIcon")?.classList.toggle("hidden", atmosPlaying);
        document.getElementById("atmosPauseIcon")?.classList.toggle("hidden", !atmosPlaying);
      }
      const stopBtn = document.getElementById("atmosStopBtn");
      if (stopBtn) stopBtn.disabled = !loaded;
      const hasTracks = atmosActivePlaylist().trackKeys.length > 0;
      const prevBtn = document.getElementById("atmosPrevBtn");
      const nextBtn = document.getElementById("atmosNextBtn");
      if (prevBtn) prevBtn.disabled = !hasTracks;
      if (nextBtn) nextBtn.disabled = !hasTracks;
      const timeEl = document.getElementById("atmosTimeLabel");
      if (timeEl) timeEl.textContent = `${atmosFmtTime(cur)} / ${duration != null ? atmosFmtTime(duration) : "--:--"}`;
      const seek = document.getElementById("atmosSeekRange");
      if (seek) {
        seek.disabled = !loaded || duration == null;
        if (duration && document.activeElement !== seek) {
          seek.max = String(Math.floor(duration));
          seek.value = String(Math.floor(cur));
        }
      }
      const cfg = ensureAtmosState();
      const rep = document.getElementById("atmosRepeatBtn");
      if (rep) {
        rep.setAttribute("aria-pressed", cfg.repeat !== "off" ? "true" : "false");
        rep.classList.toggle("lg-btn-sky", cfg.repeat !== "off");
        rep.title = `Repeat: ${cfg.repeat} (off → all → one)`;
        document.getElementById("atmosRepeatBadge")?.classList.toggle("hidden", cfg.repeat !== "one");
      }
      const shuf = document.getElementById("atmosShuffleBtn");
      if (shuf) {
        shuf.setAttribute("aria-pressed", cfg.shuffle ? "true" : "false");
        shuf.classList.toggle("lg-btn-sky", cfg.shuffle);
      }
      // Buffer readout, throttled (Tailwind re-scans on DOM writes).
      const now = performance.now();
      if (entry && now - atmosLastMetaAt > 500) {
        atmosLastMetaAt = now;
        const buffered = atmosStreamRate ? Math.max(0, atmosForwarded - atmosRingConsumed) / atmosStreamRate : 0;
        atmosSetMeta(`${entry.name} · ${cfg.layout} · ${atmosStreamRate ? `${(atmosStreamRate / 1000).toFixed(1)} kHz` : "…"} · buffer ${buffered.toFixed(1)}s`);
      }
      atmosUpdateMediaSessionPosition(duration, cur);
    }

    // ------------------------------------------------------------------
    // OAMD object positions: the worker forwards decoded dynamic-object
    // updates ([object_index, start_sample, ramp, x, y, z, active, gain]
    // on the session timeline, TS 103 420 room cube; gain is appended by
    // the vendored bridge's local patch). They are queued per object and
    // shown when the playhead reaches them, interpolated over `ramp`,
    // with a short motion trail. This is the decoded JOC object view, not
    // the authored Atmos objects.
    // ------------------------------------------------------------------
    function atmosClearObjects() {
      atmosObjectQueue.clear();
      atmosObjectTrails.clear();
      atmosObjectEnvelope.clear();
      atmosObjectLevels = null;
      atmosObjectOrigin = null;
      atmosObjectCountShown = -1;
      const layer = document.getElementById("atmosObjectLayer");
      if (layer) layer.innerHTML = "";
      atmosClearObjectEls();
      const btn = document.getElementById("atmosObjectsBtn");
      if (btn) btn.textContent = "Objects";
    }

    function atmosPlayheadNow() {
      if (!atmosStreamRate) return atmosConsumed;
      // The ring reports position every ~85 ms; extrapolate between reports.
      const extra = atmosPlaying ? (performance.now() - atmosConsumedAt) / 1000 * atmosStreamRate : 0;
      return atmosConsumed + Math.max(0, Math.min(atmosStreamRate * 0.15, extra));
    }

    function atmosIngestObjectPositions(vals, strideHint = 0) {
      if (!vals || vals.length < 7) return;
      // Stride 8 = upstream 7 + linear gain (vendored-bridge local patch);
      // stride 7 = upstream record without gain (gain factor neutral).
      const stride = strideHint === 8 || strideHint === 7 ? strideHint : (vals.length % 8 === 0 ? 8 : 7);
      // Map the session timeline to the global one; the origin is the first
      // record after a load/seek, so a reset (or not) both land correctly.
      if (atmosObjectOrigin == null) atmosObjectOrigin = vals[1] || 0;
      for (let i = 0; i + 6 < vals.length; i += stride) {
        const obj = vals[i] | 0;
        const start = atmosConsumedBase + (vals[i + 1] - atmosObjectOrigin);
        const gainLin = stride === 8 ? vals[i + 7] : 1;
        let list = atmosObjectQueue.get(obj);
        if (!list) atmosObjectQueue.set(obj, list = []);
        list.push({
          start, ramp: vals[i + 2], x: vals[i + 3], y: vals[i + 4], z: vals[i + 5],
          active: vals[i + 6] > 0.5,
          gainDb: gainLin > 0 ? 20 * Math.log10(gainLin) : -60,
        });
      }
      // Drop records the playhead has long passed (keep a little for ramps).
      const keepFrom = atmosPlayheadNow() - (atmosStreamRate || 48000) * 2;
      for (const list of atmosObjectQueue.values()) {
        let drop = 0;
        while (drop + 1 < list.length && list[drop + 1].start < keepFrom) drop++;
        if (drop) list.splice(0, drop);
      }
      // While paused the rAF ticker is stopped: redraw on arrival so the
      // dots appear even before Play.
      if (!atmosPlaying) atmosRenderObjects();
    }

    // Room cube -> scene coordinates: x left..right, y front..back, z up.
    function atmosObjectToWorld(x, y, z) {
      return { x: (x - 0.5) * 2, y: (0.5 - y) * 2, z: z * 0.8 };
    }

    // Per-object pulse level from the decoded audio itself. The pinned
    // OpenJOC ABI exports per-object position/ramp/active only (verified
    // against upstream OpenJocObjectPosition: no gain field), so the size
    // is the decoded energy in the object's direction: the ring processor's
    // per-speaker peaks (timestamped) weighted by a sharp directional
    // kernel around the object's interpolated position. Returns 0..1.
    function atmosObjectAmplitude(w) {
      const levels = atmosObjectLevels;
      if (!levels || !levels.peaks) return 0;
      const len = Math.hypot(w.x, w.y, w.z);
      if (!len) return 0;
      const dx = w.x / len, dy = w.y / len, dz = w.z / len;
      let num = 0, den = 0;
      for (let s = 0; s < ATMOS_SPEAKERS.length; s++) {
        const id = ATMOS_SPEAKERS[s];
        if (id === "LFE") continue;
        const p = atmosSpkPosition(id);
        const dot = dx * p.x + dy * p.y + dz * p.z;
        if (dot <= 0) continue;
        const wgt = Math.pow(dot, 8);
        const pk = levels.peaks[s] || 0;
        num += wgt * pk * pk;
        den += wgt;
      }
      if (!den) return 0;
      return Math.max(0, Math.sqrt(num / den) / 0.7);
    }

    // Pooled SVG nodes for the object layer: rebuilt only when an object
    // appears/disappears, attributes updated in place every frame (no
    // innerHTML parsing or string garbage at 30 fps).
    const ATMOS_SVG_NS = "http://www.w3.org/2000/svg";
    const atmosObjectEls = new Map(); // obj -> { g, trailG, trail: [], glow, dot, text }

    function atmosObjectElsFor(obj) {
      let rec = atmosObjectEls.get(obj);
      if (rec) return rec;
      const layer = document.getElementById("atmosObjectLayer");
      if (!layer) return null;
      const mk = (tag) => document.createElementNS(ATMOS_SVG_NS, tag);
      const g = mk("g");
      const trailG = mk("g");
      g.appendChild(trailG);
      const glow = mk("circle");
      const dot = mk("circle");
      dot.setAttribute("data-atmos-obj", obj);
      dot.setAttribute("stroke", "rgba(15,23,42,0.55)");
      dot.setAttribute("stroke-width", "0.8");
      const text = mk("text");
      text.setAttribute("font-size", "8");
      text.setAttribute("font-family", "monospace");
      text.textContent = String(obj);
      g.append(glow, dot, text);
      layer.appendChild(g);
      rec = { g, trailG, trail: [], glow, dot, text };
      atmosObjectEls.set(obj, rec);
      return rec;
    }
    function atmosClearObjectEls() {
      atmosObjectEls.clear();
    }

    function atmosRenderObjects() {
      const layer = document.getElementById("atmosObjectLayer");
      const hint = document.getElementById("atmosObjectHint");
      if (!layer || !atmosSceneProj) return;
      if (!ensureAtmosState().showObjects) {
        if (layer.innerHTML) { layer.innerHTML = ""; atmosClearObjectEls(); }
        hint?.classList.add("hidden");
        return;
      }
      const now = atmosPlayheadNow();
      const proj = atmosSceneProj;
      const seen = new Set();
      let shown = 0;
      for (const [obj, list] of atmosObjectQueue) {
        let idx = -1;
        for (let i = list.length - 1; i >= 0; i--) { if (list[i].start <= now) { idx = i; break; } }
        if (idx < 0) continue;
        const cur = list[idx];
        if (!cur.active) continue;
        const prev = idx > 0 ? list[idx - 1] : cur;
        const t = cur.ramp > 0 ? Math.max(0, Math.min(1, (now - cur.start) / cur.ramp)) : 1;
        const w = atmosObjectToWorld(
          prev.x + (cur.x - prev.x) * t,
          prev.y + (cur.y - prev.y) * t,
          prev.z + (cur.z - prev.z) * t
        );
        const rec = atmosObjectElsFor(obj);
        if (!rec) continue;
        seen.add(obj);
        shown++;
        rec.g.removeAttribute("display");
        let trail = atmosObjectTrails.get(obj);
        if (!trail) atmosObjectTrails.set(obj, trail = []);
        const last = trail[trail.length - 1];
        if (!last || Math.hypot(w.x - last.x, w.y - last.y, w.z - last.z) > 0.02) trail.push({ ...w, t: now });
        while (trail.length > 12) trail.shift();
        while (trail.length && now - trail[0].t > (atmosStreamRate || 48000) * 0.7) trail.shift();
        // Golden-angle hue: every object gets its own colour, and any
        // count stays spread out without a fixed palette running out.
        const hue = (obj * 137.508) % 360;
        const col = (a) => `hsla(${hue.toFixed(0)}, 85%, 62%, ${a.toFixed(2)})`;
        trail.forEach((pt, k) => {
          const kp = proj(pt.x, pt.y, pt.z);
          const f = (k + 1) / trail.length;
          let c = rec.trail[k];
          if (!c) { c = document.createElementNS(ATMOS_SVG_NS, "circle"); rec.trailG.appendChild(c); rec.trail[k] = c; }
          c.removeAttribute("display");
          c.setAttribute("cx", kp.sx.toFixed(1));
          c.setAttribute("cy", kp.sy.toFixed(1));
          c.setAttribute("r", (1 + 2.2 * f).toFixed(1));
          c.setAttribute("fill", col(0.08 + 0.24 * f));
        });
        for (let k = trail.length; k < rec.trail.length; k++) rec.trail[k].setAttribute("display", "none");
        const pr = proj(w.x, w.y, w.z);
        // Fast attack, slow release envelope in audio time (samples), so
        // the pulse rate is independent of the display refresh rate. The
        // metadata gain (interpolated over the same ramp, in dB) scales the
        // sector energy: a -20 dB object in a loud sector stays small.
        const gainDb = (prev.gainDb ?? 0) + ((cur.gainDb ?? 0) - (prev.gainDb ?? 0)) * t;
        const gainFactor = Math.max(0, Math.min(2.5, Math.pow(10, gainDb / 40)));
        const rawAmp = atmosObjectAmplitude(w) * gainFactor;
        // Per-object baseline (slow EMA in audio time): the dot pulses with
        // its own sector's dynamics relative to its recent level, instead
        // of every dot swelling in unison with programme loudness.
        const envRec = atmosObjectEnvelope.get(obj) || { env: 0, at: now, base: rawAmp };
        const dt = Math.max(0, Math.min(atmosStreamRate || 48000, now - envRec.at));
        const rate = atmosStreamRate || 48000;
        const base = envRec.base > 0
          ? envRec.base + (rawAmp - envRec.base) * (1 - Math.exp(-dt / (1.5 * rate)))
          : rawAmp;
        const target = rawAmp > 0
          ? Math.min(1, 0.55 * Math.pow(rawAmp / Math.max(base, 0.03), 0.6))
          : 0;
        const env = Math.max(target, envRec.env * Math.exp(-dt / (0.12 * rate)));
        atmosObjectEnvelope.set(obj, { env, at: now, base });
        const vis = Math.pow(env, 0.6);
        const sc = Math.max(0.8, Math.min(1.3, pr.scale));
        const dotR = (3 + 8 * vis) * sc;
        const glowR = (6 + 26 * vis) * sc;
        rec.glow.setAttribute("cx", pr.sx.toFixed(1));
        rec.glow.setAttribute("cy", pr.sy.toFixed(1));
        rec.glow.setAttribute("r", glowR.toFixed(1));
        rec.glow.setAttribute("fill", col(0.06 + 0.32 * vis));
        rec.dot.setAttribute("cx", pr.sx.toFixed(1));
        rec.dot.setAttribute("cy", pr.sy.toFixed(1));
        rec.dot.setAttribute("r", dotR.toFixed(1));
        rec.dot.setAttribute("fill", col(0.55 + 0.4 * vis));
        rec.text.setAttribute("x", (pr.sx + 7).toFixed(1));
        rec.text.setAttribute("y", (pr.sy + 3).toFixed(1));
        rec.text.setAttribute("fill", col(0.85));
      }
      // Hide pooled objects that are no longer active (kept for reuse).
      for (const [obj, rec] of atmosObjectEls) {
        if (!seen.has(obj)) rec.g.setAttribute("display", "none");
      }
      if (shown !== atmosObjectCountShown) {
        atmosObjectCountShown = shown;
        const btn = document.getElementById("atmosObjectsBtn");
        if (btn) btn.textContent = shown ? `Objects · ${shown}` : "Objects";
      }
      // Nothing decoded yet (or all records behind the playhead): say so
      // instead of silently drawing an empty layer.
      hint?.classList.toggle("hidden", atmosObjectQueue.size > 0);
    }

    function atmosStartObjectTicker() {
      if (atmosObjectRaf != null) return;
      let last = 0;
      const tick = (ts) => {
        atmosObjectRaf = requestAnimationFrame(tick);
        // Visual-only loop: skip when paused or when the tab is not shown
        // (it would otherwise rebuild the whole SVG layer while hidden).
        if (!atmosPlaying || !atmosTabActive()) return;
        if (ts - last < 32) return; // ~30 fps is smooth enough for dots
        last = ts;
        atmosRenderObjects();
      };
      atmosObjectRaf = requestAnimationFrame(tick);
    }
    function atmosStopObjectTicker() {
      if (atmosObjectRaf != null) { cancelAnimationFrame(atmosObjectRaf); atmosObjectRaf = null; }
    }

    // ------------------------------------------------------------------
    // Panel wiring
    // ------------------------------------------------------------------
    // 3D speaker space: the 12 rendered channels sit on the OpenJOC
    // geometry and rotate with drag / arrow keys. Markers are real DOM
    // buttons; the room, floor ring, meridians and stems are one SVG layer
    // updated with the same projection.
    const atmosView3d = { yaw: -0.35, pitch: 0.3 };
    const ATMOS_SPK_RADIUS = 1.04; // speaker ring radius (room walls at 1.15)
    let atmosSelectedSpk = "FL";
    let atmosDrag3d = null;

    function atmosSpkPosition(id) {
      // LFE is non-directional for audio; visually it is the subwoofer box
      // tucked into the front-right corner of the room, sitting on the floor.
      if (id === "LFE") return { x: 1.0, y: 1.0, z: -0.42 };
      const d = ATMOS_DIRS[id];
      const az = d.azimuthDeg * Math.PI / 180;
      const el = d.elevationDeg * Math.PI / 180;
      const ce = Math.cos(el);
      return { x: Math.sin(az) * ce, y: Math.cos(az) * ce, z: Math.sin(el) };
    }

    // Where a speaker actually sits in the scene (pushed out to the ring).
    function atmosSpkScenePos(id) {
      const p = atmosSpkPosition(id);
      if (id === "LFE") return p;
      const l = Math.hypot(p.x, p.y, p.z) || 1;
      return { x: p.x / l * ATMOS_SPK_RADIUS, y: p.y / l * ATMOS_SPK_RADIUS, z: p.z / l * ATMOS_SPK_RADIUS };
    }

    // Camera sits BEHIND the listener looking into the room (+y = front is
    // far away), so the listener's left is on the screen's left - the same
    // convention as the Dolby renderer's room view.
    function atmosProject3d(x, y, z, R, cx, cy) {
      const cyaw = Math.cos(atmosView3d.yaw), syaw = Math.sin(atmosView3d.yaw);
      const cp = Math.cos(atmosView3d.pitch), sp = Math.sin(atmosView3d.pitch);
      const x1 = (x * cyaw + y * syaw) * R;
      const y1 = (x * syaw - y * cyaw) * R;
      const z1 = z * R;
      const y2 = y1 * cp + z1 * sp;
      const z2 = -y1 * sp + z1 * cp;
      // Perspective anchored at the listener plane (scale 1 at y2 = 0).
      const scale = (2.6 * R) / Math.max(0.6 * R, 2.6 * R - y2);
      return { sx: cx + x1 * scale, sy: cy - z2 * scale, scale, depth: y2 };
    }

    // Same rotation as atmosProject3d, without translation: the view-space
    // direction (y > 0 = toward the camera) used for face culling and shading.
    function atmosViewDir(x, y, z) {
      const cyaw = Math.cos(atmosView3d.yaw), syaw = Math.sin(atmosView3d.yaw);
      const cp = Math.cos(atmosView3d.pitch), sp = Math.sin(atmosView3d.pitch);
      const x1 = x * cyaw + y * syaw;
      const y1 = x * syaw - y * cyaw;
      return { x: x1, y: y1 * cp + z * sp, z: -y1 * sp + z * cp };
    }

    function atmosCross(a, b) {
      return { x: a.y * b.z - a.z * b.y, y: a.z * b.x - a.x * b.z, z: a.x * b.y - a.y * b.x };
    }
    function atmosNorm(v) {
      const l = Math.hypot(v.x, v.y, v.z) || 1;
      return { x: v.x / l, y: v.y / l, z: v.z / l };
    }

    // One speaker cabinet as a projected 3D box whose front face points at
    // the listener (the origin). Faces are culled against the camera and
    // depth-sorted; the front face carries the woofer cone.
    function atmosSpeakerCabinet(proj, R, id, dim = 1) {
      const center = atmosSpkScenePos(id);
      // Speakers face the listener; the corner sub is axis-aligned with the
      // room instead (driver parallel to the front wall, not aimed at the head).
      const f = id === "LFE" ? { x: -1, y: 0, z: 0 } : atmosNorm({ x: -center.x, y: -center.y, z: -center.z });
      let r = atmosCross({ x: 0, y: 0, z: 1 }, f);
      if (Math.hypot(r.x, r.y, r.z) < 1e-6) r = { x: 1, y: 0, z: 0 };
      r = atmosNorm(r);
      const u = atmosNorm(atmosCross(f, r));
      const size = id === "LFE" ? 1.3 : 1; // a subwoofer cabinet is bigger
      const hw = 0.075 * size, hh = 0.1 * size, hd = 0.06 * size;
      const corner = (sf, sr, su) => ({
        x: center.x + f.x * hd * sf + r.x * hw * sr + u.x * hh * su,
        y: center.y + f.y * hd * sf + r.y * hw * sr + u.y * hh * su,
        z: center.z + f.z * hd * sf + r.z * hw * sr + u.z * hh * su
      });
      const faces = [
        { n: f, pts: [corner(1, -1, -1), corner(1, 1, -1), corner(1, 1, 1), corner(1, -1, 1)], front: true },
        { n: { x: -f.x, y: -f.y, z: -f.z }, pts: [corner(-1, -1, -1), corner(-1, -1, 1), corner(-1, 1, 1), corner(-1, 1, -1)] },
        { n: r, pts: [corner(-1, 1, -1), corner(-1, 1, 1), corner(1, 1, 1), corner(1, 1, -1)] },
        { n: { x: -r.x, y: -r.y, z: -r.z }, pts: [corner(-1, -1, -1), corner(1, -1, -1), corner(1, -1, 1), corner(-1, -1, 1)] },
        { n: u, pts: [corner(-1, -1, 1), corner(1, -1, 1), corner(1, 1, 1), corner(-1, 1, 1)] },
        { n: { x: -u.x, y: -u.y, z: -u.z }, pts: [corner(-1, -1, -1), corner(-1, 1, -1), corner(1, 1, -1), corner(1, -1, -1)] }
      ];
      const light = atmosNorm({ x: -0.4, y: 0.8, z: 0.45 });
      const drawn = [];
      for (const face of faces) {
        const nv = atmosViewDir(face.n.x, face.n.y, face.n.z);
        if (nv.y <= 0.02) continue; // back-facing
        const q = face.pts.map((pt) => proj(pt.x, pt.y, pt.z));
        const depth = q.reduce((s, v) => s + v.depth, 0) / 4;
        const lam = Math.max(0, nv.x * light.x + nv.y * light.y + nv.z * light.z);
        const a = (0.22 + 0.62 * lam) * dim;
        const pts = q.map((v) => `${v.sx.toFixed(1)},${v.sy.toFixed(1)}`).join(" ");
        let s = `<polygon class="atmosCab" points="${pts}" fill="rgba(148,163,184,${a.toFixed(2)})" stroke="rgba(15,23,42,${(0.35 * dim).toFixed(2)})" stroke-width="0.7"/>`;
        if (face.front) {
          const cs = q.reduce((acc, v) => ({ sx: acc.sx + v.sx / 4, sy: acc.sy + v.sy / 4, scale: acc.scale + v.scale / 4 }), { sx: 0, sy: 0, scale: 0 });
          s += `<circle cx="${cs.sx.toFixed(1)}" cy="${cs.sy.toFixed(1)}" r="${(0.05 * R * cs.scale).toFixed(1)}" fill="rgba(15,23,42,${(0.55 * dim).toFixed(2)})"/>`;
          s += `<circle cx="${cs.sx.toFixed(1)}" cy="${cs.sy.toFixed(1)}" r="${(0.018 * R * cs.scale).toFixed(1)}" fill="rgba(148,163,184,${(0.9 * dim).toFixed(2)})"/>`;
        }
        drawn.push({ s, depth });
      }
      drawn.sort((a, b) => a.depth - b.depth); // far first
      return drawn.map((d) => d.s).join("");
    }

    // Room shell around the speaker sphere: floor (with grid), four walls and
    // ceiling as projected wireframe edges, so the speakers sit inside a room.
    function atmosRoomSvg(proj) {
      const HX = 1.15, HY = 1.15, ZF = -0.55, ZC = 0.75;
      const f = (v) => v.toFixed(1);
      const P = (x, y, z) => proj(x, y, z);
      const seg = (a, b, op, w = 1) => `<line x1="${f(a.sx)}" y1="${f(a.sy)}" x2="${f(b.sx)}" y2="${f(b.sy)}" stroke="rgba(148,163,184,${op})" stroke-width="${w}"/>`;
      const floor = [P(-HX, -HY, ZF), P(HX, -HY, ZF), P(HX, HY, ZF), P(-HX, HY, ZF)];
      const ceil = [P(-HX, -HY, ZC), P(HX, -HY, ZC), P(HX, HY, ZC), P(-HX, HY, ZC)];
      let out = `<polygon points="${floor.map((p) => `${f(p.sx)},${f(p.sy)}`).join(" ")}" fill="rgba(148,163,184,0.05)"/>`;
      for (let i = 1; i <= 4; i++) {
        const t = -HX + (2 * HX) * i / 5;
        out += seg(P(t, -HY, ZF), P(t, HY, ZF), 0.05);
        out += seg(P(-HX, t, ZF), P(HX, t, ZF), 0.05);
      }
      for (let i = 0; i < 4; i++) {
        out += seg(floor[i], floor[(i + 1) % 4], 0.30);
        out += seg(ceil[i], ceil[(i + 1) % 4], 0.10);
        out += seg(floor[i], ceil[i], 0.16);
      }
      return out;
    }

    // Solid torso: a stack of horizontal ellipse cross-sections (neck →
    // shoulders → chest → waist) skinned into quads, back-face culled,
    // lambert-shaded and depth-sorted, so it reads as a volume that turns
    // with the scene instead of a flat silhouette.
    function atmosTorsoSvg(proj) {
      const rings = [
        { z: -0.12, rx: 0.06, ry: 0.05 },
        { z: -0.24, rx: 0.3, ry: 0.1 },
        { z: -0.4, rx: 0.25, ry: 0.12 },
        { z: -0.56, rx: 0.2, ry: 0.1 }
      ];
      const N = 20;
      const pts = rings.map((ring) => Array.from({ length: N }, (_, i) => {
        const a = i / N * Math.PI * 2;
        return { x: ring.rx * Math.cos(a), y: ring.ry * Math.sin(a), z: ring.z };
      }));
      const faces = [];
      for (let k = 0; k < rings.length - 1; k++) {
        for (let i = 0; i < N; i++) {
          const a = pts[k][i], b = pts[k][(i + 1) % N], c = pts[k + 1][(i + 1) % N], d = pts[k + 1][i];
          const e1 = { x: b.x - a.x, y: b.y - a.y, z: b.z - a.z };
          const e2 = { x: d.x - a.x, y: d.y - a.y, z: d.z - a.z };
          faces.push({ n: atmosNorm(atmosCross(e2, e1)), ring: [a, d, c, b] });
        }
      }
      faces.push({ n: { x: 0, y: 0, z: -1 }, ring: pts[pts.length - 1] }); // waist cap
      const light = atmosNorm({ x: -0.4, y: 0.8, z: 0.45 });
      const drawn = [];
      for (const face of faces) {
        const nv = atmosViewDir(face.n.x, face.n.y, face.n.z);
        if (nv.y <= 0.02) continue;
        const q = face.ring.map((p) => proj(p.x, p.y, p.z));
        const depth = q.reduce((s, v) => s + v.depth, 0) / q.length;
        const lam = Math.max(0, nv.x * light.x + nv.y * light.y + nv.z * light.z);
        const poly = q.map((v) => `${v.sx.toFixed(1)},${v.sy.toFixed(1)}`).join(" ");
        drawn.push({
          depth,
          s: `<polygon points="${poly}" fill="rgba(148,163,184,${(0.3 + 0.6 * lam).toFixed(2)})" stroke="rgba(148,163,184,0.12)" stroke-width="0.4"/>`
        });
      }
      drawn.sort((a, b) => a.depth - b.depth); // far first
      return drawn.map((d) => d.s).join("");
    }

    // Listener head, drawn with the same projection as the speaker space so it
    // turns with the scene: ears ride the side points, the nose points at the
    // projected front, and the face fades out when the head faces away.
    function atmosHeadSvg(proj, R) {
      const c = proj(0, 0, 0.02);
      const s = c.scale;
      const rx = 0.135 * R * s;
      const ry = 0.165 * R * s;
      const earL = proj(-0.145, 0, 0);
      const earR = proj(0.145, 0, 0);
      const earRad = Math.max(2.5, 0.042 * R * s);
      const eyeL = proj(-0.048, 0.105, 0.03);
      const eyeR = proj(0.048, 0.105, 0.03);
      const mouth = proj(0, 0.11, -0.04);
      const nose = proj(0, 0.15, 0.015);
      // 0 = facing away, 1 = facing the camera.
      const face = Math.max(0, Math.min(1, (eyeL.depth - c.depth) / (0.1 * R)));
      const f = (v) => v.toFixed(1);
      let out = atmosTorsoSvg(proj);
      out += `<circle cx="${f(earL.sx)}" cy="${f(earL.sy)}" r="${earRad.toFixed(1)}" fill="rgba(148,163,184,0.85)"/>`;
      out += `<circle cx="${f(earR.sx)}" cy="${f(earR.sy)}" r="${earRad.toFixed(1)}" fill="rgba(148,163,184,0.85)"/>`;
      out += `<ellipse cx="${f(c.sx)}" cy="${f(c.sy)}" rx="${rx.toFixed(1)}" ry="${ry.toFixed(1)}" fill="rgba(148,163,184,0.94)" stroke="rgba(15,23,42,0.4)" stroke-width="1"/>`;
      if (face > 0.04) {
        // Nose wedge from the ellipse edge toward the projected nose tip.
        const dx = nose.sx - c.sx, dy = nose.sy - c.sy;
        const t = Math.atan2(dy / Math.max(1, ry), dx / Math.max(1, rx));
        const ex = c.sx + rx * Math.cos(t), ey = c.sy + ry * Math.sin(t);
        const ux = Math.cos(t), uy = Math.sin(t);
        const half = 4.5 * s;
        out += `<path d="M${f(ex - uy * half)} ${f(ey + ux * half)} L${f(nose.sx)} ${f(nose.sy)} L${f(ex + uy * half)} ${f(ey - ux * half)} Z" fill="rgba(148,163,184,0.96)"/>`;
        const eyeRad = Math.max(1.2, 2.2 * s);
        out += `<circle cx="${f(eyeL.sx)}" cy="${f(eyeL.sy)}" r="${eyeRad.toFixed(1)}" fill="rgba(15,23,42,${(0.85 * face).toFixed(2)})"/>`;
        out += `<circle cx="${f(eyeR.sx)}" cy="${f(eyeR.sy)}" r="${eyeRad.toFixed(1)}" fill="rgba(15,23,42,${(0.85 * face).toFixed(2)})"/>`;
        out += `<path d="M${f(mouth.sx - 4 * s)} ${f(mouth.sy)} Q${f(mouth.sx)} ${f(mouth.sy + 3 * s)} ${f(mouth.sx + 4 * s)} ${f(mouth.sy)}" fill="none" stroke="rgba(15,23,42,${(0.7 * face).toFixed(2)})" stroke-width="1.2"/>`;
      }
      return out;
    }

    function atmosLayoutSpeakerSpace() {
      const stage = document.getElementById("atmosSpeakerStage");
      const svg = document.getElementById("atmosSpeakerSvg");
      if (!stage || !svg) return;
      const w = stage.clientWidth, h = stage.clientHeight;
      if (w < 40 || h < 40) return; // tab hidden: the ResizeObserver re-runs on reveal
      const R = Math.max(70, Math.min(w * 0.33, h * 0.46));
      const cx = w / 2, cy = h * 0.52;
      svg.setAttribute("viewBox", `0 0 ${w} ${h}`);
      const proj = (x, y, z) => atmosProject3d(x, y, z, R, cx, cy);
      const poly = (pts) => pts.map((p, i) => `${i ? "L" : "M"}${p.sx.toFixed(1)} ${p.sy.toFixed(1)}`).join(" ");
      let g = atmosRoomSvg(proj);
      const ring = [];
      for (let i = 0; i <= 72; i++) { const a = i / 72 * Math.PI * 2; ring.push(proj(Math.cos(a) * 0.85, Math.sin(a) * 0.85, -0.55)); }
      g += `<path d="${poly(ring)}" fill="none" stroke="rgba(148,163,184,0.28)" stroke-width="1"/>`;
      const far = [], near = [];
      for (const id of ATMOS_SPEAKERS) {
        const p = atmosSpkPosition(id);
        const pos = atmosSpkScenePos(id);
        const floor = id === "LFE" ? proj(p.x, p.y, -0.55) : proj(p.x * 0.85, p.y * 0.85, -0.55);
        const spk = proj(pos.x, pos.y, pos.z);
        const op = (0.16 + 0.18 * Math.max(0, Math.min(1, spk.scale))).toFixed(2);
        g += `<line x1="${floor.sx.toFixed(1)}" y1="${floor.sy.toFixed(1)}" x2="${spk.sx.toFixed(1)}" y2="${spk.sy.toFixed(1)}" stroke="rgba(148,163,184,${op})" stroke-width="1"/>`;
        const cab = atmosSpeakerCabinet(proj, R, id, atmosChannelAudible(id) ? 1 : 0.4);
        (spk.depth > 0 ? near : far).push(cab);
      }
      // Depth order across the whole scene: cabinets behind the listener,
      // then the head/torso, then cabinets in front.
      g += far.join("");
      g += atmosHeadSvg(proj, R);
      g += near.join("");
      const front = proj(0, 1.0, -0.55);
      g += `<text x="${front.sx.toFixed(1)}" y="${front.sy.toFixed(1)}" text-anchor="middle" font-size="8" fill="rgba(148,163,184,0.7)" font-family="monospace">FRONT</text>`;
      svg.innerHTML = `<g id="atmosSceneLayer">${g}</g><g id="atmosObjectLayer"></g>`;
      atmosClearObjectEls(); // the layer node (and its pooled children) is gone
      atmosSceneProj = proj;
      atmosRenderObjects();
      // Markers: far ones first in z-order.
      const placed = Array.from(document.querySelectorAll("#atmosChannelRows .atmosSpk3d")).map((el) => {
        const p = atmosSpkScenePos(el.getAttribute("data-spk"));
        return { el, pr: proj(p.x, p.y, p.z) };
      }).sort((a, b) => b.pr.depth - a.pr.depth);
      const head = proj(0, 0, 0);
      const HEAD_CLEAR = 38; // px: head radius + control pill
      placed.forEach(({ el, pr }, i) => {
        const s = Math.max(0.78, Math.min(1.12, pr.scale));
        // Controls sit just below their cabinet, but never on the head: when
        // the cabinet projects behind the listener, push them radially out.
        let mx = pr.sx;
        let my = pr.sy + 10 + 12 * pr.scale;
        const dx = mx - head.sx, dy = my - head.sy;
        const len = Math.hypot(dx, dy);
        if (len < HEAD_CLEAR) {
          const ux = len > 4 ? dx / len : 0;
          const uy = len > 4 ? dy / len : 1;
          mx = head.sx + ux * HEAD_CLEAR;
          my = head.sy + uy * HEAD_CLEAR;
        }
        el.style.left = `${mx.toFixed(1)}px`;
        el.style.top = `${my.toFixed(1)}px`;
        el.style.zIndex = String(10 + i);
        el.style.transform = `translate(-50%, -50%) scale(${s.toFixed(3)})`;
        el.style.opacity = String(Math.max(0.62, Math.min(1, pr.scale)));
      });
    }

    function atmosWireSpeakerStage() {
      const stage = document.getElementById("atmosSpeakerStage");
      if (!stage || stage.dataset.wired) return;
      stage.dataset.wired = "1";
      stage.addEventListener("pointerdown", (e) => {
        if (e.target.closest("button, input")) return;
        atmosDrag3d = { x: e.clientX, y: e.clientY, yaw: atmosView3d.yaw, pitch: atmosView3d.pitch };
        try { stage.setPointerCapture(e.pointerId); } catch (_) {}
        stage.classList.add("cursor-grabbing");
      });
      // Grab-and-drag on the near side of the scene: the part facing the
      // camera follows the pointer.
      stage.addEventListener("pointermove", (e) => {
        if (!atmosDrag3d) return;
        atmosView3d.yaw = atmosDrag3d.yaw - (e.clientX - atmosDrag3d.x) * 0.01;
        atmosView3d.pitch = Math.max(-0.5, Math.min(0.9, atmosDrag3d.pitch + (e.clientY - atmosDrag3d.y) * 0.008));
        atmosLayoutSpeakerSpace();
      });
      const end = (e) => {
        if (!atmosDrag3d) return;
        atmosDrag3d = null;
        stage.classList.remove("cursor-grabbing");
        try { stage.releasePointerCapture(e.pointerId); } catch (_) {}
      };
      stage.addEventListener("pointerup", end);
      stage.addEventListener("pointercancel", end);
      stage.addEventListener("keydown", (e) => {
        const step = e.shiftKey ? 0.25 : 0.1;
        if (e.key === "ArrowLeft") atmosView3d.yaw += step;
        else if (e.key === "ArrowRight") atmosView3d.yaw -= step;
        else if (e.key === "ArrowUp") atmosView3d.pitch = Math.max(-0.5, atmosView3d.pitch - step);
        else if (e.key === "ArrowDown") atmosView3d.pitch = Math.min(0.9, atmosView3d.pitch + step);
        else return;
        e.preventDefault();
        e.stopPropagation();
        atmosLayoutSpeakerSpace();
      });
      document.getElementById("atmosResetViewBtn")?.addEventListener("click", () => {
        atmosView3d.yaw = -0.35;
        atmosView3d.pitch = 0.3;
        atmosLayoutSpeakerSpace();
      });
      if (typeof ResizeObserver === "function") new ResizeObserver(() => atmosLayoutSpeakerSpace()).observe(stage);
      else window.addEventListener("resize", atmosLayoutSpeakerSpace);
    }

    function atmosBuildChannelRows() {
      const host = document.getElementById("atmosChannelRows");
      if (!host) return;
      host.innerHTML = ATMOS_SPEAKERS.map((id) => `
        <div class="atmosSpk3d absolute flex flex-col items-center gap-0.5 will-change-transform" data-atmos-row="${id}" data-spk="${id}" style="left:50%;top:50%">
          <button type="button" class="atmosSpk3dLabel lg-pill px-1.5 py-0.5 text-[9px] font-mono leading-none" data-spk="${id}" title="Select ${id} for gain editing">${id}</button>
          <div class="flex items-center gap-0.5">
            <button type="button" class="atmosSoloBtn lg-btn px-1 py-0 text-[8px] leading-3 font-mono" data-spk="${id}" aria-pressed="false" title="Solo ${id}">S</button>
            <button type="button" class="atmosMuteBtn lg-btn px-1 py-0 text-[8px] leading-3 font-mono" data-spk="${id}" aria-pressed="false" title="Mute ${id}">M</button>
          </div>
        </div>`).join("");
      // Per-speaker level meters live in one column on the left of the stage,
      // each bar shorter than the hint sentence below.
      const levelPanel = document.getElementById("atmosLevelPanel");
      if (levelPanel) levelPanel.innerHTML = ATMOS_SPEAKERS.map((id) => `
        <div class="flex items-center gap-1" data-atmos-level-row="${id}">
          <span class="w-6 text-right font-mono text-[8px] leading-none text-slate-400">${id}</span>
          <div class="w-[72px] h-[3px] rounded-full bg-slate-500/25 overflow-hidden"><div data-atmos-meter="${id}" class="h-full rounded-full bg-gradient-to-r from-emerald-400 to-amber-300" style="width:0%"></div></div>
        </div>`).join("");
      atmosLevelEls = null; // meter rows were re-created: drop cached elements
      host.querySelectorAll(".atmosMuteBtn").forEach((btn) => {
        btn.addEventListener("click", () => {
          const ch = ensureAtmosState().channels[btn.getAttribute("data-spk")];
          ch.muted = !ch.muted;
          syncAtmosPanelFromState();
          atmosApplyParamsLive();
        });
      });
      host.querySelectorAll(".atmosSoloBtn").forEach((btn) => {
        btn.addEventListener("click", () => {
          const ch = ensureAtmosState().channels[btn.getAttribute("data-spk")];
          ch.solo = !ch.solo;
          syncAtmosPanelFromState();
          atmosApplyParamsLive();
        });
      });
      host.querySelectorAll(".atmosSpk3dLabel").forEach((btn) => {
        btn.addEventListener("click", () => {
          atmosSelectedSpk = btn.getAttribute("data-spk");
          syncAtmosPanelFromState();
        });
      });
      atmosWireSpeakerStage();
      atmosLayoutSpeakerSpace();
    }

    // Decoder policies are create-time options: changing one restarts the
    // decode session (like the layout select) while keeping the track.
    function atmosApplyDecoderSetting(patch) {
      const cfg = ensureAtmosState();
      Object.assign(cfg, patch);
      syncAtmosPanelFromState();
      const entry = atmosCurrentEntry();
      if (entry && atmosLoadedKey === entry.key) {
        const wasPlaying = atmosPlaying;
        if (wasPlaying) pauseAtmos();
        loadAtmosFile(entry.file, { autoplay: wasPlaying });
      } else {
        atmosSetMeta(`Layout: ${cfg.layout}`);
        atmosRenderDetails(entry);
        atmosRefreshTransport();
      }
    }

    // On-demand diagnostics from the bridge (requested at most 1/s while
    // playing; see the ring position handler).
    function atmosRenderDecoderStats(s) {
      const el = document.getElementById("atmosDecoderStats");
      if (!el) return;
      const none = (v) => v === 4294967295 || v == null;
      const ms = (v) => `${Number(v || 0).toFixed(2)} ms`;
      const rows = [
        ["Renderer", ["Stereo", "Binaural", "Speaker"][s.renderer] || "?"],
        ["Profile", s.profile || "--"],
        ["Downmix", none(s.downmixIndex) ? "--" : String(s.downmixIndex)],
        ["Objects", none(s.objects) ? "--" : String(s.objects)],
        ["Complexity", none(s.complexity) ? "--" : String(s.complexity)],
        ["Latency", `${s.latency || 0} spl`],
        ["Queued", `${(Number(s.queuedMs) || 0).toFixed(1)} ms`],
        ["AUs decoded", String(s.decodedAus || 0)],
        ["Decode µ/p95/max", `${ms(s.decodeMean)} / ${ms(s.decodeP95)} / ${ms(s.decodeMax)}`],
        ["Render µ/p95/max", `${ms(s.renderMean)} / ${ms(s.renderP95)} / ${ms(s.renderMax)}`],
        ["Total µ/p95/max", `${ms(s.totalMean)} / ${ms(s.totalP95)} / ${ms(s.totalMax)}`],
        ["Real-time factor", Number(s.realtimeFactor || 0).toFixed(1)]
      ];
      el.innerHTML = rows.map(([k, v]) =>
        `<div class="min-w-0"><dt class="text-slate-500 uppercase tracking-wider text-[9px]">${atmosEscapeHtml(k)}</dt><dd class="text-slate-200 truncate" title="${atmosEscapeHtml(v)}">${atmosEscapeHtml(v)}</dd></div>`
      ).join("");
    }

    function atmosRefreshHrirLine() {
      const el = document.getElementById("atmosHrirLine");
      if (!el) return;
      let txt;
      if (upmix71TestHrirs) txt = "test HRTFs";
      else {
        const sofa = ashState.loadedListenerSofa;
        if (!sofa) txt = "no listener loaded";
        else if (getUpmix71GridIfReady()) txt = sofa.name || sofa.loadedListenerKey || "ASH listener";
        else txt = `${sofa.name || sofa.loadedListenerKey || "ASH listener"} · grid preparing…`;
      }
      el.textContent = `Listener (BRIR & Calibration): ${txt}${atmosBrirSetData ? " · room BRIR set active" : ""}`;
    }

    function syncAtmosPanelFromState() {
      const cfg = ensureAtmosState();
      const setVal = (id, v) => { const el = document.getElementById(id); if (el && el.value !== String(v)) el.value = String(v); };
      const brirMetaEl = document.getElementById("atmosBrirMeta");
      if (brirMetaEl) {
        const m = cfg.brirSetMeta;
        const roomIdNow = atmosRoomId();
        brirMetaEl.textContent = m && atmosBrirSetIsStale()
          ? `Generated for ${m.spaceId || "?"} — current room is ${roomIdNow || "?"}; regenerate for the current room (HRIR preview until then).`
          : m && atmosBrirSetData
          ? `Room set: ${m.spaceId || "?"} × ${m.listenerName || "?"} · ${m.taps} taps @${(m.fs / 1000).toFixed(1)} kHz`
          : m ? "Saved room set not loaded yet (restores on play) — regenerate below."
          : "No room BRIR set yet (anechoic HRIR preview).";
      }
      const genBtn = document.getElementById("atmosGenerateBtn");
      if (genBtn && !genBtn.disabled) {
        const roomIdNow = atmosRoomId();
        genBtn.textContent = roomIdNow ? `Generate room BRIR set for ${roomIdNow}` : "Generate room BRIR set";
      }
      atmosRefreshHrirLine();
      setVal("atmosLayoutSelect", cfg.layout);
      setVal("atmosPreampInput", cfg.preampDb);
      setVal("atmosDialnormSelect", cfg.dialnormMode);
      setVal("atmosDrcSelect", cfg.drcMode);
      setVal("atmosDrcBoostInput", cfg.drcBoost);
      setVal("atmosDrcCutInput", cfg.drcCut);
      setVal("atmosValidationSelect", cfg.validationProfile);
      setVal("atmosOamdTrimSelect", cfg.oamdTrim);
      document.getElementById("atmosDrcCustomRow")?.classList.toggle("hidden", cfg.drcMode !== "custom");
      setVal("atmosVolumeRange", cfg.volumeDb);
      const volEl = document.getElementById("atmosVolumeVal");
      if (volEl) volEl.textContent = `${Number(cfg.volumeDb).toFixed(1)} dB`;
      document.getElementById("atmosClearSoloBtn")?.classList.toggle("hidden", !atmosAnySolo());
      const objBtn = document.getElementById("atmosObjectsBtn");
      if (objBtn) {
        objBtn.setAttribute("aria-pressed", cfg.showObjects ? "true" : "false");
        objBtn.classList.toggle("lg-btn-sky", cfg.showObjects);
      }
      const selSpk = document.getElementById("atmosSelSpk");
      if (selSpk) selSpk.textContent = atmosSelectedSpk;
      const selGain = document.getElementById("atmosSelGain");
      if (selGain && document.activeElement !== selGain) selGain.value = String(cfg.channels[atmosSelectedSpk].gainDb);
      const activeSlots = new Set(ATMOS_LAYOUTS[cfg.layout].channels.map((c) => ATMOS_SLOT_OF[c]));
      ATMOS_SPEAKERS.forEach((id, s) => {
        const ch = cfg.channels[id];
        const label = document.querySelector(`.atmosSpk3dLabel[data-spk="${id}"]`);
        if (label) {
          label.classList.toggle("ring-2", id === atmosSelectedSpk);
          label.classList.toggle("ring-sky-400/70", id === atmosSelectedSpk);
        }
        const mute = document.querySelector(`.atmosMuteBtn[data-spk="${id}"]`);
        if (mute) {
          mute.setAttribute("aria-pressed", ch.muted ? "true" : "false");
          mute.classList.toggle("lg-btn-rose", !!ch.muted);
        }
        const solo = document.querySelector(`.atmosSoloBtn[data-spk="${id}"]`);
        if (solo) {
          solo.setAttribute("aria-pressed", ch.solo ? "true" : "false");
          solo.classList.toggle("lg-btn-sky", !!ch.solo);
        }
        const row = document.querySelector(`[data-atmos-row="${id}"]`);
        if (row) {
          const inLayout = activeSlots.has(s);
          row.classList.toggle("opacity-25", !inLayout);
          row.classList.toggle("opacity-40", inLayout && !atmosChannelAudible(id));
        }
        const lvl = document.querySelector(`[data-atmos-level-row="${id}"]`);
        if (lvl) lvl.classList.toggle("opacity-30", !activeSlots.has(s));
      });
    }

    // ------------------------------------------------------------------
    // Now-playing card, technical details and playlist rows
    // ------------------------------------------------------------------
    function atmosInitials(entry) {
      const words = String(atmosEntryLabel(entry)).replace(/[^\p{L}\p{N}\s]/gu, " ").trim().split(/\s+/).filter(Boolean);
      if (!words.length) return "♪";
      return (words[0][0] + (words[1] ? words[1][0] : "")).toUpperCase();
    }

    function atmosRenderNowPlaying(entry) {
      const titleEl = document.getElementById("atmosNowTitle");
      const artistEl = document.getElementById("atmosNowArtist");
      const albumEl = document.getElementById("atmosNowAlbum");
      const img = document.getElementById("atmosAlbumArt");
      const fallback = document.getElementById("atmosAlbumArtFallback");
      if (titleEl) titleEl.textContent = entry ? atmosEntryLabel(entry) : "No track loaded";
      if (artistEl) artistEl.textContent = entry ? (entry.artist || "Unknown artist") : "Import one or more Atmos tracks to begin";
      if (albumEl) albumEl.textContent = entry ? [entry.album, entry.genre, entry.year].filter(Boolean).join(" · ") : "";
      if (img && fallback) {
        if (entry?.artUrl) {
          if (img.getAttribute("src") !== entry.artUrl) img.src = entry.artUrl;
          img.classList.remove("hidden");
          fallback.classList.add("hidden");
        } else {
          img.classList.add("hidden");
          img.removeAttribute("src");
          fallback.classList.remove("hidden");
          fallback.textContent = entry ? atmosInitials(entry) : "♪";
        }
      }
      atmosRenderChips(entry);
      atmosRenderDetails(entry);
    }

    function atmosChip(text, cls = "") {
      return `<span class="lg-pill px-2 py-1 text-[10px] font-mono ${cls}">${atmosEscapeHtml(text)}</span>`;
    }

    function atmosRenderChips(entry) {
      const el = document.getElementById("atmosNowChips");
      if (!el) return;
      if (!entry) { el.innerHTML = ""; return; }
      const isJoc = entry.objects > 0;
      const codec = entry.codec ? `${entry.codec}${isJoc ? " JOC" : ""}` : "";
      const layout = entry.channelLayout || atmosLayoutLabel(entry.channels);
      const chips = [
        entry.container || (entry.name.includes(".") ? entry.name.split(".").pop().toUpperCase() : ""),
        codec,
        entry.bitrate ? atmosFmtBitrate(entry.bitrate) : "",
        entry.sampleRate ? atmosFmtRate(entry.sampleRate) : "",
        layout
      ].filter(Boolean);
      el.innerHTML = chips.map((c, i) => atmosChip(c, i === 1 && isJoc ? "bg-cyan-400/18 text-cyan-200 border-cyan-300/40" : "")).join("");
    }

    function atmosRenderDetails(entry) {
      const el = document.getElementById("atmosTrackDetails");
      if (!el) return;
      const rows = [];
      const push = (k, v) => { if (v !== "" && v != null && v !== "--") rows.push([k, String(v)]); };
      if (entry) {
        const isJoc = entry.objects > 0;
        push("Container", entry.container);
        push("Codec", entry.codec ? `${entry.codec}${isJoc ? " JOC" : ""}` : "");
        push("Bitrate", entry.bitrate ? atmosFmtBitrate(entry.bitrate) : "");
        if (entry.nominalBitrate && entry.bitrate && Math.abs(entry.nominalBitrate - entry.bitrate) > 1000) push("Nominal", atmosFmtBitrate(entry.nominalBitrate));
        push("Rate", entry.sampleRate ? atmosFmtRate(entry.sampleRate) : "");
        push("Channels", entry.channels ? `${entry.channels}${entry.channelLayout ? ` (${entry.channelLayout})` : ""}` : "");
        push("Duration", entry.durationSec != null ? atmosFmtTime(entry.durationSec) : "");
        push("Size", atmosFmtBytes(entry.sizeBytes));
        push("JOC objects", entry.objects ? String(entry.objects) : "");
        push("Complexity", entry.complexity ? String(entry.complexity) : "");
        push("Latency", entry.decoderLatency ? `${entry.decoderLatency} spl` : "");
        push("Layout", ensureAtmosState().layout);
        if (entry.probeError) push("Probe", entry.probeError);
      }
      el.innerHTML = rows.length
        ? rows.map(([k, v]) => `<div class="min-w-0"><dt class="text-slate-500 uppercase tracking-wider text-[9px]">${atmosEscapeHtml(k)}</dt><dd class="text-slate-200 truncate" title="${atmosEscapeHtml(v)}">${atmosEscapeHtml(v)}</dd></div>`).join("")
        : `<div class="text-slate-500">No track loaded.</div>`;
    }

    function atmosRenderPlaylist() {
      const sel = document.getElementById("atmosPlaylistSelect");
      if (sel) {
        sel.innerHTML = atmosPlaylists.map((p) => `<option value="${p.id}">${atmosEscapeHtml(p.name)} (${p.trackKeys.length})</option>`).join("");
        sel.value = String(atmosActivePlaylistId);
      }
      const pl = atmosActivePlaylist();
      const metaEl = document.getElementById("atmosPlaylistMeta");
      if (metaEl) {
        const dur = atmosPlaylistDuration(pl);
        metaEl.textContent = `${pl.trackKeys.length} track${pl.trackKeys.length === 1 ? "" : "s"}${dur ? ` · ${atmosFmtTime(dur)}` : ""} · ${pl.name}`;
      }
      const ol = document.getElementById("atmosPlaylistTracks");
      if (!ol) return;
      ol.innerHTML = pl.trackKeys.map((key, i) => {
        const e = atmosTrackPool.get(key);
        if (!e) return "";
        const isCur = key === atmosCurrentKey;
        const art = e.artUrl
          ? `<img src="${e.artUrl}" alt="" class="w-10 h-10 rounded-lg object-cover shrink-0" />`
          : `<span class="w-10 h-10 rounded-lg bg-white/5 border border-white/10 flex items-center justify-center text-xs text-slate-400 shrink-0">♪</span>`;
        return `<li class="atmosTrackRow group flex items-center gap-2.5 rounded-lg px-2 py-2 border ${isCur ? "border-sky-400/40 bg-sky-400/10" : "border-transparent hover:border-white/10 hover:bg-white/5"} cursor-pointer" data-idx="${i}" role="button" tabindex="0" aria-current="${isCur ? "true" : "false"}">
          <span class="w-4 flex items-center justify-center font-mono text-[11px] ${isCur ? "text-sky-300" : "text-slate-400"}">${isCur && atmosPlaying ? `<svg class="w-2.5 h-2.5" viewBox="0 0 24 24" fill="currentColor"><path d="M8 5v14l11-7z"/></svg>` : i + 1}</span>
          ${art}
          <div class="min-w-0 flex-1">
            <div class="text-xs ${isCur ? "text-sky-100" : "text-slate-100"} truncate">${atmosEscapeHtml(atmosEntryLabel(e))}</div>
            <div class="text-[11px] text-slate-400 truncate">${atmosEscapeHtml(e.artist || "Unknown artist")}${e.album ? ` · ${atmosEscapeHtml(e.album)}` : ""}</div>
          </div>
          <span class="font-mono text-[11px] text-slate-400 shrink-0">${e.durationSec != null ? atmosFmtTime(e.durationSec) : "--:--"}</span>
          <button type="button" class="atmosPlaylistRemoveBtn lg-btn px-1.5 py-0.5 text-[10px] font-mono opacity-50 hover:opacity-100" data-key="${atmosEscapeHtml(key)}" title="Remove from playlist">×</button>
        </li>`;
      }).join("");
      ol.querySelectorAll(".atmosTrackRow").forEach((row) => {
        const idx = Number(row.getAttribute("data-idx"));
        row.addEventListener("click", () => atmosSelectTrack(idx, true));
        row.addEventListener("keydown", (ev) => {
          if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); atmosSelectTrack(idx, true); }
        });
      });
      ol.querySelectorAll(".atmosPlaylistRemoveBtn").forEach((btn) => {
        btn.addEventListener("click", (ev) => {
          ev.stopPropagation();
          atmosRemoveTrack(btn.getAttribute("data-key"));
        });
      });
    }

    function atmosInitPanel() {
      const panel = document.getElementById("atmosSection");
      if (!panel) return;
      ensureAtmosState();
      atmosPopulateRoomSelect();
      atmosBuildChannelRows();
      syncAtmosRoomFromAsh();
      atmosRenderPlaylist();
      atmosRenderNowPlaying(null);
      atmosRefreshTransport();

      const fileInput = document.getElementById("atmosFileInput");
      fileInput?.addEventListener("change", (e) => {
        atmosImportFiles(e.target.files);
        e.target.value = "";
      });
      panel.addEventListener("dragover", (e) => { e.preventDefault(); panel.classList.add("ring-2", "ring-sky-400/50"); });
      panel.addEventListener("dragleave", () => panel.classList.remove("ring-2", "ring-sky-400/50"));
      panel.addEventListener("drop", (e) => {
        e.preventDefault();
        panel.classList.remove("ring-2", "ring-sky-400/50");
        atmosImportFiles(e.dataTransfer?.files);
      });

      document.getElementById("atmosPlaylistSelect")?.addEventListener("change", (e) => atmosSwitchPlaylist(Number(e.target.value)));
      document.getElementById("atmosPlaylistNewBtn")?.addEventListener("click", atmosNewPlaylist);
      document.getElementById("atmosPlaylistRenameBtn")?.addEventListener("click", atmosRenamePlaylist);
      document.getElementById("atmosPlaylistDeleteBtn")?.addEventListener("click", atmosDeletePlaylist);
      document.getElementById("atmosPlaylistClearBtn")?.addEventListener("click", atmosClearPlaylist);

      document.getElementById("atmosPlayPauseBtn")?.addEventListener("click", () => atmosTogglePlay());
      document.getElementById("atmosStopBtn")?.addEventListener("click", () => stopAtmos());
      document.getElementById("atmosPrevBtn")?.addEventListener("click", () => atmosStepTrack(-1));
      document.getElementById("atmosNextBtn")?.addEventListener("click", () => atmosStepTrack(1));
      document.getElementById("atmosRepeatBtn")?.addEventListener("click", () => {
        const cfg = ensureAtmosState();
        cfg.repeat = cfg.repeat === "off" ? "all" : cfg.repeat === "all" ? "one" : "off";
        atmosRefreshTransport();
        atmosRenderPlaylist();
      });
      document.getElementById("atmosShuffleBtn")?.addEventListener("click", () => {
        const cfg = ensureAtmosState();
        cfg.shuffle = !cfg.shuffle;
        atmosRefreshTransport();
      });

      const layoutSel = document.getElementById("atmosLayoutSelect");
      layoutSel?.addEventListener("change", () => {
        const v = layoutSel.value;
        if (!ATMOS_LAYOUTS[v]) return;
        atmosApplyDecoderSetting({ layout: v });
      });
      document.getElementById("atmosDialnormSelect")?.addEventListener("change", (e) => {
        atmosApplyDecoderSetting({ dialnormMode: Number(e.target.value) ? 1 : 0 });
      });
      document.getElementById("atmosDrcSelect")?.addEventListener("change", (e) => {
        const v = e.target.value;
        atmosApplyDecoderSetting({ drcMode: ["off", "line", "rf", "custom"].includes(v) ? v : "line" });
      });
      document.getElementById("atmosDrcBoostInput")?.addEventListener("change", (e) => {
        const v = parseFloat(e.target.value);
        atmosApplyDecoderSetting({ drcBoost: isFinite(v) ? Math.max(0, Math.min(100, v)) : 100 });
      });
      document.getElementById("atmosDrcCutInput")?.addEventListener("change", (e) => {
        const v = parseFloat(e.target.value);
        atmosApplyDecoderSetting({ drcCut: isFinite(v) ? Math.max(0, Math.min(100, v)) : 100 });
      });
      document.getElementById("atmosValidationSelect")?.addEventListener("change", (e) => {
        const v = e.target.value;
        atmosApplyDecoderSetting({ validationProfile: ["auto", "etsi", "vendor"].includes(v) ? v : "auto" });
      });
      document.getElementById("atmosOamdTrimSelect")?.addEventListener("change", (e) => {
        const v = parseInt(e.target.value, 10);
        atmosApplyDecoderSetting({ oamdTrim: isFinite(v) ? Math.max(0, Math.min(8, v)) : 0 });
      });

      const preamp = document.getElementById("atmosPreampInput");
      preamp?.addEventListener("change", () => {
        const v = parseFloat(preamp.value);
        ensureAtmosState().preampDb = isFinite(v) ? Math.max(-60, Math.min(20, v)) : 0;
        syncAtmosPanelFromState();
        atmosApplyParamsLive();
      });

      const vol = document.getElementById("atmosVolumeRange");
      vol?.addEventListener("input", () => {
        const v = parseFloat(vol.value);
        ensureAtmosState().volumeDb = isFinite(v) ? v : 0;
        const volEl = document.getElementById("atmosVolumeVal");
        if (volEl) volEl.textContent = `${ensureAtmosState().volumeDb.toFixed(1)} dB`;
        if (atmosGainNode && atmosCtx) {
          atmosGainNode.gain.setTargetAtTime(atmosDb2Lin(ensureAtmosState().volumeDb), atmosCtx.currentTime, 0.03);
        }
      });

      const seek = document.getElementById("atmosSeekRange");
      // Skim: preview the target time while dragging, commit on release.
      seek?.addEventListener("input", () => {
        atmosSeekPreviewSec = parseFloat(seek.value) || 0;
        atmosRefreshTransport();
      });
      seek?.addEventListener("change", () => {
        const v = parseFloat(seek.value);
        atmosSeekPreviewSec = null;
        if (isFinite(v) && atmosLoaded) seekAtmos(v);
        else atmosRefreshTransport();
      });

      document.getElementById("atmosSelGain")?.addEventListener("change", (e) => {
        const v = parseFloat(e.target.value);
        ensureAtmosState().channels[atmosSelectedSpk].gainDb = isFinite(v) ? Math.max(-40, Math.min(20, v)) : 0;
        syncAtmosPanelFromState();
        atmosApplyParamsLive();
      });
      document.getElementById("atmosObjectsBtn")?.addEventListener("click", (e) => {
        const cfg = ensureAtmosState();
        cfg.showObjects = !cfg.showObjects;
        e.currentTarget.setAttribute("aria-pressed", cfg.showObjects ? "true" : "false");
        e.currentTarget.classList.toggle("lg-btn-sky", cfg.showObjects);
        if (cfg.showObjects) {
          atmosRenderObjects();
        } else {
          // Hide only; the queued records stay so toggling back is instant.
          const layer = document.getElementById("atmosObjectLayer");
          if (layer) layer.innerHTML = "";
          atmosClearObjectEls();
          e.currentTarget.textContent = "Objects";
          atmosObjectCountShown = -1;
        }
      });
      document.getElementById("atmosMuteAllBtn")?.addEventListener("click", () => {
        const cfg = ensureAtmosState();
        for (const id of ATMOS_SPEAKERS) cfg.channels[id].muted = true;
        syncAtmosPanelFromState();
        atmosApplyParamsLive();
      });
      document.getElementById("atmosUnmuteAllBtn")?.addEventListener("click", () => {
        const cfg = ensureAtmosState();
        for (const id of ATMOS_SPEAKERS) cfg.channels[id].muted = false;
        syncAtmosPanelFromState();
        atmosApplyParamsLive();
      });
      document.getElementById("atmosClearSoloBtn")?.addEventListener("click", () => {
        const cfg = ensureAtmosState();
        for (const id of ATMOS_SPEAKERS) cfg.channels[id].solo = false;
        syncAtmosPanelFromState();
        atmosApplyParamsLive();
      });

      const roomSel = document.getElementById("atmosRoomSelect");
      roomSel?.addEventListener("change", () => {
        atmosSetCanonicalRoom(roomSel.value).catch(() => syncAtmosRoomFromAsh());
      });
      roomSel?.addEventListener("pointerdown", () => {
        if (typeof ashState !== "undefined" && !ashState.catalogLoaded && !ashState.catalogLoading && typeof fetchAshCatalog === "function") {
          fetchAshCatalog(false).then(() => syncAtmosRoomFromAsh()).catch(() => {});
        }
      });
      // Canonical side: any BRIR & Calibration room/category change (direct
      // user picks, catalog repopulate, persisted-settings restore) mirrors
      // here. populateAshSpaceSelect also calls syncAtmosRoomFromAsh().
      document.getElementById("ashSpaceSelect")?.addEventListener("change", () => syncAtmosRoomFromAsh());
      document.getElementById("ashSpaceCategorySelect")?.addEventListener("change", () => syncAtmosRoomFromAsh());

      document.getElementById("atmosGenerateBtn")?.addEventListener("click", async (e) => {
        const btn = e.currentTarget;
        btn.disabled = true;
        const genWrap = document.getElementById("atmosGenProgressWrap");
        const genBar = document.getElementById("atmosGenProgressBar");
        const genPct = document.getElementById("atmosGenProgressPct");
        const genLabel = document.getElementById("atmosGenProgressLabel");
        genWrap?.classList.remove("hidden");
        // Synth stages map to 0-92%; the capture tail fills the rest.
        const setProgress = (frac, label) => {
          const overall = Math.round(Math.max(0, Math.min(1, frac || 0)) * 92);
          if (genBar) genBar.style.width = `${overall}%`;
          if (genPct) genPct.textContent = `${overall}%`;
          if (genLabel && label) genLabel.textContent = label;
        };
        setProgress(0, "Starting…");
        const wasPlayingAtStart = atmosPlaying;
        try {
          atmosSetStatus("Generating 12-speaker room BRIR set…");
          await generateAtmosBrirSet((frac, label) => {
            setProgress(frac, label);
            if (label) atmosSetStatus(label);
          });
          if (genBar) genBar.style.width = "100%";
          if (genPct) genPct.textContent = "100%";
          // Swap the live stage onto the new set now (the old stage kept
          // playing during synthesis). Without this the ring feeds a
          // disposed stage and playback goes silent while still "playing".
          const stage = await atmosQueueStageRebuild({ force: true });
          syncAtmosPanelFromState();
          if (stage) {
            atmosSetStatus("Atmos room BRIR set ready.");
            if (typeof showToast === "function") showToast("Atmos room BRIR set ready.", "success");
          } else if (wasPlayingAtStart || atmosPlaying) {
            atmosSetStatus("Atmos BRIR set generated, but the stage rebuild failed — playback paused. Press Play to retry.");
          } else {
            atmosSetStatus("Atmos BRIR set generated. Press Play to use it.");
          }
        } catch (err) {
          console.warn("atmos BRIR generation failed:", err);
          if (typeof showToast === "function") showToast(`Atmos BRIR generation failed: ${err.message || err}`, "error");
        } finally {
          genWrap?.classList.add("hidden");
          if (genBar) genBar.style.width = "0%";
          btn.disabled = false;
          syncAtmosPanelFromState();
        }
      });

      atmosInitMediaSession();
      document.addEventListener("keydown", atmosOnKeydown);
    }

    // ------------------------------------------------------------------
    // Media Session + keyboard shortcuts
    // ------------------------------------------------------------------
    function atmosInitMediaSession() {
      if (!("mediaSession" in navigator)) return;
      const ms = navigator.mediaSession;
      const set = (action, fn) => { try { ms.setActionHandler(action, fn); } catch (_) {} };
      set("play", () => atmosTogglePlay());
      set("pause", () => pauseAtmos());
      set("stop", () => stopAtmos());
      set("previoustrack", () => atmosStepTrack(-1));
      set("nexttrack", () => atmosStepTrack(1));
      set("seekbackward", () => atmosSeekBy(-5));
      set("seekforward", () => atmosSeekBy(5));
      set("seekto", (d) => { if (d && d.seekTime != null) seekAtmos(d.seekTime); });
    }

    function atmosTabActive() {
      return document.querySelector('[data-ui-tab-btn="atmos"]')?.getAttribute("aria-selected") === "true";
    }

    function atmosNudgeVolume(delta) {
      const cfg = ensureAtmosState();
      cfg.volumeDb = Math.max(-60, Math.min(6, (Number(cfg.volumeDb) || 0) + delta));
      syncAtmosPanelFromState();
      if (atmosGainNode && atmosCtx) atmosGainNode.gain.setTargetAtTime(atmosDb2Lin(cfg.volumeDb), atmosCtx.currentTime, 0.03);
    }

    function atmosOnKeydown(e) {
      if (!atmosTabActive()) return;
      const t = e.target;
      if (t && (t.closest?.("input, select, textarea, button, [contenteditable='true']"))) return;
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      switch (e.key) {
        case " ": e.preventDefault(); atmosTogglePlay(); break;
        case "ArrowLeft": e.preventDefault(); atmosSeekBy(e.shiftKey ? -30 : -5); break;
        case "ArrowRight": e.preventDefault(); atmosSeekBy(e.shiftKey ? 30 : 5); break;
        case "ArrowUp": e.preventDefault(); atmosNudgeVolume(2); break;
        case "ArrowDown": e.preventDefault(); atmosNudgeVolume(-2); break;
        case "n": case "N": atmosStepTrack(1); break;
        case "p": case "P": atmosStepTrack(-1); break;
        case "r": case "R": document.getElementById("atmosRepeatBtn")?.click(); break;
        case "s": case "S": document.getElementById("atmosShuffleBtn")?.click(); break;
        default: break;
      }
    }

    // Boot restore of a previously generated Atmos room set (the undo-history
    // restore that brings brirSetMeta back is async; atmosEnsureIrSet retries).
    if (state.atmos?.brirSetMeta) {
      restoreAtmosBrirSet().then((ok) => { if (ok) syncAtmosRoomFromAsh(); }).catch(() => {});
    }

    atmosInitPanel();
    // Boot restore of the saved playlist library (IndexedDB): playlists,
    // track metadata and the track blobs themselves.
    restoreAtmosLibrary().catch(() => {});

    window.__atmosPlayer = {
      loadFile: async (file, opts = {}) => {
        const key = atmosFingerprint(file);
        if (!atmosTrackPool.get(key)) await atmosImportFiles([file]);
        const idx = atmosPlaylistIndex(key);
        if (idx >= 0) atmosSelectTrack(idx, !!opts.autoplay);
      },
      importFiles: (files) => atmosImportFiles(files),
      probe: (file) => atmosProbeFile(file),
      play: () => playAtmos(),
      pause: () => pauseAtmos(),
      stop: () => stopAtmos(),
      seek: (sec) => seekAtmos(sec),
      toggle: () => atmosTogglePlay(),
      next: () => atmosStepTrack(1),
      prev: () => atmosStepTrack(-1),
      playlists: () => atmosPlaylists.map((p) => ({ id: p.id, name: p.name, tracks: p.trackKeys.slice() })),
      activePlaylist: () => atmosActivePlaylist().id,
      selectPlaylist: (id) => atmosSwitchPlaylist(id),
      selectTrack: (idx, autoplay) => atmosSelectTrack(idx, autoplay),
      room: () => atmosRoomId(),
      syncRoom: () => syncAtmosRoomFromAsh(),
      layouts: ATMOS_LAYOUTS,
      speakers: ATMOS_SPEAKERS,
      demuxMp4: (buf) => atmosDemuxMp4(buf),
      setTestBrirSet(floats, fs) {
        setAtmosBrirSetData(floats, fs || 48000);
        disposeAtmosStage();
      },
      state: () => ({
        epoch: atmosEpoch, loaded: atmosLoaded, playing: atmosPlaying,
        streamRate: atmosStreamRate, durationSec: atmosDurationSec,
        forwarded: atmosForwarded, consumed: atmosConsumed,
        buffered: atmosForwarded - atmosRingConsumed, demandCredit: atmosDemandCredit,
        currentKey: atmosCurrentKey, loadedKey: atmosLoadedKey,
        repeat: ensureAtmosState().repeat, shuffle: ensureAtmosState().shuffle,
        objects: atmosObjectQueue.size,
        objectRecords: [...atmosObjectQueue.values()].reduce((s, l) => s + l.length, 0),
        showObjects: ensureAtmosState().showObjects,
        activePlaylist: atmosActivePlaylistId,
        playlistCount: atmosPlaylists.length,
        stageBackend: atmosStage ? atmosStage.backend : null,
        stageConnected: atmosStageConnected,
        workerAlive: !!atmosWorker,
        underruns: atmosUnderruns,
        stageFromRoom: atmosStage ? !!atmosStage.fromRoom : null,
        stageTaps: atmosStage ? atmosStage.taps : null,
        autoPreampDb: atmosAutoPreampDb,
        layout: ensureAtmosState().layout
      })
    };
