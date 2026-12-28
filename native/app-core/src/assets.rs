//! R1 data assets: the ASH catalog and speaker targets as embedded rkyv
//! archives (generated from `seeds/*.json` by the `gen-assets` bin;
//! seeds are exported from the JS sources by `tests/r1-export-seeds.mjs`).
//!
//! The served app still reads `js/ash-catalog.js` / `js/targets-and-state.js`
//! today; these archives are the Rust-side replacement proven value-equal
//! by `tests/r1-assets.mjs`. Consumer wiring lands with the R2 ports.

use rkyv::{Archive, Deserialize, Serialize};

/// One acoustic space (JS `ASH_BUILTIN_SPACES` entry; field order/types
/// mirror the generated catalog exactly).
#[derive(Archive, Serialize, Deserialize, Debug, PartialEq)]
pub struct Space {
    pub id: String,
    pub code: String,
    pub name: String,
    pub category: String,
    pub col1: String,
    pub col2: String,
    pub rt60: f64,
    pub f_crossover: f64,
    pub path: Option<String>,
    pub order_crossover: f64,
    pub fade_start: f64,
    pub low_rt60: bool,
}

/// `[listenerId, label, sofaUrl, eqUrl, npyPath, flag]` (JS dataset item tuples).
pub type DatasetItem = (String, String, String, String, String, f64);

#[derive(Archive, Serialize, Deserialize, Debug, PartialEq)]
pub struct Dataset {
    pub id: String,
    pub name: String,
    pub items: Vec<DatasetItem>,
}

#[derive(Archive, Serialize, Deserialize, Debug, PartialEq)]
pub struct Catalog {
    pub spaces: Vec<Space>,
    pub dummy: Vec<Dataset>,
    pub human: Vec<Dataset>,
}

/// Speaker target curve shape. `Flat`/`Tilt` reproduce the JS `evalAt`
/// formulas exactly (`0`, `db_per_oct * log2(max(1e-3, f) / 1000)` —
/// verified numerically by the seed exporter at scaffold time).
#[derive(Archive, Serialize, Deserialize, Debug, PartialEq)]
pub enum TargetKind {
    Flat,
    Tilt { db_per_oct: f64 },
    Points(Vec<(f64, f64)>),
}

#[derive(Archive, Serialize, Deserialize, Debug, PartialEq)]
pub struct SpeakerTarget {
    pub id: String,
    pub label: String,
    pub kind: TargetKind,
}

#[derive(Archive, Serialize, Deserialize, Debug, PartialEq)]
pub struct TargetsFile {
    pub bounds_db: f64,
    pub default_15_band_freqs: Vec<f64>,
    pub unity_baseline: Vec<(f64, f64)>,
    pub targets: Vec<SpeakerTarget>,
}

static CATALOG_BYTES: &[u8] = include_bytes!("../assets/catalog.rkyv");
static TARGETS_BYTES: &[u8] = include_bytes!("../assets/targets.rkyv");

/// `include_bytes!` data is only 1-aligned; archives containing relative
/// pointers / f64s require natural alignment. Cold-path copy into an
/// aligned buffer (226 KB for the catalog — negligible at query time).
fn aligned(bytes: &[u8]) -> rkyv::util::AlignedVec {
    let mut v = rkyv::util::AlignedVec::with_capacity(bytes.len());
    v.extend_from_slice(bytes);
    v
}

pub fn catalog() -> Result<Catalog, rkyv::rancor::Error> {
    let bytes = aligned(CATALOG_BYTES);
    let archived = rkyv::access::<ArchivedCatalog, rkyv::rancor::Error>(bytes.as_slice())?;
    rkyv::deserialize::<Catalog, rkyv::rancor::Error>(archived)
}

pub fn targets() -> Result<TargetsFile, rkyv::rancor::Error> {
    let bytes = aligned(TARGETS_BYTES);
    let archived = rkyv::access::<ArchivedTargetsFile, rkyv::rancor::Error>(bytes.as_slice())?;
    rkyv::deserialize::<TargetsFile, rkyv::rancor::Error>(archived)
}

