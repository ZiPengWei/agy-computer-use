"""Cross-platform Stdio MCP server exposing direct desktop computer-use tools.

Runs inside the Antigravity `computer-use` plugin on macOS and Windows so any
conversation can directly capture screenshots, inspect windows, check
permissions, and execute persistent Python desktop automation (`pyautogui` /
`desktop`).
"""

from __future__ import annotations

import base64
import io
import json
import logging
import sys
import time
from pathlib import Path
from typing import Any

import mcp.types as mcp_types
from mcp.server.fastmcp import FastMCP

from .desktop_service import DesktopSessionManager
from .platform_desktop import (
    check_platform_permissions,
    create_desktop,
    current_platform_name,
)

# Keep stdout strictly pure MCP JSON-RPC.
logging.basicConfig(stream=sys.stderr, level=logging.WARNING)

PLUGIN_ROOT = Path(__file__).resolve().parent.parent
SCREENSHOT_ROOT = PLUGIN_ROOT / "output" / "screenshots"

mcp = FastMCP("computer-use")
_session_manager = DesktopSessionManager(exec_timeout=60.0, session_ttl=3600.0)
_desktop = create_desktop(failsafe=True, pause=0.05, show_hud=False)


def _save_png_bytes(session_id: str, turn: int, idx: int, png_bytes: bytes) -> str:
    target_dir = SCREENSHOT_ROOT / session_id
    target_dir.mkdir(parents=True, exist_ok=True)
    out_path = target_dir / f"turn-{turn:02d}-img-{idx:02d}.png"
    out_path.write_bytes(png_bytes)
    return str(out_path)


@mcp.tool()
async def desktop_permissions(request_prompt: bool = False) -> str:
    """Check (or request on macOS) desktop screen capture and input permissions."""
    perms = check_platform_permissions(prompt=request_prompt)
    w, h = _desktop.size()
    plat = current_platform_name()
    result: dict[str, Any] = {
        "platform": plat,
        "permissions": perms,
        "screen_size": {"width": w, "height": h},
        "active_app": _desktop.active_app(),
        "ready_for_full_control": bool(perms["screen_recording"] and perms["accessibility"]),
    }
    if plat == "macos" and not result["ready_for_full_control"]:
        result["setup_hint"] = (
            "请在 macOS「系统设置 -> 隐私与安全性」中分别打开「屏幕录制」与「辅助功能」，"
            "勾选 Antigravity 后即可查看完整应用窗口内容并执行鼠标/键盘操作。"
        )
    return json.dumps(result, ensure_ascii=False, indent=2)


@mcp.tool()
async def desktop_windows(on_screen_only: bool = True) -> str:
    """List visible desktop windows (owner, title, bounds, pid) and the active app."""
    w, h = _desktop.size()
    cx, cy = _desktop.position()
    result = {
        "platform": current_platform_name(),
        "screen_size": {"width": w, "height": h},
        "cursor": {"x": cx, "y": cy},
        "active_app": _desktop.active_app(),
        "windows": _desktop.list_windows(on_screen_only=on_screen_only),
    }
    return json.dumps(result, ensure_ascii=False, indent=2)


@mcp.tool()
async def desktop_screenshot(
    region: list[int] | None = None,
) -> list[mcp_types.TextContent | mcp_types.ImageContent]:
    """Capture the live desktop (or [x, y, width, height] region) and return PNG + metadata."""
    reg_tuple: tuple[int, int, int, int] | None = None
    if region is not None:
        if len(region) != 4:
            raise ValueError("region must be a 4-integer list: [x, y, width, height].")
        reg_tuple = (int(region[0]), int(region[1]), int(region[2]), int(region[3]))

    img = _desktop.screenshot(region=reg_tuple)
    buf = io.BytesIO()
    img.save(buf, format="PNG")
    png_bytes = buf.getvalue()
    b64 = base64.b64encode(png_bytes).decode("ascii")

    out_dir = SCREENSHOT_ROOT / "mcp-quick"
    out_dir.mkdir(parents=True, exist_ok=True)
    out_path = out_dir / f"shot-{int(time.time() * 1000)}.png"
    out_path.write_bytes(png_bytes)

    lw, lh = _desktop.size()
    cx, cy = _desktop.position()
    meta = {
        "platform": current_platform_name(),
        "path": str(out_path),
        "image_size": {"width": img.width, "height": img.height},
        "logical_screen_size": {"width": lw, "height": lh},
        "cursor": {"x": cx, "y": cy},
        "active_app": _desktop.active_app(),
        "permissions": check_platform_permissions(prompt=False),
    }
    return [
        mcp_types.TextContent(type="text", text=json.dumps(meta, ensure_ascii=False, indent=2)),
        mcp_types.ImageContent(type="image", data=b64, mimeType="image/png"),
    ]


@mcp.tool()
async def desktop_exec(
    code: str,
    session_id: str = "desktop",
) -> list[mcp_types.TextContent | mcp_types.ImageContent]:
    """Run Python directly on the live computer desktop in a persistent session.

    Variables persist across calls in `globals()` for the same `session_id`.
    Available objects: `pyautogui`, `desktop`, `time`, `os`, `subprocess`,
    `json`, `Path`, `Image`, `log(value)`, and `display(PIL_image)`.
    The live app-control badge and 60 FPS smooth simulated mouse cursor are
    enabled automatically (excluded from screenshots); toggle with
    `desktop.set_hud(False)` or `desktop.SMOOTH_MOVE = False` / `duration=0`.
    Keep `pyautogui.FAILSAFE = True` enabled.
    """
    result = await _session_manager.execute(session_id, code)
    meta = result.get("meta") or {}
    turn = int(meta.get("turn") or 1)

    texts: list[str] = []
    images_out: list[mcp_types.ImageContent] = []
    saved_paths: list[dict[str, Any]] = []
    img_meta_list = meta.get("images") or []

    img_idx = 0
    for item in result.get("output") or []:
        if item.get("type") == "input_text":
            texts.append(str(item.get("text", "")))
        elif item.get("type") == "input_image":
            image_url = str(item.get("image_url", ""))
            b64 = image_url.split(",", 1)[1] if "," in image_url else image_url
            png_bytes = base64.b64decode(b64)
            img_idx += 1
            saved_path = _save_png_bytes(session_id, turn, img_idx, png_bytes)
            dims = img_meta_list[img_idx - 1] if img_idx - 1 < len(img_meta_list) else {}
            saved_paths.append(
                {
                    "path": saved_path,
                    "width": dims.get("width"),
                    "height": dims.get("height"),
                    "detail": "original",
                }
            )
            images_out.append(
                mcp_types.ImageContent(type="image", data=b64, mimeType="image/png")
            )

    summary = {
        "session_id": result.get("session_id", session_id),
        "platform": meta.get("platform"),
        "turn": turn,
        "is_error": bool(result.get("is_error", False)),
        "screen_size": meta.get("screen_size"),
        "cursor": meta.get("cursor"),
        "active_app": meta.get("active_app"),
        "permissions": meta.get("permissions"),
        "texts": texts,
        "screenshots": saved_paths,
    }
    return [
        mcp_types.TextContent(type="text", text=json.dumps(summary, ensure_ascii=False, indent=2)),
        *images_out,
    ]


@mcp.tool()
async def desktop_close_session(session_id: str = "desktop") -> str:
    """Close and clear a persistent desktop Python session."""
    closed = await _session_manager.close_session(session_id)
    return json.dumps({"closed": closed, "session_id": session_id}, ensure_ascii=False)


def main() -> None:
    mcp.run(transport="stdio")


if __name__ == "__main__":
    main()
