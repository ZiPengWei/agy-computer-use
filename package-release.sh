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
  requirements-macos.txt \
  requirements-windows.txt \
  install.sh \
  uninstall.sh \
  install.ps1 \
  uninstall.ps1 \
  install-macos.command \
  install-windows.bat \
  verify_desktop.py
do
  cp "$SRC_ROOT/$file" "$STAGE_DIR/$file"
done

cp "$SRC_ROOT/assets/logo.png" "$STAGE_DIR/assets/logo.png"

for subdir in docs scripts skills computer_use; do
  cp -R "$SRC_ROOT/$subdir" "$STAGE_DIR/$subdir"
done

find "$STAGE_DIR" -name "__pycache__" -type d -exec rm -rf {} + 2>/dev/null || true
find "$STAGE_DIR" -name "*.pyc" -delete 2>/dev/null || true
find "$STAGE_DIR" -name ".DS_Store" -delete 2>/dev/null || true

chmod +x \
  "$STAGE_DIR/install.sh" \
  "$STAGE_DIR/uninstall.sh" \
  "$STAGE_DIR/install-macos.command" \
  "$STAGE_DIR/scripts/run-mcp.sh" \
  "$STAGE_DIR/scripts/run-cli.sh"

rm -f "$OUT_ZIP"
(cd "$STAGE_DIR" && zip -rq "$OUT_ZIP" .)
printf '%s\n' "Created clean distributable archive: $OUT_ZIP"
