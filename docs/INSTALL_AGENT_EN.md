# Agent Installation Runbook

This runbook is written for **Antigravity**, **Codex**, **Claude Code**, and other local command-capable AI agents to install and verify **Computer Use (v2.4.0 Pure-Rust Zero-Dependency)** in one fast pass (no extra GitHub REST API pre-probing required — download `releases/latest/download/computer-use-plugin.zip` directly). **No Python, no Rust toolchain, no `.venv`, no external API keys**, and no modifications to the Antigravity application binary are required.

---

## Safety Rules (Mandatory)

1. **Never edit `config.json`**: Do not manually modify `~/.gemini/config/config.json` (`%USERPROFILE%\.gemini\config\config.json` on Windows) and do not invoke restricted Language Server state-mutation RPCs.
2. **Preserve existing setup**: Keep all other installed plugins, user settings, accounts, and chat histories untouched.
3. **Never force-quit Antigravity**: Do not kill or restart the running Antigravity client hosting the current session; the plugin hot-loads automatically on the next turn or new conversation.
4. **Use only verified sources**: Use `https://github.com/ZiPengWei/agy-computer-use` or the user-specified local folder.

---

## Procedure

### Step 1: Locate or fetch the plugin bundle
- **Local extracted folder**: If the current directory (or user-provided path) contains `plugin.json` with `"name": "computer-use"`, use it directly as `SRC_DIR`.
- **Install from GitHub (prefer downloading the prebuilt 3-platform Release ZIP, with git clone fallback)**:
  - macOS:
    ```sh
    TMP_DIR=$(mktemp -d)
    if curl -fsSL "https://github.com/ZiPengWei/agy-computer-use/releases/latest/download/computer-use-plugin.zip" -o "$TMP_DIR/plugin.zip" && unzip -q "$TMP_DIR/plugin.zip" -d "$TMP_DIR/src"; then
      SRC_DIR="$TMP_DIR/src"
    else
      git clone --depth 1 https://github.com/ZiPengWei/agy-computer-use.git "$TMP_DIR/src"
      SRC_DIR="$TMP_DIR/src"
    fi
    ```
  - Windows (PowerShell):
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

### Step 2: Run the unified zero-dependency installer
- **macOS**:
  ```sh
  cd "$SRC_DIR" && sh ./install.sh
  ```
- **Windows (PowerShell)**:
  ```powershell
  Set-Location $SrcDir
  powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
  ```

The installer automatically:
- Copies the plugin bundle into `~/.gemini/config/plugins/computer-use` (`%USERPROFILE%\.gemini\config\plugins\computer-use` on Windows) and cleans up any legacy Python v1.x `.venv` files;
- Installs the matching precompiled native binary (`bin/<platform>/computer-use[.exe]` from the bundle, or downloads it from GitHub Releases; falls back to `cargo build --release` only if offline and Rust is installed);
- Clears macOS quarantine attributes, applies ad-hoc signature, writes `mcp_config.json`, and automatically calls `RefreshMcpServers` when running inside Antigravity so MCP tools become active immediately.

### Step 3: Verify installation and OS permissions
1. Confirm `plugin.json`, `mcp_config.json`, and the native binary exist in the installed plugin directory, and note the installed `version`.
2. Run the bundled native permission check:
   - **macOS**:
     ```sh
     "$HOME/.gemini/config/plugins/computer-use/scripts/run-cli.sh" permissions
     ```
     If `screen_recording` or `accessibility` is `false`, run once with `--request` to open the official macOS authorization prompt:
     ```sh
     "$HOME/.gemini/config/plugins/computer-use/scripts/run-cli.sh" permissions --request
     ```
   - **Windows (PowerShell)**:
     ```powershell
     & "$env:USERPROFILE\.gemini\config\plugins\computer-use\scripts\run-cli.cmd" permissions
     ```
3. Delete the temporary directory if one was created in Step 1.

### Step 4: Report to the user
Summarize concisely:
- Installed plugin version (e.g., `v2.0.0` Pure-Rust Zero-Dependency) and native binary path;
- Desktop permission readiness (if macOS permissions are still off, guide the user to **System Settings → Privacy & Security → Screen Recording & Accessibility** and enable **Antigravity**);
- Provide the direct management link `[computer-use](customization://computer-use)` (never `plugin://`).

---

## Uninstalling
- **Recommended**: Share `[computer-use](customization://computer-use)` so the user can disable or uninstall it from the Antigravity Customizations UI.
- **CLI file cleanup**:
  - macOS: `sh ./uninstall.sh --force-files`
  - Windows: `powershell -NoProfile -ExecutionPolicy Bypass -File .\uninstall.ps1 -ForceFiles`
