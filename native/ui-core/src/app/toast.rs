//! Toasts.

use crate::{args, js::*};

thread_local!(static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// Show none until switched off again.
pub fn quiet(on: bool) {
    QUIET.set(on);
}

/// A toast with `replace` replaces the previous one of that id.
pub fn show(text: &str, kind: &str, replace: Option<&str>) {
    let container = id("toastContainer");
    if !container.some() || QUIET.get() {
        return;
    }
    let style = match kind {
        "success" => "bg-emerald-500/20 border-emerald-300/45 text-emerald-100",
        "error" => "bg-rose-500/[0.22] border-rose-300/45 text-rose-100",
        "warn" => "bg-amber-500/[0.22] border-amber-300/45 text-amber-100",
        _ => "bg-sky-500/[0.18] border-sky-300/40 text-sky-100",
    };
    let el = create("div");
    el.set("className", format!("pointer-events-auto lg-pill px-4 py-2.5 text-xs font-medium shadow-2xl transition-all duration-300 max-w-sm {style}"));
    let look = move |el: &J, opacity: &str, transform: &str| {
        let s = el.get("style");
        s.set("opacity", opacity);
        s.set("transform", transform);
    };
    look(&el, "0", "translateY(10px) scale(0.96)");
    el.set("textContent", text);
    if let Some(name) = replace {
        id(name).call("remove", &[]);
        el.set("id", name);
    }
    container.call("appendChild", args![&el]);
    let shown = el.clone();
    after(20, move || look(&shown, "1", "translateY(0) scale(1)"));
    after(3600, move || {
        look(&el, "0", "translateY(8px) scale(0.96)");
        after(260, move || {
            el.call("remove", &[]);
        });
    });
}

pub fn init() {
    expose("showToast", |[text, kind, replace, ..]| {
        show(&js_string(&text.0), &kind.text(), replace.0.as_string().as_deref());
        DONE
    });
}
