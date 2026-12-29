//! The four file slots (headphone response, preset, BRIR, Equalizer APO overlay):
//! file inputs, drop zones, the paste dialog and their labels.

use std::cell::Cell;

use app_core::parsers;

use super::{ash_synth, brir, calc, persist, pipeline, state::{no_apo, points_js, unity_baseline}};
use crate::{args, arr, js::*, obj};

const OFF: &str = "w-2 h-2 rounded-full bg-slate-600 shrink-0";

/// Files dropped on the element.
pub fn drop_zone(name: &str, on_files: impl Fn(J) + 'static) {
    let zone = id(name);
    let mark = |zone: &J, on: bool| zone.class("lg-drop-active", on);
    let el = zone.clone();
    zone.on("dragover", move |e| {
        e.call("preventDefault", &[]);
        mark(&el, true);
    });
    let el = zone.clone();
    zone.on("dragleave", move |_| mark(&el, false));
    let el = zone.clone();
    zone.on("drop", move |e| {
        e.call("preventDefault", &[]);
        mark(&el, false);
        let files = e.at("dataTransfer.files");
        if files.len() > 0 {
            on_files(files.iter().collect());
        }
    });
}

/// A file input that can take the same file again.
pub fn file_input(name: &str, on_files: impl Fn(J) + 'static) {
    id(name).on("change", move |e| {
        let input = e.get("target");
        let files: J = input.get("files").iter().collect();
        input.set("value", "");
        if files.len() > 0 {
            on_files(files);
        }
    });
}

pub fn sync_room_slot() {
    let room = win().at("ashState.loadedRoomIr");
    let loaded = super::ash_data::own_room().is_some();
    id("roomSlotDot").set("className", if loaded { "w-2 h-2 rounded-full bg-sky-400 shrink-0" } else { OFF });
    id("unloadRoomBtn").class("hidden", !loaded);
    text_of("roomSlotLabel", &if loaded { room.str("name") } else { "None loaded".into() });
}

pub fn sync_slots() {
    sync_room_slot();
    let s = state();
    let slot = |name: &str, unload: &str, label: Option<String>, dot: &str| {
        id(&format!("{name}SlotDot")).set("className", if label.is_some() { format!("w-2 h-2 rounded-full {dot} shrink-0") } else { OFF.into() });
        id(unload).class("hidden", label.is_none());
        text_of(&format!("{name}SlotLabel"), &label.unwrap_or("None loaded".into()));
    };
    slot("iem", "unloadIemBtn", s.bool("iemLoaded").then(|| s.str("iemLabel")), "bg-emerald-400");
    let preset = s.get("preset");
    slot("preset", "unloadPresetBtn", preset.truthy().then(|| {
        let name = preset.get("name").or(s.get("presetFileName")).text();
        format!("{name} ({} stages)", preset.get("pipeline").len())
    }), "bg-purple-400");
    slot("brir", "unloadBrirBtn", s.bool("brirLoaded").then(|| {
        format!("{} ({} smp @ {} Hz)", s.str("brirFileName"), brir::locale(s.f64("brirLengthSamples")), s.f64("sampleRate"))
    }), "fold-dot-pink");
    let apo = s.get("apoOverlay");
    slot("apo", "unloadApoBtn", calc::has_apo().then(|| {
        format!("{} ({} filters)", apo.get("fileName").or("APO Overlay".into()).text(), apo.get("filters").len())
    }), "bg-amber-400");
    text_of("sampleRateBadge", &format!("fs = {} Hz", brir::locale(s.f64("sampleRate"))));
}

/// Lists, workbench and graph after a change of the preset.
pub fn refresh_all() {
    sync_slots();
    pipeline::render();
    win().call("renderPeqWorkbench", &[]);
    calc::recalculate(false);
}

async fn text_of_file(file: &J) -> R<String> {
    Ok(file.ask("text", &[]).await?.text())
}

