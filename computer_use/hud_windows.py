"""Windows per-window Z-ordered multi-app HUD overlay using stdlib tkinter + Win32.

Creates one lightweight transparent click-through overlay HWND per controlled
target window WITHOUT WS_EX_TOPMOST, ordered immediately above its target HWND
via SetWindowPos(overlay, GetWindow(target, GW_HWNDPREV), ..., SWP_NOACTIVATE).
Foreground windows placed on top of a controlled app naturally cover its glow
frame, top-left pill badge, and in-window simulated AI cursor.
"""

from __future__ import annotations

import ctypes
import ctypes.wintypes as wintypes
import json
import os
import socket
import sys
import time
from collections import deque
from dataclasses import dataclass, field
from typing import Any

from .hud import HUD_STATE_PATH

CHROMA_KEY = "#010203"
IDLE_TIMEOUT_SEC = 12.0
RIPPLE_DURATION_SEC = 0.50
WINDOW_POLL_INTERVAL_SEC = 0.08

PAD_X = 14
PAD_TOP = 42
PAD_BOTTOM = 14
MIN_OVERLAY_WIDTH = 340

GWL_EXSTYLE = -20
WS_EX_LAYERED = 0x00080000
WS_EX_TRANSPARENT = 0x00000020
WS_EX_TOOLWINDOW = 0x00000080
WS_EX_NOACTIVATE = 0x08000000
WDA_EXCLUDEFROMCAPTURE = 0x00000011

GW_HWNDPREV = 3
SWP_NOACTIVATE = 0x0010
SWP_NOMOVE = 0x0002
SWP_NOSIZE = 0x0001

WIN_PALETTES: list[str] = [
    "#FF8C42",  # Warm Orange
    "#38BDF8",  # Sky Cyan
    "#34D399",  # Emerald
    "#A78BFA",  # Soft Violet
]


@dataclass
class _WinRipple:
    x: float
    y: float
    button: str
    started_at: float
    delay: float = 0.0


@dataclass
class _WinAppTrack:
    hwnd: int
    app_name: str
    palette_idx: int
    action: str = ""
    bounds: dict[str, int] | None = None
    last_event: float = 0.0
    cx: float | None = None
    cy: float | None = None
    dragging: bool = False
    trail: deque[tuple[float, float, float]] = field(default_factory=lambda: deque(maxlen=12))
    ripples: list[_WinRipple] = field(default_factory=list)
    toplevel: Any = None
    canvas: Any = None
    overlay_hwnd: int = 0
    visible: bool = False


