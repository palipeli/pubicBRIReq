//! Live input: a device through the chain to a chosen output, and getting the sound
//! back when either changes under it.
//!
//! What Chromium does, and this relies on:
//! - `setSinkId` with the same value is a no-op; every real switch suspends the
//!   context on the way and restores it when it succeeds.
//! - A failed switch leaves the context suspended: it must be resumed.
//! - An element source stays with its first context, so a new context cannot play
//!   files.
//!
//! Every switch and resume therefore goes through one queue, and is verified by
//! watching the output clock. `window.liveRoutingState` is shared with
//! live_island.rs (device lists, details) and the tests.

use std::{cell::{Cell, RefCell}, future::Future, rc::Rc};

use app_core::{live as rules, wedge};
use futures_util::{future::{select, Either}, lock::Mutex};
use gloo_events::EventListener;
use gloo_timers::callback::Timeout;
use serde_json::Value;
use wasm_bindgen_futures::future_to_promise;

use super::{controls, engine::{self, audio_el, ctx, db_gain, file_playing, glide, spatial_playing}, mushra, persist, quick};
use crate::{args, arr, js::*, layout::tab_is, meters, obj};

const PREFS_KEY: &str = "pubic.live.v1";
const LOG_KEY: &str = "pubic.wedge.v1";

thread_local! {
    static PREFS: RefCell<Option<J>> = const { RefCell::new(None) };
    static QUEUE: Rc<Mutex<()>> = Rc::default();
    static RESTART: Cell<Option<Timeout>> = const { Cell::new(None) };
    static FPS: Cell<i32> = const { Cell::new(10) };
    static DETECTOR: RefCell<wedge::Detector> = RefCell::default();
    static BLINK: Cell<(bool, f64)> = const { Cell::new((true, 0.0)) };
    static BLINK_TIMER: Cell<Option<gloo_timers::callback::Interval>> = const { Cell::new(None) };
    static BLINKING: Cell<bool> = const { Cell::new(false) };
    static LEVEL: RefCell<String> = const { RefCell::new(String::new()) };
    static TRACK_ENDED: RefCell<Option<EventListener>> = const { RefCell::new(None) };
    static CTX_WATCHERS: RefCell<Vec<EventListener>> = const { RefCell::new(Vec::new()) };
    static WAKE_LISTENER: RefCell<Option<EventListener>> = const { RefCell::new(None) };
    static HIDDEN_GC: Cell<Option<Timeout>> = const { Cell::new(None) };
}

fn live() -> J {
    thread_local!(static HELD: RefCell<J> = const { RefCell::new(UNDEF) });
    page_object("liveRoutingState", &HELD)
}

fn is(key: &str) -> bool {
    live().bool(key)
}

fn set(key: &str, value: impl Into<wasm_bindgen::JsValue>) {
    live().set(key, value);
}

pub fn active() -> bool {
    quick::live(|l| l.active()) == Some(true)
}

fn date() -> f64 {
    js_sys::Date::now()
}

pub fn prefs() -> J {
    PREFS.with_borrow_mut(|p| p.get_or_insert_with(|| {
        let saved = win().get("localStorage").call("getItem", args![PREFS_KEY]).text();
        parse_json(&saved).ok().filter(J::truthy).unwrap_or_else(J::object)
    }).clone())
}

pub fn save_prefs(patch: &J) {
    let prefs = prefs();
    prefs.assign(patch);
    win().get("localStorage").call("setItem", args![PREFS_KEY, prefs.json()]);
}

// --- Log: what happened to the output, for a report of a silent session ---

fn save_log() {
    win().get("localStorage").call("setItem", args![LOG_KEY, live().get("wedgeLog").json()]);
}

pub fn log(kind: &str, data: J) {
    let entry = obj! { "t" => String::from(js_sys::Date::new_0().to_iso_string()), "kind" => kind };
    entry.assign(&data);
    let list = live().get("wedgeLog");
    list.push(entry);
    if list.len() > 200 {
        list.call("shift", &[]);
    }
    if date() - live().f64_or("wedgeLastPersistTs", 0.0) > 1000.0 {
        set("wedgeLastPersistTs", date());
        save_log();
    }
}

fn ctx_facts() -> J {
    let c = ctx().unwrap_or(NULL);
    obj! { "state" => c.get("state").opt().unwrap_or(NULL), "sinkId" => sink_id() }
}

fn with(facts: J, key: &str, value: impl Into<wasm_bindgen::JsValue>) -> J {
    facts.set(key, value);
    facts
}

fn sink_id() -> String {
    ctx().map_or(String::new(), |c| c.str("sinkId"))
}

fn running() -> bool {
    ctx().is_some_and(|c| c.str("state") == "running")
}

fn usable() -> Option<J> {
    ctx().filter(|c| c.str("state") != "closed")
}

/// One at a time, in order.
async fn queued<T>(label: &str, run: impl Future<Output = T>) -> T {
    let queue = QUEUE.with(Rc::clone);
    let _turn = queue.lock().await;
    log("op-start", obj! { "label" => label });
    let result = run.await;
    log("op-end", obj! { "label" => label });
    result
}

/// `None` if it takes longer.
async fn within<T>(ms: u32, f: impl Future<Output = T>) -> Option<T> {
    match select(Box::pin(f), Box::pin(sleep(ms))).await {
        Either::Left((v, _)) => Some(v),
        Either::Right(_) => None,
    }
}

// --- The dot on the Live icon ---

/// Yellow while the output is stuck, red while recording, green while live input is
/// processed. It blinks with the meter tick, sharing its page redraws; a timer runs
/// only without live input.
pub fn sync_icon() {
    let button = id("uiTabBtn-live");
    let dot = button.find(".live-dot");
    if !dot.some() {
        return;
    }
    let signal = if is("wedged") { "wedge" } else if is("recording") { "recording" } else if active() && running() { "processing" } else { "" };
    let data = button.get("dataset");
    if signal.is_empty() { data.delete("signal") } else { data.set("signal", signal) }
    let still = win().call("matchMedia", args!["(prefers-reduced-motion: reduce)"]).bool("matches");
    let blinking = !signal.is_empty() && !still;
    BLINKING.set(blinking);
    if !blinking {
        BLINK.set((true, 0.0));
        dot.get("style").set("opacity", "");
    }
    let timer = blinking && !active();
    let held = BLINK_TIMER.take();
    BLINK_TIMER.set(if timer { held.or_else(|| Some(gloo_timers::callback::Interval::new(200, blink))) } else { None });
}

/// Never quite 1 while it blinks: from or to 1 Chrome rebuilds the layers of the whole
/// page, 9 ms with the EQ drawer open, else it only passes the number on.
const LIT: &str = "0.999";

