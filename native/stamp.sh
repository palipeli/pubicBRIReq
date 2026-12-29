#!/bin/sh
# Write the version and the last commit into index.html, shown on hovering the logo.
# A commit cannot contain its own hash: commit the release first, run this, then commit
# index.html alone and tag that.
# Usage: sh native/stamp.sh 2.7.1
set -eu
cd "$(dirname "$0")/.."
[ -n "${1:-}" ] || { echo "usage: sh native/stamp.sh VERSION" >&2; exit 1; }
git diff --quiet HEAD -- index.html js css vendor sw.js || { echo "commit the build first" >&2; exit 1; }
build="$(git log -1 --format='Build %h, %cs' --abbrev=7)"
sed -i.bak "s|class=\"rail-logo\" data-name=\"[^\"]*\" data-desc=\"[^\"]*\"|class=\"rail-logo\" data-name=\"MyBRIR $1\" data-desc=\"$build\"|" index.html
rm index.html.bak
grep -q "data-name=\"MyBRIR $1\" data-desc=\"$build\"" index.html
echo "MyBRIR $1 · $build"
