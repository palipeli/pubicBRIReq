#!/bin/sh
# Build css/tailwind.css (static replacement for the Tailwind Play CDN).
# Pinned Tailwind v3 (the CDN runtime served v3). Requires node/npx.
set -eu
cd "$(dirname "$0")/.."
npx --yes tailwindcss@3.4.17 -i css/input.css -o css/tailwind.css --minify
ls -l css/tailwind.css