thread_local! {
    static LIVE_DOT_STYLE: RefCell<Option<J>> = const { RefCell::new(None) };
}

fn blink() {
    if quick::hidden() {
        return;
    }
    let (on, at) = BLINK.get();
    if BLINKING.get() && now() - at >= 450.0 {
        BLINK.set((!on, now()));
        LIVE_DOT_STYLE.with_borrow_mut(|slot| {
            let style = slot.get_or_insert_with(|| id("uiTabBtn-live").find(".live-dot").get("style"));
            style.set("opacity", if on { "0" } else { LIT });
        });
    }
}

fn set_wedged(on: bool) {
    if quick::live(|l| l.wedged()) != Some(on) {
        set("wedged", on);
        sync_icon();
    }
}

fn show_status(text: &str, on: bool) {
    text_of("liveRoutingStatusText", text);
    id("liveRoutingStatusDot").set("className", format!("w-2.5 h-2.5 rounded-full shrink-0 {}", if on { "bg-rose-400 shadow-[0_0_8px_rgba(251,113,133,0.9)]" } else { "bg-slate-500" }));
    text_of("liveInputToggleBtn", if is("busy") { "Working…" } else if on || is("wantActive") { "Stop live input" } else { "Start live input" });
}

fn show_waiting() {
    show_status(&format!("Waiting for {}…", waiting_for()), false);
}

fn show_live() {
    show_status(&status_text(), true);
}

fn input_name() -> String {
    live().get("inputLabel").or("audio input".into()).text()
}

fn status_text() -> String {
    if is("heldSource") {
        format!("Waiting for {}…", label_of(&saved_output()).unwrap_or("the output device".into()))
    } else {
        format!("Live: {}", input_name())
    }
}

// --- Devices, remembered by name and group: ids change between sessions ---

fn saved_input() -> Value {
    rules::saved_identity(&prefs().value(), 0)
}

fn saved_output() -> Value {
    rules::saved_identity(&prefs().value(), 1)
}

fn label_of(identity: &Value) -> Option<String> {
    identity["label"].as_str().filter(|l| !l.is_empty()).map(Into::into)
}

fn waiting_for() -> String {
    live().get("inputLabel").0.as_string().filter(|l| !l.is_empty())
        .or_else(|| label_of(&saved_input())).unwrap_or("input device".into())
}

fn find_device(devices: &J, kind: &str, saved: &Value) -> Option<J> {
    let Value::Array(list) = devices.value() else { return None };
    if saved.is_null() {
        return None;
    }
    let i = usize::try_from(rules::match_device_index(&list, kind, saved)).ok()?;
    devices.iter().filter(|d| d.str("kind") == kind).nth(i)
}

fn media_devices() -> J {
    win().at("navigator.mediaDevices")
}

/// `{deviceId, label, groupId}` of the option chosen in a device select.
fn chosen(select: &str) -> Option<J> {
    let el = id(select);
    let option = el.get("selectedOptions").idx(0).opt()?;
    let device = el.str("value");
    let data = option.get("dataset");
    (!device.is_empty()).then(|| obj! { "deviceId" => device, "label" => data.str("deviceLabel"), "groupId" => data.str("groupId") })
}

fn remember_devices() {
    let patch = J::object();
    if let Some(d) = chosen("liveInputSelect").filter(|d| d.bool("label") || label_of(&saved_input()).is_none()) {
        patch.set("inputDeviceId", d.get("deviceId"));
        patch.set("inputLabel", d.get("label"));
        patch.set("inputDevice", d);
    }
    if let Some(d) = chosen("liveOutputSelect").filter(|d| d.bool("label") || label_of(&saved_output()).is_none()) {
        patch.set("outputLabel", d.get("label"));
        patch.set("outputDevice", d);
    }
    save_prefs(&patch);
}

/// Try again with growing pauses while the input device is away.
fn schedule_restart() {
    if !is("wantActive") || active() || is("busy") || is("restartTimer") {
        return;
    }
    let attempt = live().f64_or("restartAttempt", 0.0) as i32 + 1;
    set("restartAttempt", attempt);
    set("restartTimer", true);
    RESTART.set(Some(Timeout::new(rules::restart_delay_ms(attempt).max(0) as u32, || {
        set("restartTimer", false);
        if is("wantActive") && !active() && !is("busy") {
            spawn(start(false));
        }
    })));
}

/// The autoplay policy may hold a context back until a click or a key.
fn resume_on_gesture() {
    if is("gestureResumeArmed") {
        return;
    }
    set("gestureResumeArmed", true);
    for event in ["pointerdown", "keydown"] {
        win().once(event, |_| {
            if is("gestureResumeArmed") {
                set("gestureResumeArmed", false);
                set("autoSuspended", false);
                recover("gesture");
            }
        });
    }
}

// --- Switching and resuming, always from the queue ---

#[derive(Clone, Copy, Default)]
struct Outcome {
    ok: bool,
    timed_out: bool,
}

/// Run an operation of the context. While it runs, its own suspends are expected.
/// The wait is bounded: Chromium's queue can stall, and then only a new context
/// helps.
async fn operate(what: &'static str, call: J, ms: u32, mut facts: J) -> (Outcome, String) {
    let started = date();
    set("sinkTransitionInFlight", true);
    log(&format!("{what}-start"), facts.clone());
    let done = within(ms, call.wait()).await;
    set("sinkTransitionInFlight", false);
    let now = ctx_facts();
    for key in ["state", "sinkId"] {
        facts = with(facts, key, now.get(key));
    }
    facts = with(facts, "durMs", date() - started);
    let (outcome, name) = match done {
        None => (Outcome { ok: false, timed_out: true }, "TimeoutError".to_string()),
        Some(Ok(_)) => (Outcome { ok: true, timed_out: false }, String::new()),
        Some(Err(e)) => (Outcome::default(), J(e).get("name").or("Error".into()).text()),
    };
    let end = if outcome.ok { "ok" } else if outcome.timed_out { "timeout" } else { "error" };
    if !outcome.ok {
        facts = with(facts, "errorName", name.as_str());
    }
    log(&format!("{what}-{end}"), facts);
    (outcome, name)
}

async fn set_sink(device: &str) -> (Outcome, String) {
    let Some(ctx) = usable().filter(|c| c.has("setSinkId")) else { return (Outcome::default(), "unsupported".into()) };
    let facts = obj! { "from" => sink_id(), "to" => device };
    operate("setsink", ctx.call("setSinkId", args![device]), 3000, facts).await
}

async fn resume() -> Outcome {
    let Some(ctx) = usable() else { return Outcome::default() };
    if running() {
        return Outcome { ok: true, timed_out: false };
    }
    let (mut o, _) = operate("resume", ctx.call("resume", &[]), 1500, J::object()).await;
    o.ok &= running();
    o
}

