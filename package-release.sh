#!/bin/sh
set -eu

SRC_ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
DIST_DIR="$SRC_ROOT/dist"
OUT_ZIP="$DIST_DIR/computer-use-plugin.zip"
STAGE_DIR=$(mktemp -d)
trap 'rm -rf "$STAGE_DIR"' EXIT

mkdir -p "$DIST_DIR" "$STAGE_DIR/assets"

for file in \
  plugin.json \
  mcp_config.json \
  README.md \
  README_EN.md \
  LICENSE \
  install.sh \
  uninstall.sh \
  install.ps1 \
  uninstall.ps1 \
  install-macos.command \
  install-windows.bat
do
  cp "$SRC_ROOT/$file" "$STAGE_DIR/$file"
done

cp "$SRC_ROOT/assets/logo.png" "$STAGE_DIR/assets/logo.png"
if [ -f "$SRC_ROOT/assets/banner.png" ]; then
  cp "$SRC_ROOT/assets/banner.png" "$STAGE_DIR/assets/banner.png"
fi

for subdir in agents docs scripts skills; do
  if [ -d "$SRC_ROOT/$subdir" ]; then
    cp -R "$SRC_ROOT/$subdir" "$STAGE_DIR/$subdir"
  fi
done

if [ -d "$SRC_ROOT/bin" ]; then
  cp -R "$SRC_ROOT/bin" "$STAGE_DIR/bin"
fi

find "$STAGE_DIR" -name ".DS_Store" -delete 2>/dev/null || true
find "$STAGE_DIR" -name "*.log" -delete 2>/dev/null || true

chmod +x \
  "$STAGE_DIR/install.sh" \
  "$STAGE_DIR/uninstall.sh" \
  "$STAGE_DIR/install-macos.command" \
  "$STAGE_DIR/scripts/run-mcp.sh" \
  "$STAGE_DIR/scripts/run-cli.sh"

for bin_file in "$STAGE_DIR/bin/darwin-arm64/computer-use" "$STAGE_DIR/bin/darwin-x64/computer-use" "$STAGE_DIR/bin/computer-use"; do
  if [ -f "$bin_file" ]; then
    chmod +x "$bin_file"
  fi
done

rm -f "$OUT_ZIP"
(cd "$STAGE_DIR" && zip -rq "$OUT_ZIP" .)
printf '%s\n' "Created clean zero-dependency archive: $OUT_ZIP"
