"""Direct macOS desktop controller built on native Quartz, AppKit, and Pillow.

Operates directly on the user's live macOS desktop session (no browser
sandboxing or environment isolation) with Retina coordinate mapping, Unicode /
Chinese text input, native window/app helpers, and top-left corner fail-safe.
"""

from __future__ import annotations

import ctypes
import ctypes.util
import io
import math
import os
import subprocess
import tempfile
import time
from typing import Any

import AppKit
import Quartz
from PIL import Image

from .hud import HudClient

_IGNORED_WINDOW_OWNERS = frozenset(
    {
        "",
        "Window Server",
        "Dock",
        "程序坞",
        "Control Center",
        "控制中心",
        "Notification Center",
        "通知中心",
        "SystemUIServer",
        "Spotlight",
        "聚焦",
    }
)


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

    def __init__(
        self,
        *,
        failsafe: bool = True,
        pause: float = 0.05,
        show_hud: bool = True,
        smooth_move: bool = True,
    ) -> None:
        self.FAILSAFE = failsafe
        self.PAUSE = pause
        self.SMOOTH_MOVE = bool(smooth_move)
        self._show_hud = bool(show_hud)
        self._hud = HudClient(enabled=self._show_hud)
        self._target_app = ""
        self._last_screenshot_size: tuple[int, int] | None = None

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
            if name and name not in _IGNORED_WINDOW_OWNERS:
                self._target_app = name
                return name
        except Exception:
            pass
        return self._target_app

    def _app_at_point(self, lx: float, ly: float) -> tuple[str, dict[str, int] | None]:
        """Identify the topmost normal app window under (lx, ly) in logical Quartz coordinates."""
        try:
            for w in self.list_windows(on_screen_only=True):
                if w.get("layer", 0) != 0:
                    continue
                owner = str(w.get("owner", "") or "")
                if owner in _IGNORED_WINDOW_OWNERS:
                    continue
                b = w.get("bounds") or {}
                bx = int(b.get("x", 0))
                by = int(b.get("y", 0))
                bw = int(b.get("width", 0))
                bh = int(b.get("height", 0))
                if bw < 60 or bh < 40:
                    continue
                if bx <= lx <= bx + bw and by <= ly <= by + bh:
                    self._target_app = owner
                    return owner, {"x": bx, "y": by, "width": bw, "height": bh}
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
            self._post_mouse(Quartz.kCGEventMouseMoved, tx, ty, Quartz.kCGMouseButtonLeft, click_state=0)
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
            self._post_mouse(Quartz.kCGEventMouseMoved, cx, cy, Quartz.kCGMouseButtonLeft, click_state=0)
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
            lx, ly = self.to_logical_xy(x, y)
        else:
            lx, ly = self.position()

        target_app, target_bounds = self._app_at_point(lx, ly)
        self._hud.click(
            lx,
            ly,
            button=btn_lower,
            clicks=clicks,
            app=target_app,
            action=click_label,
            bounds=target_bounds,
        )

        down_type, up_type, _, cg_btn = _button_events(button)
        for i in range(1, max(1, clicks) + 1):
            self._check_failsafe()
            self._post_mouse(down_type, lx, ly, cg_btn, click_state=i)
            time.sleep(0.02)
            self._post_mouse(up_type, lx, ly, cg_btn, click_state=i)
            if i < clicks:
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
            lx, ly = self.to_logical_xy(x, y)
        else:
            lx, ly = self.position()
        target_app, target_bounds = self._app_at_point(lx, ly)
        self._hud.cursor(
            lx,
            ly,
            dragging=True,
            app=target_app,
            action="按住鼠标",
            bounds=target_bounds,
        )
        down_type, _, _, cg_btn = _button_events(button)
        self._post_mouse(down_type, lx, ly, cg_btn, click_state=1)
        self._pause()

    def mouse_up(self, x: float | None = None, y: float | None = None, button: str = "left") -> None:
        self._check_failsafe()
        lx, ly = self.to_logical_xy(x, y) if (x is not None and y is not None) else self.position()
        target_app, target_bounds = self._app_at_point(lx, ly)
        _, up_type, _, cg_btn = _button_events(button)
        self._post_mouse(up_type, lx, ly, cg_btn, click_state=1)
        self._hud.cursor(
            lx,
            ly,
            dragging=False,
            app=target_app,
            action="释放鼠标",
            bounds=target_bounds,
        )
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
        down_type, up_type, drag_type, cg_btn = _button_events(button)

        self._hud.cursor(
            sx,
            sy,
            dragging=True,
            app=target_app,
            action="拖拽中",
            bounds=target_bounds,
        )
        self._post_mouse(down_type, sx, sy, cg_btn, click_state=1)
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
            self._post_mouse(drag_type, cx, cy, cg_btn, click_state=1)
            self._hud.cursor(
                cx,
                cy,
                dragging=True,
                app=target_app,
                action="拖拽中",
                bounds=target_bounds,
            )
            remaining = (start_t + dur * t) - time.monotonic()
            if remaining > 0.0:
                time.sleep(remaining)
        self._post_mouse(up_type, tx, ty, cg_btn, click_state=1)
        self._hud.cursor(
            tx,
            ty,
            dragging=False,
            app=target_app,
            action="完成拖拽",
            bounds=target_bounds,
        )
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
            lx, ly = self.to_logical_xy(x, y)
        else:
            lx, ly = self.position()
        target_app, target_bounds = self._app_at_point(lx, ly)
        self._hud.action("滚动页面", app=target_app, bounds=target_bounds)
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
        self._hud.action("输入文本", app=self._current_app_name())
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
        self._hud.action("粘贴文本", app=self._current_app_name())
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
        self._target_app = app_name
        self._hud.focus_app(app_name, action="打开应用")
        subprocess.run(["/usr/bin/open", "-a", app_name], check=True)
        self._pause()
        self._hud.focus_app(app_name, action="正在控制")

    def activate_app(self, app_name: str) -> str:
        self._target_app = app_name
        self._hud.focus_app(app_name, action="切换应用")
        safe = app_name.replace("\\", "\\\\").replace('"', '\\"')
        out = self.run_applescript(f'tell application "{safe}" to activate')
        self._hud.focus_app(app_name, action="正在控制")
        return out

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

    @property
    def SHOW_HUD(self) -> bool:
        return bool(getattr(self._desktop, "SHOW_HUD", True))

    @SHOW_HUD.setter
    def SHOW_HUD(self, value: bool) -> None:
        if hasattr(self._desktop, "set_hud"):
            self._desktop.set_hud(bool(value))

    @property
    def SMOOTH_MOVE(self) -> bool:
        return bool(getattr(self._desktop, "SMOOTH_MOVE", True))

    @SMOOTH_MOVE.setter
    def SMOOTH_MOVE(self, value: bool) -> None:
        if hasattr(self._desktop, "SMOOTH_MOVE"):
            self._desktop.SMOOTH_MOVE = bool(value)

    def size(self) -> tuple[int, int]:
        return self._desktop.size()

    def position(self) -> tuple[int, int]:
        return self._desktop.position()

    def screenshot(self, region: tuple[int, int, int, int] | None = None) -> Image.Image:
        return self._desktop.screenshot(region=region)

    def moveTo(self, x: float, y: float, duration: float | None = None) -> None:
        self._desktop.move_to(x, y, duration=duration)

    def moveRel(self, dx: float, dy: float, duration: float | None = None) -> None:
        self._desktop.move_rel(dx, dy, duration=duration)

    def click(
        self,
        x: float | None = None,
        y: float | None = None,
        clicks: int = 1,
        interval: float = 0.08,
        button: str = "left",
        duration: float | None = None,
    ) -> None:
        self._desktop.click(x, y, clicks=clicks, interval=interval, button=button, duration=duration)

    def doubleClick(
        self,
        x: float | None = None,
        y: float | None = None,
        button: str = "left",
        duration: float | None = None,
    ) -> None:
        self._desktop.double_click(x, y, button=button, duration=duration)

    def rightClick(
        self,
        x: float | None = None,
        y: float | None = None,
        duration: float | None = None,
    ) -> None:
        self._desktop.right_click(x, y, duration=duration)

    def middleClick(
        self,
        x: float | None = None,
        y: float | None = None,
        duration: float | None = None,
    ) -> None:
        self._desktop.middle_click(x, y, duration=duration)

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
