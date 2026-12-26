//! Live input recorder. `encode` turns blocks of planar f32 audio into a file
//! as they arrive; `web` runs it in a worker that writes to the origin's
//! private file system. The page starts that worker when a recording starts
//! and terminates it when the file is complete, so nothing stays in memory
//! between recordings.

pub mod encode;
#[cfg(target_arch = "wasm32")]
mod web;
