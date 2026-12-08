# Agent 自动安装指南

本手册面向 **Antigravity**、**Codex**、**Claude Code** 及其他具备本地命令执行能力的 AI Agent，用于零人工干预地安装与核验 **Computer Use** 插件。安装过程不消耗外部模型 API，不改动 Antigravity 主程序文件。

---

## 安全红线（必须遵守）

1. **严禁手改 `config.json`**：不要手动读取或改写 `~/.gemini/config/config.json`（Windows 为 `%USERPROFILE%\.gemini\config\config.json`），也不要调用受限的语言服务变更 RPC。
2. **保护现有环境**：保留用户已安装的其他插件、账号配置、权限记录与聊天历史。
3. **不要强退客户端**：绝对不要强制杀死或重启正在承载当前会话的 Antigravity 客户端；插件会在下一轮或新会话中自动热加载生效。
4. **不要编造仓库地址**：仅使用用户提供的官方仓库地址 `https://github.com/ZiPengWei/agy-computer-use` 或用户指定的本地目录。

---

## 执行步骤

### 第 1 步：确定源码目录
- **本地已解压目录**：若当前目录或用户指定目录内已存在 `plugin.json` 且其中 `"name"` 为 `"computer-use"`，直接使用该目录作为 `SRC_DIR`。
- **从 GitHub 在线安装**：在系统临时目录中浅克隆仓库（或下载最新 Release 的 `computer-use-plugin.zip` 并解压）：
  - macOS / Linux：
    ```sh
    TMP_DIR=$(mktemp -d)
    git clone --depth 1 https://github.com/ZiPengWei/agy-computer-use.git "$TMP_DIR/agy-computer-use"
    SRC_DIR="$TMP_DIR/agy-computer-use"
    ```
  - Windows（PowerShell）：
    ```powershell
    $TmpDir = Join-Path $env:TEMP ("agy-cua-" + [guid]::NewGuid().ToString("N").Substring(0,8))
    git clone --depth 1 https://github.com/ZiPengWei/agy-computer-use.git $TmpDir
    $SrcDir = $TmpDir
    ```

### 第 2 步：运行统一安装脚本（自动配置 Python 环境）
- **macOS / Linux**：
  ```sh
  cd "$SRC_DIR" && sh ./install.sh
  ```
- **Windows（PowerShell）**：
  ```powershell
  Set-Location $SrcDir
  powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
  ```

安装脚本会自动完成：
- 将插件复制到 `~/.gemini/config/plugins/computer-use`（Windows 为 `%USERPROFILE%\.gemini\config\plugins\computer-use`）；
- 检测 Python 3.10+ 与所需依赖，若本机尚未装齐依赖则自动在插件目录下创建 `.venv` 并安装 `requirements-macos.txt` 或 `requirements-windows.txt`；
- 写入当前机器专属的 `.python-bin` 与 `mcp_config.json`。

> 如目标电脑尚未安装 Python 3.10+，安装脚本会直接报错提示；此时停止安装并明确提醒用户先安装 Python 3.10+ 后重试。

### 第 3 步：核验安装结果与系统权限
1. 确认目标插件目录下的 `plugin.json`、`mcp_config.json` 与 `.python-bin` 均已生成并读取版本号（`version`）。
2. 运行已安装插件内置的权限自检命令：
   - **macOS / Linux**：
     ```sh
     "$HOME/.gemini/config/plugins/computer-use/scripts/run-cli.sh" permissions
     ```
     若返回的 `screen_recording` 或 `accessibility` 为 `false`，再执行一次：
     ```sh
     "$HOME/.gemini/config/plugins/computer-use/scripts/run-cli.sh" permissions --request
     ```
     触发 macOS 官方系统授权提示。
   - **Windows（PowerShell）**：
     ```powershell
     & "$env:USERPROFILE\.gemini\config\plugins\computer-use\scripts\run-cli.cmd" permissions
     ```
3. 如果第 1 步创建了临时克隆/解压目录（`$TMP_DIR` / `$TmpDir`），核验通过后立即删除该临时目录。

### 第 4 步：向用户汇报
向用户简洁汇报：
- 已安装的插件版本（如 `v1.1.0`）与解析到的 Python 路径；
- 当前系统权限状态（若 macOS 尚未勾选，提醒前往 **系统设置 → 隐私与安全性** 为 **Antigravity** 勾选 **屏幕录制** 与 **辅助功能**）；
- 给出直接可点击的插件管理页面链接：`[computer-use](customization://computer-use)`（不要使用 `plugin://` 协议）。

---

## 卸载指南
- **推荐**：向用户提供 `[computer-use](customization://computer-use)` 链接，由用户在 Antigravity 自定义页面中一键停用或卸载。
- **脚本清理本地文件**：
  - macOS / Linux：`sh ./uninstall.sh --force-files`
  - Windows：`powershell -NoProfile -ExecutionPolicy Bypass -File .\uninstall.ps1 -ForceFiles`
