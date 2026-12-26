#!/bin/sh
# Renders extension/icon.svg to the four PNG sizes the manifest names.
# Usage: tools/render-icons.sh "/path/to/Google Chrome for Testing"
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
chrome=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
for size in 16 32 48 128; do
  cat > "$work/page$size.html" <<HTML
<!doctype html><body style="margin:0;background:transparent"><img src="file://$root/extension/icon.svg" width="$size" height="$size" style="display:block">
HTML
  "$chrome" --headless=new --user-data-dir="$work/chrome" --no-first-run --hide-scrollbars \
    --default-background-color=00000000 --window-size=512,512 --force-device-scale-factor=1 \
    --virtual-time-budget=2000 --screenshot="$work/shot$size.png" "file://$work/page$size.html" 2>/dev/null
  magick "$work/shot$size.png" -crop "${size}x${size}+0+0" +repage -strip \
    "PNG32:$root/extension/icons/icon$size.png"
done
