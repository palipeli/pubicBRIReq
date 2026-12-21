#!/bin/sh
# Build the ASH synthesis WASM cores (ABI 2) into vendor/ash-core/.
# Requires rustup with the wasm32-unknown-unknown target (see rust-toolchain.toml).
# Variants:
#   ash-core.wasm       scalar baseline
#   ash-core-simd.wasm  simd128 (auto-vectorized inner loops; JS probe selects)
set -eu
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "cargo not found - install rustup first" >&2; exit 1; }
OUT="../../vendor/ash-core"
mkdir -p "$OUT"

cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/ash_core.wasm "$OUT/ash-core.wasm"

RUSTFLAGS="-C target-feature=+simd128" \
  cargo build --release --target wasm32-unknown-unknown --features wasm_simd
cp target/wasm32-unknown-unknown/release/ash_core.wasm "$OUT/ash-core-simd.wasm"

{
  echo "ash-core WASM core (ASH BRIR synthesis, spectra, LUFS, spectrum shaping, parametric EQ, analyzer smoothing; ABI 2)"
  echo "source: native/ash-core/ (Rust, wasm32-unknown-unknown)"
  echo "variants: ash-core.wasm (scalar), ash-core-simd.wasm (+simd128)"
  echo "rustc: $(rustc --version)"
  echo "built: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/VERSION.txt"
( cd "$OUT" && shasum -a 256 ash-core.wasm ash-core-simd.wasm > SHA256SUMS.txt )
echo "built: $OUT/ash-core.wasm + $OUT/ash-core-simd.wasm"
ls -l "$OUT"
