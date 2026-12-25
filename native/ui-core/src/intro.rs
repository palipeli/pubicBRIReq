//! Intro tour island: DOM wiring ported 1:1 from `js/intro-screen.js`
//! (guided slides over the existing index.html markup, auto-advance at
//! 5200ms synced with the CSS fill, scroll lock with scrollbar
//! compensation, "Do not show again" localStorage suppression, replay
//! via the info button, forced via ?intro / #intro).

use std::cell::RefCell;
use std::rc::Rc;

use wasm_bindgen::{prelude::*, JsCast};
use web_sys::{Document, Element, HtmlButtonElement, HtmlInputElement, Window};

use crate::dom;

const LS_KEY: &str = "mybrirIntroDoNotShow";
const AUTO_MS: i32 = 5200;

struct Intro {
    window: Window,
    doc: Document,
    overlay: Element,
    card: Option<Element>,
    btn_prev: Element,
    btn_next: Element,
    btn_skip: Element,
    slides: Vec<Element>,
    dots: Vec<Element>,
    counter: Option<Element>,
    auto_fill: Option<Element>,
    suppress_chk: Option<Element>,
    idx: usize,
    timer: Option<i32>,
    scroll_locked: bool,
    prev_overflow: String,
    prev_padding: String,
    opener: Option<Element>,
    reduced_motion: bool,
}

type Shared = Rc<RefCell<Intro>>;


fn is_open(st: &Shared) -> bool {
    !st.borrow().overlay.class_list().contains("hidden")
}

fn ls_get(window: &Window, key: &str) -> Option<String> {
    let ls = window.local_storage().ok().flatten()?;
    ls.get_item(key).ok().flatten()
}

fn ls_set(window: &Window, key: &str, val: &str) {
    if let Ok(Some(ls)) = window.local_storage() {
        let _ = ls.set_item(key, val);
    }
}

fn is_suppressed(st: &Shared) -> bool {
    ls_get(&st.borrow().window, LS_KEY).as_deref() == Some("1")
}

fn set_suppressed(st: &Shared, on: bool) {
    let w = st.borrow().window.clone();
    if on {
        ls_set(&w, LS_KEY, "1");
    } else {
        let _ = w.local_storage().ok().flatten().map(|ls| ls.remove_item(LS_KEY));
    }
}

fn suppress_checked(st: &Shared) -> bool {
    let guard = st.borrow();
    match &guard.suppress_chk {
        Some(el) => el
            .clone()
            .dyn_into::<HtmlInputElement>()
            .map(|i| i.checked())
            .unwrap_or(false),
        None => false,
    }
}

fn reflow(el: &Element) {
    if let Ok(html) = el.clone().dyn_into::<web_sys::HtmlElement>() {
        let _ = html.offset_width();
    }
}

fn focus_el(el: &Element) {
    // NOTE: web-sys HtmlElement::focus() traps ("unreachable") in this
    // build; the reflective call path is proven by the other handlers.
    let _ = dom::call_method(&dom::js_value_of(el), "focus", &[]);
}

fn style_set(el: &Element, prop: &str, val: &str) {
    if let Ok(html) = el.clone().dyn_into::<web_sys::HtmlElement>() {
        let _ = html.style().set_property(prop, val);
    }
}

fn style_get(el: &Element, prop: &str) -> String {
    match el.clone().dyn_into::<web_sys::HtmlElement>() {
        Ok(html) => html.style().get_property_value(prop).unwrap_or_default(),
        Err(_) => String::new(),
    }
}

fn lock_scroll(st: &Shared) {
    let (root, already) = {
        let s = st.borrow();
        (s.doc.document_element(), s.scroll_locked)
    };
    if already {
        return;
    }
    let Some(root) = root else { return };
    reflow(&root);
    let width_before = root.client_width();
    let prev_overflow = style_get(&root, "overflow");
    let prev_padding = style_get(&root, "padding-right");
    style_set(&root, "overflow", "hidden");
    reflow(&root);
    let shift = root.client_width() - width_before;
    if shift > 0 {
        style_set(&root, "padding-right", &format!("{shift}px"));
    }
    let mut s = st.borrow_mut();
    s.scroll_locked = true;
    s.prev_overflow = prev_overflow;
    s.prev_padding = prev_padding;
}

