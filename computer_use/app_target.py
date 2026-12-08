"""Per-app scoped background controller supporting single and multi-app collaboration.

Each `AppTarget` binds to a specific application window (`window_id`, `pid`, `bounds`),
maintains its own window-local virtual AI cursor strictly inside that window, captures
fast per-window background screenshots (even when covered by other apps), and dispatches
mouse/keyboard/text actions without moving the user's physical mouse or stealing focus.
"""

from __future__ import annotations

import math
import time
from pathlib import Path
from typing import Any

from PIL import Image

from .ocr_engine import _normalize_text, find_text_in_image, ocr_image
from .vision_tools import (
    compute_frame_diff,
    draw_set_of_marks,
    find_icon_template,
    format_elements_table,
)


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
        self._last_elements: list[dict[str, Any]] = []
        self._last_obs_image: Image.Image | None = None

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

    # --- Zero-Screenshot Semantic Grounding & Vision Helpers (v1.4.0) ---

    def elements(
        self,
        *,
        max_elements: int = 120,
        include_static_text: bool = True,
    ) -> list[dict[str, Any]]:
        """Scan this window's native accessibility UI tree (0 screenshots, ~20ms)."""
        self.refresh()
        elems = self._desktop.scan_window_elements(
            self._window_id,
            max_elements=max_elements,
            include_static_text=include_static_text,
        )
        self._last_elements = elems
        return elems

    def inspect_ui(
        self,
        *,
        include_ocr: bool = False,
        max_elements: int = 120,
    ) -> dict[str, Any]:
        """Return compact text-only UI control tree (+ optional offline OCR) with 0 image tokens."""
        self.refresh()
        elems = self.elements(max_elements=max_elements, include_static_text=True)
        ocr_lines: list[dict[str, Any]] = []
        if include_ocr or len(elems) == 0:
            img = self.screenshot()
            bw, bh = self._bounds["width"], self._bounds["height"]
            ocr_lines = ocr_image(img, logical_size=(bw, bh))
        return {
            "app": self.info(),
            "element_count": len(elems),
            "elements": elems,
            "summary": format_elements_table(elems, limit=max_elements),
            "ocr_lines": ocr_lines,
        }

    def click_element(
        self,
        element_id: int,
        *,
        clicks: int = 1,
        button: str = "left",
        duration: float | None = None,
    ) -> dict[str, Any]:
        """Click numbered element `[id]` from the latest `elements()` / `inspect_ui()` in background."""
        if not self._last_elements:
            self.elements()
        target = next((e for e in self._last_elements if int(e.get("id", 0)) == int(element_id)), None)
        if target is None:
            raise LookupError(f"Element [{element_id}] not found in {self._owner} ({len(self._last_elements)} cached).")
        cx = float(target["center"]["x"])
        cy = float(target["center"]["y"])
        self.click(cx, cy, clicks=clicks, button=button, duration=duration)
        return target

    def find_text(
        self,
        query: str,
        *,
        match: str = "contains",
        include_ax: bool = True,
        include_ocr: bool = True,
        fuzzy: bool = True,
    ) -> list[dict[str, Any]]:
        """Hybrid zero-image text search: Stage 1 AX/UIA tree (~15ms), Stage 2 native offline OCR (~180ms)."""
        self.refresh()
        queries = [q.strip() for q in str(query or "").split("|") if q.strip()]
        if not queries:
            return []

        bx, by = self._bounds["x"], self._bounds["y"]
        bw, bh = self._bounds["width"], self._bounds["height"]
        hits: list[dict[str, Any]] = []

        # Stage 1: Native Accessibility / UIA tree (0 screen capture!)
        is_zero_ax = getattr(self._desktop, "is_zero_ax_window", lambda _wid: False)(self._window_id)
        if include_ax and not is_zero_ax:
            elems = self.elements(include_static_text=True)
            seen_ids: set[int] = set()
            for q_raw in queries:
                q_norm = _normalize_text(q_raw)
                if not q_norm:
                    continue
                for el in elems:
                    eid = int(el.get("id", 0))
                    if eid in seen_ids:
                        continue
                    candidates_txt = [str(el.get("label") or ""), str(el.get("value") or "")]
                    matched_txt = ""
                    for txt in candidates_txt:
                        if not txt:
                            continue
                        t_norm = _normalize_text(txt)
                        if match == "exact":
                            if t_norm == q_norm or txt.strip().lower() == q_raw.strip().lower():
                                matched_txt = txt
                                break
                        else:
                            if q_norm in t_norm or q_raw.strip().lower() in txt.strip().lower():
                                matched_txt = txt
                                break
                    if matched_txt:
                        seen_ids.add(eid)
                        hits.append(
                            {
                                "text": matched_txt,
                                "matched": matched_txt,
                                "query": q_raw,
                                "source": "ax",
                                "role": el.get("role", ""),
                                "element_id": eid,
                                "score": 1.0,
                                "bounds": dict(el["bounds"]),
                                "center": dict(el["center"]),
                                "screen_center": {
                                    "x": bx + int(el["center"]["x"]),
                                    "y": by + int(el["center"]["y"]),
                                },
                            }
                        )

        # Stage 2: In-memory background window capture + native offline Vision/WinRT OCR (0 image tokens!)
        if not hits and include_ocr:
            img = self.screenshot()
            ocr_hits = find_text_in_image(
                img,
                query,
                match=match,
                fuzzy=fuzzy,
                logical_size=(bw, bh),
            )
            for h in ocr_hits:
                h["screen_center"] = {
                    "x": bx + int(h["center"]["x"]),
                    "y": by + int(h["center"]["y"]),
                }
                hits.append(h)

        for idx, h in enumerate(hits, start=1):
            h["index"] = idx
        return hits

    def click_text(
        self,
        query: str,
        *,
        occurrence: int = 1,
        offset_x: float = 0.0,
        offset_y: float = 0.0,
        clicks: int = 1,
        button: str = "left",
        match: str = "contains",
        fuzzy: bool = True,
        duration: float | None = None,
    ) -> dict[str, Any]:
        """Locate UI text via AX/UIA + offline OCR and click it in background with 0 image tokens."""
        hits = self.find_text(query, match=match, fuzzy=fuzzy)
        if not hits:
            raise LookupError(f"Text {query!r} not found in {self._owner!r}.")
        idx = (len(hits) - 1) if occurrence < 0 else (occurrence - 1)
        if idx < 0 or idx >= len(hits):
            raise IndexError(f"Occurrence {occurrence} out of range for {query!r} (found {len(hits)}).")
        chosen = hits[idx]
        tx = float(chosen["center"]["x"]) + float(offset_x)
        ty = float(chosen["center"]["y"]) + float(offset_y)
        self.click(tx, ty, clicks=clicks, button=button, duration=duration)
        return chosen

    def wait_text(
        self,
        query: str,
        *,
        wait_until: str = "appear",
        timeout: float = 20.0,
        poll_interval: float = 0.5,
        match: str = "contains",
        fuzzy: bool = False,
    ) -> dict[str, Any]:
        """Wait locally until `query` appears or disappears in this window (0 image tokens)."""
        mode = wait_until.strip().lower()
        if mode not in ("appear", "disappear"):
            raise ValueError(f"wait_until must be 'appear' or 'disappear', got {wait_until!r}")
        t0 = time.monotonic()
        polls = 0
        while True:
            self._desktop._check_failsafe()
            polls += 1
            hits = self.find_text(query, match=match, fuzzy=fuzzy)
            elapsed = round(time.monotonic() - t0, 2)
            if mode == "appear" and hits:
                return {"matched": True, "mode": mode, "elapsed_s": elapsed, "polls": polls, "hit": hits[0]}
            if mode == "disappear" and not hits:
                return {"matched": True, "mode": mode, "elapsed_s": elapsed, "polls": polls}
            if elapsed >= timeout:
                return {"matched": False, "timeout": True, "mode": mode, "elapsed_s": elapsed, "polls": polls}
            time.sleep(max(0.15, float(poll_interval)))

    def wait_change(
        self,
        *,
        threshold: float = 0.35,
        timeout: float = 10.0,
        poll_interval: float = 0.25,
    ) -> dict[str, Any]:
        """Wait locally until this app window visually changes (0 image tokens)."""
        base = self.screenshot()
        t0 = time.monotonic()
        polls = 0
        while True:
            self._desktop._check_failsafe()
            time.sleep(max(0.1, float(poll_interval)))
            polls += 1
            cur = self.screenshot()
            diff = compute_frame_diff(base, cur)
            elapsed = round(time.monotonic() - t0, 2)
            if diff >= threshold:
                return {"changed": True, "diff_pct": diff, "elapsed_s": elapsed, "polls": polls}
            if elapsed >= timeout:
                return {"changed": False, "timeout": True, "diff_pct": diff, "elapsed_s": elapsed, "polls": polls}

    def wait_stable(
        self,
        *,
        threshold: float = 0.20,
        timeout: float = 10.0,
        poll_interval: float = 0.30,
    ) -> dict[str, Any]:
        """Wait locally until this app window stops animating / changing (0 image tokens)."""
        prev = self.screenshot()
        t0 = time.monotonic()
        polls = 0
        while True:
            self._desktop._check_failsafe()
            time.sleep(max(0.12, float(poll_interval)))
            polls += 1
            cur = self.screenshot()
            diff = compute_frame_diff(prev, cur)
            elapsed = round(time.monotonic() - t0, 2)
            if diff <= threshold:
                return {"stable": True, "diff_pct": diff, "elapsed_s": elapsed, "polls": polls}
            prev = cur
            if elapsed >= timeout:
                return {"stable": False, "timeout": True, "diff_pct": diff, "elapsed_s": elapsed, "polls": polls}

    def find_icon(
        self,
        template: str | Path | Image.Image,
        *,
        threshold: float = 0.82,
    ) -> list[dict[str, Any]]:
        """Locate a textless UI icon inside this window via pure-Pillow ZNCC matching."""
        needle = template if isinstance(template, Image.Image) else Image.open(template)
        img = self.screenshot()
        matches = find_icon_template(img, needle, threshold=threshold)
        bw, bh = self._bounds["width"], self._bounds["height"]
        rx = img.width / max(1, bw)
        ry = img.height / max(1, bh)
        scale_down = rx > 1.25 and abs(rx - ry) < 0.08
        for m in matches:
            if scale_down:
                m["bounds"] = {
                    "x": int(round(m["bounds"]["x"] / rx)),
                    "y": int(round(m["bounds"]["y"] / ry)),
                    "width": max(1, int(round(m["bounds"]["width"] / rx))),
                    "height": max(1, int(round(m["bounds"]["height"] / ry))),
                }
                m["center"] = {
                    "x": m["bounds"]["x"] + m["bounds"]["width"] // 2,
                    "y": m["bounds"]["y"] + m["bounds"]["height"] // 2,
                }
        return matches

    def click_icon(
        self,
        template: str | Path | Image.Image,
        *,
        threshold: float = 0.82,
        clicks: int = 1,
        button: str = "left",
        duration: float | None = None,
    ) -> dict[str, Any]:
        """Find a textless icon via ZNCC and click it in the background."""
        matches = self.find_icon(template, threshold=threshold)
        if not matches:
            raise LookupError(f"Icon template not found in {self._owner!r} (threshold={threshold}).")
        best = matches[0]
        self.click(best["center"]["x"], best["center"]["y"], clicks=clicks, button=button, duration=duration)
        return best

    def observe(
        self,
        *,
        annotate_som: bool = True,
        skip_if_unchanged: bool = False,
        unchanged_threshold: float = 0.25,
    ) -> tuple[Image.Image | None, dict[str, Any]]:
        """Capture window + UI elements with optional Set-of-Marks `[1][2]` overlay & frame-diff dedup."""
        img = self.screenshot()
        elems = self.elements()
        diff_pct: float | None = None
        if skip_if_unchanged and self._last_obs_image is not None:
            diff_pct = compute_frame_diff(self._last_obs_image, img)
            if diff_pct <= unchanged_threshold:
                return None, {
                    "unchanged": True,
                    "diff_pct": diff_pct,
                    "app": self.info(),
                    "element_count": len(elems),
                    "summary": format_elements_table(elems),
                }
        self._last_obs_image = img
        out_img = (
            draw_set_of_marks(img, elems, logical_size=(self._bounds["width"], self._bounds["height"]))
            if (annotate_som and elems)
            else img
        )
        return out_img, {
            "unchanged": False,
            "diff_pct": diff_pct,
            "app": self.info(),
            "element_count": len(elems),
            "summary": format_elements_table(elems),
        }
