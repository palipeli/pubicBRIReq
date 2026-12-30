//! Workspace layout: rail tabs, one drawer per dock (side, bottom) remembered
//! per tab (always open beside the graph, as is the Spatial side drawer), with its tabs in the drawer's head, the toolbar popovers and the MUSHRA setup/results hand-off.
//! Ported from the former `js/ui-tabs.js`; the drawer behaviour follows
//! tempora's ui-redesign. Markup lives in index.html.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use wasm_bindgen::{prelude::*, JsCast};
use web_sys::{Document, Element, HtmlElement, MutationObserver, MutationObserverInit, Window};

use crate::dom::{self, attr, each, set_hidden};

thread_local!(static TAB: std::cell::RefCell<String> = std::cell::RefCell::new("analyze".into()));

/// Whether the tab `id` is shown.
pub fn tab_is(id: &str) -> bool {
    TAB.with_borrow(|t| t == id)
}

const TAB_KEY: &str = "biriUiActiveTab";
const DRAWER_KEY: &str = "mybrirOpenDrawers";
const NARROW: &str = "(max-width: 1023px)";
const POPOVERS: [(&str, &str); 3] = [
    ("displayPopoverBtn", "displayPopover"),
    ("sumPopoverBtn", "sumPopover"),
    ("effetunePopoverBtn", "effetunePopover"),
];
/// Hover intent: open shortly after entering the button, close after a grace
/// period once the pointer leaves both the button and the popover.
const HOVER_OPEN_MS: i32 = 120;
const HOVER_CLOSE_MS: i32 = 300;

const TABS: [&str; 4] = ["analyze", "live", "mushra", "spatial"];
const DOCKS: [&str; 2] = ["side", "bottom"];

/// Open drawer id per `[tab][dock]`.
type Drawers = [[Option<String>; 2]; 4];

/// Saved drawers per tab, `None` for tabs never saved.
type Saved = [Option<[Option<String>; 2]>; 4];

/// Tab for a saved name, including names from earlier layouts.
pub fn tab_id(saved: &str) -> &'static str {
    match saved {
        "live" => "live",
        "spatial" => "spatial",
        "mushra" | "binaural" => "mushra",
        _ => "analyze",
    }
}

fn index(list: &[&str], name: &str) -> Option<usize> {
    list.iter().position(|x| *x == name)
}

/// Saved drawers over the defaults; on narrow screens all start closed.
/// Results is never restored: its panel is empty after a reload.
fn restore_drawers(saved: Saved, narrow: bool) -> Drawers {
    if narrow {
        return Drawers::default();
    }
    let id = |s: &str| Some(s.to_string());
    let mut drawers: Drawers = [[id("files"), id("peq")], [None, None], [id("setup"), None], [id("playlist"), None]];
    for (tab, saved) in drawers.iter_mut().zip(saved) {
        if let Some(saved) = saved {
            *tab = saved;
        }
    }
    // Drawers that stay open, also after a session that closed them.
    drawers[0][0].get_or_insert_with(|| "files".into());
    drawers[0][1].get_or_insert_with(|| "peq".into());
    drawers[3][0].get_or_insert_with(|| "playlist".into());
    if drawers[2][1].as_deref() == Some("results") {
        drawers[2][1] = None;
    }
    drawers
}

/// The graph's drawers and Spatial's side drawer only switch; narrow screens
/// close them to show the stage.
fn stays_open(tab: &str, dock: &str, narrow: bool) -> bool {
    !narrow && (tab == "analyze" || (tab, dock) == ("spatial", "side"))
}

fn open_id(drawers: &Drawers, tab: &str, dock: &str) -> Option<String> {
    drawers[index(&TABS, tab)?][index(&DOCKS, dock)?].clone()
}

/// The stored form, `{"analyze":{"side":"files","bottom":"peq"},…}`. Drawer
/// ids are plain words from the markup, so no escaping is needed.
fn to_json(drawers: &Drawers) -> String {
    let dock = |tab: &[Option<String>; 2]| {
        DOCKS
            .iter()
            .zip(tab)
            .map(|(d, id)| match id {
                Some(id) => format!("\"{d}\":\"{id}\""),
                None => format!("\"{d}\":null"),
            })
            .collect::<Vec<_>>()
            .join(",")
    };
    let tabs: Vec<String> = TABS
        .iter()
        .zip(drawers)
        .map(|(t, d)| format!("\"{t}\":{{{}}}", dock(d)))
        .collect();
    format!("{{{}}}", tabs.join(","))
}

