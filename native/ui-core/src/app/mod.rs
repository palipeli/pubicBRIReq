//! The application behind the page: state, audio engine, live input, generation,
//! blind test and storage.
//!
//! What index.html, the islands, the console and the tests need by name is
//! published on `window` in each module's `init`.

pub(crate) mod ash_data;
pub(crate) mod ash_synth;
mod bridge;
mod briq;
mod brir;
mod calc;
pub(crate) mod controls;
mod cores;
mod corrections;
pub(crate) mod engine;
mod export;
mod files;
mod graph;
mod heap;
pub(crate) mod live;
mod mushra;
mod persist;
mod pipeline;
pub mod quick;
pub mod simd;
mod state;
pub mod surround;
pub mod toast;
pub(crate) mod undo;

use crate::js::*;

pub use briq::add_worklet;
pub use state::grid;

/// Before the islands: they read the state and call these functions.
pub fn init() {
    state::init();
    engine::init_state();
    live::init_state();
    ash_data::init_state();
    quick::hold();
    bridge::init();
    toast::init();
    cores::init();
    persist::init();
    calc::init();
    export::init();
    files::init();
    pipeline::init();
    corrections::init();
    brir::init();
    briq::init();
    engine::init();
    graph::init();
    controls::init();
    live::init();
    ash_data::init();
    ash_synth::init();
    mushra::init();
    surround::init();
    undo::init();
}

/// After the islands.
pub fn begin() {
    files::refresh_all();
    live::begin();
    spawn(undo::restore());
}
