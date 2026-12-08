"""Direct macOS desktop controller built on native Quartz, AppKit, AXUIElement, and Pillow.

Supports non-intrusive background control by default (`USE_PHYSICAL_MOUSE = False`):
  - Never moves or hijacks the user's physical mouse cursor or steals foreground focus.
  - Scopes each controlled app's simulated AI cursor strictly inside its window bounds.
  - Captures fast (~120ms) per-window background screenshots even when occluded.
  - Supports simultaneous multi-app collaborative control via `desktop.app(...)` / `desktop.apps(...)`.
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

from .app_target import AppTarget
from .hud import HudClient, _read_hud_state
from .macos_ax import (
    IGNORED_WINDOW_OWNERS,
    annotate_windows_z_order,
    ax_click_in_window,
    ax_insert_text_in_window,
    ax_scan_window_elements,
    is_zero_ax_window,
    post_key_to_pid,
    post_mouse_to_pid,
    post_scroll_to_pid,
    resolve_macos_app_window,
)


class FailSafeException(RuntimeError):
    """Raised when the user's physical cursor reaches the top-left emergency stop corner."""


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
    """Direct macOS desktop controller with zero-cursor-hijack background & multi-app support."""

    def __init__(
        self,
        *,
        failsafe: bool = True,
        pause: float = 0.05,
        show_hud: bool = True,
        smooth_move: bool = True,
        use_physical_mouse: bool = False,
    ) -> None:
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

    @property
    def SHOW_HUD(self) -> bool:
        return self._show_hud

    @SHOW_HUD.setter
    def SHOW_HUD(self, value: bool) -> None:
        self.set_hud(bool(value))

    def set_hud(self, enabled: bool = True) -> None:
        """Enable or disable the live per-window app-control badge and simulated cursor."""
        self._show_hud = bool(enabled)
        self._hud.enabled = self._show_hud
        if not self._show_hud:
            self._hud.clear()

    def clear_hud(self, *, app: str | None = None, window_id: int | None = None) -> None:
        """Immediately hide one app's HUD track (or all tracks if unspecified)."""
        self._hud.clear(app=app, window_id=window_id)

    def set_target_app(self, app_name: str, action: str | None = None) -> None:
        """Bind default background target app and display its window-anchored badge."""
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
        return check_permissions(prompt=prompt)

    def size(self) -> tuple[int, int]:
        did = Quartz.CGMainDisplayID()
        return int(Quartz.CGDisplayPixelsWide(did)), int(Quartz.CGDisplayPixelsHigh(did))

    def physical_position(self) -> tuple[int, int]:
        """Read the user's real OS mouse cursor position."""
        ev = Quartz.CGEventCreate(None)
        loc = Quartz.CGEventGetLocation(ev)
        return int(round(loc.x)), int(round(loc.y))

    def position(self) -> tuple[int, int]:
        """Return AI virtual cursor position (or physical cursor if USE_PHYSICAL_MOUSE=True)."""
        if self.USE_PHYSICAL_MOUSE:
            return self.physical_position()
        if self._virtual_pos is None:
            px, py = self.physical_position()
            self._virtual_pos = (float(px), float(py))
        return int(round(self._virtual_pos[0])), int(round(self._virtual_pos[1]))

    def _check_failsafe(self) -> None:
        if not self.FAILSAFE:
            return
        # Always check the user's real physical cursor so top-left (0, 0) works as emergency stop.
        x, y = self.physical_position()
        if x <= 4 and y <= 4:
            raise FailSafeException(
                "Fail-safe triggered: physical mouse cursor is in the top-left corner (0, 0)."
            )

    def _pause(self) -> None:
        if self.PAUSE > 0:
            time.sleep(self.PAUSE)

    def _hud_pid(self) -> int:
        state = _read_hud_state()
        return int(state.get("pid", 0)) if state else 0

    def to_logical_xy(self, x: float, y: float) -> tuple[float, float]:
        lw, lh = self.size()
        sw, sh = self._last_screenshot_size or (lw, lh)
        if sw > 0 and sh > 0 and (sw != lw or sh != lh):
            return float(x) * lw / sw, float(y) * lh / sh
        return float(x), float(y)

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
        """Capture the live macOS desktop quickly (~100ms via screencapture) as an in-memory PIL.Image."""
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
        except Exception:
            # Fallback to CoreGraphics capture if screencapture fails.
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
            raise
        finally:
            if os.path.exists(tmp_path):
                os.unlink(tmp_path)

    def screenshot_window(self, window_id_or_app: int | str) -> Image.Image:
        """Capture a specific app window (~120ms), even when occluded behind other apps."""
        win = self.resolve_app_window(window_id_or_app)
        if win is None:
            raise RuntimeError(f"Window not found for {window_id_or_app!r}")
        wid = int(win["window_id"])
        fd, tmp_path = tempfile.mkstemp(prefix="cua_mac_win_", suffix=".png")
        os.close(fd)
        try:
            subprocess.run(
                ["/usr/sbin/screencapture", "-x", "-o", "-l", str(wid), tmp_path],
                check=True,
                capture_output=True,
            )
            with Image.open(tmp_path) as loaded:
                return loaded.copy()
        finally:
            if os.path.exists(tmp_path):
                os.unlink(tmp_path)

    def list_windows(self, *, on_screen_only: bool = True) -> list[dict[str, Any]]:
        option = (
            Quartz.kCGWindowListOptionOnScreenOnly
            if on_screen_only
            else Quartz.kCGWindowListOptionAll
        )
        raw = Quartz.CGWindowListCopyWindowInfo(option, Quartz.kCGNullWindowID) or []
        hud_pid = self._hud_pid()
        windows: list[dict[str, Any]] = []
        for w in raw:
            pid = int(w.get("kCGWindowOwnerPID", 0))
            if hud_pid and pid == hud_pid:
                continue
            bounds = w.get("kCGWindowBounds") or {}
            width = int(round(float(bounds.get("Width", 0))))
            height = int(round(float(bounds.get("Height", 0))))
            if width <= 0 or height <= 0:
                continue
            windows.append(
                {
                    "window_id": int(w.get("kCGWindowNumber", 0)),
                    "owner": str(w.get("kCGWindowOwnerName", "")),
                    "pid": pid,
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
        return annotate_windows_z_order(windows)

    def resolve_app_window(self, query: str | int) -> dict[str, Any] | None:
        hud_pid = self._hud_pid()
        ignore = {hud_pid} if hud_pid else set()
        return resolve_macos_app_window(
            query, self.list_windows(on_screen_only=True), ignore_pids=ignore
        )

    def app(
        self,
        query: str | int,
        *,
        launch: bool = True,
        background: bool = True,
    ) -> AppTarget:
        """Bind a scoped non-intrusive controller to a specific app window (safe for multi-app use)."""
        return AppTarget(self, query, launch=launch, background=background)

    def apps(
        self,
        *queries: str | int,
        launch: bool = True,
        background: bool = True,
    ) -> list[AppTarget]:
        """Bind multiple apps simultaneously for collaborative multi-app automation."""
        return [self.app(q, launch=launch, background=background) for q in queries]

    def is_zero_ax_window(self, window_id: int) -> bool:
        return is_zero_ax_window(window_id)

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
        return ax_scan_window_elements(
            int(win["pid"]),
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
        # Prefer explicitly bound target window if point is inside it (works even when occluded!).
        if self._target_window_id > 0:
            for w in wins:
                if int(w["window_id"]) == self._target_window_id:
                    b = w["bounds"]
                    if (
                        b["x"] <= lx <= b["x"] + b["width"]
                        and b["y"] <= ly <= b["y"] + b["height"]
                    ):
                        return w
                    break

        for w in wins:
            if w.get("layer", 0) != 0:
                continue
            owner = str(w.get("owner", "") or "")
            if owner in IGNORED_WINDOW_OWNERS:
                continue
            b = w["bounds"]
            if b["width"] < 60 or b["height"] < 40:
                continue
            if (
                b["x"] <= lx <= b["x"] + b["width"]
                and b["y"] <= ly <= b["y"] + b["height"]
            ):
                self._target_app = owner
                self._target_window_id = int(w["window_id"])
                return w

        if self._target_window_id > 0:
            w = self.resolve_app_window(self._target_window_id)
            if w is not None:
                return w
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
        active = self.active_app()
        if active.get("name"):
            return self.resolve_app_window(str(active["name"]))
        return None

    def _clamp_to_window(
        self, x: float, y: float, win: dict[str, Any] | None
    ) -> tuple[float, float]:
        if win is None:
            return x, y
        b = win["bounds"]
        cx = max(b["x"] + 2.0, min(b["x"] + b["width"] - 2.0, x))
        cy = max(b["y"] + 2.0, min(b["y"] + b["height"] - 2.0, y))
        return cx, cy

    def _post_physical_mouse(
        self, event_type: int, x: float, y: float, cg_button: int, click_state: int = 1
    ) -> None:
        ev = Quartz.CGEventCreateMouseEvent(
            None, event_type, (float(x), float(y)), cg_button
        )
        if click_state > 0:
            Quartz.CGEventSetIntegerValueField(
                ev, Quartz.kCGMouseEventClickState, int(click_state)
            )
        Quartz.CGEventPost(Quartz.kCGHIDEventTap, ev)

    # --- Internal per-window dispatch helpers (used by AppTarget & MacOSDesktop) ---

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
        wid = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None
        if wid > 0:
            self._window_cursors[wid] = (cx, cy)

        _, _, drag_type, cg_btn = _button_events(button)
        ev_type = drag_type if dragging else Quartz.kCGEventMouseMoved

        if self.USE_PHYSICAL_MOUSE:
            self._post_physical_mouse(
                ev_type, cx, cy, cg_btn, click_state=1 if dragging else 0
            )
        elif pid > 0:
            post_mouse_to_pid(
                pid, wid, ev_type, cx, cy, cg_btn, click_state=1 if dragging else 0
            )

        self._hud.cursor(
            cx,
            cy,
            dragging=dragging,
            app=owner,
            action=action,
            bounds=bounds,
            window_id=wid or None,
            pid=pid or None,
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
        wid = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None
        if wid > 0:
            self._window_cursors[wid] = (cx, cy)

        self._hud.click(
            cx,
            cy,
            button=button,
            clicks=clicks,
            app=owner,
            action=action,
            bounds=bounds,
            window_id=wid or None,
            pid=pid or None,
        )

        down_type, up_type, _, cg_btn = _button_events(button)
        if self.USE_PHYSICAL_MOUSE:
            for i in range(1, max(1, clicks) + 1):
                self._check_failsafe()
                self._post_physical_mouse(down_type, cx, cy, cg_btn, click_state=i)
                time.sleep(0.02)
                self._post_physical_mouse(up_type, cx, cy, cg_btn, click_state=i)
                if i < clicks:
                    time.sleep(interval)
            return

        # Background non-intrusive click: Tier 1 AXUIElement, Tier 2 CGEventPostToPid.
        ax_ok = False
        if pid > 0:
            ax_ok = ax_click_in_window(
                pid, wid, cx, cy, button=button, clicks=clicks, bounds=bounds
            )
        if not ax_ok and pid > 0:
            for i in range(1, max(1, clicks) + 1):
                self._check_failsafe()
                post_mouse_to_pid(pid, wid, down_type, cx, cy, cg_btn, click_state=i)
                time.sleep(0.02)
                post_mouse_to_pid(pid, wid, up_type, cx, cy, cg_btn, click_state=i)
                if i < clicks:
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
        wid = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None
        down_type, up_type, drag_type, cg_btn = _button_events(button)

        self._hud.cursor(
            sx, sy, dragging=True, app=owner, action="拖拽中", bounds=bounds,
            window_id=wid or None, pid=pid or None,
        )
        if self.USE_PHYSICAL_MOUSE:
            self._post_physical_mouse(down_type, sx, sy, cg_btn, click_state=1)
        elif pid > 0:
            post_mouse_to_pid(pid, wid, down_type, sx, sy, cg_btn, click_state=1)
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
            self._virtual_pos = (cx, cy)
            if wid > 0:
                self._window_cursors[wid] = (cx, cy)
            if self.USE_PHYSICAL_MOUSE:
                self._post_physical_mouse(drag_type, cx, cy, cg_btn, click_state=1)
            elif pid > 0:
                post_mouse_to_pid(pid, wid, drag_type, cx, cy, cg_btn, click_state=1)
            self._hud.cursor(
                cx, cy, dragging=True, app=owner, action="拖拽中", bounds=bounds,
                window_id=wid or None, pid=pid or None,
            )
            remaining = (start_t + dur * t) - time.monotonic()
            if remaining > 0.0:
                time.sleep(remaining)

        if self.USE_PHYSICAL_MOUSE:
            self._post_physical_mouse(up_type, tx, ty, cg_btn, click_state=1)
        elif pid > 0:
            post_mouse_to_pid(pid, wid, up_type, tx, ty, cg_btn, click_state=1)
        self._virtual_pos = (tx, ty)
        if wid > 0:
            self._window_cursors[wid] = (tx, ty)
        self._hud.cursor(
            tx, ty, dragging=False, app=owner, action="完成拖拽", bounds=bounds,
            window_id=wid or None, pid=pid or None,
        )

    def _dispatch_scroll_in_window(
        self,
        win: dict[str, Any] | None,
        gx: float,
        gy: float,
        clicks: int,
        horizontal: int = 0,
    ) -> None:
        cx, cy = self._clamp_to_window(gx, gy, win)
        wid = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None
        self._hud.action(
            "滚动页面", app=owner, bounds=bounds, window_id=wid or None, pid=pid or None
        )
        if self.USE_PHYSICAL_MOUSE or pid <= 0:
            ev = Quartz.CGEventCreateScrollWheelEvent(
                None, Quartz.kCGScrollEventUnitLine, 2, int(clicks), int(horizontal)
            )
            Quartz.CGEventPost(Quartz.kCGHIDEventTap, ev)
        else:
            post_scroll_to_pid(pid, wid, cx, cy, int(clicks), int(horizontal))

    def _dispatch_press_in_window(
        self,
        win: dict[str, Any] | None,
        key: str,
        presses: int = 1,
        interval: float = 0.04,
    ) -> None:
        wid = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None
        keycode = self._resolve_keycode(key)
        self._hud.action(
            f"按键 {key}", app=owner, bounds=bounds, window_id=wid or None, pid=pid or None
        )
        for i in range(max(1, presses)):
            self._check_failsafe()
            if self.USE_PHYSICAL_MOUSE or pid <= 0:
                self.key_down(key)
                time.sleep(0.02)
                self.key_up(key)
            else:
                post_key_to_pid(pid, keycode, True)
                time.sleep(0.02)
                post_key_to_pid(pid, keycode, False)
            if i + 1 < presses:
                time.sleep(interval)

    def _dispatch_hotkey_in_window(
        self, win: dict[str, Any] | None, keys: tuple[str, ...]
    ) -> None:
        if not keys:
            return
        wid = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None
        self._hud.action(
            f"快捷键 {'+'.join(keys)}",
            app=owner,
            bounds=bounds,
            window_id=wid or None,
            pid=pid or None,
        )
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

        if self.USE_PHYSICAL_MOUSE or pid <= 0:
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
            return

        for mod in modifiers:
            post_key_to_pid(pid, self._resolve_keycode(mod), True, flags=flags)
            time.sleep(0.015)
        for key in non_modifiers:
            kc = self._resolve_keycode(key)
            post_key_to_pid(pid, kc, True, flags=flags)
            time.sleep(0.02)
            post_key_to_pid(pid, kc, False, flags=flags)
        for mod in reversed(modifiers):
            post_key_to_pid(pid, self._resolve_keycode(mod), False, flags=0)
            time.sleep(0.015)

    def _dispatch_write_in_window(
        self, win: dict[str, Any] | None, text: str, interval: float = 0.01
    ) -> None:
        wid = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None
        self._hud.action(
            "输入文本", app=owner, bounds=bounds, window_id=wid or None, pid=pid or None
        )
        if not self.USE_PHYSICAL_MOUSE and pid > 0:
            if "\n" not in text and "\t" not in text:
                if ax_insert_text_in_window(pid, wid, text, bounds=bounds):
                    return
            for ch in text:
                self._check_failsafe()
                if ch == "\n":
                    post_key_to_pid(pid, MAC_KEYCODES["return"], True)
                    time.sleep(0.015)
                    post_key_to_pid(pid, MAC_KEYCODES["return"], False)
                elif ch == "\t":
                    post_key_to_pid(pid, MAC_KEYCODES["tab"], True)
                    time.sleep(0.015)
                    post_key_to_pid(pid, MAC_KEYCODES["tab"], False)
                else:
                    post_key_to_pid(pid, 0, True, unicode_char=ch)
                    post_key_to_pid(pid, 0, False, unicode_char=ch)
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
            utf16_len = len(ch.encode("utf-16-le")) // 2
            ev_down = Quartz.CGEventCreateKeyboardEvent(None, 0, True)
            Quartz.CGEventKeyboardSetUnicodeString(ev_down, utf16_len, ch)
            Quartz.CGEventPost(Quartz.kCGHIDEventTap, ev_down)

            ev_up = Quartz.CGEventCreateKeyboardEvent(None, 0, False)
            Quartz.CGEventKeyboardSetUnicodeString(ev_up, utf16_len, ch)
            Quartz.CGEventPost(Quartz.kCGHIDEventTap, ev_up)
            if interval > 0:
                time.sleep(interval)

    def _dispatch_paste_in_window(self, win: dict[str, Any] | None, text: str) -> None:
        wid = int(win["window_id"]) if win else 0
        pid = int(win["pid"]) if win else 0
        owner = str(win.get("owner", "")) if win else self._target_app
        bounds = win.get("bounds") if win else None
        self._hud.action(
            "输入文本", app=owner, bounds=bounds, window_id=wid or None, pid=pid or None
        )
        if not self.USE_PHYSICAL_MOUSE and pid > 0:
            # Never clobber user's clipboard in background mode!
            if ax_insert_text_in_window(pid, wid, text, bounds=bounds):
                return
            self._dispatch_write_in_window(win, text, interval=0.005)
            return

        pb = AppKit.NSPasteboard.generalPasteboard()
        pb.clearContents()
        pb.setString_forType_(text, AppKit.NSPasteboardTypeString)
        time.sleep(0.05)
        self.hotkey("command", "v")

    # --- Public MacOSDesktop mouse & keyboard API ---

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
        tx, ty = self._clamp_to_window(tx, ty, win)

        wid = int(win["window_id"]) if win else 0
        if not self.USE_PHYSICAL_MOUSE and win is not None:
            # Always start simulated cursor inside THIS target window (never glide from outside!).
            if wid in self._window_cursors:
                sx, sy = self._window_cursors[wid]
            else:
                b = win["bounds"]
                sx, sy = b["x"] + b["width"] / 2.0, b["y"] + b["height"] / 2.0
        else:
            sx, sy = self.position()

        dur = self._auto_move_duration(sx, sy, tx, ty, duration)
        if dur <= 0.0:
            self._dispatch_move_in_window(win, tx, ty, dragging=dragging, action=action)
            self._pause()
            return

        dx = tx - sx
        dy = ty - sy
        dist = math.hypot(dx, dy)
        if dist >= 20.0:
            nx = -dy / dist
            ny = dx / dist
            arc_amp = min(20.0, dist * 0.05) * (1.0 if dx >= 0 else -1.0)
        else:
            nx = 0.0
            ny = 0.0
            arc_amp = 0.0

        self._hud.cursor(
            sx,
            sy,
            dragging=dragging,
            app=win["owner"] if win else self._target_app,
            action=action,
            bounds=win["bounds"] if win else None,
            window_id=wid or None,
            pid=win["pid"] if win else None,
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
            self._dispatch_move_in_window(win, cx, cy, dragging=dragging, action=action)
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

        win = self._resolve_window_for_point(lx, ly)
        self._dispatch_click_in_window(
            win, lx, ly, button=btn_lower, clicks=clicks, interval=interval, action=click_label
        )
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
            self.move_to(x, y, duration=duration, action="按住鼠标")
            lx, ly = self.to_logical_xy(x, y)
        else:
            lx, ly = self.position()
        win = self._resolve_window_for_point(lx, ly)
        cx, cy = self._clamp_to_window(lx, ly, win)
        down_type, _, _, cg_btn = _button_events(button)
        if self.USE_PHYSICAL_MOUSE or not win:
            self._post_physical_mouse(down_type, cx, cy, cg_btn, click_state=1)
        else:
            post_mouse_to_pid(int(win["pid"]), int(win["window_id"]), down_type, cx, cy, cg_btn, 1)
        self._hud.cursor(
            cx, cy, dragging=True, app=win["owner"] if win else self._target_app,
            action="按住鼠标", bounds=win["bounds"] if win else None,
            window_id=win["window_id"] if win else None, pid=win["pid"] if win else None,
        )
        self._pause()

    def mouse_up(self, x: float | None = None, y: float | None = None, button: str = "left") -> None:
        self._check_failsafe()
        lx, ly = self.to_logical_xy(x, y) if (x is not None and y is not None) else self.position()
        win = self._resolve_window_for_point(lx, ly)
        cx, cy = self._clamp_to_window(lx, ly, win)
        _, up_type, _, cg_btn = _button_events(button)
        if self.USE_PHYSICAL_MOUSE or not win:
            self._post_physical_mouse(up_type, cx, cy, cg_btn, click_state=1)
        else:
            post_mouse_to_pid(int(win["pid"]), int(win["window_id"]), up_type, cx, cy, cg_btn, 1)
        self._hud.cursor(
            cx, cy, dragging=False, app=win["owner"] if win else self._target_app,
            action="释放鼠标", bounds=win["bounds"] if win else None,
            window_id=win["window_id"] if win else None, pid=win["pid"] if win else None,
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
        tx, ty = self.to_logical_xy(x, y)
        win = self._resolve_window_for_point(tx, ty)
        sx, sy = self.position()
        self._dispatch_drag_in_window(win, sx, sy, tx, ty, duration=duration, button=button)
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
        win = self._resolve_window_for_point(lx, ly)
        self._dispatch_scroll_in_window(win, lx, ly, clicks, horizontal)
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

    def write(self, text: str, interval: float = 0.01) -> None:
        """Type arbitrary ASCII or Unicode (including Chinese) text."""
        win = self._resolve_active_target_window()
        self._dispatch_write_in_window(win, text, interval=interval)
        self._pause()

    def paste_text(self, text: str) -> None:
        """Insert text into target app (background-safe without clobbering user clipboard)."""
        self._check_failsafe()
        win = self._resolve_active_target_window()
        self._dispatch_paste_in_window(win, text)
        self._pause()

    def active_app(self) -> dict[str, Any]:
        app = AppKit.NSWorkspace.sharedWorkspace().frontmostApplication()
        if app is None:
            return {"name": "", "bundle_id": "", "pid": 0}
        return {
            "name": str(app.localizedName() or ""),
            "bundle_id": str(app.bundleIdentifier() or ""),
            "pid": int(app.processIdentifier()),
        }

    def open_app(self, app_name: str, *, background: bool = True) -> None:
        """Open an app. Defaults to `background=True` (`open -g -a`) so focus is not stolen."""
        self._target_app = app_name
        cmd = ["/usr/bin/open", "-g", "-a", app_name] if background else ["/usr/bin/open", "-a", app_name]
        subprocess.run(cmd, check=True)
        self._pause()

        win = None
        deadline = time.monotonic() + 1.0
        while time.monotonic() < deadline:
            win = self.resolve_app_window(app_name)
            if win is not None:
                break
            time.sleep(0.08)

        if win is not None:
            self._target_window_id = int(win["window_id"])
            self._target_app = str(win["owner"] or app_name)
            self._hud.focus_app(
                self._target_app,
                action="后台就绪" if background else "已打开",
                bounds=win["bounds"],
                window_id=win["window_id"],
                pid=win["pid"],
            )
        else:
            self._hud.focus_app(app_name, action="已打开")

    def activate_app(self, app_name: str) -> str:
        """Explicitly bring an app to the foreground when requested."""
        self._target_app = app_name
        safe = app_name.replace("\\", "\\\\").replace('"', '\\"')
        out = self.run_applescript(f'tell application "{safe}" to activate')
        win = self.resolve_app_window(app_name)
        if win is not None:
            self._target_window_id = int(win["window_id"])
            self._target_app = str(win["owner"] or app_name)
            self._hud.focus_app(
                self._target_app,
                action="正在控制",
                bounds=win["bounds"],
                window_id=win["window_id"],
                pid=win["pid"],
            )
        return out

    def quit_app(self, app_name: str) -> str:
        win = self.resolve_app_window(app_name)
        if win is not None:
            self._hud.clear(window_id=win["window_id"], app=win["owner"])
        else:
            self._hud.clear(app=app_name)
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
    """PyAutoGUI-compatible facade backed directly by MacOSDesktop or WindowsDesktop."""

    FailSafeException = FailSafeException

    def __init__(self, desktop: Any) -> None:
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

    @property
    def USE_PHYSICAL_MOUSE(self) -> bool:
        return bool(getattr(self._desktop, "USE_PHYSICAL_MOUSE", False))

    @USE_PHYSICAL_MOUSE.setter
    def USE_PHYSICAL_MOUSE(self, value: bool) -> None:
        if hasattr(self._desktop, "USE_PHYSICAL_MOUSE"):
            self._desktop.USE_PHYSICAL_MOUSE = bool(value)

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
        self._desktop.click(
            x, y, clicks=clicks, interval=interval, button=button, duration=duration
        )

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

    def mouseDown(
        self,
        x: float | None = None,
        y: float | None = None,
        button: str = "left",
    ) -> None:
        self._desktop.mouse_down(x, y, button=button)

    def mouseUp(
        self,
        x: float | None = None,
        y: float | None = None,
        button: str = "left",
    ) -> None:
        self._desktop.mouse_up(x, y, button=button)

    def dragTo(
        self,
        x: float,
        y: float,
        duration: float = 0.25,
        button: str = "left",
    ) -> None:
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
