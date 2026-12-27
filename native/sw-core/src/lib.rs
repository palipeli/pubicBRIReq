//! MyBRIR service worker (Rust, R5): app-shell disk cache ported 1:1
//! from the former hand-written `sw.js`. Built as a classic
//! (no-modules) wasm-bindgen artifact; `build.sh` concatenates the glue
//! with the init call into the repo-root `sw.js` so the registration
//! URL/scope are unchanged.
//!
//! Semantics (identical to the JS worker): precache the versioned
//! shell at install (per-URL failures tolerated), delete non-keep
//! caches at activate, cache-first for `?v=`-versioned assets,
//! stale-while-revalidate for unversioned vendor assets, never
//! intercept cross-origin requests. Navigations always go to the network.
//! Documents, worker scripts and cached assets get the headers for
//! cross-origin isolation, which the ASH host (native/ash-host) needs to
//! share the engine's memory with its workers; the first visit runs
//! without them. Keep `APP_ASSET_V` in sync with the `?v=` cache-buster in
//! index.html.

use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{future_to_promise, JsFuture};
use web_sys::{
    Cache, ExtendableEvent, FetchEvent, Headers, Request, RequestDestination, RequestMode,
    Response, ResponseInit, ResponseType, ServiceWorkerGlobalScope, Url,
};

const APP_ASSET_V: &str = "20261227-10";
// "ash-core-v2" is owned by the ASH worker pool (fetch-controlled WASM
// cache) and must survive service-worker updates.
const KEEP_ASH_CACHE: &str = "ash-core-v2";

const PRECACHE_PATHS: &[&str] = &[
    "js/targets-and-state.js", "js/brir-fft-and-parsers.js",
    "js/calculation-engine.js", "js/pipeline-rendering.js",
    "js/ui-wiring.js", "js/main-corrections.js",
    "js/graph-interaction.js", "js/export-handlers.js", "js/audio-engine.js",
    "js/audio-controls.js", "js/live-routing.js",
    "js/briq-worklet.js",
    "js/mushra-loudness-and-generation.js", "js/mushra-audition.js",
    "js/ash-toolset.js", "js/ash-synthesis.js",
    "js/ash-worker-pool.js",
    "js/undo-redo.js",
    "js/briq-surround.js", "js/briq-surround-synth.js", "js/ash-worker.js",
    "vendor/ash-core/ash-core-simd.wasm",
    "vendor/briq/briq-simd.wasm",
    "vendor/app-core/app-core.wasm",
    "vendor/ash-host/ash_host.js",
    "vendor/ash-host/ash_host_bg.wasm",
    "vendor/ui-core/ui-core.js",
    "vendor/ui-core/ui-core_bg.wasm",
    "css/tailwind.css",
];

fn app_cache_name() -> String {
    format!("mybrir-app-{APP_ASSET_V}")
}

fn scope() -> ServiceWorkerGlobalScope {
    js_sys::global().unchecked_into()
}

async fn await_promise(p: js_sys::Promise) -> Result<JsValue, JsValue> {
    JsFuture::from(p).await
}

async fn open_cache() -> Option<Cache> {
    let storage = scope().caches().ok()?;
    let v = await_promise(storage.open(&app_cache_name())).await.ok()?;
    v.dyn_into::<Cache>().ok()
}

async fn install() {
    if let Some(cache) = open_cache().await {
        let base = scope().location().href();
        for path in PRECACHE_PATHS {
            let url = format!("{path}?v={APP_ASSET_V}");
            let resolved = Url::new_with_base(&url, &base).map(|u| u.href()).unwrap_or(url);
            let _ = await_promise(cache.add_with_str(&resolved)).await;
        }
    }
    if let Ok(p) = scope().skip_waiting() {
        let _ = await_promise(p).await;
    }
}

async fn activate() {
    if let Ok(storage) = scope().caches() {
        if let Ok(keys) = await_promise(storage.keys()).await {
            let arr = js_sys::Array::from(&keys);
            let keep = [app_cache_name(), KEEP_ASH_CACHE.to_string()];
            for i in 0..arr.length() {
                let name = arr.get(i).as_string().unwrap_or_default();
                if !keep.contains(&name) {
                    let _ = await_promise(storage.delete(&name)).await;
                }
            }
        }
    }
    let _ = await_promise(scope().clients().claim()).await;
}

/// The same response with the headers for cross-origin isolation.
fn isolated(value: JsValue) -> Result<JsValue, JsValue> {
    let res: Response = value.dyn_into()?;
    if matches!(res.type_(), ResponseType::Opaqueredirect | ResponseType::Error) {
        return Ok(res.into());
    }
    let headers = Headers::new_with_headers(&res.headers())?;
    headers.set("Cross-Origin-Opener-Policy", "same-origin")?;
    headers.set("Cross-Origin-Embedder-Policy", "credentialless")?;
    let init = ResponseInit::new();
    init.set_status(res.status());
    init.set_status_text(&res.status_text());
    init.set_headers_headers(&headers);
    Response::new_with_opt_readable_stream_and_init(res.body().as_ref(), &init).map(Into::into)
}

