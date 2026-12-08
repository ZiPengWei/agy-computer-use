# Agent Installation Runbook

This runbook is written for **Antigravity**, **Codex**, **Claude Code**, and other local command-capable AI agents to install and verify the **Computer Use** plugin cleanly with zero manual setup. Installation makes no external LLM calls and never modifies the Antigravity application binary.

---

## Safety Rules (Mandatory)

1. **Never edit `config.json`**: Do not manually modify `~/.gemini/config/config.json` (`%USERPROFILE%\.gemini\config\config.json` on Windows) and do not invoke restricted Language Server state-mutation RPCs.
2. **Preserve existing setup**: Keep all other installed plugins, user settings, accounts, and chat histories untouched.
3. **Never force-quit Antigravity**: Do not kill or restart the running Antigravity client hosting the current session; the plugin hot-loads automatically on the next turn or new conversation.
4. **Use only verified sources**: Use `https://github.com/ZiPengWei/agy-computer-use` or the user-specified local folder.

---

## Procedure

### Step 1: Locate or fetch the plugin source
- **Local extracted folder**: If the current directory (or user-provided path) contains `plugin.json` with `"name": "computer-use"`, use it directly as `SRC_DIR`.
- **Install from GitHub**: Shallow-clone into a temporary directory (or download and unzip `computer-use-plugin.zip` from the latest Release):
  - macOS / Linux:
    ```sh
    TMP_DIR=$(mktemp -d)
    git clone --depth 1 https://github.com/ZiPengWei/agy-computer-use.git "$TMP_DIR/agy-computer-use"
    SRC_DIR="$TMP_DIR/agy-computer-use"
    ```
  - Windows (PowerShell):
    ```powershell
    $TmpDir = Join-Path $env:TEMP ("agy-cua-" + [guid]::NewGuid().ToString("N").Substring(0,8))
    git clone --depth 1 https://github.com/ZiPengWei/agy-computer-use.git $TmpDir
    $SrcDir = $TmpDir
    ```

### Step 2: Run the unified platform installer
- **macOS / Linux**:
  ```sh
  cd "$SRC_DIR" && sh ./install.sh
  ```
- **Windows (PowerShell)**:
  ```powershell
  Set-Location $SrcDir
  powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
  ```

The installer automatically:
- Copies the plugin bundle into `~/.gemini/config/plugins/computer-use` (`%USERPROFILE%\.gemini\config\plugins\computer-use` on Windows);
- Checks for a Python 3.10+ interpreter with required dependencies and, if missing, creates an isolated `.venv` inside the plugin directory to install `requirements-macos.txt` or `requirements-windows.txt`;
- Writes the local `.python-bin` pointer and `mcp_config.json`.

> If Python 3.10+ is missing, stop and inform the user to install Python 3.10+ first.

### Step 3: Verify installation and OS permissions
1. Confirm `plugin.json`, `mcp_config.json`, and `.python-bin` exist in the installed plugin directory, and note the installed `version`.
2. Run the bundled permission check:
   - **macOS / Linux**:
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
3. Delete the temporary clone/extract directory if one was created in Step 1.

### Step 4: Report to the user
Summarize concisely:
- Installed plugin version (e.g., `v1.1.0`) and resolved Python runtime;
- Desktop permission readiness (if macOS permissions are still off, guide the user to **System Settings → Privacy & Security → Screen Recording & Accessibility** and enable **Antigravity**);
- Provide the direct management link `[computer-use](customization://computer-use)` (never `plugin://`).

---

## Uninstalling
- **Recommended**: Share `[computer-use](customization://computer-use)` so the user can disable or uninstall it from the Antigravity Customizations UI.
- **CLI file cleanup**:
  - macOS / Linux: `sh ./uninstall.sh --force-files`
  - Windows: `powershell -NoProfile -ExecutionPolicy Bypass -File .\uninstall.ps1 -ForceFiles`
