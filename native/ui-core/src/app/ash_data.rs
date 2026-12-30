//! ASH-Toolset data: the catalog of rooms and listeners, and loading the room, the
//! listener and the filters chosen in the Room panel.
//!
//! Pinned to the upstream commit the goldens were made with (metadata v4.2.2); bump
//! it only with new goldens.

use std::{cell::{Cell, RefCell}, collections::HashMap, rc::Rc};

use futures_util::lock::Mutex;
use js_sys::{Float32Array, Float64Array, Uint8Array};
use rexie::{ObjectStore, Rexie, TransactionMode};
use serde_json::{json, Value};
use wasm_bindgen::JsValue;

use super::{ash_synth, brir, cores, files, persist, toast};
use crate::{args, arr, js::*, obj};

pub const COMMIT: &str = "8e36665b24880e4abd73f6dd924f1d839a2aab0e";
/// Upstream always takes these listeners from the precompiled files.
const PRECOMPILED: [&str; 7] = ["B&K-4128", "MMHR-B&K-4128C", "MMHR-DADEC", "MMHR-HMSII.2", "MMHR-KEMAR", "PKU-KEMAR-N", "PKU-KEMAR-L"];
const PARSED_KEPT: usize = 6;

fn repo(path: &str) -> String {
    format!("https://raw.githubusercontent.com/ShanonPearce/ASH-Toolset/{COMMIT}/{path}")
}

/// Path in the repository of a link into it.
fn repo_path(url: &str) -> &str {
    url.split_once("/ShanonPearce/ASH-Toolset/").and_then(|(_, rest)| rest.split_once('/')).map_or(url, |(_, path)| path)
}

pub fn ash() -> J {
    win().get("ashState")
}

pub fn precompiled(listener: &str) -> bool {
    PRECOMPILED.contains(&listener)
}

fn text_value(select: &str) -> String {
    value_of(select)
}

// --- Caches in IndexedDB: files as downloaded, and datasets as decoded ---

fn failed(e: rexie::Error) -> JsValue {
    error(&format!("IndexedDB: {e:?}"))
}

struct Cache {
    db: &'static str,
    store: &'static str,
}

const FILES: Cache = Cache { db: "pubicAshCacheV1", store: "blobs" };
const PARSED: Cache = Cache { db: "pubicAshParsedV1", store: "datasets" };

thread_local! {
    static FILES_DB: RefCell<Option<Rc<Rexie>>> = const { RefCell::new(None) };
    static FILES_LOCK: Rc<Mutex<()>> = Rc::default();
    static PARSED_DB: RefCell<Option<Rc<Rexie>>> = const { RefCell::new(None) };
    static PARSED_LOCK: Rc<Mutex<()>> = Rc::default();
}

impl Cache {
    fn slot(&self) -> (&'static std::thread::LocalKey<RefCell<Option<Rc<Rexie>>>>, &'static std::thread::LocalKey<Rc<Mutex<()>>>) {
        if self.db == FILES.db { (&FILES_DB, &FILES_LOCK) } else { (&PARSED_DB, &PARSED_LOCK) }
    }

    async fn open(&self) -> R<Rc<Rexie>> {
        let (slot, lock_key) = self.slot();
        if let Some(db) = slot.with_borrow(Clone::clone) {
            return Ok(db);
        }
        let lock = lock_key.with(Rc::clone);
        let _guard = lock.lock().await;
        if let Some(db) = slot.with_borrow(Clone::clone) {
            return Ok(db);
        }
        let db = Rc::new(Rexie::builder(self.db).version(1).add_object_store(ObjectStore::new(self.store)).build().await.map_err(failed)?);
        slot.set(Some(db.clone()));
        Ok(db)
    }

    async fn open_tx(&self, mode: TransactionMode) -> R<rexie::Transaction> {
        let db = self.open().await?;
        match db.transaction(&[self.store], mode) {
            Ok(tx) => Ok(tx),
            Err(_) => {
                self.slot().0.set(None);
                self.open().await?.transaction(&[self.store], mode).map_err(failed)
            }
        }
    }

    async fn get(&self, key: &str) -> Option<J> {
        let tx = self.open_tx(TransactionMode::ReadOnly).await.ok()?;
        J(tx.store(self.store).ok()?.get(key.into()).await.ok()??).opt()
    }

    async fn put(&self, key: &str, value: &J) -> R<()> {
        let tx = self.open_tx(TransactionMode::ReadWrite).await?;
        tx.store(self.store).map_err(failed)?.put(&value.0, Some(&key.into())).await.map_err(failed)?;
        tx.done().await.map_err(failed)?;
        Ok(())
    }

    /// Keep the newest entries only (by `ts`).
    async fn prune(&self, most: usize) -> R<()> {
        let tx = self.open_tx(TransactionMode::ReadWrite).await?;
        let table = tx.store(self.store).map_err(failed)?;
        let keys = table.get_all_keys(None, None).await.map_err(failed)?;
        if keys.len() > most {
            let mut ages = Vec::new();
            for key in keys {
                let entry = J(table.get(key.clone()).await.map_err(failed)?.unwrap_or(JsValue::NULL));
                ages.push((entry.f64_or("ts", 0.0), key));
            }
            ages.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (_, key) in ages.drain(most..) {
                table.delete(key).await.map_err(failed)?;
            }
        }
        tx.done().await.map_err(failed)?;
        Ok(())
    }
}

pub async fn cached_file(key: &str) -> Option<J> {
    FILES.get(key).await?.get("buf").opt()
}

pub async fn cache_file(key: &str, buffer: &J) {
    if buffer.f64_or("byteLength", f64::INFINITY) <= 96.0 * 1024.0 * 1024.0 {
        let _ = FILES.put(key, &obj! { "buf" => buffer }).await;
    }
}

const PARSED_VERSION: f64 = 2.0;

async fn parsed(key: &str) -> Option<J> {
    PARSED.get(key).await.filter(|e| e.f64("v") == PARSED_VERSION).map(|e| e.get("data"))
}

/// Store a decoded dataset, off the way of what needs it now.
fn store_parsed(key: &str, data: &J) {
    let (key, copy) = (key.to_string(), J::object());
    copy.assign(data);
    spawn(async move {
        let entry = obj! { "v" => PARSED_VERSION, "ts" => js_sys::Date::now(), "data" => copy };
        if PARSED.put(&key, &entry).await.is_ok() {
            let _ = PARSED.prune(PARSED_KEPT).await;
        }
    });
}

// --- Download ---

/// Relays for hosts that do not allow other sites (sofacoustics.org), from the
/// address, the settings or the Advanced field; "{url}" stands for the target.
fn relays() -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    let query = web_sys::UrlSearchParams::new_with_str(&win().at("location.search").text()).ok().and_then(|q| q.get("ashProxy"));
    let saved = win().get("localStorage").call("getItem", args!["ashCorsProxy"]).0.as_string();
    for relay in [query, saved, Some(value_of("advCorsProxy"))].into_iter().flatten() {
        let relay = relay.trim().to_string();
        if !relay.is_empty() && !list.contains(&relay) {
            list.push(relay);
        }
    }
    list
}

