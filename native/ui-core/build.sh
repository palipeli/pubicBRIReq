#!/bin/sh
# Build the ui-core Leptos CSR app (trunk) into vendor/ui-core/.
# Requires trunk 0.22.3 (prebuilt binary in ~/.cargo/bin or cargo install
# trunk --locked) and the wasm32-unknown-unknown rustup target.
# R0 scaffold: standalone dist only; NOT wired into the served app yet.
set -eu
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
command -v trunk >/dev/null || { echo "trunk not found - install trunk 0.22.3 first (see AGENTS.md)" >&2; exit 1; }
OUT="../../vendor/ui-core"
mkdir -p "$OUT"

# simd128: the analyzer kernels of ash-core are linked in.
RUSTFLAGS="-C target-feature=+simd128" trunk build --release --config Trunk.toml
rm -f "$OUT/.trunk-lock"

{
  echo "ui-core WASM app (Leptos CSR via trunk; R0 scaffold placeholder, not wired into index.html)"
  echo "source: native/ui-core/ (Rust, wasm32-unknown-unknown, trunk)"
  echo "trunk: $(trunk --version)"
  echo "rustc: $(rustc --version)"
  echo "built: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/VERSION.txt"
( cd "$OUT" && shasum -a 256 ./*.wasm > SHA256SUMS.txt )
echo "built: $OUT"
ls -l "$OUT"
