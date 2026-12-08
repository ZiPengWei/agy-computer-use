#!/bin/sh
set -eu
SCRIPT_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
cd "$SCRIPT_DIR"
sh "$SCRIPT_DIR/install.sh"
printf '\n%s\n' "安装完成！打开 Antigravity 自定义（Customizations）页面即可看到 Computer Use 插件。"
printf '%s' "按回车键关闭窗口..."
read -r _
