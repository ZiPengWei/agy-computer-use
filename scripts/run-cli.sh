#!/bin/sh
set -eu

PLUGIN_ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
SAVED_PY=""
if [ -f "$PLUGIN_ROOT/.python-bin" ]; then
  SAVED_PY=$(head -n 1 "$PLUGIN_ROOT/.python-bin" | tr -d '\r\n')
fi

find_python() {
  for candidate in \
    "${COMPUTER_USE_PYTHON:-}" \
    "${MACOS_CUA_PYTHON:-}" \
    "$SAVED_PY" \
    "$PLUGIN_ROOT/.venv/bin/python" \
    "$(command -v python3 2>/dev/null || true)" \
    "$HOME/.pyenv/shims/python3" \
    "$HOME/miniconda3/bin/python3" \
    "$HOME/anaconda3/bin/python3" \
    "/opt/homebrew/bin/python3" \
    "/usr/local/bin/python3" \
    "/usr/bin/python3"
  do
    if [ -n "$candidate" ] && [ -x "$candidate" ]; then
      if "$candidate" -c "import Quartz, AppKit, PIL" >/dev/null 2>&1; then
        printf '%s\n' "$candidate"
        return 0
      fi
    fi
  done
  return 1
}

PY_BIN=$(find_python || true)
if [ -z "$PY_BIN" ]; then
  printf '%s\n' "Error: No python3 found with Quartz, AppKit, and Pillow. Re-run install.sh or set COMPUTER_USE_PYTHON." >&2
  exit 1
fi

cd "$PLUGIN_ROOT"
export PYTHONPATH="${PLUGIN_ROOT}${PYTHONPATH:+:$PYTHONPATH}"
exec "$PY_BIN" -m computer_use.cli "$@"
