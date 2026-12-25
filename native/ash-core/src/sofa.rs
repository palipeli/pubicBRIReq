//! SOFA (HDF5) dataset extraction via hdf5-pure — replaces the h5wasm CDN
//! parser (js/ash-toolset.js) so SOFA files parse inside ash-core with no
//! extra runtime. Datasets read: Data.IR (required), Data.SamplingRate,
//! SourcePosition (+ Type/Units attrs), Data.Delay (optional, metadata).
//!
//! Two-phase like the NPY decoder: `sofa_info` reports shapes/counts/attrs,
//! then `sofa_decode_f32`/`sofa_decode_f64` extract one dataset per call.
//! Each call re-opens the file from the caller's byte slice (copied into a
//! Vec for hdf5-pure ownership); metadata reads stay cheap because the
//! chunk cache is bounded (1 MiB default) and only headers are touched.

use hdf5_pure::File;

pub const SOFA_OK: i32 = 0;
pub const SOFA_ERR_PARSE: i32 = 1;
pub const SOFA_ERR_MISSING_IR: i32 = 2;
pub const SOFA_ERR_UNSUPPORTED: i32 = 3;

pub const SOFA_DS_IR: u32 = 0;
pub const SOFA_DS_POS: u32 = 1;
pub const SOFA_DS_DELAY: u32 = 2;

fn open(data: &[u8]) -> Result<File, i32> {
    File::from_bytes(data.to_vec()).map_err(|_| SOFA_ERR_PARSE)
}

/// SOFA datasets are literal root-level names with dots ("Data.IR" is one
/// dataset, not a group path); fall back to the slashed group form for
/// files written with a real Data group.
fn find_ds(file: &File, dotted: &str) -> Result<hdf5_pure::Dataset, hdf5_pure::Error> {
    match file.dataset(dotted) {
        Ok(ds) => Ok(ds),
        Err(_) => file.dataset(&dotted.replacen('.', "/", 1)),
    }
}

fn shape_of(file: &File, path: &str) -> Result<Vec<u64>, i32> {
    let ds = find_ds(file, path).map_err(|_| SOFA_ERR_UNSUPPORTED)?;
    ds.shape().map_err(|_| SOFA_ERR_UNSUPPORTED)
}

fn elems(shape: &[u64]) -> u64 {
    shape.iter().product()
}

fn attr_str(file: &File, path: &str, name: &str) -> String {
    let Ok(ds) = find_ds(file, path) else { return String::new() };
    let Ok(attrs) = ds.attrs() else { return String::new() };
    match attrs.get(name) {
        Some(v) => v.as_str().unwrap_or("").trim_end_matches('\0').trim().to_string(),
        None => String::new(),
    }
}

/// Info probe. meta f64[16] =
/// [M, R, N, sampleRate, posElems, delayElems, delayNDims,
///  delayShape0, delayShape1, delayShape2, delayShape3,
///  strsUsed, hasPos, hasDelay, 0, 0]
/// strs receives `Type` NUL `Units` NUL (truncated to capacity).
pub fn sofa_info(data: &[u8], meta: &mut [f64], strs: &mut [u8]) -> i32 {
    let file = match open(data) {
        Ok(f) => f,
        Err(e) => return e,
    };
    let ir_shape = match shape_of(&file, "Data.IR") {
        Ok(s) => s,
        Err(_) => return SOFA_ERR_MISSING_IR,
    };
    let (m, r, n) = match ir_shape.len() {
        0 => (1u64, 1u64, 0u64),
        1 => (1, 1, ir_shape[0]),
        2 => (ir_shape[0], 1, ir_shape[1]),
        _ => (ir_shape[0], ir_shape[1], ir_shape[2]),
    };
    // SamplingRate: optional in practice; default 48000 like the JS reader.
    let mut fs = 48000.0f64;
    if let Ok(ds) = find_ds(&file, "Data.SamplingRate") {
        if let Ok(v) = ds.read_f64() {
            if !v.is_empty() && v[0].is_finite() && v[0] > 0.0 {
                fs = v[0];
            }
        }
    }
    let (pos_elems, has_pos) = match shape_of(&file, "SourcePosition") {
        Ok(s) => (elems(&s), 1.0),
        Err(_) => (0, 0.0),
    };
    let (delay_elems, delay_shape, has_delay) = match shape_of(&file, "Data.Delay") {
        Ok(s) => (elems(&s), s, 1.0),
        Err(_) => (0, Vec::new(), 0.0),
    };
    let ty = attr_str(&file, "SourcePosition", "Type");
    let units = attr_str(&file, "SourcePosition", "Units");
    let mut used = 0usize;
    for part in [ty.as_bytes(), units.as_bytes()] {
        for &b in part {
            if used < strs.len() {
                strs[used] = b;
                used += 1;
            }
        }
        if used < strs.len() {
            strs[used] = 0;
            used += 1;
        }
    }
    meta[0] = m as f64;
    meta[1] = r as f64;
    meta[2] = n as f64;
    meta[3] = fs;
    meta[4] = pos_elems as f64;
    meta[5] = delay_elems as f64;
    meta[6] = delay_shape.len() as f64;
    for i in 0..4 {
        meta[7 + i] = delay_shape.get(i).copied().unwrap_or(0) as f64;
    }
    meta[11] = used as f64;
    meta[12] = has_pos;
    meta[13] = has_delay;
    SOFA_OK
}

