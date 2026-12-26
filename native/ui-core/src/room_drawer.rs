//! Room drawer, ported from tempora's `js/room-drawer.js`: the home view and
//! its pickers, the room list and the speaker map. The list and the map are
//! views of the existing selects: they read them and set them with a change
//! event, so loading and synthesis code is unaware of them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use wasm_bindgen::{prelude::*, JsCast};
use web_sys::{Document, Element, Event, EventInit, HtmlElement, MutationObserver, MutationObserverInit, Window};

use crate::dom::{self, attr, set_hidden};

const SORT_KEY: &str = "mybrirRoomSort";
// Speaker map: front half circle, listener at the bottom centre.
const CX: f64 = 164.0;
const CY: f64 = 150.0;
const R: f64 = 118.0;
const VIEW_W: f64 = 328.0;

/// Name and RT60 from a room option label such as
/// "AS-001 — Audio Lab, University of Rostock (RT60 ~0.31s)".
pub fn parse_room(label: &str) -> (&str, Option<f64>) {
    // Char patterns keep the string-search code out of the WASM.
    let Some((id, rest)) = label.split_once('—') else { return (label, None) };
    let (Some(id), Some(rest)) = (id.strip_suffix(' '), rest.strip_prefix(' ')) else {
        return (label, None);
    };
    if id.contains(char::is_whitespace) {
        return (label, None);
    }
    if let Some((head, time)) = rest.rsplit_once('~') {
        let seconds = time.strip_suffix("s)").and_then(|s| s.parse().ok());
        if let (Some(name), Some(seconds)) = (head.strip_suffix(" (RT60 "), seconds) {
            return (name, Some(seconds));
        }
    }
    (rest, None)
}

/// "Audio Lab, University of Rostock" -> ("Audio Lab", "University of Rostock").
fn place_and_source(name: &str) -> (&str, &str) {
    for (i, _) in name.match_indices(',') {
        if let Some(source) = name[i + 1..].strip_prefix(' ') {
            return (&name[..i], source);
        }
    }
    (name, "")
}

/// Front-half azimuth of an option value for a speaker on `side` (-1 left,
/// 1 right): left values count from 0, right values down from 360.
pub fn angle_of(value: &str, side: f64) -> f64 {
    let v: f64 = value.trim().parse().unwrap_or(0.0);
    if side < 0.0 {
        v
    } else {
        (360.0 - v) % 360.0
    }
}

pub fn angle_label(left: f64, right: f64) -> String {
    if left == right {
        format!("±{left}°")
    } else {
        format!("−{left}° / +{right}°")
    }
}

/// A listener label without its trailing "(…)" note.
pub fn strip_note(label: &str) -> &str {
    let Some(body) = label.strip_suffix(')') else { return label };
    match body.rfind(['(', ')']) {
        Some(i) if body[i..].starts_with('(') => body[..i].strip_suffix(' ').unwrap_or(label),
        _ => label,
    }
}

/// File name from the loaded-listener line "User SOFA: name.sofa | 828 dirs × …".
pub fn own_sofa_name(meta: &str) -> Option<&str> {
    let rest = meta.trim().strip_prefix("User SOFA: ")?;
    // Generation appends more "|" fields, so cut before the dimensions.
    let end = rest.find('×').and_then(|i| rest[..i].rfind('|'));
    let name = end.map_or(rest, |i| &rest[..i]).trim();
    (!name.is_empty()).then_some(name)
}

/// Whether a row (its room code and visible text) matches the search box. The
/// code also matches without its separators: "as043" and "as 043" find AS-043.
pub fn room_matches(id: &str, row_text: &str, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if row_text.to_lowercase().contains(&query) {
        return true;
    }
    let squash = |s: &str| -> String {
        s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
    };
    let code = squash(&query);
    !code.is_empty() && squash(id).contains(&code)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sort {
    Catalog,
    Shortest,
    Longest,
}

impl Sort {
    fn from_key(key: &str) -> Self {
        match key {
            "asc" => Sort::Shortest,
            "desc" => Sort::Longest,
            _ => Sort::Catalog,
        }
    }
    fn key(self) -> &'static str {
        match self {
            Sort::Catalog => "none",
            Sort::Shortest => "asc",
            Sort::Longest => "desc",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Sort::Catalog => "RT60",
            Sort::Shortest => "RT60 ↑",
            Sort::Longest => "RT60 ↓",
        }
    }
    fn next(self) -> Self {
        match self {
            Sort::Catalog => Sort::Shortest,
            Sort::Shortest => Sort::Longest,
            Sort::Longest => Sort::Catalog,
        }
    }
}