fn parse_saved(json: Option<String>) -> Saved {
    let root = json
        .and_then(|s| js_sys::JSON::parse(&s).ok())
        .unwrap_or(JsValue::NULL);
    TABS.map(|tab| {
        let entry = dom::reflect_get(&root, tab);
        entry
            .is_object()
            .then(|| DOCKS.map(|d| dom::reflect_get(&entry, d).as_string()))
    })
}

struct Layout {
    window: Window,
    doc: Document,
    narrow: bool,
    tab: &'static str,
    open: Drawers,
}

type Shared = Rc<RefCell<Layout>>;

fn storage_get(window: &Window, key: &str) -> Option<String> {
    window.local_storage().ok().flatten()?.get_item(key).ok().flatten()
}

fn storage_set(window: &Window, key: &str, value: &str) {
    if let Ok(Some(storage)) = window.local_storage() {
        let _ = storage.set_item(key, value);
    }
}

fn call_global(window: &Window, name: &str) {
    let _ = dom::call_method(&dom::window_js(window), name, &[]);
}

fn drawer_buttons(doc: &Document) -> Vec<Element> {
    each(doc, "[data-drawer]")
}

/// Show the active tab's drawer tabs where they can be reached: in the head of
/// their drawer, or in the rail on narrow screens.
fn place_drawer_tabs(doc: &Document, tab: &str, narrow: bool) {
    for group in each(doc, "[data-drawer-tabs]") {
        let (tabs, home) = (attr(&group, "data-drawer-tabs"), attr(&group, "data-home"));
        set_hidden(&group, tabs != tab);
        let slot = if narrow {
            "#railDrawers".to_string()
        } else {
            format!("[data-dock=\"{home}\"] .drawer-slot")
        };
        let Ok(Some(slot)) = doc.query_selector(&slot) else { continue };
        if group.parent_element().as_ref() == Some(&slot) {
            continue;
        }
        // Moving an element drops its focus.
        let focused = doc.active_element().filter(|el| group.contains(Some(el)));
        let _ = slot.append_child(&group);
        if let Some(el) = focused {
            focus(&el);
        }
    }
}

/// Apply the open-drawer state of the active tab to the DOM.
fn sync_drawers(layout: &Shared) {
    let (doc, tab, open, narrow) = {
        let l = layout.borrow();
        (l.doc.clone(), l.tab, l.open.clone(), l.narrow)
    };
    let buttons = drawer_buttons(&doc);
    for button in &buttons {
        let on = attr(button, "data-tabs") == tab
            && open_id(&open, tab, &attr(button, "data-dock-target")) == Some(attr(button, "data-drawer"));
        let _ = button.set_attribute("aria-expanded", if on { "true" } else { "false" });
    }
    for dock in each(&doc, "[data-dock]") {
        let id = open_id(&open, tab, &attr(&dock, "data-dock"));
        set_hidden(&dock, id.is_none());
        if let Ok(panels) = dock.query_selector_all("[data-drawer-panel]") {
            for panel in dom::elements(&panels) {
                set_hidden(&panel, Some(attr(&panel, "data-drawer-panel")) != id);
            }
        }
        let Some(id) = id else { continue };
        let title = buttons
            .iter()
            .find(|b| attr(b, "data-drawer") == id)
            .and_then(|b| b.text_content());
        if let (Some(title), Ok(Some(h2))) = (title, dock.query_selector(".drawer-head h2")) {
            h2.set_text_content(Some(title.trim()));
        }
    }
    place_drawer_tabs(&doc, tab, narrow);
}

fn set_drawer(layout: &Shared, tab: &str, dock: &str, id: Option<String>) {
    let (Some(t), Some(d)) = (index(&TABS, tab), index(&DOCKS, dock)) else { return };
    {
        let mut l = layout.borrow_mut();
        if id.is_none() && stays_open(tab, dock, l.narrow) {
            return;
        }
        // One drawer at a time on narrow screens.
        if l.narrow {
            l.open[t] = Default::default();
        }
        l.open[t][d] = id;
        if !l.narrow {
            storage_set(&l.window, DRAWER_KEY, &to_json(&l.open));
        }
    }
    sync_drawers(layout);
}

