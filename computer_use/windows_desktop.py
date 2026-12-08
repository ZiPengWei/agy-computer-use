"""Direct Windows desktop controller built on native Win32 ctypes and Pillow.

Supports non-intrusive background control by default (`USE_PHYSICAL_MOUSE = False`):
  - Posts mouse/keyboard/Unicode events directly to target HWNDs via `PostMessageW`
    without moving the user's physical mouse cursor or stealing foreground focus.
  - Captures background/occluded windows directly via Win32 `PrintWindow`.
  - Supports simultaneous multi-app collaborative workflows via `desktop.app(...)` / `desktop.apps(...)`.
"""

from __future__ import annotations

import ctypes
import ctypes.wintypes as wintypes
import math
import os
import subprocess
import sys
import time
from typing import Any

from PIL import Image, ImageGrab

from .app_target import AppTarget
from .hud import HudClient
from .macos_desktop import FailSafeException
from .windows_uia import is_zero_uia_window, win_scan_window_elements

WIN_VK_CODES: dict[str, int] = {
    "backspace": 0x08, "tab": 0x09, "return": 0x0D, "enter": 0x0D,
    "shift": 0x10, "shiftleft": 0xA0, "shiftright": 0xA1,
    "ctrl": 0x11, "control": 0x11, "ctrlleft": 0xA2, "ctrlright": 0xA3,
    "alt": 0x12, "option": 0x12, "altleft": 0xA4, "altright": 0xA5,
    "capslock": 0x14, "esc": 0x1B, "escape": 0x1B, "space": 0x20,
    "pageup": 0x21, "pgup": 0x21, "pagedown": 0x22, "pgdn": 0x22,
    "end": 0x23, "home": 0x24,
    "left": 0x25, "up": 0x26, "right": 0x27, "down": 0x28,
    "delete": 0x2E, "del": 0x2E, "forwarddelete": 0x2E,
    "win": 0x5B, "super": 0x5B, "command": 0x5B, "cmd": 0x5B,
    "f1": 0x70, "f2": 0x71, "f3": 0x72, "f4": 0x73, "f5": 0x74, "f6": 0x75,
    "f7": 0x76, "f8": 0x77, "f9": 0x78, "f10": 0x79, "f11": 0x7A, "f12": 0x7B,
    ";": 0xBA, "=": 0xBB, ",": 0xBC, "-": 0xBD, ".": 0xBE, "/": 0xBF,
    "`": 0xC0, "[": 0xDB, "\\": 0xDC, "]": 0xDD, "'": 0xDE,
}
for _c in "abcdefghijklmnopqrstuvwxyz":
    WIN_VK_CODES[_c] = ord(_c.upper())
for _d in "0123456789":
    WIN_VK_CODES[_d] = ord(_d)

MOUSEEVENTF_LEFTDOWN = 0x0002
MOUSEEVENTF_LEFTUP = 0x0004
MOUSEEVENTF_RIGHTDOWN = 0x0008
MOUSEEVENTF_RIGHTUP = 0x0010
MOUSEEVENTF_MIDDLEDOWN = 0x0020
MOUSEEVENTF_MIDDLEUP = 0x0040
MOUSEEVENTF_WHEEL = 0x0800
MOUSEEVENTF_HWHEEL = 0x01000
KEYEVENTF_KEYUP = 0x0002
KEYEVENTF_UNICODE = 0x0004
INPUT_KEYBOARD = 1

# Win32 PostMessage constants for zero-cursor-hijack background input
WM_MOUSEMOVE = 0x0200
WM_LBUTTONDOWN = 0x0201
WM_LBUTTONUP = 0x0202
WM_LBUTTONDBLCLK = 0x0203
WM_RBUTTONDOWN = 0x0204
WM_RBUTTONUP = 0x0205
WM_MBUTTONDOWN = 0x0207
WM_MBUTTONUP = 0x0208
WM_MOUSEWHEEL = 0x020A
WM_MOUSEHWHEEL = 0x020E
WM_KEYDOWN = 0x0100
WM_KEYUP = 0x0101
WM_CHAR = 0x0102
MK_LBUTTON = 0x0001
MK_RBUTTON = 0x0002
MK_MBUTTON = 0x0010
PW_RENDERFULLCONTENT = 0x00000002
BI_RGB = 0
DIB_RGB_COLORS = 0


class _KEYBDINPUT(ctypes.Structure):
    _fields_ = [
        ("wVk", wintypes.WORD),
        ("wScan", wintypes.WORD),
        ("dwFlags", wintypes.DWORD),
        ("time", wintypes.DWORD),
        ("dwExtraInfo", ctypes.c_size_t),
    ]


class _MOUSEINPUT(ctypes.Structure):
    _fields_ = [
        ("dx", wintypes.LONG),
        ("dy", wintypes.LONG),
        ("mouseData", wintypes.DWORD),
        ("dwFlags", wintypes.DWORD),
        ("time", wintypes.DWORD),
        ("dwExtraInfo", ctypes.c_size_t),
    ]


class _INPUT_UNION(ctypes.Union):
    _fields_ = [("ki", _KEYBDINPUT), ("mi", _MOUSEINPUT)]


class _INPUT(ctypes.Structure):
    _anonymous_ = ("_union",)
    _fields_ = [("type", wintypes.DWORD), ("_union", _INPUT_UNION)]