struct Download {
    bytes: J,
    relayed: bool,
    cached: bool,
}

thread_local! {
    // Loads under way, since when, and the time of the finished ones.
    static LOADS: Cell<(u32, f64, f64)> = const { Cell::new((0, 0.0, 0.0)) };
}

/// Time counted as loading for as long as one of these lives; several at once count once.
struct Loading;

impl Loading {
    fn new() -> Loading {
        let (n, since, total) = LOADS.get();
        LOADS.set((n + 1, if n == 0 { now() } else { since }, total));
        Loading
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        let (n, since, total) = LOADS.get();
        LOADS.set((n - 1, since, if n == 1 { total + now() - since } else { total }));
    }
}

/// Milliseconds spent on loading datasets so far.
pub fn loaded_ms() -> f64 {
    let (n, since, total) = LOADS.get();
    if n > 0 { total + now() - since } else { total }
}

pub fn loading() -> bool {
    LOADS.get().0 > 0
}

/// "fetch 1.24 s · render 95 ms"
pub fn times(fetch: f64, render: f64) -> String {
    let text = |ms: f64| if ms < 999.5 { format!("{:.0} ms", ms.max(0.0)) } else { format!("{:.2} s", ms / 1000.0) };
    format!("fetch {} · render {}", text(fetch), text(render))
}

/// A download shown in the progress bars, for as long as this lives.
struct Shown(u32);

struct Part {
    id: u32,
    what: String,
    received: f64,
    /// 0 if the server does not say.
    total: f64,
}

/// What the bars say: the file, its size so far and the share of it, if known.
pub struct Progress {
    pub what: String,
    pub size: String,
    pub share: Option<f64>,
}

thread_local! {
    static PARTS: RefCell<Vec<Part>> = const { RefCell::new(Vec::new()) };
    static PARTS_SHOWN: Cell<f64> = const { Cell::new(0.0) };
}

impl Progress {
    /// A room and a listener chosen together are one download.
    fn of(parts: &[Part]) -> Option<Progress> {
        if parts.is_empty() {
            return None;
        }
        let what: Vec<&str> = parts.iter().map(|p| p.what.as_str()).collect();
        let sum = |f: fn(&Part) -> f64| parts.iter().map(f).sum::<f64>();
        let (received, total) = (sum(|p| p.received) / 1e6, sum(|p| p.total) / 1e6);
        // A server that compresses gives the smaller size.
        let known = parts.iter().all(|p| p.total > 0.0 && p.received <= p.total);
        Some(Progress {
            what: format!("Downloading {}…", what.join(" and ")),
            size: if received == 0.0 { "connecting".into() } else if known { format!("{received:.1} of {total:.1} MB ({:.0}%)", 100.0 * received / total) } else { format!("{received:.1} MB") },
            share: if received == 0.0 { Some(0.0) } else { known.then(|| received / total) },
        })
    }
}

impl Shown {
    fn new(what: String) -> Shown {
        thread_local!(static NEXT: Cell<u32> = const { Cell::new(0) });
        let id = NEXT.replace(NEXT.get().wrapping_add(1));
        PARTS.with_borrow_mut(|p| p.push(Part { id, what, received: 0.0, total: 0.0 }));
        Shown::draw();
        Shown(id)
    }

    fn set(&self, received: f64, total: f64) {
        PARTS.with_borrow_mut(|parts| if let Some(p) = parts.iter_mut().find(|p| p.id == self.0) {
            (p.received, p.total) = (received, total);
        });
        if now() - PARTS_SHOWN.get() >= 100.0 {
            Shown::draw();
        }
    }

    fn draw() {
        PARTS_SHOWN.set(now());
        let progress = PARTS.with_borrow(|parts| Progress::of(parts));
        ash_synth::show_download(progress.as_ref());
        crate::spatial::show_download(progress.as_ref());
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        PARTS.with_borrow_mut(|parts| parts.retain(|p| p.id != self.0));
        Shown::draw();
    }
}

async fn fetch_bytes(url: &str, shown: Option<&Shown>) -> R {
    let res = win().ask("fetch", args![url]).await?;
    if !res.bool("ok") {
        return Err(error(&format!("HTTP {} fetching {url}", res.f64("status"))));
    }
    let (Some(shown), true) = (shown, res.bool("body")) else { return res.ask("arrayBuffer", &[]).await };
    let total = res.get("headers").call("get", args!["content-length"]).text().parse().unwrap_or(0.0);
    let reader = res.get("body").call("getReader", &[]);
    let (mut chunks, mut received) = (Vec::new(), 0u32);
    loop {
        let read = reader.ask("read", &[]).await?;
        if read.bool("done") {
            break;
        }
        let chunk = Uint8Array::new(&read.get("value").0);
        received += chunk.length();
        chunks.push(chunk);
        shown.set(received as f64, total);
    }
    let (all, mut at) = (Uint8Array::new_with_length(received), 0);
    for chunk in chunks {
        all.set(&chunk, at);
        at += chunk.length();
    }
    Ok(all.buffer().into())
}

thread_local! {
    // One download at a time per address: a second caller finds it in the cache.
    static BUSY: RefCell<HashMap<String, Rc<Mutex<()>>>> = RefCell::default();
    static MATRICES: RefCell<HashMap<String, std::rc::Weak<Matrix>>> = RefCell::default();
    static ROWS: RefCell<HashMap<String, Float64Array>> = RefCell::default();
    static LF: RefCell<Option<(String, J)>> = const { RefCell::new(None) };
    static ROOM_LOAD: Rc<Mutex<()>> = Rc::default();
    static USER_LOAD: Rc<Mutex<()>> = Rc::default();
    static CATALOG: Rc<Mutex<()>> = Rc::default();
}

/// Directly, then through the relays. Failing is an error: a generation without one
/// of its datasets would sound different.
async fn download(url: &str, cache: bool) -> R<Download> {
    download_shown(url, cache, None).await
}

/// `what` names the file in the progress bars; one from the cache is not shown.
async fn download_shown(url: &str, cache: bool, what: Option<String>) -> R<Download> {
    let lock = BUSY.with_borrow_mut(|b| b.entry(url.into()).or_default().clone());
    let _one = lock.lock().await;
    if cache {
        if let Some(bytes) = cached_file(url).await {
            return Ok(Download { bytes, relayed: false, cached: true });
        }
    }
    let _loading = Loading::new();
    let shown = what.map(Shown::new);
    let mut result = fetch_bytes(url, shown.as_ref()).await.map(|b| (b, false));
    if result.is_err() {
        let target = String::from(js_sys::encode_uri_component(url));
        for relay in relays() {
            let via = if relay.contains("{url}") { relay.replace("{url}", &target) } else { relay + &target };
            result = fetch_bytes(&via, shown.as_ref()).await.map(|b| (b, true));
            if result.is_ok() {
                break;
            }
        }
    }
    drop(shown);
    let (bytes, relayed) = result?;
    if cache {
        let (key, bytes) = (url.to_string(), bytes.clone());
        spawn(async move { cache_file(&key, &bytes).await });
    }
    Ok(Download { bytes, relayed, cached: false })
}

