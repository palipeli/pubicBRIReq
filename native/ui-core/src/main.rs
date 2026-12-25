//! ui-core binary (Leptos CSR, built by trunk to `vendor/ui-core/`).
//!
//! R4 progress: standalone PEQ panel demo (fixture preset) proving the
//! Leptos panel port — markup/IDs/update semantics mirror
//! `js/peq-workbench.js`. The served app still renders its JS panel;
//! island takeover (state interop + deleting `peq-workbench.js` and
//! `graph-*.js`/`ui-*.js`/`theme.js`/`intro-screen.js`) proceeds panel
//! by panel as each port passes its gates.

mod dom;
mod graph_render;
mod intro;
mod live_island;
mod peq;
mod peq_handlers;
mod peq_island;
mod preset_library;
mod theme;
mod theme_wiring;
mod webgpu;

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
            <p style="color:#94a3b8;font-size:12px">
                {format!(
                    "theme resolve: auto+dark={} auto+light={} cycle={} meta(label)={}",
                    theme::resolve("auto", true),
                    theme::resolve("auto", false),
                    theme::cycle_next("auto"),
                    theme::meta_label("dark"),
                )}
            </p>
            <peq::PeqPanel idx=0 channel="BOTH" initial=initial originals=originals />
        </main>
    }
}

fn main() {
    // Served-app mode: when the app shell markup is present, act as
    // islands (theme toggle + intro tour) over the existing DOM and do
    // NOT mount the standalone demo. Standalone dist (vendor page)
    // falls through to the PEQ demo.
    let served = web_sys::window()
        .and_then(|w| w.document())
        .map(|d| d.get_element_by_id("introOverlay").is_some())
        .unwrap_or(false);
    if served {
        let window = web_sys::window().expect("browser window");
        theme_wiring::init(&window);
        intro::init(&window);
        peq_handlers::init(&window);
        peq_island::init(&window);
        preset_library::init_island(&window);
        live_island::init(&window);
        graph_render::init(&window);
        webgpu::init(&window);
    } else {
        leptos::mount::mount_to_body(|| view! { <App /> });
    }
}
