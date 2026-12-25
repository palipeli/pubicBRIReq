//! Theme island: DOM wiring ported 1:1 from `js/theme.js` (toggle
//! button cycle, cookie persistence 365d, meta color sync, system
//! preference listener, graph repaint hook). Decision logic lives in
//! `theme.rs`; the inline pre-paint resolver in index.html stays.

use wasm_bindgen::{prelude::*, JsCast};
use web_sys::{Document, Element, Window};

use crate::dom;
use crate::theme;

fn cookie_string(doc: &Document) -> String {
    dom::str_prop(&dom::document_js(doc), "cookie")
}

fn system_dark(window: &Window) -> bool {
    window
        .match_media("(prefers-color-scheme: dark)")
        .ok()
        .flatten()
        .map(|mql| mql.matches())
        .unwrap_or(false)
}

fn sync_theme_color(window: &Window, doc: &Document) {
    let dark = "#121212";
    let light = "#f6f5f4";
    let Some(meta) = dom::by_id(doc, "theme-color-meta")
        .or_else(|| doc.query_selector("meta[name=\"theme-color\"]").ok().flatten())
    else {
        return;
    };
    let attr = doc
        .document_element()
        .and_then(|r| r.get_attribute("data-theme"))
        .unwrap_or_default();
    let color = theme::meta_color(&attr, system_dark(window));
    let _ = (dark, light);
    dom::reflect_set(&dom::js_value_of(&meta), "content", &JsValue::from_str(color));
}

fn apply_theme(window: &Window, doc: &Document, pref: &str) {
    let resolved = theme::resolve(pref, system_dark(window));
    if let Some(root) = doc.document_element() {
        let _ = root.set_attribute("data-theme", resolved);
    }
    sync_theme_color(window, doc);
    // Graph canvas paints its own theme palette: repaint now that the
    // data-theme attribute is updated (JS deferred via rAF; the
    // attribute is already set, so an immediate call paints the same).
    let win_js = dom::window_js(window);
    if dom::reflect_get(&win_js, "renderCanvas").is_function() {
        let _ = dom::call_method(&win_js, "renderCanvas", &[]);
    }
}

fn sync_toggle(doc: &Document, btn: &Element, pref: &str) {
    let p = theme::normalize_pref(pref);
    let _ = btn.set_attribute("data-theme", p);
    let _ = btn.set_attribute("title", theme::meta_title(p));
    if let Some(label) = dom::by_id(doc, "themeToggleLabel") {
        label.set_text_content(Some(theme::meta_label(p)));
    }
    for name in theme::THEME_CYCLE {
        let icon_id = format!("themeIcon{}", {
            let mut c = name.chars();
            match c.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), c.as_str()),
                None => String::new(),
            }
        });
        if let Some(icon) = dom::by_id(doc, &icon_id) {
            let _ = icon
                .class_list()
                .toggle_with_force("hidden", name != p);
        }
    }
}

fn save_pref(doc: &Document, pref: &str) {
    let now = js_sys::Date::new_0();
    now.set_time(now.get_time() + 365.0 * 24.0 * 60.0 * 60.0 * 1000.0);
    let expires = dom::call_method(&now.clone().into(), "toUTCString", &[])
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    let cookie = format!("theme_preference={pref};expires={expires};path=/");
    dom::reflect_set(&dom::document_js(doc), "cookie", &JsValue::from_str(&cookie));
}

pub fn init(window: &Window) -> bool {
    let Some(doc) = window.document() else {
        return false;
    };
    let Some(btn) = dom::by_id(&doc, "themeToggleBtn") else {
        return false;
    };
    let saved = theme::saved_pref(&cookie_string(&doc)).to_string();
    sync_toggle(&doc, &btn, &saved);
    apply_theme(window, &doc, &saved);

    // Cycle Auto -> Light -> Dark on click (cookie persisted).
    let btn_js = dom::js_value_of(&btn);
    let win_c = window.clone();
    let doc_c = doc.clone();
    let btn_c = btn.clone();
    dom::on_event(&btn_js, "click", move |_ev| {
        let cur = btn_c.get_attribute("data-theme").unwrap_or_else(|| "auto".to_string());
        let next = theme::cycle_next(&cur);
        sync_toggle(&doc_c, &btn_c, next);
        apply_theme(&win_c, &doc_c, next);
        save_pref(&doc_c, next);
    });

    // System preference changes re-apply only in auto mode.
    if let Ok(Some(mql)) = window.match_media("(prefers-color-scheme: dark)") {
        let win_c = window.clone();
        let doc_c = doc.clone();
        let mql_js: JsValue = mql.into();
        dom::on_event(&mql_js, "change", move |_ev| {
            if theme::saved_pref(&cookie_string(&doc_c)) == "auto" {
                apply_theme(&win_c, &doc_c, "auto");
            }
        });
    }
    true
}