/// Suspending drops the output stream and resuming opens a new one: the only way to
/// restart the default output, which has no other to switch to.
async fn restart_stream() -> Outcome {
    if let Some(ctx) = ctx() {
        set("sinkTransitionInFlight", true);
        let _ = within(500, ctx.call("suspend", &[]).wait()).await;
    }
    log("stream-restart", ctx_facts());
    resume().await
}

struct Flow {
    code: i32,
    dt: f64,
    cdt: Option<f64>,
}

async fn measure_flow(ms: u32) -> Option<Flow> {
    let clocks = |c: &J| (c.f64("currentTime"), c.call("getOutputTimestamp", &[]).get("contextTime").0.as_f64());
    let (t0, c0) = clocks(&usable()?);
    sleep(ms).await;
    let ctx = usable()?;
    let (t1, c1) = clocks(&ctx);
    let code = match ctx.str("state").as_str() { "running" => 0, "suspended" => 1, "interrupted" => 2, "closed" => 3, _ => 4 };
    Some(Flow { code, dt: t1 - t0, cdt: c0.zip(c1).map(|(a, b)| b - a) })
}

/// Whether sound really leaves: the context runs and both its clocks advance at
/// about real time. Moving meters prove nothing, they are before the output.
async fn verify(label: &str, ms: u32) -> bool {
    let should_flow = active() || !audio_el().bool("paused");
    let least = (ms as f64 / 2000.0).max(0.03);
    let flows = |f: &Flow| f.code == 0 && f.dt > least && f.cdt.is_none_or(|c| c > least * 0.5);
    let note = |label: String, ok: bool, f: &Flow| log("probe", obj! {
        "label" => label, "ok" => ok, "state" => ctx_facts().get("state"), "sinkId" => sink_id(),
        "dt" => round(f.dt * 1000.0) / 1000.0, "cdt" => f.cdt.map_or(NULL, |c| (round(c * 1000.0) / 1000.0).into()), "minDt" => least,
    });
    let Some(first) = measure_flow(ms).await else { return false };
    let ok = match rules::probe_classify(first.code, first.dt, first.cdt.unwrap_or(f64::NAN), first.cdt.is_some(), ms as f64, should_flow) {
        1 | 3 => true,
        // A healthy stream may start slowly; a dead one keeps crawling.
        2 => {
            let second = measure_flow(ms).await;
            let ok = second.as_ref().is_some_and(flows);
            if let Some(f) = &second {
                note(format!("{label}-ext"), ok, f);
            }
            ok
        }
        _ => false,
    };
    note(label.into(), ok, &first);
    ok
}

/// Take the live input off the chain while the output is lost and the default one
/// would feed it back.
fn hold_input(on: bool) {
    let source = live().get("sourceNode");
    if !source.truthy() || (live().get("heldSource") == source) == on {
        return;
    }
    if on {
        source.call("disconnect", &[]);
    } else {
        source.call("connect", args![live().get("gainNode")]);
    }
    set("heldSource", if on { source } else { NULL });
    log("live-input-hold", obj! { "on" => on });
}

struct Target {
    device: String,
    absent: bool,
    feeds_back: bool,
}

async fn target() -> Target {
    let saved = saved_output();
    if !saved.is_null() {
        if let Some(Ok(devices)) = within(3000, media_devices().call("enumerateDevices", &[]).wait()).await {
            if let Some(d) = find_device(&devices, "audiooutput", &saved).filter(|d| d.str("deviceId") != "default") {
                return Target { device: d.str("deviceId"), absent: false, feeds_back: false };
            }
            // The usual virtual cable setup: the default output is the live input's
            // own device ("Default - <name>").
            let input = live().str("inputLabel");
            let default = devices.iter().find(|d| d.str("kind") == "audiooutput" && d.str("deviceId") == "default").map_or(String::new(), |d| d.str("label"));
            let lower = input.to_lowercase();
            let feeds_back = (lower.contains("blackhole") || lower.contains("(virtual)")) && default.ends_with(&input);
            return Target { device: String::new(), absent: true, feeds_back };
        }
        log("resolve-target-enumerate-timeout", NULL);
    }
    Target { device: value_of("liveOutputSelect"), absent: false, feeds_back: false }
}

async fn still_needed() -> bool {
    let Some(ctx) = usable() else { return false };
    if (active() || !audio_el().bool("paused")) && ctx.str("state") != "running" && !is("autoSuspended") {
        return true;
    }
    let target = target().await;
    if !target.device.is_empty() && sink_id() != target.device {
        return true;
    }
    if is("sinkNeedsRebind") {
        if !verify("pending-check", 250).await {
            return true;
        }
        set("sinkNeedsRebind", false);
    }
    false
}

/// Get the sound back. Events only ask for it here; the work is one run at a time,
/// and a request during one makes another if it is still needed.
pub fn recover(reason: &str) -> J {
    log("recovery-request", with(ctx_facts(), "reason", reason));
    let running = live().get("recoveryPromise");
    if is("inRecoveryLadder") || running.truthy() {
        set("recoveryPending", true);
        // From inside the run, waiting for it would never end.
        return if is("inRecoveryLadder") { js_sys::Promise::resolve(&wasm_bindgen::JsValue::FALSE).into() } else { running };
    }
    // Starting runs this too, but nothing is stuck then.
    if is("sinkNeedsRebind") && !reason.starts_with("start") && (active() || file_playing()) {
        set_wedged(true);
    }
    let reason = reason.to_string();
    let promise: J = future_to_promise(async move {
        let ok = queued(&format!("ladder:{reason}"), climb(&reason)).await;
        set("recoveryPromise", NULL);
        set("wedgeRecoveryInFlight", false);
        if is("recoveryPending") {
            set("recoveryPending", false);
            spawn(async move {
                if still_needed().await {
                    recover(&format!("{}:again", reason.trim_end_matches(":again")));
                }
            });
        }
        Ok(ok.into())
    }).into();
    set("recoveryPromise", &promise);
    promise
}

