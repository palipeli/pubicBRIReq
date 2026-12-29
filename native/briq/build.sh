#!/bin/sh
# Build the briq DSP cores (ABI 1) into vendor/briq/.
# Requires rustup with the wasm32-unknown-unknown target (see rust-toolchain.toml).
# Variants:
#   briq-simd.wasm  simd128 (only variant shipped; its own FFTs and filter kernels)
set -eu
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "cargo not found - install rustup first" >&2; exit 1; }
OUT="../../vendor/briq"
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
rm -f "$OUT/briq.wasm"
RUSTFLAGS="-C target-feature=+simd128 $STACK" \
  cargo build --release --target wasm32-unknown-unknown --features wasm_simd
cp ../target/wasm32-unknown-unknown/release/briq.wasm "$OUT/briq-simd.wasm"
opt_wasm "$OUT/briq-simd.wasm" "--enable-simd --enable-relaxed-simd --enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext"

{
  echo "briq WASM DSP core (BRIR convolution, PEQ, tilt, crossfeed, blend, balance, volume, matrix, delays, limiter)"
  echo "source: native/briq/ (Rust, wasm32-unknown-unknown)"
  echo "variants: briq-simd.wasm (+simd128, only shipped variant)"
  echo "rustc: $(rustc --version)"
  echo "built: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/VERSION.txt"
( cd "$OUT" && shasum -a 256 briq-simd.wasm > SHA256SUMS.txt )
echo "built: $OUT/briq-simd.wasm"
ls -l "$OUT"
