//! PEQ workbench panel (R4 first panel): Leptos port of the row/block
//! markup and update semantics in `js/peq-workbench.js` (IDs
//! `peq-row/en/type/freq/gain/q-{stageIdx}-{bandIdx}` and
//! `peq-active-count-{stageIdx}` preserved; update clamps, ±0.5 gain
//! stepping with 2dp rounding, reset-to-original/defaults mirrored).
//! Standalone demo wiring for now: state lives in Leptos signals;
//! served-app state interop (JS `state.preset`) lands with the island
//! takeover.

use leptos::prelude::*;

pub const DEFAULT_15_BAND_FREQS: [f64; 15] = [
    25.0, 40.0, 63.0, 100.0, 160.0, 250.0, 400.0, 630.0, 1000.0, 1600.0, 2500.0, 4000.0, 6300.0,
    10000.0, 16000.0,
];

pub const FILTER_TYPES: [(&str, &str); 8] = [
    ("pk", "PK (Bell)"),
    ("ls", "LS (LowShelf)"),
    ("hs", "HS (HighShelf)"),
    ("lp", "LP (LowPass)"),
    ("hp", "HP (HighPass)"),
    ("bp", "BP (BandPass)"),
    ("no", "NO (Notch)"),
    ("ap", "AP (AllPass)"),
];

/// Graph node name and response shape per filter type: an SVG path in a
/// 20 x 14 box around 0,0, drawn as a boost (flipped for cuts).
pub const NODE_SHAPES: [(&str, &str, &str); 8] = [
    ("pk", "Peak", "M-10 5C-4 5-4-6 0-6C4-6 4 5 10 5"),
    ("ls", "Low shelf", "M-10-5H-5C1-5-1 5 5 5H10"),
    ("hs", "High shelf", "M-10 5H-5C1 5-1-5 5-5H10"),
    ("lp", "Low pass", "M-10-4H1C5-4 7 0 8 6"),
    ("hp", "High pass", "M10-4H-1C-5-4-7 0-8 6"),
    ("bp", "Band pass", "M-8 6C-7-2-4-5 0-5C4-5 7-2 8 6"),
    ("no", "Notch", "M-10-5H-5C-1-5-1 6 0 6C1 6 1-5 5-5H10"),
    ("ap", "All pass", "M-10 0C-7-8-4-8 0 0C4 8 7 8 10 0"),
];

const NON_GAIN: [&str; 6] = ["lp", "hp", "bp", "no", "notch", "ap"];

