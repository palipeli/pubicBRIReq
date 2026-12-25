//! Seed compiler: `seeds/*.json` (exported from the JS sources by
//! `tests/r1-export-seeds.mjs`) -> `assets/*.rkyv` embedded by `src/assets.rs`.
//!
//! Run: `cargo run -p app-core --features gen-assets --bin gen-assets`
//! (paths resolve against CARGO_MANIFEST_DIR; relative overrides may be
//! passed as argv[1] = seeds dir, argv[2] = assets dir.)

use app_core::assets::{Catalog, Dataset, Space, SpeakerTarget, TargetKind, TargetsFile};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeedSpace {
    id: String,
    code: String,
    name: String,
    category: String,
    col1: String,
    col2: String,
    rt60: f64,
    f_crossover: f64,
    path: Option<String>,
    order_crossover: f64,
    fade_start: f64,
    low_rt60: bool,
}

#[derive(Deserialize)]
struct SeedDataset {
    id: String,
    name: String,
    items: Vec<(String, String, String, String, String, f64)>,
}

#[derive(Deserialize)]
struct SeedCatalog {
    spaces: Vec<SeedSpace>,
    dummy: Vec<SeedDataset>,
    human: Vec<SeedDataset>,
}

#[derive(Deserialize)]
struct SeedTarget {
    id: String,
    label: String,
    kind: String,
    #[serde(default)]
    db_per_oct: Option<f64>,
    #[serde(default)]
    points: Option<Vec<(f64, f64)>>,
}

#[derive(Deserialize)]
struct SeedTargets {
    bounds_db: f64,
    default_15_band_freqs: Vec<f64>,
    unity_baseline: Vec<(f64, f64)>,
    targets: Vec<SeedTarget>,
}

fn read_seed<T: for<'de> Deserialize<'de>>(path: &PathBuf, what: &str) -> T {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("read {what} seed {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {what} seed {}: {e}", path.display()))
}

macro_rules! write_archive {
    ($value:expr, $path:expr, $what:expr) => {{
        let bytes = rkyv::to_bytes::<rkyv::rancor::Error>($value)
            .unwrap_or_else(|e| panic!("serialize {}: {e:?}", $what));
        std::fs::write($path, &bytes[..])
            .unwrap_or_else(|e| panic!("write {} {}: {e}", $what, $path.display()));
        println!("{}: {} bytes -> {}", $what, bytes.len(), $path.display());
    }};
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut args = std::env::args().skip(1);
    let seeds = args.next().map(PathBuf::from).unwrap_or_else(|| root.join("seeds"));
    let assets = args.next().map(PathBuf::from).unwrap_or_else(|| root.join("assets"));
    std::fs::create_dir_all(&assets).expect("create assets dir");

    let seed: SeedCatalog = read_seed(&seeds.join("catalog.json"), "catalog");
    let catalog = Catalog {
        spaces: seed
            .spaces
            .into_iter()
            .map(|s| Space {
                id: s.id,
                code: s.code,
                name: s.name,
                category: s.category,
                col1: s.col1,
                col2: s.col2,
                rt60: s.rt60,
                f_crossover: s.f_crossover,
                path: s.path,
                order_crossover: s.order_crossover,
                fade_start: s.fade_start,
                low_rt60: s.low_rt60,
            })
            .collect(),
        dummy: seed.dummy.into_iter().map(|d| Dataset { id: d.id, name: d.name, items: d.items }).collect(),
        human: seed.human.into_iter().map(|d| Dataset { id: d.id, name: d.name, items: d.items }).collect(),
    };
    write_archive!(&catalog, &assets.join("catalog.rkyv"), "catalog");

    let seed: SeedTargets = read_seed(&seeds.join("targets.json"), "targets");
    let targets = TargetsFile {
        bounds_db: seed.bounds_db,
        default_15_band_freqs: seed.default_15_band_freqs,
        unity_baseline: seed.unity_baseline,
        targets: seed
            .targets
            .into_iter()
            .map(|t| {
                let kind = match t.kind.as_str() {
                    "flat" => TargetKind::Flat,
                    "tilt" => TargetKind::Tilt {
                        db_per_oct: t.db_per_oct.expect("tilt seed needs db_per_oct"),
                    },
                    "points" => TargetKind::Points(t.points.expect("points seed needs points")),
                    other => panic!("unknown target kind: {other}"),
                };
                SpeakerTarget { id: t.id, label: t.label, kind }
            })
            .collect(),
    };
    write_archive!(&targets, &assets.join("targets.rkyv"), "targets");
}
