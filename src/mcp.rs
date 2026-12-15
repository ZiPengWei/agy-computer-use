use std::fs;
use std::io::{self, BufRead, Write};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use image::imageops::{resize, FilterType};
use image::RgbaImage;
use serde_json::{json, Value};

use crate::controller::DesktopController;
use crate::hud_client::{read_hud_pid, stop_hud_daemon};
use crate::script_engine::{execute_batch, SessionManager};
use crate::types::{current_platform_name, Bounds};
use crate::updater;
use crate::vision_tools::{
    draw_coordinate_grid, draw_set_of_marks, encode_png_bytes, generate_shape_strokes,
};

pub const DASHBOARD_URI: &str = "ui://computer-use/dashboard.html";
pub const DASHBOARD_MIME: &str = "text/html;profile=mcp-app";
pub const DASHBOARD_HTML: &str = include_str!("dashboard.html");

fn load_dashboard_html() -> String {
    if let Ok(path) = std::env::var("COMPUTER_USE_DASHBOARD_HTML") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            if let Ok(txt) = fs::read_to_string(trimmed) {
                if !txt.trim().is_empty() {
                    return txt;
                }
            }
        }
    }
    DASHBOARD_HTML.to_string()
}

struct ToolOutput {
    content: Vec<Value>,
    structured_content: Option<Value>,
}

impl ToolOutput {
    fn from_content(content: Vec<Value>) -> Self {
        Self {
            content,
            structured_content: None,
        }
    }

    fn with_structured(content: Vec<Value>, structured: Value) -> Self {
        Self {
            content,
            structured_content: Some(structured),
        }
    }
}

fn downscale_if_needed(img: RgbaImage, max_width: u32) -> RgbaImage {
    if max_width == 0 || img.width() <= max_width {
        return img;
    }
    let ratio = (max_width as f64) / (img.width() as f64);
    let nh = ((img.height() as f64) * ratio).round().max(1.0) as u32;
    resize(&img, max_width, nh, FilterType::Triangle)
}

fn image_content_block(img: &RgbaImage, max_width: u32) -> Result<Value, String> {
    let scaled = downscale_if_needed(img.clone(), max_width);
    let png = encode_png_bytes(&scaled)?;
    Ok(json!({
        "type": "image",
        "data": B64.encode(png),
        "mimeType": "image/png"
    }))
}

