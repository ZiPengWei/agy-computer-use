#!/bin/sh
set -eu

SRC_ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
TARGET_DIR="${ANTIGRAVITY_PLUGIN_DIR:-$HOME/.gemini/config/plugins/computer-use}"
OLD_PLUGIN_DIR="$HOME/.gemini/config/plugins/macos-computer-use"
OLD_SKILL_DIR="$HOME/.gemini/config/skills/macos-computer-use"
OLD_SKILL_DIR_2="$HOME/.gemini/config/skills/computer-use"
RELEASE_BASE="${COMPUTER_USE_RELEASE_BASE:-https://github.com/ZiPengWei/agy-computer-use/releases/latest/download}"

ARCH=$(uname -m)
case "$ARCH" in
  arm64|aarch64) PLAT="darwin-arm64" ;;
  x86_64|amd64)  PLAT="darwin-x64" ;;
  *)
    printf '%s\n' "Error: Unsupported macOS architecture: $ARCH" >&2
    exit 1
    ;;
esac

# Gracefully stop any running HUD daemon, legacy v1.x Python MCP/service daemons,
# and older native MCP child processes so the host client respawns the fresh binary.
if [ -x "$TARGET_DIR/scripts/run-cli.sh" ]; then
  "$TARGET_DIR/scripts/run-cli.sh" stop-hud >/dev/null 2>&1 || true
fi
if command -v pkill >/dev/null 2>&1; then
  pkill -TERM -f "computer_use\\.mcp_server" 2>/dev/null || true
  pkill -TERM -f "computer_use\\.desktop_service" 2>/dev/null || true
  pkill -TERM -f "$TARGET_DIR/bin/.*/computer-use mcp" 2>/dev/null || true
  pkill -TERM -f "$TARGET_DIR/bin/.*/computer-use hud" 2>/dev/null || true
fi

mkdir -p "$TARGET_DIR" "$TARGET_DIR/assets" "$TARGET_DIR/bin/$PLAT"

# Remove legacy Python v1.x artifacts cleanly
for old_item in .venv .python-bin computer_use requirements-macos.txt requirements-windows.txt verify_desktop.py; do
  if [ -e "$TARGET_DIR/$old_item" ]; then
    rm -rf "$TARGET_DIR/$old_item"
  fi
done

cp "$SRC_ROOT/plugin.json" "$TARGET_DIR/plugin.json"
cp "$SRC_ROOT/README.md" "$TARGET_DIR/README.md"
cp "$SRC_ROOT/README_EN.md" "$TARGET_DIR/README_EN.md"
cp "$SRC_ROOT/LICENSE" "$TARGET_DIR/LICENSE"
cp "$SRC_ROOT/assets/logo.png" "$TARGET_DIR/assets/logo.png"
if [ -f "$SRC_ROOT/assets/banner.png" ]; then
  cp "$SRC_ROOT/assets/banner.png" "$TARGET_DIR/assets/banner.png"
fi

for subdir in agents docs scripts skills; do
  if [ -d "$SRC_ROOT/$subdir" ]; then
    rm -rf "$TARGET_DIR/$subdir"
    cp -R "$SRC_ROOT/$subdir" "$TARGET_DIR/$subdir"
  fi
done

chmod +x "$TARGET_DIR/scripts/run-mcp.sh" "$TARGET_DIR/scripts/run-cli.sh"

TARGET_BIN="$TARGET_DIR/bin/$PLAT/computer-use"

# 3-tier zero-environment binary resolution:
# 1. Precompiled binary bundled in local release archive / repo bin/
# 2. Download official precompiled binary from GitHub Releases
# 3. Fallback to local Rust source build if cargo is installed
if [ -f "$SRC_ROOT/bin/$PLAT/computer-use" ]; then
  cp "$SRC_ROOT/bin/$PLAT/computer-use" "$TARGET_BIN"
  printf '%s\n' "Installed bundled native binary ($PLAT)."
elif [ -f "$SRC_ROOT/bin/computer-use" ]; then
  cp "$SRC_ROOT/bin/computer-use" "$TARGET_BIN"
  printf '%s\n' "Installed bundled native binary."
else
  DL_URL="$RELEASE_BASE/computer-use-$PLAT"
  printf '%s\n' "Downloading precompiled native binary ($PLAT) from $DL_URL ..."
  if command -v curl >/dev/null 2>&1 && curl -fsSL "$DL_URL" -o "$TARGET_BIN"; then
    printf '%s\n' "Downloaded precompiled binary ($PLAT)."
  elif [ -f "$SRC_ROOT/Cargo.toml" ] && command -v cargo >/dev/null 2>&1; then
    printf '%s\n' "Download unavailable; building native Rust binary from source..."
    (cd "$SRC_ROOT" && cargo build --release)
    cp "$SRC_ROOT/target/release/computer-use" "$TARGET_BIN"
    printf '%s\n' "Built and installed native binary from source."
  else
    rm -f "$TARGET_BIN"
    printf '%s\n' "Error: Could not find or download precompiled binary for $PLAT (and cargo is not installed)." >&2
    printf '%s\n' "Please download computer-use-plugin.zip from https://github.com/ZiPengWei/agy-computer-use/releases/latest and re-run ./install.sh." >&2
    exit 1
  fi
fi

chmod +x "$TARGET_BIN"

# Clear macOS quarantine attribute & apply local ad-hoc code signature (use /usr/bin explicitly to avoid PATH shadowing)
if [ -x /usr/bin/xattr ]; then
  /usr/bin/xattr -cr "$TARGET_DIR/bin" 2>/dev/null || true
fi
if [ -x /usr/bin/codesign ]; then
  /usr/bin/codesign --force --sign - "$TARGET_BIN" >/dev/null 2>&1 || true
fi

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

# Auto-trigger live MCP server reload in Antigravity if running inside an Antigravity session
if [ -n "${ANTIGRAVITY_CSRF_TOKEN:-}" ] && command -v curl >/dev/null 2>&1; then
  curl -sf --max-time 3 -X POST \
    -H "Content-Type: application/json" \
    -H "x-codeium-csrf-token: ${ANTIGRAVITY_CSRF_TOKEN}" \
    -d '{"serverName": "computer-use_computer-use"}' \
    "http://${ANTIGRAVITY_LS_ADDRESS:-localhost:5387}/exa.language_server_pb.LanguageServerService/RefreshMcpServers" \
    >/dev/null 2>&1 && printf '%s\n' "Refreshed live Antigravity MCP server (computer-use_computer-use)." || true
fi

printf '%s\n' "Installed Antigravity plugin (Pure Rust v2.7.0, zero Python required) to: $TARGET_DIR"
printf '%s\n' "Native binary: $TARGET_BIN"