async fn attempt(n: i32, reason: &str, rebind: bool) -> (bool, bool) {
    let target = target().await;
    let from = sink_id();
    let to = target.device.as_str();
    log("attempt-start", obj! { "attempt" => n, "targetId" => to, "savedAbsent" => target.absent, "curSink" => from.as_str(), "forceRebind" => rebind });
    if target.feeds_back {
        hold_input(true);
    }
    let mut stuck = false;
    // A lost output cannot resume: leave it first.
    let leaving = !from.is_empty() && from != to;
    if !running() && !leaving {
        stuck |= resume().await.timed_out;
    }
    // A device just plugged in is listed before it can play; bound at once it may
    // stay silent.
    let appeared = live().f64_or("outputAppearedTs", 0.0);
    if !to.is_empty() && from != to && appeared > 0.0 {
        let wait = rules::settle_wait_ms(appeared, date());
        if wait > 0.0 {
            log("output-settle-wait", obj! { "waitMs" => round(wait) });
            sleep(wait as u32).await;
        }
    }
    let mut steps: Vec<&str> = vec![];
    if from != to {
        steps.push(to);
    } else if !to.is_empty() && (rebind || n > 1) {
        // The same device again: only the way over the default one restarts it.
        set("wedgeStage", 2);
        steps.extend(["", to]);
    } else if to.is_empty() && running() && (n > 1 || ["detector", "manual", "wedge"].iter().any(|r| reason.starts_with(r))) {
        set("wedgeStage", 2);
        stuck |= restart_stream().await.timed_out;
    }
    let mut sink_stuck = false;
    for device in steps {
        let (o, _) = set_sink(device).await;
        sink_stuck |= o.timed_out;
        if !o.ok {
            stuck |= resume().await.timed_out;
        }
        if sink_stuck {
            break;
        }
    }
    if leaving && !sink_stuck && !stuck && !running() {
        stuck |= resume().await.timed_out;
    }
    if !target.feeds_back && sink_id() == to {
        hold_input(false);
    }
    let ok = verify(&format!("attempt-{n}"), 300).await;
    (ok, stuck || sink_stuck)
}

async fn climb(reason: &str) -> bool {
    if usable().is_none() {
        return false;
    }
    set("inRecoveryLadder", true);
    set("wedgeRecoveryInFlight", true);
    set("wedgeStage", 1);
    let started = date();
    let rebind = is("sinkNeedsRebind");
    set("sinkNeedsRebind", false); // events meanwhile set it again
    log("recovery-start", with(ctx_facts(), "reason", reason));
    let mut ok = false;
    for n in 1..=3 {
        if usable().is_none() {
            break;
        }
        let (verified, stuck) = attempt(n, reason, rebind).await;
        ok = verified;
        if ok || n == 3 {
            break;
        }
        if stuck {
            // More on this context would queue behind the stuck operation.
            log("ladder-timeout-escalate", obj! { "attempt" => n });
            break;
        }
        let can_recreate = active() && date() - live().f64_or("lastRecreateTs", 0.0) >= 10_000.0
            && (audio_el().bool("paused") || engine().bool("mediaSourceIsDummy"));
        let wait = wedge::retry_wait_ms(n, date() - live().f64_or("devicesChangedTs", 0.0), can_recreate);
        if wait < 0.0 {
            break;
        }
        sleep(wait as u32).await;
    }
    if !ok && (active() || !audio_el().bool("paused")) {
        set("wedgeStage", 3);
        ok = recreate().await;
    }
    set("inRecoveryLadder", false);
    if ok {
        set("wedgeStage", 0);
    } else {
        set("sinkNeedsRebind", true);
    }
    set_wedged(!ok && (active() || file_playing()));
    let facts = with(with(ctx_facts(), "reason", reason), "verified", ok);
    log("recovery-end", with(facts, "durMs", date() - started));
    show_latency();
    if !ok && (is("wantActive") || !audio_el().bool("paused")) {
        toast("Audio output could not be restored automatically — replug the device or press Reset audio output.", "warn");
    }
    if ok && active() {
        show_live();
    }
    ok
}

/// The last resort: a new context, as a browser restart would give. Not while a file
/// plays, whose element cannot move to it.
async fn recreate() -> bool {
    let was_live = is("wantActive") || active();
    let file = file_playing();
    let e = engine();
    log("recreate-start", obj! { "wasLive" => was_live, "fileWasPlaying" => file });
    if file && e.bool("mediaSource") && !e.bool("mediaSourceIsDummy") {
        log("recreate-refused-file", NULL);
        toast("Audio output stalled during file playback — reload the page to restore it (live monitoring has been reset).", "warn");
        return false;
    }
    if !was_live && !file {
        return false;
    }
    let since = date() - live().f64_or("lastRecreateTs", 0.0);
    if since < 10_000.0 {
        log("recreate-cooldown", obj! { "sinceMs" => since });
        return false;
    }
    set("lastRecreateTs", date());
    win().call("stopSpatial", &[]);
    if was_live {
        stop(true);
    }
    sleep(150).await;
    if let Err(e) = engine::recreate().await {
        log("recreate-error", obj! { "error" => message(&e) });
        toast("Audio recovery failed — refresh the page if sound is missing.", "error");
        return false;
    }
    CTX_WATCHERS.with_borrow_mut(Vec::clear);
    set("ctxWatchdogAttached", false);
    watch_context();
    let _ = refresh_devices().await;
    let target = target().await;
    if !target.device.is_empty() && sink_id() != target.device && !set_sink(&target.device).await.0.ok {
        resume().await;
    }
    if !running() {
        resume().await;
    }
    if was_live {
        start(true).await;
    }
    if target.feeds_back {
        hold_input(true);
    }
    let ok = verify("post-recreate", 400).await;
    if e.bool("mediaSourceIsDummy") {
        toast("Audio engine was reset after a wedge; file playback needs a page refresh. Live input was restored.", "warn");
    }
    log("recreate-end", obj! { "verified" => ok });
    ok
}

/// Ask for a recovery when the context stops by itself.
fn watch_context() {
    let Some(ctx) = ctx() else { return };
    if is("ctxWatchdogAttached") {
        return;
    }
    set("ctxWatchdogAttached", true);
    let ours = || is("sinkTransitionInFlight") || is("inRecoveryLadder");
    CTX_WATCHERS.with_borrow_mut(|watchers| {
        watchers.clear();
        let c = ctx.clone();
        if let Some(l) = ctx.listen_held("statechange", move |_| {
            log("statechange", ctx_facts());
            sync_icon();
            show_latency();
            if matches!(c.str("state").as_str(), "suspended" | "interrupted") && is("wantActive") && !is("autoSuspended") {
                if ours() {
                    return log("statechange-suppressed", NULL);
                }
                set("sinkNeedsRebind", true);
                recover("statechange");
            }
        }) {
            watchers.push(l);
        }
        if let Some(l) = ctx.listen_held("error", |_| {
            log("ctx-error", ctx_facts());
            if (active() || is("wantActive") || !audio_el().bool("paused")) && !is("sinkTransitionInFlight") {
                set("sinkNeedsRebind", true);
                recover("ctx-error");
            }
        }) {
            watchers.push(l);
        }
        if let Some(l) = ctx.listen_held("sinkchange", move |_| {
            log("sinkchange", ctx_facts());
            show_latency();
            if !ours() && sink_id() != value_of("liveOutputSelect") && (is("wantActive") || !audio_el().bool("paused")) {
                set("sinkNeedsRebind", true);
                recover("sinkchange");
            }
        }) {
            watchers.push(l);
        }
    });
}

