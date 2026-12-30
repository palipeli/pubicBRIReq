//! Terse access to JS values: the page's shared objects (`state`,
//! `audioEngine`, ...), platform objects without a web-sys type, and the
//! functions the page still publishes on `window`.

use std::future::Future;

use gloo_events::EventListener;
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::{future_to_promise, JsFuture};

pub type R<T = J> = Result<T, JsValue>;
pub type Args = [J; 8];

/// A JS value. Reading from a missing one gives `undefined`, writing to it does
/// nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct J(pub JsValue);

pub const UNDEF: J = J(JsValue::UNDEFINED);
pub const NULL: J = J(JsValue::NULL);

#[macro_export]
macro_rules! args {
    ($($v:expr),* $(,)?) => { &[$(wasm_bindgen::JsValue::from($v)),*] };
}

/// `obj! { "key" => value, ... }`
#[macro_export]
macro_rules! obj {
    ($($k:expr => $v:expr),* $(,)?) => {{
        let o = $crate::js::J::object();
        $(o.set($k, $v);)*
        o
    }};
}

/// Array of anything that turns into a JS value.
#[macro_export]
macro_rules! arr {
    ($($v:expr),* $(,)?) => {{
        let a = js_sys::Array::new();
        $(a.push(&wasm_bindgen::JsValue::from($v));)*
        $crate::js::J::from(a)
    }};
}

fn key(k: &str) -> JsValue {
    JsValue::from_str(wasm_bindgen::intern(k))
}

impl J {
    pub fn object() -> J {
        J(js_sys::Object::new().into())
    }

    pub fn get(&self, k: &str) -> J {
        J(js_sys::Reflect::get(&self.0, &key(k)).unwrap_or(JsValue::UNDEFINED))
    }

    /// `get` along a dotted path.
    pub fn at(&self, path: &str) -> J {
        path.split('.').fold(self.clone(), |v, k| v.get(k))
    }

    pub fn get_key(&self, k: &JsValue) -> J {
        J(js_sys::Reflect::get(&self.0, k).unwrap_or(JsValue::UNDEFINED))
    }

    /// Property whose name is only known at run time (not interned).
    pub fn dynamic(&self, k: &str) -> J {
        self.get_key(&js_sys::JsString::from(k).into())
    }

    pub fn idx(&self, i: usize) -> J {
        J(js_sys::Reflect::get_u32(&self.0, i as u32).unwrap_or(JsValue::UNDEFINED))
    }

    pub fn set(&self, k: &str, v: impl Into<JsValue>) {
        let _ = js_sys::Reflect::set(&self.0, &key(k), &v.into());
    }

    pub fn set_idx(&self, i: usize, v: impl Into<JsValue>) {
        let _ = js_sys::Reflect::set_u32(&self.0, i as u32, &v.into());
    }

    pub fn delete(&self, k: &str) {
        if self.0.is_object() {
            let _ = js_sys::Reflect::delete_property(self.0.unchecked_ref::<js_sys::Object>(), &key(k));
        }
    }

    pub fn has(&self, k: &str) -> bool {
        js_sys::Reflect::has(&self.0, &key(k)).unwrap_or(false)
    }

    pub fn str(&self, k: &str) -> String {
        self.get(k).text()
    }

    /// The property as a number, NaN if it is not one.
    pub fn f64(&self, k: &str) -> f64 {
        self.get(k).num()
    }

    pub fn f64_or(&self, k: &str, default: f64) -> f64 {
        self.get(k).0.as_f64().unwrap_or(default)
    }

    pub fn bool(&self, k: &str) -> bool {
        self.get(k).truthy()
    }

    /// The string, or an empty one if the value is not a string.
    pub fn text(&self) -> String {
        self.0.as_string().unwrap_or_default()
    }

    pub fn num(&self) -> f64 {
        self.0.as_f64().unwrap_or(f64::NAN)
    }

    /// JS `Number(value)`.
    pub fn number(&self) -> f64 {
        js_sys::Number::from(self.0.clone()).value_of()
    }

    pub fn truthy(&self) -> bool {
        self.0.is_truthy()
    }

    /// Neither null nor undefined.
    pub fn some(&self) -> bool {
        !self.0.is_null() && !self.0.is_undefined()
    }

    pub fn is_fn(&self) -> bool {
        self.0.is_function()
    }