/// Display order of rooms; rooms without an RT60 stay last either way.
pub fn sort_order(rt60: &[Option<f64>], sort: Sort) -> Vec<usize> {
    let dir = match sort {
        Sort::Catalog => return (0..rt60.len()).collect(),
        Sort::Shortest => 1.0,
        Sort::Longest => -1.0,
    };
    let key = |i: usize| (rt60[i].is_none(), rt60[i].unwrap_or(0.0) * dir);
    // Stable insertion: a few hundred rooms, and far smaller than a generic sort.
    let mut order = Vec::with_capacity(rt60.len());
    for i in 0..rt60.len() {
        let at = order.partition_point(|&j| key(j) <= key(i));
        order.insert(at, i);
    }
    order
}

/// Neighbour of room `current` in `order` among rooms of its category
/// (`step` -1 or 1), wrapping around; `None` if it is the only one.
pub fn neighbour(order: &[usize], categories: &[String], current: usize, step: isize) -> Option<usize> {
    let same: Vec<usize> = order.iter().copied().filter(|&i| categories[i] == categories[current]).collect();
    let at = same.iter().position(|&i| i == current)? as isize;
    let next = same[(at + step).rem_euclid(same.len() as isize) as usize];
    (next != current).then_some(next)
}

fn point(deg: f64, side: f64, r: f64) -> (f64, f64) {
    let a = deg.to_radians();
    (CX + side * r * a.sin(), CY - r * a.cos())
}

/// The map as SVG for speakers given as (front-half azimuth, side, label).
pub fn speaker_map(speakers: &[(f64, f64, &str)]) -> String {
    use std::fmt::Write;
    let mut svg = format!(
        "<svg viewBox=\"0 0 328 172\" aria-hidden=\"true\"><path class=\"map-line\" d=\"M{} {CY}A{R} {R} 0 0 1 {} {CY}\"/>",
        CX - R,
        CX + R
    );
    for side in [-1.0, 1.0] {
        for deg in [0.0, 30.0, 60.0, 90.0] {
            let ((x1, y1), (x2, y2)) = (point(deg, side, R - 4.0), point(deg, side, R + 4.0));
            let _ = write!(svg, "<path class=\"map-line\" d=\"M{x1} {y1}L{x2} {y2}\"/>");
        }
    }
    let _ = write!(
        svg,
        "<circle class=\"map-head\" cx=\"{CX}\" cy=\"{CY}\" r=\"9\"/><path class=\"map-head\" d=\"M{} {}L{CX} {}L{} {}\"/>",
        CX - 4.0,
        CY - 8.0,
        CY - 14.0,
        CX + 4.0,
        CY - 8.0
    );
    for &(deg, side, label) in speakers {
        let ((x, y), (tx, ty)) = (point(deg, side, R), point(deg, side, R - 26.0));
        let _ = write!(
            svg,
            "<path class=\"map-ray\" d=\"M{CX} {CY}L{x} {y}\"/><rect class=\"map-speaker\" x=\"{}\" y=\"{}\" width=\"14\" height=\"14\" transform=\"rotate({} {x} {y})\"/><text x=\"{tx}\" y=\"{}\">{label}</text>",
            x - 7.0,
            y - 7.0,
            side * deg,
            ty + 4.0
        );
    }
    svg.push_str("</svg>");
    svg
}

struct Speaker {
    select: Element,
    side: f64,
    label: &'static str,
}

struct Room {
    window: Window,
    doc: Document,
    panel: Element,
    space: Element,
    search: Element,
    list: HtmlElement,
    map: Element,
    back: Element,
    speakers: [Speaker; 2],
    view: RefCell<String>,
    shown_row: RefCell<Option<Element>>,
    drawn_map: RefCell<String>,
    sort: Cell<Sort>,
    dragged: Cell<Option<usize>>,
}