// ---------------------------------------------------------------------------
// JSON emission for the extern "C" queries (cold path; manual formatting
// keeps serde out of the shipped binary). Shapes mirror the JS originals:
// spaces/datasets are the catalog arrays verbatim; targets carry an
// explicit `kind` discriminator instead of JS functions.
// ---------------------------------------------------------------------------

fn esc_json(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn num_json(v: f64) -> String {
    if v == v.trunc() && v.abs() < 9.0e15 {
        format!("{}", v as i64)
    } else {
        format!("{}", v)
    }
}

fn spaces_to_json(catalog: &Catalog) -> String {
    let mut s = String::from("[");
    for (i, sp) in catalog.spaces.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str("{\"id\":");
        esc_json(&sp.id, &mut s);
        s.push_str(",\"code\":");
        esc_json(&sp.code, &mut s);
        s.push_str(",\"name\":");
        esc_json(&sp.name, &mut s);
        s.push_str(",\"category\":");
        esc_json(&sp.category, &mut s);
        s.push_str(",\"col1\":");
        esc_json(&sp.col1, &mut s);
        s.push_str(",\"col2\":");
        esc_json(&sp.col2, &mut s);
        s.push_str(&format!(",\"rt60\":{}", num_json(sp.rt60)));
        s.push_str(&format!(",\"fCrossover\":{}", num_json(sp.f_crossover)));
        s.push_str(",\"path\":");
        match &sp.path {
            Some(p) => esc_json(p, &mut s),
            None => s.push_str("null"),
        }
        s.push_str(&format!(",\"orderCrossover\":{}", num_json(sp.order_crossover)));
        s.push_str(&format!(",\"fadeStart\":{}", num_json(sp.fade_start)));
        s.push_str(&format!(",\"lowRt60\":{}}}", sp.low_rt60));
    }
    s.push(']');
    s
}

fn datasets_to_json(datasets: &[Dataset]) -> String {
    let mut s = String::from("[");
    for (i, ds) in datasets.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str("{\"id\":");
        esc_json(&ds.id, &mut s);
        s.push_str(",\"name\":");
        esc_json(&ds.name, &mut s);
        s.push_str(",\"items\":[");
        for (j, item) in ds.items.iter().enumerate() {
            if j > 0 {
                s.push(',');
            }
            s.push('[');
            for (k, field) in [&item.0, &item.1, &item.2, &item.3, &item.4].iter().enumerate() {
                if k > 0 {
                    s.push(',');
                }
                esc_json(field, &mut s);
            }
            s.push_str(&format!(",{}]", num_json(item.5)));
        }
        s.push_str("]}");
    }
    s.push(']');
    s
}

fn points_json(points: &[(f64, f64)]) -> String {
    let mut s = String::from("[");
    for (i, (f, db)) in points.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!("[{},{}]", num_json(*f), num_json(*db)));
    }
    s.push(']');
    s
}

fn targets_to_json(file: &TargetsFile) -> String {
    let mut s = format!("{{\"bounds_db\":{}", num_json(file.bounds_db));
    s.push_str(",\"default_15_band_freqs\":[");
    for (i, f) in file.default_15_band_freqs.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&num_json(*f));
    }
    s.push_str(&format!(
        "],\"unity_baseline\":{},\"targets\":[",
        points_json(&file.unity_baseline)
    ));
    for (i, t) in file.targets.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str("{\"id\":");
        esc_json(&t.id, &mut s);
        s.push_str(",\"label\":");
        esc_json(&t.label, &mut s);
        match &t.kind {
            TargetKind::Flat => s.push_str(",\"kind\":\"flat\"}"),
            TargetKind::Tilt { db_per_oct } => {
                s.push_str(&format!(",\"kind\":\"tilt\",\"db_per_oct\":{}}}", num_json(*db_per_oct)))
            }
            TargetKind::Points(points) => {
                s.push_str(&format!(",\"kind\":\"points\",\"points\":{}}}", points_json(points)))
            }
        }
    }
    s.push_str("]}");
    s
}