    pub fn opt(self) -> Option<J> {
        self.some().then_some(self)
    }

    pub fn or(self, other: J) -> J {
        if self.truthy() { self } else { other }
    }

    /// `Object.assign(this, other)`
    pub fn assign(&self, other: &J) {
        if self.0.is_object() && other.0.is_object() {
            js_sys::Object::assign(self.0.unchecked_ref::<js_sys::Object>(), other.0.unchecked_ref::<js_sys::Object>());
        }
    }

    pub fn len(&self) -> usize {
        self.f64_or("length", 0.0) as usize
    }

    pub fn push(&self, v: impl Into<JsValue>) {
        self.0.unchecked_ref::<js_sys::Array>().push(&v.into());
    }

    pub fn iter(&self) -> impl Iterator<Item = J> + '_ {
        (0..self.len()).map(|i| self.idx(i))
    }

    /// Call the method, or fail like JS would.
    pub fn try_call(&self, name: &str, args: &[JsValue]) -> R {
        let f = self.get(name);
        if !f.is_fn() {
            return Err(error(&format!("{name} is not a function")));
        }
        f.apply(&self.0, args)
    }

    /// Call the method; a missing one or an exception gives `undefined`.
    pub fn call(&self, name: &str, args: &[JsValue]) -> J {
        self.try_call(name, args).unwrap_or(UNDEF)
    }

    fn apply(&self, this: &JsValue, args: &[JsValue]) -> R {
        let f: &js_sys::Function = self.0.unchecked_ref();
        match args {
            [] => f.call0(this),
            [a] => f.call1(this, a),
            [a, b] => f.call2(this, a, b),
            [a, b, c] => f.call3(this, a, b, c),
            _ => f.apply(this, &args.iter().collect::<js_sys::Array>()),
        }
        .map(J)
    }

    pub fn invoke(&self, args: &[JsValue]) -> J {
        self.apply(&JsValue::UNDEFINED, args).unwrap_or(UNDEF)
    }

    pub fn construct(&self, args: &[JsValue]) -> R {
        let list: js_sys::Array = args.iter().collect();
        js_sys::Reflect::construct(self.0.unchecked_ref::<js_sys::Function>(), &list).map(J)
    }

    /// `await value`
    pub async fn wait(self) -> R {
        if !self.get("then").is_fn() {
            return Ok(self);
        }
        JsFuture::from(js_sys::Promise::resolve(&self.0)).await.map(J)
    }

    /// Call an async method and wait for it.
    pub async fn ask(&self, name: &str, args: &[JsValue]) -> R {
        self.try_call(name, args)?.wait().await
    }

    pub fn is_a(&self, class: &str) -> bool {
        let class = win().get(class);
        class.is_fn() && js_sys::Reflect::get_prototype_of(&self.0).is_ok()
            && class.call_has_instance(&self.0)
    }

    fn call_has_instance(&self, v: &JsValue) -> bool {
        let p: &js_sys::Object = self.0.unchecked_ref();
        J(p.clone().into()).get("prototype").try_call("isPrototypeOf", &[v.clone()]).is_ok_and(|r| r.truthy())
    }

    pub fn f32s(&self) -> Vec<f32> {
        self.0.dyn_ref::<js_sys::Float32Array>().map(|a| a.to_vec()).unwrap_or_default()
    }

    /// Numbers of a typed or plain array.
    pub fn f64s(&self) -> Vec<f64> {
        match self.0.dyn_ref::<js_sys::Float64Array>() {
            Some(a) => a.to_vec(),
            None => js_sys::Float64Array::new(&self.0).to_vec(),
        }
    }

    pub fn to<T: JsCast>(&self) -> Option<T> {
        self.0.clone().dyn_into().ok()
    }

    pub fn json(&self) -> String {
        js_sys::JSON::stringify(&self.0).ok().and_then(|s| s.as_string()).unwrap_or_default()
    }

    pub fn value(&self) -> serde_json::Value {
        serde_json::from_str(&self.json()).unwrap_or(serde_json::Value::Null)
    }

    // --- DOM ---

    /// `classList.toggle(name, on)`
    pub fn class(&self, name: &str, on: bool) {
        self.get("classList").call("toggle", args![name, on]);
    }

    pub fn all(&self, selector: &str) -> Vec<J> {
        self.call("querySelectorAll", args![selector]).iter().collect()
    }

    pub fn find(&self, selector: &str) -> J {
        self.call("querySelector", args![selector])
    }

    /// Update an element's text in place on its single `#text` child when possible.
    pub fn set_text(&self, text: &str) {
        if let Some(el) = self.0.dyn_ref::<web_sys::Element>() {
            crate::dom::set_text_in_place(el, text);
        } else {
            self.set("textContent", text);
        }
    }

    /// Page-lifetime event listener.
    pub fn on(&self, event: &'static str, f: impl FnMut(J) + 'static) {
        self.listen(event, gloo_events::EventListenerOptions::enable_prevent_default(), f);
    }

    pub fn on_passive(&self, event: &'static str, f: impl FnMut(J) + 'static) {
        self.listen(event, gloo_events::EventListenerOptions::default(), f);
    }

    /// In the capture phase.
    pub fn on_capture(&self, event: &'static str, f: impl FnMut(J) + 'static) {
        self.listen(event, gloo_events::EventListenerOptions { phase: gloo_events::EventListenerPhase::Capture, passive: false }, f);
    }

    fn listen(&self, event: &'static str, options: gloo_events::EventListenerOptions, mut f: impl FnMut(J) + 'static) {
        // Not by instanceof: ports and media streams of other realms pass too.
        if self.some() {
            let target: &web_sys::EventTarget = self.0.unchecked_ref();
            EventListener::new_with_options(target, event, options, move |e| f(J(e.into()))).forget();
        }
    }

    /// Listener for one event only.
    pub fn once(&self, event: &'static str, f: impl FnOnce(J) + 'static) {
        if self.some() {
            EventListener::once(self.0.unchecked_ref(), event, move |e| f(J(e.clone().into()))).forget();
        }
    }

    /// Event listener whose lifetime is managed by the returned guard (removed when dropped).
    pub fn listen_held(&self, event: &'static str, mut f: impl FnMut(J) + 'static) -> Option<EventListener> {
        self.some().then(|| {
            let target: &web_sys::EventTarget = self.0.unchecked_ref();
            EventListener::new_with_options(target, event, gloo_events::EventListenerOptions::enable_prevent_default(), move |e| f(J(e.into())))
        })
    }
}

