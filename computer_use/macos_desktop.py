"""Direct macOS desktop controller built on native Quartz, AppKit, and Pillow.

Operates directly on the user's live macOS desktop session (no browser
sandboxing or environment isolation) with Retina coordinate mapping, Unicode /
Chinese text input, native window/app helpers, and top-left corner fail-safe.
"""

from __future__ import annotations

import ctypes
import ctypes.util
import io
import os
import subprocess
import tempfile
import time
from typing import Any

import AppKit
import Quartz
from PIL import Image


class FailSafeException(RuntimeError):
    """Raised when the cursor reaches the top-left emergency stop corner."""


# Standard macOS ANSI virtual keycodes.
MAC_KEYCODES: dict[str, int] = {
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8,
    "v": 9, "b": 11, "q": 12, "w": 13, "e": 14, "r": 15, "y": 16, "t": 17,
    "1": 18, "2": 19, "3": 20, "4": 21, "6": 22, "5": 23, "=": 24, "9": 25,
    "7": 26, "-": 27, "8": 28, "0": 29, "]": 30, "o": 31, "u": 32, "[": 33,
    "i": 34, "p": 35, "return": 36, "enter": 36, "l": 37, "j": 38, "'": 39,
    "k": 40, ";": 41, "\\": 42, ",": 43, "/": 44, "n": 45, "m": 46, ".": 47,
    "tab": 48, "space": 49, "`": 50, "backspace": 51, "delete": 51,
    "escape": 53, "esc": 53,
    "command": 55, "cmd": 55, "win": 55, "super": 55,
    "shift": 56, "shiftleft": 56, "capslock": 57,
    "option": 58, "alt": 58, "altleft": 58,
    "control": 59, "ctrl": 59, "ctrlleft": 59,
    "shiftright": 60, "altright": 61, "optionright": 61, "ctrlright": 62,
    "fn": 63,
    "f5": 96, "f6": 97, "f7": 98, "f3": 99, "f8": 100, "f9": 101,
    "f11": 103, "f10": 109, "f12": 111,
    "home": 115, "pageup": 116, "pgup": 116, "forwarddelete": 117, "del": 117,
    "f4": 118, "end": 119, "f2": 120, "pagedown": 121, "pgdn": 121, "f1": 122,
    "left": 123, "right": 124, "down": 125, "up": 126,
}

MODIFIER_FLAGS: dict[str, int] = {
    "command": Quartz.kCGEventFlagMaskCommand,
    "cmd": Quartz.kCGEventFlagMaskCommand,
    "win": Quartz.kCGEventFlagMaskCommand,
    "super": Quartz.kCGEventFlagMaskCommand,
    "shift": Quartz.kCGEventFlagMaskShift,
    "shiftleft": Quartz.kCGEventFlagMaskShift,
    "shiftright": Quartz.kCGEventFlagMaskShift,
    "option": Quartz.kCGEventFlagMaskAlternate,
    "alt": Quartz.kCGEventFlagMaskAlternate,
    "altleft": Quartz.kCGEventFlagMaskAlternate,
    "altright": Quartz.kCGEventFlagMaskAlternate,
    "control": Quartz.kCGEventFlagMaskControl,
    "ctrl": Quartz.kCGEventFlagMaskControl,
    "ctrlleft": Quartz.kCGEventFlagMaskControl,
    "ctrlright": Quartz.kCGEventFlagMaskControl,
}


def _load_cg() -> ctypes.CDLL:
    lib = ctypes.cdll.LoadLibrary(ctypes.util.find_library("CoreGraphics"))
    lib.CGPreflightScreenCaptureAccess.restype = ctypes.c_bool
    lib.CGRequestScreenCaptureAccess.restype = ctypes.c_bool
    return lib


def _load_app_services() -> ctypes.CDLL:
    lib = ctypes.cdll.LoadLibrary(ctypes.util.find_library("ApplicationServices"))
    lib.AXIsProcessTrusted.restype = ctypes.c_bool
    lib.AXIsProcessTrustedWithOptions.argtypes = [ctypes.c_void_p]
    lib.AXIsProcessTrustedWithOptions.restype = ctypes.c_bool
    return lib


