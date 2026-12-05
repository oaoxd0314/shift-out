#!/bin/bash
# Render the Homebrew formula and cask for one release.
# Usage: render.sh <version> <cli-tarball-sha256> <dmg-sha256> <out-dir>
# Writes <out-dir>/Formula/shift-out.rb and <out-dir>/Casks/shift-out.rb,
# the layout of the oaoxd0314/homebrew-tap repository.
set -euo pipefail

if [ $# -ne 4 ]; then
  echo "usage: $0 <version> <cli-tarball-sha256> <dmg-sha256> <out-dir>" >&2
  exit 2
fi
version=$1 cli_sha=$2 dmg_sha=$3 out=$4

[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+([-+.][0-9A-Za-z.-]+)?$ ]] || { echo "bad version: $version" >&2; exit 1; }
for sha in "$cli_sha" "$dmg_sha"; do
  [[ $sha =~ ^[0-9a-f]{64}$ ]] || { echo "bad sha256: $sha" >&2; exit 1; }
done

here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$out/Formula" "$out/Casks"
sed -e "s/@VERSION@/$version/g" -e "s/@CLI_SHA256@/$cli_sha/g" \
  "$here/shift-out.formula.rb.in" > "$out/Formula/shift-out.rb"
sed -e "s/@VERSION@/$version/g" -e "s/@DMG_SHA256@/$dmg_sha/g" \
  "$here/shift-out.cask.rb.in" > "$out/Casks/shift-out.rb"

if grep -n '@[A-Z0-9_]*@' "$out/Formula/shift-out.rb" "$out/Casks/shift-out.rb"; then
  echo "unreplaced placeholder" >&2
  exit 1
fi
