"""Persistent cross-platform desktop code-execution runtime service (macOS + Windows).

Runs directly inside the user's desktop login session without isolation so
`exec_py` calls inspect and control the real computer screen, apps, windows,
mouse, and keyboard while preserving variables across turns keyed by `session_id`.
"""

from __future__ import annotations

import argparse
import ast
import asyncio
import base64
import contextlib
import inspect
import io
import json
import math
import os
import re
import signal
import struct
import subprocess
import sys
import time
import urllib.request
from dataclasses import dataclass, field
from http import HTTPStatus
from pathlib import Path
from typing import Any
from urllib.parse import unquote, urlparse

from PIL import Image

from .app_target import AppTarget
from .hud import stop_hud_daemon
from .platform_desktop import (
    PyAutoGUICompat,
    check_platform_permissions,
    create_desktop,
    create_pyautogui_compat,
    current_platform_name,
)

PROJECT_ROOT = Path(__file__).resolve().parent.parent
RUNTIME_STATE_PATH = PROJECT_ROOT / ".runtime" / "desktop_service.json"
DEFAULT_HOST = "127.0.0.1"
DEFAULT_PORT = 8902
SESSION_ID_RE = re.compile(r"^[A-Za-z0-9._-]{1,128}$")
PNG_MAGIC = b"\x89PNG\r\n\x1a\n"
MAX_TEXT_OUTPUT_CHARS = 8000
MAX_REQUEST_BODY_BYTES = 4 * 1024 * 1024


def _parse_png_dimensions(png_bytes: bytes) -> tuple[int, int]:
    if len(png_bytes) < 24 or not png_bytes.startswith(PNG_MAGIC):
        raise ValueError("display() requires a valid PNG image payload.")
    width, height = struct.unpack(">II", png_bytes[16:24])
    if width <= 0 or height <= 0:
        raise ValueError("Invalid PNG image dimensions.")
    return width, height


def _coerce_png_bytes(image: Any) -> bytes:
    if isinstance(image, (bytes, bytearray, memoryview)):
        return bytes(image)
    if isinstance(image, str):
        raw = image.strip()
        if raw.startswith("data:image/png;base64,"):
            raw = raw.split(",", 1)[1]
        return base64.b64decode(raw, validate=True)
    save_fn = getattr(image, "save", None)
    if callable(save_fn):
        buf = io.BytesIO()
        save_fn(buf, format="PNG")
        return buf.getvalue()
    raise TypeError(
        "display() accepts a PIL.Image, PNG bytes, base64 PNG string, or data URL."
    )


def _format_log_value(value: Any) -> str:
    if isinstance(value, str):
        return value
    if isinstance(value, (bytes, bytearray)):
        return f"<bytes len={len(value)}>"
    try:
        return json.dumps(value, ensure_ascii=False, default=str)
    except Exception:
        return repr(value)


def _truncate_text(text: str, limit: int = MAX_TEXT_OUTPUT_CHARS) -> str:
    if len(text) <= limit:
        return text
    omitted = len(text) - limit
    return f"{text[:limit]}\n...[truncated {omitted} chars]"


@dataclass
class DesktopSession:
    session_id: str
    desktop: Any
    pyautogui: PyAutoGUICompat
    namespace: dict[str, Any]
    lock: asyncio.Lock = field(default_factory=asyncio.Lock)
    created_at: float = field(default_factory=time.time)
    last_used_at: float = field(default_factory=time.time)
    turn_count: int = 0