def _prompt_accessibility_permission() -> bool:
    """Invoke Apple's official AXIsProcessTrustedWithOptions prompt dialog."""
    try:
        import ApplicationServices  # type: ignore

        opts = {ApplicationServices.kAXTrustedCheckOptionPrompt: True}
        return bool(ApplicationServices.AXIsProcessTrustedWithOptions(opts))
    except Exception:
        pass

    try:
        import Foundation  # type: ignore
        import objc  # type: ignore

        app_services = _load_app_services()
        ns_dict = Foundation.NSDictionary.dictionaryWithObject_forKey_(
            True, "AXTrustedCheckOptionPrompt"
        )
        return bool(app_services.AXIsProcessTrustedWithOptions(objc.pyobjc_id(ns_dict)))
    except Exception:
        return bool(_load_app_services().AXIsProcessTrusted())


def check_permissions(*, prompt: bool = False) -> dict[str, bool]:
    """Check macOS Screen Recording and Accessibility TCC permissions."""
    cg = _load_cg()
    app_services = _load_app_services()

    screen_ok = bool(cg.CGPreflightScreenCaptureAccess())
    ax_ok = bool(app_services.AXIsProcessTrusted())

    if prompt:
        if not screen_ok:
            screen_ok = bool(cg.CGRequestScreenCaptureAccess())
        if not ax_ok:
            ax_ok = _prompt_accessibility_permission()

    return {
        "screen_recording": screen_ok,
        "accessibility": ax_ok,
    }


def _button_events(button: str) -> tuple[int, int, int, int]:
    btn = button.lower()
    if btn == "left":
        return (
            Quartz.kCGEventLeftMouseDown,
            Quartz.kCGEventLeftMouseUp,
            Quartz.kCGEventLeftMouseDragged,
            Quartz.kCGMouseButtonLeft,
        )
    if btn == "right":
        return (
            Quartz.kCGEventRightMouseDown,
            Quartz.kCGEventRightMouseUp,
            Quartz.kCGEventRightMouseDragged,
            Quartz.kCGMouseButtonRight,
        )
    if btn == "middle":
        return (
            Quartz.kCGEventOtherMouseDown,
            Quartz.kCGEventOtherMouseUp,
            Quartz.kCGEventOtherMouseDragged,
            Quartz.kCGMouseButtonCenter,
        )
    raise ValueError(f"Unsupported mouse button: {button}")