pub fn parse_iem(text: &str, channel: &str, label: &str) -> R<()> {
    let side = match channel { "L" => 1, "R" => 2, _ => 0 };
    let parsed = parsers::parse_iem(text, side).map_err(|_| error("Could not find at least 2 valid (Frequency, dB) data rows."))?;
    let s = state();
    for (key, points) in [("iemPointsL", &parsed["left"]), ("iemPointsR", &parsed["right"])] {
        if let Some(points) = points.as_array() {
            let points: Vec<(f64, f64)> = points.iter().filter_map(|p| Some((p[0].as_f64()?, p[1].as_f64()?))).collect();
            s.set(key, points_js(&points));
        }
    }
    s.set("iemLoaded", true);
    s.set("iemLabel", label);
    sync_slots();
    calc::recalculate(false);
    Ok(())
}

pub fn parse_apo(text: &str, name: &str) {
    let parsed = from_value(&parsers::parse_apo(text));
    let stamp = js_sys::Date::now();
    let filters = parsed.get("filters");
    for (i, f) in filters.iter().enumerate() {
        f.set("id", format!("apo_{stamp}_{i}"));
    }
    state().set("apoOverlay", obj! { "enabled" => true, "preampDb" => parsed.get("preampDb"), "filters" => filters, "fileName" => name });
    sync_slots();
    win().call("renderPeqWorkbench", &[]);
    calc::recalculate(false);
}

pub fn load_preset(parsed: &J, name: &str) -> R<()> {
    let (preset, repaired) = parsers::preset_load_transform(&parsed.value())
        .map_err(|_| error("Invalid EffeTune preset JSON: missing 'pipeline' array."))?;
    let s = state();
    s.set("preset", from_value(&preset));
    s.set("presetFileName", name);
    if repaired {
        toast("Detected out-of-range IR Reverb wet level (legacy export) and clamped it to the EffeTune range (-96 to +12 dB).", "warn");
    }
    // The stage's cut, decay and trim shape the BRIR.
    if s.bool("brirLoaded") {
        brir::analyze();
    }
    refresh_all();
    Ok(())
}

fn first_right(name: &str) -> bool {
    let name = name.to_lowercase();
    let alone = |i: usize| {
        let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        !word(name[..i].chars().next_back()) && !word(name[i + 1..].chars().next())
    };
    name.contains("_r.") || name.contains("-r.") || name.contains("right") || name.match_indices('r').any(|(i, _)| alone(i))
}

async fn iem(files: &J) -> R<()> {
    let (a, b) = (files.idx(0), files.idx(1));
    let name = a.str("name");
    if b.truthy() {
        let (ta, tb) = (text_of_file(&a).await?, text_of_file(&b).await?);
        let (ca, cb) = if first_right(&name) { ("R", "L") } else { ("L", "R") };
        let other = b.str("name");
        parse_iem(&ta, ca, &name)?;
        parse_iem(&tb, cb, &format!("{name} + {other}"))?;
        toast(&format!("Loaded stereo headphone pair: {name} & {other}"), "success");
    } else {
        parse_iem(&text_of_file(&a).await?, "BOTH", &name)?;
        toast(&format!("Loaded compensated headphone FR: {name}"), "success");
    }
    Ok(())
}

async fn preset(files: &J) -> R<()> {
    let name = files.idx(0).str("name");
    load_preset(&parse_json(&text_of_file(&files.idx(0)).await?)?, &name)?;
    toast(&format!("Loaded preset: {name}"), "success");
    Ok(())
}

async fn brir_wav(files: &J) -> R<()> {
    let (file, name) = (files.idx(0), files.idx(0).str("name"));
    let wav = brir::parse_wav(file.ask("arrayBuffer", &[]).await?).await?;
    let (fs, frames) = (wav.f64("sampleRate"), wav.f64("numFrames"));
    ash_synth::cancel_auto();
    brir::load(&wav.get("fourCh"), fs, wav.f64("numChannels"), frames, &name);
    state().set("brirProvenance", NULL);
    brir::analyze();
    sync_slots();
    calc::recalculate(false);
    toast(&format!("Loaded 4ch BRIR: {name} ({frames} samples @ {fs} Hz)"), "success");
    Ok(())
}