class DesktopSessionManager:
    """Preserves per-session Python namespaces bound to the live local desktop."""

    def __init__(
        self,
        *,
        exec_timeout: float = 60.0,
        session_ttl: float = 3600.0,
    ) -> None:
        self.exec_timeout = exec_timeout
        self.session_ttl = session_ttl
        self._sessions: dict[str, DesktopSession] = {}
        self._sessions_lock = asyncio.Lock()
        self._reaper_task: asyncio.Task[None] | None = None

    async def start(self) -> None:
        if self._reaper_task is None:
            self._reaper_task = asyncio.create_task(self._reap_expired_loop())

    async def stop(self) -> None:
        if self._reaper_task is not None:
            self._reaper_task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await self._reaper_task
            self._reaper_task = None
        async with self._sessions_lock:
            for session in self._sessions.values():
                with contextlib.suppress(Exception):
                    if hasattr(session.desktop, "clear_hud"):
                        session.desktop.clear_hud()
                session.namespace.clear()
            self._sessions.clear()

    async def _reap_expired_loop(self) -> None:
        while True:
            await asyncio.sleep(30.0)
            now = time.time()
            expired: list[str] = []
            async with self._sessions_lock:
                for sid, session in self._sessions.items():
                    if now - session.last_used_at > self.session_ttl and not session.lock.locked():
                        expired.append(sid)
            for sid in expired:
                await self.close_session(sid)

    async def get_or_create_session(self, session_id: str) -> DesktopSession:
        if not SESSION_ID_RE.match(session_id):
            raise ValueError("Invalid session_id format.")
        async with self._sessions_lock:
            existing = self._sessions.get(session_id)
            if existing is not None:
                existing.last_used_at = time.time()
                return existing

            desktop = create_desktop(failsafe=True, pause=0.05)
            pyautogui = create_pyautogui_compat(desktop)
            namespace: dict[str, Any] = {
                "__builtins__": __builtins__,
                "desktop": desktop,
                "pyautogui": pyautogui,
                "AppTarget": AppTarget,
                "Image": Image,
                "Path": Path,
                "asyncio": asyncio,
                "base64": base64,
                "json": json,
                "math": math,
                "os": os,
                "subprocess": subprocess,
                "time": time,
            }
            session = DesktopSession(
                session_id=session_id,
                desktop=desktop,
                pyautogui=pyautogui,
                namespace=namespace,
            )
            self._sessions[session_id] = session
            return session

    async def close_session(self, session_id: str) -> bool:
        async with self._sessions_lock:
            session = self._sessions.pop(session_id, None)
        if session is None:
            return False
        async with session.lock:
            with contextlib.suppress(Exception):
                if hasattr(session.desktop, "clear_hud"):
                    session.desktop.clear_hud()
            session.namespace.clear()
        return True

    async def list_sessions(self) -> list[dict[str, Any]]:
        async with self._sessions_lock:
            items = list(self._sessions.values())
        return [
            {
                "session_id": s.session_id,
                "created_at": s.created_at,
                "last_used_at": s.last_used_at,
                "turn_count": s.turn_count,
            }
            for s in items
        ]

    async def execute(self, session_id: str, code: str) -> dict[str, Any]:
        session = await self.get_or_create_session(session_id)
        async with session.lock:
            session.last_used_at = time.time()
            session.turn_count += 1
            turn_number = session.turn_count

            turn_logs: list[str] = []
            turn_images: list[dict[str, Any]] = []
            image_meta: list[dict[str, int]] = []

            def _log(*values: Any) -> None:
                if not values:
                    return
                turn_logs.append(" ".join(_format_log_value(v) for v in values))

            def _display(image: Any) -> None:
                png_bytes = _coerce_png_bytes(image)
                width, height = _parse_png_dimensions(png_bytes)
                b64 = base64.b64encode(png_bytes).decode("ascii")
                turn_images.append(
                    {
                        "type": "input_image",
                        "image_url": f"data:image/png;base64,{b64}",
                        "detail": "original",
                    }
                )
                image_meta.append({"width": width, "height": height, "bytes": len(png_bytes)})

            session.namespace["log"] = _log
            session.namespace["display"] = _display

            stdout_buf = io.StringIO()
            is_error = False
            error_text: str | None = None

            try:
                code_obj = compile(
                    code,
                    "<exec_py>",
                    "exec",
                    flags=ast.PyCF_ALLOW_TOP_LEVEL_AWAIT,
                )
                with contextlib.redirect_stdout(stdout_buf):
                    coro = eval(code_obj, session.namespace, session.namespace)
                    if inspect.iscoroutine(coro):
                        await asyncio.wait_for(coro, timeout=self.exec_timeout)
            except asyncio.TimeoutError:
                is_error = True
                error_text = f"Execution error (TimeoutError): exceeded {self.exec_timeout}s limit."
            except Exception as exc:
                is_error = True
                error_text = f"Execution error ({type(exc).__name__}): {exc}"

            captured_stdout = stdout_buf.getvalue().strip()
            if captured_stdout:
                turn_logs.append(captured_stdout)
            if error_text:
                turn_logs.append(error_text)

            output: list[dict[str, Any]] = []
            if turn_logs:
                output.append({"type": "input_text", "text": _truncate_text("\n".join(turn_logs))})
            output.extend(turn_images)
            if not output:
                output.append({"type": "input_text", "text": "(executed with no output)"})

            width, height = session.desktop.size()
            cx, cy = session.desktop.position()
            return {
                "session_id": session.session_id,
                "is_error": is_error,
                "output": output,
                "meta": {
                    "turn": turn_number,
                    "platform": current_platform_name(),
                    "screen_size": {"width": width, "height": height},
                    "cursor": {"x": cx, "y": cy},
                    "active_app": session.desktop.active_app(),
                    "permissions": check_platform_permissions(prompt=False),
                    "images": image_meta,
                },
            }