pub fn is_no_gain(t: &str) -> bool {
    NON_GAIN.contains(&t)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Band {
    pub enabled: bool,
    pub t: String,
    pub f: f64,
    pub g: f64,
    pub q: f64,
}

impl Band {
    pub fn new(f: f64) -> Band {
        Band { enabled: false, t: "pk".to_string(), f, g: 0.0, q: 1.0 }
    }
}

pub fn default_bands() -> Vec<Band> {
    DEFAULT_15_BAND_FREQS.iter().map(|&f| Band::new(f)).collect()
}

// JS Math.round is ties-toward-+inf: (x + 0.5).floor().
fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// updatePeqBand clamps (finite guards applied by callers).
pub fn clamp_freq(v: f64) -> f64 {
    v.clamp(1.0, 24000.0)
}
pub fn clamp_gain(v: f64) -> f64 {
    v.clamp(-48.0, 48.0)
}
pub fn clamp_q(v: f64) -> f64 {
    v.clamp(0.05, 50.0)
}

/// stepPeqGain: gain rounded to 2dp, band enabled.
pub fn stepped_gain(current: f64, delta: f64) -> f64 {
    js_round((current + delta) * 100.0) / 100.0
}

pub fn fmt_freq(f: f64) -> String {
    if f.fract() == 0.0 {
        format!("{}", f as i64)
    } else {
        format!("{f:.1}")
    }
}

#[component]
pub fn PeqPanel(
    idx: usize,
    channel: &'static str,
    initial: Vec<Band>,
    originals: Vec<Band>,
) -> impl IntoView {
    let bands = RwSignal::new(initial);
    let orig = RwSignal::new(originals);

    let active_count = move || bands.with(|bs| bs.iter().filter(|b| b.enabled).count());
    let gain_sum = move || {
        bands.with(|bs| {
            bs.iter()
                .filter(|b| b.enabled && !is_no_gain(&b.t))
                .map(|b| b.g)
                .sum::<f64>()
        })
    };

    let rows: Vec<_> = (0..15usize)
        .map(|b| {
            let is_no_gain_now = move || bands.with(|bs| is_no_gain(&bs[b].t));
            view! {
                <tr
                    id=format!("peq-row-{idx}-{b}")
                    class=move || {
                        if bands.with(|bs| bs[b].enabled) {
                            "bg-white/[0.03] hover:bg-white/[0.07] transition"
                        } else {
                            "bg-transparent opacity-50 hover:bg-white/[0.07] transition"
                        }
                    }
                >
                    <td class="py-1.5 px-3 font-mono tabular-nums text-[11px] text-slate-300/75">
                        {format!("#{:02}", b + 1)}
                    </td>
                    <td class="py-1.5 px-2">
                        <input
                            id=format!("peq-en-{idx}-{b}")
                            type="checkbox"
                            checked=move || bands.with(|bs| bs[b].enabled)
                            on:input=move |ev| {
                                let v = event_target_checked(&ev);
                                bands.update(|bs| bs[b].enabled = v);
                            }
                            class="w-3.5 h-3.5 rounded accent-purple-400 cursor-pointer"
                        />
                    </td>
                    <td class="py-1.5 px-2">
                        <select
                            id=format!("peq-type-{idx}-{b}")
                            on:input=move |ev| {
                                let v = event_target_value(&ev).to_lowercase();
                                bands.update(|bs| bs[b].t = v);
                            }
                            class="lg-input px-2 py-1 text-[11px] font-mono"
                        >
                            {FILTER_TYPES.iter().map(|(code, label)| {
                                let code = *code;
                                let label = *label;
                                view! {
                                    <option
                                        value=code
                                        selected=move || bands.with(|bs| bs[b].t == code)
                                    >
                                        {label}
                                    </option>
                                }
                            }).collect::<Vec<_>>()}
                        </select>
                    </td>
                    <td class="py-1.5 px-2">
                        <div class="flex items-center gap-1.5">
                            <input
                                id=format!("peq-freq-{idx}-{b}")
                                type="number"
                                min="1"
                                max="24000"
                                step="1"
                                value=move || fmt_freq(bands.with(|bs| bs[b].f))
                                on:input=move |ev| {
                                    let v: f64 = event_target_value(&ev).parse().unwrap_or(f64::NAN);
                                    if v.is_finite() && v > 0.0 {
                                        bands.update(|bs| bs[b].f = clamp_freq(v));
                                    }
                                }
                                class="lg-input w-20 px-2 py-1 text-xs font-mono tabular-nums"
                            />
                            <span class="text-[10px] text-slate-400">"Hz"</span>
                        </div>
                    </td>
                    <td class="py-1.5 px-2">
                        <div class="flex items-center gap-1.5">
                            <button
                                type="button"
                                disabled=is_no_gain_now
                                on:click=move |_| {
                                    bands.update(|bs| {
                                        bs[b].g = stepped_gain(bs[b].g, -0.5);
                                        bs[b].enabled = true;
                                    });
                                }
                                class="lg-btn px-2 py-0.5 disabled:opacity-30 text-slate-100 font-mono text-xs"
                            >
                                "−"
                            </button>
                            <input
                                id=format!("peq-gain-{idx}-{b}")
                                type="number"
                                min="-36"
                                max="36"
                                step="0.1"
                                disabled=is_no_gain_now
                                value=move || format!("{:.2}", bands.with(|bs| bs[b].g))
                                on:input=move |ev| {
                                    let v: f64 = event_target_value(&ev).parse().unwrap_or(f64::NAN);
                                    if v.is_finite() {
                                        bands.update(|bs| bs[b].g = clamp_gain(v));
                                    }
                                }
                                class="lg-input w-18 disabled:opacity-40 px-2 py-1 text-xs font-mono tabular-nums"
                            />
                            <button
                                type="button"
                                disabled=is_no_gain_now
                                on:click=move |_| {
                                    bands.update(|bs| {
                                        bs[b].g = stepped_gain(bs[b].g, 0.5);
                                        bs[b].enabled = true;
                                    });
                                }
                                class="lg-btn px-2 py-0.5 disabled:opacity-30 text-slate-100 font-mono text-xs"
                            >
                                "+"
                            </button>
                        </div>
                    </td>
                    <td class="py-1.5 px-2">
                        <input
                            id=format!("peq-q-{idx}-{b}")
                            type="number"
                            min="0.05"
                            max="40"
                            step="0.05"
                            value=move || format!("{:.3}", bands.with(|bs| bs[b].q))
                            on:input=move |ev| {
                                let v: f64 = event_target_value(&ev).parse().unwrap_or(f64::NAN);
                                if v.is_finite() && v > 0.0 {
                                    bands.update(|bs| bs[b].q = clamp_q(v));
                                }
                            }
                            class="lg-input w-18 px-2 py-1 text-xs font-mono tabular-nums"
                        />
                    </td>
                    <td class="py-1.5 px-3 text-right">
                        <button
                            type="button"
                            on:click=move |_| {
                                bands.update(|bs| {
                                    bs[b] = orig.with(|os| os[b].clone());
                                });
                            }
                            class="lg-btn px-2.5 py-0.5 text-[11px] font-mono text-slate-200"
                            title="Reset band to original/0 dB"
                        >
                            "Reset"
                        </button>
                    </td>
                </tr>
            }
        })
        .collect();

    view! {
        <div class="lg-subcard overflow-hidden">
            <div class="flex flex-wrap items-center justify-between gap-2 px-4 py-3 bg-white/[0.04] border-b border-white/10">
                <div class="flex flex-wrap items-center gap-2.5">
                    <span class="text-xs font-semibold text-white">{format!("15Band PEQ #{}", idx + 1)}</span>
                    <span class="lg-pill px-2.5 py-0.5 text-[11px] font-mono text-purple-200">
                        {channel}
                    </span>
                    <span
                        id=format!("peq-active-count-{idx}")
                        class="lg-pill px-2.5 py-0.5 text-[11px] font-mono text-purple-200"
                    >
                        {move || format!("{} / 15 Filters Active", active_count())}
                    </span>
                </div>
                <span id="peq-demo-summary" class="font-mono text-[11px] text-slate-300/80">
                    {move || format!("enabled gain sum {:+.2} dB", gain_sum())}
                </span>
            </div>
            <div class="overflow-x-auto">
                <table class="w-full text-left border-collapse text-xs">
                    <thead>
                        <tr class="bg-black/20 text-slate-300/80 border-b border-white/10 text-[11px] font-mono">
                            <th class="py-2.5 px-3">"Band"</th>
                            <th class="py-2.5 px-2">"On"</th>
                            <th class="py-2.5 px-2">"Filter Type"</th>
                            <th class="py-2.5 px-2">"Frequency"</th>
                            <th class="py-2.5 px-2">"Gain"</th>
                            <th class="py-2.5 px-2">"Q"</th>
                            <th class="py-2.5 px-3"></th>
                        </tr>
                    </thead>
                    <tbody>{rows}</tbody>
                </table>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_and_step_match_js() {
        assert_eq!(clamp_freq(0.5), 1.0);
        assert_eq!(clamp_freq(99999.0), 24000.0);
        assert_eq!(clamp_gain(60.0), 48.0);
        assert_eq!(clamp_q(0.01), 0.05);
        assert_eq!(stepped_gain(1.234, 0.5), 1.73);
        assert!(is_no_gain("hp"));
        assert!(!is_no_gain("pk"));
    }
}
