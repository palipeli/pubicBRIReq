    /**
     * ============================================================================
     * 11. EXPORT HANDLERS (.EFFETUNE_PRESET, EQUALIZER APO .TXT, PNG, CSV)
     * ============================================================================
     */
    function triggerDownload(blob, filename) {
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = filename;
      document.body.appendChild(a);
      a.click();
      a.remove();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    }

    document.getElementById("exportPresetJsonBtn").addEventListener("click", () => {
      // Rust exporter only (app-core, oracle-gated); JS body deleted.
      const rustExp = (typeof appPresetExport === "function") ? appPresetExport(state.preset, Date.now()) : null;
      if (!rustExp) { showToast("app-core unavailable — preset export failed.", "error"); return; }
      triggerDownload(
        new Blob([JSON.stringify(rustExp.preset, null, 2)], { type: "application/json" }),
        rustExp.filename
      );
      const irNote = rustExp.wetLevels?.length ? ` (IR Reverb Wet: ${rustExp.wetLevels.join(", ")})` : "";
      showToast(`Exported .effetune_preset JSON file${irNote}.`, "success");
    });

    document.getElementById("exportApoTxtBtn").addEventListener("click", () => {
      const rustApo = (typeof appApoExport === "function") ? appApoExport(state.preset, state.apoOverlay) : null;
      if (rustApo === null) { showToast("app-core unavailable — APO export failed.", "error"); return; }
      triggerDownload(new Blob([rustApo], { type: "text/plain" }), "EqualizerAPO_Export.txt");
      showToast("Exported Equalizer APO .txt configuration.", "success");
    });

    document.getElementById("exportPngBtn").addEventListener("click", () => {
      flushBrirAnalysis();
      const graph = document.getElementById("frCanvas");
      const spectrum = document.getElementById("spectrumCanvas");
      const canvas = document.createElement("canvas");
      canvas.width = graph.width; canvas.height = graph.height;
      const ctx = canvas.getContext("2d");
      ctx.drawImage(graph, 0, 0);
      if (spectrum.width) ctx.drawImage(spectrum, 0, 0, graph.width, graph.height);
      canvas.toBlob((blob) => {
        if (blob) {
          triggerDownload(blob, "MyBRIR_Frequency_Response.png");
          showToast("Exported graph PNG.", "success");
        }
      });
    });

    document.getElementById("exportCsvBtn").addEventListener("click", () => {
      flushBrirAnalysis();
      const rustCsv = (typeof appCsvExport === "function") ? appCsvExport() : null;
      if (rustCsv === null) { showToast("app-core unavailable — CSV export failed.", "error"); return; }
      triggerDownload(new Blob([rustCsv], { type: "text/csv" }), "MyBRIR_Calculated_FR.csv");
      showToast("Exported 1024-point frequency response CSV.", "success");
    });

    window.addEventListener("load", async () => {
      // Boot gate: retain ash-core + app-core instances before the first
      // recalculateAll so it runs WASM kernels instead of JS bootstrap.
      try { if (typeof initAshMainCore === "function") await initAshMainCore(); } catch (_) {}
      try { if (typeof initAppCore === "function") await initAppCore(); } catch (_) {}
      try { if (typeof refreshAshCuratedCatalog === "function") await refreshAshCuratedCatalog(); } catch (_) {}
      syncSlotCardVisuals();
      renderUtilityPipelineList();
      renderPeqWorkbench();
      recalculateAll();
    });

