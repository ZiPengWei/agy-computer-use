<div align="center">
  <img src="assets/logo.png" width="96" height="96" alt="Computer Use Logo" />
  <h1>Computer Use</h1>
  <p><strong>Cross-Platform Native Desktop Control Plugin for Antigravity</strong></p>
  <p>No Web UI · No Browser Sandbox Isolation · Zero External API Keys · Native macOS &amp; Windows</p>
  <p>v1.2.0 | MIT License | Antigravity 2.0+ | Python &gt;= 3.10 | macOS / Windows</p>
  <p><a href="README.md">简体中文</a> | <strong>English</strong></p>
  <p>
    <a href="#option-1-one-prompt-agent-auto-install-recommended">Agent Auto-Install</a> |
    <a href="#option-2-double-click-or-cli-install">Manual Install</a> |
    <a href="#first-time-os-permissions">Permissions</a> |
    <a href="#built-in-mcp-tools--capabilities">MCP Tools</a> |
    <a href="#example-prompts">Examples</a> |
    <a href="#updating--uninstalling">Uninstall</a>
  </p>
</div>

---

> Let your Antigravity Agent see your live computer screen and directly control your mouse, keyboard, native desktop applications, and local browser — running 100% locally with no browser sandbox isolation and no external API keys required.

## Prerequisites

- **Antigravity** installed and launched at least once
- **Python 3.10+** installed (the installer automatically reuses existing Python dependencies or creates a self-contained `.venv` inside the plugin directory and installs everything automatically)

---

## Installation

### Option 1: One-Prompt Agent Auto-Install (Recommended)

Copy and paste either prompt below directly into **Antigravity** (or any local command-capable AI Agent) to download, configure Python dependencies, install the plugin, and verify permissions automatically:

#### Install / Update Directly from GitHub

```text
Please install the Computer Use desktop control plugin from https://github.com/ZiPengWei/agy-computer-use .
Follow these exact steps:
1. Shallow-clone the repository into a temporary directory (or use the current directory if already inside the extracted plugin folder), then read README_EN.md and docs/INSTALL_AGENT_EN.md.
2. Run the unified installer for my OS (`sh ./install.sh` on macOS/Linux, or `powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1` on Windows) so Python 3.10+ and required dependencies are automatically detected or bootstrapped in a plugin `.venv`.
3. Keep all my other plugins, account settings, and chat history intact. Do not hand-edit `config.json` and do not force-quit or restart the running Antigravity client.
4. Verify the installed plugin by running its bundled `permissions` check (on macOS, also run `--request` once if permissions are not yet granted), remove any temporary clone folder, and report the installed version, permission status, and management link `[computer-use](customization://computer-use)`.
```

#### Install from an Extracted Local Folder

```text
Please read README_EN.md and docs/INSTALL_AGENT_EN.md in the current directory and run the bundled installer script for my OS to install the Computer Use plugin. Preserve all other plugins and settings, do not edit config.json, and do not force-quit Antigravity. After installation, check desktop permissions and give me the management link `[computer-use](customization://computer-use)`.
```

> Full machine-readable installation instructions for AI agents: [docs/INSTALL_AGENT_EN.md](docs/INSTALL_AGENT_EN.md).

---

### Option 2: Double-Click or CLI Install

Download and unzip `computer-use-plugin.zip` from [Releases](https://github.com/ZiPengWei/agy-computer-use/releases) (or clone this repository):

#### One-Click Double-Click Install
- **Windows**: Double-click `install-windows.bat`
- **macOS**: Double-click `install-macos.command` (if macOS Gatekeeper warns, right-click → **Open**, or run the terminal command below)

#### Command Line Install
- **macOS / Linux**:
  ```sh
  sh ./install.sh
  ```
- **Windows (PowerShell)**:
  ```powershell
  powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
  ```

No client restart is needed. **Computer Use** appears immediately in the Antigravity **Customizations** panel where you can toggle it on or off as a single unit.

---

## First-Time OS Permissions

- **macOS**: Open **System Settings → Privacy & Security** and enable **Antigravity** under both:
  1. **Screen Recording** (required to see live application window contents)
  2. **Accessibility** (required to move/click the mouse and send keystrokes)
- **Windows**: Ready out of the box (run Antigravity as Administrator only if you need to control elevated admin windows).

---

## Built-in MCP Tools & Capabilities

When enabled, the plugin exposes the `computer-use` skill and the local Stdio MCP server `computer-use`:

| Tool | Description |
| :--- | :--- |
| `desktop_permissions` | Check OS desktop capture & input permissions (supports `request_prompt=True` on macOS) |
| `desktop_screenshot` | Capture the live desktop (full screen or `[x, y, w, h]` region) and return native PNG + metadata |
| `desktop_windows` | List visible on-screen windows (`owner`, `title`, `bounds`, `pid`) and the active app |
| `desktop_exec` | Execute Python directly on the live desktop in a persistent `session_id` with `pyautogui`, `desktop`, `log()`, and `display()` |
| `desktop_close_session` | Clear and close a persistent desktop session |

### Key Highlights
- **Live Target App Control Badge**: Automatically detects which application window is being controlled, highlighting it with a soft glowing border and anchoring a top-left floating pill badge (`● 正在控制 · <App>`) with live action status across multi-monitor setups (click-through, non-focus-stealing, auto-fades when idle).
- **60 FPS Smooth Simulated AI Cursor**: Smooth cubic-eased mouse glide with subtle natural arc, visible simulated AI pointer + `AI` tag, fading comet trail, and expanding click / double-click / right-click ripples. Excluded from AI screenshots via OS capture isolation (`NSWindowSharingNone` on macOS, `WDA_EXCLUDEFROMCAPTURE` on Windows). Toggle anytime via `desktop.set_hud(False)`, `desktop.SMOOTH_MOVE = False`, or `duration=0`.
- **Native Cross-Platform Backends**: macOS uses native `Quartz` / `AppKit` / `Pillow` with automatic Retina logical coordinate mapping; Windows uses native Win32 `ctypes.windll.user32` (DPI-aware), `PIL.ImageGrab`, and Unicode `SendInput`.
- **Persistent Multi-Turn State**: Preserves Python `globals()` and live desktop state across tool calls (`screenshot → act → screenshot to verify`).
- **Unicode & Clipboard Helpers**: Built-in `desktop.paste_text(...)` (`Cmd+V` on macOS, `Ctrl+V` on Windows) plus direct Unicode typing.
- **Physical Corner Fail-Safe**: Keeps `pyautogui.FAILSAFE = True` enabled — moving your mouse to the top-left corner `(0, 0)` immediately aborts execution.

---

## Example Prompts

Once enabled, ask Antigravity from any workspace or new conversation:

- *"Take a screenshot and tell me which windows are currently open on my desktop."*
- *"Open my browser on this computer and navigate to Google."*
- *"Check desktop control permissions and open the Calculator app."*

---

## Updating & Uninstalling

- **Update**: Re-run the Agent installation prompt above or run `install.sh` / `install.ps1` from the latest source.
- **Uninstall (Recommended)**: Disable or uninstall **Computer Use** directly from the Antigravity **Customizations** panel.
- **CLI Cleanup**:
  - macOS / Linux: `sh ./uninstall.sh --force-files`
  - Windows (PowerShell): `powershell -NoProfile -ExecutionPolicy Bypass -File .\uninstall.ps1 -ForceFiles`
