#!/bin/sh
# Build the app-logic WASM core (ABI 1) into vendor/app-core/.
# Requires rustup with the wasm32-unknown-unknown target (see rust-toolchain.toml).
# Single scalar variant: no DSP kernels, SIMD would only grow the binary.
# R1 also builds the rexie IDB artifact (vendor/app-core/idb/) from the
# same crate with --features idb + the wasm-bindgen CLI (version must
# match the pinned wasm-bindgen crate, 0.2.131); the raw extern "C"
# artifact above is unaffected (separate build, no bindgen imports).
# Regenerate rkyv assets first when seeds change:
#   node tests/r1-export-seeds.mjs
#   cargo run -p app-core --features gen-assets --bin gen-assets
set -eu
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "cargo not found - install rustup first" >&2; exit 1; }
OUT="../../vendor/app-core"
mkdir -p "$OUT"

# Post-process with Binaryen when available (smaller/faster; gated by the
# tests/app-core.mjs suite). Scalar must NOT gain simd128.
opt_wasm() {
  if command -v wasm-opt >/dev/null 2>&1; then
    wasm-opt -O3 $2 -o "$1.tmp" "$1" && mv "$1.tmp" "$1"
  fi
}

cargo build --release --target wasm32-unknown-unknown
cp ../target/wasm32-unknown-unknown/release/app_core.wasm "$OUT/app-core.wasm"
opt_wasm "$OUT/app-core.wasm" "--enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext"

# --- rexie IDB artifact (wasm-bindgen glue; feature idb) ---
command -v wasm-bindgen >/dev/null || { echo "wasm-bindgen CLI not found - required for the idb artifact (0.2.131, see AGENTS.md)" >&2; exit 1; }
cargo build --release --target wasm32-unknown-unknown --features idb
rm -rf "$OUT/idb"; mkdir -p "$OUT/idb"
wasm-bindgen --target web --no-typescript --out-dir "$OUT/idb" ../target/wasm32-unknown-unknown/release/app_core.wasm
opt_wasm "$OUT/idb/app_core_bg.wasm" "--enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext"

{
  echo "app-core WASM core (undo hash, live-routing decisions, MUSHRA bias math, share-link base64url, rkyv data assets; ABI 1)"
  echo "source: native/app-core/ (Rust, wasm32-unknown-unknown)"
  echo "variants: app-core.wasm (scalar, raw extern C), idb/app_core_bg.wasm (wasm-bindgen/rexie glue in idb/)"
  echo "rustc: $(rustc --version)"
  echo "built: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/VERSION.txt"
( cd "$OUT" && shasum -a 256 app-core.wasm > SHA256SUMS.txt )
( cd "$OUT/idb" && shasum -a 256 app_core_bg.wasm app_core.js > SHA256SUMS.txt )
echo "built: $OUT/app-core.wasm + $OUT/idb/"
ls -l "$OUT" "$OUT/idb"