fn unlock_scroll(st: &Shared) {
    let (root, prev_o, prev_p, was) = {
        let mut s = st.borrow_mut();
        let was = s.scroll_locked;
        s.scroll_locked = false;
        (
            s.doc.document_element(),
            std::mem::take(&mut s.prev_overflow),
            std::mem::take(&mut s.prev_padding),
            was,
        )
    };
    if !was {
        return;
    }
    if let Some(root) = root {
        style_set(&root, "overflow", &prev_o);
        style_set(&root, "padding-right", &prev_p);
    }
}

fn restart_auto_fill(st: &Shared, run: bool) {
    let auto_fill = st.borrow().auto_fill.clone();
    let Some(fill) = auto_fill else { return };
    let _ = fill.class_list().remove_1("run");
    style_set(&fill, "animation-play-state", "");
    if run {
        reflow(&fill);
        let _ = fill.class_list().add_1("run");
    }
}

fn clear_timer(st: &Shared) {
    let (window, timer) = {
        let mut s = st.borrow_mut();
        (s.window.clone(), s.timer.take())
    };
    if let Some(id) = timer {
        window.clear_timeout_with_handle(id);
    }
}

fn schedule_auto(st: &Shared) {
    clear_timer(st);
    restart_auto_fill(st, false);
    let (reduced, done) = {
        let s = st.borrow();
        (s.reduced_motion, s.idx + 1 >= s.slides.len())
    };
    if reduced || done {
        return;
    }
    restart_auto_fill(st, true);
    let window = st.borrow().window.clone();
    let st2 = st.clone();
    let id = dom::set_timeout(&window, AUTO_MS, move || {
        let next = st2.borrow().idx + 1;
        go_to(&st2, next);
    });
    st.borrow_mut().timer = Some(id);
}

fn pause_auto(st: &Shared) {
    clear_timer(st);
    if let Some(fill) = st.borrow().auto_fill.clone() {
        style_set(&fill, "animation-play-state", "paused");
    }
}

fn resume_auto(st: &Shared) {
    if !is_open(st) {
        return;
    }
    schedule_auto(st);
}

fn go_to(st: &Shared, i: usize) {
    let (slides, dots, counter, btn_prev, btn_skip, btn_next, idx) = {
        let mut s = st.borrow_mut();
        let last = s.slides.len().saturating_sub(1);
        s.idx = i.min(last);
        (
            s.slides.clone(),
            s.dots.clone(),
            s.counter.clone(),
            s.btn_prev.clone(),
            s.btn_skip.clone(),
            s.btn_next.clone(),
            s.idx,
        )
    };
    for (j, slide) in slides.iter().enumerate() {
        let _ = slide.class_list().toggle_with_force("active", j == idx);
        let _ = slide.set_attribute("aria-hidden", if j == idx { "false" } else { "true" });
    }
    for (j, dot) in dots.iter().enumerate() {
        let on = j == idx;
        let _ = dot.class_list().toggle_with_force("active", on);
        if on {
            let _ = dot.set_attribute("aria-current", "true");
        } else {
            let _ = dot.remove_attribute("aria-current");
        }
    }
    if let Some(counter) = counter {
        counter.set_text_content(Some(&format!("{} / {}", idx + 1, slides.len())));
    }
    if let Ok(btn) = btn_prev.clone().dyn_into::<HtmlButtonElement>() {
        btn.set_disabled(idx == 0);
    }
    style_set(&btn_prev, "opacity", if idx == 0 { "0.45" } else { "" });
    style_set(
        &btn_skip,
        "visibility",
        if idx + 1 >= slides.len() { "hidden" } else { "" },
    );
    btn_next.set_text_content(Some(if idx + 1 >= slides.len() {
        "Get started"
    } else {
        "Next"
    }));
    schedule_auto(st);
}

