#!/bin/sh
# Build the app-logic WASM core (ABI 1) into vendor/app-core/.
# Requires rustup with the wasm32-unknown-unknown target (see rust-toolchain.toml).
# Single scalar variant: no DSP kernels, SIMD would only grow the binary.
# The page links the crate directly; this binary is for the oracle tests.
# Regenerate rkyv assets first when seeds change:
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

{
  echo "app-core WASM core (undo hash, live-routing decisions, MUSHRA bias math, share-link base64url, rkyv data assets; ABI 1)"
  echo "source: native/app-core/ (Rust, wasm32-unknown-unknown)"
  echo "variants: app-core.wasm (scalar, raw extern C)"
  echo "rustc: $(rustc --version)"
  echo "built: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/VERSION.txt"
( cd "$OUT" && shasum -a 256 app-core.wasm > SHA256SUMS.txt )
echo "built: $OUT/app-core.wasm"
ls -l "$OUT"