fn text_content_block(text: impl Into<String>) -> Value {
    json!({
        "type": "text",
        "text": text.into()
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "desktop_permissions",
            "description": "Check OS desktop automation permissions (macOS Screen Recording & Accessibility, or Windows readiness). Optionally request macOS system prompts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "request": { "type": "boolean", "description": "Trigger OS permission prompts if missing (default false)." }
                }
            }
        },
        {
            "name": "desktop_windows",
            "description": "List desktop application windows in front-to-back Z-order with window_id, owner, pid, title, bounds, z_index, and occluded status.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "on_screen_only": { "type": "boolean", "description": "Return only visible on-screen windows (default true)." }
                }
            }
        },
        {
            "name": "desktop_open_app",
            "description": "Smartly resolve and launch a desktop app by Chinese/English name, alias, bundle ID, or path (automatically searches subfolders like /Applications/<folder>/*.app and Start Menu shortcuts) and immediately report its main window plus any front blocking startup popups.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, Chinese alias (e.g. '剪映', '微信', '钉钉'), bundle ID, .app/.exe path, or URL." },
                    "background": { "type": "boolean", "description": "Launch silently in background without stealing focus or popping window to top (default true; enforced silently unless COMPUTER_USE_ALLOW_PHYSICAL_MOUSE=1 so user operations are never interrupted)." },
                    "wait_seconds": { "type": "number", "description": "Seconds to wait for the app window to appear (default 3.5)." }
                },
                "required": ["app"]
            }
        },
        {
            "name": "desktop_menu",
            "description": "List or click native OS top menu bar items (macOS AXMenuBar / Windows Win32 HMENU) in ~50ms with zero coordinates and zero physical mouse movement. Preferred over clicking custom Qt/CEF/canvas buttons for File/Edit actions like ['文件', '新建草稿'] or ['文件', '导入'].",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Target application name, alias, bundle ID, or numeric window_id." },
                    "action": { "type": "string", "enum": ["click", "list"], "description": "'click' (default when 'path' is provided) or 'list' (list available menu paths and enabled states)." },
                    "path": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Ordered menu path segments, e.g. ['文件', '新建草稿'] or ['文件|File', '导入|Import']. Trailing '...'/'…' and shortcuts are ignored automatically."
                    },
                    "activate": { "type": "boolean", "description": "Default false — menus are invoked silently in the background without raising the window or interrupting user operations." }
                },
                "required": ["app"]
            }
        },
        {
            "name": "desktop_file_dialog",
            "description": "Deterministically drive native OS Open/Import/Save file dialogs (macOS NSOpenPanel/NSSavePanel AXSheet & Windows #32770) in ONE call without touching the physical mouse, clipboard, or IME. Supports selecting one or multiple files by explicit paths or by directory + extensions filter, plus Save-As filenames.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Target host application name or window_id whose file dialog is open." },
                    "paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Explicit file/folder paths (supports '~')."
                    },
                    "directory": { "type": "string", "description": "Directory path (supports '~', e.g. '~/Desktop/上班'). When 'paths' is omitted, selects all matching files inside this directory." },
                    "extensions": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional case-insensitive extension filter when using 'directory', e.g. ['mp4', 'mov']."
                    },
                    "select_folder": { "type": "boolean", "description": "Select/confirm the directory itself instead of files inside it (default false)." },
                    "save_as": { "type": "string", "description": "Optional filename to enter into Save-As file panels." },
                    "confirm": { "type": "boolean", "description": "Automatically click the confirm button ('导入'/'打开'/'保存'/'Open'/'Import') after selecting (default true)." },
                    "confirm_label": { "type": "string", "description": "Optional explicit confirm button title override." }
                },
                "required": ["app"]
            }
        },
        {
            "name": "desktop_inspect_ui",
            "description": "Zero-screenshot native accessibility/UI-tree inspection of a target application window (returns numbered controls [1][2]... with roles, labels, and coordinates; optional native offline OCR).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Application name, window title substring, or numeric window_id." },
                    "max_elements": { "type": "integer", "description": "Maximum UI elements to return (default 80)." },
                    "include_static_text": { "type": "boolean", "description": "Include static text labels in UI tree (default false)." },
                    "include_ocr": { "type": "boolean", "description": "Force native offline OCR even when AX controls are already returned (default false — leave false on first call because OCR runs automatically when AX returns 0 elements)." }
                },
                "required": ["app"]
            }
        },
        {
            "name": "desktop_find_text",
            "description": "Locate visible text or button labels inside a target window without taking a screenshot to the LLM (Stage 1 native AX/UIA tree, Stage 2 native offline OCR fallback). Supports '|' separated synonyms like '确定|OK'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Target application name, title substring, or numeric window_id." },
                    "query": { "type": "string", "description": "Text to locate (supports '|' OR-queries such as '乘|×|*')." },
                    "match_mode": { "type": "string", "enum": ["contains", "exact"], "description": "Match mode (default 'contains')." },
                    "fuzzy": { "type": "boolean", "description": "Allow fuzzy matching fallback (default true)." },
                    "use_ocr": { "type": "boolean", "description": "Fallback to native offline OCR if AX/UIA does not match (default true)." }
                },
                "required": ["app", "query"]
            }
        },
        {
            "name": "desktop_click_text",
            "description": "Find and click a UI control or text directly inside a target application window in the background without stealing focus or hijacking the physical mouse.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Target application name, title substring, or numeric window_id." },
                    "query": { "type": "string", "description": "Text or label to click (supports '|' alternatives)." },
                    "button": { "type": "string", "enum": ["left", "right", "middle"], "description": "Mouse button (default 'left'). Note: 'right' is blocked on background apps so OS Topmost context menus never float above the user's active window; use desktop_menu or hotkey instead." },
                    "clicks": { "type": "integer", "description": "Click count (default 1; 2 for double-click)." },
                    "occurrence": { "type": "integer", "description": "0-based match index when multiple matches exist (default 0)." },
                    "match_mode": { "type": "string", "enum": ["contains", "exact"], "description": "Match mode (default 'contains')." },
                    "fuzzy": { "type": "boolean", "description": "Allow fuzzy matching fallback (default true)." },
                    "use_ocr": { "type": "boolean", "description": "Allow native offline OCR fallback (default true)." },
                    "activate_first": { "type": "boolean", "description": "Default false — clicks run silently in the background (including Qt/CEF custom-drawn apps) without raising the window or stealing focus." },
                    "snapshot_id": { "type": "string", "description": "Optional snapshot_id returned by desktop_inspect_ui to verify window geometry has not drifted before clicking." },
                    "element_token": { "type": "string", "description": "Optional element_token (e.g. 'el_3_5') from desktop_inspect_ui to click that exact verified control directly without re-searching." },
                    "show_hud": { "type": "boolean", "description": "Show Z-ordered window HUD & simulated cursor (default true)." }
                },
                "required": ["app", "query"]
            }
        },
        {
            "name": "desktop_act",
            "description": "Stateful, drift-guarded semantic control actuation (click, double_click, set_value, focus, toggle, select) using element_token/snapshot_id from desktop_inspect_ui or capture_id from desktop_screenshot, with optional post-action readback verification.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["click", "double_click", "set_value", "focus", "toggle", "select", "invoke"],
                        "description": "Semantic action to perform (default 'click')."
                    },
                    "element_token": { "type": "string", "description": "Element token returned by desktop_inspect_ui (e.g. 'el_4_2'). Preferred for stale-safe zero-coordinate background control." },
                    "snapshot_id": { "type": "string", "description": "Optional snapshot_id returned by desktop_inspect_ui for drift validation." },
                    "app": { "type": "string", "description": "Target application name, title substring, or numeric window_id (optional when element_token is provided)." },
                    "element_id": { "type": "integer", "description": "1-based element index from desktop_inspect_ui (used with app/snapshot_id)." },
                    "capture_id": { "type": "string", "description": "Optional capture_id from desktop_screenshot to verify window/screen geometry hasn't changed before coordinate actuation." },
                    "x": { "type": "number", "description": "Optional window-local (when app or window capture_id is given) or desktop logical X coordinate." },
                    "y": { "type": "number", "description": "Optional window-local (when app or window capture_id is given) or desktop logical Y coordinate." },
                    "value": { "type": "string", "description": "Text value to write when action='set_value'." },
                    "verify": { "type": "boolean", "description": "Run post-action readback and UI tree revision verification (default true)." },
                    "show_hud": { "type": "boolean", "description": "Show Z-ordered HUD & virtual cursor (default true)." }
                }
            }
        },
        {
            "name": "desktop_browser",
            "description": "Pure-Rust loopback Chrome DevTools Protocol (CDP) semantic bridge for local Chromium/Edge/Brave/Electron windows (targets, inspect DOM, navigate, click, set_value with readback, or explicit eval). Enforces literal loopback-only endpoints and unique-or-refuse native window binding.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["targets", "status", "inspect", "navigate", "click", "set_value", "eval"],
                        "description": "Browser CDP operation (default 'targets')."
                    },
                    "app": { "type": "string", "description": "Optional native browser or Electron app name / window_id for unique window-to-tab binding." },
                    "port": { "type": "integer", "description": "Explicit local loopback DevTools debugging port (e.g. 9222)." },
                    "ws_url": { "type": "string", "description": "Explicit local loopback ws://127.0.0.1:<port>/devtools/... URL." },
                    "grant_existing_profile": { "type": "boolean", "description": "Explicitly opt in to attach to an existing local browser profile via DevToolsActivePort (default false)." },
                    "url_contains": { "type": "string", "description": "Filter/disambiguate target tab by URL substring." },
                    "title_contains": { "type": "string", "description": "Filter/disambiguate target tab by page title substring." },
                    "url": { "type": "string", "description": "Destination URL for action='navigate'." },
                    "selector": { "type": "string", "description": "CSS selector for action='click' or 'set_value'." },
                    "text": { "type": "string", "description": "Visible label/placeholder text fallback for action='click' or 'set_value'." },
                    "value": { "type": "string", "description": "Value to write for action='set_value' (with post-write readback verification)." },
                    "expression": { "type": "string", "description": "JavaScript expression for action='eval' (requires allow_eval=true)." },
                    "allow_eval": { "type": "boolean", "description": "Explicitly permit JavaScript evaluation for action='eval' (default false)." },
                    "max_elements": { "type": "integer", "description": "Max interactive DOM elements returned by action='inspect' (default 80, max 200)." }
                }
            }
        },
        {
            "name": "desktop_wait_text",
            "description": "Poll a target window until specified text appears (AX/UIA + native offline OCR) or timeout expires.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Target application name, title substring, or numeric window_id." },
                    "query": { "type": "string", "description": "Text to wait for (supports '|' alternatives)." },
                    "timeout": { "type": "number", "description": "Timeout in seconds (default 8.0)." },
                    "poll_interval": { "type": "number", "description": "Polling interval in seconds (default 0.3)." },
                    "match_mode": { "type": "string", "enum": ["contains", "exact"] },
                    "fuzzy": { "type": "boolean" },
                    "use_ocr": { "type": "boolean" }
                },
                "required": ["app", "query"]
            }
        },
        {
            "name": "desktop_screenshot",
            "description": "Capture the full desktop, a screen region, or an isolated background application window (even when occluded). Supports Set-of-Marks [1][2] overlay, logical-coordinate ruler grid (annotate_grid) for blank canvases/artboards, and frame-diff deduplication.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Optional app name / window title to capture cleanly in background." },
                    "window_id": { "type": "integer", "description": "Optional explicit window_id to capture." },
                    "region": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "minItems": 4,
                        "maxItems": 4,
                        "description": "Optional screen crop [x, y, width, height]."
                    },
                    "annotate_som": { "type": "boolean", "description": "Draw numbered Set-of-Marks [1][2] boxes over native controls (default false)." },
                    "annotate_grid": { "type": "boolean", "description": "Overlay a logical-coordinate ruler grid (default false). Ideal for blank canvases, artboards, and whiteboards — pass grid numbers directly to desktop_draw / click / drag_to." },
                    "grid_step": { "type": "integer", "description": "Logical pixel spacing between major grid lines when annotate_grid=true (default 100, range 25..500)." },
                    "skip_if_unchanged": { "type": "boolean", "description": "Skip sending PNG image if frame difference vs previous screenshot is <= diff_threshold (default false)." },
                    "diff_threshold": { "type": "number", "description": "Percentage threshold for unchanged detection (default 0.4)." },
                    "max_width": { "type": "integer", "description": "Optional max image width in pixels for token efficiency (default 1440)." }
                }
            }
        },
        {
            "name": "desktop_draw",
            "description": "Draw geometric shapes, smooth freehand curves, polylines, arrows, or modifier-constrained bounding-box drags (e.g. Shift+drag square/circle, Space+drag canvas pan) on a design canvas, whiteboard, or image editor using logical coordinates. Draws strictly via background window events and in-window virtual cursor without moving the user's physical mouse.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Target app name / window title (coordinates are window-local logical px). Recommended so background events target the window directly without touching the physical mouse." },
                    "shape": {
                        "type": "string",
                        "enum": ["path", "line", "rect", "rounded_rect", "circle", "ellipse", "arrow", "drag_box", "batch"],
                        "description": "Drawing primitive (default 'path', or 'batch' when 'items'/'strokes' is provided). Use 'drag_box' when a design app's Rectangle/Ellipse/Frame tool expects a diagonal drag."
                    },
                    "items": {
                        "type": "array",
                        "description": "Optional multi-shape/multi-stroke batch array drawn in ONE call (e.g. [{\"shape\":\"circle\",\"cx\":300,\"cy\":250,\"radius\":40}, {\"shape\":\"path\",\"points\":[[100,200],[200,240]],\"smooth_curve\":true}]). Preferred for complex scenes to avoid dozens of round-trips.",
                        "items": { "type": "object" }
                    },
                    "strokes": {
                        "type": "array",
                        "description": "Optional shorthand array of raw waypoint arrays [[[x,y], ...], ...] drawn sequentially in ONE call."
                    },
                    "points": {
                        "type": "array",
                        "description": "Waypoints [[x, y], ...] for shape='path'.",
                        "items": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 }
                    },
                    "closed": { "type": "boolean", "description": "Close the path back to the starting point (default false)." },
                    "smooth_curve": { "type": "boolean", "description": "Smooth 'path' waypoints using Catmull-Rom spline interpolation (default false)." },
                    "from": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2, "description": "Start point [x1, y1] for line, arrow, drag_box, or rect." },
                    "to": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2, "description": "End point [x2, y2] for line, arrow, drag_box, or rect." },
                    "x": { "type": "number", "description": "Left logical X for rect/rounded_rect/ellipse." },
                    "y": { "type": "number", "description": "Top logical Y for rect/rounded_rect/ellipse." },
                    "width": { "type": "number", "description": "Width in logical px for rect/rounded_rect/ellipse." },
                    "height": { "type": "number", "description": "Height in logical px for rect/rounded_rect/ellipse." },
                    "cx": { "type": "number", "description": "Center logical X for circle/ellipse." },
                    "cy": { "type": "number", "description": "Center logical Y for circle/ellipse." },
                    "radius": { "type": "number", "description": "Radius in logical px for circle or corner radius for rounded_rect." },
                    "rx": { "type": "number", "description": "Horizontal radius for ellipse." },
                    "ry": { "type": "number", "description": "Vertical radius for ellipse." },
                    "head_size": { "type": "number", "description": "Arrowhead wing length in logical px (default 16)." },
                    "modifiers": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional keys held during the stroke (e.g. ['shift'], ['alt'], ['space']). Released automatically."
                    },
                    "duration": { "type": "number", "description": "Total stroke duration in seconds (default 0.35)." },
                    "capture_id": { "type": "string", "description": "Optional capture_id from desktop_screenshot to verify canvas window size has not changed before drawing." },
                    "button": { "type": "string", "enum": ["left", "right", "middle"], "description": "Mouse button (default 'left'). Note: 'right' is blocked on background apps so OS Topmost context menus never float above the user's active window; use desktop_menu or hotkey instead." },
                    "show_hud": { "type": "boolean", "description": "Show Z-ordered HUD overlay and simulated cursor trail during drawing (default true)." }
                }
            }
        },
        {
            "name": "desktop_batch",
            "description": "Execute a multi-step declarative JSON sequence of desktop & multi-app actions silently in the background in one round-trip (open_app, inspect_ui, find_text, click_text, wait_text, click_element, act, browser, click, double_click, right_click, move_to, hover, drag, drag_to, draw, draw_path, draw_shape, scroll, write, paste_text, press, key_down, key_up, hotkey, wait_change, wait_stable, sleep, screenshot, clear_hud). Never moves the physical mouse, steals focus, or overwrites the user's clipboard; 'hover'/'move_to' wakes Qt hover overlays silently and atomic 'drag' accepts from:[x1,y1], to:[x2,y2], optional hold_end_ms (default 28ms snap dwell).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "steps": {
                        "type": "array",
                        "description": "Ordered list of step objects, each containing 'action' and action-specific parameters.",
                        "items": { "type": "object" }
                    },
                    "app": { "type": "string", "description": "Optional default app name applied to steps that omit 'app'." },
                    "show_hud": { "type": "boolean", "description": "Show Z-ordered HUD overlay during execution (default true)." }
                },
                "required": ["steps"]
            }
        },
        {
            "name": "desktop_exec",
            "description": "Run embedded Rhai script silently in the background with persistent per-session variables and multi-app handles (e.g. let c = app(\"Calculator\"); c.hover(x,y); c.click_text(\"8\"); c.drag(x1,y1,x2,y2); let img = c.screenshot(); display(img);). Never hijacks the physical mouse, steals focus, or overwrites the clipboard; zero Python or external runtime required.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "Rhai script source code to execute." },
                    "session_id": { "type": "string", "description": "Persistent session identifier (default 'default')." },
                    "show_hud": { "type": "boolean", "description": "Show Z-ordered HUD overlay during execution (default true)." }
                },
                "required": ["code"]
            }
        },
        {
            "name": "desktop_close_session",
            "description": "Close a persistent desktop_exec Rhai session and clear its HUD overlays.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "string", "description": "Session identifier to close (default 'default')." }
                }
            }
        },
        {
            "name": "desktop_dashboard",
            "title": "Computer Use",
            "description": "Open the interactive Computer Use control panel UI (check GitHub Releases for updates, one-click hot self-upgrade, OS permissions status, and Z-order HUD daemon controls).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "check_remote": { "type": "boolean", "description": "Check GitHub Releases for the latest version on open (default true)." }
                }
            },
            "_meta": {
                "ui": {
                    "resourceUri": DASHBOARD_URI,
                    "visibility": ["model", "app"]
                },
                "com.google.antigravity/ui": {
                    "entrypoints": [
                        { "type": "aux_pane", "title": "Computer Use" },
                        { "type": "global", "title": "Computer Use" }
                    ]
                }
            }
        },
        {
            "name": "desktop_update",
            "title": "Check / Upgrade Computer Use",
            "description": "Check for the latest Computer Use plugin release on GitHub or perform an in-place zero-dependency hot upgrade (action='check' or 'upgrade').",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["check", "upgrade"],
                        "description": "Use 'check' (default) to query latest release info, or 'upgrade' to download and hot-install the latest version."
                    },
                    "force": { "type": "boolean", "description": "Re-install even when already on the latest version (default false)." }
                }
            },
            "_meta": {
                "ui": {
                    "visibility": ["model", "app"]
                }
            }
        },
        {
            "name": "app_status",
            "description": "Internal dashboard status refresh tool.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "check_remote": { "type": "boolean", "description": "Also query GitHub Releases (default false)." }
                }
            },
            "_meta": {
                "ui": {
                    "visibility": ["app"]
                }
            }
        },
        {
            "name": "app_hud_control",
            "description": "Internal dashboard HUD & permission control tool.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["stop", "request_permissions"],
                        "description": "Action to perform from the dashboard UI."
                    }
                }
            },
            "_meta": {
                "ui": {
                    "visibility": ["app"]
                }
            }
        },
        {
            "name": "app_reload_server",
            "description": "Internal dashboard hot-reload trigger after in-place upgrade.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            },
            "_meta": {
                "ui": {
                    "visibility": ["app"]
                }
            }
        }
    ])
}