fn show_latency() {
    win().call("updateLiveLatencyReadout", &[]);
}

async fn refresh_devices() -> R {
    win().ask("refreshLiveDeviceLists", &[]).await
}

/// Switch to the output chosen in the select.
async fn apply_output() -> bool {
    if !ctx().is_some_and(|c| c.has("setSinkId")) {
        return false;
    }
    let device = value_of("liveOutputSelect");
    let choice = chosen("liveOutputSelect");
    queued("manual-sink", async move {
        let (o, name) = set_sink(&device).await;
        if o.ok {
            set("sinkNeedsRebind", false);
            let label = choice.as_ref().map_or(String::new(), |c| c.str("label"));
            save_prefs(&obj! { "outputDevice" => choice.unwrap_or(NULL), "outputLabel" => label });
            log("manual-sink-ok", obj! { "deviceId" => device });
            if is("heldSource") {
                hold_input(false);
                show_live();
            }
        } else {
            log("manual-sink-failed", obj! { "deviceId" => device, "errorName" => name.as_str() });
            resume().await;
            id("liveOutputSelect").set("value", sink_id());
            toast(&format!("Output device switch failed ({name}): kept previous output."), "error");
        }
        show_latency();
        if is("wantActive") && !running() && !is("autoSuspended") {
            resume_on_gesture();
        }
        o.ok
    }).await
}

// --- Start and stop ---

/// `recreated`: called from the recovery, on the new context.
pub async fn start(recreated: bool) {
    if is("busy") || active() {
        return;
    }
    if !media_devices().get("getUserMedia").is_fn() {
        return toast("Live input needs getUserMedia (HTTPS or localhost, Chromium recommended).", "error");
    }
    if mushra::auditioning() {
        return toast("Live input is unavailable during a MUSHRA session — end or leave the MUSHRA tab first.", "error");
    }
    win().call("stopSpatial", &[]);
    set("busy", true);
    set("wantActive", true);
    set("autoSuspended", false);
    show_status("Requesting device…", false);
    let result = open(recreated).await;
    set("busy", false);
    if let Err(e) = result {
        let name = J(e.clone()).str("name");
        match name.as_str() {
            "NotFoundError" | "OverconstrainedError" => {} // away: wait for it
            "NotAllowedError" => {
                set("wantActive", false);
                save_prefs(&obj! { "liveWasActive" => false });
                toast("Live input failed: Microphone permission denied — allow it in the browser site settings (see the mic prompt).", "error");
            }
            _ => toast(&format!("Live input failed: {}", message(&e)), "error"),
        }
    }
    if active() {
        if ctx().is_some_and(|c| c.str("state") == "suspended") {
            show_status(&format!("Live: {} (suspended — click anywhere to resume)", input_name()), true);
        } else {
            show_live();
        }
    } else if is("wantActive") {
        show_waiting();
        schedule_restart();
    } else {
        show_status("Live input idle", false);
    }
}

async fn open(recreated: bool) -> R<()> {
    let ctx = engine::ensure()?;
    let devices = media_devices().ask("enumerateDevices", &[]).await.unwrap_or(arr![]);
    let saved = saved_input();
    let known = find_device(&devices, "audioinput", &saved);
    if !saved.is_null() && devices.len() > 0 && known.is_none() {
        return Ok(()); // away: wait for it
    }
    let device = known.map(|d| d.str("deviceId")).filter(|d| !d.is_empty()).unwrap_or_else(|| value_of("liveInputSelect"));
    let wanted = from_value(&rules::gum_constraints((!device.is_empty()).then_some(device.as_str()), engine::ctx_prefs().0 as i32));
    if !wanted.get("deviceId").some() {
        wanted.delete("deviceId");
    }
    let stream = media_devices().ask("getUserMedia", args![obj! { "audio" => wanted }]).await?;
    let track = stream.call("getAudioTracks", &[]).idx(0);
    let label = track.get("label").or(id("liveInputSelect").get("selectedOptions").idx(0).get("textContent")).text();
    let device = track.call("getSettings", &[]).get("deviceId").or(device.into()).text();
    set("inputLabel", label.as_str());
    set("activeDeviceId", device.as_str());
    save_prefs(&obj! { "inputLabel" => label.as_str(), "inputDeviceId" => device });

    let source = ctx.try_call("createMediaStreamSource", args![&stream])?;
    let gain = ctx.try_call("createGain", &[])?;
    gain.get("gain").set("value", db_gain(gain_db()));
    source.call("connect", args![&gain]);
    gain.call("connect", args![engine().get("liveInputBus")]);
    let analyser = ctx.try_call("createAnalyser", &[])?;
    analyser.set("fftSize", 512);
    set("analyserConnected", false);
    set("stream", &stream);
    set("sourceNode", source);
    set("gainNode", gain);
    set("analyser", analyser);
    set("active", true);
    sync_icon();
    TRACK_ENDED.set(track.listen_held("ended", move |_| {
        if live().get("stream") == stream && is("wantActive") {
            stop(true);
            show_waiting();
            schedule_restart();
        }
    }));
    audio_el().call("pause", &[]);
    controls::park();
    // A microphone in front of speakers can howl.
    if !label.to_lowercase().contains("blackhole") && !engine().bool("limiterEnabled") {
        controls::toggle_limiter();
        toast("Live input is not BlackHole — safety limiter enabled (feedback protection).", "warn");
    }
    set("lastActivityTs", now());
    set("restartAttempt", 0);
    save_prefs(&obj! { "liveWasActive" => true });
    spawn(sync_wake_lock());
    let _ = refresh_devices().await;
    remember_devices();
    watch_context();
    let _ = recover(if recreated { "start-recreated" } else { "start" }).wait().await;
    if self::ctx() != Some(ctx) {
        // Replaced meanwhile; the recovery has attached the stream to the new one.
        log("start-ctx-replaced", obj! { "fromRecreation" => recreated });
        return Ok(());
    }
    if !running() {
        resume_on_gesture();
    }
    engine::wake_meters();
    show_latency();
    toast(&format!("Live input: {} — route app audio to the matching virtual device output.", input_name()), "success");
    Ok(())
}