class DesktopService:
    """Asyncio HTTP server fronting DesktopSessionManager on localhost."""

    def __init__(
        self,
        *,
        host: str = DEFAULT_HOST,
        port: int = DEFAULT_PORT,
        manager: DesktopSessionManager | None = None,
        stop_event: asyncio.Event | None = None,
    ) -> None:
        self.host = host
        self.port = port
        self.manager = manager or DesktopSessionManager()
        self._stop_event = stop_event
        self._server: asyncio.AbstractServer | None = None

    @property
    def bound_port(self) -> int:
        if self._server and self._server.sockets:
            return int(self._server.sockets[0].getsockname()[1])
        return self.port

    async def start(self) -> None:
        await self.manager.start()
        self._server = await asyncio.start_server(
            self._handle_connection,
            host=self.host,
            port=self.port,
        )

    async def stop(self) -> None:
        if self._server is not None:
            self._server.close()
            await self._server.wait_closed()
            self._server = None
        await self.manager.stop()

    async def _write_json(
        self,
        writer: asyncio.StreamWriter,
        status: int,
        payload: dict[str, Any],
    ) -> None:
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        reason = HTTPStatus(status).phrase
        header = (
            f"HTTP/1.1 {status} {reason}\r\n"
            f"Content-Type: application/json; charset=utf-8\r\n"
            f"Content-Length: {len(body)}\r\n"
            f"Connection: close\r\n\r\n"
        ).encode("ascii")
        writer.write(header + body)
        await writer.drain()

    async def _read_http_request(
        self, reader: asyncio.StreamReader
    ) -> tuple[str, str, dict[str, str], bytes] | None:
        try:
            raw_head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), timeout=15.0)
        except (asyncio.IncompleteReadError, asyncio.TimeoutError, asyncio.LimitOverrunError):
            return None

        head_text = raw_head.decode("iso-8859-1")
        lines = head_text.split("\r\n")
        if not lines or not lines[0]:
            return None
        parts = lines[0].split(" ", 2)
        if len(parts) < 2:
            return None
        method = parts[0].upper()
        target = parts[1]

        headers: dict[str, str] = {}
        for line in lines[1:]:
            if not line or ":" not in line:
                continue
            k, v = line.split(":", 1)
            headers[k.strip().lower()] = v.strip()

        content_length = int(headers.get("content-length", "0") or "0")
        if content_length < 0 or content_length > MAX_REQUEST_BODY_BYTES:
            raise ValueError("Request body size out of bounds.")
        body = b""
        if content_length > 0:
            body = await asyncio.wait_for(reader.readexactly(content_length), timeout=15.0)
        return method, target, headers, body

    async def _handle_connection(
        self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
        try:
            parsed = await self._read_http_request(reader)
            if parsed is None:
                return
            method, target, _headers, body = parsed
            path = urlparse(target).path

            if method == "GET" and path == "/health":
                sessions = await self.manager.list_sessions()
                desktop = create_desktop(show_hud=False)
                w, h = desktop.size()
                await self._write_json(
                    writer,
                    200,
                    {
                        "status": "ok",
                        "mode": "direct-desktop",
                        "platform": current_platform_name(),
                        "pid": os.getpid(),
                        "active_sessions": len(sessions),
                        "screen_size": {"width": w, "height": h},
                        "permissions": check_platform_permissions(prompt=False),
                    },
                )
                return

            if method == "GET" and path == "/sessions":
                sessions = await self.manager.list_sessions()
                await self._write_json(writer, 200, {"sessions": sessions})
                return

            if method == "POST" and path == "/execute":
                try:
                    payload = json.loads(body.decode("utf-8"))
                except Exception:
                    await self._write_json(writer, 400, {"error": "Invalid JSON body."})
                    return

                if not isinstance(payload, dict):
                    await self._write_json(writer, 400, {"error": "JSON object required."})
                    return

                session_id = payload.get("session_id")
                language = payload.get("language", "python")
                code = payload.get("code")

                if not isinstance(session_id, str) or not SESSION_ID_RE.match(session_id):
                    await self._write_json(writer, 400, {"error": "Invalid session_id."})
                    return
                if language != "python":
                    await self._write_json(
                        writer,
                        400,
                        {"error": f"Unsupported language: {language}. Expected 'python'."},
                    )
                    return
                if not isinstance(code, str) or not code.strip():
                    await self._write_json(writer, 400, {"error": "Non-empty code string required."})
                    return

                result = await self.manager.execute(session_id, code)
                await self._write_json(writer, 200, result)
                return

            if method == "DELETE" and path.startswith("/sessions/"):
                session_id = unquote(path[len("/sessions/") :]).strip("/")
                if not SESSION_ID_RE.match(session_id):
                    await self._write_json(writer, 400, {"error": "Invalid session_id."})
                    return
                closed = await self.manager.close_session(session_id)
                await self._write_json(writer, 200, {"closed": closed, "session_id": session_id})
                return

            if method == "POST" and path == "/shutdown":
                await self._write_json(writer, 200, {"shutting_down": True})
                if self._stop_event is not None:
                    self._stop_event.set()
                return

            await self._write_json(writer, 404, {"error": f"Not found: {method} {path}"})
        except ValueError as exc:
            with contextlib.suppress(Exception):
                await self._write_json(writer, 400, {"error": str(exc)})
        except Exception as exc:
            with contextlib.suppress(Exception):
                await self._write_json(writer, 500, {"error": f"Internal error: {exc}"})
        finally:
            writer.close()
            with contextlib.suppress(Exception):
                await writer.wait_closed()


def _probe_health(endpoint: str, timeout: float = 1.5) -> dict[str, Any] | None:
    try:
        with urllib.request.urlopen(f"{endpoint.rstrip('/')}/health", timeout=timeout) as resp:
            if resp.status == 200:
                return json.loads(resp.read().decode("utf-8"))
    except Exception:
        return None
    return None


def ensure_daemon_running(
    host: str = DEFAULT_HOST,
    port: int = DEFAULT_PORT,
    *,
    startup_timeout: float = 15.0,
) -> str:
    """Ensure the persistent local desktop_service daemon is running and return its URL."""
    endpoint = f"http://{host}:{port}"
    if _probe_health(endpoint) is not None:
        return endpoint

    RUNTIME_STATE_PATH.parent.mkdir(parents=True, exist_ok=True)
    log_path = RUNTIME_STATE_PATH.parent / "desktop_service.log"
    popen_kwargs: dict[str, Any] = {
        "cwd": str(PROJECT_ROOT),
        "env": dict(os.environ),
    }
    if sys.platform == "win32":
        popen_kwargs["creationflags"] = getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
    else:
        popen_kwargs["start_new_session"] = True

    with open(log_path, "ab") as log_file:
        proc = subprocess.Popen(
            [
                sys.executable,
                "-m",
                "computer_use.desktop_service",
                "--host",
                host,
                "--port",
                str(port),
            ],
            stdout=log_file,
            stderr=log_file,
            **popen_kwargs,
        )

    deadline = time.monotonic() + startup_timeout
    while time.monotonic() < deadline:
        health = _probe_health(endpoint, timeout=1.0)
        if health is not None:
            RUNTIME_STATE_PATH.write_text(
                json.dumps({"pid": proc.pid, "host": host, "port": port}, indent=2),
                encoding="utf-8",
            )
            return endpoint
        if proc.poll() is not None:
            log_tail = log_path.read_text(encoding="utf-8", errors="replace")[-1000:]
            raise RuntimeError(
                f"desktop_service exited early (rc={proc.returncode}): {log_tail}"
            )
        time.sleep(0.1)

    raise RuntimeError(f"Timed out waiting for desktop_service at {endpoint}")


def stop_daemon(host: str = DEFAULT_HOST, port: int = DEFAULT_PORT) -> bool:
    """Stop the background desktop_service daemon cleanly."""
    endpoint = f"http://{host}:{port}"
    stopped = False
    try:
        req = urllib.request.Request(f"{endpoint}/shutdown", data=b"{}", method="POST")
        with urllib.request.urlopen(req, timeout=3.0) as resp:
            if resp.status == 200:
                stopped = True
    except Exception:
        pass

    if RUNTIME_STATE_PATH.exists():
        try:
            state = json.loads(RUNTIME_STATE_PATH.read_text(encoding="utf-8"))
            pid = int(state.get("pid", 0))
            if pid > 0:
                for _ in range(20):
                    try:
                        os.kill(pid, 0)
                    except OSError:
                        stopped = True
                        break
                    time.sleep(0.1)
                else:
                    with contextlib.suppress(OSError):
                        os.kill(pid, signal.SIGTERM)
                        stopped = True
        except Exception:
            pass
        with contextlib.suppress(OSError):
            RUNTIME_STATE_PATH.unlink()

    with contextlib.suppress(Exception):
        stop_hud_daemon()

    return stopped


async def _serve_forever(args: argparse.Namespace) -> None:
    stop_event = asyncio.Event()
    manager = DesktopSessionManager(
        exec_timeout=args.exec_timeout,
        session_ttl=args.session_ttl,
    )
    service = DesktopService(
        host=args.host,
        port=args.port,
        manager=manager,
        stop_event=stop_event,
    )
    await service.start()
    print(
        json.dumps(
            {
                "event": "desktop_service_ready",
                "platform": current_platform_name(),
                "host": args.host,
                "port": service.bound_port,
                "pid": os.getpid(),
                "permissions": check_platform_permissions(prompt=False),
            },
            ensure_ascii=False,
        ),
        flush=True,
    )

    loop = asyncio.get_running_loop()
    for sig in (signal.SIGINT, signal.SIGTERM):
        with contextlib.suppress(NotImplementedError):
            loop.add_signal_handler(sig, stop_event.set)

    try:
        await stop_event.wait()
    finally:
        await service.stop()


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(
        description="Persistent direct desktop code-execution runtime service (macOS + Windows)."
    )
    parser.add_argument("--host", default=DEFAULT_HOST)
    parser.add_argument("--port", type=int, default=DEFAULT_PORT)
    parser.add_argument("--exec-timeout", type=float, default=60.0)
    parser.add_argument("--session-ttl", type=float, default=3600.0)
    args = parser.parse_args(argv)
    asyncio.run(_serve_forever(args))


if __name__ == "__main__":
    main()