fn show(st: &Shared) {
    if is_open(st) {
        return;
    }
    let opener = {
        let s = st.borrow();
        match s.doc.active_element() {
            Some(el) => {
                let is_body = s
                    .doc
                    .body()
                    .map(|b| dom::js_value_of(&el) == JsValue::from(b))
                    .unwrap_or(false);
                if is_body {
                    None
                } else {
                    Some(el)
                }
            }
            None => None,
        }
    };
    if let Some(chk) = st.borrow().suppress_chk.clone() {
        if let Ok(input) = chk.dyn_into::<HtmlInputElement>() {
            input.set_checked(is_suppressed(st));
        }
    }
    st.borrow().overlay.class_list().remove_1("hidden");
    lock_scroll(st);
    // Clone before focusing: focus synchronously fires focusin (pause),
    // which re-borrows the state — holding a Ref across it would panic.
    let btn_next = st.borrow().btn_next.clone();
    focus_el(&btn_next);
    {
        let mut s = st.borrow_mut();
        s.opener = opener;
    }
    go_to(st, 0);
}

fn hide(st: &Shared) {
    if !is_open(st) {
        return;
    }
    clear_timer(st);
    restart_auto_fill(st, false);
    st.borrow().overlay.class_list().add_1("hidden");
    unlock_scroll(st);
    let suppressed = suppress_checked(st);
    set_suppressed(st, suppressed);
    let opener = st.borrow_mut().opener.take();
    if let Some(opener_el) = opener {
        let doc_js = dom::document_js(&st.borrow().doc);
        let contained = dom::call_method(&doc_js, "contains", &[dom::js_value_of(&opener_el)])
            .map(|v| v.as_bool().unwrap_or(false))
            .unwrap_or(false);
        if contained {
            focus_el(&opener_el);
        }
    }
}

fn collect(doc: &Document, selector: &str) -> Vec<Element> {
    let mut out = Vec::new();
    if let Ok(list) = doc.query_selector_all(selector) {
        for i in 0..list.length() {
            if let Some(node) = list.item(i) {
                if let Ok(el) = node.dyn_into::<Element>() {
                    out.push(el);
                }
            }
        }
    }
    out
}

