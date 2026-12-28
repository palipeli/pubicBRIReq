#!/bin/sh
# Build the Spatial worker into vendor/spatial/ (classic no-modules wasm-bindgen
# artifact, global `spatial`). Only js/worker.js loads it, and only while a
# track plays or files are imported. Requires the wasm-bindgen CLI matching the
# pinned crate (0.2.131).
set -eu
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "cargo not found - install rustup first" >&2; exit 1; }
command -v wasm-bindgen >/dev/null || { echo "wasm-bindgen CLI not found (0.2.131 required)" >&2; exit 1; }
OUT="../../vendor/spatial"
mkdir -p "$OUT"

# A target dir of its own: other RUSTFLAGS would rebuild the shared one.
RUSTFLAGS="-C target-feature=+simd128 --remap-path-prefix=$HOME=~" cargo build --release --target wasm32-unknown-unknown --target-dir ../target/spatial
wasm-bindgen --target no-modules --no-modules-global spatial --no-typescript \
  --out-dir "$OUT" --out-name spatial ../target/spatial/wasm32-unknown-unknown/release/spatial.wasm
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -O3 --enable-simd --enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext \
    --enable-reference-types --enable-multivalue -o "$OUT/spatial_bg.wasm.tmp" "$OUT/spatial_bg.wasm"
  mv "$OUT/spatial_bg.wasm.tmp" "$OUT/spatial_bg.wasm"
fi

{
  echo "spatial: Spatial player worker, file reading and layout-width binaural fold (wasm-bindgen, global spatial)"
  echo "source: native/spatial/ (Rust, wasm32-unknown-unknown, simd128)"
  echo "rustc: $(rustc --version)"
  echo "built: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/VERSION.txt"
( cd "$OUT" && shasum -a 256 spatial_bg.wasm spatial.js > SHA256SUMS.txt )
echo "built: $OUT"
ls -l "$OUT"
