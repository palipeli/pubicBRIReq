//! What the meter tick reads several times a second, in one step each: a typed getter
//! is a plain property access in JS. `J::get` looks its key up, makes handles and
//! leaves garbage, which showed as CPU time at ten frames a second.

use std::cell::RefCell;

use wasm_bindgen::prelude::*;
use web_sys::AnalyserNode;

use crate::js::J;

#[wasm_bindgen]
extern "C" {
    /// `window.audioEngine`
    pub type Engine;
    #[wasm_bindgen(method, getter)]
    pub fn ctx(this: &Engine) -> Option<Context>;
    #[wasm_bindgen(method, getter, js_name = analyserL)]
    pub fn left(this: &Engine) -> Option<AnalyserNode>;
    #[wasm_bindgen(method, getter, js_name = analyserR)]
    pub fn right(this: &Engine) -> Option<AnalyserNode>;
    #[wasm_bindgen(method, getter, js_name = fftAnalyser)]
    pub fn fft(this: &Engine) -> Option<AnalyserNode>;
    #[wasm_bindgen(method, getter, js_name = fftTapConnected)]
    pub fn fft_tap(this: &Engine) -> bool;
    #[wasm_bindgen(method, getter, js_name = meterTapConnected)]
    pub fn meter_tap(this: &Engine) -> bool;
    #[wasm_bindgen(method, getter, js_name = trackLoaded)]
    pub fn track_loaded(this: &Engine) -> bool;
    #[wasm_bindgen(method, getter)]
    pub fn clipped(this: &Engine) -> bool;
    #[wasm_bindgen(method, setter, js_name = lastMeterTs)]
    pub fn set_last_meter(this: &Engine, at: f64);

    /// An AudioContext, or what a test puts in its place.
    pub type Context;
    #[wasm_bindgen(method, getter, js_name = state)]
    pub fn state_val(this: &Context) -> JsValue;
    #[wasm_bindgen(method, getter, js_name = currentTime)]
    pub fn current_time(this: &Context) -> f64;
    #[wasm_bindgen(method, getter, js_name = baseLatency)]
    pub fn base_latency(this: &Context) -> Option<f64>;
    #[wasm_bindgen(method, js_name = getOutputTimestamp)]
    pub fn output_timestamp(this: &Context) -> Option<OutputTimestamp>;

    pub type OutputTimestamp;
    #[wasm_bindgen(method, getter, js_name = contextTime)]
    pub fn context_time(this: &OutputTimestamp) -> Option<f64>;

    /// `window.liveRoutingState`
    pub type Live;
    #[wasm_bindgen(method, getter)]
    pub fn active(this: &Live) -> bool;
    #[wasm_bindgen(method, getter)]
    pub fn analyser(this: &Live) -> Option<AnalyserNode>;
    #[wasm_bindgen(method, getter, js_name = analyserConnected)]
    pub fn analyser_connected(this: &Live) -> bool;
    #[wasm_bindgen(method, getter, js_name = wedgeLastSampleTs)]
    pub fn wedge_sampled(this: &Live) -> f64;
    #[wasm_bindgen(method, setter, js_name = wedgeLastSampleTs)]
    pub fn set_wedge_sampled(this: &Live, at: f64);
    #[wasm_bindgen(method, getter, js_name = recoveryPromise)]
    pub fn recovery_promise(this: &Live) -> JsValue;
    #[wasm_bindgen(method, getter, js_name = inRecoveryLadder)]
    pub fn in_recovery_ladder(this: &Live) -> bool;
    #[wasm_bindgen(method, getter, js_name = sinkTransitionInFlight)]
    pub fn sink_transition_in_flight(this: &Live) -> bool;
    #[wasm_bindgen(method, getter, js_name = autoSuspended)]
    pub fn auto_suspended(this: &Live) -> bool;
    #[wasm_bindgen(method, getter)]
    pub fn wedged(this: &Live) -> bool;
    #[wasm_bindgen(method, setter, js_name = lastMeterTs)]
    pub fn set_last_meter(this: &Live, at: f64);
    #[wasm_bindgen(method, getter, js_name = meterFrames)]
    pub fn meter_frames(this: &Live) -> Option<f64>;
    #[wasm_bindgen(method, setter, js_name = meterFrames)]
    pub fn set_meter_frames(this: &Live, n: f64);

    /// `window.state`
    pub type State;
    #[wasm_bindgen(method, getter, js_name = visibleCurves)]
    pub fn curves(this: &State) -> Curves;
    #[wasm_bindgen(method, getter, js_name = fMin)]
    pub fn f_min(this: &State) -> f64;
    #[wasm_bindgen(method, getter, js_name = fMax)]
    pub fn f_max(this: &State) -> f64;
    pub type Curves;
    #[wasm_bindgen(method, getter, js_name = liveFft)]
    pub fn live_fft(this: &Curves) -> bool;

    /// The file player's `<audio>` element.
    pub type Player;
    #[wasm_bindgen(method, getter)]
    pub fn paused(this: &Player) -> bool;
    #[wasm_bindgen(method, getter)]
    pub fn ended(this: &Player) -> bool;

    #[wasm_bindgen(extends = web_sys::Window)]
    pub type Page;
    #[wasm_bindgen(method, getter, js_name = __spatialPlaying)]
    pub fn spatial_playing(this: &Page) -> Option<bool>;
}