def run_windows_hud_daemon(host: str = "127.0.0.1", port: int = 18903) -> None:
    if sys.platform != "win32":
        raise RuntimeError("hud_windows only runs on Windows.")

    import tkinter as tk

    user32 = ctypes.windll.user32  # type: ignore[attr-defined]
    try:
        ctypes.windll.shcore.SetProcessDpiAwareness(2)  # type: ignore[attr-defined]
    except Exception:
        try:
            user32.SetProcessDPIAware()
        except Exception:
            pass

    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        sock.bind((host, port))
    except OSError:
        sock.bind((host, 0))
    sock.setblocking(False)
    bound_port = int(sock.getsockname()[1])

    root = tk.Tk()
    root.withdraw()

    HUD_STATE_PATH.parent.mkdir(parents=True, exist_ok=True)
    HUD_STATE_PATH.write_text(
        json.dumps({"pid": os.getpid(), "host": host, "port": bound_port}, indent=2),
        encoding="utf-8",
    )

    tracks: dict[int, _WinAppTrack] = {}
    palette_counter = [0]
    last_poll = [0.0]

    def _find_hwnd_by_title(query: str) -> tuple[int, str, dict[str, int] | None]:
        q = query.strip().lower()
        found: list[tuple[int, str, dict[str, int]]] = []
        enum_proc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

        def _cb(hwnd: int, _lp: int) -> bool:
            if not user32.IsWindowVisible(hwnd) or user32.IsIconic(hwnd):
                return True
            length = user32.GetWindowTextLengthW(hwnd)
            if length <= 0:
                return True
            buf = ctypes.create_unicode_buffer(length + 1)
            user32.GetWindowTextW(hwnd, buf, length + 1)
            title = buf.value
            if title == "Computer Use HUD":
                return True
            if q and q in title.lower():
                rect = wintypes.RECT()
                user32.GetWindowRect(hwnd, ctypes.byref(rect))
                w = rect.right - rect.left
                h = rect.bottom - rect.top
                if w >= 80 and h >= 50:
                    found.append(
                        (
                            int(hwnd),
                            title,
                            {"x": int(rect.left), "y": int(rect.top), "width": int(w), "height": int(h)},
                        )
                    )
            return True

        user32.EnumWindows(enum_proc(_cb), 0)
        if found:
            return found[0]
        return 0, query, None

    def _ensure_overlay(tr: _WinAppTrack) -> None:
        if tr.toplevel is not None or tr.bounds is None:
            return
        win = tk.Toplevel(root)
        win.title("Computer Use HUD")
        win.overrideredirect(True)
        # Do NOT set -topmost so foreground windows naturally cover this overlay!
        win.attributes("-transparentcolor", CHROMA_KEY)
        win.configure(bg=CHROMA_KEY)

        bx, by, bw, bh = tr.bounds["x"], tr.bounds["y"], tr.bounds["width"], tr.bounds["height"]
        ox = bx - PAD_X
        oy = by - PAD_TOP
        ow = max(bw + PAD_X * 2, MIN_OVERLAY_WIDTH)
        oh = bh + PAD_TOP + PAD_BOTTOM
        win.geometry(f"{ow}x{oh}+{ox}+{oy}")

        canvas = tk.Canvas(win, width=ow, height=oh, bg=CHROMA_KEY, highlightthickness=0)
        canvas.pack(fill="both", expand=True)
        win.update_idletasks()

        ov_hwnd = int(user32.GetParent(win.winfo_id()) or win.winfo_id())
        ex_style = user32.GetWindowLongW(ov_hwnd, GWL_EXSTYLE)
        user32.SetWindowLongW(
            ov_hwnd,
            GWL_EXSTYLE,
            ex_style | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        )
        try:
            user32.SetWindowDisplayAffinity(ov_hwnd, WDA_EXCLUDEFROMCAPTURE)
        except Exception:
            pass

        tr.toplevel = win
        tr.canvas = canvas
        tr.overlay_hwnd = ov_hwnd
        tr.visible = True

    def _destroy_track(hwnd: int) -> None:
        tr = tracks.pop(hwnd, None)
        if tr is not None and tr.toplevel is not None:
            try:
                tr.toplevel.destroy()
            except Exception:
                pass

    def _clamp(x: float, y: float, b: dict[str, int]) -> tuple[float, float]:
        return (
            max(b["x"] + 2.0, min(b["x"] + b["width"] - 2.0, x)),
            max(b["y"] + 2.0, min(b["y"] + b["height"] - 2.0, y)),
        )

    def _sync_z_order_and_bounds() -> None:
        for hwnd, tr in list(tracks.items()):
            if not user32.IsWindow(hwnd) or not user32.IsWindowVisible(hwnd) or user32.IsIconic(hwnd):
                if tr.toplevel is not None and tr.visible:
                    tr.toplevel.withdraw()
                    tr.visible = False
                continue

            rect = wintypes.RECT()
            user32.GetWindowRect(hwnd, ctypes.byref(rect))
            bw = int(rect.right - rect.left)
            bh = int(rect.bottom - rect.top)
            if bw < 60 or bh < 40:
                continue
            tr.bounds = {"x": int(rect.left), "y": int(rect.top), "width": bw, "height": bh}
            _ensure_overlay(tr)
            if tr.toplevel is None:
                continue
            if not tr.visible:
                tr.toplevel.deiconify()
                tr.visible = True

            ox = tr.bounds["x"] - PAD_X
            oy = tr.bounds["y"] - PAD_TOP
            ow = max(bw + PAD_X * 2, MIN_OVERLAY_WIDTH)
            oh = bh + PAD_TOP + PAD_BOTTOM
            tr.canvas.config(width=ow, height=oh)

            # Place overlay immediately above target_hwnd in Win32 Z-order without activating.
            prev_hwnd = int(user32.GetWindow(hwnd, GW_HWNDPREV) or 0)
            if prev_hwnd == tr.overlay_hwnd:
                user32.SetWindowPos(tr.overlay_hwnd, 0, ox, oy, ow, oh, SWP_NOACTIVATE | 0x0004)
            else:
                insert_after = prev_hwnd if prev_hwnd else 0  # HWND_TOP = 0 if target is topmost
                user32.SetWindowPos(tr.overlay_hwnd, insert_after, ox, oy, ow, oh, SWP_NOACTIVATE)

    def drain() -> bool:
        now = time.monotonic()
        while True:
            try:
                data, _ = sock.recvfrom(8192)
            except BlockingIOError:
                break
            except Exception:
                break
            try:
                msg = json.loads(data.decode("utf-8"))
            except Exception:
                continue
            mtype = msg.get("type")
            if mtype == "shutdown":
                return False
            if mtype == "clear":
                twid = int(msg.get("window_id") or 0)
                tapp = str(msg.get("app") or "").strip().lower()
                if twid > 0:
                    _destroy_track(twid)
                elif tapp:
                    for h in [k for k, v in tracks.items() if tapp in v.app_name.lower()]:
                        _destroy_track(h)
                else:
                    for h in list(tracks.keys()):
                        _destroy_track(h)
                continue

            hwnd = int(msg.get("window_id") or 0)
            app_name = str(msg.get("app") or "").strip()
            bounds = msg.get("bounds") if isinstance(msg.get("bounds"), dict) else None
            if hwnd <= 0 and app_name:
                hwnd, resolved_name, resolved_bounds = _find_hwnd_by_title(app_name)
                if resolved_name:
                    app_name = resolved_name
                if bounds is None:
                    bounds = resolved_bounds
            if hwnd <= 0:
                continue

            tr = tracks.get(hwnd)
            if tr is None:
                idx = palette_counter[0] % len(WIN_PALETTES)
                palette_counter[0] += 1
                tr = _WinAppTrack(
                    hwnd=hwnd,
                    app_name=app_name or f"Window {hwnd}",
                    palette_idx=idx,
                    bounds=bounds,
                    last_event=now,
                )
                tracks[hwnd] = tr
                last_poll[0] = 0.0

            tr.last_event = now
            if app_name:
                tr.app_name = app_name
            if bounds:
                tr.bounds = {
                    "x": int(bounds["x"]),
                    "y": int(bounds["y"]),
                    "width": int(bounds["width"]),
                    "height": int(bounds["height"]),
                }
            if isinstance(msg.get("action"), str):
                tr.action = msg["action"].strip()

            if mtype == "cursor":
                x, y = float(msg.get("x", 0)), float(msg.get("y", 0))
                if tr.bounds:
                    x, y = _clamp(x, y, tr.bounds)
                tr.cx, tr.cy = x, y
                tr.dragging = bool(msg.get("dragging", False))
                tr.trail.append((x, y, now))
            elif mtype == "click":
                x, y = float(msg.get("x", 0)), float(msg.get("y", 0))
                if tr.bounds:
                    x, y = _clamp(x, y, tr.bounds)
                tr.cx, tr.cy = x, y
                tr.dragging = False
                btn = str(msg.get("button", "left"))
                for i in range(min(3, max(1, int(msg.get("clicks", 1))))):
                    tr.ripples.append(_WinRipple(x=x, y=y, button=btn, started_at=now, delay=i * 0.11))
        return True

    def tick() -> None:
        if not drain():
            for h in list(tracks.keys()):
                _destroy_track(h)
            root.quit()
            return

        now = time.monotonic()
        if tracks and (now - last_poll[0]) >= WINDOW_POLL_INTERVAL_SEC:
            last_poll[0] = now
            _sync_z_order_and_bounds()

        visible_hwnds = [h for h, tr in tracks.items() if tr.visible and tr.bounds]
        total_vis = len(visible_hwnds)

        for hwnd, tr in list(tracks.items()):
            if (now - tr.last_event) > IDLE_TIMEOUT_SEC:
                _destroy_track(hwnd)
                continue
            if not tr.visible or tr.canvas is None or tr.bounds is None:
                continue

            canvas = tr.canvas
            canvas.delete("all")
            bx, by, bw, bh = tr.bounds["x"], tr.bounds["y"], tr.bounds["width"], tr.bounds["height"]
            ox, oy = bx - PAD_X, by - PAD_TOP
            col = WIN_PALETTES[tr.palette_idx % len(WIN_PALETTES)]

            # Window border
            canvas.create_rectangle(PAD_X, PAD_TOP, PAD_X + bw, PAD_TOP + bh, outline=col, width=3)

            # Top-left pill badge
            rank = (visible_hwnds.index(hwnd) + 1) if hwnd in visible_hwnds else 1
            prefix = f"协同控制 [{rank}/{total_vis}] · " if total_vis > 1 else "正在控制 · "
            label = f"{prefix}{tr.app_name}" + (f" · {tr.action}" if tr.action else "")
            pill_w = max(150, len(label) * 11 + 42)
            px0, py0 = PAD_X + 6, 8
            canvas.create_rectangle(px0, py0, px0 + pill_w, py0 + 27, fill="#19161F", outline=col, width=2)
            canvas.create_oval(px0 + 10, py0 + 10, px0 + 18, py0 + 18, fill="#4EEB8E", outline="")
            canvas.create_text(px0 + 26, py0 + 14, text=label, fill="#FFF6EC", anchor="w", font=("Microsoft YaHei UI", 9, "bold"))

            # Trail (clamped strictly inside window bounds)
            while tr.trail and (now - tr.trail[0][2]) > 0.35:
                tr.trail.popleft()
            pts = list(tr.trail)
            for idx, (tx, ty, _) in enumerate(pts):
                tx_c, ty_c = _clamp(tx, ty, tr.bounds)
                r = 2 + (idx + 1) / max(1, len(pts)) * 4.5
                px, py = tx_c - ox, ty_c - oy
                canvas.create_oval(px - r, py - r, px + r, py + r, fill=col, outline="")

            # Ripples (clamped inside window bounds)
            tr.ripples = [
                rp for rp in tr.ripples if (now - rp.started_at) <= (RIPPLE_DURATION_SEC + rp.delay)
            ]
            for rp in tr.ripples:
                el = now - rp.started_at - rp.delay
                if 0 <= el <= RIPPLE_DURATION_SEC:
                    prog = el / RIPPLE_DURATION_SEC
                    rad = 7 + (1 - (1 - prog) ** 3) * 32
                    rx, ry = rp.x - ox, rp.y - oy
                    rcol = "#47C7FF" if rp.button == "right" else col
                    canvas.create_oval(
                        max(PAD_X, rx - rad),
                        max(PAD_TOP, ry - rad),
                        min(PAD_X + bw, rx + rad),
                        min(PAD_TOP + bh, ry + rad),
                        outline=rcol,
                        width=3,
                    )

            # Simulated AI cursor strictly inside window
            if tr.cx is not None and tr.cy is not None:
                cx_g, cy_g = _clamp(tr.cx, tr.cy, tr.bounds)
                cx, cy = cx_g - ox, cy_g - oy
                poly = [
                    cx, cy,
                    cx, min(PAD_TOP + bh, cy + 24),
                    min(PAD_X + bw, cx + 6.2), min(PAD_TOP + bh, cy + 18.6),
                    min(PAD_X + bw, cx + 10.6), min(PAD_TOP + bh, cy + 27.5),
                    min(PAD_X + bw, cx + 14.3), min(PAD_TOP + bh, cy + 25.6),
                    min(PAD_X + bw, cx + 9.9), min(PAD_TOP + bh, cy + 16.8),
                    min(PAD_X + bw, cx + 17.6), min(PAD_TOP + bh, cy + 16.2),
                ]
                canvas.create_polygon(poly, fill=col, outline="#FFFFFF", width=2)
                tx1 = cx + 17 if (cx + 40 <= PAD_X + bw) else max(PAD_X + 4, cx - 28)
                ty1 = cy + 17 if (cy + 32 <= PAD_TOP + bh) else max(PAD_TOP + 4, cy - 20)
                canvas.create_rectangle(tx1, ty1, tx1 + 22, ty1 + 14, fill="#19161F", outline=col, width=1)
                canvas.create_text(tx1 + 11, ty1 + 7, text="AI", fill="#FFF6EC", font=("Segoe UI", 8, "bold"))

        root.after(16, tick)

    root.after(16, tick)
    try:
        root.mainloop()
    finally:
        sock.close()
        try:
            if HUD_STATE_PATH.exists():
                cur = json.loads(HUD_STATE_PATH.read_text(encoding="utf-8"))
                if int(cur.get("pid", 0)) == os.getpid():
                    HUD_STATE_PATH.unlink()
        except Exception:
            pass
