#!/bin/sh
set -eu

SRC_ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
TARGET_DIR="${ANTIGRAVITY_PLUGIN_DIR:-$HOME/.gemini/config/plugins/computer-use}"
OLD_PLUGIN_DIR="$HOME/.gemini/config/plugins/macos-computer-use"
OLD_SKILL_DIR="$HOME/.gemini/config/skills/macos-computer-use"
OLD_SKILL_DIR_2="$HOME/.gemini/config/skills/computer-use"

mkdir -p "$TARGET_DIR" "$TARGET_DIR/assets"

cp "$SRC_ROOT/plugin.json" "$TARGET_DIR/plugin.json"
cp "$SRC_ROOT/README.md" "$TARGET_DIR/README.md"
cp "$SRC_ROOT/README_EN.md" "$TARGET_DIR/README_EN.md"
cp "$SRC_ROOT/LICENSE" "$TARGET_DIR/LICENSE"
cp "$SRC_ROOT/requirements-macos.txt" "$TARGET_DIR/requirements-macos.txt"
cp "$SRC_ROOT/requirements-windows.txt" "$TARGET_DIR/requirements-windows.txt"
cp "$SRC_ROOT/assets/logo.png" "$TARGET_DIR/assets/logo.png"

for subdir in docs scripts skills computer_use; do
  rm -rf "$TARGET_DIR/$subdir"
  cp -R "$SRC_ROOT/$subdir" "$TARGET_DIR/$subdir"
done

find "$TARGET_DIR/computer_use" -name "__pycache__" -type d -exec rm -rf {} + 2>/dev/null || true

chmod +x "$TARGET_DIR/scripts/run-mcp.sh" "$TARGET_DIR/scripts/run-cli.sh"

# Resolve a Python 3.10+ interpreter with required dependencies, or bootstrap .venv
find_ready_python() {
  for candidate in \
    "${COMPUTER_USE_PYTHON:-}" \
    "$TARGET_DIR/.venv/bin/python" \
    "$(command -v python3 2>/dev/null || true)" \
    "$HOME/.pyenv/shims/python3" \
    "$HOME/miniconda3/bin/python3" \
    "$HOME/anaconda3/bin/python3" \
    "/opt/homebrew/bin/python3" \
    "/usr/local/bin/python3" \
    "/usr/bin/python3"
  do
    if [ -n "$candidate" ] && [ -x "$candidate" ]; then
      if "$candidate" -c "import sys; assert sys.version_info >= (3, 10); import Quartz, AppKit, PIL, mcp" >/dev/null 2>&1; then
        printf '%s\n' "$candidate"
        return 0
      fi
    fi
  done
  return 1
}

find_base_python() {
  for candidate in \
    "${COMPUTER_USE_PYTHON:-}" \
    "$(command -v python3 2>/dev/null || true)" \
    "$HOME/.pyenv/shims/python3" \
    "$HOME/miniconda3/bin/python3" \
    "$HOME/anaconda3/bin/python3" \
    "/opt/homebrew/bin/python3" \
    "/usr/local/bin/python3" \
    "/usr/bin/python3"
  do
    if [ -n "$candidate" ] && [ -x "$candidate" ]; then
      if "$candidate" -c "import sys; assert sys.version_info >= (3, 10)" >/dev/null 2>&1; then
        printf '%s\n' "$candidate"
        return 0
      fi
    fi
  done
  return 1
}

READY_PY=$(find_ready_python || true)
if [ -z "$READY_PY" ]; then
  BASE_PY=$(find_base_python || true)
  if [ -z "$BASE_PY" ]; then
    printf '%s\n' "Error: Python 3.10 or later is required. Install Python 3.10+ (e.g. brew install python) and re-run ./install.sh." >&2
    exit 1
  fi
  printf '%s\n' "Creating isolated plugin virtualenv with $BASE_PY and installing dependencies..."
  "$BASE_PY" -m venv "$TARGET_DIR/.venv"
  "$TARGET_DIR/.venv/bin/python" -m pip install --upgrade pip
  "$TARGET_DIR/.venv/bin/python" -m pip install -r "$TARGET_DIR/requirements-macos.txt"
  READY_PY="$TARGET_DIR/.venv/bin/python"
fi

printf '%s\n' "$READY_PY" > "$TARGET_DIR/.python-bin"

cat > "$TARGET_DIR/mcp_config.json" <<EOF
{
  "mcpServers": {
    "computer-use": {
      "command": "$TARGET_DIR/scripts/run-mcp.sh",
      "args": []
    }
  }
}
EOF

for legacy in "$OLD_PLUGIN_DIR" "$OLD_SKILL_DIR" "$OLD_SKILL_DIR_2"; do
  if [ -d "$legacy" ]; then
    rm -rf "$legacy"
    printf '%s\n' "Removed legacy directory: $legacy"
  fi
done

printf '%s\n' "Installed Antigravity plugin to: $TARGET_DIR"
printf '%s\n' "Configured Python runtime: $READY_PY"
