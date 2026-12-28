//! ui-core binary (Leptos CSR, built by trunk to `vendor/ui-core/`). In the
//! served app it wires islands over index.html's markup: layout (tabs,
//! drawers, popovers), room drawer, theme, PEQ workbench, preset
//! library, track list, spatial player, live panel, recorder and graph renderer. Opened standalone it shows a PEQ
//! panel demo.

#![recursion_limit = "256"]

mod app;
mod dom;
mod graph_render;
mod js;
mod layout;
mod live_island;
mod meters;
mod peq;
mod peq_handlers;
mod peq_island;
mod preset_library;
mod recorder;
mod room_drawer;
mod room_preview;
mod spatial;
mod spectrum;
mod theme;
mod track_list;

use leptos::prelude::*;

#[component]
fn App() -> impl IntoView {
    let mut initial = peq::default_bands();
    initial[2] = peq::Band { enabled: true, t: "pk".to_string(), f: 63.0, g: 3.0, q: 1.4 };
    initial[4] = peq::Band { enabled: true, t: "ls".to_string(), f: 160.0, g: 4.0, q: 0.9 };
    initial[7] = peq::Band { enabled: true, t: "hp".to_string(), f: 630.0, g: 0.0, q: 0.707 };
    let originals = peq::default_bands();
    view! {
        <main style="max-width:980px;margin:16px auto;padding:0 12px">
            <h1>"ui-core — PEQ panel (R4 standalone)"</h1>
            <peq::PeqPanel idx=0 channel="BOTH" initial=initial originals=originals />
        </main>
    }
}

fn main() {
    // Served app (its markup is present): islands over the existing DOM.
    // Standalone dist (vendor page): the PEQ demo.
    let served = web_sys::window()
        .and_then(|w| w.document())
        .map(|d| d.get_element_by_id("app").is_some())
        .unwrap_or(false);
    if served {
        let window = web_sys::window().expect("browser window");
        app::init();
        theme::init(&window);
        peq_handlers::init(&window);
        peq_island::init(&window);
        preset_library::init_island(&window);
        live_island::init(&window);
        graph_render::init(&window);
        spectrum::init(&window);
        meters::init(&window);
        layout::init(&window);
        room_drawer::init(&window);
        room_preview::init(&window);
        track_list::init(&window);
        spatial::init(&window);
        recorder::init(&window);
        app::begin();
    } else {
        leptos::mount::mount_to_body(|| view! { <App /> });
    }
}