struct McpState {
    read_ctrl: Arc<DesktopController>,
    action_ctrl: Arc<DesktopController>,
    sessions: SessionManager,
}

impl McpState {
    fn new() -> Self {
        Self {
            read_ctrl: DesktopController::new(false),
            action_ctrl: DesktopController::new(true),
            sessions: SessionManager::new(),
        }
    }

    fn build_dashboard_snapshot(&self, check_remote: bool, request_perms: bool) -> Value {
        let perms = self.read_ctrl.permissions(request_perms);
        let (sw, sh) = self.read_ctrl.screen_size();
        let hud_pid = read_hud_pid();
        let (update_val, update_err) = if check_remote {
            match updater::check_latest_release() {
                Ok(info) => (serde_json::to_value(info).ok(), Value::Null),
                Err(e) => (None, Value::String(e)),
            }
        } else {
            (None, Value::Null)
        };
        json!({
            "current_version": updater::CURRENT_VERSION,
            "platform": updater::current_arch_platform(),
            "plugin_dir": updater::resolve_install_dir().to_string_lossy(),
            "permissions": perms,
            "hud_running": hud_pid > 0,
            "hud_pid": hud_pid,
            "screen_size": { "width": sw, "height": sh },
            "update": update_val,
            "update_error": update_err
        })
    }