class MacOSDesktop:
    """Direct macOS desktop controller (screen, mouse, keyboard, windows, apps)."""

    def __init__(self, *, failsafe: bool = True, pause: float = 0.05) -> None:
        self.FAILSAFE = failsafe
        self.PAUSE = pause
        self._last_screenshot_size: tuple[int, int] | None = None

    def check_permissions(self, *, prompt: bool = False) -> dict[str, bool]:
        return check_permissions(prompt=prompt)

    def size(self) -> tuple[int, int]:
        did = Quartz.CGMainDisplayID()
        return int(Quartz.CGDisplayPixelsWide(did)), int(Quartz.CGDisplayPixelsHigh(did))

    def position(self) -> tuple[int, int]:
        ev = Quartz.CGEventCreate(None)
        loc = Quartz.CGEventGetLocation(ev)
        return int(round(loc.x)), int(round(loc.y))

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

    def to_logical_xy(self, x: float, y: float) -> tuple[float, float]:
        lw, lh = self.size()
        sw, sh = self._last_screenshot_size or (lw, lh)
        if sw > 0 and sh > 0 and (sw != lw or sh != lh):
            return float(x) * lw / sw, float(y) * lh / sh
        return float(x), float(y)

    def screenshot(
        self,
        region: tuple[int, int, int, int] | None = None,
    ) -> Image.Image:
        """Capture the live macOS desktop as an in-memory PIL.Image."""
        if region is None:
            rect = Quartz.CGDisplayBounds(Quartz.CGMainDisplayID())
        else:
            rx, ry, rw, rh = region
            rect = Quartz.CGRectMake(float(rx), float(ry), float(rw), float(rh))

        cg_img = Quartz.CGWindowListCreateImage(
            rect,
            Quartz.kCGWindowListOptionOnScreenOnly,
            Quartz.kCGNullWindowID,
            Quartz.kCGWindowImageDefault,
        )
        if cg_img is not None:
            rep = AppKit.NSBitmapImageRep.alloc().initWithCGImage_(cg_img)
            png_data = rep.representationUsingType_properties_(
                AppKit.NSBitmapImageFileTypePNG, None
            )
            if png_data is not None:
                img = Image.open(io.BytesIO(bytes(png_data)))
                img.load()
                if region is None:
                    self._last_screenshot_size = (img.width, img.height)
                return img

        # Fallback to native /usr/sbin/screencapture
        fd, tmp_path = tempfile.mkstemp(prefix="cua_mac_shot_", suffix=".png")
        os.close(fd)
        try:
            cmd = ["/usr/sbin/screencapture", "-x", "-t", "png"]
            if region is not None:
                rx, ry, rw, rh = region
                cmd.extend(["-R", f"{int(rx)},{int(ry)},{int(rw)},{int(rh)}"])
            cmd.append(tmp_path)
            subprocess.run(cmd, check=True, capture_output=True)
            with Image.open(tmp_path) as loaded:
                img = loaded.copy()
            if region is None:
                self._last_screenshot_size = (img.width, img.height)
            return img
        finally:
            if os.path.exists(tmp_path):
                os.unlink(tmp_path)

    def _post_mouse(self, event_type: int, x: float, y: float, cg_button: int, click_state: int = 1) -> None:
        ev = Quartz.CGEventCreateMouseEvent(None, event_type, (float(x), float(y)), cg_button)
        if click_state > 0:
            Quartz.CGEventSetIntegerValueField(ev, Quartz.kCGMouseEventClickState, int(click_state))
        Quartz.CGEventPost(Quartz.kCGHIDEventTap, ev)

    def move_to(self, x: float, y: float, duration: float = 0.0) -> None:
        self._check_failsafe()
        tx, ty = self.to_logical_xy(x, y)
        if duration <= 0:
            self._post_mouse(Quartz.kCGEventMouseMoved, tx, ty, Quartz.kCGMouseButtonLeft, click_state=0)
            self._pause()
            return

        sx, sy = self.position()
        steps = max(2, int(duration * 60))
        step_sleep = duration / steps
        for i in range(1, steps + 1):
            self._check_failsafe()
            ratio = i / steps
            cx = sx + (tx - sx) * ratio
            cy = sy + (ty - sy) * ratio
            self._post_mouse(Quartz.kCGEventMouseMoved, cx, cy, Quartz.kCGMouseButtonLeft, click_state=0)
            time.sleep(step_sleep)
        self._pause()

    def move_rel(self, dx: float, dy: float, duration: float = 0.0) -> None:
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
    ) -> None:
        self._check_failsafe()
        if x is not None and y is not None:
            lx, ly = self.to_logical_xy(x, y)
            self._post_mouse(Quartz.kCGEventMouseMoved, lx, ly, Quartz.kCGMouseButtonLeft, click_state=0)
            time.sleep(0.02)
        else:
            lx, ly = self.position()

        down_type, up_type, _, cg_btn = _button_events(button)
        for i in range(1, max(1, clicks) + 1):
            self._check_failsafe()
            self._post_mouse(down_type, lx, ly, cg_btn, click_state=i)
            time.sleep(0.02)
            self._post_mouse(up_type, lx, ly, cg_btn, click_state=i)
            if i < clicks:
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
        lx, ly = self.to_logical_xy(x, y) if (x is not None and y is not None) else self.position()
        down_type, _, _, cg_btn = _button_events(button)
        self._post_mouse(down_type, lx, ly, cg_btn, click_state=1)
        self._pause()

    def mouse_up(self, x: float | None = None, y: float | None = None, button: str = "left") -> None:
        self._check_failsafe()
        lx, ly = self.to_logical_xy(x, y) if (x is not None and y is not None) else self.position()
        _, up_type, _, cg_btn = _button_events(button)
        self._post_mouse(up_type, lx, ly, cg_btn, click_state=1)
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
        down_type, up_type, drag_type, cg_btn = _button_events(button)

        self._post_mouse(down_type, sx, sy, cg_btn, click_state=1)
        time.sleep(0.03)
        steps = max(8, int(max(duration, 0.1) * 60))
        step_sleep = max(duration, 0.1) / steps
        for i in range(1, steps + 1):
            self._check_failsafe()
            ratio = i / steps
            cx = sx + (tx - sx) * ratio
            cy = sy + (ty - sy) * ratio
            self._post_mouse(drag_type, cx, cy, cg_btn, click_state=1)
            time.sleep(step_sleep)
        self._post_mouse(up_type, tx, ty, cg_btn, click_state=1)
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
        ev = Quartz.CGEventCreateScrollWheelEvent(
            None,
            Quartz.kCGScrollEventUnitLine,
            2,
            int(clicks),
            int(horizontal),
        )
        Quartz.CGEventPost(Quartz.kCGHIDEventTap, ev)
        self._pause()

    def _resolve_keycode(self, key: str) -> int:
        norm = key.strip().lower()
        if norm in MAC_KEYCODES:
            return MAC_KEYCODES[norm]
        raise ValueError(f"Unsupported key name: {key!r}")

    def key_down(self, key: str, flags: int = 0) -> None:
        self._check_failsafe()
        keycode = self._resolve_keycode(key)
        ev = Quartz.CGEventCreateKeyboardEvent(None, keycode, True)
        if flags:
            Quartz.CGEventSetFlags(ev, flags)
        Quartz.CGEventPost(Quartz.kCGHIDEventTap, ev)

    def key_up(self, key: str, flags: int = 0) -> None:
        self._check_failsafe()
        keycode = self._resolve_keycode(key)
        ev = Quartz.CGEventCreateKeyboardEvent(None, keycode, False)
        if flags:
            Quartz.CGEventSetFlags(ev, flags)
        Quartz.CGEventPost(Quartz.kCGHIDEventTap, ev)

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
        flags = 0
        non_modifiers: list[str] = []
        modifiers: list[str] = []
        for k in keys:
            norm = k.strip().lower()
            if norm in MODIFIER_FLAGS:
                flags |= MODIFIER_FLAGS[norm]
                modifiers.append(norm)
            else:
                non_modifiers.append(norm)

        for mod in modifiers:
            self.key_down(mod, flags=flags)
            time.sleep(0.015)
        for key in non_modifiers:
            self.key_down(key, flags=flags)
            time.sleep(0.02)
            self.key_up(key, flags=flags)
        for mod in reversed(modifiers):
            self.key_up(mod, flags=0)
            time.sleep(0.015)
        self._pause()

    def write(self, text: str, interval: float = 0.01) -> None:
        """Type arbitrary ASCII or Unicode (including Chinese) text via CGEvent."""
        for ch in text:
            self._check_failsafe()
            if ch == "\n":
                self.press("return")
                continue
            if ch == "\t":
                self.press("tab")
                continue
            utf16_len = len(ch.encode("utf-16-le")) // 2
            ev_down = Quartz.CGEventCreateKeyboardEvent(None, 0, True)
            Quartz.CGEventKeyboardSetUnicodeString(ev_down, utf16_len, ch)
            Quartz.CGEventPost(Quartz.kCGHIDEventTap, ev_down)

            ev_up = Quartz.CGEventCreateKeyboardEvent(None, 0, False)
            Quartz.CGEventKeyboardSetUnicodeString(ev_up, utf16_len, ch)
            Quartz.CGEventPost(Quartz.kCGHIDEventTap, ev_up)
            if interval > 0:
                time.sleep(interval)
        self._pause()

    def paste_text(self, text: str) -> None:
        """Copy text to macOS pasteboard and press Cmd+V."""
        self._check_failsafe()
        pb = AppKit.NSPasteboard.generalPasteboard()
        pb.clearContents()
        pb.setString_forType_(text, AppKit.NSPasteboardTypeString)
        time.sleep(0.05)
        self.hotkey("command", "v")

    def list_windows(self, *, on_screen_only: bool = True) -> list[dict[str, Any]]:
        option = (
            Quartz.kCGWindowListOptionOnScreenOnly
            if on_screen_only
            else Quartz.kCGWindowListOptionAll
        )
        raw = Quartz.CGWindowListCopyWindowInfo(option, Quartz.kCGNullWindowID) or []
        windows: list[dict[str, Any]] = []
        for w in raw:
            bounds = w.get("kCGWindowBounds") or {}
            width = int(round(float(bounds.get("Width", 0))))
            height = int(round(float(bounds.get("Height", 0))))
            if width <= 0 or height <= 0:
                continue
            windows.append(
                {
                    "window_id": int(w.get("kCGWindowNumber", 0)),
                    "owner": str(w.get("kCGWindowOwnerName", "")),
                    "pid": int(w.get("kCGWindowOwnerPID", 0)),
                    "title": w.get("kCGWindowName") or "",
                    "layer": int(w.get("kCGWindowLayer", 0)),
                    "bounds": {
                        "x": int(round(float(bounds.get("X", 0)))),
                        "y": int(round(float(bounds.get("Y", 0)))),
                        "width": width,
                        "height": height,
                    },
                }
            )
        return windows

    def active_app(self) -> dict[str, Any]:
        app = AppKit.NSWorkspace.sharedWorkspace().frontmostApplication()
        if app is None:
            return {"name": "", "bundle_id": "", "pid": 0}
        return {
            "name": str(app.localizedName() or ""),
            "bundle_id": str(app.bundleIdentifier() or ""),
            "pid": int(app.processIdentifier()),
        }

    def open_app(self, app_name: str) -> None:
        subprocess.run(["/usr/bin/open", "-a", app_name], check=True)
        self._pause()

    def activate_app(self, app_name: str) -> str:
        safe = app_name.replace("\\", "\\\\").replace('"', '\\"')
        return self.run_applescript(f'tell application "{safe}" to activate')

    def quit_app(self, app_name: str) -> str:
        safe = app_name.replace("\\", "\\\\").replace('"', '\\"')
        return self.run_applescript(f'tell application "{safe}" to quit')

    def run_applescript(self, script: str) -> str:
        proc = subprocess.run(
            ["/usr/bin/osascript", "-e", script],
            capture_output=True,
            text=True,
            check=True,
        )
        return proc.stdout.strip()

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


