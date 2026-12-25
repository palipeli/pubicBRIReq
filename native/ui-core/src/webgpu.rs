//! R6 WebGPU increment: ports ash-webgpu.js kernel 1 (the linear
//! HRIR-cell map application, `applyWgsl`) to Rust-driven WebGPU via
//! reflective calls (no typed descriptor surface). Full DF-calibration
//! orchestration (spectrum/peak kernels + session marshaling) remains
//! in `js/ash-webgpu.js` as the explicit fallback — this module only
//! proves the Rust host path: feature-detect navigator.gpu, request
//! adapter/device, compile the same WGSL, dispatch, and read back
//! results matching CPU math. Exposed as `window.__ashWebgpuProbe`
//! (Promise<boolean>) for gating; nothing in the synthesis path calls
//! it yet.

use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{future_to_promise, JsFuture};
use web_sys::Window;

use crate::dom;

fn apply_wgsl(nb: u32) -> String {
    format!(
        r#"struct U {{ g: f32, elevs: u32, elevStep: u32, hasRoom: u32 }};
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read> cells: array<f32>;
@group(0) @binding(2) var<storage, read> map: array<f32>;
@group(0) @binding(3) var<storage, read_write> y: array<f32>;
const R = {}u;
@compute @workgroup_size(64) fn main(@builtin(global_invocation_id) id: vec3u) {{
  if (id.x >= R) {{ return; }}
  let src = (id.y / 144u) * u.elevStep * 144u + id.y % 144u;
  var s = 0.0;
  for (var k = 0u; k < 256u; k++) {{ s += map[id.x * 256u + k] * cells[src * 256u + k]; }}
  y[id.y * R + id.x] = s * u.g;
}}"#,
        256 + nb
    )
}

fn js_obj(props: &[(&str, JsValue)]) -> JsValue {
    let o = js_sys::Object::new();
    for (k, v) in props {
        let _ = js_sys::Reflect::set(&o, &JsValue::from_str(k), v);
    }
    o.into()
}

async fn call_promise(obj: &JsValue, name: &str, args: &[JsValue]) -> Option<JsValue> {
    let p = dom::call_method(obj, name, args)?;
    let promise: js_sys::Promise = p.dyn_into().ok()?;
    JsFuture::from(promise).await.ok()
}

fn call_sync(obj: &JsValue, name: &str, args: &[JsValue]) -> Option<JsValue> {
    dom::call_method(obj, name, args)
}

