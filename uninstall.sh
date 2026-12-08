#!/bin/sh
set -eu

TARGET_DIR="${ANTIGRAVITY_PLUGIN_DIR:-$HOME/.gemini/config/plugins/computer-use}"

if [ "${1:-}" = "--force-files" ]; then
  if [ -d "$TARGET_DIR" ]; then
    rm -rf "$TARGET_DIR"
    printf '%s\n' "Removed plugin directory: $TARGET_DIR"
  else
    printf '%s\n' "Plugin directory not found: $TARGET_DIR"
  fi
  exit 0
fi

printf '%s\n' "提示：推荐直接在 Antigravity 自定义（Customizations）页面中停用或卸载 computer-use 插件。"
printf '%s\n' "如需手动删除本地插件目录文件，请运行: $0 --force-files"