/// The objects live as long as the page; only their fields change.
#[derive(Default)]
struct Held {
    engine: Option<Engine>,
    live: Option<Live>,
    state: Option<State>,
    player: Option<Player>,
}

thread_local! {
    static HELD: RefCell<Held> = RefCell::default();
    static PAGE: Page = js_sys::global().unchecked_into();
    static DOCUMENT: Option<web_sys::Document> = web_sys::window().and_then(|w| w.document());
}

/// Once all of them exist.
pub fn hold() {
    let win = crate::js::win();
    fn of<T: JsCast>(v: J) -> Option<T> {
        v.opt().map(|v| v.0.unchecked_into())
    }
    HELD.set(Held {
        engine: of(win.get("audioEngine")),
        live: of(win.get("liveRoutingState")),
        state: of(win.get("state")),
        player: of(win.get("audioEl")),
    });
}

pub fn engine<T>(f: impl FnOnce(&Engine) -> T) -> Option<T> {
    HELD.with_borrow(|h| h.engine.as_ref().map(f))
}

pub fn live<T>(f: impl FnOnce(&Live) -> T) -> Option<T> {
    HELD.with_borrow(|h| h.live.as_ref().map(f))
}

pub fn state<T>(f: impl FnOnce(&State) -> T) -> Option<T> {
    HELD.with_borrow(|h| h.state.as_ref().map(f))
}

pub fn file_playing() -> bool {
    HELD.with_borrow(|h| h.player.as_ref().is_some_and(|p| !p.paused() && !p.ended()))
}

pub fn spatial_playing() -> bool {
    PAGE.with(|p| p.spatial_playing()).unwrap_or(false)
}

pub fn hidden() -> bool {
    DOCUMENT.with(|d| d.as_ref().is_some_and(web_sys::Document::hidden))
}

pub fn focused() -> bool {
    DOCUMENT.with(|d| d.as_ref().and_then(|d| d.has_focus().ok())).unwrap_or(false)
}

/// 0 = running, 2 = closed, 1 = other — without allocating a Rust String.
pub fn ctx_state_code(c: &Context) -> i32 {
    thread_local! {
        static RUNNING: JsValue = JsValue::from_str("running");
        static CLOSED: JsValue = JsValue::from_str("closed");
    }
    let s = c.state_val();
    if RUNNING.with(|r| *r == s) {
        0
    } else if CLOSED.with(|r| *r == s) {
        2
    } else {
        1
    }
}
