#!/bin/sh
# Build the ASH generation host into vendor/ash-host/. It is a classic
# (no-modules) wasm-bindgen artifact exposing the global `ashHost`, loaded by
# index.html and by the workers (js/ash-worker.js).
# Requires the wasm-bindgen CLI matching the pinned crate (0.2.131).
set -eu
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "cargo not found - install rustup first" >&2; exit 1; }
command -v wasm-bindgen >/dev/null || { echo "wasm-bindgen CLI not found (0.2.131 required)" >&2; exit 1; }
OUT="../../vendor/ash-host"
mkdir -p "$OUT"

cargo build --release --target wasm32-unknown-unknown
wasm-bindgen --target no-modules --no-modules-global ashHost --no-typescript \
  --out-dir "$OUT" --out-name ash_host ../target/wasm32-unknown-unknown/release/ash_host.wasm
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -Os --enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext \
    --enable-reference-types --enable-multivalue -o "$OUT/ash_host_bg.wasm.tmp" "$OUT/ash_host_bg.wasm"
  mv "$OUT/ash_host_bg.wasm.tmp" "$OUT/ash_host_bg.wasm"
fi

{
  echo "ash-host: ASH BRIR generation orchestration, worker pool and shared-memory jobs (wasm-bindgen, global ashHost)"
  echo "source: native/ash-host/ (Rust, wasm32-unknown-unknown)"
  echo "rustc: $(rustc --version)"
  echo "built: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/VERSION.txt"
( cd "$OUT" && shasum -a 256 ash_host_bg.wasm ash_host.js > SHA256SUMS.txt )
echo "built: $OUT"
ls -l "$OUT"