/// `keep_intent`: only until the device is back or the context replaced.
pub fn stop(keep_intent: bool) {
    if !keep_intent {
        set("wantActive", false);
        set("restartAttempt", 0);
        set("restartTimer", false);
        RESTART.set(None);
        save_prefs(&obj! { "liveWasActive" => false });
        show_status("Live input idle", false);
    }
    if !active() {
        return;
    }
    let l = live();
    let (gain, source, stream) = (l.get("gainNode"), l.get("sourceNode"), l.get("stream"));
    TRACK_ENDED.set(None);
    set("active", false);
    sync_icon();
    for key in ["stream", "sourceNode", "heldSource", "gainNode", "analyser"] {
        set(key, NULL);
    }
    show_level(-96.0);
    glide(&gain, 0.0, 0.015);
    after(80, move || {
        gain.call("disconnect", &[]);
        source.call("disconnect", &[]);
    });
    for track in stream.call("getTracks", &[]).iter() {
        track.call("stop", &[]);
    }
    set("lastActivityTs", now());
    set("analyserConnected", false);
    set("activeDeviceId", "");
    spawn(sync_wake_lock());
    if !keep_intent {
        show_status("Live input idle", false);
    }
}

fn restart() {
    if !is("busy") {
        if active() {
            stop(true);
        }
        spawn(start(false));
    }
}

fn gain_db() -> f64 {
    Some(parse_float(&value_of("liveInputGainSlider"))).filter(|v| v.is_finite()).unwrap_or(0.0)
}

/// Linear gain for `liveInputBus` (separated from the player volume).
pub fn output_gain_linear() -> f64 {
    let l = live();
    if l.bool("muted") { 0.0 } else { db_gain(l.f64_or("outputGainDb", 0.0)) }
}

fn sync_live_volume() {
    let l = live();
    let (muted, db) = (l.bool("muted"), l.f64_or("outputGainDb", 0.0));
    text_of("liveOutVolLabel", &if muted { "MUTE".into() } else { format!("{} dB", signed(db, 1)) });
    let btn = id("liveMuteBtn");
    btn.set("textContent", if muted { "Unmute" } else { "Mute" });
    btn.set("className", format!("lg-btn px-2.5 py-1 text-xs font-semibold{}", if muted { " lg-btn-rose" } else { "" }));
    let slider = id("liveOutVolSlider");
    if slider.some() && doc().get("activeElement") != slider {
        slider.set("value", num_text(db));
    }
    glide(&engine().get("liveInputBus"), output_gain_linear(), 0.01);
}

// --- Meters, power, detection ---

fn show_level(db: f64) {
    let text = if db <= -90.0 { "in -∞".to_string() } else { format!("in {} dBFS", fix(db, 1)) };
    if LEVEL.with_borrow(|t| *t != text) {
        text_of("liveInputDb", &text);
        LEVEL.set(text);
    }
}

/// Part of the engine's meter tick.
pub fn meter_tick(at: f64, repaint: bool) {
    if !active() {
        return;
    }
    if repaint && !quick::hidden() {
        blink();
    }
    let Some(Some(analyser)) = quick::live(|l| l.analyser()) else { return };
    // It only feeds the Live tab's readout.
    let shown = tab_is("live") && !quick::hidden();
    if quick::live(|l| l.analyser_connected()) != Some(shown) {
        let l = live();
        l.get("gainNode").call(if shown { "connect" } else { "disconnect" }, args![&analyser]);
        l.set("analyserConnected", shown);
    }
    if !shown {
        return;
    }
    quick::live(|l| {
        l.set_last_meter(at);
        l.set_meter_frames(l.meter_frames().unwrap_or(0.0) + 1.0);
    });
    if repaint {
        let peak = meters::peak(&analyser);
        show_level(if peak > 1e-6 { 20.0 * peak.log10() } else { -96.0 });
    }
}

pub fn meter_fps() -> i32 {
    FPS.get()
}

fn effective_fps() -> i32 {
    let (p, battery) = (prefs(), live().get("battery"));
    let raw = p.get("meterFps").opt().map_or(String::new(), |v| js_string(&v.0));
    rules::effective_meter_fps(&raw, p.bool("powerSaver"), if battery.truthy() { battery.bool("charging") as i32 } else { -1 })
}

fn apply_fps() {
    FPS.set(effective_fps());
    win().set("__liveMeterFps", FPS.get());
}

async fn sync_wake_lock() {
    let want = prefs().bool("keepAwake") && active();
    let held = live().get("wakeLock");
    if want && !held.truthy() {
        let lock = win().at("navigator.wakeLock").ask("request", args!["screen"]).await.unwrap_or(NULL);
        WAKE_LISTENER.set(lock.listen_held("release", |_| {
            WAKE_LISTENER.set(None);
            set("wakeLock", NULL);
        }));
        set("wakeLock", lock);
    } else if !want && held.truthy() {
        WAKE_LISTENER.set(None);
        let _ = held.ask("release", &[]).await;
        set("wakeLock", NULL);
    }
}

fn suspend_unless(needed: fn() -> bool) {
    let Some(ctx) = ctx() else { return };
    spawn(async move {
        if ctx.ask("suspend", &[]).await.is_ok() {
            // Something may have started meanwhile.
            if active() || !audio_el().bool("paused") || needed() {
                ctx.call("resume", &[]);
            } else {
                set("autoSuspended", true);
            }
        }
    });
}

fn suspends_idle() -> bool {
    prefs().get("suspendIdle").0 != false
}

/// Once a second: rest while nothing has played for a minute.
pub fn suspend_if_idle() {
    if active() || spatial_playing() || file_playing() {
        return;
    }
    let idle = now() - live().f64_or("lastActivityTs", 0.0);
    if running() && suspends_idle() && idle >= 60_000.0 {
        suspend_unless(spatial_playing);
    }
}

fn wake_suspended() {
    if is("autoSuspended") {
        set("autoSuspended", false);
        if let Some(ctx) = ctx() {
            ctx.call("resume", &[]);
        }
    }
}

