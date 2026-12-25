#!/bin/sh
# Build the ASH synthesis WASM cores (ABI 2) into vendor/ash-core/.
# Requires rustup with the wasm32-unknown-unknown target (see rust-toolchain.toml).
# Variants:
#   ash-core-simd.wasm  simd128 (only variant shipped; JS probe hard-requires it)
set -eu
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "cargo not found - install rustup first" >&2; exit 1; }
OUT="../../vendor/ash-core"
mkdir -p "$OUT"

# Post-process with Binaryen when available (smaller/faster; gated by the
# tests/ash-core.mjs + ash-wasm.py suites). Scalar must NOT gain simd128.
opt_wasm() {
  # $1 = file, $2 = extra wasm-opt flags ("" for scalar)
  if command -v wasm-opt >/dev/null 2>&1; then
    wasm-opt -O3 $2 -o "$1.tmp" "$1" && mv "$1.tmp" "$1"
  fi
}

rm -f "$OUT/ash-core.wasm"
RUSTFLAGS="-C target-feature=+simd128" \
  cargo build --release --target wasm32-unknown-unknown --features wasm_simd
cp ../target/wasm32-unknown-unknown/release/ash_core.wasm "$OUT/ash-core-simd.wasm"
opt_wasm "$OUT/ash-core-simd.wasm" "--enable-simd --enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext"

{
  echo "ash-core WASM core (ASH BRIR synthesis, spectra, LUFS, spectrum shaping, parametric EQ, analyzer smoothing; ABI 2)"
  echo "source: native/ash-core/ (Rust, wasm32-unknown-unknown)"
  echo "variants: ash-core-simd.wasm (+simd128, only shipped variant)"
  echo "rustc: $(rustc --version)"
  echo "built: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/VERSION.txt"
( cd "$OUT" && shasum -a 256 ash-core-simd.wasm > SHA256SUMS.txt )
echo "built: $OUT/ash-core-simd.wasm"
ls -l "$OUT"
