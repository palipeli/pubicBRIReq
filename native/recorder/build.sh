#!/bin/sh
# Build the live input recorder into vendor/recorder/ (classic no-modules
# wasm-bindgen artifact, global `recorder`). Only js/recorder-worker.js loads
# it, and only while recording. Requires the wasm-bindgen CLI matching the
# pinned crate (0.2.131).
set -eu
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "cargo not found - install rustup first" >&2; exit 1; }
command -v wasm-bindgen >/dev/null || { echo "wasm-bindgen CLI not found (0.2.131 required)" >&2; exit 1; }
OUT="../../vendor/recorder"
mkdir -p "$OUT"

# A target dir of its own: other RUSTFLAGS would rebuild the shared one.
RUSTFLAGS="-C target-feature=+simd128" cargo build --release --target wasm32-unknown-unknown --target-dir ../target/recorder
wasm-bindgen --target no-modules --no-modules-global recorder --no-typescript \
  --out-dir "$OUT" --out-name recorder ../target/recorder/wasm32-unknown-unknown/release/recorder.wasm
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -O3 --enable-simd --enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext \
    --enable-reference-types --enable-multivalue -o "$OUT/recorder_bg.wasm.tmp" "$OUT/recorder_bg.wasm"
  mv "$OUT/recorder_bg.wasm.tmp" "$OUT/recorder_bg.wasm"
fi

{
  echo "recorder: live input to FLAC, WAV, MP3, Opus or Vorbis (wasm-bindgen, global recorder)"
  echo "source: native/recorder/ (Rust, wasm32-unknown-unknown, simd128)"
  echo "rustc: $(rustc --version)"
  echo "built: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/VERSION.txt"
( cd "$OUT" && shasum -a 256 recorder_bg.wasm recorder.js > SHA256SUMS.txt )
echo "built: $OUT"
ls -l "$OUT"