fn f32_bytes(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

fn u8_array(bytes: &[u8]) -> JsValue {
    let arr = js_sys::Uint8Array::new_with_length(bytes.len() as u32);
    arr.copy_from(bytes);
    arr.into()
}

async fn run_probe() -> bool {
    let Some(window) = web_sys::window() else {
        return false;
    };
    let win_js = dom::window_js(&window);
    let nav = dom::reflect_get(&win_js, "navigator");
    let gpu = dom::reflect_get(&nav, "gpu");
    if gpu.is_undefined() || gpu.is_null() {
        return false;
    }
    let Some(adapter) = call_promise(&gpu, "requestAdapter", &[]).await else {
        return false;
    };
    if adapter.is_undefined() || adapter.is_null() {
        return false;
    }
    let Some(device) = call_promise(&adapter, "requestDevice", &[]).await else {
        return false;
    };
    if device.is_undefined() || device.is_null() {
        return false;
    }

    // Kernel 1 (apply): nb=0 -> R=256, elevs=1, elevStep=1, rows=144.
    const NB: u32 = 0;
    const R: usize = 256;
    const ROWS: usize = 144;
    const G: f32 = 0.5;
    let cells: Vec<f32> = (0..ROWS * 256)
        .map(|i| ((i as f32) * 0.013).sin() * 0.4 + ((i % 7) as f32) * 0.01)
        .collect();
    let map: Vec<f32> = (0..R * 256)
        .map(|i| ((i as f32) * 0.007).cos() * 0.2 + ((i % 11) as f32) * 0.005)
        .collect();
    // CPU reference (f32 sequential accumulation, WGSL order).
    let mut expected = vec![0f32; ROWS * R];
    for y in 0..ROWS {
        let src = y % 144;
        for x in 0..R {
            let mut s = 0.0f32;
            for k in 0..256 {
                s += map[x * 256 + k] * cells[src * 256 + k];
            }
            expected[y * R + x] = s * G;
        }
    }

    // GPUBufferUsage bits (WebGPU spec).
    let usage_storage: u32 = 128;
    let usage_uniform: u32 = 64;
    let usage_copy_dst: u32 = 8;
    let usage_copy_src: u32 = 4;
    let usage_map_read: u32 = 1;

    let create_buffer = |size: u32, usage: u32| -> Option<JsValue> {
        call_sync(
            &device,
            "createBuffer",
            &[js_obj(&[
                ("size", JsValue::from(size)),
                ("usage", JsValue::from(usage)),
            ])],
        )
    };
    let (Some(cells_buf), Some(map_buf), Some(y_buf), Some(u_buf), Some(read_buf)) = (
        create_buffer((ROWS * 256 * 4) as u32, usage_storage | usage_copy_dst),
        create_buffer((R * 256 * 4) as u32, usage_storage | usage_copy_dst),
        create_buffer((ROWS * R * 4) as u32, usage_storage | usage_copy_src),
        create_buffer(16, usage_uniform | usage_copy_dst),
        create_buffer((ROWS * R * 4) as u32, usage_map_read | usage_copy_dst),
    ) else {
        return false;
    };

    let queue = dom::reflect_get(&device, "queue");
    let write = |buf: &JsValue, bytes: &[u8]| {
        let _ = dom::call_method(
            &queue,
            "writeBuffer",
            &[buf.clone(), JsValue::from(0u32), u8_array(bytes)],
        );
    };
    write(&cells_buf, &f32_bytes(&cells));
    write(&map_buf, &f32_bytes(&map));
    let mut uni = Vec::new();
    uni.extend_from_slice(&G.to_le_bytes());
    uni.extend_from_slice(&1u32.to_le_bytes());
    uni.extend_from_slice(&1u32.to_le_bytes());
    uni.extend_from_slice(&0u32.to_le_bytes());
    write(&u_buf, &uni);

    let code = apply_wgsl(NB);
    let Some(module) = call_sync(
        &device,
        "createShaderModule",
        &[js_obj(&[("code", JsValue::from_str(&code))])],
    ) else {
        return false;
    };
    let compute = js_obj(&[
        ("module", module),
        ("entryPoint", JsValue::from_str("main")),
    ]);
    let Some(pipeline) = call_promise(
        &device,
        "createComputePipelineAsync",
        &[js_obj(&[
            ("layout", JsValue::from_str("auto")),
            ("compute", compute),
        ])],
    )
    .await
    else {
        return false;
    };
    let _ = dom::call_method(&device, "pushErrorScope", &[JsValue::from_str("validation")]);
    let Some(layout) = call_sync(&pipeline, "getBindGroupLayout", &[JsValue::from(0u32)]) else {
        return false;
    };
    let entry = |binding: u32, buf: &JsValue| {
        js_obj(&[
            ("binding", JsValue::from(binding)),
            ("resource", js_obj(&[("buffer", buf.clone())])),
        ])
    };
    let entries = js_sys::Array::new();
    for e in [entry(0, &u_buf), entry(1, &cells_buf), entry(2, &map_buf), entry(3, &y_buf)] {
        entries.push(&e);
    }
    let Some(bind_group) = call_sync(
        &device,
        "createBindGroup",
        &[js_obj(&[
            ("layout", layout),
            ("entries", entries.into()),
        ])],
    ) else {
        return false;
    };
    if let Some(pop) = dom::call_method(&device, "popErrorScope", &[]) {
        if let Ok(pr) = pop.dyn_into::<js_sys::Promise>() {
            if let Ok(err) = JsFuture::from(pr).await {
                if !err.is_null() && !err.is_undefined() {
                } else {
                }
            }
        }
    }
    let _ = dom::call_method(&device, "pushErrorScope", &[JsValue::from_str("validation")]);
    let Some(encoder) = call_sync(&device, "createCommandEncoder", &[]) else {
        return false;
    };
    let Some(pass) = call_sync(&encoder, "beginComputePass", &[]) else {
        return false;
    };
    let _ = dom::call_method(&pass, "setPipeline", &[pipeline.clone()]);
    let _ = dom::call_method(
        &pass,
        "setBindGroup",
        &[JsValue::from(0u32), bind_group],
    );
    let groups_x = ((R as u32) + 63) / 64;
    let _ = dom::call_method(
        &pass,
        "dispatchWorkgroups",
        &[JsValue::from(groups_x), JsValue::from(ROWS as u32)],
    );
    let _ = dom::call_method(&pass, "end", &[]);
    let _ = dom::call_method(
        &encoder,
        "copyBufferToBuffer",
        &[
            y_buf.clone(),
            JsValue::from(0u32),
            read_buf.clone(),
            JsValue::from(0u32),
            JsValue::from((ROWS * R * 4) as u32),
        ],
    );
    let Some(finished) = call_sync(&encoder, "finish", &[]) else {
        return false;
    };
    let submit_arr = js_sys::Array::new();
    submit_arr.push(&finished);
    let _ = dom::call_method(&queue, "submit", &[submit_arr.into()]);
    if let Some(pop) = dom::call_method(&device, "popErrorScope", &[]) {
        if let Ok(pr) = pop.dyn_into::<js_sys::Promise>() {
            if let Ok(err) = JsFuture::from(pr).await {
                if !err.is_null() && !err.is_undefined() {
                }
            }
        }
    }
    match dom::call_method(&read_buf, "mapAsync", &[JsValue::from(usage_map_read)]) {
        Some(p) => match p.dyn_into::<js_sys::Promise>() {
            Ok(pr) => match JsFuture::from(pr).await {
                Ok(_) => {}
                Err(_) => return false,
            },
            Err(_) => return false,
        },
        None => return false,
    }
    let range = call_sync(&read_buf, "getMappedRange", &[]).unwrap_or(JsValue::NULL);
    let Ok(buffer) = range.dyn_into::<js_sys::ArrayBuffer>() else {
        return false;
    };
    if (buffer.byte_length() as usize) < ROWS * R * 4 {
        return false;
    }
    let view = js_sys::DataView::new(&buffer, 0, buffer.byte_length() as usize);
    let view_js: JsValue = view.into();
    let mut ok = true;
    for i in 0..ROWS * R {
        let got = dom::call_method(
            &view_js,
            "getFloat32",
            &[JsValue::from((i * 4) as u32), JsValue::from(true)],
        )
        .and_then(|v| v.as_f64())
        .unwrap_or(f64::NAN) as f32;
        let exp = expected[i];
        let tol = 2e-3 * exp.abs().max(1.0);
        if !got.is_finite() || (got - exp).abs() > tol {
            ok = false;
            break;
        }
    }
    let _ = dom::call_method(&read_buf, "unmap", &[]);
    ok
}

pub fn init(window: &Window) {
    let win_js = dom::window_js(window);
    let cb = Closure::wrap(
        Box::new(move || {
            future_to_promise(async move {
                let ok = run_probe().await;
                Ok(JsValue::from_bool(ok))
            })
        }) as Box<dyn FnMut() -> js_sys::Promise>,
    )
    .into_js_value();
    dom::reflect_set(&win_js, "__ashWebgpuProbe", &cb);
}