fn is_cacheable(pathname: &str) -> bool {
    pathname.starts_with("/js/")
        || pathname.starts_with("/css/")
        || pathname.starts_with("/vendor/")
        || pathname.starts_with("/fonts/")
        || pathname.starts_with("/media/")
}

fn handle_fetch(scope_s: ServiceWorkerGlobalScope, event: FetchEvent) {
    let req = event.request();
    if req.method() != "GET" {
        return;
    }
    let Ok(url) = Url::new(&req.url()) else {
        return;
    };
    if url.origin() != scope_s.location().origin() {
        return;
    }
    let path = url.pathname();
    if path == "/sw.js" || path.ends_with("/sw.js") {
        return;
    }
    // Documents (and worker scripts outside the cached paths) come from the
    // network, isolated.
    if req.mode() == RequestMode::Navigate
        || (req.destination() == RequestDestination::Worker && !is_cacheable(&path))
    {
        let promise = future_to_promise(async move { isolated(fetch_network(&req).await?) });
        let _ = event.respond_with(&promise);
        return;
    }
    if !is_cacheable(&path) {
        return;
    }
    let versioned = url.search_params().has("v");
    let promise = future_to_promise(async move {
        let cache = open_cache().await;
        let Some(cache) = cache else {
            // Cache API unavailable: plain network fetch.
            return isolated(fetch_network(&req).await?);
        };
        let hit = await_promise(cache.match_with_request(&req))
            .await
            .ok()
            .and_then(|v| v.dyn_into::<Response>().ok());
        if let Some(hit_resp) = hit {
            if versioned {
                return isolated(hit_resp.into());
            }
            // Stale-while-revalidate for unversioned vendor assets.
            let reval_req = match req.clone() {
                Ok(r) => r,
                Err(_) => return isolated(hit_resp.into()),
            };
            let reval_cache = cache.clone();
            let scope2 = scope();
            wasm_bindgen_futures::spawn_local(async move {
                if let Ok(v) = await_promise(scope2.fetch_with_request(&reval_req)).await {
                    if let Ok(resp) = v.dyn_into::<Response>() {
                        if resp.ok() {
                            let _ = await_promise(
                                reval_cache.put_with_request(&reval_req, &resp),
                            )
                            .await;
                        }
                    }
                }
            });
            return isolated(hit_resp.into());
        }
        let resp = fetch_network(&req).await?;
        if let Ok(resp_typed) = resp.clone().dyn_into::<Response>() {
            if resp_typed.ok() {
                // Tee the body for the cache put (JS res.clone());
                // putting the returned response itself would disturb it.
                if let Ok(tee) = resp_typed.clone() {
                    let _ = await_promise(cache.put_with_request(&req, &tee)).await;
                }
            }
            return isolated(resp_typed.into());
        }
        Ok(resp)
    });
    let _ = event.respond_with(&promise);
}

async fn fetch_network(req: &Request) -> Result<JsValue, JsValue> {
    await_promise(scope().fetch_with_request(req)).await
}

#[wasm_bindgen(start)]
pub fn start() {
    let sc = scope();

    let sc_install = sc.clone();
    let cb = Closure::wrap(Box::new(move |ev: JsValue| {
        if let Ok(event) = ev.dyn_into::<ExtendableEvent>() {
            let p = future_to_promise(async move {
                install().await;
                Ok(JsValue::NULL)
            });
            let _ = event.wait_until(&p);
        }
        let _ = &sc_install;
    }) as Box<dyn FnMut(JsValue)>);
    let _ = sc.add_event_listener_with_callback("install", cb.as_ref().unchecked_ref());
    cb.forget();

    let cb = Closure::wrap(Box::new(move |ev: JsValue| {
        if let Ok(event) = ev.dyn_into::<ExtendableEvent>() {
            let p = future_to_promise(async move {
                activate().await;
                Ok(JsValue::NULL)
            });
            let _ = event.wait_until(&p);
        }
    }) as Box<dyn FnMut(JsValue)>);
    let _ = sc.add_event_listener_with_callback("activate", cb.as_ref().unchecked_ref());
    cb.forget();

    let sc_fetch = sc.clone();
    let cb = Closure::wrap(Box::new(move |ev: JsValue| {
        if let Ok(event) = ev.dyn_into::<FetchEvent>() {
            handle_fetch(sc_fetch.clone(), event);
        }
    }) as Box<dyn FnMut(JsValue)>);
    let _ = sc.add_event_listener_with_callback("fetch", cb.as_ref().unchecked_ref());
    cb.forget();
}
