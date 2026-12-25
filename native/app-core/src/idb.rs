//! Rexie IndexedDB layer (R1), built ONLY into the separate wasm-bindgen
//! artifact (`vendor/app-core/idb/`, feature `idb`) — never into the raw
//! `extern "C"` app-core binary whose JS loader instantiates with no
//! imports. Wiring into the persist helpers in `js/undo-redo.js` lands
//! with the undo-redo port (R2); until then this module is proven
//! interoperable with the existing JS layer (same database, version and
//! store names) by `tests/r1-idb.mjs`.
//!
//! Schema mirrors `js/undo-redo.js`: DB `pubicBriqPersistV1` v1 with
//! out-of-line-key stores `kv`, `files`, `brirBlobs`. Values/keys pass
//! through as `JsValue` (structured-cloneable: objects, ArrayBuffers,
//! Blobs), exactly like the JS `put(val, key)` calls. A null/undefined
//! `value` deletes the key, mirroring `persistIdbPut`.

use rexie::{ObjectStore, Rexie, TransactionMode};
use wasm_bindgen::prelude::*;

const DB_NAME: &str = "pubicBriqPersistV1";
const STORE_NAMES: [&str; 3] = ["kv", "files", "brirBlobs"];

fn err_string<E: std::fmt::Debug>(e: E) -> JsValue {
    JsValue::from_str(&format!("{e:?}"))
}

async fn open() -> Result<Rexie, JsValue> {
    let mut builder = Rexie::builder(DB_NAME).version(1);
    for name in STORE_NAMES {
        builder = builder.add_object_store(ObjectStore::new(name));
    }
    builder.build().await.map_err(err_string)
}

#[wasm_bindgen]
pub async fn idb_put(store: String, key: JsValue, value: JsValue) -> Result<(), JsValue> {
    let rx = open().await?;
    let tx = rx
        .transaction(std::slice::from_ref(&store.as_str()), TransactionMode::ReadWrite)
        .map_err(err_string)?;
    let st = tx.store(&store).map_err(err_string)?;
    if value.is_null() || value.is_undefined() {
        st.delete(key).await.map_err(err_string)?;
    } else {
        st.put(&value, Some(&key)).await.map_err(err_string)?;
    }
    tx.done().await.map_err(err_string)?;
    Ok(())
}

/// Returns JsValue::NULL when the key is absent (mirrors `persistIdbGet`).
#[wasm_bindgen]
pub async fn idb_get(store: String, key: JsValue) -> Result<JsValue, JsValue> {
    let rx = open().await?;
    let tx = rx
        .transaction(std::slice::from_ref(&store.as_str()), TransactionMode::ReadOnly)
        .map_err(err_string)?;
    let st = tx.store(&store).map_err(err_string)?;
    let value = st.get(key).await.map_err(err_string)?;
    tx.done().await.map_err(err_string)?;
    Ok(value.unwrap_or(JsValue::NULL))
}

#[wasm_bindgen]
pub async fn idb_delete(store: String, key: JsValue) -> Result<(), JsValue> {
    let rx = open().await?;
    let tx = rx
        .transaction(std::slice::from_ref(&store.as_str()), TransactionMode::ReadWrite)
        .map_err(err_string)?;
    let st = tx.store(&store).map_err(err_string)?;
    st.delete(key).await.map_err(err_string)?;
    tx.done().await.map_err(err_string)?;
    Ok(())
}

#[wasm_bindgen]
pub async fn idb_clear(store: String) -> Result<(), JsValue> {
    let rx = open().await?;
    let tx = rx
        .transaction(std::slice::from_ref(&store.as_str()), TransactionMode::ReadWrite)
        .map_err(err_string)?;
    let st = tx.store(&store).map_err(err_string)?;
    st.clear().await.map_err(err_string)?;
    tx.done().await.map_err(err_string)?;
    Ok(())
}

#[wasm_bindgen]
pub async fn idb_get_all_keys(store: String) -> Result<JsValue, JsValue> {
    let rx = open().await?;
    let tx = rx
        .transaction(std::slice::from_ref(&store.as_str()), TransactionMode::ReadOnly)
        .map_err(err_string)?;
    let st = tx.store(&store).map_err(err_string)?;
    let keys = st.get_all_keys(None, None).await.map_err(err_string)?;
    tx.done().await.map_err(err_string)?;
    Ok(JsValue::from(keys))
}
