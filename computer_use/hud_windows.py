"""Windows transparent click-through HUD overlay using stdlib tkinter + Win32.

Renders the live target app top-left badge ("正在控制 · <App>"), glowing target
window border, smooth simulated AI pointer cursor, motion trail, and click
ripples while staying click-through and excluded from screen captures.
"""

from __future__ import annotations

import ctypes
import ctypes.wintypes as wintypes
import json
import math
import os
import socket
import sys
import time
from collections import deque
from dataclasses import dataclass
from typing import Any

from .hud import HUD_STATE_PATH

CHROMA_KEY = "#010203"
IDLE_TIMEOUT_SEC = 12.0
RIPPLE_DURATION_SEC = 0.50
GWL_EXSTYLE = -20
WS_EX_LAYERED = 0x00080000
WS_EX_TRANSPARENT = 0x00000020
WS_EX_TOPMOST = 0x00000008
WS_EX_TOOLWINDOW = 0x00000080
WS_EX_NOACTIVATE = 0x08000000
WDA_EXCLUDEFROMCAPTURE = 0x00000011


@dataclass
class _WinRipple:
    x: float
    y: float
    button: str
    started_at: float
    delay: float = 0.0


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

    vx = int(user32.GetSystemMetrics(76))  # SM_XVIRTUALSCREEN
    vy = int(user32.GetSystemMetrics(77))  # SM_YVIRTUALSCREEN
    vw = int(user32.GetSystemMetrics(78)) or int(user32.GetSystemMetrics(0))
    vh = int(user32.GetSystemMetrics(79)) or int(user32.GetSystemMetrics(1))

    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind((host, port))
    sock.setblocking(False)
    bound_port = int(sock.getsockname()[1])

    root = tk.Tk()
    root.overrideredirect(True)
    root.attributes("-topmost", True)
    root.attributes("-transparentcolor", CHROMA_KEY)
    root.configure(bg=CHROMA_KEY)
    root.geometry(f"{vw}x{vh}+{vx}+{vy}")

    canvas = tk.Canvas(root, width=vw, height=vh, bg=CHROMA_KEY, highlightthickness=0)
    canvas.pack(fill="both", expand=True)
    root.update_idletasks()

    hwnd = user32.GetParent(root.winfo_id()) or root.winfo_id()
    ex_style = user32.GetWindowLongW(hwnd, GWL_EXSTYLE)
    user32.SetWindowLongW(
        hwnd,
        GWL_EXSTYLE,
        ex_style | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
    )
    try:
        user32.SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)
    except Exception:
        pass

    HUD_STATE_PATH.parent.mkdir(parents=True, exist_ok=True)
    HUD_STATE_PATH.write_text(
        json.dumps({"pid": os.getpid(), "host": host, "port": bound_port}, indent=2),
        encoding="utf-8",
    )

    state: dict[str, Any] = {
        "active": False,
        "last_event": 0.0,
        "app": "",
        "action": "",
        "bounds": None,
        "cx": None,
        "cy": None,
        "dragging": False,
        "trail": deque(maxlen=12),
        "ripples": [],
    }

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
                state["active"] = False
                state["app"] = ""
                state["action"] = ""
                state["bounds"] = None
                state["cx"] = None
                state["cy"] = None
                state["trail"].clear()
                state["ripples"].clear()
                continue
            state["active"] = True
            state["last_event"] = now
            if msg.get("app"):
                state["app"] = str(msg["app"])
            if isinstance(msg.get("bounds"), dict):
                state["bounds"] = msg["bounds"]
            if isinstance(msg.get("action"), str):
                state["action"] = msg["action"]
            if mtype == "cursor":
                x, y = float(msg.get("x", 0)), float(msg.get("y", 0))
                state["cx"], state["cy"] = x, y
                state["dragging"] = bool(msg.get("dragging", False))
                state["trail"].append((x, y, now))
            elif mtype == "click":
                x, y = float(msg.get("x", 0)), float(msg.get("y", 0))
                state["cx"], state["cy"] = x, y
                state["dragging"] = False
                btn = str(msg.get("button", "left"))
                for i in range(min(3, max(1, int(msg.get("clicks", 1))))):
                    state["ripples"].append(_WinRipple(x=x, y=y, button=btn, started_at=now, delay=i * 0.11))
        return True

    def tick() -> None:
        if not drain():
            root.quit()
            return

        now = time.monotonic()
        canvas.delete("all")

        if state["active"] and (now - state["last_event"]) > IDLE_TIMEOUT_SEC:
            state["active"] = False
            state["trail"].clear()
            state["ripples"].clear()

        if state["active"]:
            # Window frame + top-left pill badge
            wb = state["bounds"]
            app_name = state["app"]
            if app_name:
                if wb:
                    lx = float(wb["x"]) - vx
                    ly = float(wb["y"]) - vy
                    lw = float(wb["width"])
                    lh = float(wb["height"])
                    canvas.create_rectangle(lx, ly, lx + lw, ly + lh, outline="#FF9A61", width=3)
                    bx = max(12.0, min(vw - 260.0, lx + 10.0))
                    by = ly - 34.0 if ly >= 42.0 else max(12.0, ly + 10.0)
                else:
                    bx, by = 18.0, 18.0
                label = f"正在控制 · {app_name}" + (f" · {state['action']}" if state["action"] else "")
                pill_w = max(150, len(label) * 11 + 42)
                canvas.create_rectangle(bx, by, bx + pill_w, by + 28, fill="#19161F", outline="#FF9A61", width=2)
                canvas.create_oval(bx + 10, by + 10, bx + 18, by + 18, fill="#4EEB8E", outline="")
                canvas.create_text(bx + 26, by + 14, text=label, fill="#FFF6EC", anchor="w", font=("Microsoft YaHei UI", 10, "bold"))

            # Trail
            while state["trail"] and (now - state["trail"][0][2]) > 0.35:
                state["trail"].popleft()
            pts = list(state["trail"])
            for idx, (tx, ty, _) in enumerate(pts):
                r = 2 + (idx + 1) / max(1, len(pts)) * 5
                px, py = tx - vx, ty - vy
                canvas.create_oval(px - r, py - r, px + r, py + r, fill="#FF9A61", outline="")

            # Ripples
            state["ripples"] = [
                rp for rp in state["ripples"] if (now - rp.started_at) <= (RIPPLE_DURATION_SEC + rp.delay)
            ]
            for rp in state["ripples"]:
                el = now - rp.started_at - rp.delay
                if 0 <= el <= RIPPLE_DURATION_SEC:
                    prog = el / RIPPLE_DURATION_SEC
                    rad = 8 + (1 - (1 - prog) ** 3) * 36
                    rx, ry = rp.x - vx, rp.y - vy
                    col = "#47C7FF" if rp.button == "right" else "#FF9A61"
                    canvas.create_oval(rx - rad, ry - rad, rx + rad, ry + rad, outline=col, width=3)

            # Simulated AI cursor
            if state["cx"] is not None and state["cy"] is not None:
                cx, cy = state["cx"] - vx, state["cy"] - vy
                poly = [
                    cx, cy,
                    cx, cy + 25,
                    cx + 6.5, cy + 19.5,
                    cx + 11.2, cy + 29,
                    cx + 15.2, cy + 27,
                    cx + 10.5, cy + 17.5,
                    cx + 18.5, cy + 17,
                ]
                canvas.create_polygon(poly, fill="#FF843E", outline="#FFFFFF", width=2)
                canvas.create_rectangle(cx + 18, cy + 18, cx + 42, cy + 33, fill="#19161F", outline="#FF9A61", width=1)
                canvas.create_text(cx + 30, cy + 25, text="AI", fill="#FFF6EC", font=("Segoe UI", 8, "bold"))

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
