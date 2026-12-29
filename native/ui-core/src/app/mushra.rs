//! Blind listening test (MUSHRA, ITU-R BS.1534): variations of the preset, of room and
//! listener, or of both, matched in loudness (ITU-R BS.1770) and shuffled.

use std::{cell::RefCell, collections::{HashMap, HashSet}, rc::Rc};

use app_core::mushra::{append_tuning_section, clone_preset_clean, score_band, variant_specs, SeededRng};
use ash_core::analyzer;
use serde_json::{json, Value};

use super::{ash_data as data, ash_synth as synth, brir, briq::{self, Source}, calc, controls, corrections, cores, engine::{self, audio_el}, export, files, graph, persist, state::{pchip, sample_rate, target, target_db, GRID_SIZE}, undo};
use crate::{args, js::*};

const KEYS: [&str; 12] = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L"];
const REF: &str = "REF";
/// Shown only during a test.
const DECK: [&str; 4] = ["mushraDeckGrid", "mushraListenRefBtn", "mushraRevealBtn", "mushraExitAuditionBtn"];

#[derive(Clone, Copy, PartialEq, Default)]
enum Mode {
    #[default]
    Eq,
    Room,
    Both,
}

impl Mode {
    fn name(self) -> &'static str {
        match self { Mode::Eq => "eq", Mode::Room => "brir", Mode::Both => "factorial" }
    }
}

#[derive(Clone)]
struct Listener {
    kind: String,
    dataset: String,
    dataset_name: String,
    id: String,
    name: String,
    sofa: J, // the user's own file
}

#[derive(Clone)]
struct Space {
    id: String,
    name: String,
    rt60: f64,
}

impl Space {
    fn read(s: &J) -> Space {
        Space { id: s.str("id"), name: s.str("name"), rt60: s.f64_or("rt60", 0.0) }
    }
}

/// A BRIR of the test. `combo`: what it was generated from.
struct Brir {
    id: String,
    label: String,
    file: String,
    channels: J,
    fs: f64,
    combo: Option<(Space, Listener)>,
}

impl Brir {
    fn detail(&self) -> String {
        match &self.combo {
            Some((s, l)) => format!("Room {} — {} (RT60 {}s) × Listener {} [{}]", s.id, s.name, fix(s.rt60, 2), l.id, l.dataset_name),
            None if self.id == "current" => "Currently loaded BRIR (hidden reference).".into(),
            None => format!("Uploaded BRIR: {} ({} smp @ {} Hz)", self.label, brir::locale(self.channels.idx(0).len() as f64), self.fs),
        }
    }

    fn source(&self, preset: &J) -> Source {
        Source { channels: self.channels.clone(), fs: self.fs, preset: preset.clone(), id: format!("mushra:{}", self.id) }
    }
}

struct Item {
    id: String,
    name: String,
    description: String,
    preset: Value,
    brir: Option<Rc<Brir>>,
}

struct Stimulus {
    item: Item,
    lufs: Option<f64>,
    gain_db: f64,
    score: f64,
}

#[derive(Clone)]
struct Combo {
    space: Space,
    listener: Listener,
}

impl Combo {
    fn key(&self) -> String {
        format!("{}|{}|{}|{}", self.space.id, self.listener.kind, self.listener.dataset, self.listener.id)
    }
    fn label(&self) -> String {
        format!("{} {} × {}", self.space.id, self.space.name, self.listener.name)
    }
}

#[derive(Default)]
struct Session {
    mode: Mode,
    active: bool,
    revealed: bool,
    audition: Option<String>,
    set: u32,
    preset: Value,
    brir: Option<Rc<Brir>>, // of the reference
    stimuli: Vec<Stimulus>,
    ref_lufs: Option<f64>,
    matching: bool,
    turn: u32,
    track: String,
    /// Loudness by set and track name: reference, then stimuli.
    measured: HashMap<(u32, String), Vec<f64>>,
    seed: Option<String>,
    draft: Vec<Combo>,
    files: Vec<J>,
    own: Option<J>,
    made: HashMap<String, Rc<Brir>>,
    cancel: bool,
}

thread_local!(static SESSION: RefCell<Session> = RefCell::default());

fn with<T>(f: impl FnOnce(&mut Session) -> T) -> T {
    SESSION.with_borrow_mut(f)
}

pub fn active() -> bool {
    with(|s| s.active)
}

pub fn auditioning() -> bool {
    with(|s| s.active && s.audition.is_some())
}

fn clear_decoded_tracks() {
    for t in engine().get("tracks").iter() {
        t.set("decodedBuffer", NULL);
    }
}

pub struct Audition {
    pub preset: J,
    pub source: Option<Source>,
    pub gain_db: f64,
}

/// What the engine plays instead of the state's chain.
pub fn audition() -> Option<Audition> {
    with(|s| {
        let key = s.audition.as_ref().filter(|_| s.active)?;
        let (preset, brir, gain_db) = if key == REF {
            (&s.preset, s.brir.as_ref(), 0.0)
        } else {
            let st = s.stimuli.get(KEYS.iter().position(|k| k == key)?)?;
            (&st.item.preset, st.item.brir.as_ref(), st.gain_db)
        };
        let preset = from_value(preset);
        Some(Audition { source: brir.map(|b| b.source(&preset)), preset, gain_db })
    })
}