fn value(select: &Element) -> String {
    dom::str_prop(&dom::js_value_of(select), "value")
}

fn options(select: &Element) -> Vec<Element> {
    select
        .query_selector_all("option")
        .map(|list| dom::elements(&list))
        .unwrap_or_default()
}

fn selected_option(select: &Element) -> Option<Element> {
    let i = dom::reflect_get(&dom::js_value_of(select), "selectedIndex").as_f64()?;
    if i < 0.0 {
        return None;
    }
    options(select).into_iter().nth(i as usize)
}

fn text(el: &Element) -> String {
    el.text_content().unwrap_or_default()
}

/// Set a select the way a user would: value, then a bubbling change event.
fn set_select(select: &Element, v: &str) {
    if value(select) == v {
        return;
    }
    dom::reflect_set(&dom::js_value_of(select), "value", &JsValue::from_str(v));
    let init = EventInit::new();
    init.set_bubbles(true);
    if let Ok(event) = Event::new_with_event_init_dict("change", &init) {
        let _ = select.dispatch_event(&event);
    }
}

fn focus(el: Option<Element>) {
    if let Some(el) = el.as_ref().and_then(|e| e.dyn_ref::<HtmlElement>()) {
        let _ = el.focus();
    }
}

impl Room {
    fn id(&self, id: &str) -> Option<Element> {
        dom::by_id(&self.doc, id)
    }

    /// Writes only changes: generation updates the status labels that
    /// trigger a sync, and needless DOM writes cost it style work.
    fn set_text(&self, id: &str, s: &str) {
        if let Some(el) = self.id(id).filter(|el| text(el) != s) {
            el.set_text_content(Some(s));
        }
    }

    fn rows(&self) -> Vec<Element> {
        self.list
            .query_selector_all("[data-room]")
            .map(|list| dom::elements(&list))
            .unwrap_or_default()
    }

    fn build_list(&self) {
        let sort = self.sort.get();
        if let Some(button) = self.id("roomSort") {
            button.set_text_content(Some(sort.label()));
            let _ = button.set_attribute("data-sort", sort.key());
        }
        self.shown_row.replace(None);
        self.list.set_text_content(Some(""));
        let rooms: Vec<(String, String)> = options(&self.space)
            .iter()
            .map(|o| (value(o), text(o)))
            .collect();
        let times: Vec<Option<f64>> = rooms.iter().map(|(_, label)| parse_room(label).1).collect();
        for i in sort_order(&times, sort) {
            let (id, label) = &rooms[i];
            let _ = self.add_row(id, parse_room(label).0, times[i]);
        }
        self.filter_list();
        self.sync_room();
    }

    fn add_row(&self, id: &str, name: &str, rt60: Option<f64>) -> Result<(), JsValue> {
        let row = self.doc.create_element("button")?;
        row.set_attribute("type", "button")?;
        row.set_attribute("role", "option")?;
        row.set_attribute("data-room", id)?;
        row.set_attribute("title", id)?;
        let (place, source) = place_and_source(name);
        let title = self.doc.create_element("span")?;
        let code = self.doc.create_element("small")?;
        code.set_text_content(Some(&format!("{id}  ")));
        title.append_child(&code)?;
        title.append_child(&self.doc.create_text_node(place))?;
        if !source.is_empty() {
            let from = self.doc.create_element("small")?;
            from.set_text_content(Some(&format!("  {source}")));
            title.append_child(&from)?;
        }
        let time = self.doc.create_element("span")?;
        time.set_text_content(Some(&rt60.map(|t| format!("{t:.2} s")).unwrap_or_default()));
        row.append_child(&title)?;
        row.append_child(&time)?;
        self.list.append_child(&row)?;
        Ok(())
    }

    fn filter_list(&self) {
        let query = value(&self.search);
        let mut shown = 0;
        for row in self.rows() {
            let hit = room_matches(&attr(&row, "data-room"), &text(&row), &query);
            set_hidden(&row, !hit);
            shown += usize::from(hit);
        }
        if let Some(empty) = self.id("roomListEmpty") {
            set_hidden(&empty, shown > 0);
        }
    }