async fn apo(files: &J) -> R<()> {
    let name = files.idx(0).str("name");
    parse_apo(&text_of_file(&files.idx(0)).await?, &name);
    toast(&format!("Loaded Equalizer APO overlay: {name}"), "success");
    Ok(())
}

/// Load files into a slot and keep them for the next visit.
pub async fn load(slot: &str, files: J) {
    if files.len() == 0 {
        return;
    }
    persist::keep_files(slot, &files, NULL);
    let (result, what) = match slot {
        "iem" => (iem(&files).await, "Headphone FR parse"),
        "preset" => (preset(&files).await, "Preset parse"),
        "brir" => (brir_wav(&files).await, "BRIR WAV"),
        _ => (apo(&files).await, "APO parse"),
    };
    if let Err(e) = result {
        toast(&format!("{what} error: {}", message(&e)), "error");
    }
}

fn clear_iem() {
    let s = state();
    s.set("iemPointsL", unity_baseline());
    s.set("iemPointsR", unity_baseline());
    s.set("iemLoaded", false);
    s.set("iemLabel", "None loaded");
}

fn unload(slot: &'static str) {
    persist::keep_files(slot, &arr![], NULL);
    let s = state();
    let done = match slot {
        "iem" => {
            clear_iem();
            "Unloaded headphone FR (reset to 0.0 dB unity)."
        }
        "preset" => {
            s.set("preset", NULL);
            s.set("presetFileName", "");
            if s.bool("brirLoaded") {
                brir::analyze();
            }
            "Unloaded preset."
        }
        "brir" => {
            ash_synth::cancel_auto();
            brir::unload();
            brir::analyze();
            "Unloaded BRIR WAV."
        }
        _ => {
            s.set("apoOverlay", no_apo());
            "Unloaded Equalizer APO overlay."
        }
    };
    refresh_all();
    toast(done, "info");
}

fn clear_all() {
    persist::clear_files();
    let s = state();
    clear_iem();
    s.set("preset", NULL);
    s.set("presetFileName", "");
    s.set("apoOverlay", no_apo());
    ash_synth::cancel_auto();
    brir::unload();
    brir::analyze();
    refresh_all();
    toast("Cleared all 4 slots to clean 0.0 dB unity state.", "info");
}