fn status(text: &str) {
    text_of("mushraStatusBadge", text);
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

// --- Loudness ---

async fn decoded(track: &J) -> R {
    if !track.bool("decodedBuffer") {
        let bytes = controls::file_of(track).await?.ask("arrayBuffer", &[]).await?;
        track.set("decodedBuffer", engine::ensure()?.ask("decodeAudioData", args![bytes]).await?);
        // Large: only one is kept.
        for other in engine().get("tracks").iter().filter(|t| t != track) {
            other.set("decodedBuffer", NULL);
        }
    }
    Ok(track.get("decodedBuffer"))
}

async fn measure(track: J, preset: Value, brir: Option<Rc<Brir>>) -> R<f64> {
    let preset = from_value(&preset);
    let source = brir.map(|b| b.source(&preset));
    let rendered = briq::render_offline(&track, Some(preset), source).await?;
    let channels = crate::arr![rendered.call("getChannelData", args![0]), rendered.call("getChannelData", args![1])];
    cores::lufs(channels, rendered.f64("sampleRate")).await
}

type Report<'a> = &'a dyn Fn(usize, usize, &str);

/// Render and measure all stimuli on the current track, and match them to the
/// reference by a gain that the engine applies. `false` if superseded or failed.
async fn match_all(report: Report<'_>) -> bool {
    let Some(track) = controls::current() else { return false };
    let name = track.str("name");
    let turn = with(|s| {
        s.turn += 1;
        s.matching = true;
        s.ref_lufs = None;
        s.turn
    });
    let current = || with(|s| s.turn) == turn;
    let key = (with(|s| s.set), name.clone());
    let levels = match with(|s| s.measured.get(&key).cloned()) {
        Some(levels) => levels,
        None => {
            status(&format!("Measuring LUFS (ITU-R BS.1770) on \"{name}\"..."));
            let jobs: Vec<(&str, Value, Option<Rc<Brir>>)> = with(|s| {
                std::iter::once((REF, s.preset.clone(), s.brir.clone()))
                    .chain(s.stimuli.iter().zip(KEYS).map(|(st, k)| (k, st.item.preset.clone(), st.item.brir.clone())))
                    .collect()
            });
            let total = jobs.len();
            let all = async {
                let track = decoded(&track).await?;
                let mut levels = Vec::with_capacity(total);
                for (i, (label, preset, brir)) in jobs.iter().enumerate() {
                    status(&format!("Matching loudness (ITU-R BS.1770): {}/{total} ({label})...", i + 1));
                    report(i, total, label);
                    levels.push(measure(track.clone(), preset.clone(), brir.clone()).await?);
                    if !current() {
                        return Ok(None);
                    }
                }
                report(total, total, KEYS[total.saturating_sub(2)]);
                cores::collect_soon();
                R::Ok(Some(levels))
            };
            match all.await {
                Ok(Some(levels)) => levels,
                Ok(None) => return false,
                Err(e) => {
                    if current() {
                        with(|s| s.matching = false);
                        warn("LUFS matching failed:", &e);
                        toast(&format!("LUFS matching error: {}", message(&e)), "error");
                    }
                    return false;
                }
            }
        }
    };
    with(|s| {
        let reference = levels[0];
        for (st, &level) in s.stimuli.iter_mut().zip(&levels[1..]) {
            st.lufs = Some(level);
            // Silence cannot be matched.
            st.gain_db = if reference > -65.0 && level > -65.0 { (reference - level).clamp(-24.0, 24.0) } else { 0.0 };
        }
        s.ref_lufs = Some(reference);
        s.matching = false;
        s.track = name;
        s.measured.insert(key, levels);
    });
    show_status();
    engine::rebuild().await;
    if with(|s| s.active && s.revealed) {
        reveal();
    }
    true
}

/// For the track just chosen.
pub fn match_loudness() {
    spawn(async {
        match_all(&|_, _, _| {}).await;
    });
}

fn show_status() {
    let text = with(|s| {
        let key = s.audition.as_deref().unwrap_or(REF);
        let what = if key == REF { "REF".to_string() } else { format!("Stimulus {key}") };
        match s.ref_lufs {
            Some(l) => format!("Blind test — {what} · ITU-R BS.1770 ({} LUFS)", fix(l, 1)),
            None if s.matching => format!("Blind test — {what} · measuring LUFS..."),
            None => format!("Blind test — {what}"),
        }
    });
    status(&text);
}

// --- Stimuli ---

/// Where the preset's response is furthest above the target: `(dB, Hz)`.
fn worst_excess(preset: &Value) -> (f64, f64) {
    const N: usize = 256;
    let (fs, s) = (sample_rate(), state());
    let freqs: Vec<f64> = (0..N).map(|i| 20.0 * 1000f64.powf(i as f64 / (N - 1) as f64)).collect();
    let mut ears: [Vec<f64>; 2] = ["iemPointsL", "iemPointsR"].map(|k| {
        let points: Vec<(f64, f64)> = s.get(k).iter().map(|p| (p.f64("f"), p.f64("db"))).collect();
        pchip(&points, &freqs)
    });
    let num = |v: &Value| v.as_f64().unwrap_or(0.0);
    let mut on = true;
    let mut reverb = None;
    for stage in preset["pipeline"].as_array().into_iter().flatten() {
        let p = &stage["parameters"];
        if stage["name"] == "Section" {
            on = stage["enabled"] != json!(false);
            continue;
        }
        let enabled = on && stage["enabled"] == json!(true);
        if stage["name"] == "IR Reverb" && reverb.is_none() {
            reverb = Some((enabled, p["dw"].as_f64().unwrap_or(0.0).clamp(-96.0, 12.0)));
        }
        if !enabled {
            continue;
        }
        let mut add = |ear: usize, db: &dyn Fn(usize) -> f64| ears[ear].iter_mut().enumerate().for_each(|(i, v)| *v += db(i));
        match stage["name"].as_str() {
            Some("Volume") => (0..2).for_each(|e| add(e, &|_| num(&p["vl"]))),
            Some("Tilt EQ") => {
                let (slope, pivot) = (num(&p["sl"]), if num(&p["f0"]) >= 1.0 { num(&p["f0"]) } else { 1000.0 });
                if slope.abs() > 1e-6 {
                    let shelves = [28.0, 79.0, 224.0, 632.0, 1789.0, 5060.0, 14310.0].map(|f| analyzer::first_order_shelf(f, (1.5 * slope).clamp(-24.0, 24.0), fs));
                    let at = |f: f64| shelves.iter().map(|c| analyzer::eval_first_order_db(c[0], c[1], c[2], f, fs)).sum::<f64>();
                    let trim = (slope * (1000.0 / pivot).log2() - at(1000.0)).clamp(-36.0, 36.0);
                    let curve: Vec<f64> = freqs.iter().map(|&f| at(f) + trim).collect();
                    (0..2).for_each(|e| add(e, &|i| curve[i]));
                }
            }
            Some("15Band PEQ" | "PEQ") => {
                let mut sum = vec![num(&p["mg"]); N];
                for b in 0..15 {
                    let v = |k: &str| &p[format!("{k}{b}")];
                    let kind = match v("t").as_str().unwrap_or("pk") { "ls" => 1, "hs" => 2, "lp" => 3, "hp" => 4, "bp" => 5, "no" | "notch" => 6, "ap" => 7, _ => 0 };
                    let gain = if kind > 2 { 0.0 } else { num(v("g")) };
                    if v("e") == &json!(true) && (kind > 2 || gain.abs() >= 1e-6) {
                        let or = |k: &str, d: f64| Some(num(v(k))).filter(|x| *x != 0.0).unwrap_or(d);
                        let c = analyzer::design_biquad_rbj(kind, or("f", 1000.0), gain, or("q", 1.0), fs);
                        analyzer::eval_biquad_grid_db_freqs(&c, &freqs, fs, &mut sum, true);
                    }
                }
                for (e, other) in [(0, "R"), (1, "L")] {
                    if stage["channel"] != other {
                        add(e, &|i| sum[i]);
                    }
                }
            }
            _ => {}
        }
    }
    brir::flush();
    let spectra = s.get("brirGridSpectra");
    if s.bool("brirLoaded") && spectra.truthy() && reverb.is_none_or(|r| r.0) {
        let share = (s.f64_or("dwPercent", 100.0) / 100.0).clamp(0.0, 1.0);
        let level = reverb.map_or(0.0, |r| r.1);
        let wet = share * if level <= -96.0 { 0.0 } else { engine::db_gain(level) };
        let norm = s.f64_or("brirNormLinear", 1.0).powi(2);
        for (ear, paths) in ears.iter_mut().zip([["LL", "RL"], ["RR", "LR"]]) {
            let power = paths.map(|p| spectra.get(p).get("magSq").f64s());
            for (i, v) in ear.iter_mut().enumerate() {
                let g = ((i as f64 / (N - 1) as f64) * (GRID_SIZE - 1) as f64).round() as usize;
                *v += 10.0 * ((1.0 - share).powi(2) + wet * wet * (power[0][g] + power[1][g]) * norm).max(1e-30).log10();
            }
        }
    }
    if s.str("anchorMode") != "raw" {
        let near: Vec<usize> = (0..N).filter(|&i| (891.0..=1122.0).contains(&freqs[i])).collect();
        for ear in &mut ears {
            let mean = near.iter().map(|&i| ear[i]).sum::<f64>() / near.len().max(1) as f64;
            ear.iter_mut().for_each(|v| *v -= mean);
        }
    }
    let (goal, trim) = (target_db(&freqs), s.f64_or("offsetTrimDb", 0.0));
    (0..N).fold((0.0, 0.0), |worst, i| {
        let over = 0.5 * (ears[0][i] + ears[1][i]) + trim - goal[i];
        if over > worst.0 { (over, freqs[i]) } else { worst }
    })
}

/// Shift of the target of a variation, dB at Hz.
fn bias(id: &str, peak: (f64, f64)) -> Option<Box<dyn Fn(f64) -> f64>> {
    let shelf = |fc: f64, db: f64, high: i32| -> Box<dyn Fn(f64) -> f64> { Box::new(move |f| app_core::shelf_bias(f, fc, db, high)) };
    let bell = |f0: f64, db: f64, q: f64| -> Box<dyn Fn(f64) -> f64> { Box::new(move |f| app_core::bell_bias(f, f0, db, q)) };
    let tilt = |slope: f64| -> Box<dyn Fn(f64) -> f64> { Box::new(move |f| slope * (f / 1000.0).log2()) };
    Some(match id {
        "bass_sub" => shelf(60.0, 2.6, 0),
        "bass_mid" => shelf(145.0, 2.4, 0),
        "tilt_warm" => tilt(-0.6),
        "tilt_bright" => tilt(0.6),
        "upper_mid_fwd" => bell(2600.0, 2.0, 1.1),
        "upper_mid_relax" => bell(2800.0, -2.0, 1.1),
        "treble_shelf_low" => shelf(4800.0, -2.2, 1),
        "treble_shelf_air" => shelf(9000.0, 2.5, 1),
        "peaks_tamed" => bell(peak.0, peak.1, 2.2),
        _ => return None,
    })
}

/// Variations of the preset: its broad filters solved again for shifted targets.
/// `only`: ids to make, all if `None`.
fn eq_variants(reference: &Value, only: Option<&[String]>) -> Vec<Item> {
    let (over, at) = worst_excess(reference);
    let peak = (
        if over > 1.0 && at >= 3500.0 { round(at.min(14000.0)) } else { 7800.0 },
        if over > 1.5 { -(round(over * 7.0) / 10.0).min(5.0) } else { -2.8 },
    );
    let s = state();
    let (saved, file) = (s.get("preset"), s.get("presetFileName"));
    let _paused = undo::Paused::new();
    let items = variant_specs(peak.0, peak.1).as_array().into_iter().flatten().filter_map(|spec| {
        let text = |k: &str| spec[k].as_str().unwrap_or("").to_string();
        let id = text("id");
        if only.is_some_and(|o| id == "ref" || !o.contains(&id)) {
            return None;
        }
        let preset = if id == "ref" { reference.clone() } else {
            s.set("preset", from_value(reference));
            corrections::auto_eq(bias(&id, peak).as_deref(), true);
            let mut made = clone_preset_clean(Some(&s.get("preset").value()));
            made["name"] = json!(text("name"));
            made
        };
        Some(Item { id, name: text("name"), description: text("description"), preset, brir: None })
    }).collect();
    s.set("preset", saved);
    s.set("presetFileName", file);
    files::refresh_all();
    items
}

/// The hidden low anchor, heard through the reference's BRIR.
fn anchor(reference: &Value, brir: Option<Rc<Brir>>) -> Item {
    let mode = value_of("mushraAnchorMode");
    let (preset, description) = if mode == "dry" {
        (json!({ "name": "Dry Un-EQ'd Anchor", "pipeline": [] }), "Dry un-equalized pass-through anchor (no PEQ or reverb).".to_string())
    } else {
        let cutoff = if mode == "lp7000" { 7000.0 } else { 3500.0 };
        let mut preset = reference.clone();
        preset["name"] = json!(format!("ITU Anchor ({} kHz LP)", cutoff / 1000.0));
        append_tuning_section(&mut preset, "MUSHRA ITU Anchor", &[
            json!({ "t": "lp", "f": cutoff, "g": 0, "q": 0.707 }), json!({ "t": "pk", "f": 1200, "g": -3.2, "q": 0.9 }),
        ]);
        (preset, format!("ITU-R BS.1534 bandwidth-limited ({cutoff} Hz LP + mid-scoop) low-anchor."))
    };
    Item { id: "anchor".into(), name: preset["name"].as_str().unwrap_or("").into(), description, preset, brir }
}

/// Seeded, or random without a seed.
struct Random(Option<SeededRng>);

impl Random {
    fn new(purpose: &str) -> Random {
        Random(seed().map(|s| SeededRng::new(&(s + purpose))))
    }
    fn below(&mut self, n: usize) -> usize {
        let x = self.0.as_mut().map_or_else(js_sys::Math::random, SeededRng::next_f64);
        (x * n as f64) as usize
    }
    fn shuffle<T>(&mut self, list: &mut [T]) {
        for i in (1..list.len()).rev() {
            list.swap(i, self.below(i + 1));
        }
    }
}

fn seed() -> Option<String> {
    Some(value_of("mushraBrirSeed").trim().to_string()).filter(|s| !s.is_empty())
}

fn own_listener(sofa: &J) -> Listener {
    let name = sofa.str("name");
    let key = sofa.get("loadedListenerKey").or(format!("user|{name}").into()).text();
    Listener {
        kind: "user_sofa".into(), dataset: "user_sofa".into(), dataset_name: "User SOFA (local)".into(),
        id: format!("{key}|{}x{}@{}", sofa.f64("nMeasurements"), sofa.f64("irLen"), sofa.f64("fs")), name, sofa: sofa.clone(),
    }
}

/// The user's listener loaded in the Room panel.
fn loaded_own() -> Option<Listener> {
    let sofa = data::ash().get("loadedListenerSofa");
    (value_of("ashListenerTypeSelect") == "user_sofa" && sofa.str("loadedListenerKey").starts_with("user|")).then(|| own_listener(&sofa))
}

fn listener_of(kind: &str, dataset: &J, l: &J) -> Listener {
    Listener { kind: kind.into(), dataset: dataset.str("id"), dataset_name: dataset.str("name"), id: l.str("id"), name: l.str("name"), sofa: NULL }
}

fn fixed_listener() -> Option<Listener> {
    if value_of("mushraFixedListenerSource") == "file" {
        return with(|s| s.own.as_ref().map(own_listener));
    }
    let kind = value_of("ashListenerTypeSelect");
    if kind == "user_sofa" {
        return loaded_own();
    }
    let wanted = value_of("ashDatasetSelect");
    let sets = data::datasets();
    let dataset = sets.iter().find(|d| d.str("id") == wanted).unwrap_or_else(|| sets.idx(0));
    data::chosen_listener().map(|l| listener_of(&kind, &dataset, &l))
}

fn fixed_space() -> Option<Space> {
    data::space(&value_of("ashSpaceSelect")).or_else(|| data::ash().get("spaces").idx(0).opt()).map(|s| Space::read(&s))
}

struct Pools {
    rooms: Vec<Space>,
    listeners: Vec<Listener>,
    fixed: Combo,
    vary_rooms: bool,
    vary_listeners: bool,
}

impl Pools {
    fn new() -> Result<Pools, &'static str> {
        let space = fixed_space().ok_or("No acoustic space selected in the ASH tab.")?;
        let listener = fixed_listener().ok_or("Fixed listener unavailable: pick a Dummy/Human listener in the ASH tab, upload a User SOFA there, or choose a local SOFA file above.")?;
        let dimension = value_of("mushraBrirDimension");
        let limit = |name: &str, d: f64| Some(parse_float(&value_of(name))).filter(|v| v.is_finite()).unwrap_or(d);
        let (lo, hi) = (limit("mushraRoomRt60Min", 0.0), limit("mushraRoomRt60Max", 3.0));
        let wanted = value_of("mushraRoomCategory");
        let rooms = data::ash().get("spaces").iter().filter(|s| match wanted.split_once(':') {
            Some(("col", c)) => s.str("col1") == c || s.str("col2") == c,
            Some(("cat", c)) => s.str("category") == c,
            _ => true,
        }).map(|s| Space::read(&s)).filter(|s| (lo..=hi).contains(&s.rt60)).collect();
        let (kind, dataset) = (value_of("mushraListenerType"), value_of("mushraListenerDataset"));
        let mut listeners: Vec<Listener> = Vec::new();
        for d in data::ash().at("datasets").get(if kind == "human" { "human" } else { "dummy" }).iter() {
            if dataset == "all" || dataset.is_empty() || d.str("id") == dataset {
                let any = |l: &J| ["url", "urlAlt", "npyPath"].iter().any(|k| l.bool(k));
                listeners.extend(d.get("listeners").iter().filter(any).map(|l| listener_of(&kind, &d, &l)));
            }
        }
        if checked("mushraIncludeUserSofa") {
            listeners.extend(with(|s| s.own.as_ref().map(own_listener)).or_else(loaded_own));
        }
        let pools = Pools { rooms, listeners, fixed: Combo { space, listener }, vary_rooms: dimension != "listeners", vary_listeners: dimension != "rooms" };
        if pools.vary_rooms && pools.rooms.is_empty() {
            return Err("Room pool is empty for the selected filters/RT60 range.");
        }
        if pools.vary_listeners && pools.listeners.is_empty() {
            return Err("Listener pool is empty for the selected type/dataset.");
        }
        Ok(pools)
    }

    /// One not in `used` yet.
    fn draw(&self, used: &mut HashSet<String>, random: &mut Random) -> Option<Combo> {
        (0..200).find_map(|_| {
            let mut combo = self.fixed.clone();
            if self.vary_rooms {
                combo.space = self.rooms[random.below(self.rooms.len())].clone();
            }
            if self.vary_listeners {
                combo.listener = self.listeners[random.below(self.listeners.len())].clone();
            }
            used.insert(combo.key()).then_some(combo)
        })
    }
}

