#!/bin/sh
# Umbrella build (T8 Phase 2): builds each role binary from the mybrir
# shim crate (one core per binary, flat exports preserved) into the same
# vendor/ paths the per-crate build.sh scripts used. Per-role RUSTFLAGS
# and wasm-opt flags replicate the originals exactly:
#   app-core     scalar (no simd128), no relaxed-simd opt
#   ash-core     +simd128
#   briq         +simd128 +256KiB stack, relaxed-simd wasm-opt
#   upmix71      +simd128 +256KiB stack; 512 variant via --cfg upmix512
# Requires rustup with the wasm32-unknown-unknown target.
set -eu
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "cargo not found - install rustup first" >&2; exit 1; }
ROOT="../.."
WASM="cargo build --release --target wasm32-unknown-unknown"
ART="../target/wasm32-unknown-unknown/release/mybrir.wasm"

opt_wasm() {
  # $1 = file, $2 = extra wasm-opt flags
  if command -v wasm-opt >/dev/null 2>&1; then
    wasm-opt -O3 $2 -o "$1.tmp" "$1" && mv "$1.tmp" "$1"
  fi
}
version_txt() {
  # $1 = OUT dir, $2 = description, $3 = variants line, $4 = files for shasum
  {
    echo "$2"
    echo "source: native/mybrir/ umbrella shim over native/{briq,ash-core,app-core,upmix71}/ (Rust, wasm32-unknown-unknown)"
    echo "variants: $3"
    echo "rustc: $(rustc --version)"
    echo "built: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  } > "$1/VERSION.txt"
  ( cd "$1" && shasum -a 256 $4 > SHA256SUMS.txt )
}
STACK="-C link-arg=-zstack-size=262144"

# --- app-core (scalar) ---
OUT="$ROOT/vendor/app-core"; mkdir -p "$OUT"
cargo build --release --target wasm32-unknown-unknown --features role-app
cp "$ART" "$OUT/app-core.wasm"
opt_wasm "$OUT/app-core.wasm" "--enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext"
version_txt "$OUT" \
  "app-core WASM core (undo hash, live-routing decisions, MUSHRA bias math, share-link base64url; ABI 1)" \
  "app-core.wasm (scalar, role-app)" "app-core.wasm"
echo "built: $OUT/app-core.wasm"

# --- ash-core (+simd128) ---
OUT="$ROOT/vendor/ash-core"; mkdir -p "$OUT"; rm -f "$OUT/ash-core.wasm"
RUSTFLAGS="-C target-feature=+simd128" \
  cargo build --release --target wasm32-unknown-unknown --features role-ash
cp "$ART" "$OUT/ash-core-simd.wasm"
opt_wasm "$OUT/ash-core-simd.wasm" "--enable-simd --enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext"
version_txt "$OUT" \
  "ash-core WASM core (ASH BRIR synthesis, spectra, LUFS, spectrum shaping, parametric EQ, analyzer smoothing; ABI 2)" \
  "ash-core-simd.wasm (+simd128, role-ash; only shipped variant)" "ash-core-simd.wasm"
echo "built: $OUT/ash-core-simd.wasm"

# --- briq (+simd128, 256KiB stack, relaxed-simd opt) ---
OUT="$ROOT/vendor/briq"; mkdir -p "$OUT"; rm -f "$OUT/briq.wasm"
RUSTFLAGS="-C target-feature=+simd128 $STACK" \
  cargo build --release --target wasm32-unknown-unknown --features role-briq
cp "$ART" "$OUT/briq-simd.wasm"
opt_wasm "$OUT/briq-simd.wasm" "--enable-simd --enable-relaxed-simd --enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext"
version_txt "$OUT" \
  "briq WASM DSP core (BRIR convolution, PEQ, tilt, crossfeed, blend, balance, volume, matrix, delays)" \
  "briq-simd.wasm (+simd128, role-briq; only shipped variant)" "briq-simd.wasm"
echo "built: $OUT/briq-simd.wasm"

# --- upmix71 (128 + 512 variants) ---
OUT="$ROOT/vendor/upmix71"; mkdir -p "$OUT"; rm -f "$OUT/upmix71.wasm" "$OUT/upmix71-simd.wasm"
RUSTFLAGS="-C target-feature=+simd128 $STACK" \
  cargo build --release --target wasm32-unknown-unknown --features role-upmix
cp "$ART" "$OUT/upmix71-128simd.wasm"
opt_wasm "$OUT/upmix71-128simd.wasm" "--enable-simd --enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext"
RUSTFLAGS="--cfg upmix512 --check-cfg cfg(upmix512) -C target-feature=+simd128 $STACK" \
  cargo build --release --target wasm32-unknown-unknown --features role-upmix
cp "$ART" "$OUT/upmix71-512.wasm"
opt_wasm "$OUT/upmix71-512.wasm" "--enable-simd --enable-nontrapping-float-to-int --enable-bulk-memory --enable-sign-ext"
version_txt "$OUT" \
  "upmix71 WASM cores (experimental virtual-7.1 upmix + binaural fold, ABI 5)" \
  "upmix71-128simd.wasm (PART=128 +simd128, role-upmix), upmix71-512.wasm (PART=512 +simd128, role-upmix)" \
  "upmix71-128simd.wasm upmix71-512.wasm"
echo "built: $OUT/upmix71-128simd.wasm + $OUT/upmix71-512.wasm"