thread_local!(static PASTE: Cell<&'static str> = const { Cell::new("iem") });

fn open_paste(mode: &'static str) {
    PASTE.set(mode);
    let (title, hint) = match mode {
        "iem" => ("Paste headphone response", "2 columns (freq, dB) or 3 columns (freq, L, R) — e.g. Squiglink, AutoEQ, REW."),
        "preset" => ("Paste preset", "JSON with a 'pipeline' array."),
        _ => ("Paste APO .txt", "Preamp, Channel and Filter lines (Equalizer APO format)."),
    };
    text_of("pasteModalTitle", title);
    text_of("pasteModalSubtitle", hint);
    id("pasteChannelRow").class("hidden", mode != "iem");
    id("pasteModal").class("hidden", false);
    let area = id("pasteTextarea");
    area.set("value", "");
    area.call("focus", &[]);
}

fn apply_paste() -> R<()> {
    let text = value_of("pasteTextarea").trim().to_string();
    if text.is_empty() {
        return Ok(());
    }
    let keep = |slot: &str, name: &str, mime: &str, extra: J| -> R<()> {
        let file = win().get("File").construct(args![arr![text.as_str()], name, obj! { "type" => mime }])?;
        persist::keep_files(slot, &arr![file], extra);
        Ok(())
    };
    match PASTE.get() {
        "iem" => {
            let channel = value_of("pasteChannelTarget");
            parse_iem(&text, &channel, "Pasted headphone FR")?;
            keep("iem", "Pasted headphone FR.txt", "text/plain", obj! { "pasteChannel" => channel })?;
            toast("Applied pasted compensated headphone FR.", "success");
        }
        "preset" => {
            load_preset(&parse_json(&text)?, "Pasted Preset")?;
            keep("preset", "Pasted Preset.effetune_preset", "application/json", NULL)?;
            toast("Applied pasted preset.", "success");
        }
        _ => {
            parse_apo(&text, "Pasted APO Overlay");
            keep("apo", "Pasted APO Overlay.txt", "text/plain", NULL)?;
            toast("Applied pasted Equalizer APO overlay.", "success");
        }
    }
    id("pasteModal").class("hidden", true);
    Ok(())
}

pub fn set_smoothing(octaves: f64) {
    let octaves = octaves.clamp(0.0, 2.5);
    state().set("smoothOctaves", octaves);
    id("smoothSlider").set("value", num_text(octaves));
    let label = if octaves <= 1e-5 { "Off".to_string() } else { format!("{} oct", fix(octaves, 2)) };
    let mut badge = label.clone();
    for pill in doc().all(".smooth-pill") {
        let active = (parse_float(&pill.at("dataset.oct").text()) - octaves).abs() < 0.005;
        pill.set("className", if active { "smooth-pill lg-btn lg-btn-purple py-1.5" } else { "smooth-pill lg-btn py-1.5 text-slate-200" });
        let name = pill.str("textContent").trim().to_string();
        if active && !name.is_empty() {
            badge = if name.contains("oct") || name == "Off" { name } else { format!("{name} oct") };
        }
    }
    text_of("smoothBadge", &badge);
    text_of("smoothSliderVal", &label);
    calc::recalculate(false);
}

fn show_workbench(tab: &'static str) {
    state().set("activeWorkbenchTab", tab);
    for (name, button, panel, color) in [
        ("effetune", "tabEffeTuneWorkbench", "effeTuneWorkbenchContainer", "purple"),
        ("apo", "tabApoWorkbench", "apoWorkbenchContainer", "amber"),
    ] {
        let on = name == tab;
        id(panel).class("hidden", !on);
        let look = if on { "text-white" } else { "text-slate-300 hover:text-white" };
        id(button).set("className", format!("lg-seg-btn px-3.5 py-1.5 text-xs font-semibold {look}"));
        if on {
            super::controls::segmented_thumb("workbenchTabSeg", &id(button), color);
        }
    }
}

pub fn init() {
    for (slot, input, zone, button) in [
        ("iem", "iemFileInput", "iemDropZone", "unloadIemBtn"),
        ("preset", "presetFileInput", "presetDropZone", "unloadPresetBtn"),
        ("brir", "brirFileInput", "brirDropZone", "unloadBrirBtn"),
        ("apo", "apoFileInput", "apoDropZone", "unloadApoBtn"),
    ] {
        file_input(input, move |files| spawn(load(slot, files)));
        drop_zone(zone, move |files| spawn(load(slot, files)));
        id(button).on("click", move |_| unload(slot));
    }
    id("clearAllBtn").on("click", |_| clear_all());
    for (button, mode) in [("openPasteIemBtn", "iem"), ("openPastePresetBtn", "preset"), ("openPasteApoBtn", "apo")] {
        id(button).on("click", move |_| open_paste(mode));
    }
    for button in ["closePasteModalBtn", "cancelPasteBtn"] {
        id(button).on("click", |_| id("pasteModal").class("hidden", true));
    }
    id("applyPasteBtn").on("click", |_| {
        if let Err(e) = apply_paste() {
            toast(&format!("Paste error: {}", message(&e)), "error");
        }
    });
    id("tabEffeTuneWorkbench").on("click", |_| show_workbench("effetune"));
    id("tabApoWorkbench").on("click", |_| show_workbench("apo"));

    expose("syncRoomFileSlot", |_| {
        sync_room_slot();
        DONE
    });
    expose("syncSlotCardVisuals", |_| {
        sync_slots();
        DONE
    });
    expose("loadEffeTunePresetObject", |[preset, name, ..]| {
        load_preset(&preset, &name.or("Preset.effetune_preset".into()).text())?;
        DONE
    });
    expose_async("handleBrirFiles", |[files, ..]| async {
        load("brir", files).await;
        DONE
    });
    expose("bindDropZone", |[zone, f, ..]| {
        drop_zone(&zone.text(), move |files| {
            f.invoke(args![files]);
        });
        DONE
    });
}
