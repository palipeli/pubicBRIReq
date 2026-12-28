#!/bin/sh
# Build the briq-surround WASM cores (ABI 5, rustfft/realfft) into vendor/briq-surround/.
# Requires rustup with the wasm32-unknown-unknown target (see rust-toolchain.toml).
# Variants (selected by native/ui-core/src/app/surround.rs: partition variant; both need simd128):
#   briq-surround-128simd.wasm PART=128 +simd128 (low latency)
#   briq-surround-512.wasm    PART=512 +simd128 (efficient: fewer partitions/MACs,
#                       +512-sample block latency drained via the core queue)
set -eu
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "cargo not found - install rustup first" >&2; exit 1; }
OUT="../../vendor/briq-surround"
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
rm -f "$OUT/briq-surround.wasm"
RUSTFLAGS="-C target-feature=+simd128 $STACK --remap-path-prefix=$HOME=~" \
  cargo build --release --target wasm32-unknown-unknown --features wasm_simd
cp ../target/wasm32-unknown-unknown/release/briq_surround.wasm "$OUT/briq-surround-128simd.wasm"
opt_wasm "$OUT/briq-surround-128simd.wasm" "--enable-simd --enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext"

RUSTFLAGS="--cfg upmix512 --check-cfg cfg(upmix512) -C target-feature=+simd128 $STACK --remap-path-prefix=$HOME=~" \
  cargo build --release --target wasm32-unknown-unknown --features wasm_simd
cp ../target/wasm32-unknown-unknown/release/briq_surround.wasm "$OUT/briq-surround-512.wasm"
opt_wasm "$OUT/briq-surround-512.wasm" "--enable-simd --enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext"

rm -f "$OUT/upmix71-simd.wasm"
{
  echo "briq-surround WASM cores (experimental virtual-7.1 upmix + binaural fold, ABI 5)"
  echo "source: native/briq-surround/ (Rust, rustfft/realfft, wasm32-unknown-unknown)"
  echo "variants: briq-surround-128simd.wasm (PART=128 +simd128), briq-surround-512.wasm (PART=512 +simd128)"
  echo "rustc: $(rustc --version)"
  echo "built: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/VERSION.txt"
( cd "$OUT" && shasum -a 256 briq-surround-128simd.wasm briq-surround-512.wasm > SHA256SUMS.txt )
echo "built: $OUT/briq-surround-128simd.wasm + $OUT/briq-surround-512.wasm"
ls -l "$OUT"