fn close_dock(layout: &Shared, dock: &str) {
    let (doc, tab, current) = {
        let l = layout.borrow();
        if stays_open(l.tab, dock, l.narrow) {
            return;
        }
        (l.doc.clone(), l.tab, open_id(&l.open, l.tab, dock))
    };
    set_drawer(layout, tab, dock, None);
    let Some(current) = current else { return };
    if let Some(button) = drawer_buttons(&doc)
        .into_iter()
        .find(|b| attr(b, "data-drawer") == current)
    {
        focus(&button);
    }
}

fn focus(el: &Element) {
    if let Some(el) = el.dyn_ref::<HtmlElement>() {
        let _ = el.focus();
    }
}

fn activate_tab(layout: &Shared, saved: &str, focus_button: bool) {
    let id = tab_id(saved);
    let (window, doc) = {
        let mut l = layout.borrow_mut();
        l.tab = id;
        (l.window.clone(), l.doc.clone())
    };
    for button in each(&doc, "[data-ui-tab-btn]") {
        let on = attr(&button, "data-ui-tab-btn") == id;
        let _ = button.set_attribute("aria-selected", if on { "true" } else { "false" });
        let _ = button.set_attribute("tabindex", if on { "0" } else { "-1" });
        if on && focus_button {
            focus(&button);
        }
    }
    for panel in each(&doc, "[data-ui-tab-panel]") {
        let shown = attr(&panel, "data-ui-tab-panel").split_whitespace().any(|t| t == id);
        set_hidden(&panel, !shown);
    }
    TAB.set(id.to_string());
    dom::reflect_set(&dom::window_js(&window), "__uiActiveTab", &JsValue::from_str(id));
    if let Some(app) = dom::by_id(&doc, "app") {
        let _ = app.set_attribute("data-tab", id);
    }
    // The meter loop may be asleep, so it cannot be relied on to notice the switch.
    call_global(&window, "syncMeterTap");
    call_global(&window, "syncFftTap");
    crate::spatial::tab_changed();
    match id {
        "spatial" => crate::app::controls::set_player_source("spatial"),
        "mushra" => crate::app::controls::set_player_source("tracks"),
        "analyze" if !crate::spatial::active_or_loaded() => crate::app::controls::set_player_source("tracks"),
        _ => crate::app::controls::sync_source_ui(),
    }
    sync_drawers(layout);
    storage_set(&window, TAB_KEY, id);
    if id == "analyze" {
        // The canvas was sized while hidden; redraw at its real size.
        let w = window.clone();
        let redraw = Closure::once_into_js(move || call_global(&w, "renderCanvas"));
        let _ = window.request_animation_frame(redraw.unchecked_ref());
    }
}

fn wire_tabs(layout: &Shared) {
    let doc = layout.borrow().doc.clone();
    for button in each(&doc, "[data-ui-tab-btn]") {
        let l = layout.clone();
        let id = attr(&button, "data-ui-tab-btn");
        dom::on_simple(&dom::js_value_of(&button), "click", move || activate_tab(&l, &id, false));
    }
    let Some(bar) = dom::by_id(&doc, "uiTabBar") else { return };
    let l = layout.clone();
    dom::on_event(&dom::js_value_of(&bar), "keydown", move |ev| {
        let buttons = each(&doc, "[data-ui-tab-btn]");
        let n = buttons.len();
        if n == 0 {
            return;
        }
        let current = buttons
            .iter()
            .position(|b| attr(b, "aria-selected") == "true")
            .unwrap_or(0);
        let next = match dom::str_prop(&ev, "key").as_str() {
            "ArrowRight" | "ArrowDown" => (current + 1) % n,
            "ArrowLeft" | "ArrowUp" => (current + n - 1) % n,
            "Home" => 0,
            "End" => n - 1,
            _ => return,
        };
        let _ = dom::call_method(&ev, "preventDefault", &[]);
        activate_tab(&l, &attr(&buttons[next], "data-ui-tab-btn"), true);
    });
}