macro_rules! from_js {
    ($($t:ty),*) => { $(impl From<$t> for J { fn from(v: $t) -> J { J(v.into()) } })* };
}
from_js!(JsValue, &str, String, f64, i32, u32, bool, js_sys::Array, js_sys::Object, js_sys::Float32Array, js_sys::Float64Array, js_sys::Uint8Array, js_sys::ArrayBuffer, js_sys::Promise, js_sys::Function);

impl From<J> for JsValue {
    fn from(v: J) -> JsValue {
        v.0
    }
}
impl From<&J> for JsValue {
    fn from(v: &J) -> JsValue {
        v.0.clone()
    }
}
impl FromIterator<J> for J {
    fn from_iter<T: IntoIterator<Item = J>>(items: T) -> J {
        items.into_iter().map(|v| v.0).collect::<js_sys::Array>().into()
    }
}

/// The global object.
pub fn win() -> J {
    thread_local!(static GLOBAL: J = J(js_sys::global().into()));
    GLOBAL.with(J::clone)
}

pub fn doc() -> J {
    thread_local!(static DOC: J = win().get("document"));
    DOC.with(J::clone)
}

/// Element by id, `null` if there is none.
pub fn id(name: &str) -> J {
    doc().call("getElementById", args![name])
}

pub fn text_of(name: &str, text: &str) {
    if let Some(el) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id(name)) {
        crate::dom::set_text_in_place(&el, text);
    }
}

pub fn create(tag: &str) -> J {
    doc().call("createElement", args![tag])
}

pub fn parse_json(text: &str) -> R {
    js_sys::JSON::parse(text).map(J)
}

/// A serde value as a JS value.
pub fn from_value(v: &serde_json::Value) -> J {
    parse_json(&v.to_string()).unwrap_or(NULL)
}

pub fn error(message: &str) -> JsValue {
    js_sys::Error::new(message).into()
}

/// `err?.message || err`
pub fn message(e: &JsValue) -> String {
    let m = J(e.clone()).str("message");
    if m.is_empty() { js_string(e) } else { m }
}

