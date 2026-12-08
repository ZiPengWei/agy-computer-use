"""macOS native AppKit multi-monitor transparent click-through HUD overlay.

Renders:
  - GPT-style top-left pill badge ("正在控制 · <App>") + soft glowing rounded
    frame tracking the target application window in real time.
  - Smooth 60 FPS simulated AI pointer cursor, glowing comet motion trail, and
    expanding click/double-click/right-click ripples.
  - Click-through (`ignoresMouseEvents = True`), zero Dock icon, never steals
    focus, and excluded from AI screenshots (`NSWindowSharingNone`).
"""

from __future__ import annotations

import json
import math
import os
import signal
import socket
import time
from collections import deque
from dataclasses import dataclass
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


def _resolve_target_window(target_app: str, own_pid: int) -> tuple[str, dict[str, float] | None]:
    """Find the largest visible normal-layer window for target_app in Quartz global coords."""
    if not target_app:
        return "", None

    target_lower = target_app.strip().lower()
    raw = (
        Quartz.CGWindowListCopyWindowInfo(
            Quartz.kCGWindowListOptionOnScreenOnly,
            Quartz.kCGNullWindowID,
        )
        or []
    )

    # Also inspect running apps so English names like "Calculator" match localized "计算器".
    alias_names: set[str] = {target_lower}
    localized_match_name = ""
    try:
        for app in AppKit.NSWorkspace.sharedWorkspace().runningApplications() or []:
            loc = str(app.localizedName() or "")
            bid = str(app.bundleIdentifier() or "")
            if (
                target_lower == loc.lower()
                or target_lower in loc.lower()
                or (bid and target_lower in bid.lower())
            ):
                if loc:
                    alias_names.add(loc.lower())
                    if not localized_match_name:
                        localized_match_name = loc
    except Exception:
        pass

    best_bounds: dict[str, float] | None = None
    best_owner = localized_match_name or target_app
    best_area = -1.0

    for w in raw:
        pid = int(w.get("kCGWindowOwnerPID", 0))
        if pid == own_pid:
            continue
        layer = int(w.get("kCGWindowLayer", 0))
        if layer != 0:
            continue
        owner = str(w.get("kCGWindowOwnerName", "") or "")
        if owner in IGNORED_OWNERS:
            continue
        owner_lower = owner.lower()
        matched = owner_lower in alias_names or any(
            a and (a in owner_lower or owner_lower in a) for a in alias_names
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
            best_owner = owner
            best_bounds = {
                "x": float(b.get("X", 0)),
                "y": float(b.get("Y", 0)),
                "width": width,
                "height": height,
            }

    return best_owner, best_bounds


def _rgba(r: float, g: float, b: float, a: float) -> Any:
    return AppKit.NSColor.colorWithCalibratedRed_green_blue_alpha_(r, g, b, max(0.0, min(1.0, a)))


class HudStateController:
    """Pure Python state controller driving 60 FPS overlay animations and UDP polling."""

    def __init__(self, sock: socket.socket) -> None:
        self.sock = sock
        self.own_pid = os.getpid()
        self.views: list[Any] = []
        self.windows: list[Any] = []

        self.active = False
        self.visible_alpha = 0.0
        self.last_event_at = 0.0
        self.last_window_poll = 0.0

        self.target_app = ""
        self.display_app_name = ""
        self.action_label = ""
        self.window_bounds: dict[str, float] | None = None

        self.cursor_x: float | None = None
        self.cursor_y: float | None = None
        self.dragging = False
        self.last_click_press_at = 0.0
        self.trail: deque[tuple[float, float, float]] = deque(maxlen=15)
        self.ripples: list[ClickRipple] = []
        self.needs_redraw = False
        self.should_quit = False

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
            self.active = False
            self.dragging = False
            self.action_label = ""
            self.trail.clear()
            self.ripples.clear()
            self.visible_alpha = 0.0
            self.target_app = ""
            self.display_app_name = ""
            self.window_bounds = None
            self.cursor_x = None
            self.cursor_y = None
            self.needs_redraw = True
            return

        self.active = True
        self.visible_alpha = 1.0
        self.last_event_at = now
        self.needs_redraw = True

        app_name = msg.get("app")
        if isinstance(app_name, str) and app_name.strip():
            if app_name.strip() != self.target_app:
                self.target_app = app_name.strip()
                self.display_app_name = self.target_app
                self.last_window_poll = 0.0

        bounds = msg.get("bounds")
        if isinstance(bounds, dict) and bounds.get("width", 0) > 0 and bounds.get("height", 0) > 0:
            self.window_bounds = {
                "x": float(bounds["x"]),
                "y": float(bounds["y"]),
                "width": float(bounds["width"]),
                "height": float(bounds["height"]),
            }

        action = msg.get("action")
        if isinstance(action, str):
            self.action_label = action.strip()

        if mtype == "cursor":
            x = float(msg.get("x", 0.0))
            y = float(msg.get("y", 0.0))
            self.cursor_x = x
            self.cursor_y = y
            self.dragging = bool(msg.get("dragging", False))
            self.trail.append((x, y, now))
        elif mtype == "click":
            x = float(msg.get("x", 0.0))
            y = float(msg.get("y", 0.0))
            button = str(msg.get("button", "left"))
            clicks = max(1, int(msg.get("clicks", 1)))
            self.cursor_x = x
            self.cursor_y = y
            self.dragging = False
            self.last_click_press_at = now
            self.trail.append((x, y, now))
            for i in range(min(clicks, 3)):
                self.ripples.append(
                    ClickRipple(x=x, y=y, button=button, started_at=now, delay=i * 0.11)
                )

    def tick(self) -> None:
        self.drain_udp()
        if self.should_quit:
            AppKit.NSApp.terminate_(None)
            return

        now = time.monotonic()

        # Expire old trail points (> 0.35s) and finished click ripples.
        while self.trail and (now - self.trail[0][2]) > 0.35:
            self.trail.popleft()
            self.needs_redraw = True

        before_ripples = len(self.ripples)
        self.ripples = [
            r for r in self.ripples if (now - r.started_at) <= (RIPPLE_DURATION_SEC + r.delay)
        ]
        if len(self.ripples) != before_ripples or self.ripples:
            self.needs_redraw = True

        if self.active:
            idle_for = now - self.last_event_at
            if idle_for > IDLE_TIMEOUT_SEC:
                fade_elapsed = idle_for - IDLE_TIMEOUT_SEC
                if fade_elapsed >= FADE_DURATION_SEC:
                    self.active = False
                    self.visible_alpha = 0.0
                    self.trail.clear()
                    self.ripples.clear()
                    self.needs_redraw = True
                else:
                    self.visible_alpha = max(0.0, 1.0 - fade_elapsed / FADE_DURATION_SEC)
                    self.needs_redraw = True
            else:
                self.visible_alpha = 1.0
                # Animate breathing status dot on badge continuously while active.
                self.needs_redraw = True

            if self.target_app and (now - self.last_window_poll) >= WINDOW_POLL_INTERVAL_SEC:
                self.last_window_poll = now
                resolved_owner, resolved_bounds = _resolve_target_window(
                    self.target_app, self.own_pid
                )
                if resolved_owner:
                    self.display_app_name = resolved_owner
                if resolved_bounds is not None:
                    self.window_bounds = resolved_bounds

        if self.needs_redraw:
            self.needs_redraw = False
            for view in self.views:
                view.setNeedsDisplay_(True)

    def draw_on_screen(
        self,
        view_origin_x: float,
        view_origin_y: float,
        view_width: float,
        view_height: float,
    ) -> None:
        if self.visible_alpha <= 0.005:
            return

        now = time.monotonic()
        alpha = self.visible_alpha

        # 1. Draw target app window highlight border + GPT-style top-left control badge.
        if self.display_app_name and self.window_bounds is not None:
            wb = self.window_bounds
            lx = wb["x"] - view_origin_x
            ly = wb["y"] - view_origin_y
            lw = wb["width"]
            lh = wb["height"]

            # Only draw if window intersects this screen.
            if lx + lw > -20 and lx < view_width + 20 and ly + lh > -20 and ly < view_height + 20:
                self._draw_window_frame_and_badge(
                    lx, ly, lw, lh, view_width, view_height, alpha, now
                )
        elif self.display_app_name and view_origin_x == 0 and view_origin_y == 0:
            # Fallback top-left pill on primary screen if app has no normal window bounds yet.
            self._draw_badge_pill(18.0, 34.0, alpha, now)

        # 2. Draw glowing comet trail behind the simulated cursor.
        if len(self.trail) >= 2:
            points = list(self.trail)
            total = len(points)
            for idx, (tx, ty, ts) in enumerate(points):
                age_ratio = max(0.0, 1.0 - (now - ts) / 0.35)
                order_ratio = (idx + 1) / total
                dot_alpha = alpha * age_ratio * order_ratio * 0.45
                if dot_alpha <= 0.01:
                    continue
                px = tx - view_origin_x
                py = ty - view_origin_y
                if px < -40 or px > view_width + 40 or py < -40 or py > view_height + 40:
                    continue
                radius = 2.5 + order_ratio * 6.5
                dot_rect = ((px - radius, py - radius), (radius * 2.0, radius * 2.0))
                _rgba(1.0, 0.58, 0.28, dot_alpha).setFill()
                AppKit.NSBezierPath.bezierPathWithOvalInRect_(dot_rect).fill()

        # 3. Draw expanding click / double-click / right-click ripples.
        for r in self.ripples:
            elapsed = now - r.started_at - r.delay
            if elapsed < 0 or elapsed > RIPPLE_DURATION_SEC:
                continue
            prog = elapsed / RIPPLE_DURATION_SEC
            eased = 1.0 - (1.0 - prog) ** 3
            rx = r.x - view_origin_x
            ry = r.y - view_origin_y
            if rx < -80 or rx > view_width + 80 or ry < -80 or ry > view_height + 80:
                continue

            radius = 8.0 + eased * 38.0
            ring_alpha = alpha * (1.0 - prog) * 0.88
            fill_alpha = alpha * (1.0 - prog) * 0.18

            if r.button == "right":
                cr, cg, cb = 0.28, 0.78, 1.0
            else:
                cr, cg, cb = 1.0, 0.60, 0.28

            oval = AppKit.NSBezierPath.bezierPathWithOvalInRect_(
                ((rx - radius, ry - radius), (radius * 2.0, radius * 2.0))
            )
            _rgba(cr, cg, cb, fill_alpha).setFill()
            oval.fill()
            oval.setLineWidth_(3.2 * (1.0 - prog * 0.5))
            _rgba(cr, cg, cb, ring_alpha).setStroke()
            oval.stroke()

        # 4. Draw simulated AI pointer cursor + subtle "AI" tag.
        if self.cursor_x is not None and self.cursor_y is not None:
            cx = self.cursor_x - view_origin_x
            cy = self.cursor_y - view_origin_y
            if -60 <= cx <= view_width + 60 and -60 <= cy <= view_height + 60:
                self._draw_simulated_cursor(cx, cy, alpha, now)

    def _draw_window_frame_and_badge(
        self,
        lx: float,
        ly: float,
        lw: float,
        lh: float,
        view_width: float,
        view_height: float,
        alpha: float,
        now: float,
    ) -> None:
        pulse = 0.5 + 0.5 * math.sin(now * 3.8)
        frame_rect = ((lx, ly), (lw, lh))

        # Soft outer aura glow
        outer = AppKit.NSBezierPath.bezierPathWithRoundedRect_xRadius_yRadius_(
            frame_rect, 12.0, 12.0
        )
        outer.setLineWidth_(6.5)
        _rgba(1.0, 0.56, 0.28, alpha * (0.16 + 0.10 * pulse)).setStroke()
        outer.stroke()

        # Crisp glowing inner highlight frame
        inner = AppKit.NSBezierPath.bezierPathWithRoundedRect_xRadius_yRadius_(
            frame_rect, 12.0, 12.0
        )
        inner.setLineWidth_(2.2)
        _rgba(1.0, 0.62, 0.34, alpha * (0.78 + 0.18 * pulse)).setStroke()
        inner.stroke()

        # Anchor badge at top-left of the target app window, clamped safely inside screen bounds.
        badge_x = max(12.0, min(view_width - 260.0, lx + 10.0))
        if ly >= 54.0:
            badge_y = ly - 36.0
        else:
            badge_y = max(30.0, ly + 10.0)
        badge_y = min(view_height - 42.0, badge_y)
        self._draw_badge_pill(badge_x, badge_y, alpha, now)

    def _draw_badge_pill(self, bx: float, by: float, alpha: float, now: float) -> None:
        title_str = f"正在控制 · {self.display_app_name}"
        action_str = f" · {self.action_label}" if self.action_label else ""

        font_bold = AppKit.NSFont.boldSystemFontOfSize_(12.5)
        font_reg = AppKit.NSFont.systemFontOfSize_(12.0)

        attr_text = Foundation.NSMutableAttributedString.alloc().init()
        part1 = Foundation.NSAttributedString.alloc().initWithString_attributes_(
            title_str,
            {
                AppKit.NSFontAttributeName: font_bold,
                AppKit.NSForegroundColorAttributeName: _rgba(0.99, 0.96, 0.92, alpha),
            },
        )
        attr_text.appendAttributedString_(part1)
        if action_str:
            part2 = Foundation.NSAttributedString.alloc().initWithString_attributes_(
                action_str,
                {
                    AppKit.NSFontAttributeName: font_reg,
                    AppKit.NSForegroundColorAttributeName: _rgba(1.0, 0.72, 0.48, alpha),
                },
            )
            attr_text.appendAttributedString_(part2)

        text_size = attr_text.size()
        pill_h = 28.0
        pill_w = max(132.0, float(text_size.width) + 38.0)

        # Subtle drop shadow behind pill
        shadow_rect = ((bx, by + 2.0), (pill_w, pill_h))
        shadow_path = AppKit.NSBezierPath.bezierPathWithRoundedRect_xRadius_yRadius_(
            shadow_rect, pill_h / 2.0, pill_h / 2.0
        )
        _rgba(0.0, 0.0, 0.0, alpha * 0.34).setFill()
        shadow_path.fill()

        # Frosted dark pill surface + warm orange accent border
        pill_rect = ((bx, by), (pill_w, pill_h))
        pill_path = AppKit.NSBezierPath.bezierPathWithRoundedRect_xRadius_yRadius_(
            pill_rect, pill_h / 2.0, pill_h / 2.0
        )
        _rgba(0.10, 0.09, 0.12, alpha * 0.90).setFill()
        pill_path.fill()
        pill_path.setLineWidth_(1.5)
        _rgba(1.0, 0.60, 0.34, alpha * 0.92).setStroke()
        pill_path.stroke()

        # Pulsing live control dot
        pulse = 0.5 + 0.5 * math.sin(now * 5.0)
        dot_cx = bx + 15.0
        dot_cy = by + pill_h / 2.0
        halo_r = 5.0 + 3.2 * pulse
        _rgba(0.32, 0.92, 0.56, alpha * (0.28 * (1.0 - pulse * 0.5))).setFill()
        AppKit.NSBezierPath.bezierPathWithOvalInRect_(
            ((dot_cx - halo_r, dot_cy - halo_r), (halo_r * 2.0, halo_r * 2.0))
        ).fill()

        core_r = 4.0
        _rgba(0.30, 0.92, 0.56, alpha).setFill()
        AppKit.NSBezierPath.bezierPathWithOvalInRect_(
            ((dot_cx - core_r, dot_cy - core_r), (core_r * 2.0, core_r * 2.0))
        ).fill()

        text_y = by + (pill_h - float(text_size.height)) / 2.0 - 0.5
        attr_text.drawAtPoint_((bx + 26.0, text_y))

    def _draw_simulated_cursor(self, cx: float, cy: float, alpha: float, now: float) -> None:
        # Slight tactile press scale when clicking
        press_age = now - self.last_click_press_at
        scale = 0.86 if (0.0 <= press_age <= 0.12) else 1.0

        # Active dragging halo ring
        if self.dragging:
            pulse = 0.5 + 0.5 * math.sin(now * 8.0)
            hr = 14.0 + pulse * 4.0
            halo = AppKit.NSBezierPath.bezierPathWithOvalInRect_(
                ((cx - hr, cy - hr), (hr * 2.0, hr * 2.0))
            )
            _rgba(1.0, 0.60, 0.30, alpha * 0.22).setFill()
            halo.fill()
            halo.setLineWidth_(2.0)
            _rgba(1.0, 0.65, 0.35, alpha * 0.85).setStroke()
            halo.stroke()

        # Soft glow circle under cursor tip so eyes immediately track movement
        glow_r = 16.0
        _rgba(1.0, 0.56, 0.26, alpha * 0.20).setFill()
        AppKit.NSBezierPath.bezierPathWithOvalInRect_(
            ((cx - glow_r, cy - glow_r), (glow_r * 2.0, glow_r * 2.0))
        ).fill()

        # Classic sleek vector pointer polygon anchored cleanly at tip (cx, cy)
        pts = [
            (0.0, 0.0),
            (0.0, 26.0),
            (6.8, 20.2),
            (11.6, 29.8),
            (15.6, 27.8),
            (10.8, 18.2),
            (19.0, 17.6),
        ]

        # Subtle dark drop shadow
        shadow_arrow = AppKit.NSBezierPath.bezierPath()
        for i, (px, py) in enumerate(pts):
            pt = (cx + px * scale + 1.5, cy + py * scale + 2.0)
            if i == 0:
                shadow_arrow.moveToPoint_(pt)
            else:
                shadow_arrow.lineToPoint_(pt)
        shadow_arrow.closePath()
        _rgba(0.05, 0.04, 0.06, alpha * 0.42).setFill()
        shadow_arrow.fill()

        # Main warm-orange simulated AI cursor with crisp bright-white border
        arrow = AppKit.NSBezierPath.bezierPath()
        for i, (px, py) in enumerate(pts):
            pt = (cx + px * scale, cy + py * scale)
            if i == 0:
                arrow.moveToPoint_(pt)
            else:
                arrow.lineToPoint_(pt)
        arrow.closePath()
        arrow.setLineJoinStyle_(AppKit.NSLineJoinStyleRound)
        _rgba(1.0, 0.52, 0.24, alpha * 0.98).setFill()
        arrow.fill()
        arrow.setLineWidth_(2.2)
        _rgba(1.0, 1.0, 1.0, alpha * 0.98).setStroke()
        arrow.stroke()

        # Tiny high-contrast "AI" pill tag near cursor tail
        tag_x = cx + 19.0
        tag_y = cy + 19.0
        tag_w = 24.0
        tag_h = 15.0
        tag_path = AppKit.NSBezierPath.bezierPathWithRoundedRect_xRadius_yRadius_(
            ((tag_x, tag_y), (tag_w, tag_h)), 7.5, 7.5
        )
        _rgba(0.11, 0.09, 0.13, alpha * 0.90).setFill()
        tag_path.fill()
        tag_path.setLineWidth_(1.1)
        _rgba(1.0, 0.64, 0.36, alpha * 0.95).setStroke()
        tag_path.stroke()

        ai_label = Foundation.NSAttributedString.alloc().initWithString_attributes_(
            "AI",
            {
                AppKit.NSFontAttributeName: AppKit.NSFont.boldSystemFontOfSize_(9.5),
                AppKit.NSForegroundColorAttributeName: _rgba(1.0, 0.94, 0.88, alpha),
            },
        )
        ai_size = ai_label.size()
        ai_label.drawAtPoint_(
            (tag_x + (tag_w - float(ai_size.width)) / 2.0, tag_y + (tag_h - float(ai_size.height)) / 2.0)
        )


class MacOverlayView(AppKit.NSView):
    """Flipped transparent NSView delegating all drawing to HudStateController."""

    def isFlipped(self) -> bool:
        return True

    def drawRect_(self, rect: Any) -> None:
        ctrl = getattr(self, "_ctrl", None)
        if ctrl is None:
            return
        ox, oy, sw, sh = getattr(self, "_screen_box", (0.0, 0.0, 1920.0, 1080.0))
        ctrl.draw_on_screen(ox, oy, sw, sh)


class HudTimerTarget(AppKit.NSObject):
    """Objective-C timer target forwarding 60 Hz ticks into HudStateController."""

    def tick_(self, timer: Any) -> None:
        ctrl = getattr(self, "_ctrl", None)
        if ctrl is not None:
            ctrl.tick()


def run_macos_hud_daemon(host: str = "127.0.0.1", port: int = 18903) -> None:
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind((host, port))
    sock.setblocking(False)
    bound_port = int(sock.getsockname()[1])

    app = AppKit.NSApplication.sharedApplication()
    app.setActivationPolicy_(AppKit.NSApplicationActivationPolicyAccessory)

    ctrl = HudStateController(sock)
    screens = AppKit.NSScreen.screens() or []
    primary_h = float(screens[0].frame().size.height) if screens else 1080.0

    behavior = (
        AppKit.NSWindowCollectionBehaviorCanJoinAllSpaces
        | AppKit.NSWindowCollectionBehaviorFullScreenAuxiliary
        | AppKit.NSWindowCollectionBehaviorStationary
        | AppKit.NSWindowCollectionBehaviorIgnoresCycle
    )

    for screen in screens:
        frame = screen.frame()
        fx = float(frame.origin.x)
        fy = float(frame.origin.y)
        fw = float(frame.size.width)
        fh = float(frame.size.height)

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
        win.setLevel_(AppKit.NSScreenSaverWindowLevel)
        win.setSharingType_(AppKit.NSWindowSharingNone)
        win.setCollectionBehavior_(behavior)

        view = MacOverlayView.alloc().initWithFrame_(((0.0, 0.0), (fw, fh)))
        quartz_origin_x = fx
        quartz_origin_y = primary_h - (fy + fh)
        view._ctrl = ctrl
        view._screen_box = (quartz_origin_x, quartz_origin_y, fw, fh)

        win.setContentView_(view)
        win.orderFrontRegardless()
        ctrl.windows.append(win)
        ctrl.views.append(view)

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
