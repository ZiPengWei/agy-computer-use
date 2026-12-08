# Agent 自动安装指南

本手册面向 **Antigravity**、**Codex**、**Claude Code** 及其他具备本地命令执行能力的 AI Agent，用于零人工干预地快速安装与核验 **Computer Use (v2.4.0 纯 Rust 零依赖原生版)** 插件（无需先调用 GitHub REST API 探路，直接下载 `releases/latest/download/computer-use-plugin.zip` 一步到位）。整个安装与运行过程**无需 Python、无需 Rust、不创建 `.venv`、不消耗外部模型 API，也不改动 Antigravity 主程序文件**。

---

## 安全红线（必须遵守）

1. **严禁手改 `config.json`**：不要手动读取或改写 `~/.gemini/config/config.json`（Windows 为 `%USERPROFILE%\.gemini\config\config.json`），也不要调用受限的语言服务变更 RPC。
2. **保护现有环境**：保留用户已安装的其他插件、账号配置、权限记录与聊天历史。
3. **不要强退客户端**：绝对不要强制杀死或重启正在承载当前会话的 Antigravity 客户端；插件会在下一轮或新会话中自动热加载生效。
4. **不要编造仓库地址**：仅使用官方仓库地址 `https://github.com/ZiPengWei/agy-computer-use` 或用户指定的本地目录。

---

## 执行步骤

### 第 1 步：确定安装包或源码目录
- **本地已解压目录**：若当前目录或用户指定目录内已存在 `plugin.json` 且其中 `"name"` 为 `"computer-use"`，直接使用该目录作为 `SRC_DIR`。
- **从 GitHub 在线安装（推荐直接下载含三平台原生二进制的 Release ZIP，或浅克隆仓库）**：
  - macOS：
    ```sh
    TMP_DIR=$(mktemp -d)
    if curl -fsSL "https://github.com/ZiPengWei/agy-computer-use/releases/latest/download/computer-use-plugin.zip" -o "$TMP_DIR/plugin.zip" && unzip -q "$TMP_DIR/plugin.zip" -d "$TMP_DIR/src"; then
      SRC_DIR="$TMP_DIR/src"
    else
      git clone --depth 1 https://github.com/ZiPengWei/agy-computer-use.git "$TMP_DIR/src"
      SRC_DIR="$TMP_DIR/src"
    fi
    ```
  - Windows（PowerShell）：
    ```powershell
    $TmpDir = Join-Path $env:TEMP ("agy-cua-" + [guid]::NewGuid().ToString("N").Substring(0,8))
    New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null
    $ZipPath = Join-Path $TmpDir "plugin.zip"
    $SrcDir = Join-Path $TmpDir "src"
    try {
      Invoke-WebRequest -Uri "https://github.com/ZiPengWei/agy-computer-use/releases/latest/download/computer-use-plugin.zip" -OutFile $ZipPath -UseBasicParsing
      Expand-Archive -Path $ZipPath -DestinationPath $SrcDir -Force
    } catch {
      git clone --depth 1 https://github.com/ZiPengWei/agy-computer-use.git $SrcDir
    }
    ```

### 第 2 步：运行统一零依赖安装脚本
- **macOS**：
  ```sh
  cd "$SRC_DIR" && sh ./install.sh
  ```
- **Windows（PowerShell）**：
  ```powershell
  Set-Location $SrcDir
  powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
  ```

安装脚本会自动完成：
- 将插件复制到 `~/.gemini/config/plugins/computer-use`（Windows 为 `%USERPROFILE%\.gemini\config\plugins\computer-use`），并自动清理旧版 v1.x 的 Python `.venv` 残留；
- 自动安装对应平台预编译原生二进制（优先使用压缩包内自带的 `bin/<platform>/computer-use[.exe]`；若是从源码仓库安装则自动从 GitHub Releases 下载对应架构原生二进制；仅在离线且本机已有 `cargo` 时才回退源码编译）；
- 在 macOS 上自动清除隔离属性、执行本地 Ad-hoc 签名、写入 `mcp_config.json`，并在 Antigravity 会话环境中自动调用 `RefreshMcpServers` 热激活最新 MCP 服务。

### 第 3 步：核验安装结果与系统权限
1. 确认目标插件目录下的 `plugin.json`、`mcp_config.json` 与原生二进制均已就位并读取版本号（`version`）。
2. 运行已安装插件内置的原生权限自检命令：
   - **macOS**：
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
3. 如果第 1 步创建了临时目录（`$TMP_DIR` / `$TmpDir`），核验通过后立即删除该临时目录。

### 第 4 步：向用户汇报
向用户简洁汇报：
- 已安装的插件版本（如 `v2.0.0` 纯 Rust 零依赖原生引擎）及原生二进制路径；
- 当前系统权限状态（若 macOS 尚未勾选，提醒前往 **系统设置 → 隐私与安全性** 为 **Antigravity** 勾选 **屏幕录制** 与 **辅助功能**）；
- 给出直接可点击的插件管理页面链接：`[computer-use](customization://computer-use)`（不要使用 `plugin://` 协议）。

---

## 卸载指南
- **推荐**：向用户提供 `[computer-use](customization://computer-use)` 链接，由用户在 Antigravity 自定义页面中一键停用或卸载。
- **脚本清理本地文件**：
  - macOS：`sh ./uninstall.sh --force-files`
  - Windows：`powershell -NoProfile -ExecutionPolicy Bypass -File .\uninstall.ps1 -ForceFiles`