pub fn js_string(v: &JsValue) -> String {
    v.as_string().unwrap_or_else(|| js_sys::JsString::from(js_sys::Reflect::get(&js_sys::global(), &"String".into())
        .ok().and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        .and_then(|f| f.call1(&JsValue::UNDEFINED, v).ok()).and_then(|s| s.as_string()).unwrap_or_default().as_str()).into())
}

pub fn warn(what: &str, e: &JsValue) {
    win().get("console").call("warn", args![what, e]);
}

pub fn toast(text: &str, kind: &str) {
    crate::app::toast::show(text, kind, None);
}

/// JS `Number.toFixed`.
pub fn fix(x: f64, digits: u8) -> String {
    js_sys::Number::from(x).to_fixed(digits).map(String::from).unwrap_or_default()
}

/// "+" for zero and above, as in "+1.5".
pub fn signed(x: f64, digits: u8) -> String {
    format!("{}{}", if x >= 0.0 { "+" } else { "" }, fix(x, digits))
}

/// A number as JS prints it.
pub fn num_text(x: f64) -> String {
    js_string(&x.into())
}

/// JS `parseFloat`.
pub fn parse_float(s: &str) -> f64 {
    js_sys::parse_float(s)
}

/// JS `Math.round`.
pub fn round(x: f64) -> f64 {
    (x + 0.5).floor()
}

pub fn now() -> f64 {
    thread_local!(static PERF: web_sys::Performance = win().get("performance").0.unchecked_into());
    PERF.with(|p| p.now())
}

pub fn spawn(f: impl Future<Output = ()> + 'static) {
    wasm_bindgen_futures::spawn_local(f);
}

/// Run it; a failure is only logged.
pub fn detach(what: &'static str, f: impl Future<Output = R<()>> + 'static) {
    spawn(async move {
        if let Err(e) = f.await {
            warn(what, &e);
        }
    });
}

/// Publish a function on `window`. Missing arguments arrive as `undefined`.
pub fn expose(name: &str, f: impl Fn(Args) -> R<JsValue> + 'static) {
    win().set(name, function(f));
}

/// Publish an async function on `window`.
pub fn expose_async<F: Future<Output = R<JsValue>> + 'static>(name: &str, f: impl Fn(Args) -> F + 'static) {
    expose(name, move |a| Ok(future_to_promise(f(a)).into()));
}

#[allow(clippy::type_complexity)]
pub fn function(f: impl Fn(Args) -> R<JsValue> + 'static) -> JsValue {
    let f = move |a: JsValue, b: JsValue, c: JsValue, d: JsValue, e: JsValue, g: JsValue, h: JsValue, i: JsValue| {
        f([J(a), J(b), J(c), J(d), J(e), J(g), J(h), J(i)])
    };
    Closure::wrap(Box::new(f) as Box<dyn Fn(JsValue, JsValue, JsValue, JsValue, JsValue, JsValue, JsValue, JsValue) -> R<JsValue>>)
        .into_js_value()
}

/// Nothing to return.
pub const DONE: R<JsValue> = Ok(JsValue::UNDEFINED);

pub async fn sleep(ms: u32) {
    gloo_timers::future::TimeoutFuture::new(ms).await;
}

pub fn after(ms: u32, f: impl FnOnce() + 'static) {
    spawn(async move {
        sleep(ms).await;
        f();
    });
}

pub fn every(ms: u32, f: impl FnMut() + 'static) {
    gloo_timers::callback::Interval::new(ms, f).forget();
}

/// The two objects nearly everything shares.
pub fn state() -> J {
    thread_local!(static STATE: J = win().get("state"));
    STATE.with(J::clone)
}

/// `window[name]`, looked up until it exists: it is never replaced.
pub fn page_object(name: &str, held: &'static std::thread::LocalKey<std::cell::RefCell<J>>) -> J {
    held.with_borrow_mut(|h| {
        if !h.some() {
            *h = win().get(name);
        }
        h.clone()
    })
}

pub fn engine() -> J {
    thread_local!(static HELD: std::cell::RefCell<J> = const { std::cell::RefCell::new(UNDEF) });
    page_object("audioEngine", &HELD)
}

pub fn checked(name: &str) -> bool {
    id(name).bool("checked")
}

pub fn value_of(name: &str) -> String {
    id(name).str("value")
}
