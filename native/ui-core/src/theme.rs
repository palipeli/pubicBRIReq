//! Theme: follows the system setting. The inline script in index.html sets
//! `<html data-theme>` (always "dark" or "light") before first paint; this
//! updates the page when the system setting changes.

use web_sys::Window;

use crate::dom;

const DARK: &str = "(prefers-color-scheme: dark)";

pub fn init(window: &Window) {
    let Some(doc) = window.document() else { return };
    let Ok(Some(dark)) = window.match_media(DARK) else { return };
    let (w, query) = (window.clone(), dark.clone());
    dom::on_simple(&dark.into(), "change", move || {
        let (theme, color) = if query.matches() {
            ("dark", "#121212")
        } else {
            ("light", "#f6f5f4")
        };
        if let Some(root) = doc.document_element() {
            let _ = root.class_list().add_1("theme-switching");
            let _ = root.set_attribute("data-theme", theme);
            crate::graph_render::set_light(theme == "light");
            if let Some(meta) = dom::by_id(&doc, "theme-color-meta") {
                let _ = meta.set_attribute("content", color);
            }
            // The graph canvas paints its own palette.
            let _ = dom::call_method(&dom::window_js(&w), "renderCanvas", &[]);
            let root2 = root.clone();
            crate::js::after(50, move || {
                let _ = root2.class_list().remove_1("theme-switching");
            });
            return;
        }
        if let Some(meta) = dom::by_id(&doc, "theme-color-meta") {
            let _ = meta.set_attribute("content", color);
        }
        // The graph canvas paints its own palette.
        let _ = dom::call_method(&dom::window_js(&w), "renderCanvas", &[]);
    });
}