class _BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wintypes.DWORD),
        ("biWidth", wintypes.LONG),
        ("biHeight", wintypes.LONG),
        ("biPlanes", wintypes.WORD),
        ("biBitCount", wintypes.WORD),
        ("biCompression", wintypes.DWORD),
        ("biSizeImage", wintypes.DWORD),
        ("biXPelsPerMeter", wintypes.LONG),
        ("biYPelsPerMeter", wintypes.LONG),
        ("biClrUsed", wintypes.DWORD),
        ("biClrImportant", wintypes.DWORD),
    ]


class _BITMAPINFO(ctypes.Structure):
    _fields_ = [("bmiHeader", _BITMAPINFOHEADER), ("bmiColors", wintypes.DWORD * 3)]


def _make_lparam(x: int, y: int) -> int:
    return ((int(y) & 0xFFFF) << 16) | (int(x) & 0xFFFF)


def _rect_intersection_area(a: dict[str, int], b: dict[str, int]) -> float:
    x1 = max(a["x"], b["x"])
    y1 = max(a["y"], b["y"])
    x2 = min(a["x"] + a["width"], b["x"] + b["width"])
    y2 = min(a["y"] + a["height"], b["y"] + b["height"])
    if x2 <= x1 or y2 <= y1:
        return 0.0
    return float((x2 - x1) * (y2 - y1))


def check_windows_permissions(*, prompt: bool = False) -> dict[str, bool]:
    """Windows desktop sessions allow screen capture & input without macOS TCC prompts."""
    _ = prompt
    return {"screen_recording": True, "accessibility": True}