// --- Datasets in the shapes the synthesis takes ---

/// Upstream `sofa_normalise_source_positions`: spherical degrees, azimuth 0 to 360,
/// elevation -90 to 90.
pub fn normal_positions(raw: &[f64], kind: &str, units: &str, count: usize) -> Vec<f64> {
    if raw.len() < count * 3 {
        return raw.to_vec();
    }
    raw[..count * 3].chunks_exact(3).flat_map(|p| {
        let clean = |v: f64| if v.is_nan() { 0.0 } else { v };
        let (mut az, mut el, mut r) = (clean(p[0]), clean(p[1]), clean(p[2]));
        if kind.contains("cartesian") {
            let (x, y, z) = (az, el, r);
            r = (x * x + y * y + z * z).sqrt();
            az = y.atan2(x).to_degrees();
            el = if r > 0.0 { (z / r).clamp(-1.0, 1.0) } else { 0.0 }.asin().to_degrees();
        } else if units.contains("rad") {
            az = az.to_degrees();
            el = el.to_degrees();
        }
        az = az.rem_euclid(360.0);
        if (az - 360.0).abs() < 1e-9 {
            az = 0.0;
        }
        [az, el.clamp(-90.0, 90.0), r]
    }).collect()
}

pub async fn parse_sofa(source: &J, name: &str) -> R {
    let sofa = cores::parse_sofa(source, name).await;
    cores::collect_soon(); // the decoder's memory
    sofa
}

/// A precompiled listener: `[1, 25, 72, 2, 256]`, elevation -60 to 60 and azimuth in
/// steps of 5°, at 44.1 kHz, already equalized to the diffuse field.
fn listener_from_npy(npy: &J, name: &str) -> J {
    let shape: Vec<f64> = npy.get("shape").iter().map(|d| d.num()).collect();
    let [elevations, azimuths, ears, len] = if shape.len() == 5 { [shape[1], shape[2], shape[3], shape[4]] } else { [shape[0], shape[1], shape[2], shape[3]] };
    let step = if elevations > 1.0 { 120.0 / (elevations - 1.0) } else { 5.0 };
    let positions: Vec<f64> = (0..elevations as usize)
        .flat_map(|e| (0..azimuths as usize).flat_map(move |a| [a as f64 * 360.0 / azimuths, -60.0 + e as f64 * step, 1.0]))
        .collect();
    let values = npy.get("values");
    let ir = values.to::<Float32Array>().unwrap_or_else(|| Float32Array::new(&values.0));
    obj! {
        "name" => name, "fs" => 44100, "nMeasurements" => elevations * azimuths, "nReceivers" => ears, "irLen" => len,
        "irFlat" => ir, "sourcePositions" => Float64Array::from(positions.as_slice()), "delays" => NULL, "delayShape" => NULL,
        "ashPreprocessed" => true,
    }
}

/// The reverberation sector upstream uses for an azimuth.
pub fn sector(azimuth: f64, sectors: usize) -> usize {
    let az = azimuth.rem_euclid(360.0);
    match sectors {
        7 if !(15.0..=345.0).contains(&az) => 0,
        7 if az < 60.0 => 1,
        7 if az < 120.0 => 2,
        7 if az < 180.0 => 3,
        7 if az <= 240.0 => 4,
        7 if az <= 300.0 => 5,
        7 => 6,
        5 if !(15.0..=345.0).contains(&az) => 0,
        5 if az < 120.0 => 1,
        5 if az < 180.0 => 2,
        5 if az <= 240.0 => 3,
        5 => 4,
        n => {
            let step = (360.0 / n.max(1) as f64).trunc().max(1.0);
            let a = cores::round_half_even(az / step) * step;
            ((if a >= 360.0 { 0.0 } else { a } / step) as usize).min(n.max(1) - 1)
        }
    }
}

/// A room: `[1, 7, 2, N]` at 44.1 kHz, sectors by ears.
fn room_from_npy(npy: &J) -> J {
    let shape: Vec<usize> = npy.get("shape").iter().map(|d| d.num() as usize).collect();
    let n = shape.len();
    let (sources, ears) = match n {
        4.. => (shape[1], shape[2]),
        3 => (shape[0], shape[1]),
        _ => (1, 2),
    };
    let frames = shape[n - 1];
    let values = npy.get("values");
    let part = |source: usize, ear: usize| -> Float32Array {
        let at = ((source * ears + ear.min(ears - 1)) * frames) as u32;
        let row = Float32Array::new_with_length(frames as u32);
        row.set(&values.call("subarray", args![at, at + frames as u32]).0, 0);
        row
    };
    let sectors: J = (0..sources).map(|s| arr![part(s, 0), part(s, 1)]).collect();
    // The speakers at ±30°.
    let (left, right) = (sectors.idx(sector(30.0, sources)), sectors.idx(sector(-30.0, sources)));
    obj! { "fs" => 44100, "numFrames" => frames as u32, "fourCh" => arr![left.idx(0), left.idx(1), right.idx(0), right.idx(1)], "sectors" => sectors }
}

/// The correction of the listener's directions for `ash-host`; null for none.
pub fn direction_fix(choice: &str) -> J {
    match choice {
        "flip_azimuth" | "front_back" | "back_cw_start" | "left_start" | "right_start" | "invert_elevation" => choice.into(),
        _ => {
            let (kind, key, value) = match choice.strip_prefix("elevation_offset_") {
                Some(v) => ("elevation_offset", "el", v),
                None => match choice.strip_prefix("offset_") {
                    Some(v) => ("offset", "az", v),
                    None => return NULL,
                },
            };
            match value.replace('m', "-").parse::<f64>() {
                Ok(v) => obj! { "kind" => kind, key => v },
                Err(_) => NULL,
            }
        }
    }
}

/// Index of the measured direction nearest to the wanted one. As upstream, the fix
/// is applied to the wanted angles and azimuths do not wrap.
pub fn nearest_direction(positions: &[f64], azimuth: f64, elevation: f64, choice: &str) -> usize {
    let (mut az, mut el) = (azimuth, elevation);
    let turn = |a: f64| a.rem_euclid(360.0);
    match choice {
        "flip_azimuth" => az = turn(-az),
        "front_back" => az = turn(az + 180.0),
        "back_cw_start" => az = turn(-turn(az + 180.0)),
        "left_start" => az = turn(az + 90.0),
        "right_start" => az = turn(az - 90.0),
        "invert_elevation" => el = -el,
        _ => {
            let fix = direction_fix(choice);
            if fix.get("az").some() {
                az = turn(az + fix.f64("az"));
            }
            el += fix.f64_or("el", 0.0);
        }
    }
    el = el.clamp(-90.0, 90.0);
    let far = |p: &[f64]| (p[0] - az).powi(2) + (p[1] - el).powi(2);
    let mut best = (f64::INFINITY, 0);
    for (i, p) in positions.chunks_exact(3).enumerate() {
        if far(p) < best.0 {
            best = (far(p), i);
        }
    }
    best.1
}