fn wire_drawers(layout: &Shared) {
    let doc = layout.borrow().doc.clone();
    for button in drawer_buttons(&doc) {
        let l = layout.clone();
        let (btn, d) = (button.clone(), doc.clone());
        dom::on_simple(&dom::js_value_of(&button), "click", move || {
            let (id, dock, tabs) = (attr(&btn, "data-drawer"), attr(&btn, "data-dock-target"), attr(&btn, "data-tabs"));
            let was_open = attr(&btn, "aria-expanded") == "true";
            if tab_id(&tabs) != l.borrow().tab {
                activate_tab(&l, &tabs, false);
            }
            set_drawer(&l, &tabs, &dock, (!was_open).then_some(id));
            if !was_open {
                if let Ok(Some(body)) = d.query_selector(&format!("[data-dock=\"{dock}\"] .drawer-body")) {
                    body.set_scroll_top(0);
                }
            }
        });
    }
    for dock in each(&doc, "[data-dock]") {
        let name = attr(&dock, "data-dock");
        if let Ok(Some(close)) = dock.query_selector("[data-drawer-close]") {
            let (l, name) = (layout.clone(), name.clone());
            dom::on_simple(&dom::js_value_of(&close), "click", move || close_dock(&l, &name));
        }
        let l = layout.clone();
        dom::on_event(&dom::js_value_of(&dock), "keydown", move |ev| {
            if dom::str_prop(&ev, "key") == "Escape" {
                close_dock(&l, &name);
            }
        });
    }
}

fn wire_narrow(layout: &Shared, window: &Window) {
    let Ok(Some(mql)) = window.match_media(NARROW) else { return };
    let (l, m) = (layout.clone(), mql.clone());
    dom::on_simple(&mql.into(), "change", move || {
        {
            let mut s = l.borrow_mut();
            s.narrow = m.matches();
            s.open = restore_drawers(parse_saved(storage_get(&s.window, DRAWER_KEY)), s.narrow);
        }
        sync_drawers(&l);
    });
}

/// MUSHRA: setup gives way to the stimuli; results open on reveal.
fn wire_mushra(layout: &Shared) {
    let doc = layout.borrow().doc.clone();
    let (Some(deck), Some(results)) = (dom::by_id(&doc, "mushraDeckGrid"), dom::by_id(&doc, "mushraResultsPanel")) else {
        return;
    };
    let Ok(Some(results_button)) = doc.query_selector("[data-drawer=\"results\"]") else { return };
    let shown = |el: &Element| !el.class_list().contains("hidden");
    let set_enabled = |button: &Element, on: bool| {
        if on {
            let _ = button.remove_attribute("disabled");
        } else {
            let _ = button.set_attribute("disabled", "");
        }
    };
    set_enabled(&results_button, shown(&results));
    let last = Cell::new((shown(&deck), shown(&results)));
    let (l, d, r) = (layout.clone(), deck.clone(), results.clone());
    let callback = Closure::<dyn FnMut()>::new(move || {
        let now = (shown(&d), shown(&r));
        let before = last.replace(now);
        if now.0 && !before.0 {
            let setup = open_id(&l.borrow().open, "mushra", "side");
            if setup.as_deref() == Some("setup") {
                set_drawer(&l, "mushra", "side", None);
            }
        }
        if now.1 != before.1 {
            set_enabled(&results_button, now.1);
            set_drawer(&l, "mushra", "bottom", now.1.then(|| "results".to_string()));
        }
    });
    let Ok(observer) = MutationObserver::new(callback.as_ref().unchecked_ref()) else { return };
    let options = MutationObserverInit::new();
    options.set_attributes(true);
    options.set_attribute_filter(&js_sys::Array::of1(&JsValue::from_str("class")));
    for target in [&deck, &results] {
        let _ = observer.observe_with_options(target, &options);
    }
    callback.forget();
}

struct Popover {
    button: Element,
    pop: HtmlElement,
    open_timer: Cell<i32>,
    close_timer: Cell<i32>,
}

struct Popovers {
    window: Window,
    list: Vec<Popover>,
}

fn is_open(p: &Popover) -> bool {
    !p.pop.class_list().contains("hidden")
}