/// Sound should flow but does not: the context is suspended, or a clock stands still
/// or crawls. Called by the meter tick, and once a second in case that has stopped.
/// Hot path (runs ~4 Hz even while hidden): uses typed `quick` getters exclusively.
pub fn detect_wedge(at: f64) {
    let Some((busy, auto_suspended, is_active)) = quick::live(|l| {
        if (at - l.wedge_sampled()).abs() < 240.0 {
            return None;
        }
        l.set_wedge_sampled(at);
        let busy = l.recovery_promise().is_truthy() || l.in_recovery_ladder() || l.sink_transition_in_flight();
        Some((busy, l.auto_suspended(), l.active()))
    }).flatten() else {
        return;
    };
    let should_flow = is_active || spatial_playing() || file_playing();
    let ctx = if should_flow && !auto_suspended { quick::engine(|e| e.ctx()).flatten() } else { None };
    let verdict = DETECTOR.with_borrow_mut(|d| match ctx {
        _ if busy => d.sample(at, 2, 0, 0.0, 0.0, 0.0),
        None => d.sample(at, 0, 0, 0.0, 0.0, 0.0),
        Some(c) => {
            let code = quick::ctx_state_code(&c);
            let heard = c.output_timestamp().and_then(|t| t.context_time()).unwrap_or(f64::NAN);
            d.sample(at, 1, code, c.current_time(), heard, c.base_latency().unwrap_or(0.0))
        }
    });
    match verdict {
        0 => set_wedged(false),
        2.. => set_wedged(true),
        _ => {}
    }
    if verdict == 3 {
        log("detector-trigger", ctx_facts());
        set("sinkNeedsRebind", true);
        // By name: the regression suite replaces it.
        let run = win().call("requestAudioRecovery", args!["detector"]);
        spawn(async move {
            let _ = run.wait().await;
            DETECTOR.with_borrow_mut(|d| d.recovered(now()));
        });
    }
}

/// Live input was on when the page was left.
async fn auto_start() {
    let saved = win().get("localStorage").call("getItem", args!["biriUiActiveTab"]).text();
    if rules::auto_start_allowed(prefs().bool("liveWasActive"), saved == "mushra", tab_is("mushra")) {
        resume_on_gesture();
        sleep(600).await;
        start(false).await;
    }
}

pub fn init_state() {
    let s = from_value(&serde_json::json!({
        "stream": null, "sourceNode": null, "gainNode": null, "analyser": null,
        "active": false, "busy": false, "wantActive": false, "restartTimer": false, "restartAttempt": 0, "activeDeviceId": "",
        "ctxWatchdogAttached": false, "sinkNeedsRebind": false, "sinkTransitionInFlight": false, "inRecoveryLadder": false,
        "recoveryPromise": null, "recoveryPending": false, "wedgeLog": [], "wedgeStage": 0, "wedgeLastSampleTs": 0,
        "wedgeRecoveryInFlight": false, "wedged": false, "recording": false, "lastRecreateTs": 0,
        "outputPresentPrev": true, "outputAppearedTs": 0, "devicesChangedTs": 0, "heldSource": null,
        "gestureResumeArmed": false, "inputLabel": "", "devicesKnown": false, "battery": null, "wakeLock": null,
        "autoSuspended": false, "lastActivityTs": 0, "meterFrames": 0, "meterFpsMeasured": 0, "lastFpsTs": 0, "lastFpsFrames": 0,
        "outputGainDb": 0.0, "muted": false,
    }));
    let old = parse_json(&win().get("localStorage").call("getItem", args![LOG_KEY]).text()).unwrap_or(NULL);
    if js_sys::Array::is_array(&old.0) {
        s.set("wedgeLog", old.call("slice", args![-200]));
    }
    s.set("sabAvailable", win().get("SharedArrayBuffer").some() && win().bool("crossOriginIsolated"));
    s.set("mstpAvailable", win().get("MediaStreamTrackProcessor").some());
    win().set("liveRoutingState", s);
}

fn refresh_details() {
    win().call("refreshLiveDetails", &[]);
}

fn init_routing() {
    if let Some(db) = prefs().get("inputGainDb").0.as_f64() {
        id("liveInputGainSlider").set("value", num_text(db));
        text_of("liveInputGainLabel", &format!("{} dB", signed(db, 1)));
    }
    if let Some(db) = prefs().get("liveOutputGainDb").0.as_f64() {
        set("outputGainDb", db.clamp(-60.0, 12.0));
    }
    if prefs().bool("liveMuted") {
        set("muted", true);
    }
    sync_live_volume();
    id("liveInputToggleBtn").on("click", |_| if active() || is("wantActive") { stop(false) } else { spawn(start(false)) });
    id("liveResetAudioBtn").on("click", |_| {
        set("autoSuspended", false);
        set("lastRecreateTs", 0);
        set("sinkNeedsRebind", true);
        spawn(async {
            let ok = recover("manual-reset").wait().await.is_ok_and(|r| r.truthy());
            if ok {
                toast("Audio output reset: sound path verified.", "success");
            } else {
                toast("Audio output reset failed — see console dumpWedgeLog().", "error");
            }
        });
    });
    id("liveInputRefreshBtn").on("click", |_| spawn(async {
        let _ = refresh_devices().await;
        toast("Audio device list refreshed.", "info");
    }));
    id("liveInputGainSlider").on("input", |_| {
        let db = gain_db();
        text_of("liveInputGainLabel", &format!("{} dB", signed(db, 1)));
        save_prefs(&obj! { "inputGainDb" => db });
        glide(&live().get("gainNode"), db_gain(db), 0.015);
    });
    id("liveOutputSelect").on("change", |_| spawn(async {
        apply_output().await;
    }));
    id("liveInputSelect").on("change", |_| {
        remember_devices();
        if active() || is("wantActive") {
            restart();
        }
    });
    for select in ["liveCtxSampleRateSelect", "liveLatencyHintSelect"] {
        id(select).on("change", |_| {
            persist::save_settings();
            show_latency();
        });
    }
    // The saved output, once there is a context.
    spawn(async {
        while ctx().is_none() {
            sleep(400).await;
        }
        if prefs().bool("outputLabel") && !value_of("liveOutputSelect").is_empty() {
            apply_output().await;
        }
        show_latency();
    });
    show_status("Live input idle", false);
}