    /// Mark the selected room and bring it into view once.
    fn sync_room(&self) {
        let current = value(&self.space);
        for row in self.rows() {
            let on = attr(&row, "data-room") == current;
            let state = if on { "true" } else { "false" };
            if attr(&row, "aria-selected") != state {
                let _ = row.set_attribute("aria-selected", state);
            }
            if !on || self.shown_row.borrow().as_ref() == Some(&row) {
                continue;
            }
            // Reading the height forces layout: only for the selected row.
            let height = self.list.client_height();
            if height > 0 {
                if let Some(el) = row.dyn_ref::<HtmlElement>() {
                    self.list.set_scroll_top(el.offset_top() - height / 2);
                }
                self.shown_row.replace(Some(row));
            }
        }
    }

    /// The room's type, as the collection filter names it.
    fn category(&self, room: &Element) -> Option<String> {
        let key = attr(room, "data-category");
        options(&self.id("ashSpaceCategorySelect")?)
            .iter()
            .find(|o| !key.is_empty() && value(o) == key)
            .map(text)
    }

    /// Select the previous or next room of the same type, in the list's order,
    /// and generate it.
    fn step(&self, step: isize) {
        let bridge = dom::reflect_get(&dom::window_js(&self.window), "__peqBridge");
        let busy = dom::call_method(&bridge, "isAshGenerating", &[]).and_then(|v| v.as_bool());
        let rooms = options(&self.space);
        let current = value(&self.space);
        let Some(at) = rooms.iter().position(|o| value(o) == current) else { return };
        if busy != Some(false) {
            return;
        }
        let times: Vec<Option<f64>> = rooms.iter().map(|o| parse_room(&text(o)).1).collect();
        let categories: Vec<String> = rooms.iter().map(|o| attr(o, "data-category")).collect();
        let Some(next) = neighbour(&sort_order(&times, self.sort.get()), &categories, at, step) else {
            let message = "This is the only room of its type in the list.";
            let _ = dom::call_method(&dom::window_js(&self.window), "showToast", &[message.into(), "info".into()]);
            return;
        };
        set_select(&self.space, &value(&rooms[next]));
        if let Some(generate) = self.id("ashSynthesizeBtn") {
            let _ = dom::call_method(&generate.into(), "click", &[]);
        }
    }

    fn draw_map(&self) {
        let speakers: Vec<(f64, f64, &str)> = self
            .speakers
            .iter()
            .map(|s| (angle_of(&value(&s.select), s.side), s.side, s.label))
            .collect();
        let svg = speaker_map(&speakers);
        if self.drawn_map.replace(svg.clone()) != svg {
            self.map.set_inner_html(&svg);
        }
    }

    fn sync(&self) {
        self.sync_room();
        self.draw_map();
        let room = selected_option(&self.space);
        let label = room.as_ref().map(text);
        let (name, rt60) = label.as_deref().map(parse_room).unwrap_or(("None", None));
        let (place, source) = place_and_source(name);
        let id = room.as_ref().map(value).unwrap_or_default();
        let info: Vec<String> = [Some(id), Some(source.to_string()), rt60.map(|t| format!("{t:.2} s")), room.as_ref().and_then(|o| self.category(o))]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect();
        self.set_text("pickRoom", place);
        self.set_text("pickRoomInfo", &info.join(" · "));
        let own = self.id("ashListenerTypeSelect").is_some_and(|s| value(&s) == "user_sofa");
        let listener = self
            .id("ashListenerSelect")
            .and_then(|s| selected_option(&s))
            .filter(|o| !value(o).is_empty())
            .map(|o| strip_note(&text(&o)).to_string());
        let listener = if own {
            "Own .sofa file".to_string()
        } else {
            listener.unwrap_or_else(|| "None".to_string())
        };
        self.set_text("pickListener", &listener);
        let meta = self.id("ashSofaMetaBox");
        let meta_text = meta.as_ref().map(text).unwrap_or_default();
        let file = if own { own_sofa_name(&meta_text).unwrap_or("No file loaded") } else { "" };
        self.set_text("pickListenerInfo", file);
        if let Some(meta) = meta {
            set_hidden(&meta, meta_text.trim().starts_with("NPY Loaded"));
        }
        let [l, r] = [0, 1].map(|i| {
            let s: &Speaker = &self.speakers[i];
            angle_of(&value(&s.select), s.side)
        });
        self.set_text("pickAngle", &angle_label(l, r));
    }