fn count() -> usize {
    value_of("mushraBrirCount").parse::<usize>().unwrap_or(8).clamp(4, 12)
}

/// Draw the rooms and listeners of the next test, and show them.
fn draw() {
    let preview = |html: String| id("mushraBrirPoolPreview").set("innerHTML", html);
    with(|s| s.draft.clear());
    if value_of("mushraBrirSource") == "files" {
        let names: String = with(|s| s.files.iter().map(|f| format!("<div>• {}</div>", escape(&f.str("name")))).collect());
        return preview(if names.is_empty() { r#"<div class="text-slate-400/80">No BRIR files added yet.</div>"#.into() } else { names });
    }
    let fail = |text: &str| preview(format!(r#"<div class="text-rose-300">{text}</div>"#));
    let pools = match Pools::new() {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    // Reference and anchor take two places.
    let need = count() - 2;
    let (mut used, mut random) = (HashSet::from([pools.fixed.key()]), Random::new(""));
    let combos: Vec<Combo> = std::iter::from_fn(|| pools.draw(&mut used, &mut random)).take(need).collect();
    if combos.len() < need {
        return fail(&format!("Pool too small: drew {}/{need} combos — widen the filters.", combos.len()));
    }
    let f = &pools.fixed;
    let mut html = format!(r#"<div class="text-sky-300">REF: {} × {}</div>"#, f.space.id, escape(&f.listener.name));
    for c in &combos {
        html += &format!(r#"<div>• {} {} (RT60 {}s) × {} <span class="text-slate-500">[{}]</span></div>"#,
            c.space.id, escape(&c.space.name), fix(c.space.rt60, 2), escape(&c.listener.name), escape(&c.listener.dataset_name));
    }
    preview(html);
    with(|s| {
        s.seed = seed();
        s.draft = combos;
    });
}

/// Every setting that shapes a generated BRIR, as the key of the stored ones.
fn constants() -> String {
    let names = "ashSampleRateSelect ashDirectGainSlider ashFlAzimSelect ashFlElevSelect ashFlGainInput \
        ashFrAzimSelect ashFrElevSelect ashFrGainInput ashSpeakerAngleSelect ashRoomTargetSelect \
        ashDriverEarSelect ashLoudnessSelect ashHpRolloffCheck ashLfExtSelect ashDirCorrectionSelect \
        advGeneralFirLen advSpatialRes advForceSymmetry advDirectPolarity advLfNoiseSupp \
        advSuppCutoff advZeroPhaseSupp advEarlyReflDelay advCalibMethod advCalibFactor \
        advCalibSmoothN advCalibLowHz advCalibHighHz advTailCropDb advMaxOutLen advZeroPhaseLfExt channelMapSelect";
    names.split_whitespace().map(|n| {
        if id(n).str("type") == "checkbox" { (checked(n) as u8).to_string() } else { value_of(n) }
    }).collect::<Vec<_>>().join("|")
}

async fn generate_brir(combo: &Combo) -> R<(J, f64, String)> {
    synth::settled().await;
    let _aside = synth::Aside::new();
    let l = &combo.listener;
    data::choose(Some(&combo.space.id), &l.kind, &l.dataset, &l.id)?;
    if l.sofa.truthy() {
        data::ash().set("loadedListenerSofa", &l.sofa);
    }
    synth::generate(synth::Request { background: true, ..Default::default() }).await?;
    let s = state();
    Ok((s.get("brirRawChannels"), s.f64("sampleRate"), s.str("brirFileName")))
}

/// The BRIR of a room and listener, from this session, the store, or generated.
async fn brir_of(combo: &Combo, constants: &str) -> R<Rc<Brir>> {
    let id = format!("ash:{}", combo.key());
    let key = format!("{id}|{constants}");
    if let Some(made) = with(|s| s.made.get(&key).cloned()) {
        return Ok(made);
    }
    let stored = format!("mushraBrirV1:{key}");
    let found = match data::cached_file(&stored).await {
        Some(bytes) => brir::parse_wav(bytes).await.ok().map(|w| (w.get("fourCh"), w.f64("sampleRate"), format!("{}.wav", id.replace(|c: char| !c.is_ascii_alphanumeric(), "_")))),
        None => None,
    };
    let (channels, fs, file) = match found {
        Some(found) => found,
        None => {
            let made = generate_brir(combo).await?;
            if let Some(wav) = cores::wav_4ch(&made.0, made.1 as u32, true, false) {
                data::cache_file(&stored, &wav.buffer().into()).await;
            }
            made
        }
    };
    let made = Rc::new(Brir { id, label: combo.label(), file, channels, fs, combo: Some((combo.space.clone(), combo.listener.clone())) });
    with(|s| s.made.insert(key, made.clone()));
    Ok(made)
}

// --- Generating a test ---

fn show_test(on: bool) {
    for name in DECK {
        id(name).class("hidden", !on);
    }
    id("mushraEmptyState").class("hidden", on);
    if !on {
        id("mushraResultsPanel").class("hidden", true);
    }
}

fn progress(percent: f64, text: &str) {
    id("mushraPrepProgressBar").get("style").set("width", format!("{}%", percent.clamp(0.0, 100.0)));
    text_of("mushraPrepProgressText", text);
}

fn explain(title: &str, text: &str) {
    text_of("mushraEmptyTitle", title);
    text_of("mushraEmptySub", text);
}

fn cancelled() -> R<()> {
    if with(|s| s.cancel) { Err(error("Generation cancelled.")) } else { Ok(()) }
}

fn reference_preset(suffix: &str) -> Value {
    let mut preset = clone_preset_clean(state().get("preset").opt().map(|p| p.value()).as_ref());
    let name = preset["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("Preset").to_string();
    preset["name"] = json!(format!("{name} ({suffix})"));
    preset
}

fn eq_items() -> (Value, Option<Rc<Brir>>, Vec<Item>) {
    let reference = reference_preset("Reference");
    let mut items = eq_variants(&reference, None);
    items.push(anchor(&reference, None));
    Random(None).shuffle(&mut items);
    (reference, None, items)
}

fn uploaded(name: &str, id: String, channels: J, fs: f64) -> Rc<Brir> {
    Rc::new(Brir { id, label: name.into(), file: name.into(), channels, fs, combo: None })
}

/// The reference's BRIR and the others, from files.
async fn brirs_from_files(need: usize) -> R<(Rc<Brir>, Vec<Rc<Brir>>)> {
    let files = with(|s| s.files.clone());
    if files.is_empty() {
        return Err(error("Add at least one 4-channel BRIR WAV file to the pool first."));
    }
    let mut pool = Vec::new();
    for (i, file) in files.iter().enumerate() {
        cancelled()?;
        let name = file.str("name");
        progress(40.0 * (i + 1) as f64 / (files.len() + 1) as f64, &format!("Parsing BRIR {}/{}: {name}", i + 1, files.len()));
        match brir::parse_wav(file.ask("arrayBuffer", &[]).await?).await {
            Ok(w) => pool.push(uploaded(&name, format!("file:{name}|{}|{}", w.f64("numFrames"), w.f64("sampleRate")), w.get("fourCh"), w.f64("sampleRate"))),
            Err(e) => warn("BRIR file not used:", &e),
        }
    }
    if pool.is_empty() {
        return Err(error("No parseable 4-channel BRIR WAVs in the pool."));
    }
    let s = state();
    let reference = if s.bool("brirLoaded") {
        uploaded(&s.get("brirFileName").or("Current BRIR".into()).text(), "current".into(), s.get("brirRawChannels"), s.f64("sampleRate"))
    } else {
        pool.remove(0)
    };
    with(|s| s.seed = seed());
    Random::new("").shuffle(&mut pool);
    pool.truncate(need);
    if pool.is_empty() {
        return Err(error("Pool needs at least one candidate BRIR beyond the reference. Add more files."));
    }
    Ok((reference, pool))
}

/// The reference's BRIR and the others, generated.
async fn brirs_from_rooms(need: usize) -> R<(Rc<Brir>, Vec<Rc<Brir>>)> {
    let pools = Pools::new().map_err(error)?;
    if with(|s| s.draft.is_empty()) {
        draw();
    }
    let combos = with(|s| s.draft.clone());
    if combos.is_empty() {
        return Err(error("Could not draw a pool — check the filters and the fixed ASH-tab selections."));
    }
    let (constants, total, started) = (constants(), combos.len() + 1, now());
    let button = id("mushraGenerateBrirBtn");
    let mut n = 0;
    let mut one = async |combo: &Combo| {
        n += 1;
        let left = if n == 1 || n > total { String::new() } else {
            format!(" · ~{}s left", ((now() - started) / 1000.0 / (n - 1) as f64 * (total + 1 - n) as f64).ceil())
        };
        progress(45.0 * n as f64 / (total + need) as f64, &format!("Synthesizing {n} ({} × {})…{left}", combo.space.id, combo.listener.name));
        button.set("textContent", format!("Synthesizing {n}/{total}…"));
        brir_of(combo, &constants).await
    };
    let reference = one(&pools.fixed).await.map_err(|e| error(&format!("Reference combo synthesis failed ({}). Check the ASH tab selection and network/CORS proxy, then retry.", message(&e))))?;
    let mut made = Vec::new();
    for combo in &combos {
        cancelled()?;
        match one(combo).await {
            Ok(b) => made.push(b),
            Err(e) => warn("ASH combo synthesis failed:", &e),
        }
    }
    // Others for those that failed.
    let mut used: HashSet<String> = combos.iter().map(Combo::key).chain([pools.fixed.key()]).collect();
    let mut random = Random::new(":repair");
    for _ in 0..need * 3 {
        if made.len() >= need {
            break;
        }
        cancelled()?;
        let Some(combo) = pools.draw(&mut used, &mut random) else { break };
        if let Ok(b) = one(&combo).await {
            made.push(b);
        }
    }
    if made.is_empty() {
        return Err(error("All drawn room/listener combinations failed to synthesize/fetch. Check network or CORS proxy settings."));
    }
    Ok((reference, made))
}

async fn room_items(mode: Mode) -> R<(Value, Option<Rc<Brir>>, Vec<Item>)> {
    let (preset, need) = (reference_preset("Constant"), count() - 2);
    let (reference, others) = if value_of("mushraBrirSource") == "files" { brirs_from_files(need).await? } else { brirs_from_rooms(need).await? };
    let mut items = if mode == Mode::Room {
        others.iter().map(|b| Item { id: format!("brir:{}", b.id), name: b.label.clone(), description: b.detail(), preset: preset.clone(), brir: Some(b.clone()) }).collect()
    } else {
        let chosen: Vec<String> = doc().all(".mushra-fact-eq:checked").iter().map(|el| el.str("value")).collect();
        let variants = eq_variants(&preset, Some(&chosen));
        if variants.is_empty() {
            return Err(error("Select at least one EQ variant for factorial mode."));
        }
        let cell = |v: &Item, b: &Rc<Brir>| Item {
            id: format!("fact:{}|{}", v.id, b.id), name: format!("{} × {}", v.name, b.label),
            description: format!("EQ: {} · BRIR: {}", v.description, b.detail()), preset: v.preset.clone(), brir: Some(b.clone()),
        };
        let mut cells: Vec<Item> = Vec::new();
        if value_of("mushraFactSampling") == "ofat" {
            let base = Item { id: "base".into(), name: preset["name"].as_str().unwrap_or("").into(), description: "Current preset (constant)".into(), preset: preset.clone(), brir: None };
            cells.extend(variants.iter().map(|v| cell(v, &reference)));
            cells.extend(others.iter().map(|b| cell(&base, b)));
        } else {
            for v in &variants {
                cells.extend(std::iter::once(&reference).chain(&others).map(|b| cell(v, b)));
            }
        }
        Random::new(":cells").shuffle(&mut cells);
        cells.truncate(need);
        cells
    };
    items.insert(0, Item {
        id: "ref".into(), name: reference.label.clone(), description: format!("Hidden reference combo. {}", reference.detail()),
        preset: preset.clone(), brir: Some(reference.clone()),
    });
    items.push(anchor(&preset, Some(reference.clone())));
    Random::new(":shuffle").shuffle(&mut items);
    Ok((preset, Some(reference), items))
}

async fn prepare(mode: Mode, button: &J) -> R<()> {
    let (preset, brir, items) = if mode == Mode::Eq { eq_items() } else { room_items(mode).await? };
    with(|s| {
        s.mode = mode;
        s.set += 1;
        s.preset = preset;
        s.brir = brir;
        s.measured.clear();
        s.stimuli = items.into_iter().take(KEYS.len()).map(|item| Stimulus { item, lufs: None, gain_db: 0.0, score: 50.0 }).collect();
    });
    explain("Rendering & matching loudness...", "Measuring ITU-R BS.1770 LUFS and caching tracks — the test starts when this finishes.");
    let from = if mode == Mode::Eq { 0.0 } else { 50.0 };
    let label = button.clone();
    let ok = match_all(&move |done, total, key| {
        progress(from + (100.0 - from) * done as f64 / total as f64, &format!("{done}/{total} rendered ({key})"));
        label.set("textContent", format!("Calculating LUFS ({done}/{total})..."));
    }).await;
    if !ok {
        return Err(error("LUFS matching did not complete (generation cancelled or track render failed)."));
    }
    with(|s| {
        s.active = true;
        s.audition = Some(REF.into());
    });
    show_test(true);
    show_deck();
    show_status();
    engine::rebuild().await;
    let (n, level) = with(|s| (s.stimuli.len(), s.ref_lufs.unwrap_or(0.0)));
    toast(&format!("{n} stimuli ready (matched to {} LUFS).", fix(level, 2)), "success");
    Ok(())
}

fn generate(mode: Mode) {
    if controls::current().is_none() {
        return toast("Load a test track first — stimuli are matched to ITU-R BS.1770.", "warn");
    }
    let button = id(if mode == Mode::Eq { "mushraGenerateBtn" } else { "mushraGenerateBrirBtn" });
    if with(|s| s.matching) || button.bool("disabled") {
        return;
    }
    with(|s| {
        s.cancel = false;
        s.active = false;
        s.revealed = false;
        s.audition = None;
    });
    let locked: Vec<J> = doc().all("#mushraBrirConfig input, #mushraBrirConfig select, #mushraBrirConfig button, #mushraModeEqBtn, #mushraModeBrirBtn, #mushraModeFactBtn, #mushraGenerateBtn")
        .into_iter().filter(|el| el.str("id") != "mushraBrirCancelBtn" && !el.bool("disabled")).collect();
    let lock = move |on: bool| locked.iter().for_each(|el| el.set("disabled", on));
    lock(true);
    let label = button.str("textContent");
    button.set("textContent", "Preparing…");
    show_test(false);
    id("mushraBrirCancelBtn").class("hidden", mode == Mode::Eq);
    id("mushraPrepProgressWrap").class("hidden", false);
    explain("Preparing the stimuli...", "Then they are rendered and matched in loudness.");
    progress(0.0, "0%");
    spawn(async move {
        sleep(30).await; // let the page show it
        if let Err(e) = prepare(mode, &button).await {
            with(|s| s.matching = false);
            let text = message(&e);
            explain("The test was not generated", &text);
            toast(&text, "error");
        }
        lock(false);
        button.set("textContent", label);
        id("mushraBrirCancelBtn").class("hidden", true);
        id("mushraPrepProgressWrap").class("hidden", true);
    });
}

// --- Listening and rating ---

async fn listen(key: String) {
    if !active() {
        return;
    }
    if !engine().bool("trackLoaded") {
        return toast("Load at least one audio test track first to audition MUSHRA stimuli.", "warn");
    }
    win().call("stopSpatial", &[]);
    // The playing one again: the reference.
    with(|s| s.audition = Some(if s.audition.as_ref() == Some(&key) { REF.into() } else { key }));
    show_status();
    show_deck();
    let Ok(ctx) = engine::ensure() else { return };
    if ctx.str("state") == "suspended" {
        let _ = ctx.ask("resume", &[]).await;
    }
    if !engine().bool("dspActive") {
        id("audioDspToggleBtn").call("click", &[]);
    }
    engine::rebuild().await;
    if !engine::file_playing() {
        let play = async {
            controls::wake().await?;
            audio_el().ask("play", &[]).await
        };
        if let Err(e) = play.await {
            toast(&format!("Audio playback error: {}", message(&e)), "error");
        }
    }
    controls::sync_icons();
}

fn show_deck() {
    let html = with(|s| {
        let reference = s.audition.as_deref() == Some(REF);
        id("mushraListenRefBtn").set("className", if reference {
            "lg-btn lg-btn-sky px-3.5 py-2 text-xs font-semibold ring-2 ring-sky-300/60"
        } else {
            "lg-btn px-3.5 py-2 text-xs font-semibold text-sky-200"
        });
        s.stimuli.iter().zip(KEYS).map(|(st, key)| {
            let playing = s.audition.as_deref() == Some(key);
            let (_, band, color) = score_band(st.score);
            let title = if s.revealed { escape(&st.item.name) } else { format!("Blind Stimulus {key}") };
            let about = if s.revealed { format!(r#"<p class="text-[10.5px] text-slate-300/80 mt-1 leading-snug">{}</p>"#, escape(&st.item.description)) } else { String::new() };
            let (card, pill, button, hint, word) = if playing {
                ("border-sky-300/65 shadow-[0_0_24px_-6px_rgba(56,189,248,0.45)]", "bg-sky-400/30 text-sky-100 border-sky-300/60", "lg-btn-sky", "Playing — click again to play Reference (REF)".to_string(), "Playing")
            } else {
                ("", "bg-purple-400/20 text-purple-200 border-purple-300/35", "", format!("Listen to Stimulus {key}"), "Listen")
            };
            let score = st.score;
            format!(
                r#"<div class="lg-subcard p-3.5 space-y-2.5 transition {card}"><div class="flex items-start justify-between gap-2"><div class="min-w-0"><div class="flex items-center gap-2"><span class="lg-pill px-2.5 py-0.5 text-xs font-mono font-bold {pill}">{key}</span><span class="text-xs font-semibold text-white truncate">{title}</span></div>{about}</div><button type="button" data-listen="{key}" class="lg-btn {button} px-2.5 py-1 text-xs font-semibold shrink-0" title="{hint}">{word}</button></div><div><div class="flex items-center justify-between text-[11px] mb-0.5"><span class="text-slate-300/80">Rating</span><span data-mushra-score-label="{key}" class="text-xs font-mono tabular-nums font-semibold {color}">{score} / 100 ({band})</span></div><input type="range" min="0" max="100" step="1" value="{score}" aria-label="Rating for stimulus {key}" style="--mushra-fill:{score}%" data-rate="{key}" class="lg-range mushra-range w-full" /><div class="flex items-center justify-between text-[10px] leading-none text-slate-400/70 -mt-1 px-0.5" aria-hidden="true"><span>0</span><span>100</span></div></div></div>"#
            )
        }).collect::<String>()
    });
    id("mushraDeckGrid").set("innerHTML", html);
}

/// While dragging: only the label, or the slider would lose the gesture.
fn rate(slider: &J) {
    let key = slider.at("dataset.rate").text();
    let score = parse_float(&slider.str("value"));
    let Some(i) = KEYS.iter().position(|k| *k == key) else { return };
    with(|s| if let Some(st) = s.stimuli.get_mut(i) { st.score = score });
    slider.get("style").call("setProperty", args!["--mushra-fill", format!("{score}%")]);
    let (_, band, color) = score_band(score);
    let label = doc().find(&format!("[data-mushra-score-label=\"{key}\"]"));
    label.set("textContent", format!("{score} / 100 ({band})"));
    label.set("className", format!("text-xs font-mono tabular-nums font-semibold {color}"));
}

fn reveal() {
    with(|s| s.revealed = true);
    status("Results Revealed — Ranking by Score");
    show_deck();
    show_results();
}

/// Indices of the stimuli, the best first.
fn ranking(s: &Session) -> Vec<usize> {
    let mut order: Vec<usize> = (0..s.stimuli.len()).collect();
    order.sort_by(|&a, &b| s.stimuli[b].score.total_cmp(&s.stimuli[a].score));
    order
}

fn show_results() {
    let html = with(|s| {
        let order = ranking(s);
        let best = *order.first()?;
        let find = |id: &str| s.stimuli.iter().position(|st| st.item.id == id);
        let mut notes = String::new();
        if let Some(i) = find("anchor") {
            let (score, least) = (s.stimuli[i].score, s.stimuli.iter().map(|st| st.score).fold(100.0, f64::min));
            notes += &if score <= least + 5.0 {
                "<li>Anchor check passed (Anchor rated lowest/near-lowest).</li>".to_string()
            } else {
                format!("<li>Note: Anchor ({}) scored {score}/100; verify volume matching or critical listening focus.</li>", KEYS[i])
            };
        }
        if let Some(i) = find("ref") {
            notes += &format!("<li>{} ({}) scored {}/100.</li>", if s.mode == Mode::Eq { "Hidden Reference" } else { "Reference combo" }, KEYS[i], s.stimuli[i].score);
        }
        let (apply, column, load) = match s.mode {
            Mode::Eq => ("Apply Highest Rated", "Configuration", "Load"),
            Mode::Room => ("Load Highest Rated BRIR", "Room × Listener", "Load BRIR"),
            Mode::Both => ("Load Highest Rated (Preset + BRIR)", "Preset × Room × Listener", "Load Both"),
        };
        let rows: String = order.iter().enumerate().map(|(rank, &i)| {
            let st = &s.stimuli[i];
            let about = if s.mode == Mode::Eq { String::new() } else { format!(r#"<div class="text-[10px] font-normal text-slate-400">{}</div>"#, escape(&st.item.description)) };
            let level = st.lufs.map_or("Pending".into(), |l| format!("{} → {} ({} dB)", fix(l, 1), fix(l + st.gain_db, 1), signed(st.gain_db, 2)));
            format!(
                r#"<tr class="hover:bg-white/[0.05]"><td class="py-2 px-3 font-bold text-white">#{}</td><td class="py-2 px-3"><span class="lg-pill px-2 py-0.5 bg-purple-400/20 text-purple-200">{}</span></td><td class="py-2 px-3 font-sans font-medium text-white">{}{about}</td><td class="py-2 px-3 font-bold {}">{}</td><td class="py-2 px-3 text-sky-200">{level}</td><td class="py-2 px-3 text-right"><button type="button" data-apply="{i}" class="lg-btn px-2.5 py-1 text-[11px] font-sans font-semibold text-emerald-200">{load}</button></td></tr>"#,
                rank + 1, KEYS[i], escape(&st.item.name), score_band(st.score).2, st.score,
            )
        }).collect();
        let winner = &s.stimuli[best];
        Some(format!(
            r#"<div class="flex justify-end"><button type="button" data-export class="lg-btn px-3 py-1.5 text-xs font-semibold text-sky-200" title="Download mode, constants, identities, scores and LUFS as JSON">Export Results JSON</button></div><div class="lg-subcard p-4 border-emerald-300/40 bg-emerald-500/10 flex flex-col md:flex-row md:items-center justify-between gap-3"><div><div class="text-[11px] font-mono uppercase tracking-wider text-emerald-200">Highest Rated ({})</div><div class="text-sm sm:text-base font-semibold text-white mt-0.5">{} — {} / 100</div></div><button type="button" data-apply="{best}" class="lg-btn lg-btn-emerald px-3.5 py-2 text-xs font-semibold shrink-0">{apply}</button></div><div class="lg-subcard p-3.5 space-y-1.5"><div class="font-semibold text-sky-200">MUSHRA Calibration &amp; Anchor Check</div><ul class="list-disc pl-4 space-y-1 text-slate-200/90">{notes}</ul></div><div class="lg-subcard overflow-x-auto rounded-2xl"><table class="w-full text-left border-collapse text-xs font-mono tabular-nums"><thead><tr class="bg-white/[0.04] text-slate-200 border-b border-white/10"><th class="py-2.5 px-3">Rank</th><th class="py-2.5 px-3">Slot</th><th class="py-2.5 px-3">{column}</th><th class="py-2.5 px-3">Score</th><th class="py-2.5 px-3">LUFS Match (BS.1770)</th><th class="py-2.5 px-3 text-right">Action</th></tr></thead><tbody class="divide-y divide-white/[0.06]">{rows}</tbody></table></div>"#,
            KEYS[best], escape(&winner.item.name), winner.score,
        ))
    });
    if let Some(html) = html {
        let panel = id("mushraResultsPanel");
        panel.class("hidden", false);
        panel.set("innerHTML", html);
    }
}

/// Use a stimulus in the analyzer.
fn apply(i: usize) {
    let Some((name, preset, brir, mode)) = with(|s| {
        s.audition = None;
        s.stimuli.get(i).map(|st| (st.item.name.clone(), st.item.preset.clone(), st.item.brir.clone(), s.mode))
    }) else { return };
    if mode != Mode::Room {
        if let Err(e) = files::load_preset(&from_value(&preset), &format!("{name}.effetune_preset")) {
            return toast(&message(&e), "error");
        }
    }
    if let Some(b) = brir {
        if let Some((space, l)) = &b.combo {
            data::forget_own_room();
            if let Err(e) = data::choose(Some(&space.id), &l.kind, &l.dataset, &l.id) {
                warn("Room panel not updated:", &e);
            }
            if l.sofa.truthy() {
                data::ash().set("loadedListenerSofa", &l.sofa);
                data::show_own_listener(&l.sofa);
            }
        }
        synth::cancel_auto();
        brir::load(&b.channels, b.fs, 4.0, b.channels.idx(0).len() as f64, &b.file);
        persist::keep_generated();
        brir::analyze();
        files::sync_slots();
        calc::recalculate(false);
    }
    engine::schedule();
    let what = match mode { Mode::Eq => "", Mode::Room => "BRIR ", Mode::Both => "preset + BRIR " };
    status(&format!("Applied {what}\"{name}\" to Main Analyzer"));
    toast(&format!("Applied {what}\"{name}\" to Main Analyzer!"), "success");
}

fn export_results() {
    let data = with(|s| {
        let order = ranking(s);
        let text = |v: &Option<Rc<Brir>>, f: &dyn Fn(&Brir) -> Value| v.as_ref().map_or(Value::Null, |b| f(b));
        let of = |b: &Brir, f: &dyn Fn(&(Space, Listener)) -> Value| b.combo.as_ref().map_or(Value::Null, f);
        let stimuli: Vec<Value> = s.stimuli.iter().enumerate().map(|(i, st)| json!({
            "key": KEYS[i], "rank": order.iter().position(|&o| o == i).map(|r| r + 1), "id": st.item.id, "name": st.item.name,
            "description": st.item.description, "score": st.score, "band": score_band(st.score).1, "presetName": st.item.preset["name"],
            "room": text(&st.item.brir, &|b| b.combo.as_ref().map_or(json!(b.label), |c| json!(c.0.name))),
            "roomId": text(&st.item.brir, &|b| of(b, &|c| json!(c.0.id))),
            "listener": text(&st.item.brir, &|b| of(b, &|c| json!(c.1.name))),
            "listenerId": text(&st.item.brir, &|b| of(b, &|c| json!(c.1.id))),
            "rt60": text(&st.item.brir, &|b| of(b, &|c| json!(c.0.rt60))),
            "lufsBeforeMatch": st.lufs, "lufsAfterMatch": st.lufs.map(|l| l + st.gain_db), "lufsMatchGainDb": st.gain_db,
        })).collect();
        json!({
            "exportedAt": String::from(js_sys::Date::new_0().to_iso_string()), "mode": s.mode.name(), "stimulusSetId": s.set,
            "seed": if s.mode == Mode::Eq { None } else { s.seed.clone() }, "referenceLufs": s.ref_lufs, "referencePreset": s.preset["name"],
            "referenceBrir": text(&s.brir, &|b| json!({ "id": b.id, "label": b.label, "spaceId": of(b, &|c| json!(c.0.id)), "listenerId": of(b, &|c| json!(c.1.id)) })),
            "track": s.track, "stimuli": stimuli, "winnerKey": order.first().map(|&i| KEYS[i]),
        })
    });
    let text = serde_json::to_string_pretty(&data).unwrap_or_default();
    export::download(&export::blob(text, "application/json"), &format!("mushra-{}-results.json", data["mode"].as_str().unwrap_or("")));
    toast("Exported MUSHRA results JSON.", "success");
}

// --- Panel ---

fn show_constants() {
    let s = state();
    text_of("mushraConstPreset", &format!("Preset: {}", s.get("presetFileName").or(s.at("preset.name")).or("None loaded".into()).text()));
    text_of("mushraConstFixed", &format!("Fixed combo: {} × {}", fixed_space().map_or("—".into(), |s| s.id), fixed_listener().map_or("—".into(), |l| l.name)));
    text_of("mushraConstSpeakers", &format!("Speakers: FL {}° / FR {}° · Direct {} dB", value_of("ashFlAzimSelect"), value_of("ashFrAzimSelect"), value_of("ashDirectGainSlider")));
}

fn fill_filters() {
    let category = id("mushraRoomCategory");
    if category.at("dataset.populated").text() != "1" {
        category.get("dataset").set("populated", "1");
        let mut names: [std::collections::BTreeSet<String>; 2] = Default::default();
        for s in data::ash().get("spaces").iter() {
            names[0].extend([s.str("col1"), s.str("col2")]);
            names[1].insert(s.str("category"));
        }
        let mut html = r#"<option value="all">All spaces</option>"#.to_string();
        for (set, (key, label)) in names.iter().zip([("col", "Collection"), ("cat", "Category")]) {
            html.extend(set.iter().filter(|n| !n.is_empty()).map(|n| format!(r#"<option value="{key}:{0}">{label}: {0}</option>"#, escape(n))));
        }
        category.set("innerHTML", html);
    }
    let human = value_of("mushraListenerType") == "human";
    let select = id("mushraListenerDataset");
    let before = select.str("value");
    let list: Vec<J> = data::ash().get("datasets").get(if human { "human" } else { "dummy" }).iter().collect();
    let mut html = format!(r#"<option value="all">All datasets ({})</option>"#, if human { "human" } else { "dummy" });
    html.extend(list.iter().map(|d| format!(r#"<option value="{}">{}</option>"#, escape(&d.str("id")), escape(&d.str("name")))));
    select.set("innerHTML", html);
    if list.iter().any(|d| d.str("id") == before) {
        select.set("value", before);
    }
}

fn sync_sources() {
    let files = value_of("mushraBrirSource") == "files";
    id("mushraAshPoolFilters").class("hidden", files);
    id("mushraFilesPool").class("hidden", !files);
    let own = !files && value_of("mushraBrirDimension") != "rooms";
    id("mushraIncludeSofaWrap").class("hidden", !own);
    id("mushraIncludeSofaWrap").class("flex", own);
}

fn set_mode(mode: Mode) {
    let ended = with(|s| {
        let ended = s.active && s.mode != mode;
        if ended {
            s.active = false;
            s.audition = None;
            s.revealed = false;
            s.stimuli.clear();
            s.made.clear();
        }
        s.mode = mode;
        ended
    });
    if ended {
        clear_decoded_tracks();
        cores::collect_soon();
        show_test(false);
        status("Standby — Generate to Begin");
        engine::schedule();
    }
    for (button, of) in [("mushraModeEqBtn", Mode::Eq), ("mushraModeBrirBtn", Mode::Room), ("mushraModeFactBtn", Mode::Both)] {
        id(button).class("lg-btn-sky", of == mode);
        id(button).class("text-sky-200", of != mode);
    }
    id("mushraBrirConfig").class("hidden", mode == Mode::Eq);
    id("mushraFactConfig").class("hidden", mode != Mode::Both);
    id("mushraGenerateBtn").class("hidden", mode != Mode::Eq);
    text_of("mushraModeHint", match mode {
        Mode::Eq => "Varies preset · BRIR fixed.",
        Mode::Room => "Varies room/listener · preset fixed.",
        Mode::Both => "Varies EQ × room/listener · reference fixed.",
    });
    fill_filters();
    sync_sources();
    show_constants();
    if mode != Mode::Eq {
        draw();
    }
}

async fn fixed_sofa(file: J) {
    let name = file.str("name");
    match data::parse_sofa(&file, &name).await {
        Ok(sofa) => {
            data::mark_own(&sofa, &name);
            persist::keep_upload("userSofa", &file);
            text_of("mushraFixedSofaLabel", &format!("SOFA: {name} — click to change"));
            text_of("mushraFixedSofaStatus", &format!("{} dirs × {} ears × {} smp @ {} Hz", sofa.f64("nMeasurements"), sofa.f64("nReceivers"), sofa.f64("irLen"), sofa.f64("fs")));
            with(|s| s.own = Some(sofa));
            toast(&format!("Fixed listener SOFA loaded: {name}"), "success");
        }
        Err(e) => {
            text_of("mushraFixedSofaStatus", "");
            toast(&format!("Fixed listener SOFA error: {}", message(&e)), "error");
        }
    }
    show_constants();
    draw();
}

/// The target curve's controls sit with the graph.
fn init_target() {
    id("speakerTargetSelect").on("change", |_| {
        state().set("speakerTargetId", value_of("speakerTargetSelect"));
        let label = &target().label;
        text_of("headerTargetBadge", label);
        // Without the count that the select shows.
        let short = label.rfind(" (").filter(|&i| label[i + 2..].trim_end_matches(')').chars().all(|c| c.is_ascii_digit()) && label.ends_with(')'));
        text_of("speakerTargetLegendLabel", &label[..short.unwrap_or(label.len())]);
        calc::recalculate(false);
        toast(&format!("Switched target curve to: {label}"), "info");
    });
    id("targetBoundsBtn").on("click", |_| {
        let visible = state().get("visibleCurves");
        let on = visible.get("targetBounds").0 == false;
        visible.set("targetBounds", on);
        id("targetBoundsBtn").call("setAttribute", args!["aria-pressed", if on { "true" } else { "false" }]);
        graph::render();
    });
}

pub fn init() {
    init_target();
    id("mushraPlayPauseBtn").on("click", |_| controls::toggle_play());
    id("mushraGenerateBtn").on("click", |_| generate(Mode::Eq));
    id("mushraGenerateBrirBtn").on("click", |_| generate(if with(|s| s.mode) == Mode::Both { Mode::Both } else { Mode::Room }));
    for (button, mode) in [("mushraModeEqBtn", Mode::Eq), ("mushraModeBrirBtn", Mode::Room), ("mushraModeFactBtn", Mode::Both)] {
        id(button).on("click", move |_| set_mode(mode));
    }
    id("mushraBrirDrawBtn").on("click", |_| draw());
    id("mushraBrirCancelBtn").on("click", |_| {
        with(|s| {
            s.cancel = true;
            s.turn += 1;
        });
        toast("Cancelling after the current step…", "warn");
    });
    id("mushraFixedListenerSource").on("change", |_| {
        let file = value_of("mushraFixedListenerSource") == "file";
        id("mushraFixedSofaWrap").class("hidden", !file);
        id("mushraFixedSofaStatus").class("hidden", !file);
        show_constants();
        draw();
    });
    files::file_input("mushraFixedSofaInput", |files| spawn(fixed_sofa(files.idx(0))));
    files::file_input("mushraBrirFilesInput", |files| {
        text_of("mushraBrirFilesLabel", &format!("BRIR files: {} selected — click to change", files.len()));
        with(|s| s.files = files.iter().collect());
        draw();
    });
    for name in ["mushraBrirDimension", "mushraBrirSource", "mushraBrirCount", "mushraRoomCategory", "mushraRoomRt60Min", "mushraRoomRt60Max",
        "mushraListenerType", "mushraListenerDataset", "mushraBrirSeed", "mushraIncludeUserSofa", "mushraFactSampling"] {
        id(name).on("change", move |_| {
            if name == "mushraListenerType" {
                fill_filters();
            }
            sync_sources();
            show_constants();
            draw();
        });
    }
    id("mushraListenRefBtn").on("click", |_| {
        with(|s| s.audition = None);
        spawn(listen(REF.into()));
    });
    id("mushraRevealBtn").on("click", |_| if active() { reveal() });
    id("mushraExitAuditionBtn").on("click", |_| {
        with(|s| s.audition = None);
        clear_decoded_tracks();
        cores::collect_soon();
        status("Audition Exited — Main Analyzer Preset Active");
        show_deck();
        engine::schedule();
        toast("Returned live audio to your Main Analyzer preset.", "info");
    });
    expose_async("getDecodedTrackBuffer", |[i, ..]| async move { Ok(decoded(&engine().get("tracks").idx(i.num() as usize)).await?.into()) });
    let deck = id("mushraDeckGrid");
    deck.on("click", |e| {
        let key = e.get("target").call("closest", args!["[data-listen]"]).at("dataset.listen").text();
        if !key.is_empty() {
            spawn(listen(key));
        }
    });
    deck.on("input", |e| rate(&e.get("target")));
    deck.on("change", |_| if with(|s| s.revealed) { show_results() });
    id("mushraResultsPanel").on("click", |e| {
        let button = e.get("target").call("closest", args!["button"]);
        if button.at("dataset.export").some() {
            export_results();
        } else if let Ok(i) = button.at("dataset.apply").text().parse() {
            apply(i);
        }
    });
}
