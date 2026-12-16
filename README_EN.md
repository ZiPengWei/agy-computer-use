<div align="center">
  <img src="assets/logo.png" width="96" height="96" alt="Computer Use Logo" />
  <h1>Computer Use</h1>
  <p><strong>Cross-Platform Pure-Rust Zero-Dependency Desktop Control Plugin for Antigravity</strong></p>
  <p>No Python · No Rust Required · No Browser Sandbox · Zero External API Keys · Native macOS &amp; Windows</p>
  <p>v2.7.0 | Pure Rust Native Binary | MIT License | Antigravity 2.0+ | macOS (arm64/x64) &amp; Windows (x64)</p>
  <p><a href="README.md">简体中文</a> | <strong>English</strong></p>
  <p>
    <a href="#option-1-one-prompt-agent-auto-install-recommended">Agent Auto-Install</a> |
    <a href="#option-2-double-click-or-cli-install">Manual Install</a> |
    <a href="#first-time-os-permissions">Permissions</a> |
    <a href="#built-in-mcp-tools--capabilities">MCP Tools</a> |
    <a href="#example-prompts">Examples</a> |
    <a href="#updating--uninstalling">Uninstall</a>
  </p>
  <p><img src="assets/banner.png" width="100%" alt="Computer Use Executive Architecture Banner" /></p>
</div>

---

> Let your Antigravity Agent inspect and control your real desktop applications and local browser — **rewritten 100% in Pure Rust (`v2.0.0`)** into a single self-contained native binary. End users need **zero Python, zero Rust, zero `.venv`, and zero external API keys**.

## Prerequisites

- **Antigravity** installed and launched at least once
- **No Python, no Rust, no VC++ Redistributable required**: official Release packages ship precompiled native binaries for `macOS Apple Silicon (arm64)`, `macOS Intel (x64)`, and `Windows x64 (statically linked CRT)`.

---

## Installation

### Option 1: One-Prompt Agent Auto-Install (Recommended)

Copy and paste either prompt below directly into **Antigravity** (or any local command-capable AI Agent) to download, deploy the native binary, install the plugin, and verify permissions automatically:

#### Install / Update Directly from GitHub