    fn show(&self, name: &str) {
        let from = self.view.replace(name.to_string());
        set_hidden(&self.back, name == "home");
        if let Ok(list) = self.panel.query_selector_all("[data-room-panel]") {
            for el in dom::elements(&list) {
                set_hidden(&el, attr(&el, "data-room-panel") != name);
            }
        }
        if let Some(body) = self.panel.parent_element() {
            body.set_scroll_top(0);
        }
        self.sync();
        let pick = |view: &str| {
            self.panel
                .query_selector(&format!("[data-room-open=\"{view}\"]"))
                .ok()
                .flatten()
        };
        match name {
            "space" => focus(Some(self.search.clone())),
            "home" if from != "home" => focus(pick(&from)),
            "home" => {}
            _ => focus(Some(self.back.clone())),
        }
    }

    /// Azimuth of the pointer as seen from the listener (negative: left).
    fn pointer_angle(&self, ev: &JsValue) -> Option<f64> {
        let svg = self.map.first_element_child()?;
        let area = svg.get_bounding_client_rect();
        let k = VIEW_W / area.width();
        let x = dom::reflect_get(ev, "clientX").as_f64()?;
        let y = dom::reflect_get(ev, "clientY").as_f64()?;
        Some(((x - area.left()) * k - CX).atan2(CY - (y - area.top()) * k).to_degrees())
    }

    /// Snap the dragged speaker to the nearest azimuth its select offers.
    fn move_speaker(&self, ev: &JsValue) {
        let Some(i) = self.dragged.get() else { return };
        let Some(angle) = self.pointer_angle(ev) else { return };
        let speaker = &self.speakers[i];
        let deg = (speaker.side * angle).clamp(0.0, 90.0);
        let nearest = options(&speaker.select)
            .iter()
            .map(value)
            .min_by(|a, b| {
                let off = |v: &str| (angle_of(v, speaker.side) - deg).abs();
                off(a).total_cmp(&off(b))
            });
        if let Some(v) = nearest {
            set_select(&speaker.select, &v);
        }
    }
}

fn observe(target: Option<Element>, options: &MutationObserverInit, f: impl FnMut() + 'static) {
    let Some(target) = target else { return };
    let callback = Closure::<dyn FnMut()>::new(f);
    if let Ok(observer) = MutationObserver::new(callback.as_ref().unchecked_ref()) {
        let _ = observer.observe_with_options(&target, options);
    }
    callback.forget();
}

fn watch(children: bool, text: bool) -> MutationObserverInit {
    let init = MutationObserverInit::new();
    init.set_child_list(children);
    init.set_character_data(text);
    init.set_subtree(text);
    init
}