/// Shared extern "C" buffer convention (mirrors `b64url_encode`): writes
/// when capacity suffices, otherwise returns the needed length; -1 on
/// archive decode failure.
fn write_json<F: FnOnce() -> Result<String, rkyv::rancor::Error>>(
    mk: F,
    out_ptr: usize,
    out_cap: i32,
) -> i32 {
    let text = match mk() {
        Ok(t) => t,
        Err(_) => return -1,
    };
    let bytes = text.as_bytes();
    let cap = super::n32(out_cap);
    if cap < bytes.len() {
        return bytes.len() as i32;
    }
    let out = super::sl_u8(out_ptr, cap);
    out[..bytes.len()].copy_from_slice(bytes);
    bytes.len() as i32
}

/// The rooms, and the listeners by dataset (dummy heads or human), as JSON.
pub fn spaces_text() -> Option<String> {
    catalog().ok().map(|c| spaces_to_json(&c))
}

pub fn datasets_text(human: bool) -> Option<String> {
    catalog().ok().map(|c| datasets_to_json(if human { &c.human } else { &c.dummy }))
}

/// kind: unused placeholder for future filtered queries (0 = all spaces).
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn catalog_spaces_json(out_ptr: usize, out_cap: i32) -> i32 {
    write_json(
        || Ok(spaces_to_json(&catalog()?)),
        out_ptr,
        out_cap,
    )
}

/// kind: 0 = dummy datasets, 1 = human datasets.
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn catalog_datasets_json(kind: i32, out_ptr: usize, out_cap: i32) -> i32 {
    write_json(
        || {
            let c = catalog()?;
            Ok(datasets_to_json(if kind == 0 { &c.dummy } else { &c.human }))
        },
        out_ptr,
        out_cap,
    )
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn targets_json(out_ptr: usize, out_cap: i32) -> i32 {
    write_json(|| Ok(targets_to_json(&targets()?)), out_ptr, out_cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_archive_matches_js_counts() {
        let c = catalog().expect("catalog archive decodes");
        assert_eq!(c.spaces.len(), 199);
        assert_eq!(c.dummy.len(), 13);
        assert_eq!(c.human.len(), 14);
        assert_eq!(c.dummy.iter().map(|d| d.items.len()).sum::<usize>(), 56);
        assert_eq!(c.human.iter().map(|d| d.items.len()).sum::<usize>(), 1115);
        let first = &c.spaces[0];
        assert_eq!(first.id, "AS-001");
        assert_eq!(first.rt60, 0.305);
        assert_eq!(first.f_crossover, 120.0);
        assert!(first.path.as_deref().unwrap().ends_with("AS-001.npy"));
        let json = spaces_to_json(&c);
        assert!(json.starts_with("[{\"id\":\"AS-001\""));
        assert!(json.contains("\"rt60\":0.305"));
    }

    #[test]
    fn targets_archive_matches_js() {
        let t = targets().expect("targets archive decodes");
        assert_eq!(t.bounds_db, 2.5);
        assert_eq!(t.default_15_band_freqs.len(), 15);
        assert_eq!(t.targets.len(), 8);
        assert_eq!(t.targets[0].kind, TargetKind::Flat);
        assert_eq!(t.targets[1].kind, TargetKind::Tilt { db_per_oct: -1.0 });
        let olive = t.targets.iter().find(|x| x.id == "olive_all").expect("olive_all");
        match &olive.kind {
            TargetKind::Points(p) => assert!(p.len() > 10 && p.iter().any(|&(f, _)| f == 1000.0)),
            other => panic!("olive_all kind: {other:?}"),
        }
        let json = targets_to_json(&t);
        assert!(json.contains("\"bounds_db\":2.5"));
        assert!(json.contains("\"kind\":\"tilt\",\"db_per_oct\":-1"));
    }
}
