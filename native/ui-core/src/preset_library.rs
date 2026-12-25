//! Preset Library island: port of `js/preset-library.js` (R7) — named
//! library entries (preset JSON + paired BRIR blob) persisted via the
//! existing `persistIdbGet/Put` path (rexie-primary since R7), share
//! links (`#p=` deflate/base64url with raw fallback, bare tolerated),
//! and the factory RED Olive loader. Rendering mounts into `#libList`;
//! buttons (`libSaveBtn/libShareBtn/libFactoryBtn`) and the name input
//! stay host markup in index.html with Rust listeners attached here.
//! Base64url is implemented locally (no app-core link); CompressionStream
//! encode/decode goes through reflective platform calls.

use leptos::prelude::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{HtmlElement, HtmlInputElement, Window};

use crate::dom;

const LIBRARY_KV_KEY: &str = "presetLibraryV1";

// ---------------------------------------------------------------------------
// Helpers.
// ---------------------------------------------------------------------------

fn obj_get(o: &JsValue, key: &str) -> JsValue {
    dom::reflect_get(o, key)
}

fn obj_set(o: &JsValue, key: &str, val: &JsValue) {
    dom::reflect_set(o, key, val);
}

fn new_obj() -> JsValue {
    js_sys::Object::new().into()
}

fn call_window(window: &Window, name: &str, args: &[JsValue]) -> Option<JsValue> {
    dom::call_method(&dom::window_js(window), name, args)
}

fn toast(window: &Window, msg: &str, kind: &str) {
    let _ = call_window(window, "showToast", &[JsValue::from_str(msg), JsValue::from_str(kind)]);
}

async fn await_value(v: JsValue) -> Option<JsValue> {
    match v.dyn_into::<js_sys::Promise>() {
        Ok(p) => JsFuture::from(p).await.ok(),
        Err(v) => Some(v),
    }
}

fn bridge(window: &Window) -> JsValue {
    dom::reflect_get(&dom::window_js(window), "__peqBridge")
}

fn call_bridge(window: &Window, name: &str, args: &[JsValue]) -> Option<JsValue> {
    let b = bridge(window);
    if b.is_null() || b.is_undefined() {
        return None;
    }
    dom::call_method(&b, name, args)
}

fn get_preset(window: &Window) -> Option<JsValue> {
    let v = call_bridge(window, "getPresetObject", &[])?;
    if v.is_null() || v.is_undefined() { None } else { Some(v) }
}

fn state_str(window: &Window, key: &str) -> String {
    call_bridge(window, "getStateValue", &[JsValue::from_str(key)])
        .and_then(|v| v.as_string())
        .unwrap_or_default()
}

fn state_bool(window: &Window, key: &str) -> bool {
    call_bridge(window, "getStateValue", &[JsValue::from_str(key)])
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn construct(window: &Window, global_name: &str, args: &js_sys::Array) -> Option<JsValue> {
    let ctor = dom::reflect_get(&dom::window_js(window), global_name);
    if !ctor.is_function() {
        return None;
    }
    let f: js_sys::Function = ctor.unchecked_into();
    js_sys::Reflect::construct(&f, args).ok()
}

fn json_call(window: &Window, method: &str, arg: &JsValue) -> Option<JsValue> {
    let json = dom::reflect_get(&dom::window_js(window), "JSON");
    dom::call_method(&json, method, &[arg.clone()])
}

fn json_clone(window: &Window, v: &JsValue) -> JsValue {
    let text = json_call(window, "stringify", v)
        .and_then(|x| x.as_string())
        .unwrap_or_else(|| "null".to_string());
    json_call(window, "parse", &JsValue::from_str(&text)).unwrap_or(JsValue::NULL)
}

fn export_preset_obj(window: &Window, preset: &JsValue, now_ms: i64) -> JsValue {
    if let Some(wrapped) = call_window(
        window,
        "appPresetExport",
        &[preset.clone(), JsValue::from_f64(now_ms as f64)],
    ) {
        if !wrapped.is_null() && !wrapped.is_undefined() {
            let p = obj_get(&wrapped, "preset");
            if !p.is_null() && !p.is_undefined() {
                return p;
            }
        }
    }
    json_clone(window, preset)
}

// ---------------------------------------------------------------------------
// Base64url (no padding), both alphabets accepted on decode.
// ---------------------------------------------------------------------------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64url_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(B64[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(B64[n as usize & 63] as char);
        }
    }
    out
}

