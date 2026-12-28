//! `window.__peqBridge`: the shared state for the islands (peq, graph, live, preset
//! library, player, recorder).

use super::{ash_synth, cores, engine::audio_el, export, state::sample_rate};
use crate::js::*;

pub fn init() {
    let bridge = J::object();
    let give = |name: &str, f: fn() -> J| bridge.set(name, function(move |_| Ok(f().into())));
    give("getPresetJson", || state().get("preset").json().into());
    give("getApoJson", || state().get("apoOverlay").json().into());
    give("getPresetObject", || state().get("preset"));
    give("getApoObject", || state().get("apoOverlay"));
    give("getFreqGrid", || win().get("freqGrid"));
    give("getAshState", || win().get("ashState"));
    give("getLiveState", || win().get("liveRoutingState"));
    give("getAudioEngine", engine);
    give("getAudioEl", audio_el);
    give("isAshGenerating", || ash_synth::busy().into());
    give("getAssetVersion", || cores::version().into());
    give("getEqDragState", || win().get("eqDragState"));
    give("getHoveredEqHandle", || win().get("hoveredEqHandle"));
    give("getTargetBoundsDb", || win().get("TARGET_BOUNDS_DB"));
    give("getBrirWavBlob", || {
        let s = state();
        let wav = if s.bool("brirLoaded") { cores::wav_4ch(&s.get("brirRawChannels"), sample_rate() as u32, true, false) } else { None };
        wav.map_or(NULL, |bytes| export::blob(bytes, "audio/wav"))
    });
    bridge.set("getStateValue", function(|[key, ..]| Ok(state().get_key(&key.0).into())));
    bridge.set("setStateValue", function(|[key, value, ..]| {
        js_sys::Reflect::set(&state().0, &key.0, &value.0)?;
        DONE
    }));
    bridge.set("setPresetObject", function(|[preset, ..]| {
        state().set("preset", preset.or(NULL));
        DONE
    }));
    bridge.set("setPresetFileName", function(|[name, ..]| {
        state().set("presetFileName", name.text());
        DONE
    }));
    win().set("__peqBridge", bridge);
}