```text
Please install the Computer Use desktop control plugin from https://github.com/ZiPengWei/agy-computer-use in one fast pass (no extra GitHub API probing needed):
1. Download `https://github.com/ZiPengWei/agy-computer-use/releases/latest/download/computer-use-plugin.zip` into a temp directory and extract it (or use the current directory if `plugin.json` is already here; fall back to shallow git clone only if download fails).
2. Run the zero-dependency installer for my OS (`sh ./install.sh` on macOS, or `powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1` on Windows) to install the precompiled Pure-Rust native binary and refresh the live MCP server (no Python or Rust required).
3. Keep all my other plugins, account settings, and chat history intact. Do not hand-edit `config.json` and do not force-quit or restart the running Antigravity client.
4. Run the installed plugin's `permissions` check (on macOS, also run `--request` once if permissions are not yet granted), clean up the temp directory, and report the version, permission status, and management link `[computer-use](customization://computer-use)`.
```

#### Install from an Extracted Local Folder

```text
Please read README_EN.md and docs/INSTALL_AGENT_EN.md in the current directory and run the zero-dependency installer script for my OS to install the Computer Use plugin. Preserve all other plugins and settings, do not edit config.json, and do not force-quit Antigravity. After installation, check desktop permissions and give me the management link `[computer-use](customization://computer-use)`.
```

> Full machine-readable installation instructions for AI agents: [docs/INSTALL_AGENT_EN.md](docs/INSTALL_AGENT_EN.md).

---

### Option 2: Double-Click or CLI Install

Download and unzip `computer-use-plugin.zip` from [Releases](https://github.com/ZiPengWei/agy-computer-use/releases) (contains precompiled macOS & Windows native binaries):

#### One-Click Double-Click Install
- **Windows**: Double-click `install-windows.bat`
- **macOS**: Double-click `install-macos.command` (if macOS Gatekeeper warns, right-click → **Open**, or run the terminal command below)

#### Command Line Install
- **macOS**:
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
  1. **Screen Recording** (required to capture live application window contents)
  2. **Accessibility** (required to inspect native UI trees and deliver background clicks/keystrokes)
- **Windows**: Ready out of the box (run Antigravity as Administrator only if you need to control elevated admin windows).

---

## Built-in MCP Tools & Capabilities

When enabled, the plugin exposes the `computer-use` skill and the Pure-Rust Stdio MCP server `computer-use` (**20 tools** + **Built-In Visual Control Panel**):

| Tool | Description |
| :--- | :--- |
| `desktop_permissions` | Check OS desktop capture & input permissions (supports `request=true` on macOS) |
| `desktop_windows` | List visible on-screen windows (`window_id`, `owner`, `pid`, `title`, `bounds`, `z_index`, `occluded`) |
| `desktop_open_app` | **Smart App Launch**: resolve & launch apps by Chinese/English alias or bundle ID (searches `/Applications/<subfolder>/*.app` & Windows Start Menu) and immediately report front blocking popups |
| `desktop_menu` | **Native Menu Bar (~50ms)**: list or trigger macOS `AXMenuBar` / Win32 `HMENU` items (`["File", "Import"]`) directly with zero coordinates |
| `desktop_file_dialog` | **One-Step File Dialog Driver**: deterministically drive macOS `NSOpenPanel`/`NSSavePanel` & Windows `#32770` dialogs (single/multi-file by paths or directory + extension filter, zero clipboard/IME interference) |
| `desktop_inspect_ui` | **Zero image tokens**: inspect native accessibility trees (auto-enables macOS Electron/Chromium/CEF AX trees, native Windows COM UIA batched scanning, returns drift-guarded `snapshot_id` & `token` per element) + optional offline OCR |
| `desktop_find_text` | **Zero image tokens**: hybrid AX/UIA (~15ms) + native offline OCR text search (supports `\|` OR queries) |
| `desktop_click_text` | **Zero image tokens**: locate UI text and click in the background in 1 round-trip (supports `snapshot_id`/`element_token` drift guard, zero physical mouse hijack) |
| `desktop_act` | **Stateful Semantic Actuation**: execute drift-guarded `click`, `double_click`, `set_value`, `focus`, `toggle`, or `select` via `element_token`/`snapshot_id`/`capture_id` with post-action readback verification |
| `desktop_browser` | **Pure-Rust Loopback CDP Bridge**: zero-dependency local `127.0.0.1` Chrome/Edge/Brave/Electron DevTools bridge (`targets`, `inspect`, `navigate`, `click`, `set_value`, `eval`) with explicit profile consent & unique-or-refuse window binding |
| `desktop_wait_text` | **Zero image tokens**: poll locally until target UI text appears |
| `desktop_screenshot` | Capture desktop, region, or occluded app window (zero-disk in-memory CoreGraphics on macOS; D3D11 WGC fallback on Windows), defaulting to fast JPEG (`quality=80`, `max_width=1280`, optional lossless PNG) with 256×160 Luma FrameGate (`changed_rect`), `capture_id`, `annotate_som=true`, `annotate_grid=true`, & `skip_if_unchanged=true` |
| `desktop_annotate` | **Z-Ordered Guide Mode Annotations**: render non-intrusive highlights, circles, points, arrows, or cards directly above target windows (auto-follows window moves; single `Esc` clears) |
| `desktop_routine` | **Coordinate-Free Semantic Routines**: save and replay parameterized `{{param}}` multi-step workflows locally with zero hardcoded coordinates |
| `desktop_draw` | **Canvas & Whiteboard Drawing**: zero-bow multi-point strokes, Catmull-Rom smooth curves, lines/rects/rounded rects/circles/ellipses/arrows, and modifier-constrained `drag_box` (`Shift`/`Alt`/`Space`) with origin rollback on abort |
| `desktop_batch` | **Adaptive Micro-Decision Batch Execution**: execute multi-step declarative JSON sequences with `if_text`/`unless_text` guards, `optional`/`on_error` resilience, reactive `wait_appear_ms`, `set_field`, and fused `ui_delta` snapshots in one round-trip |
| `desktop_exec` | Run embedded **Rhai** scripts in a persistent `session_id` with `app()`, `click_text()`, `draw_path()`, `screenshot_grid()`, `log()`, `display()` — zero Python required |
| `desktop_close_session` | Clear and close a persistent desktop session and its HUD overlays |
| `desktop_dashboard` | **Built-in Visual Control Panel** (also accessible from Antigravity's left sidebar & right `+` menu): inspect version/permissions/HUD status and click **Check Updates / Upgrade Now** |
| `desktop_update` | Query the latest GitHub Release (`action="check"`) or perform a zero-dependency in-place hot self-upgrade (`action="upgrade"`) |

### Key Highlights
- **End-to-End Fast-Loop Execution & Custom-Canvas Primitives (`v2.7.0`)**: Auto-penetrates newly spawned same-PID macOS floating/modal child windows (`layer=3..23`) and surfaces **`ui_delta.active_modal`** (live `window_id`, `snapshot_id`, `el_X_Y` tokens, and `ocr_preview`); adds window-local **`crop` ROI screenshots (with offset-aware coordinate grid) + `include_ocr` / `ocr_region`** to eliminate screenshot-offload double round-trips; adds O(W×H) pixel-diff **`hover_click_emerging`** for hover-revealed buttons, closed-loop local **`scroll_until_text`**, adaptive **`wait_settled`**, a bundled **`desktop-operator`** fast-lane subagent, and an app playbook for Jianying Pro / CapCut.
- **Ultra-Smooth Low-Latency Closed Loop Without External LLM APIs (`v2.6.0`)**: High-frequency mutating actions (`desktop_open_app`, `desktop_menu`, `desktop_click_text`, `desktop_act`, `desktop_batch`) automatically return a fused lightweight **`ui_delta`** snapshot, eliminating redundant `inspect_ui` round-trips; `desktop_batch` adds `if_text`/`unless_text` guards, `optional`/`on_error` resilience, and reactive `wait_appear_ms`; coordinate-free **`desktop_routine`** macros replay repeatable flows locally; zero-disk CoreGraphics capture, fast JPEG + 256×160 Luma FrameGate, adaptive settle polling, and Flash subagent fast-lane guidance in `SKILL.md` eliminate choppy per-step thinking pauses.
- **Z-Ordered Guide Annotations & Hardened Local Safety Gate (`v2.6.0`)**: **`desktop_annotate`** overlays non-intrusive visual guidance that tracks window moves and clears on a single `Esc`; engine-level hard exclusion of macOS `AXSecureTextField` & Windows `UIA_IsPassword` subtrees, automatic credential redaction, obfuscated shell-command blocking, high-risk confirmation gates (`confirmation_required`), PID + process-start-time identity guards (`process_recycled`), dynamic international keyboard layout resolution (macOS Carbon TIS / Windows `VkKeyScanExW`), origin-rollback drag protection, and a global **double-`Esc` emergency stop**.
- **Built-In Visual Dashboard & One-Click Hot Self-Upgrade**: Powered by Antigravity MCP Apps (`ui://computer-use/dashboard.html`), open the **Computer Use** panel directly from the sidebar, right `+` menu, or chat to view permissions/HUD status and click **Check Updates / Upgrade Now** for atomic download, verification, hot swap, and live MCP server reload (also available via `computer-use cli update`).
- **100% Pure Rust, Zero Runtime Dependencies**: One native binary powers the MCP server, 60 FPS native HUD overlay daemon, and CLI — millisecond startup, minimal footprint, zero Python or `.venv` setup errors.
- **Zero-Screenshot Semantic Grounding (5–15× Faster, 80%–95% Fewer Tokens)**: Native accessibility scanning with automatic macOS Electron/Chromium/CEF `AXManualAccessibility` enablement & background `AXWebArea` flush, native Windows COM `UI Automation (UIA)` batched scanning + D3D11 `Windows Graphics Capture (WGC)` fallback, zero-dependency OS offline Chinese/English OCR (Apple `Vision.framework` / Windows WinRT `OcrEngine`), pure-Rust ZNCC icon matching, and Set-of-Marks `[1][2]` overlays.
- **Drift-Guarded Stateful Tokens & Exact Background Safety**: `snapshot_id`/`element_token`/`capture_id` prevent stale clicks when windows resize or modals close; structured refusal codes (`snapshot_stale`, `capture_stale`, `background_unavailable`, `background_uipi_blocked`, `cdp_not_bound`, `policy_denied`), macOS SkyLight delivery + same-PID multi-window keyboard guards, and Windows UIPI elevation checks prevent silent mis-clicks or input leaks.
- **Pure-Rust Loopback CDP Bridge & Policy Sandbox**: `desktop_browser` bridges native windows to local loopback DevTools endpoints with unique-or-refuse tab binding; `COMPUTER_USE_POLICY_FILE` enforces fail-closed JSON/YAML tool allow/deny rules and argument constraints.
- **Designer Canvas & Whiteboard Suite**: Overlay Retina/DPI-aware logical coordinate grids (`annotate_grid=true`) on blank artboards, draw multi-point strokes, Catmull-Rom smooth curves, geometric shapes, arrows, and modifier-held drags/zooms (`Shift+drag`, `Alt+drag`, `Space+drag` pan, `Cmd/Ctrl+scroll` zoom) with guaranteed modifier release.
- **Zero Physical Mouse Hijack & Non-Intrusive Background Control**: By default, AI never moves your real physical cursor, never steals foreground focus (`open -g -a` / `start /min`), and never clobbers your clipboard — keep working in any foreground app while AI controls target apps in the background.
- **Window-Scoped Simulated AI Cursor & True Z-Order Layering**: Each controlled app gets its own in-window 60 FPS simulated AI cursor (strictly clipped inside window bounds), glowing border, and top-left pill badge anchored directly above that specific window (`NSNormalWindowLevel` + `orderWindow:relativeTo:` on macOS; non-topmost `SetWindowPos` on Windows). Covered apps keep their HUD underneath foreground windows.
- **Simultaneous Multi-App Collaboration & Capture Isolation**: Distinct color-coded collaborative badges (`● 协同控制 [1/2] · ...`), isolated occluded window capture, and OS screenshot exclusion (`NSWindowSharingNone` / `WDA_EXCLUDEFROMCAPTURE`).
- **Double-`Esc` & Physical Corner Fail-Safe**: Pressing `Esc` twice within 1 second (or slamming your physical mouse to `(0, 0)`) immediately aborts automation; a single `Esc` dismisses Guide Mode annotations.

---

## Example Prompts

Once enabled, ask Antigravity from any workspace or new conversation:

- *"Take a screenshot and tell me which windows are currently open on my desktop."*
- *"Open Calculator in the background and compute 128 × 64 without moving my mouse or interrupting my active window."*
- *"Open my browser on this computer and navigate to Google."*

---

## Updating & Uninstalling

- **Update (In-Plugin One-Click Upgrade)**: Open the **Computer Use** dashboard from the Antigravity sidebar or `+` side pane menu and click **Upgrade Now**, ask your Agent to update `computer-use`, or run `run-cli.sh update` / `run-cli.cmd update`.
- **Uninstall (Recommended)**: Disable or uninstall **Computer Use** directly from the Antigravity **Customizations** panel.
- **CLI Cleanup**:
  - macOS: `sh ./uninstall.sh --force-files`
  - Windows (PowerShell): `powershell -NoProfile -ExecutionPolicy Bypass -File .\uninstall.ps1 -ForceFiles`
