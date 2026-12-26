#!/bin/sh
# Renders the icon SVGs to the four PNG sizes the manifest names: extension/icon-16.svg and
# icon-32.svg for the small sizes, extension/icon.svg for 48 and 128.
# Needs headless Chrome for Testing and ImageMagick 7 (`magick`).
# Usage: tools/render-icons.sh "/path/to/Google Chrome for Testing"
set -eu
if [ "$#" -ne 1 ]; then
  echo "usage: $0 \"/path/to/Google Chrome for Testing\"" >&2
  exit 2
fi
chrome=$1
if [ ! -x "$chrome" ]; then
  echo "$0: not an executable program: $chrome" >&2
  exit 2
fi
command -v magick >/dev/null || { echo "$0: magick (ImageMagick 7) is not installed" >&2; exit 2; }
root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$root/extension/icons"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# A path goes into a file:// URL with its spaces and other special characters encoded.
url() { python3 -c 'import sys, urllib.parse; print("file://" + urllib.parse.quote(sys.argv[1]))' "$1"; }
# A missing drawing would render as an empty picture, so the three are checked first.
for svg in "$root/extension/icon-16.svg" "$root/extension/icon-32.svg" "$root/extension/icon.svg"; do
  test -f "$svg" || { echo "$0: no such file: $svg" >&2; exit 1; }
done
for size in 16 32 48 128; do
  case $size in 16|32) svg=$root/extension/icon-$size.svg ;; *) svg=$root/extension/icon.svg ;; esac
  cat > "$work/page$size.html" <<HTML
<!doctype html><body style="margin:0;background:transparent"><img src="$(url "$svg")" width="$size" height="$size" style="display:block">
HTML
  "$chrome" --headless=new --user-data-dir="$work/chrome" --no-first-run --hide-scrollbars \
    --default-background-color=00000000 --window-size=512,512 --force-device-scale-factor=1 \
    --virtual-time-budget=2000 --screenshot="$work/shot$size.png" "$(url "$work/page$size.html")" \
    >"$work/chrome.log" 2>&1 || { cat "$work/chrome.log" >&2; exit 1; }
  test -s "$work/shot$size.png" || { echo "$0: Chrome wrote no picture for $size" >&2; cat "$work/chrome.log" >&2; exit 1; }
  magick "$work/shot$size.png" -crop "${size}x${size}+0+0" +repage -strip \
    "PNG32:$root/extension/icons/icon$size.png"
done