fn b64_val(c: u8) -> Option<u32> {
    match c {
        b'A'..=b'Z' => Some((c - b'A') as u32),
        b'a'..=b'z' => Some((c - b'a' + 26) as u32),
        b'0'..=b'9' => Some((c - b'0' + 52) as u32),
        b'-' | b'+' => Some(62),
        b'_' | b'/' => Some(63),
        _ => None,
    }
}

fn b64url_decode(s: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = s.bytes().filter(|&c| c != b'=').collect();
    if clean.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() * 3 / 4 + 3);
    let mut acc: u32 = 0;
    let mut nbits = 0u32;
    for &c in &clean {
        let v = b64_val(c)?;
        acc = (acc << 6) | v;
        nbits += 6;
        if nbits >= 8 {
            nbits -= 8;
            out.push((acc >> nbits) as u8);
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Entries.
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Entry {
    id: String,
    name: String,
    created_at: u64,
    preset_file_name: String,
    preset: JsValue,
    brir_blob: Option<JsValue>,
    brir_name: Option<String>,
}

fn entry_to_js(e: &Entry) -> JsValue {
    let o = new_obj();
    obj_set(&o, "id", &JsValue::from_str(&e.id));
    obj_set(&o, "name", &JsValue::from_str(&e.name));
    obj_set(&o, "createdAt", &JsValue::from_f64(e.created_at as f64));
    obj_set(&o, "presetFileName", &JsValue::from_str(&e.preset_file_name));
    obj_set(&o, "preset", &e.preset);
    obj_set(&o, "brirBlob", e.brir_blob.as_ref().unwrap_or(&JsValue::NULL));
    match &e.brir_name {
        Some(n) => obj_set(&o, "brirName", &JsValue::from_str(n)),
        None => obj_set(&o, "brirName", &JsValue::NULL),
    }
    o
}

fn entries_to_js(entries: &[Entry]) -> JsValue {
    let arr = js_sys::Array::new();
    for e in entries {
        arr.push(&entry_to_js(e));
    }
    arr.into()
}

fn parse_entries(rec: &JsValue) -> Vec<Entry> {
    let arr = obj_get(rec, "entries");
    if !js_sys::Array::is_array(&arr) {
        return Vec::new();
    }
    let arr = js_sys::Array::from(&arr);
    let mut out = Vec::new();
    for i in 0..arr.length() {
        let e = arr.get(i);
        let blob = obj_get(&e, "brirBlob");
        out.push(Entry {
            id: obj_get(&e, "id").as_string().unwrap_or_default(),
            name: obj_get(&e, "name").as_string().unwrap_or_default(),
            created_at: obj_get(&e, "createdAt").as_f64().unwrap_or(0.0).max(0.0) as u64,
            preset_file_name: obj_get(&e, "presetFileName").as_string().unwrap_or_default(),
            preset: obj_get(&e, "preset"),
            brir_blob: if blob.is_null() || blob.is_undefined() { None } else { Some(blob) },
            brir_name: obj_get(&e, "brirName").as_string(),
        });
    }
    out
}

async fn load_entries(window: &Window) -> Vec<Entry> {
    let Some(v) = call_window(
        window,
        "persistIdbGet",
        &[JsValue::from_str("kv"), JsValue::from_str(LIBRARY_KV_KEY)],
    ) else {
        return Vec::new();
    };
    match await_value(v).await {
        Some(rec) if !rec.is_null() && !rec.is_undefined() => parse_entries(&rec),
        _ => Vec::new(),
    }
}

/// Keep window.presetLibraryState (legacy observable shape used by
/// tests/callers) in sync with the island signal.
fn sync_state(window: &Window, entries: &[Entry]) {
    let wj = dom::window_js(window);
    let mut st = dom::reflect_get(&wj, "presetLibraryState");
    if st.is_null() || st.is_undefined() {
        st = new_obj();
        dom::reflect_set(&wj, "presetLibraryState", &st);
    }
    obj_set(&st, "entries", &entries_to_js(entries));
}

async fn save_entries(window: &Window, entries: &[Entry]) {
    let rec = new_obj();
    obj_set(&rec, "entries", &entries_to_js(entries));
    obj_set(&rec, "savedAt", &JsValue::from_f64(js_sys::Date::now()));
    if let Some(v) = call_window(
        window,
        "persistIdbPut",
        &[JsValue::from_str("kv"), JsValue::from_str(LIBRARY_KV_KEY), rec],
    ) {
        let _ = await_value(v).await;
    }
}

// ---------------------------------------------------------------------------
// Flows.
// ---------------------------------------------------------------------------

async fn save_current(window: &Window, entries: RwSignal<Vec<Entry>>) {
    let Some(preset) = get_preset(window) else {
        toast(window, "No preset loaded — load or build one first.", "warn");
        return;
    };
    let name_input = window
        .document()
        .and_then(|d| dom::by_id(&d, "libNameInput"))
        .and_then(|el| el.dyn_into::<HtmlInputElement>().ok())
        .map(|i| i.value().trim().to_string())
        .unwrap_or_default();
    let preset_name = obj_get(&preset, "name").as_string().unwrap_or_default();
    let name = if !name_input.is_empty() {
        name_input
    } else if !preset_name.is_empty() {
        preset_name
    } else {
        let fn_name = state_str(window, "presetFileName");
        if fn_name.is_empty() { "Untitled preset".to_string() } else { fn_name }
    };
    let now_ms = js_sys::Date::now() as i64;
    let export_obj = export_preset_obj(window, &preset, now_ms);
    let brir_blob = match call_bridge(window, "getBrirWavBlob", &[]) {
        Some(v) => await_value(v).await.filter(|x| !x.is_null() && !x.is_undefined()),
        None => None,
    };
    let brir_name = if state_bool(window, "brirLoaded") {
        let n = state_str(window, "brirFileName");
        Some(if n.is_empty() { "BRIR.wav".to_string() } else { n })
    } else {
        None
    };
    let entry = Entry {
        id: format!("lib_{}_{}", now_ms, (js_sys::Math::random() * 1.0e6) as i64),
        name: name.clone(),
        created_at: now_ms.max(0) as u64,
        preset_file_name: state_str(window, "presetFileName"),
        preset: export_obj,
        brir_blob: brir_blob.clone(),
        brir_name,
    };
    entries.update(|es| es.push(entry));
    save_entries(window, &entries.get_untracked()).await;
    sync_state(window, &entries.get_untracked());
    toast(
        window,
        &format!(
            "Saved “{name}” to the library{}.",
            if brir_blob.is_some() { " (with BRIR)" } else { "" }
        ),
        "success",
    );
}

async fn load_entry(window: &Window, entry: &Entry) {
    let cloned = json_clone(window, &entry.preset);
    let loaded = call_window(
        window,
        "loadEffeTunePresetObject",
        &[cloned, JsValue::from_str(&entry.name)],
    )
    .is_some();
    if !loaded {
        toast(window, "Library load failed: loadEffeTunePresetObject failed", "error");
        return;
    }
    if let Some(blob) = &entry.brir_blob {
        let fname = entry.brir_name.clone().unwrap_or_else(|| "BRIR.wav".to_string());
        let opts = new_obj();
        obj_set(&opts, "type", &JsValue::from_str("audio/wav"));
        let args = js_sys::Array::new();
        args.push(blob);
        args.push(&JsValue::from_str(&fname));
        args.push(&opts);
        if let Some(file) = construct(window, "File", &args) {
            let arr = js_sys::Array::new();
            arr.push(&file);
            if let Some(v) = call_window(window, "handleBrirFiles", &[arr.into()]) {
                let _ = await_value(v).await;
            }
        }
    }
    {
        let wj = dom::window_js(window);
        let st = dom::reflect_get(&wj, "presetLibraryState");
        if st.is_object() {
            obj_set(&st, "lastLoadedId", &JsValue::from_str(&entry.id));
        }
    }
    toast(window, &format!("Loaded library preset: {}", entry.name), "success");
}

async fn delete_entry(window: &Window, entries: RwSignal<Vec<Entry>>, id: String) {
    let mut name = String::new();
    entries.update(|es| {
        if let Some(pos) = es.iter().position(|e| e.id == id) {
            name = es[pos].name.clone();
            es.remove(pos);
        }
    });
    save_entries(window, &entries.get_untracked()).await;
    sync_state(window, &entries.get_untracked());
    toast(window, &format!("Removed “{name}” from the library."), "info");
}

async fn load_factory(window: &Window) {
    let fail = |window: &Window, msg: String| {
        toast(window, &format!("Factory preset load failed: {msg}"), "error");
    };
    let Some(v) = call_window(
        window,
        "fetch",
        &[JsValue::from_str("test_suite/RED%20Olive%20et%20al.effetune_preset")],
    ) else {
        fail(window, "fetch unavailable".to_string());
        return;
    };
    let Some(resp) = await_value(v).await else {
        fail(window, "fetch failed".to_string());
        return;
    };
    if obj_get(&resp, "ok").as_bool() != Some(true) {
        let status = obj_get(&resp, "status").as_f64().unwrap_or(0.0) as i64;
        fail(window, format!("HTTP {status}"));
        return;
    }
    let Some(text_v) = dom::call_method(&resp, "text", &[]) else {
        fail(window, "read failed".to_string());
        return;
    };
    let Some(text) = await_value(text_v).await.and_then(|t| t.as_string()) else {
        fail(window, "read failed".to_string());
        return;
    };
    let Some(parsed) = json_call(window, "parse", &JsValue::from_str(&text)) else {
        fail(window, "JSON parse failed".to_string());
        return;
    };
    if call_window(
        window,
        "loadEffeTunePresetObject",
        &[parsed, JsValue::from_str("RED Olive et al.effetune_preset")],
    )
    .is_some()
    {
        toast(window, "Loaded factory RED Olive preset (reference fixture).", "success");
    } else {
        fail(window, "loadEffeTunePresetObject failed".to_string());
    }
}

// CompressionStream helpers (reflective).
async fn stream_bytes_to_array_values(window: &Window, stream: JsValue, kind: &str) -> Option<Vec<u8>> {
    let transform = construct(
        window,
        if kind == "deflate" { "CompressionStream" } else { "DecompressionStream" },
        &{
            let a = js_sys::Array::new();
            a.push(&JsValue::from_str(kind));
            a
        },
    )?;
    let piped = dom::call_method(&stream, "pipeThrough", &[transform])?;
    let args = js_sys::Array::new();
    args.push(&piped);
    let resp = construct(window, "Response", &args)?;
    let buf_v = dom::call_method(&resp, "arrayBuffer", &[])?;
    let buf = await_value(buf_v).await?;
    let buf = buf.dyn_into::<js_sys::ArrayBuffer>().ok()?;
    Some(js_sys::Uint8Array::new(&buf).to_vec())
}

async fn text_bytes(window: &Window, text: &str) -> Option<Vec<u8>> {
    let args = js_sys::Array::new();
    args.push(&JsValue::from_str(text));
    let blob = construct(window, "Blob", &args)?;
    let stream = dom::reflect_get(&blob, "stream");
    stream_bytes_to_array_values(window, stream, "deflate").await
}

async fn preset_to_share_hash(window: &Window, obj: &JsValue) -> Option<String> {
    let text = json_call(window, "stringify", obj)?.as_string()?;
    match text_bytes(window, &text).await {
        Some(bytes) => Some(format!("d.{}", b64url_encode(&bytes))),
        None => Some(format!("r.{}", b64url_encode(text.as_bytes()))),
    }
}

async fn share_hash_to_preset(window: &Window, payload: &str) -> Option<JsValue> {
    let parse = |window: &Window, text: &str| json_call(window, "parse", &JsValue::from_str(text));
    if let Some(rest) = payload.strip_prefix("d.") {
        let bytes = b64url_decode(rest)?;
        let u8 = js_sys::Uint8Array::new_with_length(bytes.len() as u32);
        u8.copy_from(&bytes);
        let args = js_sys::Array::new();
        args.push(&JsValue::from(u8));
        let blob = construct(window, "Blob", &args)?;
        let stream = dom::reflect_get(&blob, "stream");
        let inflated = stream_bytes_to_array_values(window, stream, "inflate").await?;
        let text = String::from_utf8(inflated).ok()?;
        return parse(window, &text);
    }
    let rest = payload.strip_prefix("r.").unwrap_or(payload);
    let bytes = b64url_decode(rest)?;
    let text = String::from_utf8(bytes).ok()?;
    parse(window, &text)
}

async fn copy_share_link(window: &Window) {
    let Some(preset) = get_preset(window) else {
        toast(window, "No preset loaded to share.", "warn");
        return;
    };
    let now_ms = js_sys::Date::now() as i64;
    let export_obj = export_preset_obj(window, &preset, now_ms);
    let Some(hash) = preset_to_share_hash(window, &export_obj).await else {
        toast(window, "Share link failed: encode failed", "error");
        return;
    };
    let loc = window.location();
    let (origin, pathname) = (
        loc.origin().unwrap_or_default(),
        loc.pathname().unwrap_or_default(),
    );
    let url = format!("{origin}{pathname}#p={hash}");
    let nav = dom::reflect_get(&dom::window_js(window), "navigator");
    let clipboard = dom::reflect_get(&nav, "clipboard");
    let mut copied = false;
    if clipboard.is_object() {
        if let Some(v) = dom::call_method(&clipboard, "writeText", &[JsValue::from_str(&url)]) {
            copied = await_value(v).await.is_some();
        }
    }
    if copied {
        toast(window, "Share link copied (preset encoded in #p=).", "success");
    } else {
        let _ = call_window(
            window,
            "prompt",
            &[JsValue::from_str("Copy this share link:"), JsValue::from_str(&url)],
        );
    }
}

async fn try_load_from_hash(window: &Window) {
    let hash = window.location().hash().unwrap_or_default();
    let Some(payload) = hash.strip_prefix("#p=").filter(|s| !s.is_empty()) else {
        return;
    };
    let decoded = call_window(window, "decodeURIComponent", &[JsValue::from_str(payload)])
        .and_then(|v| v.as_string())
        .unwrap_or_else(|| payload.to_string());
    match share_hash_to_preset(window, &decoded).await {
        Some(parsed) => {
            if call_window(
                window,
                "loadEffeTunePresetObject",
                &[parsed, JsValue::from_str("Shared preset (#p=)")],
            )
            .is_some()
            {
                toast(window, "Loaded preset from share link.", "success");
            }
        }
        None => {
            let console = dom::reflect_get(&dom::window_js(window), "console");
            let _ = dom::call_method(
                &console,
                "warn",
                &[JsValue::from_str("Share-hash preset decode failed:")],
            );
        }
    }
}

// ---------------------------------------------------------------------------
// View.
// ---------------------------------------------------------------------------

fn meta_line(e: &Entry) -> String {
    let mut s = String::new();
    if e.created_at > 0 {
        let d = js_sys::Date::new_0();
        d.set_time(e.created_at as f64);
        if let Some(text) = dom::call_method(&d.clone().into(), "toLocaleDateString", &[])
            .and_then(|v| v.as_string())
        {
            s.push_str(&text);
        }
    }
    if e.brir_blob.is_some() {
        s.push_str(" · +BRIR");
    }
    if !e.preset_file_name.is_empty() {
        s.push_str(&format!(" · {}", e.preset_file_name));
    }
    s
}

fn init(window: &Window) -> bool {
    let Some(doc) = window.document() else { return false };
    let Some(host) = dom::by_id(&doc, "libList") else { return false };
    let b = bridge(window);
    if b.is_null() || b.is_undefined() {
        return false;
    }
    let Ok(host_el) = host.dyn_into::<HtmlElement>() else { return false };
    host_el.set_text_content(Some(""));

    let entries = RwSignal::new(Vec::<Entry>::new());

    // Buttons (host markup stays in index.html).
    if let Some(btn) = dom::by_id(&doc, "libSaveBtn") {
        let w = window.clone();
        let es = entries;
        dom::on_simple(&dom::js_value_of(&btn), "click", move || {
            let w2 = w.clone();
            wasm_bindgen_futures::spawn_local(async move {
                save_current(&w2, es).await;
            });
        });
    }
    if let Some(btn) = dom::by_id(&doc, "libShareBtn") {
        let w = window.clone();
        dom::on_simple(&dom::js_value_of(&btn), "click", move || {
            let w2 = w.clone();
            wasm_bindgen_futures::spawn_local(async move {
                copy_share_link(&w2).await;
            });
        });
    }
    if let Some(btn) = dom::by_id(&doc, "libFactoryBtn") {
        let w = window.clone();
        dom::on_simple(&dom::js_value_of(&btn), "click", move || {
            let w2 = w.clone();
            wasm_bindgen_futures::spawn_local(async move {
                load_factory(&w2).await;
            });
        });
    }

    let handle = leptos::mount::mount_to(
        host_el,
        move || {
            view! {
                {move || {
                    let list = entries.get();
                    if list.is_empty() {
                        view! {
                            <div class="text-[11px] font-mono text-slate-400 py-2 text-center">
                                "Library empty — save the current preset (with its BRIR) below."
                            </div>
                        }.into_any()
                    } else {
                        let mut order: Vec<usize> = (0..list.len()).collect();
                        order.sort_by(|&a, &b| list[b].created_at.cmp(&list[a].created_at));
                        order
                            .iter()
                            .map(|&i| {
                                let e = list[i].clone();
                                let id_load = e.id.clone();
                                let id_del = e.id.clone();
                                let win_load = web_sys::window().expect("browser window");
                                let win_del = web_sys::window().expect("browser window");
                                let entry_load = e.clone();
                                view! {
                                    <div class="flex flex-wrap items-center gap-2 px-3 py-1.5 rounded-2xl bg-white/[0.045] border border-white/10 text-xs">
                                        <span class="font-medium text-white truncate">{e.name.clone()}</span>
                                        <span class="font-mono text-[10px] text-slate-400">{meta_line(&e)}</span>
                                        <button
                                            type="button"
                                            on:click=move |_| {
                                                let el = entry_load.clone();
                                                let w = win_load.clone();
                                                wasm_bindgen_futures::spawn_local(async move {
                                                    load_entry(&w, &el).await;
                                                });
                                            }
                                            class="lg-btn px-2.5 py-1 text-[11px] font-semibold"
                                        >
                                            "Load"
                                        </button>
                                        <button
                                            type="button"
                                            on:click=move |_| {
                                                let w = win_del.clone();
                                                let id = id_del.clone();
                                                wasm_bindgen_futures::spawn_local(async move {
                                                    delete_entry(&w, entries, id).await;
                                                });
                                            }
                                            class="lg-btn px-2.5 py-1 text-[11px] text-rose-200"
                                        >
                                            "Delete"
                                        </button>
                                    </div>
                                }
                            })
                            .collect::<Vec<_>>()
                            .into_any()
                    }
                }}
            }
        },
    );
    std::mem::forget(handle);

    // Initial load + share-hash import (JS awaited load before render;
    // signal fills in when ready — empty state shows until then).
    // Legacy window surface (tests/callers use bare names):
    // loadFactoryPreset(), presetLibraryState, renderPresetLibrary(),
    // saveCurrentToLibrary(), copyShareLink().
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move || {
            let w2 = w.clone();
            wasm_bindgen_futures::spawn_local(async move {
                load_factory(&w2).await;
            });
            JsValue::UNDEFINED
        }) as Box<dyn FnMut() -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        dom::reflect_set(&dom::window_js(window), "loadFactoryPreset", &v);
        cb.forget();
    }
    {
        let w = window.clone();
        let es = entries;
        let cb = Closure::wrap(Box::new(move || {
            let w2 = w.clone();
            wasm_bindgen_futures::spawn_local(async move {
                save_current(&w2, es).await;
            });
            JsValue::UNDEFINED
        }) as Box<dyn FnMut() -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        dom::reflect_set(&dom::window_js(window), "saveCurrentToLibrary", &v);
        cb.forget();
    }
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move || {
            let w2 = w.clone();
            wasm_bindgen_futures::spawn_local(async move {
                copy_share_link(&w2).await;
            });
            JsValue::UNDEFINED
        }) as Box<dyn FnMut() -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        dom::reflect_set(&dom::window_js(window), "copyShareLink", &v);
        cb.forget();
    }
    {
        let w = window.clone();
        let es = entries;
        let cb = Closure::wrap(Box::new(move || {
            let w2 = w.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let loaded = load_entries(&w2).await;
                sync_state(&w2, &loaded);
                es.set(loaded);
            });
            JsValue::UNDEFINED
        }) as Box<dyn FnMut() -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        dom::reflect_set(&dom::window_js(window), "renderPresetLibrary", &v);
        cb.forget();
    }

    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move || {
            let now_ms = js_sys::Date::now() as i64;
            match get_preset(&w) {
                Some(preset) => export_preset_obj(&w, &preset, now_ms),
                None => {
                    let o = new_obj();
                    obj_set(&o, "name", &JsValue::from_str("Exported EffeTune Preset"));
                    obj_set(&o, "pipeline", &js_sys::Array::new().into());
                    o
                }
            }
        }) as Box<dyn FnMut() -> JsValue>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        dom::reflect_set(&dom::window_js(window), "buildExportPresetObject", &v);
        cb.forget();
    }
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |obj: JsValue| {
            let w2 = w.clone();
            wasm_bindgen_futures::future_to_promise(async move {
                match preset_to_share_hash(&w2, &obj).await {
                    Some(h) => Ok(JsValue::from_str(&h)),
                    None => Err(JsValue::from_str("presetToShareHash failed")),
                }
            })
        }) as Box<dyn FnMut(JsValue) -> js_sys::Promise>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        dom::reflect_set(&dom::window_js(window), "presetToShareHash", &v);
        cb.forget();
    }
    {
        let w = window.clone();
        let cb = Closure::wrap(Box::new(move |payload: JsValue| {
            let w2 = w.clone();
            let payload = payload.as_string().unwrap_or_default();
            wasm_bindgen_futures::future_to_promise(async move {
                match share_hash_to_preset(&w2, &payload).await {
                    Some(parsed) => Ok(parsed),
                    None => Err(JsValue::from_str("shareHashToPreset failed")),
                }
            })
        }) as Box<dyn FnMut(JsValue) -> js_sys::Promise>);
        let v: JsValue = cb.as_ref().unchecked_ref::<js_sys::Function>().clone().into();
        dom::reflect_set(&dom::window_js(window), "shareHashToPreset", &v);
        cb.forget();
    }

    let w = window.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let loaded = load_entries(&w).await;
        sync_state(&w, &loaded);
        entries.set(loaded);
        try_load_from_hash(&w).await;
    });
    true
}

pub fn init_island(window: &Window) -> bool {
    init(window)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b64url_roundtrip_and_vectors() {
        assert_eq!(b64url_encode(b"hello"), "aGVsbG8");
        assert_eq!(b64url_encode(&[0xfb, 0xff, 0xfe]), "-__-");
        assert_eq!(b64url_decode("aGVsbG8").unwrap(), b"hello");
        assert_eq!(b64url_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(b64url_decode("-__-").unwrap(), vec![0xfb, 0xff, 0xfe]);
        assert_eq!(b64url_decode("a"), None);
        assert_eq!(b64url_decode("a!b"), None);
        for len in 0..20usize {
            let data: Vec<u8> = (0..len).map(|i| (i * 37 + len) as u8).collect();
            assert_eq!(b64url_decode(&b64url_encode(&data)).unwrap(), data);
        }
    }
}
