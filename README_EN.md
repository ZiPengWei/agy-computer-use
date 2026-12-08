<div align="center">
  <img src="assets/logo.png" width="96" height="96" alt="Computer Use Logo" />
  <h1>Computer Use</h1>
  <p><strong>Cross-Platform Native Desktop Control Plugin for Antigravity</strong></p>
  <p>No Web UI · No Browser Sandbox Isolation · Zero External API Keys · Native macOS &amp; Windows</p>
  <p>v1.4.0 | MIT License | Antigravity 2.0+ | Python &gt;= 3.10 | macOS / Windows</p>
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
| `desktop_windows` | List visible on-screen windows (`owner`, `title`, `bounds`, `pid`, `z_index`, `occluded`) and the active app |
| `desktop_inspect_ui` | **Zero image tokens**: inspect a window's native accessibility control tree (`[1] Button "OK"`) + optional offline OCR lines |
| `desktop_find_text` | **Zero image tokens**: hybrid AX/UIA (~15ms) + native offline OCR text search (supports `\|` OR queries) |
| `desktop_click_text` | **Zero image tokens**: locate UI text and click in the background in 1 round-trip (zero physical mouse hijack) |
| `desktop_wait_text` | **Zero image tokens**: poll locally until target UI text appears or disappears |
| `desktop_screenshot` | Capture desktop, region, or occluded app window (~120ms) with optional `annotate_som=True` Set-of-Marks & `skip_if_unchanged=True` dedup |
| `desktop_exec` | Execute multi-step / multi-app Python scripts in a persistent `session_id` with `desktop.app()` / `desktop.apps()`, `pyautogui`, `log()`, `display()` |
| `desktop_close_session` | Clear and close a persistent desktop session |

### Key Highlights
- **Zero-Screenshot Semantic Grounding (5–15× Faster, 80%–95% Fewer Tokens)**: Native accessibility UI tree scanning (macOS `AXUIElement` / Windows UIA + `EnumChildWindows`), zero-dependency OS offline Chinese/English OCR (macOS Apple `Vision.framework` ~80ms warm; Windows 10/11 native WinRT OCR), pure-Pillow ZNCC icon template matching, frame-diff dedup, and on-demand `[1][2]` Set-of-Marks overlays.
- **Zero Physical Mouse Hijack & Non-Intrusive Background Control**: By default (`USE_PHYSICAL_MOUSE = False`), AI never moves your real physical cursor, never steals foreground focus (`open -g` / `SW_SHOWNOACTIVATE`), and never clobbers your clipboard — keep working in any foreground app while AI controls target apps in the background.
- **Window-Scoped Simulated AI Cursor & True Z-Order Layering**: Each controlled app gets its own in-window 60 FPS simulated AI cursor (strictly clipped inside the app's window bounds), glowing border, and top-left pill badge anchored directly above that specific window (`NSNormalWindowLevel` + `orderWindow_relativeTo_` on macOS; non-topmost `SetWindowPos` on Windows). When you cover a controlled app with another window, its border, badge, and simulated cursor naturally stay underneath instead of floating on top.
- **Simultaneous Multi-App Collaboration & Occluded Window Capture**: Bind multiple apps at once via `desktop.apps("App1", "App2")` and capture covered background windows in ~120ms (`app.screenshot()` / `desktop_screenshot(app=...)`), with distinct color-coded collaborative badges (`● 协同控制 [1/2] · ...`).
- **OS Capture Isolation & Flexible Controls**: Overlays are invisible to AI screenshots (`NSWindowSharingNone` on macOS, `WDA_EXCLUDEFROMCAPTURE` on Windows); toggle anytime via `desktop.set_hud(False)`, `desktop.SMOOTH_MOVE = False`, or `desktop.USE_PHYSICAL_MOUSE = True`.
- **Physical Corner Fail-Safe**: Keeps `pyautogui.FAILSAFE = True` enabled — slamming your physical mouse to the top-left corner `(0, 0)` immediately aborts automation.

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