// --- What a generation gives back and loads again (idle memory) ---

/// The big part of a listener or room file goes; it is loaded again when needed.
pub fn release_ir(sofa: &J) {
    if sofa.bool("ashParsedKey") || sofa.str("loadedListenerKey").starts_with("user|") {
        sofa.set("irFlat", NULL);
    }
}

pub async fn ensure_ir(sofa: J) -> J {
    if !sofa.truthy() || sofa.bool("irFlat") {
        return sofa;
    }
    let _loading = Loading::new();
    let mut found = match sofa.get("ashParsedKey").0.as_string() {
        Some(key) => parsed(&key).await,
        None => None,
    };
    if found.is_none() {
        let file = persist::get("files", "userSofa").await.get("files").idx(0);
        if file.truthy() && file.get("name") == sofa.get("name") {
            found = parse_sofa(&file.get("blob"), &file.str("name")).await.ok();
        }
    }
    if let Some(found) = found {
        sofa.set("irFlat", found.get("irFlat"));
        if !sofa.bool("sourcePositions") {
            sofa.set("sourcePositions", found.get("sourcePositions"));
        }
        return sofa;
    }
    if ash().get("loadedListenerSofa") == sofa && text_value("ashListenerTypeSelect") != "user_sofa" {
        load_listener().await;
        let loaded = ash().get("loadedListenerSofa");
        if loaded.bool("irFlat") {
            return loaded;
        }
    }
    sofa
}

pub async fn ensure_sectors(room: J) -> J {
    if let (true, false, Some(key)) = (room.truthy(), room.bool("sectors"), room.get("ashParsedKey").0.as_string()) {
        if let Some(found) = parsed(&key).await {
            room.set("sectors", found.get("sectors"));
            if !room.bool("channels") {
                room.set("channels", found.get("fourCh"));
            }
        }
    }
    room
}

pub fn release_sectors(room: &J) {
    if room.bool("sectors") && room.bool("ashParsedKey") {
        room.set("sectors", NULL);
    }
}

/// Copy new datasets into the memory shared with the workers, before a generation.
fn stage() {
    let ash = ash();
    if let Err(e) = ash_host::stage_sources(&ash.get("loadedRoomIr").0, &ash.get("loadedListenerSofa").0) {
        warn("ASH dataset staging failed:", &e);
    }
    ash_synth::schedule_release(ash_synth::KEEP_MS);
}

// --- Catalog and selects ---

fn built_in() -> (J, J) {
    let spaces = app_core::assets::spaces_text().and_then(|t| parse_json(&t).ok()).unwrap_or(arr![]);
    let expand = |human: bool| -> J {
        let groups: Value = app_core::assets::datasets_text(human).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let groups: Vec<Value> = groups.as_array().into_iter().flatten().map(|g| {
            let listeners: Vec<Value> = g["items"].as_array().into_iter().flatten().map(|i| json!({
                "id": i[0], "name": i[1], "url": i[2].as_str().unwrap_or(""), "urlAlt": i[3].as_str().unwrap_or(""),
                "npyPath": i[4].as_str().unwrap_or(""), "flipPolarity": i[5] == json!(true) || i[5] == json!(1),
            })).collect();
            json!({ "id": g["id"], "name": g["name"], "listeners": listeners })
        }).collect();
        from_value(&Value::Array(groups))
    };
    (spaces, obj! { "dummy" => expand(false), "human" => expand(true) })
}

fn count_listeners(datasets: &J) -> usize {
    ["dummy", "human"].iter().flat_map(|k| datasets.get(k).iter().collect::<Vec<_>>()).map(|d| d.get("listeners").len()).sum()
}

fn use_catalog(spaces: J, datasets: J) {
    let ash = ash();
    ash.set("spaces", spaces);
    ash.set("datasets", datasets);
    ash.set("catalogLoaded", true);
    fill_spaces();
    fill_datasets();
}

/// The catalog that comes with the page is the pinned commit's, entry for entry.
fn use_built_in() {
    let (spaces, datasets) = built_in();
    text_of("ashSyncBadge", &format!("Saved catalog (v4.2.2): {} spaces, {} listeners", spaces.len(), count_listeners(&datasets)));
    use_catalog(spaces, datasets);
}

fn category(name: &str, col1: &str, col2: &str) -> &'static str {
    let (name, col1, col2) = (name.to_lowercase(), col1.to_lowercase(), col2.to_lowercase());
    let any = |words: &[&str]| words.iter().any(|w| name.contains(w));
    if any(&["anechoic"]) || col1.contains("anechoic") {
        "anechoic"
    } else if any(&["studio", "control", "broadcast"]) {
        "studio"
    } else if any(&["listening", "living", "small", "treated", "bedroom", "tatami", "car interior"]) {
        "listening"
    } else if any(&["lab", "booth"]) {
        "lab"
    } else if any(&["hall", "auditorium", "opera", "theatre", "theater", "church", "cathedral", "chapel", "atrium", "foyer", "concert", "symphony", "large"]) {
        "hall"
    } else if any(&["conference", "seminar", "office", "meeting", "lecture", "classroom", "school"]) {
        "office"
    } else if col2.contains("outdoor") || any(&["outdoor", "forest", "courtyard", "tennis", "park", "street"]) {
        "outdoor"
    } else {
        "other"
    }
}

/// Rows of an upstream table as `{column: text}`.
async fn table(path: &str, columns: &str) -> R<Vec<Value>> {
    let bytes = js_sys::Uint8Array::new(&download(&repo(path), false).await?.bytes.0).to_vec();
    let rows: Value = serde_json::from_str(&app_core::csv::csv_json(&String::from_utf8_lossy(&bytes), columns)).unwrap_or_default();
    match rows {
        Value::Array(rows) if !rows.is_empty() => Ok(rows),
        _ => Err(error(&format!("{path} has no rows"))),
    }
}

