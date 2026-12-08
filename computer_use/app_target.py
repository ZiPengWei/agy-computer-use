"""Per-app scoped background controller supporting single and multi-app collaboration.

Each `AppTarget` binds to a specific application window (`window_id`, `pid`, `bounds`),
maintains its own window-local virtual AI cursor strictly inside that window, captures
fast per-window background screenshots (even when covered by other apps), and dispatches
mouse/keyboard/text actions without moving the user's physical mouse or stealing focus.
"""

from __future__ import annotations

import math
import time
from typing import Any

from PIL import Image


class AppTarget:
    """Scoped controller for a single desktop application window (supports multi-app workflows)."""

    def __init__(
        self,
        desktop: Any,
        query: str | int,
        *,
        launch: bool = True,
        background: bool = True,
    ) -> None:
        self._desktop = desktop
        self._query = query
        self._window_id: int = 0
        self._pid: int = 0
        self._owner: str = str(query) if isinstance(query, str) else f"Window {query}"
        self._title: str = ""
        self._bounds: dict[str, int] = {"x": 0, "y": 0, "width": 0, "height": 0}
        self._z_index: int = -1
        self._occluded: bool = False
        self._local_cursor: tuple[float, float] | None = None
        self._last_shot_size: tuple[int, int] | None = None

        win = self._desktop.resolve_app_window(query)
        if win is None and launch and isinstance(query, str):
            self._desktop.open_app(query, background=background)
            deadline = time.monotonic() + 4.0
            while time.monotonic() < deadline:
                win = self._desktop.resolve_app_window(query)
                if win is not None:
                    break
                time.sleep(0.12)

        if win is None:
            raise RuntimeError(f"Unable to locate an on-screen window for app {query!r}.")

        self._apply_window(win)
        self._desktop._hud.focus_app(
            self._owner,
            action="就绪",
            bounds=dict(self._bounds),
            window_id=self._window_id,
            pid=self._pid,
        )

    def _apply_window(self, win: dict[str, Any]) -> None:
        self._window_id = int(win.get("window_id", 0))
        self._pid = int(win.get("pid", 0))
        owner = str(win.get("owner", "") or "")
        if owner:
            self._owner = owner
        self._title = str(win.get("title", "") or "")
        b = win.get("bounds") or {}
        self._bounds = {
            "x": int(b.get("x", 0)),
            "y": int(b.get("y", 0)),
            "width": int(b.get("width", 0)),
            "height": int(b.get("height", 0)),
        }
        self._z_index = int(win.get("z_index", -1))
        self._occluded = bool(win.get("occluded", False))

        bw = max(4, self._bounds["width"])
        bh = max(4, self._bounds["height"])
        if self._local_cursor is None:
            self._local_cursor = (bw / 2.0, bh / 2.0)
        else:
            lx, ly = self._local_cursor
            self._local_cursor = (
                max(2.0, min(bw - 2.0, lx)),
                max(2.0, min(bh - 2.0, ly)),
            )

    @property
    def window_id(self) -> int:
        return self._window_id

    @property
    def pid(self) -> int:
        return self._pid

    @property
    def name(self) -> str:
        return self._owner

    @property
    def bounds(self) -> dict[str, int]:
        return dict(self._bounds)

    def refresh(self) -> dict[str, Any]:
        """Re-query live bounds, Z-order, and occlusion status for this app window."""
        win = None
        if self._window_id > 0:
            win = self._desktop.resolve_app_window(self._window_id)
        if win is None:
            win = self._desktop.resolve_app_window(self._query)
        if win is not None:
            self._apply_window(win)
        return self.info()

    def info(self) -> dict[str, Any]:
        lx, ly = self._local_cursor or (0.0, 0.0)
        return {
            "name": self._owner,
            "title": self._title,
            "pid": self._pid,
            "window_id": self._window_id,
            "bounds": dict(self._bounds),
            "z_index": self._z_index,
            "occluded": self._occluded,
            "virtual_cursor_local": {"x": round(lx, 1), "y": round(ly, 1)},
            "virtual_cursor_global": {
                "x": round(self._bounds["x"] + lx, 1),
                "y": round(self._bounds["y"] + ly, 1),
            },
        }

    def _window_dict(self) -> dict[str, Any]:
        return {
            "window_id": self._window_id,
            "pid": self._pid,
            "owner": self._owner,
            "title": self._title,
            "bounds": dict(self._bounds),
        }

    def _to_local_and_global(
        self, x: float, y: float, *, screen_coords: bool = False
    ) -> tuple[float, float, float, float]:
        bw = max(4.0, float(self._bounds["width"]))
        bh = max(4.0, float(self._bounds["height"]))
        bx = float(self._bounds["x"])
        by = float(self._bounds["y"])

        if screen_coords:
            lx = float(x) - bx
            ly = float(y) - by
        else:
            lx = float(x)
            ly = float(y)
            # Only apply Retina DPI scaling when screenshot aspect matches logical bounds isotropically.
            if self._last_shot_size is not None:
                sw, sh = self._last_shot_size
                if sw > 0 and sh > 0 and bw > 0 and bh > 0:
                    rx = sw / bw
                    ry = sh / bh
                    if rx > 1.25 and abs(rx - ry) < 0.08:
                        lx = lx / rx
                        ly = ly / ry

        lx = max(2.0, min(bw - 2.0, lx))
        ly = max(2.0, min(bh - 2.0, ly))
        return lx, ly, bx + lx, by + ly

    def screenshot(self) -> Image.Image:
        """Capture ONLY this app's window (works even when covered in the background)."""
        self.refresh()
        img = self._desktop.screenshot_window(self._window_id)
        self._last_shot_size = (img.width, img.height)
        return img

    def move_to(
        self,
        x: float,
        y: float,
        duration: float | None = None,
        *,
        screen_coords: bool = False,
        action: str = "移动鼠标",
        dragging: bool = False,
    ) -> tuple[float, float]:
        """Smoothly glide this app's simulated AI cursor strictly within its window bounds."""
        self._desktop._check_failsafe()
        self.refresh()
        start_lx, start_ly = self._local_cursor or (
            self._bounds["width"] / 2.0,
            self._bounds["height"] / 2.0,
        )
        sx = float(self._bounds["x"]) + start_lx
        sy = float(self._bounds["y"]) + start_ly

        tlx, tly, tx, ty = self._to_local_and_global(x, y, screen_coords=screen_coords)
        dur = self._desktop._auto_move_duration(sx, sy, tx, ty, duration)
        win_dict = self._window_dict()

        if dur <= 0.0:
            self._local_cursor = (tlx, tly)
            self._desktop._dispatch_move_in_window(
                win_dict, tx, ty, dragging=dragging, action=action
            )
            self._desktop._pause()
            return tlx, tly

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

        bx = float(self._bounds["x"])
        by = float(self._bounds["y"])
        bw = float(self._bounds["width"])
        bh = float(self._bounds["height"])

        self._desktop._hud.cursor(
            sx,
            sy,
            dragging=dragging,
            app=self._owner,
            action=action,
            bounds=dict(self._bounds),
            window_id=self._window_id,
            pid=self._pid,
        )

        steps = max(6, int(round(dur * 60.0)))
        start_t = time.monotonic()
        for i in range(1, steps + 1):
            self._desktop._check_failsafe()
            t = i / steps
            eased = 4.0 * t * t * t if t < 0.5 else 1.0 - ((-2.0 * t + 2.0) ** 3) / 2.0
            arc = math.sin(math.pi * t) * arc_amp if i < steps else 0.0
            cx = max(bx + 2.0, min(bx + bw - 2.0, sx + dx * eased + nx * arc))
            cy = max(by + 2.0, min(by + bh - 2.0, sy + dy * eased + ny * arc))
            self._local_cursor = (cx - bx, cy - by)
            self._desktop._dispatch_move_in_window(
                win_dict, cx, cy, dragging=dragging, action=action
            )
            remaining = (start_t + dur * t) - time.monotonic()
            if remaining > 0.0:
                time.sleep(remaining)

        self._local_cursor = (tlx, tly)
        self._desktop._pause()
        return tlx, tly

    def click(
        self,
        x: float | None = None,
        y: float | None = None,
        *,
        clicks: int = 1,
        interval: float = 0.08,
        button: str = "left",
        duration: float | None = None,
        screen_coords: bool = False,
    ) -> None:
        self._desktop._check_failsafe()
        self.refresh()
        btn_l = button.lower()
        if btn_l == "right":
            label = "右键点击"
        elif btn_l == "middle":
            label = "中键点击"
        elif clicks >= 2:
            label = "双击"
        else:
            label = "点击"

        if x is not None and y is not None:
            self.move_to(
                x, y, duration=duration, screen_coords=screen_coords, action=label
            )

        lx, ly = self._local_cursor or (
            self._bounds["width"] / 2.0,
            self._bounds["height"] / 2.0,
        )
        gx = float(self._bounds["x"]) + lx
        gy = float(self._bounds["y"]) + ly
        self._desktop._dispatch_click_in_window(
            self._window_dict(),
            gx,
            gy,
            button=btn_l,
            clicks=clicks,
            interval=interval,
            action=label,
        )
        self._desktop._pause()

    def double_click(
        self,
        x: float | None = None,
        y: float | None = None,
        *,
        button: str = "left",
        duration: float | None = None,
        screen_coords: bool = False,
    ) -> None:
        self.click(
            x,
            y,
            clicks=2,
            interval=0.06,
            button=button,
            duration=duration,
            screen_coords=screen_coords,
        )

    def right_click(
        self,
        x: float | None = None,
        y: float | None = None,
        *,
        duration: float | None = None,
        screen_coords: bool = False,
    ) -> None:
        self.click(
            x,
            y,
            clicks=1,
            button="right",
            duration=duration,
            screen_coords=screen_coords,
        )

    def drag_to(
        self,
        x: float,
        y: float,
        *,
        duration: float = 0.25,
        button: str = "left",
        screen_coords: bool = False,
    ) -> None:
        self._desktop._check_failsafe()
        self.refresh()
        slx, sly = self._local_cursor or (
            self._bounds["width"] / 2.0,
            self._bounds["height"] / 2.0,
        )
        sx = float(self._bounds["x"]) + slx
        sy = float(self._bounds["y"]) + sly
        tlx, tly, tx, ty = self._to_local_and_global(x, y, screen_coords=screen_coords)
        self._desktop._dispatch_drag_in_window(
            self._window_dict(),
            sx,
            sy,
            tx,
            ty,
            duration=duration,
            button=button,
        )
        self._local_cursor = (tlx, tly)
        self._desktop._pause()

    def scroll(
        self,
        clicks: int,
        x: float | None = None,
        y: float | None = None,
        *,
        horizontal: int = 0,
        screen_coords: bool = False,
    ) -> None:
        self._desktop._check_failsafe()
        self.refresh()
        if x is not None and y is not None:
            self.move_to(x, y, screen_coords=screen_coords, action="滚动页面")
        lx, ly = self._local_cursor or (
            self._bounds["width"] / 2.0,
            self._bounds["height"] / 2.0,
        )
        gx = float(self._bounds["x"]) + lx
        gy = float(self._bounds["y"]) + ly
        self._desktop._dispatch_scroll_in_window(
            self._window_dict(), gx, gy, clicks, horizontal
        )
        self._desktop._pause()

    def write(self, text: str, interval: float = 0.01) -> None:
        self._desktop._check_failsafe()
        self.refresh()
        self._desktop._dispatch_write_in_window(self._window_dict(), text, interval)
        self._desktop._pause()

    def paste_text(self, text: str) -> None:
        self._desktop._check_failsafe()
        self.refresh()
        self._desktop._dispatch_paste_in_window(self._window_dict(), text)
        self._desktop._pause()

    def press(self, key: str, presses: int = 1, interval: float = 0.04) -> None:
        self._desktop._check_failsafe()
        self.refresh()
        self._desktop._dispatch_press_in_window(
            self._window_dict(), key, presses, interval
        )
        self._desktop._pause()

    def hotkey(self, *keys: str) -> None:
        self._desktop._check_failsafe()
        self.refresh()
        self._desktop._dispatch_hotkey_in_window(self._window_dict(), keys)
        self._desktop._pause()

    def activate(self) -> str:
        """Explicitly bring this app to the foreground (only when user requests it)."""
        return self._desktop.activate_app(self._owner)

    def clear_hud(self) -> None:
        """Dismiss the live control badge, border, and simulated cursor for this app."""
        self._desktop._hud.clear(window_id=self._window_id, app=self._owner)