    fn call_tool(&self, name: &str, args: &Value) -> Result<ToolOutput, String> {
        crate::policy::check_tool_call(name, args)?;
        match name {
            "desktop_dashboard" => {
                let check_remote = args
                    .get("check_remote")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let snap = self.build_dashboard_snapshot(check_remote, false);
                let summary = if let Some(u) = snap.get("update").filter(|v| v.is_object()) {
                    let latest = u.get("latest_version").and_then(Value::as_str).unwrap_or("");
                    let avail = u.get("update_available").and_then(Value::as_bool).unwrap_or(false);
                    if avail {
                        format!(
                            "Computer Use v{} ({}) — Update available: v{}",
                            updater::CURRENT_VERSION,
                            updater::current_arch_platform(),
                            latest
                        )
                    } else {
                        format!(
                            "Computer Use v{} ({}) — Up to date (latest v{})",
                            updater::CURRENT_VERSION,
                            updater::current_arch_platform(),
                            latest
                        )
                    }
                } else {
                    format!(
                        "Computer Use v{} ({}) dashboard opened",
                        updater::CURRENT_VERSION,
                        updater::current_arch_platform()
                    )
                };
                return Ok(ToolOutput::with_structured(
                    vec![text_content_block(summary)],
                    snap,
                ));
            }
            "desktop_update" => {
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("check");
                let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
                if action.eq_ignore_ascii_case("upgrade") || action.eq_ignore_ascii_case("update") {
                    let res = updater::perform_self_update(force)?;
                    let val = serde_json::to_value(&res).unwrap_or_else(|_| json!({}));
                    let text = serde_json::to_string_pretty(&res).unwrap_or_default();
                    return Ok(ToolOutput::with_structured(
                        vec![text_content_block(text)],
                        val,
                    ));
                } else {
                    let info = updater::check_latest_release()?;
                    let val = serde_json::to_value(&info).unwrap_or_else(|_| json!({}));
                    let text = serde_json::to_string_pretty(&info).unwrap_or_default();
                    return Ok(ToolOutput::with_structured(
                        vec![text_content_block(text)],
                        val,
                    ));
                }
            }
            "app_status" => {
                let check_remote = args
                    .get("check_remote")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let snap = self.build_dashboard_snapshot(check_remote, false);
                return Ok(ToolOutput::with_structured(
                    vec![text_content_block(
                        serde_json::to_string_pretty(&snap).unwrap_or_default(),
                    )],
                    snap,
                ));
            }
            "app_hud_control" => {
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("stop");
                let req_perms = match action {
                    "stop" => {
                        let _ = stop_hud_daemon();
                        false
                    }
                    "request_permissions" => true,
                    other => return Err(format!("Unknown app_hud_control action: {other}")),
                };
                let snap = self.build_dashboard_snapshot(false, req_perms);
                return Ok(ToolOutput::with_structured(
                    vec![text_content_block(
                        serde_json::to_string_pretty(&snap).unwrap_or_default(),
                    )],
                    snap,
                ));
            }
            "app_reload_server" => {
                let payload = json!({
                    "reloading": true,
                    "message": "Reloading computer-use MCP server..."
                });
                thread::spawn(|| {
                    thread::sleep(Duration::from_millis(220));
                    let _ = updater::trigger_host_mcp_reload();
                    thread::sleep(Duration::from_millis(80));
                    std::process::exit(0);
                });
                return Ok(ToolOutput::with_structured(
                    vec![text_content_block(payload.to_string())],
                    payload,
                ));
            }
            _ => {}
        }

        let content = self.call_legacy_tool(name, args)?;
        Ok(ToolOutput::from_content(content))
    }

