#!/bin/sh
# Build the upmix71 WASM cores (ABI 5, rustfft/realfft) into vendor/upmix71/.
# Requires rustup with the wasm32-unknown-unknown target (see rust-toolchain.toml).
# Variants (selected by js/upmix71.js: partition variant; both need simd128):
#   upmix71-128simd.wasm PART=128 +simd128 (low latency)
#   upmix71-512.wasm    PART=512 +simd128 (efficient: fewer partitions/MACs,
#                       +512-sample block latency drained via the core queue)
set -eu
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "cargo not found - install rustup first" >&2; exit 1; }
OUT="../../vendor/upmix71"
mkdir -p "$OUT"

# Post-process with Binaryen when available (smaller/faster; gated by the
# tests/ suites). Scalar must NOT gain simd128.
opt_wasm() {
  # $1 = file, $2 = extra wasm-opt flags ("" for scalar)
  if command -v wasm-opt >/dev/null 2>&1; then
    wasm-opt -O3 $2 -o "$1.tmp" "$1" && mv "$1.tmp" "$1"
  fi
}

STACK="-C link-arg=-zstack-size=262144"
rm -f "$OUT/upmix71.wasm"
RUSTFLAGS="-C target-feature=+simd128 $STACK" \
  cargo build --release --target wasm32-unknown-unknown --features wasm_simd
cp ../target/wasm32-unknown-unknown/release/upmix71_core.wasm "$OUT/upmix71-128simd.wasm"
opt_wasm "$OUT/upmix71-128simd.wasm" "--enable-simd --enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext"

RUSTFLAGS="--cfg upmix512 --check-cfg cfg(upmix512) -C target-feature=+simd128 $STACK" \
  cargo build --release --target wasm32-unknown-unknown --features wasm_simd
cp ../target/wasm32-unknown-unknown/release/upmix71_core.wasm "$OUT/upmix71-512.wasm"
opt_wasm "$OUT/upmix71-512.wasm" "--enable-simd --enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext"

rm -f "$OUT/upmix71-simd.wasm"
{
  echo "upmix71 WASM cores (experimental virtual-7.1 upmix + binaural fold, ABI 5)"
  echo "source: native/upmix71/ (Rust, rustfft/realfft, wasm32-unknown-unknown)"
  echo "variants: upmix71-128simd.wasm (PART=128 +simd128), upmix71-512.wasm (PART=512 +simd128)"
  echo "rustc: $(rustc --version)"
  echo "built: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/VERSION.txt"
( cd "$OUT" && shasum -a 256 upmix71-128simd.wasm upmix71-512.wasm > SHA256SUMS.txt )
echo "built: $OUT/upmix71-128simd.wasm + $OUT/upmix71-512.wasm"
ls -l "$OUT"