class PyAutoGUICompat:
    """PyAutoGUI-compatible facade backed directly by MacOSDesktop."""

    FailSafeException = FailSafeException

    def __init__(self, desktop: MacOSDesktop) -> None:
        self._desktop = desktop

    @property
    def FAILSAFE(self) -> bool:
        return self._desktop.FAILSAFE

    @FAILSAFE.setter
    def FAILSAFE(self, value: bool) -> None:
        self._desktop.FAILSAFE = bool(value)

    @property
    def PAUSE(self) -> float:
        return self._desktop.PAUSE

    @PAUSE.setter
    def PAUSE(self, value: float) -> None:
        self._desktop.PAUSE = float(value)

    def size(self) -> tuple[int, int]:
        return self._desktop.size()

    def position(self) -> tuple[int, int]:
        return self._desktop.position()

    def screenshot(self, region: tuple[int, int, int, int] | None = None) -> Image.Image:
        return self._desktop.screenshot(region=region)

    def moveTo(self, x: float, y: float, duration: float = 0.0) -> None:
        self._desktop.move_to(x, y, duration=duration)

    def moveRel(self, dx: float, dy: float, duration: float = 0.0) -> None:
        self._desktop.move_rel(dx, dy, duration=duration)

    def click(
        self,
        x: float | None = None,
        y: float | None = None,
        clicks: int = 1,
        interval: float = 0.08,
        button: str = "left",
    ) -> None:
        self._desktop.click(x, y, clicks=clicks, interval=interval, button=button)

    def doubleClick(self, x: float | None = None, y: float | None = None, button: str = "left") -> None:
        self._desktop.double_click(x, y, button=button)

    def rightClick(self, x: float | None = None, y: float | None = None) -> None:
        self._desktop.right_click(x, y)

    def middleClick(self, x: float | None = None, y: float | None = None) -> None:
        self._desktop.middle_click(x, y)

    def mouseDown(self, x: float | None = None, y: float | None = None, button: str = "left") -> None:
        self._desktop.mouse_down(x, y, button=button)

    def mouseUp(self, x: float | None = None, y: float | None = None, button: str = "left") -> None:
        self._desktop.mouse_up(x, y, button=button)

    def dragTo(self, x: float, y: float, duration: float = 0.25, button: str = "left") -> None:
        self._desktop.drag_to(x, y, duration=duration, button=button)

    def scroll(
        self,
        clicks: int,
        x: float | None = None,
        y: float | None = None,
        horizontal: int = 0,
    ) -> None:
        self._desktop.scroll(clicks, x=x, y=y, horizontal=horizontal)

    def keyDown(self, key: str) -> None:
        self._desktop.key_down(key)

    def keyUp(self, key: str) -> None:
        self._desktop.key_up(key)

    def press(self, key: str, presses: int = 1, interval: float = 0.04) -> None:
        self._desktop.press(key, presses=presses, interval=interval)

    def hotkey(self, *keys: str) -> None:
        self._desktop.hotkey(*keys)

    def write(self, message: str, interval: float = 0.01) -> None:
        self._desktop.write(message, interval=interval)

    def typewrite(self, message: str, interval: float = 0.01) -> None:
        self._desktop.write(message, interval=interval)