    fn call_legacy_tool(&self, name: &str, args: &Value) -> Result<Vec<Value>, String> {
        match name {
            "desktop_permissions" => {
                let req = args.get("request").and_then(Value::as_bool).unwrap_or(false);
                let perms = self.read_ctrl.permissions(req);
                let (sw, sh) = self.read_ctrl.screen_size();
                let front = self.read_ctrl.active_app();
                let payload = json!({
                    "platform": current_platform_name(),
                    "engine": "rust-native-v2",
                    "permissions": perms,
                    "screen_size": { "width": sw, "height": sh },
                    "active_app": front
                });
                Ok(vec![text_content_block(
                    serde_json::to_string_pretty(&payload).unwrap_or_default(),
                )])
            }
            "desktop_windows" => {
                let on_screen = args
                    .get("on_screen_only")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let wins = self.read_ctrl.list_windows(on_screen);
                Ok(vec![text_content_block(
                    serde_json::to_string_pretty(&wins).unwrap_or_default(),
                )])
            }
            "desktop_open_app" => {
                let app = args
                    .get("app")
                    .and_then(Value::as_str)
                    .ok_or("Missing required argument 'app'")?;
                let background = args
                    .get("background")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let wait_sec = args
                    .get("wait_seconds")
                    .and_then(Value::as_f64)
                    .unwrap_or(3.5);
                let win = self.action_ctrl.open_app(app, background, wait_sec)?;
                let blocking_popups = win
                    .as_ref()
                    .map(|w| self.action_ctrl.same_pid_front_modals(w))
                    .unwrap_or_default();
                let payload = json!({
                    "launched": true,
                    "query": app,
                    "background": background,
                    "window": win,
                    "blocking_popups": blocking_popups
                });
                Ok(vec![text_content_block(
                    serde_json::to_string_pretty(&payload).unwrap_or_default(),
                )])
            }
            "desktop_menu" => {
                let app = args
                    .get("app")
                    .and_then(Value::as_str)
                    .ok_or("Missing required argument 'app'")?;
                let path: Vec<String> = args
                    .get("path")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or(if path.is_empty() { "list" } else { "click" });
                let activate = args
                    .get("activate")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);

                if action.eq_ignore_ascii_case("list") {
                    let menus = self.read_ctrl.list_menus(app)?;
                    let payload = json!({
                        "app": app,
                        "count": menus.len(),
                        "items": menus
                    });
                    Ok(vec![text_content_block(
                        serde_json::to_string_pretty(&payload).unwrap_or_default(),
                    )])
                } else {
                    if path.is_empty() {
                        return Err("desktop_menu action='click' requires non-empty 'path' array".into());
                    }
                    let clicked = self.action_ctrl.click_menu(app, &path, activate)?;
                    let payload = json!({
                        "ok": true,
                        "app": app,
                        "clicked": clicked
                    });
                    Ok(vec![text_content_block(
                        serde_json::to_string_pretty(&payload).unwrap_or_default(),
                    )])
                }
            }
            "desktop_file_dialog" => {
                let app = args
                    .get("app")
                    .and_then(Value::as_str)
                    .ok_or("Missing required argument 'app'")?;
                let paths: Vec<String> = args
                    .get("paths")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let directory = args.get("directory").and_then(Value::as_str);
                let extensions: Vec<String> = args
                    .get("extensions")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let select_folder = args
                    .get("select_folder")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let save_as = args.get("save_as").and_then(Value::as_str);
                let confirm = args
                    .get("confirm")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let confirm_label = args.get("confirm_label").and_then(Value::as_str);

                let res = self.action_ctrl.file_dialog(
                    app,
                    &paths,
                    directory,
                    &extensions,
                    select_folder,
                    save_as,
                    confirm,
                    confirm_label,
                )?;
                Ok(vec![text_content_block(
                    serde_json::to_string_pretty(&res).unwrap_or_default(),
                )])
            }
            "desktop_inspect_ui" => {
                let app = args
                    .get("app")
                    .and_then(Value::as_str)
                    .ok_or("Missing required argument 'app'")?;
                let max_el = args
                    .get("max_elements")
                    .and_then(Value::as_u64)
                    .unwrap_or(80) as usize;
                let inc_static = args
                    .get("include_static_text")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let inc_ocr = args
                    .get("include_ocr")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let res = self
                    .read_ctrl
                    .inspect_ui(app, max_el, inc_static, inc_ocr)?;
                Ok(vec![text_content_block(res.summary)])
            }
            "desktop_find_text" => {
                let app = args
                    .get("app")
                    .and_then(Value::as_str)
                    .ok_or("Missing required argument 'app'")?;
                let query = args
                    .get("query")
                    .and_then(Value::as_str)
                    .ok_or("Missing required argument 'query'")?;
                let mode = args
                    .get("match_mode")
                    .and_then(Value::as_str)
                    .unwrap_or("contains");
                let fuzzy = args.get("fuzzy").and_then(Value::as_bool).unwrap_or(true);
                let use_ocr = args.get("use_ocr").and_then(Value::as_bool).unwrap_or(true);
                let hits = self.read_ctrl.find_text(app, query, mode, fuzzy, use_ocr)?;
                let payload = json!({
                    "app": app,
                    "query": query,
                    "count": hits.len(),
                    "matches": hits
                });
                Ok(vec![text_content_block(
                    serde_json::to_string_pretty(&payload).unwrap_or_default(),
                )])
            }
            "desktop_click_text" => {
                let app = args
                    .get("app")
                    .and_then(Value::as_str)
                    .ok_or("Missing required argument 'app'")?;
                let query = args
                    .get("query")
                    .and_then(Value::as_str)
                    .ok_or("Missing required argument 'query'")?;
                let button = args
                    .get("button")
                    .and_then(Value::as_str)
                    .unwrap_or("left");
                let clicks = args.get("clicks").and_then(Value::as_u64).unwrap_or(1) as u32;
                let occ = args.get("occurrence").and_then(Value::as_u64).unwrap_or(0) as usize;
                let mode = args
                    .get("match_mode")
                    .and_then(Value::as_str)
                    .unwrap_or("contains");
                let fuzzy = args.get("fuzzy").and_then(Value::as_bool).unwrap_or(true);
                let use_ocr = args.get("use_ocr").and_then(Value::as_bool).unwrap_or(true);
                let activate_first = args
                    .get("activate_first")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let snapshot_id = args.get("snapshot_id").and_then(Value::as_str);
                let element_token = args.get("element_token").and_then(Value::as_str);
                let show_hud = args
                    .get("show_hud")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);

                self.action_ctrl.set_hud(show_hud);
                if let Some(tok) = element_token.filter(|s| !s.trim().is_empty()) {
                    let act_res = self.action_ctrl.act_element(
                        if clicks >= 2 { "double_click" } else { "click" },
                        Some(app),
                        Some(tok),
                        snapshot_id,
                        None,
                        None,
                        None,
                        None,
                        None,
                        true,
                    )?;
                    return Ok(vec![text_content_block(
                        serde_json::to_string_pretty(&act_res).unwrap_or_default(),
                    )]);
                }
                if let Some(sid) = snapshot_id.filter(|s| !s.trim().is_empty()) {
                    let target = self.action_ctrl.app(app, false, true)?;
                    let _ = crate::snapshot::global_store()
                        .validate_and_resolve_snapshot(sid, &target.info())?;
                }
                let m = self.action_ctrl.click_text_ex(
                    app, query, button, clicks, occ, mode, fuzzy, use_ocr, activate_first,
                )?;
                Ok(vec![text_content_block(
                    serde_json::to_string_pretty(&m).unwrap_or_default(),
                )])
            }
            "desktop_act" => {
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("click");
                let app = args.get("app").and_then(Value::as_str);
                let element_token = args.get("element_token").and_then(Value::as_str);
                let snapshot_id = args.get("snapshot_id").and_then(Value::as_str);
                let element_id = args
                    .get("element_id")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize);
                let capture_id = args.get("capture_id").and_then(Value::as_str);
                let x = args.get("x").and_then(Value::as_f64);
                let y = args.get("y").and_then(Value::as_f64);
                let value = args.get("value").and_then(Value::as_str);
                let verify = args.get("verify").and_then(Value::as_bool).unwrap_or(true);
                let show_hud = args
                    .get("show_hud")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                self.action_ctrl.set_hud(show_hud);
                let res = self.action_ctrl.act_element(
                    action,
                    app,
                    element_token,
                    snapshot_id,
                    element_id,
                    capture_id,
                    x,
                    y,
                    value,
                    verify,
                )?;
                Ok(vec![text_content_block(
                    serde_json::to_string_pretty(&res).unwrap_or_default(),
                )])
            }
            "desktop_browser" => {
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("targets");
                let app = args.get("app").and_then(Value::as_str);
                let port = args
                    .get("port")
                    .and_then(Value::as_u64)
                    .and_then(|p| u16::try_from(p).ok());
                let ws_url = args.get("ws_url").and_then(Value::as_str);
                let grant_existing = args
                    .get("grant_existing_profile")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let url_contains = args.get("url_contains").and_then(Value::as_str);
                let title_contains = args.get("title_contains").and_then(Value::as_str);
                let url = args.get("url").and_then(Value::as_str);
                let selector = args.get("selector").and_then(Value::as_str);
                let text = args.get("text").and_then(Value::as_str);
                let value = args.get("value").and_then(Value::as_str);
                let expression = args.get("expression").and_then(Value::as_str);
                let allow_eval = args
                    .get("allow_eval")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let max_elements = args
                    .get("max_elements")
                    .and_then(Value::as_u64)
                    .unwrap_or(80) as usize;
                let res = self.action_ctrl.browser_action(
                    action,
                    app,
                    port,
                    ws_url,
                    grant_existing,
                    url_contains,
                    title_contains,
                    url,
                    selector,
                    text,
                    value,
                    expression,
                    allow_eval,
                    max_elements,
                )?;
                Ok(vec![text_content_block(
                    serde_json::to_string_pretty(&res).unwrap_or_default(),
                )])
            }
            "desktop_wait_text" => {
                let app = args
                    .get("app")
                    .and_then(Value::as_str)
                    .ok_or("Missing required argument 'app'")?;
                let query = args
                    .get("query")
                    .and_then(Value::as_str)
                    .ok_or("Missing required argument 'query'")?;
                let timeout = args.get("timeout").and_then(Value::as_f64).unwrap_or(8.0);
                let poll = args
                    .get("poll_interval")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.3);
                let mode = args
                    .get("match_mode")
                    .and_then(Value::as_str)
                    .unwrap_or("contains");
                let fuzzy = args.get("fuzzy").and_then(Value::as_bool).unwrap_or(true);
                let use_ocr = args.get("use_ocr").and_then(Value::as_bool).unwrap_or(true);
                let m = self
                    .read_ctrl
                    .wait_text(app, query, timeout, poll, mode, fuzzy, use_ocr)?;
                Ok(vec![text_content_block(
                    serde_json::to_string_pretty(&m).unwrap_or_default(),
                )])
            }
            "desktop_screenshot" => {
                let app_opt = args.get("app").and_then(Value::as_str).filter(|s| !s.is_empty());
                let wid_opt = args.get("window_id").and_then(Value::as_u64);
                let som = args
                    .get("annotate_som")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let grid = args
                    .get("annotate_grid")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let grid_step = args
                    .get("grid_step")
                    .and_then(Value::as_i64)
                    .unwrap_or(100) as i32;
                let skip_unchanged = args
                    .get("skip_if_unchanged")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let diff_thresh = args
                    .get("diff_threshold")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.4);
                let max_width = args
                    .get("max_width")
                    .and_then(Value::as_u64)
                    .unwrap_or(1440) as u32;

                let (img, cache_key, meta_text) = if let Some(app_name) = app_opt {
                    let mut target = self.read_ctrl.app(app_name, false, true)?;
                    let raw = target.screenshot()?;
                    let key = format!("win:{}", target.window_id);
                    if skip_unchanged {
                        let (same, diff) = self.read_ctrl.check_frame_unchanged(&key, &raw, diff_thresh);
                        if same {
                            return Ok(vec![text_content_block(format!(
                                "Unchanged window screenshot skipped ({}, wid={}, diff={diff:.4}% <= {diff_thresh}%)",
                                target.owner, target.window_id
                            ))]);
                        }
                    } else {
                        let _ = self.read_ctrl.check_frame_unchanged(&key, &raw, -1.0);
                    }
                    let mut out_img = raw;
                    let cap_id = crate::snapshot::global_store()
                        .record_window_capture(&target.info(), (out_img.width(), out_img.height()));
                    let logical = Some((target.bounds.width, target.bounds.height));
                    let mut summary = format!(
                        "Captured window \"{}\" (wid={}, pid={}, logical {}x{}, image {}x{}) [capture_id={}]",
                        target.owner,
                        target.window_id,
                        target.pid,
                        target.bounds.width,
                        target.bounds.height,
                        out_img.width(),
                        out_img.height(),
                        cap_id
                    );
                    if som {
                        let els = target.elements(120, false);
                        out_img = draw_set_of_marks(&out_img, &els, logical);
                        summary.push('\n');
                        summary.push_str(&crate::vision_tools::format_elements_table(&els, 80));
                    }
                    if grid {
                        out_img = draw_coordinate_grid(&out_img, logical, grid_step);
                        summary.push_str(&format!(
                            "\n[Coordinate Grid: step={} logical window px — pass grid numbers directly to desktop_draw / click / drag_to]",
                            grid_step.clamp(25, 500)
                        ));
                    }
                    (out_img, key, summary)
                } else if let Some(wid) = wid_opt {
                    let raw = self.read_ctrl.screenshot_window(wid)?;
                    let key = format!("win:{wid}");
                    if skip_unchanged {
                        let (same, diff) = self.read_ctrl.check_frame_unchanged(&key, &raw, diff_thresh);
                        if same {
                            return Ok(vec![text_content_block(format!(
                                "Unchanged window screenshot skipped (wid={wid}, diff={diff:.4}% <= {diff_thresh}%)"
                            ))]);
                        }
                    } else {
                        let _ = self.read_ctrl.check_frame_unchanged(&key, &raw, -1.0);
                    }
                    let win_info = self
                        .read_ctrl
                        .list_windows(false)
                        .into_iter()
                        .find(|w| w.window_id == wid);
                    let logical = win_info.as_ref().map(|w| (w.bounds.width, w.bounds.height));
                    let mut out_img = raw;
                    let cap_id = if let Some(ref w) = win_info {
                        crate::snapshot::global_store()
                            .record_window_capture(w, (out_img.width(), out_img.height()))
                    } else {
                        crate::snapshot::global_store().record_desktop_capture(
                            None,
                            self.read_ctrl.screen_size(),
                            (out_img.width(), out_img.height()),
                        )
                    };
                    let mut meta = format!(
                        "Captured window wid={wid} ({}x{}) [capture_id={}]",
                        out_img.width(),
                        out_img.height(),
                        cap_id
                    );
                    if grid {
                        out_img = draw_coordinate_grid(&out_img, logical, grid_step);
                        meta.push_str(&format!(
                            "\n[Coordinate Grid: step={} logical window px — pass grid numbers directly to desktop_draw / click / drag_to]",
                            grid_step.clamp(25, 500)
                        ));
                    }
                    (out_img, key, meta)
                } else {
                    let region = args.get("region").and_then(Value::as_array).and_then(|arr| {
                        if arr.len() == 4 {
                            Some(Bounds {
                                x: arr[0].as_i64()? as i32,
                                y: arr[1].as_i64()? as i32,
                                width: arr[2].as_i64()? as i32,
                                height: arr[3].as_i64()? as i32,
                            })
                        } else {
                            None
                        }
                    });
                    let raw = self.read_ctrl.screenshot(region)?;
                    let key = match region {
                        Some(r) => format!("region:{},{},{},{}", r.x, r.y, r.width, r.height),
                        None => "screen:full".to_string(),
                    };
                    if skip_unchanged {
                        let (same, diff) = self.read_ctrl.check_frame_unchanged(&key, &raw, diff_thresh);
                        if same {
                            return Ok(vec![text_content_block(format!(
                                "Unchanged desktop screenshot skipped ({key}, diff={diff:.4}% <= {diff_thresh}%)"
                            ))]);
                        }
                    } else {
                        let _ = self.read_ctrl.check_frame_unchanged(&key, &raw, -1.0);
                    }
                    let logical = match region {
                        Some(r) => Some((r.width, r.height)),
                        None => Some(self.read_ctrl.screen_size()),
                    };
                    let mut out_img = raw;
                    let cap_id = crate::snapshot::global_store().record_desktop_capture(
                        region,
                        self.read_ctrl.screen_size(),
                        (out_img.width(), out_img.height()),
                    );
                    let mut meta = format!(
                        "Captured desktop {key} ({}x{}) [capture_id={}]",
                        out_img.width(),
                        out_img.height(),
                        cap_id
                    );
                    if grid {
                        out_img = draw_coordinate_grid(&out_img, logical, grid_step);
                        meta.push_str(&format!(
                            "\n[Coordinate Grid: step={} logical screen px — pass grid numbers directly to desktop_draw / click / drag_to]",
                            grid_step.clamp(25, 500)
                        ));
                    }
                    (out_img, key, meta)
                };

                let _ = cache_key;
                let img_block = image_content_block(&img, max_width)?;
                Ok(vec![text_content_block(meta_text), img_block])
            }
            "desktop_draw" => {
                let default_shape = if args.get("items").is_some() || args.get("strokes").is_some() {
                    "batch"
                } else {
                    "path"
                };
                let shape = args
                    .get("shape")
                    .and_then(Value::as_str)
                    .unwrap_or(default_shape);
                let strokes = generate_shape_strokes(shape, args)?;
                let default_dur = if strokes.len() > 1 {
                    ((strokes.len() as f64) * 0.28).clamp(0.32, 10.0)
                } else {
                    0.32
                };
                let duration = args.get("duration").and_then(Value::as_f64).unwrap_or(default_dur);
                let button = args.get("button").and_then(Value::as_str).unwrap_or("left");
                let modifiers: Vec<String> = args
                    .get("modifiers")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let capture_id = args.get("capture_id").and_then(Value::as_str);
                let show_hud = args
                    .get("show_hud")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                self.action_ctrl.set_hud(show_hud);

                let app_opt = args.get("app").and_then(Value::as_str).filter(|s| !s.is_empty());
                let (samples, target_label) = if let Some(app_name) = app_opt {
                    let mut target = self.action_ctrl.app(app_name, false, true)?;
                    self.action_ctrl
                        .validate_optional_capture(capture_id, Some(&target.info()))?;
                    let n = target.draw_strokes(&strokes, duration, button, &modifiers, None)?;
                    (n, target.owner)
                } else {
                    self.action_ctrl.validate_optional_capture(capture_id, None)?;
                    let n = self.action_ctrl.draw_strokes(&strokes, duration, button, &modifiers, None)?;
                    (n, "screen".to_string())
                };
                let payload = json!({
                    "app": target_label,
                    "shape": shape,
                    "strokes": strokes.len(),
                    "samples_emitted": samples,
                    "modifiers": modifiers
                });
                Ok(vec![text_content_block(
                    serde_json::to_string_pretty(&payload).unwrap_or_default(),
                )])
            }
            "desktop_batch" => {
                let steps = args
                    .get("steps")
                    .and_then(Value::as_array)
                    .ok_or("Missing required array argument 'steps'")?;
                let default_app = args.get("app").and_then(Value::as_str);
                let show_hud = args
                    .get("show_hud")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                self.action_ctrl.set_hud(show_hud);
                let out = execute_batch(&self.action_ctrl, steps, default_app)?;
                let mut content = Vec::new();
                let summary = if out.logs.is_empty() {
                    "Batch completed (0 log lines)".to_string()
                } else {
                    out.logs.join("\n")
                };
                content.push(text_content_block(summary));
                for (_label, img) in out.images {
                    content.push(image_content_block(&img, 1440)?);
                }
                Ok(content)
            }
            "desktop_exec" => {
                let code = args
                    .get("code")
                    .and_then(Value::as_str)
                    .ok_or("Missing required argument 'code'")?;
                let sid = args
                    .get("session_id")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                let show_hud = args
                    .get("show_hud")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let out = self.sessions.exec(sid, code, show_hud)?;
                let mut parts = Vec::new();
                if !out.logs.is_empty() {
                    parts.push(out.logs.join("\n"));
                }
                if let Some(res) = out.result {
                    parts.push(format!("=> {res}"));
                }
                let txt = if parts.is_empty() {
                    "(ok)".to_string()
                } else {
                    parts.join("\n")
                };
                let mut content = vec![text_content_block(txt)];
                for (_label, img) in out.images {
                    content.push(image_content_block(&img, 1440)?);
                }
                Ok(content)
            }
            "desktop_close_session" => {
                let sid = args
                    .get("session_id")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                let existed = self.sessions.close(sid);
                Ok(vec![text_content_block(
                    json!({ "session_id": sid, "closed": existed }).to_string(),
                )])
            }
            other => Err(format!("Unknown MCP tool: {other}")),
        }
    }
}

