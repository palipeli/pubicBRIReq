//! Small helpers over JS values.

use std::cell::RefCell;
use std::thread::LocalKey;

use js_sys::{Array, Float32Array, Float64Array, Function, Object, Promise, Reflect};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

pub fn get(o: &JsValue, key: &str) -> JsValue {
    Reflect::get(o, &JsValue::from_str(key)).unwrap_or(JsValue::UNDEFINED)
}

pub fn set(o: &JsValue, key: &str, value: impl Into<JsValue>) {
    let _ = Reflect::set(o, &JsValue::from_str(key), &value.into());
}

/// `o[key]` as a number; NaN when it is none.
pub fn num(o: &JsValue, key: &str) -> f64 {
    get(o, key).as_f64().unwrap_or(f64::NAN)
}

pub fn flag(o: &JsValue, key: &str) -> bool {
    get(o, key).is_truthy()
}

pub fn text(o: &JsValue, key: &str) -> String {
    get(o, key).as_string().unwrap_or_default()
}

pub fn present(v: &JsValue) -> bool {
    !v.is_null() && !v.is_undefined()
}

pub fn len(v: &JsValue) -> u32 {
    num(v, "length") as u32
}

pub fn at(v: &JsValue, i: u32) -> JsValue {
    Reflect::get_u32(v, i).unwrap_or(JsValue::UNDEFINED)
}

pub fn object(pairs: &[(&str, JsValue)]) -> Object {
    let o = Object::new();
    for (k, v) in pairs {
        set(&o, k, v.clone());
    }
    o
}

pub fn array<T: Into<JsValue>>(items: impl IntoIterator<Item = T>) -> Array {
    items.into_iter().map(Into::into).collect()
}

pub fn error(msg: impl AsRef<str>) -> JsValue {
    js_sys::Error::new(msg.as_ref()).into()
}

/// Message of a thrown value.
pub fn message(e: &JsValue) -> String {
    let stack = text(e, "stack");
    if !stack.is_empty() {
        return stack;
    }
    let msg = text(e, "message");
    if !msg.is_empty() {
        return msg;
    }
    e.as_string().unwrap_or_else(|| format!("{e:?}"))
}

/// Await `v` if it is a promise.
pub async fn settle(v: JsValue) -> Result<JsValue, JsValue> {
    match v.dyn_into::<Promise>() {
        Ok(p) => JsFuture::from(p).await,
        Err(v) => Ok(v),
    }
}

pub fn call(f: &Function, args: &[JsValue]) -> Result<JsValue, JsValue> {
    f.apply(&JsValue::NULL, &args.iter().collect::<Array>())
}

/// `o[name](...args)`.
pub fn method(o: &JsValue, name: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let f: Function = get(o, name).dyn_into().map_err(|_| error(format!("missing method {name}")))?;
    f.apply(o, &args.iter().collect::<Array>())
}

/// Any typed array or array, converted to f64.
pub fn f64_vec(v: &JsValue) -> Vec<f64> {
    Float64Array::new(v).to_vec()
}

/// A Float32Array held as a JsValue (not copied).
pub fn f32_array(v: JsValue) -> Float32Array {
    v.unchecked_into()
}

/// A place in a queue of jobs that run one at a time; ends when dropped.
pub struct Turn(Function);

impl Drop for Turn {
    fn drop(&mut self) {
        let _ = self.0.call0(&JsValue::NULL);
    }
}

/// Wait for the job ahead in the queue whose last place is in `tail`.
pub async fn turn(tail: &'static LocalKey<RefCell<Option<Promise>>>) -> Turn {
    let mut release = None;
    let mine = Promise::new(&mut |resolve, _| release = Some(resolve));
    if let Some(ahead) = tail.with(|t| t.replace(Some(mine))) {
        let _ = JsFuture::from(ahead).await;
    }
    Turn(release.expect("the executor runs at once"))
}

/// Same object (JS `===`).
pub fn same(a: &JsValue, b: &JsValue) -> bool {
    js_sys::Object::is(a, b)
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = warn)]
    pub fn log_warn(msg: &str);
    #[wasm_bindgen(js_namespace = console, js_name = error)]
    pub fn log_error(msg: &str);
}