async fn sync_catalog() -> R<()> {
    text_of("ashSyncBadge", "Syncing ShanonPearce/ASH-Toolset CSV catalogs...");
    let (spaces, datasets) = built_in();
    // Precompiled files are listed only in the built-in catalog.
    let mut files: HashMap<String, String> = HashMap::new();
    for kind in ["dummy", "human"] {
        for listener in datasets.get(kind).iter().flat_map(|d| d.get("listeners").iter().collect::<Vec<_>>()) {
            files.insert(listener.str("id"), listener.str("npyPath"));
        }
    }
    let version = match download(&repo("metadata.json"), false).await {
        Ok(d) => {
            let text = String::from_utf8_lossy(&js_sys::Uint8Array::new(&d.bytes.0).to_vec()).into_owned();
            serde_json::from_str::<Value>(&text).ok().and_then(|v| v["version"].as_str().map(|v| format!("v{v}")))
        }
        Err(_) => None,
    };
    let rooms = table("data/interim/reverberation/reverberation_metadata_v3.csv",
        "id,name_gui,ghub_link,collection_1,collection_2,meas_rt60,f_crossover,order_crossover,fade_start,low_rt60").await;
    let spaces = match rooms {
        Err(_) => spaces,
        Ok(rows) => {
            let mut list: Vec<Value> = rows.iter().filter_map(|r| {
                let t = |k: &str| r[k].as_str().unwrap_or("");
                let n = |k: &str| t(k).trim().parse::<f64>().unwrap_or(0.0);
                let id = Some(t("id")).filter(|id| !id.is_empty())?;
                let name = if t("name_gui").is_empty() { id } else { t("name_gui") };
                let path = Some(repo_path(t("ghub_link"))).filter(|p| !p.is_empty() && id != "AS-148" && t("collection_1").to_lowercase() != "anechoic");
                Some(json!({
                    "id": id, "code": id, "name": name, "category": category(name, t("collection_1"), t("collection_2")),
                    "col1": t("collection_1"), "col2": t("collection_2"), "rt60": round(n("meas_rt60")) / 1000.0,
                    // 0 switches the sub off, as upstream: never invent another.
                    "fCrossover": n("f_crossover").trunc(), "orderCrossover": if n("order_crossover") >= 1.0 { n("order_crossover").trunc() } else { 9.0 },
                    "fadeStart": n("fade_start"), "lowRt60": t("low_rt60").eq_ignore_ascii_case("yes"), "path": path,
                }))
            }).collect();
            list.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
            from_value(&Value::Array(list))
        }
    };
    let listeners = table("data/interim/hrir/hrir_metadata.csv", "id,name_gui,name_short,dataset,url,url_alternative,flip_polarity,hrtf_type").await;
    let datasets = match listeners {
        Err(_) => datasets,
        Ok(rows) => {
            let mut groups: [Vec<(String, Vec<Value>)>; 2] = Default::default();
            for r in &rows {
                let t = |k: &str| r[k].as_str().unwrap_or("");
                let first = |keys: &[&str]| keys.iter().map(|k| t(k)).find(|v| !v.is_empty()).unwrap_or("").to_string();
                let id = first(&["name_short", "name_gui", "id"]);
                let set = Some(t("dataset")).filter(|d| !d.is_empty()).unwrap_or("Other");
                let item = json!({
                    "id": id, "name": first(&["name_gui", "name_short", "id"]),
                    "url": if t("url").starts_with("N/A") { "" } else { t("url") },
                    "urlAlt": if t("url_alternative").contains("drive.google.com") { "" } else { t("url_alternative") },
                    "npyPath": files.get(&id).cloned().unwrap_or_default(), "flipPolarity": t("flip_polarity").eq_ignore_ascii_case("yes"),
                });
                let group = &mut groups[t("hrtf_type").to_lowercase().contains("human") as usize];
                match group.iter_mut().find(|g| g.0 == set) {
                    Some(g) => g.1.push(item),
                    None => group.push((set.into(), vec![item])),
                }
            }
            let [dummy, human] = groups.map(|g| from_value(&Value::Array(g.into_iter()
                .map(|(id, l)| json!({ "id": id, "name": format!("{id} ({})", l.len()), "listeners": l })).collect())));
            obj! { "dummy" => dummy, "human" => human }
        }
    };
    let (rooms, people) = (spaces.len(), count_listeners(&datasets));
    use_catalog(spaces, datasets);
    text_of("ashSyncBadge", &format!("Synced ASH-Toolset {} ({rooms} spaces, {people} SOFA/HRIRs)", version.unwrap_or("latest".into())));
    toast::show(&format!("Catalog synced ({rooms} rooms, {people} listeners)."), "success", None);
    Ok(())
}

