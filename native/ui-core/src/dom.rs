//! Minimal DOM helpers for the island wiring (platform glue; the decision
//! logic lives in the island modules).

use wasm_bindgen::{prelude::*, JsCast};
use web_sys::{Document, Element, Window};

pub fn reflect_get(obj: &JsValue, key: &str) -> JsValue {
    js_sys::Reflect::get(obj, &JsValue::from_str(key)).unwrap_or(JsValue::NULL)
}

pub fn reflect_set(obj: &JsValue, key: &str, val: &JsValue) -> bool {
    js_sys::Reflect::set(obj, &JsValue::from_str(key), val).unwrap_or(false)
}

pub fn call_method(obj: &JsValue, name: &str, args: &[JsValue]) -> Option<JsValue> {
    let f = reflect_get(obj, name);
    if !f.is_function() {
        return None;
    }
    let func: js_sys::Function = f.unchecked_into();
    match args.len() {
        0 => func.call0(obj).ok(),
        1 => func.call1(obj, &args[0]).ok(),
        2 => func.call2(obj, &args[0], &args[1]).ok(),
        3 => func.call3(obj, &args[0], &args[1], &args[2]).ok(),
        4 => func.call4(obj, &args[0], &args[1], &args[2], &args[3]).ok(),
        5 => func
            .call5(obj, &args[0], &args[1], &args[2], &args[3], &args[4])
            .ok(),
        6 => func
            .call6(
                obj,
                &args[0],
                &args[1],
                &args[2],
                &args[3],
                &args[4],
                &args[5],
            )
            .ok(),
        _ => None,
    }
}

pub fn by_id(doc: &Document, id: &str) -> Option<Element> {
    doc.get_element_by_id(id)
}

pub fn str_prop(obj: &JsValue, key: &str) -> String {
    reflect_get(obj, key).as_string().unwrap_or_default()
}

pub fn bool_prop(obj: &JsValue, key: &str) -> bool {
    reflect_get(obj, key).as_bool().unwrap_or(false)
}

fn listen(target: &JsValue, event: &str, cb_js: &js_sys::Function) {
    let _ = call_method(
        target,
        "addEventListener",
        &[JsValue::from_str(event), JsValue::from(cb_js.clone())],
    );
}

/// Attach a `(ev) -> ()` listener; the closure is forgotten (page-lifetime).
pub fn on_event(target: &JsValue, event: &str, f: impl FnMut(JsValue) + 'static) {
    let cb = Closure::wrap(Box::new(f) as Box<dyn FnMut(JsValue)>);
    let func: &js_sys::Function = cb.as_ref().unchecked_ref();
    listen(target, event, func);
    cb.forget();
}

/// Attach a `() -> ()` listener; the closure is forgotten (page-lifetime).
pub fn on_simple(target: &JsValue, event: &str, f: impl FnMut() + 'static) {
    let cb = Closure::wrap(Box::new(f) as Box<dyn FnMut()>);
    let func: &js_sys::Function = cb.as_ref().unchecked_ref();
    listen(target, event, func);
    cb.forget();
}

pub fn set_timeout(window: &Window, delay_ms: i32, f: impl FnOnce() + 'static) -> i32 {
    let cb = Closure::once_into_js(f);
    window
        .set_timeout_with_callback_and_timeout_and_arguments_0(cb.unchecked_ref(), delay_ms)
        .unwrap_or(-1)
}

/// Capture-phase listener; the closure is forgotten (page-lifetime).
pub fn on_capture(target: &JsValue, event: &str, f: impl FnMut(JsValue) + 'static) {
    let cb = Closure::wrap(Box::new(f) as Box<dyn FnMut(JsValue)>);
    let _ = call_method(
        target,
        "addEventListener",
        &[JsValue::from_str(event), cb.as_ref().clone(), JsValue::TRUE],
    );
    cb.forget();
}

pub fn attr(el: &Element, name: &str) -> String {
    el.get_attribute(name).unwrap_or_default()
}

/// Update text in place on an existing single `#text` child to avoid DOM remove/insert style+layout invalidation.
pub fn set_text_in_place(el: &Element, text: &str) {
    if let Some(first) = el.first_child() {
        if el.child_nodes().length() == 1 && first.node_type() == web_sys::Node::TEXT_NODE {
            first.set_node_value(Some(text));
            return;
        }
    }
    el.set_text_content(Some(text));
}

pub fn set_hidden(el: &Element, hidden: bool) {
    let _ = if hidden {
        el.set_attribute("hidden", "")
    } else {
        el.remove_attribute("hidden")
    };
}

pub fn elements(list: &web_sys::NodeList) -> Vec<Element> {
    (0..list.length())
        .filter_map(|i| list.item(i)?.dyn_into::<Element>().ok())
        .collect()
}

/// All elements matching `selector`, in document order.
pub fn each(doc: &Document, selector: &str) -> Vec<Element> {
    doc.query_selector_all(selector)
        .map(|list| elements(&list))
        .unwrap_or_default()
}

pub fn js_value_of(el: &Element) -> JsValue {
    el.clone().into()
}

pub fn window_js(window: &Window) -> JsValue {
    window.clone().into()
}

pub fn document_js(doc: &Document) -> JsValue {
    doc.clone().into()
}