fn init_power() {
    let p = prefs();
    let shown = |key: &str, allowed: &[i32]| js_string(&p.get(key).0).parse().ok().filter(|v| allowed.contains(v));
    if let Some(v) = shown("irLatency", &[0, 128, 256, 512, 1024]) {
        id("liveIrLatencySelect").set("value", v.to_string());
    }
    // The same setting twice, once next to the spectrum.
    const RATES: [&str; 2] = ["liveMeterRateSelect", "graphRateSelect"];
    if let Some(v) = shown("meterFps", &[60, 30, 20, 15, 10, 5]) {
        id(RATES[0]).set("value", v.to_string());
    }
    id(RATES[1]).set("value", value_of(RATES[0]));
    id("livePowerSaverCheck").set("checked", p.bool("powerSaver"));
    id("liveKeepAwakeCheck").set("checked", p.bool("keepAwake"));
    id("liveSuspendIdleCheck").set("checked", suspends_idle());
    set("lastActivityTs", now());

    for name in RATES {
        id(name).on("change", move |_| {
            let value = value_of(name);
            for other in RATES {
                id(other).set("value", value.as_str());
            }
            save_prefs(&obj! { "meterFps" => value.parse::<i32>().unwrap_or(10) });
            apply_fps();
            refresh_details();
        });
    }
    id("livePowerSaverCheck").on("change", |_| {
        save_prefs(&obj! { "powerSaver" => checked("livePowerSaverCheck") });
        apply_fps();
        refresh_details();
    });
    id("liveIrLatencySelect").on("change", |_| {
        // null: as the preset says.
        save_prefs(&obj! { "irLatency" => value_of("liveIrLatencySelect").parse::<i32>().map_or(NULL, Into::into) });
        engine::schedule();
        refresh_details();
    });
    id("liveKeepAwakeCheck").on("change", |_| {
        save_prefs(&obj! { "keepAwake" => checked("liveKeepAwakeCheck") });
        spawn(sync_wake_lock());
    });
    id("liveSuspendIdleCheck").on("change", |_| {
        save_prefs(&obj! { "suspendIdle" => checked("liveSuspendIdleCheck") });
        set("lastActivityTs", now());
        if !suspends_idle() {
            wake_suspended();
        }
    });
    audio_el().on("play", |_| {
        set("lastActivityTs", now());
        wake_suspended();
    });
    audio_el().on("pause", |_| set("lastActivityTs", now()));
    doc().on("visibilitychange", |_| {
        if quick::hidden() {
            save_log();
            // Immediately release idle workers and transient synthesis caches when backgrounded.
            super::ash_synth::on_hidden();
            crate::spatial::on_hidden();
            crate::graph_render::on_hidden();
            crate::meters::on_hidden();
            super::briq::on_hidden();
            super::surround::on_hidden();
            crate::live_island::sync_timer();
            HIDDEN_GC.set(Some(Timeout::new(4_000, || {
                if quick::hidden() {
                    super::cores::collect_soon();
                }
            })));
            if suspends_idle() && !active() && !file_playing() && !spatial_playing() && running() {
                suspend_unless(|| !quick::hidden());
            }
            return;
        }
        HIDDEN_GC.set(None);
        crate::graph_render::on_visible();
        crate::live_island::sync_timer();
        wake_suspended();
        spawn(sync_wake_lock());
        // A device changed while hidden can leave a running context with a dead output.
        let stopped = ctx().is_some_and(|c| c.str("state") == "suspended") && is("wantActive") && !is("autoSuspended");
        if is("sinkNeedsRebind") || stopped {
            recover("visibility");
        }
    });
    win().on("beforeunload", |_| save_log());

    // Hidden synced DSP/limiter controls in #uiHiddenStatus.
    for (button, original) in [("liveDspToggleBtn", "audioDspToggleBtn"), ("liveLimiterBtn", "audioLimiterBtn")] {
        id(button).on("click", move |_| {
            id(original).call("click", &[]);
            win().call("refreshLiveControlLabels", &[]);
        });
    }
    // Live output volume & mute are independent of player volume/mute.
    id("liveMuteBtn").on("click", |_| {
        let muted = !is("muted");
        set("muted", muted);
        save_prefs(&obj! { "liveMuted" => muted });
        sync_live_volume();
        win().call("refreshLiveControlLabels", &[]);
    });
    id("liveOutVolSlider").on("input", |_| {
        let db = parse_float(&value_of("liveOutVolSlider")).clamp(-60.0, 12.0);
        set("outputGainDb", db);
        set("muted", false);
        save_prefs(&obj! { "liveOutputGainDb" => db, "liveMuted" => false });
        sync_live_volume();
        win().call("refreshLiveControlLabels", &[]);
    });
    id("liveClipLed").on("click", |_| {
        id("audioClipLed").call("click", &[]);
        id("liveClipLed").set("className", "lg-pill px-2.5 py-1 text-[10px] font-mono font-bold text-slate-400 shrink-0 transition cursor-pointer");
    });
    apply_fps();
}

/// Before the islands, which call these.
pub fn init() {
    init_routing();
    init_power();
    expose("loadLivePrefs", |_| Ok(prefs().into()));
    expose("saveLivePrefs", |[patch, ..]| {
        save_prefs(&patch);
        Ok(prefs().into())
    });
    expose("wedgeLog", |[kind, data, ..]| {
        log(&kind.text(), data);
        DONE
    });
    expose("dumpWedgeLog", |_| {
        save_log();
        Ok(live().get("wedgeLog").call("slice", &[]).into())
    });
    expose("setLiveRecording", |[on, ..]| {
        set("recording", on.truthy());
        sync_icon();
        DONE
    });
    expose("setLiveRoutingStatus", |[text, on, ..]| {
        show_status(&text.text(), on.truthy());
        DONE
    });
    expose("getSavedInputIdentity", |_| Ok(from_value(&saved_input()).into()));
    expose("getSavedOutputIdentity", |_| Ok(from_value(&saved_output()).into()));
    expose("matchLiveDevice", |[devices, kind, saved, ..]| Ok(find_device(&devices, &kind.text(), &saved.value()).unwrap_or(NULL).into()));
    expose("waitingForLabel", |_| Ok(waiting_for().into()));
    expose("liveStatusText", |_| Ok(status_text().into()));
    expose("scheduleLiveRestart", |_| {
        schedule_restart();
        DONE
    });
    expose("requestAudioRecovery", |[reason, ..]| Ok(recover(&reason.or("manual".into()).text()).into()));
    expose_async("resumeLiveContext", |_| async {
        if usable().is_none() || is("autoSuspended") {
            return Ok(false.into());
        }
        if running() { Ok(true.into()) } else { recover("resume").wait().await.map(Into::into) }
    });
    expose("ensureCtxWatchdog", |_| {
        watch_context();
        DONE
    });
    expose_async("applyLiveOutputSink", |_| async { Ok(apply_output().await.into()) });
    expose_async("startLiveInput", |_| async {
        start(false).await;
        DONE
    });
    expose("stopLiveInput", |[opts, ..]| {
        stop(opts.bool("keepIntent"));
        DONE
    });
    expose("restartLiveInput", |_| {
        restart();
        DONE
    });
    expose("effectiveLiveMeterFps", |_| Ok(effective_fps().into()));
    expose("applyLiveMeterFps", |_| {
        apply_fps();
        DONE
    });
    expose("maybeAutoSuspendContext", |_| {
        suspend_if_idle();
        DONE
    });
    expose("resumeAutoSuspendedContext", |_| {
        wake_suspended();
        DONE
    });
    expose("wedgeReset", |_| {
        DETECTOR.take();
        DONE
    });
    expose("detectAndRecoverWedge", |[at, ..]| {
        detect_wedge(at.0.as_f64().unwrap_or_else(now));
        DONE
    });
}

/// Once everything else is there.
pub fn begin() {
    show_latency();
    spawn(async {
        let _ = refresh_devices().await;
    });
    spawn(auto_start());
}
