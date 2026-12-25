//! Umbrella shim for the vendored WASM cores (T8 Phase 2).
//!
//! Each role feature links exactly ONE core and re-exports its flat
//! `extern "C"` surface unchanged, so every role binary keeps the export
//! names and ABI version its JS host already expects (the cores collide
//! on `abi_version`/`alloc_bytes`/`process`, so a single binary cannot
//! host two cores' surfaces at once — see WORKSPACE-PLAN.md Phase 2).
//! Cross-core shared-memory paths remain Phase 3 territory, scoped to
//! core pairs that share a host realm.

#[cfg(feature = "role-briq")]
pub use briq::*;

#[cfg(feature = "role-ash")]
pub use ash_core::*;

#[cfg(feature = "role-app")]
pub use app_core::*;

#[cfg(feature = "role-upmix")]
pub use upmix71_core::*;