fn wire(room: &Rc<Room>) {
    if let Ok(list) = room.panel.query_selector_all("[data-room-open]") {
        for button in dom::elements(&list) {
            let (r, view) = (room.clone(), attr(&button, "data-room-open"));
            dom::on_simple(&dom::js_value_of(&button), "click", move || r.show(&view));
        }
    }
    for (id, step) in [("roomPrevBtn", -1), ("roomNextBtn", 1)] {
        if let Some(button) = room.id(id) {
            let r = room.clone();
            dom::on_simple(&button.into(), "click", move || r.step(step));
        }
    }
    let r = room.clone();
    dom::on_simple(&dom::js_value_of(&room.back), "click", move || r.show("home"));
    let r = room.clone();
    dom::on_simple(&dom::js_value_of(&room.search), "input", move || r.filter_list());
    if let Some(button) = room.id("roomSort") {
        let r = room.clone();
        dom::on_simple(&dom::js_value_of(&button), "click", move || {
            let sort = r.sort.get().next();
            r.sort.set(sort);
            if let Ok(Some(storage)) = r.window.local_storage() {
                let _ = storage.set_item(SORT_KEY, sort.key());
            }
            r.build_list();
            if sort != Sort::Catalog {
                r.list.set_scroll_top(0);
            }
        });
    }
    let list: JsValue = room.list.clone().into();
    let r = room.clone();
    dom::on_event(&list, "click", move |ev| {
        let Ok(target) = dom::reflect_get(&ev, "target").dyn_into::<Element>() else { return };
        let Ok(Some(row)) = target.closest("[data-room]") else { return };
        r.shown_row.replace(Some(row.clone()));
        set_select(&r.space, &attr(&row, "data-room"));
    });
    dom::on_event(&list, "keydown", |ev| {
        let step = match dom::str_prop(&ev, "key").as_str() {
            "ArrowDown" => Element::next_element_sibling,
            "ArrowUp" => Element::previous_element_sibling,
            _ => return,
        };
        let _ = dom::call_method(&ev, "preventDefault", &[]);
        let Ok(target) = dom::reflect_get(&ev, "target").dyn_into::<Element>() else { return };
        let mut row = step(&target);
        while let Some(el) = row.as_ref().filter(|e| e.has_attribute("hidden")) {
            row = step(el);
        }
        focus(row);
    });

    let map = dom::js_value_of(&room.map);
    let r = room.clone();
    dom::on_event(&map, "pointerdown", move |ev| {
        let Some(angle) = r.pointer_angle(&ev) else { return };
        r.dragged.set(Some(usize::from(angle >= 0.0)));
        let _ = dom::call_method(&dom::js_value_of(&r.map), "setPointerCapture", &[dom::reflect_get(&ev, "pointerId")]);
        r.move_speaker(&ev);
    });
    let r = room.clone();
    dom::on_event(&map, "pointermove", move |ev| r.move_speaker(&ev));
    for kind in ["pointerup", "pointercancel"] {
        let r = room.clone();
        dom::on_simple(&map, kind, move || r.dragged.set(None));
    }

    // The toast reports the finished time; the bar only shows while generating.
    let r = room.clone();
    observe(room.id("ashSynthStageText"), &watch(true, true), move || {
        let done = r.id("ashSynthStageText").is_some_and(|s| text(&s).starts_with("Complete"));
        if let Some(wrap) = r.id("ashSynthProgressWrap") {
            let _ = wrap.class_list().toggle_with_force("is-done", done);
        }
    });
    let r = room.clone();
    observe(Some(room.space.clone()), &watch(true, false), move || {
        r.build_list();
        r.sync();
    });
    // Undo and restore may set the selects without events, then update these.
    for id in ["ashRoomStatusPill", "ashListenerStatusPill", "ashSofaMetaBox"] {
        let r = room.clone();
        observe(room.id(id), &watch(true, true), move || r.sync());
    }
    let r = room.clone();
    observe(room.id("ashListenerSelect"), &watch(true, false), move || r.sync());
    let attributes = MutationObserverInit::new();
    attributes.set_attributes(true);
    attributes.set_attribute_filter(&js_sys::Array::of1(&JsValue::from_str("hidden")));
    let r = room.clone();
    observe(Some(room.panel.clone()), &attributes, move || r.sync());
    let r = room.clone();
    dom::on_simple(&dom::js_value_of(&room.panel), "change", move || r.sync());
}

