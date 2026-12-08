"""Direct Windows desktop controller built on native Win32 ctypes and Pillow.

Provides the same desktop/pyautogui interface as MacOSDesktop so the
`computer-use` plugin works natively on Windows without extra compiled drivers.
"""

from __future__ import annotations

import ctypes
import ctypes.wintypes as wintypes
import os
import subprocess
import sys
import time
from typing import Any

from PIL import Image, ImageGrab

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

    def __init__(self, *, failsafe: bool = True, pause: float = 0.05) -> None:
        if sys.platform != "win32":
            raise RuntimeError("WindowsDesktop can only be instantiated on Windows.")
        self.FAILSAFE = failsafe
        self.PAUSE = pause
        self._last_screenshot_size: tuple[int, int] | None = None
        self._user32 = ctypes.windll.user32  # type: ignore[attr-defined]
        try:
            ctypes.windll.shcore.SetProcessDpiAwareness(2)  # type: ignore[attr-defined]
        except Exception:
            try:
                self._user32.SetProcessDPIAware()
            except Exception:
                pass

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

    def move_to(self, x: float, y: float, duration: float = 0.0) -> None:
        self._check_failsafe()
        tx, ty = self.to_logical_xy(x, y)
        if duration <= 0:
            self._user32.SetCursorPos(tx, ty)
            self._pause()
            return
        sx, sy = self.position()
        steps = max(2, int(duration * 60))
        step_sleep = duration / steps
        for i in range(1, steps + 1):
            self._check_failsafe()
            ratio = i / steps
            self._user32.SetCursorPos(
                int(round(sx + (tx - sx) * ratio)),
                int(round(sy + (ty - sy) * ratio)),
            )
            time.sleep(step_sleep)
        self._pause()

    def move_rel(self, dx: float, dy: float, duration: float = 0.0) -> None:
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
    ) -> None:
        self._check_failsafe()
        if x is not None and y is not None:
            tx, ty = self.to_logical_xy(x, y)
            self._user32.SetCursorPos(tx, ty)
            time.sleep(0.02)
        down_flag, up_flag = self._btn_flags(button)
        for i in range(max(1, clicks)):
            self._check_failsafe()
            self._user32.mouse_event(down_flag, 0, 0, 0, 0)
            time.sleep(0.02)
            self._user32.mouse_event(up_flag, 0, 0, 0, 0)
            if i + 1 < clicks:
                time.sleep(interval)
        self._pause()

    def double_click(self, x: float | None = None, y: float | None = None, button: str = "left") -> None:
        self.click(x, y, clicks=2, interval=0.06, button=button)

    def right_click(self, x: float | None = None, y: float | None = None) -> None:
        self.click(x, y, clicks=1, button="right")

    def middle_click(self, x: float | None = None, y: float | None = None) -> None:
        self.click(x, y, clicks=1, button="middle")

    def mouse_down(self, x: float | None = None, y: float | None = None, button: str = "left") -> None:
        self._check_failsafe()
        if x is not None and y is not None:
            tx, ty = self.to_logical_xy(x, y)
            self._user32.SetCursorPos(tx, ty)
        down_flag, _ = self._btn_flags(button)
        self._user32.mouse_event(down_flag, 0, 0, 0, 0)
        self._pause()

    def mouse_up(self, x: float | None = None, y: float | None = None, button: str = "left") -> None:
        self._check_failsafe()
        if x is not None and y is not None:
            tx, ty = self.to_logical_xy(x, y)
            self._user32.SetCursorPos(tx, ty)
        _, up_flag = self._btn_flags(button)
        self._user32.mouse_event(up_flag, 0, 0, 0, 0)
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
        down_flag, up_flag = self._btn_flags(button)
        self._user32.mouse_event(down_flag, 0, 0, 0, 0)
        time.sleep(0.03)
        steps = max(8, int(max(duration, 0.1) * 60))
        step_sleep = max(duration, 0.1) / steps
        for i in range(1, steps + 1):
            self._check_failsafe()
            ratio = i / steps
            self._user32.SetCursorPos(
                int(round(sx + (tx - sx) * ratio)),
                int(round(sy + (ty - sy) * ratio)),
            )
            time.sleep(step_sleep)
        self._user32.mouse_event(up_flag, 0, 0, 0, 0)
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
            self.move_to(x, y)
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
        if hasattr(os, "startfile"):
            try:
                os.startfile(app_name)  # type: ignore[attr-defined]
                self._pause()
                return
            except OSError:
                pass
        subprocess.Popen(["cmd", "/c", "start", "", app_name], shell=False)
        self._pause()

    def activate_app(self, app_name: str) -> str:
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
