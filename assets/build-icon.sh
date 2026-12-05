#!/bin/bash
# Rebuilds assets/Shift.iconset and assets/Shift.icns from assets/icon.svg.
#
# Renderer: macOS `sips` (reads SVG, keeps alpha) and `iconutil`. Both ship with macOS;
# nothing to install. Tested on macOS 26.
set -euo pipefail

cd "$(dirname "$0")/.."

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
MASTER="$WORK/icon_1024.png"

sips -s format png assets/icon.svg --out "$MASTER" > /dev/null

rm -rf assets/Shift.iconset
mkdir assets/Shift.iconset
render() { # <pixels> <file name>
  sips -z "$1" "$1" "$MASTER" --out "assets/Shift.iconset/$2" > /dev/null
}
for size in 16 32 128 256 512; do
  render "$size" "icon_${size}x${size}.png"
  render "$((size * 2))" "icon_${size}x${size}@2x.png"
done

iconutil -c icns assets/Shift.iconset -o assets/Shift.icns
echo "built assets/Shift.icns"
