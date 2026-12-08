"""macOS native AppKit per-window Z-ordered multi-app HUD overlay.

Key properties:
  - Creates one lightweight transparent click-through NSWindow PER controlled
    target app window at `NSNormalWindowLevel`, ordered immediately above that
    specific target `window_id` via `orderWindow_relativeTo_(NSWindowAbove, wid)`.
  - Naturally occluded by any foreground window the user places on top of the
    controlled app (never bleeds glow frames, badges, or cursors onto the user's
    active foreground apps!).
  - Clips simulated AI pointer, comet trail, and click ripples strictly inside
    the target app's window bounds.
  - Supports simultaneous multi-app collaborative control with harmonious
    per-app accent colors and indexed badges (`协同控制 [1/2] · <App>`).
  - Excluded from AI screenshots (`NSWindowSharingNone`), zero Dock icon,
    click-through, never steals focus, and auto-fades when idle.
"""

from __future__ import annotations

import json
import math
import os
import signal
import socket
import time
from collections import deque
from dataclasses import dataclass, field
from typing import Any

import AppKit
import Foundation
import Quartz
import objc

from .hud import HUD_STATE_PATH

IDLE_TIMEOUT_SEC = 12.0
FADE_DURATION_SEC = 1.0
RIPPLE_DURATION_SEC = 0.50
WINDOW_POLL_INTERVAL_SEC = 0.08
FPS_INTERVAL_SEC = 1.0 / 60.0

PAD_X = 14.0
PAD_TOP = 42.0
PAD_BOTTOM = 14.0
MIN_OVERLAY_WIDTH = 340.0

TRACK_PALETTES: list[tuple[float, float, float]] = [
    (1.00, 0.55, 0.26),  # Warm Orange
    (0.22, 0.74, 0.98),  # Sky Cyan
    (0.20, 0.84, 0.60),  # Emerald
    (0.66, 0.55, 0.98),  # Soft Violet
]