pub fn init(window: &Window) {
    let Some(doc) = window.document() else { return };
    let id = |i: &str| dom::by_id(&doc, i);
    let panel = doc
        .query_selector(".drawer-body > [data-drawer-panel=\"room\"]")
        .ok()
        .flatten();
    let (Some(panel), Some(space), Some(search), Some(list), Some(map), Some(back), Some(left), Some(right)) = (
        panel,
        id("ashSpaceSelect"),
        id("roomSearch"),
        id("roomList").and_then(|e| e.dyn_into::<HtmlElement>().ok()),
        id("speakerMap"),
        id("roomBack"),
        id("ashFlAzimSelect"),
        id("ashFrAzimSelect"),
    ) else {
        return;
    };
    let saved = window
        .local_storage()
        .ok()
        .flatten()
        .and_then(|s| s.get_item(SORT_KEY).ok().flatten());
    let room = Rc::new(Room {
        window: window.clone(),
        doc: doc.clone(),
        panel,
        space,
        search,
        list,
        map,
        back,
        speakers: [
            Speaker { select: left, side: -1.0, label: "L" },
            Speaker { select: right, side: 1.0, label: "R" },
        ],
        view: RefCell::new("home".to_string()),
        shown_row: RefCell::new(None),
        drawn_map: RefCell::new(String::new()),
        sort: Cell::new(Sort::from_key(saved.as_deref().unwrap_or("none"))),
        dragged: Cell::new(None),
    });
    wire(&room);
    room.build_list();
    room.sync();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_search() {
        for query in ["AS-043", " as-043 ", "as043", "AS 043", "as_043", "043", "listening", ""] {
            assert!(room_matches("AS-043", "AS-043  Listening Room  3W0.38 s", query), "{query}");
        }
        for query in ["AS-044", "as44", "studio", "--"] {
            assert!(!room_matches("AS-043", "AS-043  Listening Room  3W0.38 s", query), "{query}");
        }
    }

    #[test]
    fn room_labels() {
        assert_eq!(
            parse_room("AS-001 — Audio Lab, University of Rostock (RT60 ~0.31s)"),
            ("Audio Lab, University of Rostock", Some(0.31))
        );
        assert_eq!(parse_room("AS-148 — Anechoic Chamber"), ("Anechoic Chamber", None));
        assert_eq!(parse_room("Custom room"), ("Custom room", None));
        assert_eq!(place_and_source("Audio Lab, University of Rostock"), ("Audio Lab", "University of Rostock"));
        assert_eq!(strip_note("Neumann KU100 (SADIE II)"), "Neumann KU100");
        assert_eq!(strip_note("Subject (1) (left)"), "Subject (1)");
        assert_eq!(strip_note("B&K Type 4128C"), "B&K Type 4128C");
    }

    #[test]
    fn angles_and_sort() {
        assert_eq!(angle_of("30", -1.0), 30.0);
        assert_eq!(angle_of("330", 1.0), 30.0);
        assert_eq!(angle_of("0", 1.0), 0.0);
        assert_eq!(angle_of("270", 1.0), 90.0);
        assert_eq!(angle_label(30.0, 30.0), "±30°");
        assert_eq!(angle_label(30.0, 45.0), "−30° / +45°");
        let times = [Some(0.5), None, Some(0.2), Some(0.9)];
        assert_eq!(sort_order(&times, Sort::Catalog), [0, 1, 2, 3]);
        assert_eq!(sort_order(&times, Sort::Shortest), [2, 0, 3, 1]);
        assert_eq!(sort_order(&times, Sort::Longest), [3, 0, 2, 1]);
    }

    #[test]
    fn neighbouring_rooms() {
        let categories = ["hall", "studio", "hall", "hall", "car"].map(String::from);
        let order = [3, 1, 0, 4, 2];
        assert_eq!(neighbour(&order, &categories, 0, 1), Some(2));
        assert_eq!(neighbour(&order, &categories, 0, -1), Some(3));
        assert_eq!(neighbour(&order, &categories, 2, 1), Some(3));
        assert_eq!(neighbour(&order, &categories, 3, -1), Some(2));
        assert_eq!(neighbour(&order, &categories, 4, 1), None);
    }

    #[test]
    fn own_sofa_file_name() {
        assert_eq!(own_sofa_name("User SOFA: me | v2.sofa | 828 dirs × 2 ears"), Some("me | v2.sofa"));
        assert_eq!(own_sofa_name("User SOFA: a.sofa | 9 dirs × 2 ears | Synth: res2 FL(30°) FR(330°)"), Some("a.sofa"));
        assert_eq!(own_sofa_name("NPY Loaded: KU100"), None);
        assert_eq!(own_sofa_name("Ready — pick a listener or upload a .sofa"), None);
    }

    #[test]
    fn map_draws_both_speakers() {
        let svg = speaker_map(&[(30.0, -1.0, "L"), (30.0, 1.0, "R")]);
        assert_eq!(svg.matches("class=\"map-speaker\"").count(), 2);
        assert!(svg.contains("rotate(-30 ") && svg.contains("rotate(30 "));
        assert!(svg.ends_with(">R</text></svg>"));
    }
}