pub fn init(window: &Window) -> bool {
    let Some(doc) = window.document() else {
        return false;
    };
    let Some(overlay) = dom::by_id(&doc, "introOverlay") else {
        return false;
    };
    let slides = collect(&doc, "[data-intro-slide]");
    if slides.is_empty() {
        return false;
    }
    let (Some(btn_prev), Some(btn_next), Some(btn_skip), Some(btn_close)) = (
        dom::by_id(&doc, "introPrevBtn"),
        dom::by_id(&doc, "introNextBtn"),
        dom::by_id(&doc, "introSkipBtn"),
        dom::by_id(&doc, "introCloseBtn"),
    ) else {
        return false;
    };
    let card = overlay.query_selector(".intro-card").ok().flatten();
    let dots = collect(&doc, "[data-intro-dot]");
    let reduced_motion = window
        .match_media("(prefers-reduced-motion: reduce)")
        .ok()
        .flatten()
        .map(|m| m.matches())
        .unwrap_or(false);

    let st: Shared = Rc::new(RefCell::new(Intro {
        window: window.clone(),
        doc: doc.clone(),
        overlay,
        card,
        btn_prev,
        btn_next,
        btn_skip,
        slides,
        dots,
        counter: dom::by_id(&doc, "introCounter"),
        auto_fill: dom::by_id(&doc, "introAutoFill"),
        suppress_chk: dom::by_id(&doc, "introSuppressChk"),
        idx: 0,
        timer: None,
        scroll_locked: false,
        prev_overflow: String::new(),
        prev_padding: String::new(),
        opener: None,
        reduced_motion,
    }));

    // Buttons.
    {
        let s = st.clone();
        dom::on_simple(&dom::js_value_of(&st.borrow().btn_next), "click", move || {
            let (idx, len) = { let g = s.borrow(); (g.idx, g.slides.len()) };
            if idx + 1 >= len {
                hide(&s);
            } else {
                go_to(&s, idx + 1);
            }
        });
    }
    {
        let s = st.clone();
        dom::on_simple(&dom::js_value_of(&st.borrow().btn_prev), "click", move || {
            let idx = s.borrow().idx;
            go_to(&s, idx.saturating_sub(1));
        });
    }
    for id in ["introSkipBtn", "introCloseBtn", "introBackdrop"] {
        if let Some(el) = dom::by_id(&doc, id) {
            let s = st.clone();
            dom::on_simple(&dom::js_value_of(&el), "click", move || hide(&s));
        }
    }
    {
        let s = st.clone();
        for (j, dot) in st.borrow().dots.clone().iter().enumerate() {
            let s2 = s.clone();
            dom::on_simple(&dom::js_value_of(dot), "click", move || go_to(&s2, j));
        }
    }
    if let Some(info) = dom::by_id(&doc, "introInfoBtn") {
        let s = st.clone();
        dom::on_simple(&dom::js_value_of(&info), "click", move || show(&s));
    }
    if let Some(chk) = st.borrow().suppress_chk.clone() {
        let s = st.clone();
        let chk_js = dom::js_value_of(&chk);
        dom::on_event(&chk_js, "change", move |_ev| {
            let on = suppress_checked(&s);
            set_suppressed(&s, on);
        });
    }
    // Pause auto-advance while hovering/focused in the card.
    if let Some(card) = st.borrow().card.clone() {
        let card_js = dom::js_value_of(&card);
        {
            let s = st.clone();
            dom::on_simple(&card_js, "pointerenter", move || pause_auto(&s));
        }
        {
            let s = st.clone();
            dom::on_simple(&card_js, "pointerleave", move || resume_auto(&s));
        }
        {
            let s = st.clone();
            dom::on_simple(&card_js, "focusin", move || pause_auto(&s));
        }
        {
            let s = st.clone();
            let card2 = card.clone();
            dom::on_event(&card_js, "focusout", move |ev| {
                let rt = dom::reflect_get(&ev, "relatedTarget");
                if rt.is_null() || rt.is_undefined() {
                    resume_auto(&s);
                } else {
                    let contained = dom::call_method(
                        &dom::js_value_of(&card2),
                        "contains",
                        &[rt],
                    )
                    .map(|v| v.as_bool().unwrap_or(false))
                    .unwrap_or(false);
                    if !contained {
                        resume_auto(&s);
                    }
                }
            });
        }
    }
    // Keyboard: Escape closes, arrows navigate (unless typing).
    {
        let s = st.clone();
        dom::on_event(
            &dom::document_js(&doc),
            "keydown",
            move |ev| {
                if !is_open(&s) {
                    return;
                }
                let key = dom::str_prop(&ev, "key");
                if key == "Escape" {
                    hide(&s);
                    return;
                }
                let target = dom::reflect_get(&ev, "target");
                if !target.is_null() && !target.is_undefined() {
                    if let Some(hit) = dom::call_method(
                        &target,
                        "closest",
                        &[JsValue::from_str("input, select, textarea, [contenteditable]")],
                    ) {
                        if !hit.is_null() && !hit.is_undefined() && hit.as_bool() != Some(false) {
                            // closest() returns element or null; object = truthy hit.
                            if hit.is_object() {
                                return;
                            }
                        }
                    }
                }
                let (idx, len) = { let g = s.borrow(); (g.idx, g.slides.len()) };
                if key == "ArrowRight" && idx + 1 < len {
                    go_to(&s, idx + 1);
                } else if key == "ArrowLeft" && idx > 0 {
                    go_to(&s, idx - 1);
                }
            },
        );
    }

    // Show on load unless suppressed, unless forced via ?intro / #intro.
    let forced = {
        let loc = window.location();
        let search = loc.search().unwrap_or_default();
        let hash = loc.hash().unwrap_or_default();
        search.trim_start_matches('?').split('&').any(|kv| kv == "intro" || kv.starts_with("intro=")) || hash == "#intro"
    };
    if forced || !is_suppressed(&st) {
        let s2 = st.clone();
        dom::set_timeout(window, 700, move || show(&s2));
    }
    let _ = btn_close;
    true
}