fn dataset_path(which: u32) -> Result<&'static str, i32> {
    match which {
        SOFA_DS_IR => Ok("Data.IR"),
        SOFA_DS_POS => Ok("SourcePosition"),
        SOFA_DS_DELAY => Ok("Data.Delay"),
        _ => Err(SOFA_ERR_UNSUPPORTED),
    }
}

/// Extract one dataset as f32. Returns false on any parse/type/count error
/// (never partial-fills silently beyond the precision of the coercion).
pub fn sofa_decode_f32(data: &[u8], which: u32, out: &mut [f32]) -> bool {
    let Ok(path) = dataset_path(which) else { return false };
    let Ok(file) = open(data) else { return false };
    let Ok(ds) = find_ds(&file, path) else { return false };
    let Ok(v) = ds.read_f32() else { return false };
    if v.len() != out.len() {
        return false;
    }
    out.copy_from_slice(&v);
    true
}

/// Extract one dataset as f64 (see sofa_decode_f32).
pub fn sofa_decode_f64(data: &[u8], which: u32, out: &mut [f64]) -> bool {
    let Ok(path) = dataset_path(which) else { return false };
    let Ok(file) = open(data) else { return false };
    let Ok(ds) = find_ds(&file, path) else { return false };
    let Ok(v) = ds.read_f64() else { return false };
    if v.len() != out.len() {
        return false;
    }
    out.copy_from_slice(&v);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use hdf5_pure::{AttrValue, FileBuilder};

    #[test]
    fn fixture_roundtrip() {
        let mut b = FileBuilder::new();
        let mut data = b.create_group("Data");
        data.create_dataset("IR")
            .with_f64_data(&[0.1f64, -0.2, 0.3, -0.4, 0.5, -0.6, 0.7, -0.8, 0.9, -1.0, 0.25, -0.25, 1.5, -1.5, 2.5, -2.5])
            .with_shape(&[2u64, 2, 4]);
        data.create_dataset("SamplingRate").with_f64_data(&[44100.0f64]);
        data.create_dataset("Delay")
            .with_f64_data(&[0.0f64, 1.0, 2.0, 3.0])
            .with_shape(&[2u64, 2]);
        b.add_group(data.finish());
        // SourcePosition as a root-level dataset with attrs.
        let mut sp = b.create_dataset("SourcePosition");
        sp.with_f32_data(&[10.0f32, 20.0, 30.0, 40.0, 50.0, 60.0])
            .with_shape(&[2u64, 3]);
        sp.set_attr("Type", AttrValue::String("spherical".into()));
        sp.set_attr("Units", AttrValue::String("degree".into()));
        let bytes = b.finish().unwrap();

        let mut meta = [0.0f64; 16];
        let mut strs = [0u8; 64];
        assert_eq!(sofa_info(&bytes, &mut meta, &mut strs), SOFA_OK);
        assert_eq!(&meta[0..4], &[2.0, 2.0, 4.0, 44100.0]);
        assert_eq!(meta[4], 6.0); // pos elems
        assert_eq!(meta[5], 4.0); // delay elems
        assert_eq!(&meta[6..8], &[2.0, 2.0]);
        let used = meta[11] as usize;
        let text = std::str::from_utf8(&strs[..used]).unwrap();
        assert!(text.starts_with("spherical\0degree\0"), "attrs: {text:?}");

        let mut ir = [0.0f32; 16];
        assert!(sofa_decode_f32(&bytes, SOFA_DS_IR, &mut ir));
        assert!((ir[0] - 0.1f32).abs() < 1e-7 && (ir[15] + 2.5f32).abs() < 1e-7);

        let mut pos = [0.0f64; 6];
        assert!(sofa_decode_f64(&bytes, SOFA_DS_POS, &mut pos));
        assert_eq!(pos, [10.0, 20.0, 30.0, 40.0, 50.0, 60.0]);

        let mut delay = [0.0f64; 4];
        assert!(sofa_decode_f64(&bytes, SOFA_DS_DELAY, &mut delay));
        assert_eq!(delay, [0.0, 1.0, 2.0, 3.0]);

        // Wrong count must fail, not partial-fill.
        let mut short = [0.0f32; 3];
        assert!(!sofa_decode_f32(&bytes, SOFA_DS_IR, &mut short));
        // Garbage bytes must fail cleanly.
        assert_eq!(sofa_info(b"not hdf5 at all", &mut meta, &mut strs), SOFA_ERR_PARSE);
    }
}