IGNORED_OWNERS = frozenset(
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


@dataclass
class ClickRipple:
    x: float
    y: float
    button: str
    started_at: float
    delay: float = 0.0


@dataclass
class AppOverlayTrack:
    window_id: int
    target_app: str
    display_app_name: str
    palette_idx: int
    pid: int = 0
    action_label: str = ""
    window_bounds: dict[str, float] | None = None

    active: bool = True
    visible_alpha: float = 1.0
    last_event_at: float = 0.0

    cursor_x: float | None = None
    cursor_y: float | None = None
    dragging: bool = False
    last_click_press_at: float = 0.0
    trail: deque[tuple[float, float, float]] = field(default_factory=lambda: deque(maxlen=15))
    ripples: list[ClickRipple] = field(default_factory=list)

    ns_window: Any = None
    ns_view: Any = None
    overlay_window_id: int = 0
    ordered_visible: bool = False
    last_frame: tuple[float, float, float, float] | None = None
    needs_redraw: bool = True


def _rgba(r: float, g: float, b: float, a: float) -> Any:
    return AppKit.NSColor.colorWithCalibratedRed_green_blue_alpha_(
        r, g, b, max(0.0, min(1.0, a))
    )


def _primary_screen_height() -> float:
    screens = AppKit.NSScreen.screens() or []
    return float(screens[0].frame().size.height) if screens else 1080.0


def _pid_aliases(pid: int) -> set[str]:
    aliases: set[str] = set()
    if pid <= 0:
        return aliases
    try:
        app = AppKit.NSRunningApplication.runningApplicationWithProcessIdentifier_(int(pid))
        if app is None:
            return aliases
        loc = str(app.localizedName() or "").strip().lower()
        bid = str(app.bundleIdentifier() or "").strip().lower()
        burl = app.bundleURL()
        if loc:
            aliases.add(loc)
        if bid:
            aliases.add(bid)
            tail = bid.rsplit(".", 1)[-1]
            if tail:
                aliases.add(tail)
        if burl is not None:
            bname = str(burl.lastPathComponent() or "").strip().lower()
            if bname.endswith(".app"):
                bname = bname[:-4]
            if bname:
                aliases.add(bname)
    except Exception:
        pass
    return aliases


def _resolve_target_window_from_list(
    raw_windows: list[Any],
    target_app: str,
    own_pid: int,
) -> tuple[int, int, str, dict[str, float] | None]:
    """Find best normal-layer window (wid, pid, owner, bounds) matching target_app."""
    if not target_app:
        return 0, 0, "", None

    target_lower = target_app.strip().lower()
    pid_cache: dict[int, set[str]] = {}

    best_wid = 0
    best_pid = 0
    best_owner = target_app
    best_bounds: dict[str, float] | None = None
    best_area = -1.0

    for w in raw_windows:
        pid = int(w.get("kCGWindowOwnerPID", 0))
        if pid == own_pid:
            continue
        if int(w.get("kCGWindowLayer", 0)) != 0:
            continue
        owner = str(w.get("kCGWindowOwnerName", "") or "")
        if owner in IGNORED_OWNERS:
            continue
        owner_l = owner.lower()
        if pid not in pid_cache:
            pid_cache[pid] = _pid_aliases(pid)
        aliases = pid_cache[pid] | {owner_l}
        matched = target_lower in aliases or any(
            a and (target_lower in a or a in target_lower) for a in aliases
        )
        if not matched:
            continue
        b = w.get("kCGWindowBounds") or {}
        width = float(b.get("Width", 0))
        height = float(b.get("Height", 0))
        if width < 80 or height < 50:
            continue
        area = width * height
        if area > best_area:
            best_area = area
            best_wid = int(w.get("kCGWindowNumber", 0))
            best_pid = pid
            best_owner = owner
            best_bounds = {
                "x": float(b.get("X", 0)),
                "y": float(b.get("Y", 0)),
                "width": width,
                "height": height,
            }

    return best_wid, best_pid, best_owner, best_bounds


def _clamp_point(
    x: float, y: float, bounds: dict[str, float]
) -> tuple[float, float]:
    bx = bounds["x"]
    by = bounds["y"]
    bw = bounds["width"]
    bh = bounds["height"]
    cx = max(bx + 2.0, min(bx + bw - 2.0, x))
    cy = max(by + 2.0, min(by + bh - 2.0, y))
    return cx, cy


class AppTrackOverlayView(AppKit.NSView):
    """Flipped transparent NSView rendering one app track's border, badge & clipped cursor."""

    def isFlipped(self) -> bool:
        return True

    def drawRect_(self, rect: Any) -> None:
        ctrl = getattr(self, "_ctrl", None)
        track = getattr(self, "_track", None)
        if ctrl is None or track is None:
            return
        ctrl.draw_track(track)


class HudTimerTarget(AppKit.NSObject):
    """Objective-C timer target forwarding 60 Hz ticks into HudStateController."""

    def tick_(self, timer: Any) -> None:
        ctrl = getattr(self, "_ctrl", None)
        if ctrl is not None:
            ctrl.tick()


class HudStateController:
    """Multi-app Z-ordered HUD overlay controller driving per-window NSWindows at 60 FPS."""

    def __init__(self, sock: socket.socket) -> None:
        self.sock = sock
        self.own_pid = os.getpid()
        self.tracks: dict[int, AppOverlayTrack] = {}
        self._next_palette_idx = 0
        self.last_window_poll = 0.0
        self.should_quit = False
        self._collection_behavior = (
            AppKit.NSWindowCollectionBehaviorTransient
            | AppKit.NSWindowCollectionBehaviorIgnoresCycle
            | AppKit.NSWindowCollectionBehaviorFullScreenAuxiliary
        )

    def _query_raw_windows(self) -> list[Any]:
        return list(
            Quartz.CGWindowListCopyWindowInfo(
                Quartz.kCGWindowListOptionOnScreenOnly,
                Quartz.kCGNullWindowID,
            )
            or []
        )

    def _ensure_track_window(self, track: AppOverlayTrack) -> None:
        if track.ns_window is not None or track.window_bounds is None:
            return
        frame = self._compute_cocoa_frame(track.window_bounds)
        win = AppKit.NSWindow.alloc().initWithContentRect_styleMask_backing_defer_(
            frame,
            AppKit.NSWindowStyleMaskBorderless,
            AppKit.NSBackingStoreBuffered,
            False,
        )
        win.setOpaque_(False)
        win.setBackgroundColor_(AppKit.NSColor.clearColor())
        win.setIgnoresMouseEvents_(True)
        win.setHasShadow_(False)
        # MUST stay NSNormalWindowLevel so foreground windows covering this app occlude it!
        win.setLevel_(AppKit.NSNormalWindowLevel)
        win.setSharingType_(AppKit.NSWindowSharingNone)
        win.setCollectionBehavior_(self._collection_behavior)

        view = AppTrackOverlayView.alloc().initWithFrame_(
            ((0.0, 0.0), (frame[1][0], frame[1][1]))
        )
        view._ctrl = self
        view._track = track
        win.setContentView_(view)

        track.ns_window = win
        track.ns_view = view
        track.last_frame = (frame[0][0], frame[0][1], frame[1][0], frame[1][1])
        track.overlay_window_id = int(win.windowNumber())

    def _compute_cocoa_frame(
        self, bounds: dict[str, float]
    ) -> tuple[tuple[float, float], tuple[float, float]]:
        bx = bounds["x"]
        by = bounds["y"]
        bw = bounds["width"]
        bh = bounds["height"]
        ox = bx - PAD_X
        oy = by - PAD_TOP
        ow = max(bw + PAD_X * 2.0, MIN_OVERLAY_WIDTH)
        oh = bh + PAD_TOP + PAD_BOTTOM
        primary_h = _primary_screen_height()
        cocoa_y = primary_h - (oy + oh)
        return ((ox, cocoa_y), (ow, oh))

    def _hide_and_remove_track(self, wid: int) -> None:
        track = self.tracks.pop(wid, None)
        if track is None:
            return
        if track.ns_window is not None:
            try:
                track.ns_window.orderOut_(None)
                track.ns_window.close()
            except Exception:
                pass
            track.ns_window = None
            track.ns_view = None
            track.ordered_visible = False

    def _order_track_above_target(self, track: AppOverlayTrack) -> None:
        if track.ns_window is None or track.window_id <= 0:
            return
        try:
            track.ns_window.orderWindow_relativeTo_(
                AppKit.NSWindowAbove, int(track.window_id)
            )
            track.overlay_window_id = int(track.ns_window.windowNumber())
            track.ordered_visible = True
        except Exception:
            pass

    def drain_udp(self) -> None:
        now = time.monotonic()
        while True:
            try:
                data, _addr = self.sock.recvfrom(8192)
            except BlockingIOError:
                break
            except Exception:
                break
            try:
                msg = json.loads(data.decode("utf-8"))
            except Exception:
                continue
            if not isinstance(msg, dict):
                continue
            self._handle_message(msg, now)

    def _handle_message(self, msg: dict[str, Any], now: float) -> None:
        mtype = msg.get("type")
        if mtype == "shutdown":
            self.should_quit = True
            return

        if mtype == "clear":
            target_wid = int(msg.get("window_id") or 0)
            target_app = str(msg.get("app") or "").strip().lower()
            if target_wid > 0:
                self._hide_and_remove_track(target_wid)
            elif target_app:
                to_drop = [
                    wid
                    for wid, tr in self.tracks.items()
                    if target_app in tr.target_app.lower()
                    or target_app in tr.display_app_name.lower()
                ]
                for wid in to_drop:
                    self._hide_and_remove_track(wid)
            else:
                for wid in list(self.tracks.keys()):
                    self._hide_and_remove_track(wid)
            return

        wid = int(msg.get("window_id") or 0)
        pid = int(msg.get("pid") or 0)
        app_name = str(msg.get("app") or "").strip()
        raw_bounds = msg.get("bounds")
        bounds: dict[str, float] | None = None
        if (
            isinstance(raw_bounds, dict)
            and float(raw_bounds.get("width", 0)) > 0
            and float(raw_bounds.get("height", 0)) > 0
        ):
            bounds = {
                "x": float(raw_bounds["x"]),
                "y": float(raw_bounds["y"]),
                "width": float(raw_bounds["width"]),
                "height": float(raw_bounds["height"]),
            }

        # Resolve missing window_id / bounds from WindowServer if caller only passed app name.
        if wid <= 0 and app_name:
            # First check existing active tracks matching app name.
            app_l = app_name.lower()
            for existing_wid, tr in self.tracks.items():
                if app_l == tr.target_app.lower() or app_l == tr.display_app_name.lower():
                    wid = existing_wid
                    break
            if wid <= 0:
                r_wid, r_pid, r_owner, r_bounds = _resolve_target_window_from_list(
                    self._query_raw_windows(), app_name, self.own_pid
                )
                if r_wid > 0:
                    wid = r_wid
                    if pid <= 0:
                        pid = r_pid
                    if r_owner:
                        app_name = r_owner
                    if bounds is None:
                        bounds = r_bounds

        if wid <= 0:
            return

        track = self.tracks.get(wid)
        if track is None:
            palette_idx = self._next_palette_idx % len(TRACK_PALETTES)
            self._next_palette_idx += 1
            track = AppOverlayTrack(
                window_id=wid,
                target_app=app_name or f"Window {wid}",
                display_app_name=app_name or f"Window {wid}",
                palette_idx=palette_idx,
                pid=pid,
                window_bounds=bounds,
                last_event_at=now,
            )
            self.tracks[wid] = track
            # Trigger immediate window poll on next tick to ensure exact bounds & Z-order.
            self.last_window_poll = 0.0

        track.active = True
        track.visible_alpha = 1.0
        track.last_event_at = now
        track.needs_redraw = True

        if app_name:
            track.target_app = app_name
            track.display_app_name = app_name
        if pid > 0:
            track.pid = pid
        if bounds is not None:
            track.window_bounds = bounds

        action = msg.get("action")
        if isinstance(action, str):
            track.action_label = action.strip()

        if mtype == "cursor":
            x = float(msg.get("x", 0.0))
            y = float(msg.get("y", 0.0))
            if track.window_bounds is not None:
                x, y = _clamp_point(x, y, track.window_bounds)
            track.cursor_x = x
            track.cursor_y = y
            track.dragging = bool(msg.get("dragging", False))
            track.trail.append((x, y, now))
        elif mtype == "click":
            x = float(msg.get("x", 0.0))
            y = float(msg.get("y", 0.0))
            if track.window_bounds is not None:
                x, y = _clamp_point(x, y, track.window_bounds)
            button = str(msg.get("button", "left"))
            clicks = max(1, int(msg.get("clicks", 1)))
            track.cursor_x = x
            track.cursor_y = y
            track.dragging = False
            track.last_click_press_at = now
            track.trail.append((x, y, now))
            for i in range(min(clicks, 3)):
                track.ripples.append(
                    ClickRipple(
                        x=x, y=y, button=button, started_at=now, delay=i * 0.11
                    )
                )

        if track.window_bounds is not None and track.ns_window is None:
            self._ensure_track_window(track)
            self._order_track_above_target(track)

    def _sync_windows_and_z_order(self) -> None:
        if not self.tracks:
            return
        raw = self._query_raw_windows()

        # Map normal-layer window_id -> (z_idx, owner, pid, bounds) and ordered pid list
        normal_order: dict[int, tuple[int, str, int, dict[str, float]]] = {}
        normal_pids: list[int] = []
        z_idx = 0
        for w in raw:
            if int(w.get("kCGWindowLayer", 0)) != 0:
                continue
            wid = int(w.get("kCGWindowNumber", 0))
            wpid = int(w.get("kCGWindowOwnerPID", 0))
            b = w.get("kCGWindowBounds") or {}
            normal_order[wid] = (
                z_idx,
                str(w.get("kCGWindowOwnerName", "") or ""),
                wpid,
                {
                    "x": float(b.get("X", 0)),
                    "y": float(b.get("Y", 0)),
                    "width": float(b.get("Width", 0)),
                    "height": float(b.get("Height", 0)),
                },
            )
            normal_pids.append(wpid)
            z_idx += 1

        for wid, track in list(self.tracks.items()):
            info = normal_order.get(wid)
            if info is None:
                # Target window is minimized, hidden, or closed: hide overlay immediately!
                if track.ns_window is not None and track.ordered_visible:
                    track.ns_window.orderOut_(None)
                    track.ordered_visible = False
                continue

            target_z, owner, pid, live_bounds = info
            if owner and owner not in IGNORED_OWNERS:
                track.display_app_name = owner
            if pid > 0:
                track.pid = pid

            old_bounds = track.window_bounds
            track.window_bounds = live_bounds

            # If user dragged the target window, keep virtual cursor moving along with it.
            if (
                old_bounds is not None
                and track.cursor_x is not None
                and track.cursor_y is not None
            ):
                dx = live_bounds["x"] - old_bounds["x"]
                dy = live_bounds["y"] - old_bounds["y"]
                if abs(dx) > 0.5 or abs(dy) > 0.5:
                    track.cursor_x, track.cursor_y = _clamp_point(
                        track.cursor_x + dx, track.cursor_y + dy, live_bounds
                    )
                    track.trail.clear()

            self._ensure_track_window(track)
            if track.ns_window is None:
                continue

            new_frame = self._compute_cocoa_frame(live_bounds)
            nf_tuple = (
                new_frame[0][0],
                new_frame[0][1],
                new_frame[1][0],
                new_frame[1][1],
            )
            if track.last_frame is None or any(
                abs(a - b) > 0.5 for a, b in zip(nf_tuple, track.last_frame)
            ):
                track.ns_window.setFrame_display_(new_frame, False)
                track.ns_view.setFrame_(((0.0, 0.0), (new_frame[1][0], new_frame[1][1])))
                track.last_frame = nf_tuple
                track.needs_redraw = True

            ov_wid = int(track.ns_window.windowNumber())
            track.overlay_window_id = ov_wid
            ov_info = normal_order.get(ov_wid)
            ov_z = ov_info[0] if ov_info is not None else -999

            # Keep overlay directly above target (allowing only same-PID attached popovers in between)
            # and strictly underneath any foreground app covering the target!
            z_aligned = (
                track.ordered_visible
                and 0 <= ov_z < target_z
                and all(p == track.pid for p in normal_pids[ov_z + 1 : target_z])
            )
            if not z_aligned:
                self._order_track_above_target(track)

    def tick(self) -> None:
        self.drain_udp()
        if self.should_quit:
            for wid in list(self.tracks.keys()):
                self._hide_and_remove_track(wid)
            AppKit.NSApp.terminate_(None)
            return

        now = time.monotonic()

        if self.tracks and (now - self.last_window_poll) >= WINDOW_POLL_INTERVAL_SEC:
            self.last_window_poll = now
            self._sync_windows_and_z_order()

        expired_wids: list[int] = []
        for wid, track in list(self.tracks.items()):
            while track.trail and (now - track.trail[0][2]) > 0.35:
                track.trail.popleft()
                track.needs_redraw = True

            before_ripples = len(track.ripples)
            track.ripples = [
                r
                for r in track.ripples
                if (now - r.started_at) <= (RIPPLE_DURATION_SEC + r.delay)
            ]
            if len(track.ripples) != before_ripples or track.ripples:
                track.needs_redraw = True

            idle_for = now - track.last_event_at
            if idle_for > IDLE_TIMEOUT_SEC:
                fade_elapsed = idle_for - IDLE_TIMEOUT_SEC
                if fade_elapsed >= FADE_DURATION_SEC:
                    expired_wids.append(wid)
                    continue
                track.visible_alpha = max(0.0, 1.0 - fade_elapsed / FADE_DURATION_SEC)
                track.needs_redraw = True
            else:
                track.visible_alpha = 1.0
                track.needs_redraw = True

            if track.needs_redraw and track.ns_view is not None and track.ordered_visible:
                track.needs_redraw = False
                track.ns_view.setNeedsDisplay_(True)

        for wid in expired_wids:
            self._hide_and_remove_track(wid)

    def draw_track(self, track: AppOverlayTrack) -> None:
        if track.visible_alpha <= 0.005 or track.window_bounds is None:
            return

        now = time.monotonic()
        alpha = track.visible_alpha
        wb = track.window_bounds
        bx, by, bw, bh = wb["x"], wb["y"], wb["width"], wb["height"]
        ar, ag, ab = TRACK_PALETTES[track.palette_idx % len(TRACK_PALETTES)]

        # Overlay window local origin in Quartz global coordinates:
        origin_x = bx - PAD_X
        origin_y = by - PAD_TOP
        win_rect = ((PAD_X, PAD_TOP), (bw, bh))

        # 1. Soft glowing rounded window border strictly around the controlled app window.
        pulse = 0.5 + 0.5 * math.sin(now * 3.8)
        outer = AppKit.NSBezierPath.bezierPathWithRoundedRect_xRadius_yRadius_(
            win_rect, 11.0, 11.0
        )
        outer.setLineWidth_(6.0)
        _rgba(ar, ag, ab, alpha * (0.16 + 0.10 * pulse)).setStroke()
        outer.stroke()

        inner = AppKit.NSBezierPath.bezierPathWithRoundedRect_xRadius_yRadius_(
            win_rect, 11.0, 11.0
        )
        inner.setLineWidth_(2.2)
        _rgba(ar, ag, ab, alpha * (0.80 + 0.16 * pulse)).setStroke()
        inner.stroke()

        # 2. Top-left pill badge anchored to this window (with collaborative index if >1 app).
        active_wids = [w for w, tr in self.tracks.items() if tr.ordered_visible]
        total_active = len(active_wids)
        track_rank = (active_wids.index(track.window_id) + 1) if track.window_id in active_wids else 1

        if by < 44.0:
            badge_x, badge_y = PAD_X + 10.0, PAD_TOP + 8.0
        else:
            badge_x, badge_y = PAD_X + 6.0, 6.0

        self._draw_badge_pill(
            track,
            badge_x,
            badge_y,
            alpha,
            now,
            (ar, ag, ab),
            track_rank,
            total_active,
        )

        # 3. Strictly clip simulated cursor, trail, and click ripples INSIDE app window bounds!
        AppKit.NSGraphicsContext.saveGraphicsState()
        try:
            clip_path = AppKit.NSBezierPath.bezierPathWithRoundedRect_xRadius_yRadius_(
                win_rect, 10.0, 10.0
            )
            clip_path.addClip()

            # Glowing comet trail inside window
            if len(track.trail) >= 2:
                points = list(track.trail)
                total = len(points)
                for idx, (tx, ty, ts) in enumerate(points):
                    age_ratio = max(0.0, 1.0 - (now - ts) / 0.35)
                    order_ratio = (idx + 1) / total
                    dot_alpha = alpha * age_ratio * order_ratio * 0.45
                    if dot_alpha <= 0.01:
                        continue
                    px = tx - origin_x
                    py = ty - origin_y
                    radius = 2.4 + order_ratio * 6.0
                    _rgba(ar, ag, ab, dot_alpha).setFill()
                    AppKit.NSBezierPath.bezierPathWithOvalInRect_(
                        ((px - radius, py - radius), (radius * 2.0, radius * 2.0))
                    ).fill()

            # Expanding click / double-click / right-click ripples inside window
            for r in track.ripples:
                elapsed = now - r.started_at - r.delay
                if elapsed < 0 or elapsed > RIPPLE_DURATION_SEC:
                    continue
                prog = elapsed / RIPPLE_DURATION_SEC
                eased = 1.0 - (1.0 - prog) ** 3
                rx = r.x - origin_x
                ry = r.y - origin_y
                radius = 7.0 + eased * 34.0
                ring_alpha = alpha * (1.0 - prog) * 0.88
                fill_alpha = alpha * (1.0 - prog) * 0.18
                cr, cg, cb = (0.28, 0.78, 1.0) if r.button == "right" else (ar, ag, ab)

                oval = AppKit.NSBezierPath.bezierPathWithOvalInRect_(
                    ((rx - radius, ry - radius), (radius * 2.0, radius * 2.0))
                )
                _rgba(cr, cg, cb, fill_alpha).setFill()
                oval.fill()
                oval.setLineWidth_(3.0 * (1.0 - prog * 0.5))
                _rgba(cr, cg, cb, ring_alpha).setStroke()
                oval.stroke()

            # Simulated AI pointer cursor strictly within window
            if track.cursor_x is not None and track.cursor_y is not None:
                cx = track.cursor_x - origin_x
                cy = track.cursor_y - origin_y
                self._draw_simulated_cursor(track, cx, cy, alpha, now, (ar, ag, ab))
        finally:
            AppKit.NSGraphicsContext.restoreGraphicsState()

    def _draw_badge_pill(
        self,
        track: AppOverlayTrack,
        bx: float,
        by: float,
        alpha: float,
        now: float,
        accent: tuple[float, float, float],
        track_rank: int,
        total_active: int,
    ) -> None:
        ar, ag, ab = accent
        if total_active > 1:
            title_str = f"协同控制 [{track_rank}/{total_active}] · {track.display_app_name}"
        else:
            title_str = f"正在控制 · {track.display_app_name}"
        action_str = f" · {track.action_label}" if track.action_label else ""

        font_bold = AppKit.NSFont.boldSystemFontOfSize_(12.0)
        font_reg = AppKit.NSFont.systemFontOfSize_(11.5)

        attr_text = Foundation.NSMutableAttributedString.alloc().init()
        part1 = Foundation.NSAttributedString.alloc().initWithString_attributes_(
            title_str,
            {
                AppKit.NSFontAttributeName: font_bold,
                AppKit.NSForegroundColorAttributeName: _rgba(0.99, 0.97, 0.94, alpha),
            },
        )
        attr_text.appendAttributedString_(part1)
        if action_str:
            part2 = Foundation.NSAttributedString.alloc().initWithString_attributes_(
                action_str,
                {
                    AppKit.NSFontAttributeName: font_reg,
                    AppKit.NSForegroundColorAttributeName: _rgba(
                        min(1.0, ar + 0.15), min(1.0, ag + 0.15), min(1.0, ab + 0.15), alpha
                    ),
                },
            )
            attr_text.appendAttributedString_(part2)

        text_size = attr_text.size()
        pill_h = 27.0
        pill_w = max(130.0, float(text_size.width) + 38.0)

        # Ensure overlay window width accommodates badge if pill is wide
        if track.ns_window is not None and track.last_frame is not None:
            needed_w = bx + pill_w + 14.0
            if needed_w > track.last_frame[2] + 1.0:
                cx, cy, _cw, ch = track.last_frame
                track.ns_window.setFrame_display_(((cx, cy), (needed_w, ch)), False)
                track.ns_view.setFrame_(((0.0, 0.0), (needed_w, ch)))
                track.last_frame = (cx, cy, needed_w, ch)

        shadow_rect = ((bx, by + 2.0), (pill_w, pill_h))
        shadow_path = AppKit.NSBezierPath.bezierPathWithRoundedRect_xRadius_yRadius_(
            shadow_rect, pill_h / 2.0, pill_h / 2.0
        )
        _rgba(0.0, 0.0, 0.0, alpha * 0.34).setFill()
        shadow_path.fill()

        pill_rect = ((bx, by), (pill_w, pill_h))
        pill_path = AppKit.NSBezierPath.bezierPathWithRoundedRect_xRadius_yRadius_(
            pill_rect, pill_h / 2.0, pill_h / 2.0
        )
        _rgba(0.10, 0.09, 0.12, alpha * 0.91).setFill()
        pill_path.fill()
        pill_path.setLineWidth_(1.5)
        _rgba(ar, ag, ab, alpha * 0.94).setStroke()
        pill_path.stroke()

        pulse = 0.5 + 0.5 * math.sin(now * 5.0)
        dot_cx = bx + 15.0
        dot_cy = by + pill_h / 2.0
        halo_r = 4.8 + 3.0 * pulse
        _rgba(0.32, 0.92, 0.56, alpha * (0.28 * (1.0 - pulse * 0.5))).setFill()
        AppKit.NSBezierPath.bezierPathWithOvalInRect_(
            ((dot_cx - halo_r, dot_cy - halo_r), (halo_r * 2.0, halo_r * 2.0))
        ).fill()

        core_r = 3.8
        _rgba(0.30, 0.92, 0.56, alpha).setFill()
        AppKit.NSBezierPath.bezierPathWithOvalInRect_(
            ((dot_cx - core_r, dot_cy - core_r), (core_r * 2.0, core_r * 2.0))
        ).fill()

        text_y = by + (pill_h - float(text_size.height)) / 2.0 - 0.5
        attr_text.drawAtPoint_((bx + 26.0, text_y))

    def _draw_simulated_cursor(
        self,
        track: AppOverlayTrack,
        cx: float,
        cy: float,
        alpha: float,
        now: float,
        accent: tuple[float, float, float],
    ) -> None:
        ar, ag, ab = accent
        press_age = now - track.last_click_press_at
        scale = 0.86 if (0.0 <= press_age <= 0.12) else 1.0

        if track.dragging:
            pulse = 0.5 + 0.5 * math.sin(now * 8.0)
            hr = 13.0 + pulse * 4.0
            halo = AppKit.NSBezierPath.bezierPathWithOvalInRect_(
                ((cx - hr, cy - hr), (hr * 2.0, hr * 2.0))
            )
            _rgba(ar, ag, ab, alpha * 0.22).setFill()
            halo.fill()
            halo.setLineWidth_(2.0)
            _rgba(ar, ag, ab, alpha * 0.85).setStroke()
            halo.stroke()

        glow_r = 15.0
        _rgba(ar, ag, ab, alpha * 0.20).setFill()
        AppKit.NSBezierPath.bezierPathWithOvalInRect_(
            ((cx - glow_r, cy - glow_r), (glow_r * 2.0, glow_r * 2.0))
        ).fill()

        pts = [
            (0.0, 0.0),
            (0.0, 24.0),
            (6.2, 18.6),
            (10.6, 27.5),
            (14.3, 25.6),
            (9.9, 16.8),
            (17.6, 16.2),
        ]

        shadow_arrow = AppKit.NSBezierPath.bezierPath()
        for i, (px, py) in enumerate(pts):
            pt = (cx + px * scale + 1.4, cy + py * scale + 1.8)
            if i == 0:
                shadow_arrow.moveToPoint_(pt)
            else:
                shadow_arrow.lineToPoint_(pt)
        shadow_arrow.closePath()
        _rgba(0.05, 0.04, 0.06, alpha * 0.42).setFill()
        shadow_arrow.fill()

        arrow = AppKit.NSBezierPath.bezierPath()
        for i, (px, py) in enumerate(pts):
            pt = (cx + px * scale, cy + py * scale)
            if i == 0:
                arrow.moveToPoint_(pt)
            else:
                arrow.lineToPoint_(pt)
        arrow.closePath()
        arrow.setLineJoinStyle_(AppKit.NSLineJoinStyleRound)
        _rgba(ar, ag, ab, alpha * 0.98).setFill()
        arrow.fill()
        arrow.setLineWidth_(2.0)
        _rgba(1.0, 1.0, 1.0, alpha * 0.98).setStroke()
        arrow.stroke()

        # Keep the tiny "AI" tag inside window right/bottom edges if cursor is near an edge.
        tag_w, tag_h = 22.0, 14.0
        tag_x = cx + 17.0
        tag_y = cy + 17.0
        if track.window_bounds is not None:
            max_x = PAD_X + track.window_bounds["width"] - tag_w - 4.0
            max_y = PAD_TOP + track.window_bounds["height"] - tag_h - 4.0
            if tag_x > max_x:
                tag_x = max(PAD_X + 4.0, cx - tag_w - 6.0)
            if tag_y > max_y:
                tag_y = max(PAD_TOP + 4.0, cy - tag_h - 6.0)

        tag_path = AppKit.NSBezierPath.bezierPathWithRoundedRect_xRadius_yRadius_(
            ((tag_x, tag_y), (tag_w, tag_h)), 7.0, 7.0
        )
        _rgba(0.11, 0.09, 0.13, alpha * 0.90).setFill()
        tag_path.fill()
        tag_path.setLineWidth_(1.1)
        _rgba(ar, ag, ab, alpha * 0.95).setStroke()
        tag_path.stroke()

        ai_label = Foundation.NSAttributedString.alloc().initWithString_attributes_(
            "AI",
            {
                AppKit.NSFontAttributeName: AppKit.NSFont.boldSystemFontOfSize_(9.0),
                AppKit.NSForegroundColorAttributeName: _rgba(1.0, 0.95, 0.90, alpha),
            },
        )
        ai_size = ai_label.size()
        ai_label.drawAtPoint_(
            (
                tag_x + (tag_w - float(ai_size.width)) / 2.0,
                tag_y + (tag_h - float(ai_size.height)) / 2.0,
            )
        )


def run_macos_hud_daemon(host: str = "127.0.0.1", port: int = 18903) -> None:
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        sock.bind((host, port))
    except OSError:
        sock.bind((host, 0))
    sock.setblocking(False)
    bound_port = int(sock.getsockname()[1])

    app = AppKit.NSApplication.sharedApplication()
    app.setActivationPolicy_(AppKit.NSApplicationActivationPolicyAccessory)

    ctrl = HudStateController(sock)
    timer_target = HudTimerTarget.alloc().init()
    timer_target._ctrl = ctrl
    Foundation.NSTimer.scheduledTimerWithTimeInterval_target_selector_userInfo_repeats_(
        FPS_INTERVAL_SEC,
        timer_target,
        objc.selector(timer_target.tick_, signature=b"v@:@"),
        None,
        True,
    )

    HUD_STATE_PATH.parent.mkdir(parents=True, exist_ok=True)
    HUD_STATE_PATH.write_text(
        json.dumps({"pid": os.getpid(), "host": host, "port": bound_port}, indent=2),
        encoding="utf-8",
    )

    def _on_signal(_signum: int, _frame: Any) -> None:
        ctrl.should_quit = True

    signal.signal(signal.SIGINT, _on_signal)
    signal.signal(signal.SIGTERM, _on_signal)

    try:
        app.run()
    finally:
        sock.close()
        try:
            if HUD_STATE_PATH.exists():
                cur = json.loads(HUD_STATE_PATH.read_text(encoding="utf-8"))
                if int(cur.get("pid", 0)) == os.getpid():
                    HUD_STATE_PATH.unlink()
        except Exception:
            pass
