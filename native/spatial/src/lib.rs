//! Spatial player worker: E-AC-3 JOC file in, stereo blocks out.
//!
//! `media` finds the access units and tags of a file, reading only slices of
//! it. `player` decodes them through OpenJOC (a WASM instance of its own,
//! vendor/openjoc), folds the layout's speakers to two ears and resamples to the
//! output rate. `objects` follows the decoded object positions for the
//! visualiser. `web` runs all of it in a worker, which renders one block each
//! time the audio thread hands a finished one back: no timers, and nothing for
//! the page's main thread to do.

#[path = "../../briq-surround/src/fold.rs"]
pub mod fold;
#[path = "../../briq-surround/src/layouts.rs"]
pub mod layouts;
pub mod media;
pub mod objects;
pub mod player;
pub mod resample;
pub mod tape;
#[cfg(target_arch = "wasm32")]
mod web;
