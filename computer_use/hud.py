"""Lightweight non-blocking UDP client & lifecycle helper for the visual HUD overlay.

Communicates over loopback UDP (`127.0.0.1`) so cursor frames at 60 FPS add
microsecond-level overhead and never stall desktop automation.
"""

from __future__ import annotations

import contextlib
import json
import os
import signal
import socket
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

PROJECT_ROOT = Path(__file__).resolve().parent.parent
HUD_STATE_PATH = PROJECT_ROOT / ".runtime" / "hud_service.json"
DEFAULT_HUD_HOST = "127.0.0.1"
DEFAULT_HUD_PORT = 18903


def _pid_alive(pid: int) -> bool:
    if pid <= 0:
        return False
    try:
        os.kill(pid, 0)
        return True
    except OSError:
        return False


def _read_hud_state() -> dict[str, Any] | None:
    if not HUD_STATE_PATH.exists():
        return None
    try:
        data = json.loads(HUD_STATE_PATH.read_text(encoding="utf-8"))
        if isinstance(data, dict) and _pid_alive(int(data.get("pid", 0))):
            return data
    except Exception:
        return None
    return None


class HudClient:
    """Non-blocking UDP emitter for live app-control badge and simulated cursor."""

    def __init__(
        self,
        *,
        host: str = DEFAULT_HUD_HOST,
        port: int = DEFAULT_HUD_PORT,
        enabled: bool = True,
    ) -> None:
        self.host = host
        self.port = port
        self.enabled = enabled
        self._sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self._sock.setblocking(False)
        self._last_start_attempt = 0.0

    def ensure_started(self, *, wait_ready: float = 0.9) -> bool:
        if not self.enabled:
            return False
        if sys.platform not in ("darwin", "win32"):
            return False

        existing = _read_hud_state()
        if existing is not None:
            self.port = int(existing.get("port", self.port))
            return True

        now = time.monotonic()
        if now - self._last_start_attempt < 2.0:
            return False
        self._last_start_attempt = now

        HUD_STATE_PATH.parent.mkdir(parents=True, exist_ok=True)
        log_path = HUD_STATE_PATH.parent / "hud_daemon.log"

        popen_kwargs: dict[str, Any] = {
            "cwd": str(PROJECT_ROOT),
            "env": dict(os.environ),
        }
        if sys.platform == "win32":
            popen_kwargs["creationflags"] = getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
        else:
            popen_kwargs["start_new_session"] = True

        try:
            with open(log_path, "ab") as log_file:
                subprocess.Popen(
                    [
                        sys.executable,
                        "-m",
                        "computer_use.hud_daemon",
                        "--host",
                        self.host,
                        "--port",
                        str(self.port),
                    ],
                    stdout=log_file,
                    stderr=log_file,
                    **popen_kwargs,
                )
        except Exception:
            return False

        deadline = time.monotonic() + max(0.0, wait_ready)
        while time.monotonic() < deadline:
            state = _read_hud_state()
            if state is not None:
                self.port = int(state.get("port", self.port))
                return True
            time.sleep(0.04)
        return _read_hud_state() is not None

    def send(self, event: dict[str, Any], *, auto_start: bool = True) -> None:
        if not self.enabled:
            return
        if auto_start:
            self.ensure_started(wait_ready=0.9)
        try:
            payload = json.dumps(event, ensure_ascii=False).encode("utf-8")
            self._sock.sendto(payload, (self.host, self.port))
        except Exception:
            pass

    def cursor(
        self,
        x: float,
        y: float,
        *,
        dragging: bool = False,
        app: str | None = None,
        action: str | None = None,
        bounds: dict[str, int] | None = None,
        window_id: int | None = None,
        pid: int | None = None,
        track_id: str | None = None,
    ) -> None:
        ev: dict[str, Any] = {
            "type": "cursor",
            "x": float(x),
            "y": float(y),
            "dragging": bool(dragging),
        }
        if app:
            ev["app"] = app
        if action:
            ev["action"] = action
        if bounds:
            ev["bounds"] = bounds
        if window_id:
            ev["window_id"] = int(window_id)
        if pid:
            ev["pid"] = int(pid)
        if track_id:
            ev["track_id"] = track_id
        self.send(ev)

    def click(
        self,
        x: float,
        y: float,
        *,
        button: str = "left",
        clicks: int = 1,
        app: str | None = None,
        action: str | None = None,
        bounds: dict[str, int] | None = None,
        window_id: int | None = None,
        pid: int | None = None,
        track_id: str | None = None,
    ) -> None:
        ev: dict[str, Any] = {
            "type": "click",
            "x": float(x),
            "y": float(y),
            "button": button,
            "clicks": int(clicks),
        }
        if app:
            ev["app"] = app
        if action:
            ev["action"] = action
        if bounds:
            ev["bounds"] = bounds
        if window_id:
            ev["window_id"] = int(window_id)
        if pid:
            ev["pid"] = int(pid)
        if track_id:
            ev["track_id"] = track_id
        self.send(ev)

    def focus_app(
        self,
        app: str,
        *,
        action: str | None = None,
        bounds: dict[str, int] | None = None,
        window_id: int | None = None,
        pid: int | None = None,
        track_id: str | None = None,
    ) -> None:
        ev: dict[str, Any] = {"type": "focus_app", "app": app}
        if action:
            ev["action"] = action
        if bounds:
            ev["bounds"] = bounds
        if window_id:
            ev["window_id"] = int(window_id)
        if pid:
            ev["pid"] = int(pid)
        if track_id:
            ev["track_id"] = track_id
        self.send(ev)

    def action(
        self,
        action: str,
        *,
        app: str | None = None,
        bounds: dict[str, int] | None = None,
        window_id: int | None = None,
        pid: int | None = None,
        track_id: str | None = None,
    ) -> None:
        ev: dict[str, Any] = {"type": "action", "action": action}
        if app:
            ev["app"] = app
        if bounds:
            ev["bounds"] = bounds
        if window_id:
            ev["window_id"] = int(window_id)
        if pid:
            ev["pid"] = int(pid)
        if track_id:
            ev["track_id"] = track_id
        self.send(ev)

    def clear(
        self,
        *,
        app: str | None = None,
        window_id: int | None = None,
    ) -> None:
        if _read_hud_state() is None:
            return
        ev: dict[str, Any] = {"type": "clear"}
        if app:
            ev["app"] = app
        if window_id:
            ev["window_id"] = int(window_id)
        self.send(ev, auto_start=False)

    def shutdown(self) -> bool:
        return stop_hud_daemon(host=self.host, port=self.port)


def stop_hud_daemon(host: str = DEFAULT_HUD_HOST, port: int = DEFAULT_HUD_PORT) -> bool:
    """Gracefully terminate the background HUD overlay daemon if running."""
    state = _read_hud_state()
    stopped = False
    target_port = int(state.get("port", port)) if state else port

    try:
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        sock.sendto(b'{"type":"shutdown"}', (host, target_port))
        sock.close()
        stopped = True
    except Exception:
        pass

    if state is not None:
        pid = int(state.get("pid", 0))
        if pid > 0:
            for _ in range(20):
                if not _pid_alive(pid):
                    stopped = True
                    break
                time.sleep(0.05)
            else:
                with contextlib.suppress(OSError):
                    os.kill(pid, signal.SIGTERM)
                    stopped = True

    with contextlib.suppress(OSError):
        if HUD_STATE_PATH.exists():
            HUD_STATE_PATH.unlink()
    return stopped