class WindowsDesktop:
    """Direct Windows desktop controller with background PostMessage & PrintWindow support."""

    def __init__(
        self,
        *,
        failsafe: bool = True,
        pause: float = 0.05,
        show_hud: bool = True,
        smooth_move: bool = True,
        use_physical_mouse: bool = False,
    ) -> None:
        if sys.platform != "win32":
            raise RuntimeError("WindowsDesktop can only be instantiated on Windows.")
        self.FAILSAFE = failsafe
        self.PAUSE = pause
        self.SMOOTH_MOVE = bool(smooth_move)
        self.USE_PHYSICAL_MOUSE = bool(use_physical_mouse)
        self._show_hud = bool(show_hud)
        self._hud = HudClient(enabled=self._show_hud)
        self._target_app = ""
        self._target_window_id = 0
        self._last_screenshot_size: tuple[int, int] | None = None
        self._virtual_pos: tuple[float, float] | None = None
        self._window_cursors: dict[int, tuple[float, float]] = {}
        self._user32 = ctypes.windll.user32  # type: ignore[attr-defined]
        self._gdi32 = ctypes.windll.gdi32  # type: ignore[attr-defined]
        try:
            ctypes.windll.shcore.SetProcessDpiAwareness(2)  # type: ignore[attr-defined]
        except Exception:
            try:
                self._user32.SetProcessDPIAware()
            except Exception:
                pass

    @property
    def SHOW_HUD(self) -> bool:
        return self._show_hud

    @SHOW_HUD.setter
    def SHOW_HUD(self, value: bool) -> None:
        self.set_hud(bool(value))

    def set_hud(self, enabled: bool = True) -> None:
        self._show_hud = bool(enabled)
        self._hud.enabled = self._show_hud
        if not self._show_hud:
            self._hud.clear()

    def clear_hud(self, *, app: str | None = None, window_id: int | None = None) -> None:
        self._hud.clear(app=app, window_id=window_id)

    def set_target_app(self, app_name: str, action: str | None = None) -> None:
        self._target_app = app_name.strip()
        win = self.resolve_app_window(self._target_app) if self._target_app else None
        if win is not None:
            self._target_window_id = int(win["window_id"])
            self._target_app = str(win["owner"] or self._target_app)
        if self._show_hud and self._target_app:
            self._hud.focus_app(
                self._target_app,
                action=action,
                bounds=win["bounds"] if win else None,
                window_id=win["window_id"] if win else None,
                pid=win["pid"] if win else None,
            )

    def check_permissions(self, *, prompt: bool = False) -> dict[str, bool]:
        return check_windows_permissions(prompt=prompt)

    def size(self) -> tuple[int, int]:
        return int(self._user32.GetSystemMetrics(0)), int(self._user32.GetSystemMetrics(1))

    def physical_position(self) -> tuple[int, int]:
        pt = wintypes.POINT()
        self._user32.GetCursorPos(ctypes.byref(pt))
        return int(pt.x), int(pt.y)

    def position(self) -> tuple[int, int]:
        if self.USE_PHYSICAL_MOUSE:
            return self.physical_position()
        if self._virtual_pos is None:
            px, py = self.physical_position()
            self._virtual_pos = (float(px), float(py))
        return int(round(self._virtual_pos[0])), int(round(self._virtual_pos[1]))

    def _check_failsafe(self) -> None:
        if not self.FAILSAFE:
            return
        x, y = self.physical_position()
        if x <= 4 and y <= 4:
            raise FailSafeException(
                "Fail-safe triggered: physical mouse cursor is in the top-left corner (0, 0)."
            )

    def _pause(self) -> None:
        if self.PAUSE > 0:
            time.sleep(self.PAUSE)

    def to_logical_xy(self, x: float, y: float) -> tuple[int, int]:
        lw, lh = self.size()
        sw, sh = self._last_screenshot_size or (lw, lh)
        if sw > 0 and sh > 0 and (sw != lw or sh != lh):
            return int(round(float(x) * lw / sw)), int(round(float(y) * lh / sh))
        return int(round(float(x))), int(round(float(y)))

    def _auto_move_duration(
        self,
        sx: float,
        sy: float,
        tx: float,
        ty: float,
        duration: float | None,
    ) -> float:
        if duration is not None:
            return max(0.0, float(duration))
        if not self.SMOOTH_MOVE:
            return 0.0
        dist = math.hypot(tx - sx, ty - sy)
        if dist < 6.0:
            return 0.04
        return min(0.55, max(0.18, dist / 2400.0))

    def screenshot(
        self,
        region: tuple[int, int, int, int] | None = None,
    ) -> Image.Image:
        bbox = None
        if region is not None:
            rx, ry, rw, rh = region
            bbox = (int(rx), int(ry), int(rx + rw), int(ry + rh))
        img = ImageGrab.grab(bbox=bbox)
        if region is None:
            self._last_screenshot_size = (img.width, img.height)
        return img

    def screenshot_window(self, window_id_or_app: int | str) -> Image.Image:
        """Capture a specific Windows HWND via PrintWindow even when covered in background."""
        win = self.resolve_app_window(window_id_or_app)
        if win is None:
            raise RuntimeError(f"Window not found for {window_id_or_app!r}")
        hwnd = int(win["window_id"])
        b = win["bounds"]
        w, h = max(1, int(b["width"])), max(1, int(b["height"]))

        hwnd_dc = self._user32.GetWindowDC(hwnd)
        mem_dc = self._gdi32.CreateCompatibleDC(hwnd_dc)
        bmp = self._gdi32.CreateCompatibleBitmap(hwnd_dc, w, h)
        old_bmp = self._gdi32.SelectObject(mem_dc, bmp)
        try:
            ok = self._user32.PrintWindow(hwnd, mem_dc, PW_RENDERFULLCONTENT)
            if not ok:
                ok = self._user32.PrintWindow(hwnd, mem_dc, 0)
            if ok:
                bmi = _BITMAPINFO()
                bmi.bmiHeader.biSize = ctypes.sizeof(_BITMAPINFOHEADER)
                bmi.bmiHeader.biWidth = w
                bmi.bmiHeader.biHeight = -h  # top-down DIB
                bmi.bmiHeader.biPlanes = 1
                bmi.bmiHeader.biBitCount = 32
                bmi.bmiHeader.biCompression = BI_RGB
                buf = ctypes.create_string_buffer(w * h * 4)
                rows = self._gdi32.GetDIBits(mem_dc, bmp, 0, h, buf, ctypes.byref(bmi), DIB_RGB_COLORS)
                if rows > 0:
                    return Image.frombuffer("RGBA", (w, h), buf.raw, "raw", "BGRA", 0, 1).convert("RGB")
        finally:
            self._gdi32.SelectObject(mem_dc, old_bmp)
            self._gdi32.DeleteObject(bmp)
            self._gdi32.DeleteDC(mem_dc)
            self._user32.ReleaseDC(hwnd, hwnd_dc)

        return self.screenshot(region=(b["x"], b["y"], w, h))

    def list_windows(self, *, on_screen_only: bool = True) -> list[dict[str, Any]]:
        results: list[dict[str, Any]] = []
        enum_proc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

        def _callback(hwnd: int, _lparam: int) -> bool:
            if on_screen_only and (not self._user32.IsWindowVisible(hwnd) or self._user32.IsIconic(hwnd)):
                return True
            length = self._user32.GetWindowTextLengthW(hwnd)
            if length <= 0:
                return True
            buf = ctypes.create_unicode_buffer(length + 1)
            self._user32.GetWindowTextW(hwnd, buf, length + 1)
            if buf.value == "Computer Use HUD":
                return True
            rect = wintypes.RECT()
            self._user32.GetWindowRect(hwnd, ctypes.byref(rect))
            width = rect.right - rect.left
            height = rect.bottom - rect.top
            if width <= 0 or height <= 0:
                return True
            pid = wintypes.DWORD()
            self._user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
            results.append(
                {
                    "window_id": int(hwnd),
                    "owner": buf.value,
                    "pid": int(pid.value),
                    "title": buf.value,
                    "layer": 0,
                    "bounds": {
                        "x": int(rect.left),
                        "y": int(rect.top),
                        "width": int(width),
                        "height": int(height),
                    },
                }
            )
            return True

        self._user32.EnumWindows(enum_proc(_callback), 0)

        front_boxes: list[dict[str, int]] = []
        for idx, w in enumerate(results):
            w["z_index"] = idx
            b = w["bounds"]
            area = float(max(1, b["width"] * b["height"]))
            w["occluded"] = any(_rect_intersection_area(b, fb) / area > 0.05 for fb in front_boxes)
            if b["width"] >= 50 and b["height"] >= 40:
                front_boxes.append(b)
        return results

    def resolve_app_window(self, query: str | int) -> dict[str, Any] | None:
        wins = self.list_windows(on_screen_only=True)
        if isinstance(query, int) or (isinstance(query, str) and query.strip().isdigit()):
            target_id = int(query)
            return next((w for w in wins if int(w["window_id"]) == target_id), None)
        q = str(query or "").strip().lower()
        if not q:
            return None
        for w in wins:
            if q in str(w.get("title", "")).lower():
                return w
        return None

    def app(
        self,
        query: str | int,
        *,
        launch: bool = True,
        background: bool = True,
    ) -> AppTarget:
        return AppTarget(self, query, launch=launch, background=background)

    def apps(
        self,
        *queries: str | int,
        launch: bool = True,
        background: bool = True,
    ) -> list[AppTarget]:
        return [self.app(q, launch=launch, background=background) for q in queries]

    def is_zero_ax_window(self, window_id: int) -> bool:
        return is_zero_uia_window(window_id)

    def scan_window_elements(
        self,
        window_id_or_app: int | str,
        *,
        max_elements: int = 120,
        include_static_text: bool = True,
    ) -> list[dict[str, Any]]:
        win = self.resolve_app_window(window_id_or_app)
        if win is None:
            return []
        return win_scan_window_elements(
            int(win["window_id"]),
            bounds=win["bounds"],
            max_elements=max_elements,
            include_static_text=include_static_text,
        )

    def _resolve_target_for_helper(self, app: str | int | None, *, launch: bool = False) -> AppTarget:
        query: str | int | None = app
        if query is None:
            win = self._resolve_active_target_window()
            if win is None:
                raise RuntimeError("No target or active app window found.")
            query = int(win["window_id"])
        return self.app(query, launch=launch, background=True)

    def inspect_ui(
        self,
        app: str | int | None = None,
        *,
        include_ocr: bool = False,
        max_elements: int = 120,
        launch: bool = False,
    ) -> dict[str, Any]:
        return self._resolve_target_for_helper(app, launch=launch).inspect_ui(
            include_ocr=include_ocr, max_elements=max_elements
        )

    def find_text(
        self,
        query: str,
        app: str | int | None = None,
        *,
        match: str = "contains",
        include_ax: bool = True,
        include_ocr: bool = True,
        fuzzy: bool = True,
    ) -> list[dict[str, Any]]:
        return self._resolve_target_for_helper(app, launch=False).find_text(
            query, match=match, include_ax=include_ax, include_ocr=include_ocr, fuzzy=fuzzy
        )

    def click_text(
        self,
        query: str,
        app: str | int | None = None,
        **kwargs: Any,
    ) -> dict[str, Any]:
        return self._resolve_target_for_helper(app, launch=False).click_text(query, **kwargs)

    def wait_text(
        self,
        query: str,
        app: str | int | None = None,
        **kwargs: Any,
    ) -> dict[str, Any]:
        return self._resolve_target_for_helper(app, launch=False).wait_text(query, **kwargs)

    def _resolve_window_for_point(self, lx: float, ly: float) -> dict[str, Any] | None:
        wins = self.list_windows(on_screen_only=True)
        if self._target_window_id > 0:
            for w in wins:
                if int(w["window_id"]) == self._target_window_id:
                    b = w["bounds"]
                    if b["x"] <= lx <= b["x"] + b["width"] and b["y"] <= ly <= b["y"] + b["height"]:
                        return w
                    break
        for w in wins:
            b = w["bounds"]
            if b["width"] >= 60 and b["height"] >= 40:
                if b["x"] <= lx <= b["x"] + b["width"] and b["y"] <= ly <= b["y"] + b["height"]:
                    self._target_window_id = int(w["window_id"])
                    self._target_app = str(w["owner"])
                    return w
        if self._target_window_id > 0:
            return self.resolve_app_window(self._target_window_id)
        if self._target_app:
            return self.resolve_app_window(self._target_app)
        return self.resolve_app_window(self.active_app().get("name", ""))

    def _resolve_active_target_window(self) -> dict[str, Any] | None:
        if self._target_window_id > 0:
            w = self.resolve_app_window(self._target_window_id)
            if w is not None:
                return w
        if self._target_app:
            w = self.resolve_app_window(self._target_app)
            if w is not None:
                self._target_window_id = int(w["window_id"])
                return w
        return self.resolve_app_window(self.active_app().get("name", ""))

    def _clamp_to_window(
        self, x: float, y: float, win: dict[str, Any] | None
    ) -> tuple[float, float]:
        if win is None:
            return x, y
        b = win["bounds"]
        return (
            max(b["x"] + 2.0, min(b["x"] + b["width"] - 2.0, x)),
            max(b["y"] + 2.0, min(b["y"] + b["height"] - 2.0, y)),
        )

    def _resolve_child_client_xy(self, hwnd: int, gx: float, gy: float) -> tuple[int, int, int]:
        pt = wintypes.POINT(int(round(gx)), int(round(gy)))
        self._user32.ScreenToClient(hwnd, ctypes.byref(pt))
        child = int(self._user32.ChildWindowFromPointEx(hwnd, pt, 0x0001 | 0x0002) or 0)
        if child and child != hwnd:
            pt2 = wintypes.POINT(int(round(gx)), int(round(gy)))
            self._user32.ScreenToClient(child, ctypes.byref(pt2))
            return child, int(pt2.x), int(pt2.y)
        return hwnd, int(pt.x), int(pt.y)

    def _btn_flags(self, button: str) -> tuple[int, int]:
        b = button.lower()
        if b == "left":
            return MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP
        if b == "right":
            return MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP
        if b == "middle":
            return MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP
        raise ValueError(f"Unsupported mouse button: {button}")

    def _wm_btn_msgs(self, button: str) -> tuple[int, int, int]:
        b = button.lower()
        if b == "left":
            return WM_LBUTTONDOWN, WM_LBUTTONUP, MK_LBUTTON
        if b == "right":
            return WM_RBUTTONDOWN, WM_RBUTTONUP, MK_RBUTTON
        if b == "middle":
            return WM_MBUTTONDOWN, WM_MBUTTONUP, MK_MBUTTON
        raise ValueError(f"Unsupported mouse button: {button}")

    def _dispatch_move_in_window(
        self,
        win: dict[str, Any] | None,
        gx: float,
        gy: float,
        *,
        dragging: bool = False,
        action: str = "移动鼠标",
        button: str = "left",
    ) -> None:
        cx, cy = self._clamp_to_window(gx, gy, win)
        self._virtual_pos = (cx, cy)
        hwnd = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None
        if hwnd > 0:
            self._window_cursors[hwnd] = (cx, cy)

        if self.USE_PHYSICAL_MOUSE:
            self._user32.SetCursorPos(int(round(cx)), int(round(cy)))
        elif hwnd > 0:
            target_h, clx, cly = self._resolve_child_client_xy(hwnd, cx, cy)
            _, _, mk = self._wm_btn_msgs(button)
            self._user32.PostMessageW(target_h, WM_MOUSEMOVE, mk if dragging else 0, _make_lparam(clx, cly))

        self._hud.cursor(
            cx, cy, dragging=dragging, app=owner, action=action, bounds=bounds,
            window_id=hwnd or None, pid=pid or None,
        )

    def _dispatch_click_in_window(
        self,
        win: dict[str, Any] | None,
        gx: float,
        gy: float,
        *,
        button: str = "left",
        clicks: int = 1,
        interval: float = 0.08,
        action: str = "点击",
    ) -> None:
        cx, cy = self._clamp_to_window(gx, gy, win)
        self._virtual_pos = (cx, cy)
        hwnd = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None
        if hwnd > 0:
            self._window_cursors[hwnd] = (cx, cy)

        self._hud.click(
            cx, cy, button=button, clicks=clicks, app=owner, action=action, bounds=bounds,
            window_id=hwnd or None, pid=pid or None,
        )

        if self.USE_PHYSICAL_MOUSE or hwnd <= 0:
            self._user32.SetCursorPos(int(round(cx)), int(round(cy)))
            down_flag, up_flag = self._btn_flags(button)
            for i in range(max(1, clicks)):
                self._check_failsafe()
                self._user32.mouse_event(down_flag, 0, 0, 0, 0)
                time.sleep(0.02)
                self._user32.mouse_event(up_flag, 0, 0, 0, 0)
                if i + 1 < clicks:
                    time.sleep(interval)
            return

        target_h, clx, cly = self._resolve_child_client_xy(hwnd, cx, cy)
        lp = _make_lparam(clx, cly)
        down_msg, up_msg, mk = self._wm_btn_msgs(button)
        for i in range(max(1, clicks)):
            self._check_failsafe()
            self._user32.PostMessageW(target_h, WM_MOUSEMOVE, 0, lp)
            self._user32.PostMessageW(
                target_h,
                WM_LBUTTONDBLCLK if (i == 1 and button == "left") else down_msg,
                mk,
                lp,
            )
            time.sleep(0.02)
            self._user32.PostMessageW(target_h, up_msg, 0, lp)
            if i + 1 < clicks:
                time.sleep(interval)

    def _dispatch_drag_in_window(
        self,
        win: dict[str, Any] | None,
        sx: float,
        sy: float,
        tx: float,
        ty: float,
        *,
        duration: float = 0.25,
        button: str = "left",
    ) -> None:
        sx, sy = self._clamp_to_window(sx, sy, win)
        tx, ty = self._clamp_to_window(tx, ty, win)
        hwnd = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None

        self._hud.cursor(sx, sy, dragging=True, app=owner, action="拖拽中", bounds=bounds, window_id=hwnd or None, pid=pid or None)
        down_flag, up_flag = self._btn_flags(button)
        down_msg, up_msg, mk = self._wm_btn_msgs(button)
        if self.USE_PHYSICAL_MOUSE or hwnd <= 0:
            self._user32.SetCursorPos(int(round(sx)), int(round(sy)))
            self._user32.mouse_event(down_flag, 0, 0, 0, 0)
        else:
            th, clx, cly = self._resolve_child_client_xy(hwnd, sx, sy)
            self._user32.PostMessageW(th, down_msg, mk, _make_lparam(clx, cly))
        time.sleep(0.03)

        dur = max(float(duration), 0.12)
        steps = max(8, int(round(dur * 60.0)))
        start_t = time.monotonic()
        for i in range(1, steps + 1):
            self._check_failsafe()
            t = i / steps
            eased = 4.0 * t * t * t if t < 0.5 else 1.0 - ((-2.0 * t + 2.0) ** 3) / 2.0
            cx = sx + (tx - sx) * eased
            cy = sy + (ty - sy) * eased
            self._dispatch_move_in_window(win, cx, cy, dragging=True, action="拖拽中", button=button)
            remaining = (start_t + dur * t) - time.monotonic()
            if remaining > 0.0:
                time.sleep(remaining)

        if self.USE_PHYSICAL_MOUSE or hwnd <= 0:
            self._user32.mouse_event(up_flag, 0, 0, 0, 0)
        else:
            th, clx, cly = self._resolve_child_client_xy(hwnd, tx, ty)
            self._user32.PostMessageW(th, up_msg, 0, _make_lparam(clx, cly))
        self._hud.cursor(tx, ty, dragging=False, app=owner, action="完成拖拽", bounds=bounds, window_id=hwnd or None, pid=pid or None)

    def _dispatch_scroll_in_window(
        self, win: dict[str, Any] | None, gx: float, gy: float, clicks: int, horizontal: int = 0
    ) -> None:
        cx, cy = self._clamp_to_window(gx, gy, win)
        hwnd = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None
        self._hud.action("滚动页面", app=owner, bounds=bounds, window_id=hwnd or None, pid=pid or None)
        if self.USE_PHYSICAL_MOUSE or hwnd <= 0:
            if clicks:
                self._user32.mouse_event(MOUSEEVENTF_WHEEL, 0, 0, int(clicks) * 120, 0)
            if horizontal:
                self._user32.mouse_event(MOUSEEVENTF_HWHEEL, 0, 0, int(horizontal) * 120, 0)
        else:
            th, _, _ = self._resolve_child_client_xy(hwnd, cx, cy)
            lp = _make_lparam(int(round(cx)), int(round(cy)))
            if clicks:
                wp = ((int(clicks) * 120) & 0xFFFF) << 16
                self._user32.PostMessageW(th, WM_MOUSEWHEEL, wp, lp)
            if horizontal:
                wp = ((int(horizontal) * 120) & 0xFFFF) << 16
                self._user32.PostMessageW(th, WM_MOUSEHWHEEL, wp, lp)

    def _dispatch_press_in_window(
        self, win: dict[str, Any] | None, key: str, presses: int = 1, interval: float = 0.04
    ) -> None:
        hwnd = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None
        vk = self._vk(key)
        self._hud.action(f"按键 {key}", app=owner, bounds=bounds, window_id=hwnd or None, pid=pid or None)
        for i in range(max(1, presses)):
            self._check_failsafe()
            if self.USE_PHYSICAL_MOUSE or hwnd <= 0:
                self._user32.keybd_event(vk, 0, 0, 0)
                time.sleep(0.02)
                self._user32.keybd_event(vk, 0, KEYEVENTF_KEYUP, 0)
            else:
                self._user32.PostMessageW(hwnd, WM_KEYDOWN, vk, 0)
                time.sleep(0.02)
                self._user32.PostMessageW(hwnd, WM_KEYUP, vk, 0)
            if i + 1 < presses:
                time.sleep(interval)

    def _dispatch_hotkey_in_window(self, win: dict[str, Any] | None, keys: tuple[str, ...]) -> None:
        if not keys:
            return
        hwnd = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None
        self._hud.action(f"快捷键 {'+'.join(keys)}", app=owner, bounds=bounds, window_id=hwnd or None, pid=pid or None)
        if self.USE_PHYSICAL_MOUSE or hwnd <= 0:
            for k in keys:
                self.key_down(k)
                time.sleep(0.015)
            for k in reversed(keys):
                self.key_up(k)
                time.sleep(0.015)
        else:
            for k in keys:
                self._user32.PostMessageW(hwnd, WM_KEYDOWN, self._vk(k), 0)
                time.sleep(0.015)
            for k in reversed(keys):
                self._user32.PostMessageW(hwnd, WM_KEYUP, self._vk(k), 0)
                time.sleep(0.015)

    def _dispatch_write_in_window(
        self, win: dict[str, Any] | None, text: str, interval: float = 0.01
    ) -> None:
        hwnd = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None
        self._hud.action("输入文本", app=owner, bounds=bounds, window_id=hwnd or None, pid=pid or None)
        if not self.USE_PHYSICAL_MOUSE and hwnd > 0:
            for ch in text:
                self._check_failsafe()
                if ch == "\n":
                    self._user32.PostMessageW(hwnd, WM_KEYDOWN, WIN_VK_CODES["return"], 0)
                    self._user32.PostMessageW(hwnd, WM_KEYUP, WIN_VK_CODES["return"], 0)
                elif ch == "\t":
                    self._user32.PostMessageW(hwnd, WM_KEYDOWN, WIN_VK_CODES["tab"], 0)
                    self._user32.PostMessageW(hwnd, WM_KEYUP, WIN_VK_CODES["tab"], 0)
                else:
                    self._user32.PostMessageW(hwnd, WM_CHAR, ord(ch), 0)
                if interval > 0:
                    time.sleep(interval)
            return

        for ch in text:
            self._check_failsafe()
            if ch == "\n":
                self.press("return")
                continue
            if ch == "\t":
                self.press("tab")
                continue
            encoded = ch.encode("utf-16-le")
            for idx in range(0, len(encoded), 2):
                unit = int.from_bytes(encoded[idx : idx + 2], "little")
                self._send_unicode_char(unit)
            if interval > 0:
                time.sleep(interval)

    def _dispatch_paste_in_window(self, win: dict[str, Any] | None, text: str) -> None:
        if not self.USE_PHYSICAL_MOUSE and win:
            self._dispatch_write_in_window(win, text, interval=0.005)
            return
        subprocess.run(
            ["powershell", "-NoProfile", "-Command", "Set-Clipboard -Value ([Console]::In.ReadToEnd())"],
            input=text,
            text=True,
            check=True,
        )
        time.sleep(0.05)
        self.hotkey("ctrl", "v")

    # --- Public WindowsDesktop mouse & keyboard API ---

    def move_to(
        self,
        x: float,
        y: float,
        duration: float | None = None,
        *,
        action: str = "移动鼠标",
        dragging: bool = False,
    ) -> None:
        self._check_failsafe()
        tx, ty = self.to_logical_xy(x, y)
        win = self._resolve_window_for_point(tx, ty)
        tx_f, ty_f = self._clamp_to_window(float(tx), float(ty), win)
        hwnd = int(win["window_id"]) if win else 0
        if not self.USE_PHYSICAL_MOUSE and win is not None:
            if hwnd in self._window_cursors:
                sx, sy = self._window_cursors[hwnd]
            else:
                b = win["bounds"]
                sx, sy = b["x"] + b["width"] / 2.0, b["y"] + b["height"] / 2.0
        else:
            sx, sy = self.position()

        dur = self._auto_move_duration(sx, sy, tx_f, ty_f, duration)
        if dur <= 0.0:
            self._dispatch_move_in_window(win, tx_f, ty_f, dragging=dragging, action=action)
            self._pause()
            return

        dx, dy = tx_f - sx, ty_f - sy
        dist = math.hypot(dx, dy)
        nx, ny, arc_amp = (
            (-dy / dist, dx / dist, min(20.0, dist * 0.05) * (1.0 if dx >= 0 else -1.0))
            if dist >= 20.0
            else (0.0, 0.0, 0.0)
        )
        steps = max(6, int(round(dur * 60.0)))
        start_t = time.monotonic()
        for i in range(1, steps + 1):
            self._check_failsafe()
            t = i / steps
            eased = 4.0 * t * t * t if t < 0.5 else 1.0 - ((-2.0 * t + 2.0) ** 3) / 2.0
            arc = math.sin(math.pi * t) * arc_amp if i < steps else 0.0
            self._dispatch_move_in_window(
                win, sx + dx * eased + nx * arc, sy + dy * eased + ny * arc,
                dragging=dragging, action=action,
            )
            remaining = (start_t + dur * t) - time.monotonic()
            if remaining > 0.0:
                time.sleep(remaining)
        self._pause()

    def move_rel(self, dx: float, dy: float, duration: float | None = None) -> None:
        cx, cy = self.position()
        self.move_to(cx + dx, cy + dy, duration=duration)

    def click(
        self,
        x: float | None = None,
        y: float | None = None,
        *,
        clicks: int = 1,
        interval: float = 0.08,
        button: str = "left",
        duration: float | None = None,
    ) -> None:
        self._check_failsafe()
        btn_lower = button.lower()
        click_label = (
            "右键点击" if btn_lower == "right"
            else "中键点击" if btn_lower == "middle"
            else "双击" if clicks >= 2
            else "点击"
        )
        if x is not None and y is not None:
            self.move_to(x, y, duration=duration, action=click_label)
            tx, ty = self.to_logical_xy(x, y)
        else:
            tx, ty = self.position()
        win = self._resolve_window_for_point(tx, ty)
        self._dispatch_click_in_window(win, tx, ty, button=btn_lower, clicks=clicks, interval=interval, action=click_label)
        self._pause()

    def double_click(self, x: float | None = None, y: float | None = None, button: str = "left", duration: float | None = None) -> None:
        self.click(x, y, clicks=2, interval=0.06, button=button, duration=duration)

    def right_click(self, x: float | None = None, y: float | None = None, duration: float | None = None) -> None:
        self.click(x, y, clicks=1, button="right", duration=duration)

    def middle_click(self, x: float | None = None, y: float | None = None, duration: float | None = None) -> None:
        self.click(x, y, clicks=1, button="middle", duration=duration)

    def mouse_down(self, x: float | None = None, y: float | None = None, button: str = "left", duration: float | None = None) -> None:
        self._check_failsafe()
        if x is not None and y is not None:
            self.move_to(x, y, duration=duration, action="按住鼠标")
            tx, ty = self.to_logical_xy(x, y)
        else:
            tx, ty = self.position()
        win = self._resolve_window_for_point(tx, ty)
        if self.USE_PHYSICAL_MOUSE or not win:
            down_flag, _ = self._btn_flags(button)
            self._user32.mouse_event(down_flag, 0, 0, 0, 0)
        else:
            down_msg, _, mk = self._wm_btn_msgs(button)
            th, clx, cly = self._resolve_child_client_xy(int(win["window_id"]), tx, ty)
            self._user32.PostMessageW(th, down_msg, mk, _make_lparam(clx, cly))
        self._pause()

    def mouse_up(self, x: float | None = None, y: float | None = None, button: str = "left") -> None:
        self._check_failsafe()
        tx, ty = self.to_logical_xy(x, y) if (x is not None and y is not None) else self.position()
        win = self._resolve_window_for_point(tx, ty)
        if self.USE_PHYSICAL_MOUSE or not win:
            _, up_flag = self._btn_flags(button)
            self._user32.mouse_event(up_flag, 0, 0, 0, 0)
        else:
            _, up_msg, _ = self._wm_btn_msgs(button)
            th, clx, cly = self._resolve_child_client_xy(int(win["window_id"]), tx, ty)
            self._user32.PostMessageW(th, up_msg, 0, _make_lparam(clx, cly))
        self._pause()

    def drag_to(self, x: float, y: float, duration: float = 0.25, button: str = "left") -> None:
        self._check_failsafe()
        tx, ty = self.to_logical_xy(x, y)
        win = self._resolve_window_for_point(tx, ty)
        sx, sy = self.position()
        self._dispatch_drag_in_window(win, sx, sy, tx, ty, duration=duration, button=button)
        self._pause()

    def scroll(self, clicks: int, x: float | None = None, y: float | None = None, horizontal: int = 0) -> None:
        self._check_failsafe()
        if x is not None and y is not None:
            self.move_to(x, y, action="滚动页面")
            tx, ty = self.to_logical_xy(x, y)
        else:
            tx, ty = self.position()
        win = self._resolve_window_for_point(tx, ty)
        self._dispatch_scroll_in_window(win, tx, ty, clicks, horizontal)
        self._pause()

    def _vk(self, key: str) -> int:
        norm = key.strip().lower()
        if norm in WIN_VK_CODES:
            return WIN_VK_CODES[norm]
        raise ValueError(f"Unsupported key name on Windows: {key!r}")

    def key_down(self, key: str, flags: int = 0) -> None:
        _ = flags
        self._check_failsafe()
        self._user32.keybd_event(self._vk(key), 0, 0, 0)

    def key_up(self, key: str, flags: int = 0) -> None:
        _ = flags
        self._check_failsafe()
        self._user32.keybd_event(self._vk(key), 0, KEYEVENTF_KEYUP, 0)

    def press(self, key: str, presses: int = 1, interval: float = 0.04) -> None:
        win = self._resolve_active_target_window()
        self._dispatch_press_in_window(win, key, presses=presses, interval=interval)
        self._pause()

    def hotkey(self, *keys: str) -> None:
        self._check_failsafe()
        if not keys:
            return
        win = self._resolve_active_target_window()
        self._dispatch_hotkey_in_window(win, keys)
        self._pause()

    def _send_unicode_char(self, code_unit: int) -> None:
        down = _INPUT(type=INPUT_KEYBOARD)
        down.ki = _KEYBDINPUT(wVk=0, wScan=code_unit, dwFlags=KEYEVENTF_UNICODE, time=0, dwExtraInfo=0)
        up = _INPUT(type=INPUT_KEYBOARD)
        up.ki = _KEYBDINPUT(
            wVk=0, wScan=code_unit, dwFlags=KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, time=0, dwExtraInfo=0
        )
        arr = (_INPUT * 2)(down, up)
        self._user32.SendInput(2, ctypes.byref(arr), ctypes.sizeof(_INPUT))

    def write(self, text: str, interval: float = 0.01) -> None:
        win = self._resolve_active_target_window()
        self._dispatch_write_in_window(win, text, interval=interval)
        self._pause()

    def paste_text(self, text: str) -> None:
        self._check_failsafe()
        win = self._resolve_active_target_window()
        self._dispatch_paste_in_window(win, text)
        self._pause()

    def active_app(self) -> dict[str, Any]:
        hwnd = self._user32.GetForegroundWindow()
        if not hwnd:
            return {"name": "", "bundle_id": "", "pid": 0}
        length = self._user32.GetWindowTextLengthW(hwnd)
        buf = ctypes.create_unicode_buffer(length + 1)
        if length > 0:
            self._user32.GetWindowTextW(hwnd, buf, length + 1)
        pid = wintypes.DWORD()
        self._user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
        return {"name": buf.value, "bundle_id": "", "pid": int(pid.value)}

    def open_app(self, app_name: str, *, background: bool = True) -> None:
        self._target_app = app_name
        if background:
            si = subprocess.STARTUPINFO()  # type: ignore[attr-defined]
            si.dwFlags |= subprocess.STARTF_USESHOWWINDOW  # type: ignore[attr-defined]
            si.wShowWindow = 4  # SW_SHOWNOACTIVATE
            try:
                subprocess.Popen([app_name], startupinfo=si)
            except OSError:
                subprocess.Popen(["cmd", "/c", "start", "/min", "", app_name], shell=False)
        else:
            if hasattr(os, "startfile"):
                try:
                    os.startfile(app_name)  # type: ignore[attr-defined]
                except OSError:
                    subprocess.Popen(["cmd", "/c", "start", "", app_name], shell=False)
            else:
                subprocess.Popen(["cmd", "/c", "start", "", app_name], shell=False)
        self._pause()
        win = self.resolve_app_window(app_name)
        if win is not None:
            self._target_window_id = int(win["window_id"])
            self._hud.focus_app(
                win["owner"], action="后台就绪" if background else "已打开",
                bounds=win["bounds"], window_id=win["window_id"], pid=win["pid"],
            )

    def activate_app(self, app_name: str) -> str:
        self._target_app = app_name
        safe = app_name.replace("'", "''")
        proc = subprocess.run(
            ["powershell", "-NoProfile", "-Command", f"(New-Object -ComObject WScript.Shell).AppActivate('{safe}')"],
            capture_output=True, text=True, check=False,
        )
        win = self.resolve_app_window(app_name)
        if win is not None:
            self._target_window_id = int(win["window_id"])
            self._hud.focus_app(win["owner"], action="正在控制", bounds=win["bounds"], window_id=win["window_id"], pid=win["pid"])
        return proc.stdout.strip()

    def quit_app(self, app_name: str) -> str:
        self._hud.clear(app=app_name)
        proc = subprocess.run(
            ["taskkill", "/IM", app_name if app_name.lower().endswith(".exe") else f"{app_name}.exe"],
            capture_output=True, text=True, check=False,
        )
        return proc.stdout.strip()

    def run_applescript(self, script: str) -> str:
        _ = script
        raise NotImplementedError("run_applescript is only supported on macOS.")

    def run_shell(self, command: str, *, timeout: float = 30.0) -> dict[str, Any]:
        proc = subprocess.run(command, shell=True, capture_output=True, text=True, timeout=timeout)
        return {"returncode": proc.returncode, "stdout": proc.stdout, "stderr": proc.stderr}