fn set_popover(pops: &Popovers, index: usize, open: bool) {
    let p = &pops.list[index];
    if open {
        for other in 0..pops.list.len() {
            if other != index {
                set_popover(pops, other, false);
            }
        }
        let _ = p.pop.class_list().remove_1("hidden");
        place(&pops.window, p);
        // Segmented thumbs inside popovers measure 0 while hidden.
        let w = pops.window.clone();
        let sync = Closure::once_into_js(move || call_global(&w, "syncAllSegmentedThumbs"));
        let _ = pops.window.request_animation_frame(sync.unchecked_ref());
    } else {
        let _ = p.pop.class_list().add_1("hidden");
    }
    let _ = p.button.set_attribute("aria-expanded", if open { "true" } else { "false" });
}

/// Under the button, kept inside the viewport.
fn place(window: &Window, p: &Popover) {
    let size = |v: Result<JsValue, JsValue>| v.ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
    let (width, height) = (size(window.inner_width()), size(window.inner_height()));
    let button = p.button.get_bounding_client_rect();
    let style = p.pop.style();
    let left = button.left().min(width - 388.0).max(8.0);
    let _ = style.set_property("left", &format!("{left}px"));
    let _ = style.set_property("top", &format!("{}px", button.bottom() + 8.0));
    let pop = p.pop.get_bounding_client_rect();
    if pop.bottom() > height - 8.0 {
        let top = (height - pop.height() - 8.0).max(8.0);
        let _ = style.set_property("top", &format!("{top}px"));
    }
}

fn clear_timers(window: &Window, p: &Popover) {
    window.clear_timeout_with_handle(p.open_timer.replace(0));
    window.clear_timeout_with_handle(p.close_timer.replace(0));
}

fn wire_hover(pops: &Rc<Popovers>, index: usize) {
    let timer = |open: bool| {
        let pops = pops.clone();
        Closure::<dyn FnMut()>::new(move || set_popover(&pops, index, open))
            .into_js_value()
            .unchecked_into::<js_sys::Function>()
    };
    let (open_cb, close_cb) = (timer(true), timer(false));
    let later = |window: &Window, cb: &js_sys::Function, ms: i32| {
        window
            .set_timeout_with_callback_and_timeout_and_arguments_0(cb, ms)
            .unwrap_or(0)
    };
    let button = dom::js_value_of(&pops.list[index].button);
    let pop: JsValue = pops.list[index].pop.clone().into();

    let ps = pops.clone();
    dom::on_simple(&button, "mouseenter", move || {
        let p = &ps.list[index];
        clear_timers(&ps.window, p);
        p.open_timer.set(later(&ps.window, &open_cb, HOVER_OPEN_MS));
    });
    for target in [&button, &pop] {
        let (ps, cb) = (pops.clone(), close_cb.clone());
        dom::on_simple(target, "mouseleave", move || {
            let p = &ps.list[index];
            clear_timers(&ps.window, p);
            p.close_timer.set(later(&ps.window, &cb, HOVER_CLOSE_MS));
        });
    }
    let ps = pops.clone();
    dom::on_simple(&pop, "mouseenter", move || {
        ps.window.clear_timeout_with_handle(ps.list[index].close_timer.replace(0));
    });
}

