//! Catalog CSV files of ASH-Toolset (`fetchAshCatalog`, js/ash-toolset.js):
//! the wanted columns as JSON. A scan of the bytes; in JS, building every field
//! character by character left 19 MB of garbage at each start.

use serde_json::{Map, Value};

/// The rows, without those that are all empty.
fn rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = vec![];
    let (mut row, mut field): (Vec<String>, String) = (vec![], String::new());
    let mut quoted = false;
    let mut end_row = |row: &mut Vec<String>, field: &mut String| {
        row.push(std::mem::take(field));
        let row = std::mem::take(row);
        if row.iter().any(|f| !f.is_empty()) {
            rows.push(row);
        }
    };
    let mut rest = text.strip_prefix('\u{feff}').unwrap_or(text);
    loop {
        // Everything up to the next character that means something.
        let stop = rest.find(|c| c == '"' || !quoted && matches!(c, ',' | '\r' | '\n')).unwrap_or(rest.len());
        field.push_str(&rest[..stop]);
        let Some(&at) = rest.as_bytes().get(stop) else { break };
        rest = &rest[stop + 1..];
        match at {
            b'"' if quoted && rest.starts_with('"') => {
                field.push('"');
                rest = &rest[1..];
            }
            b'"' => quoted = !quoted,
            b',' => row.push(std::mem::take(&mut field)),
            _ => {
                if at == b'\r' {
                    rest = rest.strip_prefix('\n').unwrap_or(rest);
                }
                end_row(&mut row, &mut field);
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        end_row(&mut row, &mut field);
    }
    rows
}

/// `[{column: value}]` with the `wanted` columns (comma-separated) the file has.
pub fn csv_json(text: &str, wanted: &str) -> String {
    let mut rows = rows(text).into_iter();
    let header = rows.next().unwrap_or_default();
    let columns: Vec<(usize, &str)> =
        header.iter().enumerate().map(|(i, h)| (i, h.trim())).filter(|(_, h)| wanted.split(',').any(|w| w == *h)).collect();
    let objects = rows.map(|row| {
        let value = |i: usize| Value::from(row.get(i).map_or("", |v| v.trim()));
        Value::Object(columns.iter().map(|&(i, h)| (h.to_string(), value(i))).collect::<Map<_, _>>())
    });
    Value::Array(objects.collect()).to_string()
}

/// The JSON is made once and kept between the two calls of `appCallText` (size,
/// then text).
#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn csv_rows_json(text_ptr: usize, text_len: i32, wanted_ptr: usize, wanted_len: i32, out_ptr: usize, out_cap: i32) -> i32 {
    static mut LAST: String = String::new();
    // SAFETY: WASM without threads.
    let last = unsafe { &mut *core::ptr::addr_of_mut!(LAST) };
    if out_cap == 0 {
        let bytes = |ptr: usize, len: i32| unsafe { core::slice::from_raw_parts(ptr as *const u8, super::n32(len)) };
        let text = String::from_utf8_lossy(bytes(text_ptr, text_len));
        *last = csv_json(&text, &String::from_utf8_lossy(bytes(wanted_ptr, wanted_len)));
        return last.len() as i32;
    }
    super::write_text_out(&std::mem::take(last), out_ptr, out_cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_line_ends_and_missing_cells() {
        let text = "\u{feff} id ,name,x\r\n1,\"a, \"\"b\"\"\n c\",9\r\n,,\n2, é \r3,\"open";
        assert_eq!(
            csv_json(text, "id,name"),
            r#"[{"id":"1","name":"a, \"b\"\n c"},{"id":"2","name":"é"},{"id":"3","name":"open"}]"#
        );
        assert_eq!(csv_json("", "id"), "[]");
        assert_eq!(csv_json("id\n", "id"), "[]");
    }
}
