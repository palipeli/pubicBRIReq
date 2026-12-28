//! Export of the preset, the Equalizer APO text, the graph as PNG and CSV.

use app_core::exporters;

use super::state::{grid, GRID_SIZE};
use crate::{args, arr, js::*, obj};

pub fn blob(part: impl Into<wasm_bindgen::JsValue>, mime: &str) -> J {
    let part = part.into();
    win().get("Blob").construct(args![arr![part], obj! { "type" => mime }]).unwrap_or(NULL)
}

pub fn download(blob: &J, name: &str) {
    let url_api = win().get("URL");
    let url = url_api.call("createObjectURL", args![blob]);
    let a = create("a");
    a.set("href", &url);
    a.set("download", name);
    doc().get("body").call("appendChild", args![&a]);
    a.call("click", &[]);
    a.call("remove", &[]);
    after(1000, move || {
        url_api.call("revokeObjectURL", args![url]);
    });
}

fn preset() {
    let preset = state().get("preset").opt().map(|p| p.value());
    let out = exporters::export_preset(preset.as_ref(), js_sys::Date::now() as i64);
    let text = js_sys::JSON::stringify_with_replacer_and_space(&from_value(&out.preset).0, &wasm_bindgen::JsValue::NULL, &2.into());
    let Ok(text) = text else { return toast("Preset export failed.", "error") };
    download(&blob(text, "application/json"), &out.filename);
    let note = if out.wet_levels.is_empty() { String::new() } else { format!(" (IR Reverb Wet: {})", out.wet_levels.join(", ")) };
    toast(&format!("Exported .effetune_preset JSON file{note}."), "success");
}

fn apo() {
    let preset = state().get("preset").opt().map(|p| p.value());
    let text = exporters::export_apo(preset.as_ref(), &state().get("apoOverlay").value());
    download(&blob(text, "text/plain"), "EqualizerAPO_Export.txt");
    toast("Exported Equalizer APO .txt configuration.", "success");
}

fn png() {
    super::brir::flush();
    let (graph, spectrum, canvas) = (id("frCanvas"), id("spectrumCanvas"), create("canvas"));
    canvas.set("width", graph.get("width"));
    canvas.set("height", graph.get("height"));
    let ctx = canvas.call("getContext", args!["2d"]);
    ctx.call("drawImage", args![&graph, 0, 0]);
    if spectrum.f64("width") > 0.0 {
        ctx.call("drawImage", args![&spectrum, 0, 0, graph.get("width"), graph.get("height")]);
    }
    canvas.call("toBlob", args![function(|[blob, ..]| {
        if blob.truthy() {
            download(&blob, "MyBRIR_Frequency_Response.png");
            toast("Exported graph PNG.", "success");
        }
        DONE
    })]);
}

fn csv() {
    super::brir::flush();
    let c = state().get("computed");
    let curves = ["baseL", "baseR", "netDspL", "netDspR", "finalL", "finalR", "targetCurve"].map(|k| c.get(k).f64s());
    if curves.iter().any(|v| v.len() < GRID_SIZE) {
        return toast("Nothing calculated yet — CSV export failed.", "error");
    }
    let text = exporters::export_csv(grid(), std::array::from_fn(|i| curves[i].as_slice()));
    download(&blob(text, "text/csv"), "MyBRIR_Calculated_FR.csv");
    toast("Exported 1024-point frequency response CSV.", "success");
}

pub fn init() {
    for (button, run) in [("exportPresetJsonBtn", preset as fn()), ("exportApoTxtBtn", apo), ("exportPngBtn", png), ("exportCsvBtn", csv)] {
        id(button).on("click", move |_| run());
    }
    expose("triggerDownload", |[blob, name, ..]| {
        download(&blob, &name.text());
        DONE
    });
    expose("appPresetExport", |[preset, at, ..]| {
        let out = exporters::export_preset(preset.opt().map(|p| p.value()).as_ref(), at.num() as i64);
        let wet: J = out.wet_levels.into_iter().map(J::from).collect();
        Ok(obj! { "preset" => from_value(&out.preset), "filename" => out.filename, "wetLevels" => wet }.into())
    });
}