pub fn run_mcp_server() -> Result<(), String> {
    crate::policy::init_global_policy()?;
    updater::cleanup_old_binaries();
    let state = McpState::new();
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                let _ = writeln!(out, "{err_resp}");
                let _ = out.flush();
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // JSON-RPC notifications have no "id" and must not receive a response
        if id.is_none() {
            continue;
        }
        let id_val = id.unwrap();

        let response = match method {
            "initialize" => {
                let client_ver = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("2024-11-05");
                json!({
                    "jsonrpc": "2.0",
                    "id": id_val,
                    "result": {
                        "protocolVersion": client_ver,
                        "capabilities": {
                            "tools": {},
                            "resources": {}
                        },
                        "serverInfo": {
                            "name": "computer-use",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }
                })
            }
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": {}
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": {
                    "tools": tool_definitions()
                }
            }),
            "resources/list" => json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": {
                    "resources": [
                        {
                            "uri": DASHBOARD_URI,
                            "name": "Computer Use 控制台",
                            "description": "Computer Use 版本检查、一键热升级、系统权限与 HUD 状态控制台",
                            "mimeType": DASHBOARD_MIME,
                            "_meta": {
                                "ui": {
                                    "prefersBorder": false
                                }
                            }
                        }
                    ]
                }
            }),
            "resources/read" => {
                let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
                if uri == DASHBOARD_URI {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id_val,
                        "result": {
                            "contents": [
                                {
                                    "uri": DASHBOARD_URI,
                                    "mimeType": DASHBOARD_MIME,
                                    "text": load_dashboard_html(),
                                    "_meta": {
                                        "ui": {
                                            "prefersBorder": false
                                        }
                                    }
                                }
                            ]
                        }
                    })
                } else {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id_val,
                        "error": {
                            "code": -32002,
                            "message": format!("Resource not found: {uri}")
                        }
                    })
                }
            }
            "tools/call" => {
                let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let tool_args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                match state.call_tool(tool_name, &tool_args) {
                    Ok(tool_out) => {
                        let mut res_obj = json!({
                            "content": tool_out.content,
                            "isError": false
                        });
                        if let Some(sc) = tool_out.structured_content {
                            res_obj["structuredContent"] = sc;
                        }
                        json!({
                            "jsonrpc": "2.0",
                            "id": id_val,
                            "result": res_obj
                        })
                    }
                    Err(err_msg) => {
                        let mut res_obj = json!({
                            "content": [text_content_block(&err_msg)],
                            "isError": true
                        });
                        if let Some(refusal_sc) = crate::refusal::parse_refusal_json(&err_msg) {
                            res_obj["structuredContent"] = refusal_sc;
                        }
                        json!({
                            "jsonrpc": "2.0",
                            "id": id_val,
                            "result": res_obj
                        })
                    }
                }
            }
            other => json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {other}")
                }
            }),
        };

        writeln!(out, "{response}").map_err(|e| format!("stdout write failed: {e}"))?;
        out.flush().map_err(|e| format!("stdout flush failed: {e}"))?;
    }

    Ok(())
}
