"""Direct Windows desktop controller built on native Win32 ctypes and Pillow.

Provides the same desktop/pyautogui interface as MacOSDesktop so the
`computer-use` plugin works natively on Windows without extra compiled drivers.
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

from .hud import HudClient
from .macos_desktop import FailSafeException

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


def check_windows_permissions(*, prompt: bool = False) -> dict[str, bool]:
    """Windows desktop sessions allow screen capture & input without macOS TCC prompts."""
    _ = prompt
    return {"screen_recording": True, "accessibility": True}


class WindowsDesktop:
    """Direct Windows desktop controller using native Win32 APIs + PIL.ImageGrab."""

    def __init__(
        self,
        *,
        failsafe: bool = True,
        pause: float = 0.05,
        show_hud: bool = True,
        smooth_move: bool = True,
    ) -> None:
        if sys.platform != "win32":
            raise RuntimeError("WindowsDesktop can only be instantiated on Windows.")
        self.FAILSAFE = failsafe
        self.PAUSE = pause
        self.SMOOTH_MOVE = bool(smooth_move)
        self._show_hud = bool(show_hud)
        self._hud = HudClient(enabled=self._show_hud)
        self._target_app = ""
        self._last_screenshot_size: tuple[int, int] | None = None
        self._user32 = ctypes.windll.user32  # type: ignore[attr-defined]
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
        """Enable or disable the live app-control badge and simulated mouse overlay."""
        self._show_hud = bool(enabled)
        self._hud.enabled = self._show_hud
        if not self._show_hud:
            self._hud.clear()

    def clear_hud(self) -> None:
        """Immediately hide the live HUD overlay without killing the daemon."""
        self._hud.clear()

    def set_target_app(self, app_name: str, action: str | None = None) -> None:
        """Explicitly display the control badge on a specific application window."""
        self._target_app = app_name.strip()
        if self._show_hud and self._target_app:
            self._hud.focus_app(self._target_app, action=action)

    def _current_app_name(self) -> str:
        try:
            name = str(self.active_app().get("name") or "").strip()
            if name and name != "Computer Use HUD":
                self._target_app = name
                return name
        except Exception:
            pass
        return self._target_app

    def _app_at_point(self, lx: float, ly: float) -> tuple[str, dict[str, int] | None]:
        try:
            for w in self.list_windows(on_screen_only=True):
                title = str(w.get("title", "") or "")
                if not title or title == "Computer Use HUD":
                    continue
                b = w.get("bounds") or {}
                bx = int(b.get("x", 0))
                by = int(b.get("y", 0))
                bw = int(b.get("width", 0))
                bh = int(b.get("height", 0))
                if bw < 60 or bh < 40:
                    continue
                if bx <= lx <= bx + bw and by <= ly <= by + bh:
                    self._target_app = title
                    return title, {"x": bx, "y": by, "width": bw, "height": bh}
        except Exception:
            pass
        return self._current_app_name(), None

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
        return min(0.60, max(0.20, dist / 2400.0))

    def check_permissions(self, *, prompt: bool = False) -> dict[str, bool]:
        return check_windows_permissions(prompt=prompt)

    def size(self) -> tuple[int, int]:
        return int(self._user32.GetSystemMetrics(0)), int(self._user32.GetSystemMetrics(1))

    def position(self) -> tuple[int, int]:
        pt = wintypes.POINT()
        self._user32.GetCursorPos(ctypes.byref(pt))
        return int(pt.x), int(pt.y)

    def _check_failsafe(self) -> None:
        if not self.FAILSAFE:
            return
        x, y = self.position()
        if x <= 4 and y <= 4:
            raise FailSafeException(
                "Fail-safe triggered: mouse cursor is in the top-left corner (0, 0)."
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
        sx, sy = self.position()
        target_app, target_bounds = self._app_at_point(tx, ty)
        dur = self._auto_move_duration(sx, sy, tx, ty, duration)

        if dur <= 0.0:
            self._user32.SetCursorPos(tx, ty)
            self._hud.cursor(
                tx,
                ty,
                dragging=dragging,
                app=target_app,
                action=action,
                bounds=target_bounds,
            )
            self._pause()
            return

        dx = tx - sx
        dy = ty - sy
        dist = math.hypot(dx, dy)
        if dist >= 20.0:
            nx = -dy / dist
            ny = dx / dist
            arc_amp = min(24.0, dist * 0.05) * (1.0 if dx >= 0 else -1.0)
        else:
            nx = 0.0
            ny = 0.0
            arc_amp = 0.0

        self._hud.cursor(
            sx,
            sy,
            dragging=dragging,
            app=target_app,
            action=action,
            bounds=target_bounds,
        )

        steps = max(6, int(round(dur * 60.0)))
        start_t = time.monotonic()
        for i in range(1, steps + 1):
            self._check_failsafe()
            t = i / steps
            eased = 4.0 * t * t * t if t < 0.5 else 1.0 - ((-2.0 * t + 2.0) ** 3) / 2.0
            arc = math.sin(math.pi * t) * arc_amp if i < steps else 0.0
            cx = sx + dx * eased + nx * arc
            cy = sy + dy * eased + ny * arc
            self._user32.SetCursorPos(int(round(cx)), int(round(cy)))
            self._hud.cursor(
                cx,
                cy,
                dragging=dragging,
                app=target_app,
                action=action,
                bounds=target_bounds,
            )
            remaining = (start_t + dur * t) - time.monotonic()
            if remaining > 0.0:
                time.sleep(remaining)
        self._pause()

    def move_rel(self, dx: float, dy: float, duration: float | None = None) -> None:
        cx, cy = self.position()
        self.move_to(cx + dx, cy + dy, duration=duration)

    def _btn_flags(self, button: str) -> tuple[int, int]:
        b = button.lower()
        if b == "left":
            return MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP
        if b == "right":
            return MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP
        if b == "middle":
            return MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP
        raise ValueError(f"Unsupported mouse button: {button}")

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
        if btn_lower == "right":
            click_label = "右键点击"
        elif btn_lower == "middle":
            click_label = "中键点击"
        elif clicks >= 2:
            click_label = "双击"
        else:
            click_label = "点击"

        if x is not None and y is not None:
            self.move_to(x, y, duration=duration, action=click_label)
            tx, ty = self.to_logical_xy(x, y)
        else:
            tx, ty = self.position()

        target_app, target_bounds = self._app_at_point(tx, ty)
        self._hud.click(
            tx,
            ty,
            button=btn_lower,
            clicks=clicks,
            app=target_app,
            action=click_label,
            bounds=target_bounds,
        )

        down_flag, up_flag = self._btn_flags(button)
        for i in range(max(1, clicks)):
            self._check_failsafe()
            self._user32.mouse_event(down_flag, 0, 0, 0, 0)
            time.sleep(0.02)
            self._user32.mouse_event(up_flag, 0, 0, 0, 0)
            if i + 1 < clicks:
                time.sleep(interval)
        self._pause()

    def double_click(
        self,
        x: float | None = None,
        y: float | None = None,
        button: str = "left",
        duration: float | None = None,
    ) -> None:
        self.click(x, y, clicks=2, interval=0.06, button=button, duration=duration)

    def right_click(
        self,
        x: float | None = None,
        y: float | None = None,
        duration: float | None = None,
    ) -> None:
        self.click(x, y, clicks=1, button="right", duration=duration)

    def middle_click(
        self,
        x: float | None = None,
        y: float | None = None,
        duration: float | None = None,
    ) -> None:
        self.click(x, y, clicks=1, button="middle", duration=duration)

    def mouse_down(
        self,
        x: float | None = None,
        y: float | None = None,
        button: str = "left",
        duration: float | None = None,
    ) -> None:
        self._check_failsafe()
        if x is not None and y is not None:
            self.move_to(x, y, duration=duration, action="按下鼠标")
            tx, ty = self.to_logical_xy(x, y)
        else:
            tx, ty = self.position()
        target_app, target_bounds = self._app_at_point(tx, ty)
        self._hud.cursor(tx, ty, dragging=True, app=target_app, action="按住鼠标", bounds=target_bounds)
        down_flag, _ = self._btn_flags(button)
        self._user32.mouse_event(down_flag, 0, 0, 0, 0)
        self._pause()

    def mouse_up(self, x: float | None = None, y: float | None = None, button: str = "left") -> None:
        self._check_failsafe()
        if x is not None and y is not None:
            tx, ty = self.to_logical_xy(x, y)
            self._user32.SetCursorPos(tx, ty)
        else:
            tx, ty = self.position()
        target_app, target_bounds = self._app_at_point(tx, ty)
        _, up_flag = self._btn_flags(button)
        self._user32.mouse_event(up_flag, 0, 0, 0, 0)
        self._hud.cursor(tx, ty, dragging=False, app=target_app, action="释放鼠标", bounds=target_bounds)
        self._pause()

    def drag_to(
        self,
        x: float,
        y: float,
        duration: float = 0.25,
        button: str = "left",
    ) -> None:
        self._check_failsafe()
        sx, sy = self.position()
        tx, ty = self.to_logical_xy(x, y)
        target_app, target_bounds = self._app_at_point(sx, sy)
        down_flag, up_flag = self._btn_flags(button)
        self._hud.cursor(sx, sy, dragging=True, app=target_app, action="拖拽中", bounds=target_bounds)
        self._user32.mouse_event(down_flag, 0, 0, 0, 0)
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
            self._user32.SetCursorPos(int(round(cx)), int(round(cy)))
            self._hud.cursor(cx, cy, dragging=True, app=target_app, action="拖拽中", bounds=target_bounds)
            remaining = (start_t + dur * t) - time.monotonic()
            if remaining > 0.0:
                time.sleep(remaining)
        self._user32.mouse_event(up_flag, 0, 0, 0, 0)
        self._hud.cursor(tx, ty, dragging=False, app=target_app, action="完成拖拽", bounds=target_bounds)
        self._pause()

    def scroll(
        self,
        clicks: int,
        x: float | None = None,
        y: float | None = None,
        horizontal: int = 0,
    ) -> None:
        self._check_failsafe()
        if x is not None and y is not None:
            self.move_to(x, y, action="滚动页面")
            tx, ty = self.to_logical_xy(x, y)
        else:
            tx, ty = self.position()
        target_app, target_bounds = self._app_at_point(tx, ty)
        self._hud.action("滚动页面", app=target_app, bounds=target_bounds)
        if clicks:
            self._user32.mouse_event(MOUSEEVENTF_WHEEL, 0, 0, int(clicks) * 120, 0)
        if horizontal:
            self._user32.mouse_event(MOUSEEVENTF_HWHEEL, 0, 0, int(horizontal) * 120, 0)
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
        self._hud.action(f"按键 {key}", app=self._current_app_name())
        for i in range(max(1, presses)):
            self.key_down(key)
            time.sleep(0.02)
            self.key_up(key)
            if i + 1 < presses:
                time.sleep(interval)
        self._pause()

    def hotkey(self, *keys: str) -> None:
        self._check_failsafe()
        if not keys:
            return
        self._hud.action(f"快捷键 {'+'.join(keys)}", app=self._current_app_name())
        for k in keys:
            self.key_down(k)
            time.sleep(0.015)
        for k in reversed(keys):
            self.key_up(k)
            time.sleep(0.015)
        self._pause()

    def _send_unicode_char(self, code_unit: int) -> None:
        down = _INPUT(type=INPUT_KEYBOARD)
        down.ki = _KEYBDINPUT(wVk=0, wScan=code_unit, dwFlags=KEYEVENTF_UNICODE, time=0, dwExtraInfo=0)
        up = _INPUT(type=INPUT_KEYBOARD)
        up.ki = _KEYBDINPUT(
            wVk=0,
            wScan=code_unit,
            dwFlags=KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
            time=0,
            dwExtraInfo=0,
        )
        arr = (_INPUT * 2)(down, up)
        self._user32.SendInput(2, ctypes.byref(arr), ctypes.sizeof(_INPUT))

    def write(self, text: str, interval: float = 0.01) -> None:
        self._hud.action("输入文本", app=self._current_app_name())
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
        self._pause()

    def paste_text(self, text: str) -> None:
        self._check_failsafe()
        self._hud.action("粘贴文本", app=self._current_app_name())
        subprocess.run(
            ["powershell", "-NoProfile", "-Command", "Set-Clipboard -Value ([Console]::In.ReadToEnd())"],
            input=text,
            text=True,
            check=True,
        )
        time.sleep(0.05)
        self.hotkey("ctrl", "v")

    def list_windows(self, *, on_screen_only: bool = True) -> list[dict[str, Any]]:
        results: list[dict[str, Any]] = []
        enum_proc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

        def _callback(hwnd: int, _lparam: int) -> bool:
            if on_screen_only and not self._user32.IsWindowVisible(hwnd):
                return True
            length = self._user32.GetWindowTextLengthW(hwnd)
            if length <= 0:
                return True
            buf = ctypes.create_unicode_buffer(length + 1)
            self._user32.GetWindowTextW(hwnd, buf, length + 1)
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
        return results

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

    def open_app(self, app_name: str) -> None:
        self._target_app = app_name
        self._hud.focus_app(app_name, action="打开应用")
        if hasattr(os, "startfile"):
            try:
                os.startfile(app_name)  # type: ignore[attr-defined]
                self._pause()
                self._hud.focus_app(app_name, action="正在控制")
                return
            except OSError:
                pass
        subprocess.Popen(["cmd", "/c", "start", "", app_name], shell=False)
        self._pause()
        self._hud.focus_app(app_name, action="正在控制")

    def activate_app(self, app_name: str) -> str:
        self._target_app = app_name
        self._hud.focus_app(app_name, action="切换应用")
        safe = app_name.replace("'", "''")
        proc = subprocess.run(
            [
                "powershell",
                "-NoProfile",
                "-Command",
                f"(New-Object -ComObject WScript.Shell).AppActivate('{safe}')",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self._hud.focus_app(app_name, action="正在控制")
        return proc.stdout.strip()

    def quit_app(self, app_name: str) -> str:
        proc = subprocess.run(
            ["taskkill", "/IM", app_name if app_name.lower().endswith(".exe") else f"{app_name}.exe"],
            capture_output=True,
            text=True,
            check=False,
        )
        return proc.stdout.strip()

    def run_applescript(self, script: str) -> str:
        _ = script
        raise NotImplementedError("run_applescript is only supported on macOS.")

    def run_shell(self, command: str, *, timeout: float = 30.0) -> dict[str, Any]:
        proc = subprocess.run(
            command,
            shell=True,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        return {
            "returncode": proc.returncode,
            "stdout": proc.stdout,
            "stderr": proc.stderr,
        }