/// Popovers are portaled to <body>: the graph stacking context and canvas
/// would otherwise paint over them.
fn wire_popovers(window: &Window, doc: &Document) {
    let Some(body) = doc.body() else { return };
    let list: Vec<Popover> = POPOVERS
        .iter()
        .filter_map(|(button, pop)| {
            Some(Popover {
                button: dom::by_id(doc, button)?,
                pop: dom::by_id(doc, pop)?.dyn_into::<HtmlElement>().ok()?,
                open_timer: Cell::new(0),
                close_timer: Cell::new(0),
            })
        })
        .collect();
    let pops = Rc::new(Popovers { window: window.clone(), list });
    let hover = window
        .match_media("(hover: hover)")
        .ok()
        .flatten()
        .is_some_and(|m| m.matches());
    for index in 0..pops.list.len() {
        let p = &pops.list[index];
        let _ = body.append_child(&p.pop);
        let ps = pops.clone();
        dom::on_event(&dom::js_value_of(&p.button), "click", move |ev| {
            let _ = dom::call_method(&ev, "stopPropagation", &[]);
            let open = !is_open(&ps.list[index]);
            set_popover(&ps, index, open);
        });
        dom::on_event(&p.pop.clone().into(), "click", |ev| {
            let _ = dom::call_method(&ev, "stopPropagation", &[]);
        });
        if hover {
            wire_hover(&pops, index);
        }
    }
    let close_all = |pops: &Popovers| {
        for index in 0..pops.list.len() {
            if is_open(&pops.list[index]) {
                set_popover(pops, index, false);
            }
        }
    };
    let ps = pops.clone();
    dom::on_simple(&dom::document_js(doc), "click", move || close_all(&ps));
    let ps = pops.clone();
    dom::on_event(&dom::document_js(doc), "keydown", move |ev| {
        if dom::str_prop(&ev, "key") != "Escape" {
            return;
        }
        for index in 0..ps.list.len() {
            if is_open(&ps.list[index]) {
                set_popover(&ps, index, false);
                focus(&ps.list[index].button);
            }
        }
    });
    let ps = pops.clone();
    dom::on_simple(&dom::window_js(window), "resize", move || close_all(&ps));
    // Scrolling anything outside an open popover closes it (capture phase:
    // scroll events do not bubble).
    let ps = pops.clone();
    dom::on_capture(&dom::window_js(window), "scroll", move |ev| {
        let target = dom::reflect_get(&ev, "target").dyn_into::<web_sys::Node>().ok();
        for index in 0..ps.list.len() {
            let p = &ps.list[index];
            if is_open(p) && !p.pop.contains(target.as_ref()) {
                set_popover(&ps, index, false);
            }
        }
    });
}

pub fn init(window: &Window) {
    let Some(doc) = window.document() else { return };
    let Some(app) = dom::by_id(&doc, "app") else { return };
    wire_popovers(window, &doc);
    let narrow = window.match_media(NARROW).ok().flatten().is_some_and(|m| m.matches());
    let layout = Rc::new(RefCell::new(Layout {
        window: window.clone(),
        doc,
        narrow,
        tab: "analyze",
        open: restore_drawers(parse_saved(storage_get(window, DRAWER_KEY)), narrow),
    }));
    wire_drawers(&layout);
    wire_narrow(&layout, window);
    wire_mushra(&layout);
    wire_tabs(&layout);
    activate_tab(&layout, &storage_get(window, TAB_KEY).unwrap_or_default(), false);
    let _ = app.set_attribute("data-ready", "");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_tab_names() {
        for (saved, tab) in [
            ("analyze", "analyze"),
            ("live", "live"),
            ("spatial", "spatial"),
            ("mushra", "mushra"),
            ("binaural", "mushra"),
            ("synthesize", "analyze"),
            ("listen", "analyze"),
            ("", "analyze"),
        ] {
            assert_eq!(tab_id(saved), tab, "{saved}");
        }
    }

    #[test]
    fn drawers_restore() {
        let id = |s: &str| Some(s.to_string());
        let fresh = restore_drawers(Default::default(), false);
        assert_eq!(open_id(&fresh, "analyze", "side"), id("files"));
        assert_eq!(open_id(&fresh, "mushra", "side"), id("setup"));
        assert_eq!(open_id(&fresh, "live", "side"), None);
        assert_eq!(
            to_json(&fresh),
            r#"{"analyze":{"side":"files","bottom":"peq"},"live":{"side":null,"bottom":null},"mushra":{"side":"setup","bottom":null},"spatial":{"side":"playlist","bottom":null}}"#
        );

        // A saved tab replaces its defaults, but drawers that stay open are never
        // restored closed; Results is not restored.
        let saved = [Some([None, id("surround")]), Some([None, None]), Some([None, id("results")]), Some([None, None])];
        let restored = restore_drawers(saved.clone(), false);
        assert_eq!(open_id(&restored, "analyze", "side"), id("files"));
        assert_eq!(open_id(&restored, "analyze", "bottom"), id("surround"));
        assert_eq!(open_id(&restored, "mushra", "bottom"), None);
        assert_eq!(open_id(&restored, "spatial", "side"), id("playlist"));
        assert_eq!(open_id(&restored, "spatial", "bottom"), None);
        assert_eq!(open_id(&restore_drawers(saved, true), "analyze", "bottom"), None);
        assert!(stays_open("analyze", "bottom", false) && stays_open("spatial", "side", false));
        assert!(!stays_open("analyze", "side", true) && !stays_open("spatial", "bottom", false) && !stays_open("mushra", "side", false));
    }
}
