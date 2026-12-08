#!/bin/sh
set -eu

PLUGIN_ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
ARCH=$(uname -m)
case "$ARCH" in
  arm64|aarch64) PLAT="darwin-arm64" ;;
  x86_64|amd64)  PLAT="darwin-x64" ;;
  *)             PLAT="darwin-$ARCH" ;;
esac

BIN=""
for candidate in \
  "${COMPUTER_USE_BIN:-}" \
  "$PLUGIN_ROOT/bin/$PLAT/computer-use" \
  "$PLUGIN_ROOT/bin/computer-use" \
  "$PLUGIN_ROOT/target/release/computer-use"
do
  if [ -n "$candidate" ] && [ -x "$candidate" ]; then
    BIN="$candidate"
    break
  fi
done

if [ -z "$BIN" ]; then
  printf '%s\n' "Error: Native computer-use binary not found for $PLAT. Re-run install.sh or download computer-use-plugin.zip from GitHub Releases." >&2
  exit 1
fi

export COMPUTER_USE_ROOT="$PLUGIN_ROOT"
exec "$BIN" cli "$@"