/// The one Sync downloads the tables.
pub fn sync() {
    spawn(async {
        let lock = CATALOG.with(Rc::clone);
        let _one = lock.lock().await;
        if let Err(e) = sync_catalog().await {
            warn("ASH catalog not synced:", &e);
            use_built_in();
        }
    });
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

pub fn fill_spaces() {
    let (wanted, select) = (text_value("ashSpaceCategorySelect"), id("ashSpaceSelect"));
    let before = select.str("value");
    let shown: Vec<J> = ash().get("spaces").iter().filter(|s| match wanted.strip_prefix("col:") {
        Some(c) => s.str("col1") == c || s.str("col2") == c,
        None => wanted == "all" || s.str("category") == wanted,
    }).collect();
    select.set("innerHTML", shown.iter().map(|s| {
        let (code, rt60, name) = (s.str("id"), s.f64_or("rt60", 0.0), s.str("name"));
        let name = name.trim_end().strip_suffix(code.as_str()).and_then(|n| n.trim_end().strip_suffix('-')).map_or(name.as_str(), str::trim_end);
        let decay = if rt60 > 0.0 { format!(" (RT60 ~{}s)", fix(rt60, 2)) } else { String::new() };
        format!(r#"<option value="{0}" data-category="{1}">{0} — {2}{decay}</option>"#, escape(&code), escape(&s.str("category")), escape(name))
    }).collect::<String>());
    // Upstream starts with the first room.
    let keep = shown.iter().any(|s| s.str("id") == before);
    if let Some(first) = shown.first() {
        select.set("value", if keep { before } else { first.str("id") });
    }
    win().call("syncSpatialRooms", &[]);
}

/// Datasets of the listener type chosen.
pub fn datasets() -> J {
    ash().get("datasets").get(if text_value("ashListenerTypeSelect") == "human" { "human" } else { "dummy" })
}

fn chosen_dataset() -> J {
    let (list, wanted) = (datasets(), text_value("ashDatasetSelect"));
    let found = list.iter().find(|d| d.str("id") == wanted);
    found.unwrap_or_else(|| list.idx(0))
}

pub fn chosen_listener() -> Option<J> {
    chosen_dataset().get("listeners").idx(text_value("ashListenerSelect").parse().ok()?).opt()
}

pub fn fill_datasets() {
    let kind = text_value("ashListenerTypeSelect");
    let own = kind == "user_sofa";
    id("ashDatasetWrap").class("hidden", own);
    id("ashListenerSelectWrap").class("hidden", own);
    id("ashUserSofaWrap").class("hidden", !own);
    if own {
        return;
    }
    let select = id("ashDatasetSelect");
    let before = select.str("value");
    let list: Vec<J> = datasets().iter().collect();
    select.set("innerHTML", list.iter().map(|d| format!(r#"<option value="{}">{}</option>"#, escape(&d.str("id")), escape(&d.str("name")))).collect::<String>());
    let has = |id: &str| list.iter().any(|d| d.str("id") == id);
    // Upstream's default listener is in MMHR.
    if has(&before) {
        select.set("value", before);
    } else if kind == "dummy" && has("MMHR") {
        select.set("value", "MMHR");
    }
    fill_listeners();
}

pub fn fill_listeners() {
    let kind = text_value("ashListenerTypeSelect");
    if kind == "user_sofa" {
        return;
    }
    let (dataset, select) = (chosen_dataset(), id("ashListenerSelect"));
    let list: Vec<J> = dataset.get("listeners").iter().collect();
    if list.is_empty() {
        select.set("innerHTML", r#"<option value="">No listeners in dataset</option>"#);
        return;
    }
    let before = select.str("value");
    select.set("innerHTML", list.iter().enumerate().map(|(i, l)| format!(r#"<option value="{i}">{}</option>"#, escape(&l.str("name")))).collect::<String>());
    if before.parse::<usize>().is_ok_and(|i| i < list.len()) {
        select.set("value", before);
    } else if kind == "dummy" && dataset.str("id") == "MMHR" {
        if let Some(i) = list.iter().position(|l| l.str("id") == "MMHR-B&K-4128C") {
            select.set("value", i.to_string());
        }
    }
}

/// Set room and listener without announcing it.
pub fn choose(space: Option<&str>, kind: &str, dataset: &str, listener: &str) -> R<()> {
    if let Some(space) = space {
        id("ashSpaceCategorySelect").set("value", "all");
        fill_spaces();
        id("ashSpaceSelect").set("value", space);
        if text_value("ashSpaceSelect") != space {
            return Err(error(&format!("Space {space} not selectable")));
        }
        if own_room().is_some() {
            ash().set("loadedRoomIr", NULL); // or it would be used instead
        }
    }
    if kind.is_empty() {
        return Ok(());
    }
    id("ashListenerTypeSelect").set("value", kind);
    fill_datasets();
    if kind == "user_sofa" {
        return Ok(());
    }
    id("ashDatasetSelect").set("value", dataset);
    fill_listeners();
    let i = chosen_dataset().get("listeners").iter().position(|l| l.str("id") == listener);
    let i = i.ok_or_else(|| error(&format!("Listener {listener} not found")))?;
    id("ashListenerSelect").set("value", i.to_string());
    Ok(())
}

pub fn space(code: &str) -> Option<J> {
    let spaces = ash().get("spaces");
    let found = spaces.iter().find(|s| s.str("id") == code);
    found
}

/// Automatic crossover: the room's own, verbatim (0 switches the sub off).
pub fn sync_crossover() {
    if checked("ashLfAutoCheck") {
        let hz = space(&text_value("ashSpaceSelect")).map_or(0.0, |s| s.f64_or("fCrossover", 0.0));
        id("ashLfXoverSlider").set("value", num_text(hz));
        text_of("ashLfXoverVal", &format!("{hz} Hz"));
    }
}

// --- Loading the chosen room and listener ---

/// The uploaded room in use, if any: it has no catalog id. It stays until another
/// room is chosen or it is unloaded.
pub fn own_room() -> Option<J> {
    ash().get("loadedRoomIr").opt().filter(|r| !r.bool("id"))
}

/// The room in use, for keys and labels.
pub fn room_label() -> String {
    own_room().map_or_else(|| text_value("ashSpaceSelect"), |r| r.str("name"))
}

/// Read an uploaded room, after a catalog room that is still loading.
pub async fn use_own_room(blob: &J, name: &str) -> R<()> {
    let lock = ROOM_LOAD.with(Rc::clone);
    let _one = lock.lock().await;
    persist::load_room(blob, name).await
}

/// Back to the catalog, for this visit and the next; whether there was an upload.
pub fn forget_own_room() -> bool {
    persist::keep_files("customRoom", &arr![], NULL);
    let own = own_room().is_some();
    if own {
        ash().set("loadedRoomIr", NULL);
        text_of("ashRoomStatusPill", "Not loaded");
        files::sync_room_slot();
    }
    own
}

pub async fn load_room() {
    sync_crossover();
    let lock = ROOM_LOAD.with(Rc::clone);
    let _one = lock.lock().await;
    let code = text_value("ashSpaceSelect");
    // A generation right after a change waits for that change's load.
    let loaded = ash().get("loadedRoomIr");
    if loaded.str("id") == code && ["channels", "sectors", "sofa"].iter().any(|k| loaded.bool(k)) {
        return;
    }
    read_room(space(&code)).await;
    files::sync_room_slot();
}

async fn read_room(space: Option<J>) {
    let _loading = Loading::new();
    let pill = |text: &str| text_of("ashRoomStatusPill", text);
    let room = |code: &str, name: &str, fs: J, rt60: f64| obj! { "id" => code, "name" => name, "fs" => fs, "rt60" => rt60, "channels" => NULL };
    let Some(space) = space else {
        ash().set("loadedRoomIr", room("AS-148", "Anechoic Chamber - AS-148", 44100.into(), 0.0));
        return pill("Anechoic (0.00s)");
    };
    let (code, name, rt60) = (space.str("id"), space.str("name"), space.f64_or("rt60", 0.0));
    let make = |fs: J| room(&code, &name, fs, rt60);
    let path = space.str("path");
    if path.is_empty() || rt60 <= 0.0 {
        ash().set("loadedRoomIr", make(44100.into()));
        return pill(if rt60 > 0.0 { "No room file" } else { "Anechoic (0.00s)" });
    }
    let path = repo_path(&path);
    let url = String::from(js_sys::encode_uri(&if path.starts_with("http") { path.to_string() } else { repo(path) }));
    pill("Fetching room...");
    let fetch = || download_shown(&url, true, Some(format!("room {code}")));
    let read = async {
        let lower = url.to_lowercase();
        if lower.ends_with(".npy") {
            let key = format!("room|{url}|v1");
            let data = match parsed(&key).await {
                Some(data) => data,
                None => {
                    let data = room_from_npy(&cores::parse_npy(fetch().await?.bytes).await?);
                    store_parsed(&key, &data);
                    data
                }
            };
            let room = make(data.get("fs"));
            room.set("channels", data.get("fourCh"));
            room.set("isAshNpy", true);
            room.set("sectors", data.get("sectors").or(NULL));
            room.set("ashParsedKey", key);
            R::Ok((room, format!("ASH NPY ({} smp)", data.f64("numFrames"))))
        } else if lower.ends_with(".sofa") {
            let key = format!("roomsofa|{url}|v1");
            let sofa = match parsed(&key).await {
                Some(sofa) => sofa,
                None => {
                    let sofa = parse_sofa(&fetch().await?.bytes, &name).await?;
                    store_parsed(&key, &sofa);
                    sofa
                }
            };
            sofa.set("ashParsedKey", key);
            let room = make(sofa.get("fs"));
            let pill = format!("SOFA Room ({} pts)", sofa.f64("nMeasurements"));
            room.set("sofa", sofa);
            Ok((room, pill))
        } else {
            let wav = brir::parse_wav(fetch().await?.bytes).await?;
            let room = make(wav.get("sampleRate"));
            room.set("channels", wav.get("fourCh"));
            Ok((room, format!("WAV Room ({} smp)", wav.f64("numFrames"))))
        }
    };
    match read.await {
        Ok((room, text)) => {
            ash().set("loadedRoomIr", room);
            stage();
            pill(&text);
        }
        Err(e) => {
            // A generation refuses a room without data.
            warn("Room not loaded:", &e);
            ash().set("loadedRoomIr", make(44100.into()));
            pill("Room fetch failed");
        }
    }
}

fn describe(sofa: &J) -> String {
    format!("{} | {} dirs × {} ears × {} smp @ {} Hz", sofa.str("name"), sofa.f64("nMeasurements"), sofa.f64("nReceivers"), sofa.f64("irLen"), sofa.f64("fs"))
}

pub fn show_own_listener(sofa: &J) {
    text_of("ashListenerStatusPill", &format!("User SOFA ({} smp)", sofa.f64("irLen")));
    text_of("ashSofaMetaBox", &format!("User SOFA: {}", describe(sofa)));
}

/// Use a listener from the user's own file.
pub fn use_own_listener(sofa: &J, file: &str) {
    mark_own(sofa, file);
    ash().set("loadedListenerSofa", sofa);
    show_own_listener(sofa);
    ash_synth::schedule_release(ash_synth::KEEP_MS);
}

pub fn mark_own(sofa: &J, file: &str) {
    sofa.set("loadedListenerKey", format!("user|{file}"));
    sofa.set("loadedKind", "sofa");
}

/// The uploaded listener, from the copy kept in the browser.
pub async fn load_own_listener() {
    let lock = USER_LOAD.with(Rc::clone);
    let _one = lock.lock().await;
    if ash().at("loadedListenerSofa.loadedListenerKey").text().starts_with("user|") {
        return;
    }
    let file = persist::get("files", "userSofa").await.get("files").idx(0);
    if file.truthy() {
        let _loading = Loading::new();
        let name = file.str("name");
        match parse_sofa(&file.get("blob"), &name).await {
            Ok(sofa) => use_own_listener(&sofa, &name),
            Err(e) => toast(&format!("Saved listener SOFA could not be read: {}", message(&e)), "error"),
        }
    }
}

pub async fn load_listener() {
    if text_value("ashListenerTypeSelect") == "user_sofa" {
        return load_own_listener().await;
    }
    let Some(listener) = chosen_listener() else { return };
    let (code, name, flip) = (listener.str("id"), listener.str("name"), listener.bool("flipPolarity"));
    let (pill, info) = (|t: &str| text_of("ashListenerStatusPill", t), |t: &str| text_of("ashSofaMetaBox", t));
    // Upstream builds from the SOFA files, but for the precompiled listeners.
    let mut sources: Vec<(&str, String)> = Vec::new();
    if !precompiled(&code) {
        sources.extend([listener.str("url"), listener.str("urlAlt")].into_iter().filter(|u| !u.is_empty()).map(|u| ("sofa", u)));
    }
    if listener.bool("npyPath") {
        sources.push(("npy", repo(&listener.str("npyPath"))));
    }
    if sources.is_empty() {
        pill("External Dataset");
        info(&format!("{name}: No direct SOFA/NPY URL — upload a local .sofa file."));
        return ash().set("loadedListenerSofa", NULL);
    }
    let _loading = Loading::new();
    pill("Fetching SOFA...");
    info(&format!("Downloading {name}..."));
    let mut last = NULL;
    for (kind, url) in sources {
        let url = String::from(js_sys::encode_uri(&url));
        let key = format!("listener|{url}|{kind}|{}|v1", flip as u8);
        match read_listener(kind, &url, &key, &name, flip).await {
            Ok(sofa) => {
                sofa.set("loadedKind", kind);
                sofa.set("loadedListenerKey", format!("{code}|{kind}"));
                sofa.set("ashParsedKey", key);
                ash().set("loadedListenerSofa", &sofa);
                stage();
                let tag = kind.to_uppercase();
                let origin = match kind { "sofa" => "SOFA build", _ if precompiled(&code) => "precompiled NPY (gdrive-high)", _ => "precompiled NPY" };
                pill(&format!("{tag} Loaded ({} smp)", sofa.f64("irLen")));
                info(&format!("{tag} Loaded: {} | {origin}{}{}", describe(&sofa),
                    if sofa.bool("loadedViaProxy") { " via CORS proxy" } else { "" }, if flip { " | polarity flipped" } else { "" }));
                return;
            }
            Err(e) => last = J(e),
        }
    }
    pill("SOFA Fetch Failed");
    info(&format!("Could not fetch {name} ({}). Generation is blocked — set a CORS proxy in Advanced Settings or upload the .sofa locally.", message(&last.0)));
    ash().set("loadedListenerSofa", NULL);
}

async fn read_listener(kind: &str, url: &str, key: &str, name: &str, flip: bool) -> R {
    let (sofa, relayed, cached) = match parsed(key).await {
        Some(sofa) => (sofa, false, true),
        None => {
            let file = download_shown(url, true, Some(format!("listener {name}"))).await?;
            let sofa = if kind == "npy" {
                listener_from_npy(&cores::parse_npy(file.bytes).await?, name)
            } else {
                parse_sofa(&file.bytes, name).await?
            };
            if flip {
                flip_polarity(&sofa.get("irFlat"));
            }
            store_parsed(key, &sofa);
            (sofa, file.relayed, file.cached)
        }
    };
    if flip {
        sofa.set("catalogFlipApplied", true);
    }
    sofa.set("loadedViaProxy", relayed);
    sofa.set("loadedFromCache", cached);
    sofa.set("ashPreprocessed", kind == "npy");
    Ok(sofa)
}

/// In pieces: a listener takes up to 40 MB.
fn flip_polarity(ir: &J) {
    let Some(ir) = ir.to::<Float32Array>() else { return };
    let mut part = vec![0.0f32; 65536];
    for at in (0..ir.length()).step_by(65536) {
        let view = ir.subarray(at, (at + 65536).min(ir.length()));
        let part = &mut part[..view.length() as usize];
        view.copy_to(part);
        super::simd::scale(part, -1.0);
        view.copy_from(part);
    }
}

// --- Filters (room target, headphone, loudness, sub) ---

/// Rows of an upstream .npy, all at 44.1 kHz. Held only while in use.
struct Matrix(J);

impl Matrix {
    fn row(&self, i: usize) -> Float64Array {
        let shape = self.0.get("shape");
        let n = shape.idx(shape.len() - 1).num() as u32;
        let at = i as u32 * n;
        let row = Float64Array::new_with_length(n);
        row.set(&self.0.get("values").call("subarray", args![at, at + n]).0, 0);
        row
    }
}

async fn read_matrix(path: &str) -> R<Rc<Matrix>> {
    if let Some(m) = MATRICES.with_borrow(|m| m.get(path)?.upgrade()) {
        return Ok(m);
    }
    let m = Rc::new(Matrix(cores::parse_npy(download(&repo(path), true).await?.bytes).await?));
    MATRICES.with_borrow_mut(|all| all.insert(path.into(), Rc::downgrade(&m)));
    Ok(m)
}

pub async fn matrix(path: &str) -> R {
    Ok(read_matrix(path).await?.0.clone())
}

const ROOM_TARGETS: &str = "flat ash harman hats toole rtings ash_low harman_low hats_low toole_low rtings_low \
    ash_flat_highs harman_flat_highs hats_flat_highs toole_flat_highs rtings_flat_highs \
    audioadvice3 audioadvice4 audioadvice5 nad harman4db harman6db harman8db stormlcr stormsurround \
    audioadvice3fh audioadvice4fh audioadvice5fh nadfh stormlcrfh stormsurroundfh";

/// Row in the upstream tables, counting their hidden rows too.
fn row_index(kind: &str, key: &str) -> Option<usize> {
    match kind {
        "room" => ROOM_TARGETS.split_whitespace().position(|k| k == key),
        "pinna" => Some(match key {
            "none" => 0,
            "ie" => 1,
            "oe" | "one" | "standard" => 2,
            "ffku" => 3,
            "ffavg" => 4,
            "oe37" => 5,
            "oe41" => 6,
            "rf" => 7,
            _ => return None,
        }),
        _ => Some(match key {
            "none" => 0,
            "ash_ie" => 1,
            "ash_oe" => 2,
            "iso100_50" | "low" => 3, // and the nearest rows for old saved names
            "iso100_75" => 4,
            "iso100" => 5,
            "iso80_50" | "mild" => 6,
            "iso80_75" => 7,
            "iso80" | "moderate" => 8,
            "ash_ie_red" => 9,
            "ash_oe_v37" => 10,
            _ => return None,
        }),
    }
}

/// One of the EQ filters. `null` for the two room targets that are not upstream's
/// (ash_synth.rs makes them of biquads).
pub async fn eq_filter(kind: &str, key: &str) -> R {
    if kind == "room" && key == "user" {
        return ash().get("userRoomTargetFir").opt().ok_or_else(|| error("User room target .npy not uploaded."));
    }
    let name = format!("{kind}|{key}");
    if let Some(row) = ROWS.with_borrow(|r| r.get(&name).cloned()) {
        return Ok(row.into());
    }
    let Some(i) = row_index(kind, key) else {
        return if kind == "room" { Ok(NULL) } else { Err(error(&format!("Unknown {kind} filter: {key}"))) };
    };
    let row = read_matrix(match kind {
        "room" => "data/interim/room_targets/room_targets_firs.npy",
        "pinna" => "data/interim/headphone_comp/headphone_ear_comp_dataset.npy",
        _ => "data/interim/loudness_comp/loudness_comp_dataset.npy",
    }).await?.row(i);
    ROWS.with_borrow_mut(|r| r.insert(name, row.clone()));
    Ok(row.into())
}

/// Both ears of a low-frequency response.
pub async fn sub_response(key: &str) -> R {
    if key == "user" {
        return ash().get("userSubChs").opt().ok_or_else(|| error("User LF-extension .npy not uploaded."));
    }
    if let Some(held) = LF.with_borrow(|l| l.as_ref().filter(|l| l.0 == key).map(|l| l.1.clone())) {
        return Ok(held);
    }
    let letter = key.strip_prefix("resp_").unwrap_or(key);
    if letter.len() != 1 || !("a"..="p").contains(&letter) {
        return Err(error(&format!("Unknown LF-extension key: {key}")));
    }
    let m = read_matrix(&format!("data/interim/lf_brir/lf_brir_dataset_{letter}.npy")).await?;
    let values = m.0.get("values");
    let n = values.len() as u32 / 2;
    let ear = |c: u32| Float64Array::new(&values.call("subarray", args![c * n, (c + 1) * n]).0);
    let ears = arr![ear(0), ear(1)];
    LF.set(Some((key.into(), ears.clone())));
    Ok(ears)
}

/// The headphone's bass roll-off compensation; a single tap when off, as upstream.
pub async fn rolloff_filter(on: bool) -> R {
    if !on {
        return Ok(Float64Array::from([1.0].as_slice()).into());
    }
    if let Some(row) = ROWS.with_borrow(|r| r.get("rolloff").cloned()) {
        return Ok(row.into());
    }
    let wav = cores::decode_wav(download(&repo("data/interim/low_frequency_roll-off_compensation.wav"), true).await?.bytes).await?;
    let row = Float64Array::new(&wav.get("channels").idx(0).0);
    ROWS.with_borrow_mut(|r| r.insert("rolloff".into(), row.clone()));
    Ok(row.into())
}

pub fn release_caches() {
    LF.set(None);
}

pub fn init_state() {
    win().set("ashState", obj! {
        "catalogLoaded" => false, "spaces" => arr![], "datasets" => obj! { "dummy" => arr![], "human" => arr![] },
        "loadedRoomIr" => NULL, "loadedListenerSofa" => NULL, "userRoomTargetFir" => NULL, "userSubChs" => NULL,
    });
}

pub fn init() {
    use_built_in();
    id("ashSpaceSelect").set("value", "AS-148"); // the anechoic room, until one is chosen
    sync_crossover();
    expose_async("fetchSelectedRoomFile", |_| async {
        load_room().await;
        DONE
    });
    expose_async("fetchSelectedListenerSofa", |_| async {
        load_listener().await;
        DONE
    });
    expose_async("fetchAshEqFir", |[kind, key, ..]| async move { eq_filter(&kind.text(), &key.text()).await.map(Into::into) });
    expose_async("fetchAshLfBrir", |[key, ..]| async move { sub_response(&key.text()).await.map(Into::into) });
    let index = J::object();
    for (i, key) in ROOM_TARGETS.split_whitespace().enumerate() {
        index.set(key, i as u32);
    }
    win().set("ASH_ROOM_TARGET_FIR_INDEX", index);
}

#[cfg(test)]
mod tests {
    use super::{times, Part, Progress};

    #[test]
    fn times_are_short() {
        assert_eq!(times(0.0, 94.6), "fetch 0 ms · render 95 ms");
        assert_eq!(times(1240.0, 999.7), "fetch 1.24 s · render 1.00 s");
    }

    #[test]
    fn a_download_says_what_and_how_much() {
        let part = |what: &str, received, total| Part { id: 0, what: what.into(), received, total };
        assert!(Progress::of(&[]).is_none());
        let p = Progress::of(&[part("room AS-036", 1.5e6, 6e6)]).unwrap();
        assert_eq!((p.what.as_str(), p.size.as_str(), p.share), ("Downloading room AS-036…", "1.5 of 6.0 MB (25%)", Some(0.25)));
        let p = Progress::of(&[part("r", 0.0, 0.0)]).unwrap();
        assert_eq!((p.size.as_str(), p.share), ("connecting", Some(0.0)));
        // Without a size, or with that of the compressed file, there is no share.
        assert_eq!(Progress::of(&[part("r", 1.5e6, 0.0)]).unwrap().size, "1.5 MB");
        assert_eq!(Progress::of(&[part("r", 3e6, 2e6)]).unwrap().share, None);
        let both = Progress::of(&[part("room A", 1e6, 2e6), part("listener B", 2e6, 4e6)]).unwrap();
        assert_eq!((both.what.as_str(), both.share), ("Downloading room A and listener B…", Some(0.5)));
    }
}
