//! Calls into another WASM core (ash-core, briq, briq-surround): scratch space on
//! its heap, given back when the value is dropped.

use std::cell::RefCell;

use js_sys::{Float32Array, Float64Array, Uint8Array};
use wasm_bindgen::JsValue;

use crate::{args, js::*};

pub struct Heap {
    pub ex: J,
    held: RefCell<Vec<(u32, u32)>>,
}

macro_rules! typed {
    ($put:ident, $view:ident, $read:ident, $t:ty, $size:expr) => {
        /// A view of the memory; valid until the next allocation.
        pub fn $view(&self, ptr: u32, len: usize) -> $t {
            <$t>::new_with_byte_offset_and_length(&self.memory(), ptr, len as u32)
        }
        pub fn $put(&self, src: &$t) -> u32 {
            let ptr = self.alloc(src.length() as usize * $size);
            self.$view(ptr, src.length() as usize).set(src, 0);
            ptr
        }
        /// A copy (never shared memory).
        pub fn $read(&self, ptr: u32, len: usize) -> $t {
            self.$view(ptr, len).slice(0, len as u32)
        }
    };
}

impl Heap {
    pub fn new(ex: J) -> Heap {
        Heap { ex, held: RefCell::default() }
    }

    fn memory(&self) -> JsValue {
        self.ex.get("memory").get("buffer").0
    }

    pub fn alloc(&self, bytes: usize) -> u32 {
        let bytes = bytes.max(16) as u32;
        let ptr = self.ex.call("alloc_bytes", args![bytes]).num() as u32;
        self.held.borrow_mut().push((ptr, bytes));
        ptr
    }

    /// Give back the allocation at `ptr` now.
    pub fn free(&self, ptr: u32) {
        let mut held = self.held.borrow_mut();
        if let Some(i) = held.iter().position(|h| h.0 == ptr) {
            let (ptr, bytes) = held.swap_remove(i);
            self.ex.call("free_bytes", args![ptr, bytes]);
        }
    }

    typed!(put_f32, f32_view, read_f32, Float32Array, 4);
    typed!(put_f64, f64_view, read_f64, Float64Array, 8);
    typed!(put_u8, u8_view, read_u8, Uint8Array, 1);

    pub fn put(&self, v: &[f64]) -> u32 {
        self.put_f64(&Float64Array::from(v))
    }

    pub fn run(&self, name: &str, args: &[JsValue]) -> R<f64> {
        self.ex.try_call(name, args).map(|v| match v.0.as_bool() {
            Some(b) => b as u8 as f64,
            None => v.num(),
        })
    }
}

impl Drop for Heap {
    fn drop(&mut self) {
        for (ptr, bytes) in self.held.take() {
            self.ex.call("free_bytes", args![ptr, bytes]);
        }
    }
}
