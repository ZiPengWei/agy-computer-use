"""Zero-config cross-platform CLI for direct desktop control (macOS + Windows)."""

from __future__ import annotations

import argparse
import json
import sys
import uuid
from dataclasses import asdict
from pathlib import Path
from urllib.parse import urlparse

from .desktop_service import (
    DEFAULT_HOST,
    DEFAULT_PORT,
    ensure_daemon_running,
    stop_daemon,
)
from .gemini_driver import DEFAULT_GEMINI_MODEL, GeminiDriver
from .loop import DesktopClient, run_computer_use_loop
from .platform_desktop import (
    check_platform_permissions,
    create_desktop,
    current_platform_name,
)


def _confirm_prompt(code: str) -> bool:
    print(code, file=sys.stderr)
    answer = input("Run this code directly on your computer desktop? Type yes: ").strip()
    return answer == "yes"


def _resolve_endpoint(args: argparse.Namespace, *, auto_start: bool = True) -> str:
    endpoint = args.endpoint
    if not auto_start:
        return endpoint
    parsed = urlparse(endpoint)
    host = parsed.hostname or DEFAULT_HOST
    port = parsed.port or DEFAULT_PORT
    return ensure_daemon_running(host=host, port=port)


def _cmd_permissions(args: argparse.Namespace) -> int:
    perms = check_platform_permissions(prompt=args.request)
    desktop = create_desktop()
    w, h = desktop.size()
    plat = current_platform_name()
    result = {
        "platform": plat,
        "permissions": perms,
        "screen_size": {"width": w, "height": h},
        "active_app": desktop.active_app(),
        "ready_for_full_control": bool(perms["screen_recording"] and perms["accessibility"]),
    }
    if plat == "macos" and not result["ready_for_full_control"]:
        result["setup_hint"] = (
            "请在 macOS「系统设置 -> 隐私与安全性」中分别打开「屏幕录制」与「辅助功能」，"
            "勾选当前运行本命令的应用（如 Antigravity / 终端），开启后即可看到完整应用窗口内容并发送鼠标键盘事件。"
        )
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0


def _cmd_screenshot(args: argparse.Namespace) -> int:
    desktop = create_desktop()
    img = desktop.screenshot()
    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    img.save(out_path, format="PNG")
    w, h = desktop.size()
    cx, cy = desktop.position()
    result = {
        "platform": current_platform_name(),
        "path": str(out_path.resolve()),
        "image_size": {"width": img.width, "height": img.height},
        "logical_screen_size": {"width": w, "height": h},
        "cursor": {"x": cx, "y": cy},
        "active_app": desktop.active_app(),
        "visible_windows": len(desktop.list_windows()),
        "permissions": check_platform_permissions(prompt=False),
    }
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0


def _cmd_health(args: argparse.Namespace) -> int:
    endpoint = _resolve_endpoint(args, auto_start=args.auto_start)
    client = DesktopClient(endpoint=endpoint)
    print(json.dumps(client.health(), ensure_ascii=False, indent=2))
    return 0


def _cmd_sessions(args: argparse.Namespace) -> int:
    endpoint = _resolve_endpoint(args, auto_start=False)
    client = DesktopClient(endpoint=endpoint)
    print(json.dumps({"sessions": client.list_sessions()}, ensure_ascii=False, indent=2))
    return 0


def _cmd_step(args: argparse.Namespace) -> int:
    if args.code_file:
        code = Path(args.code_file).read_text(encoding="utf-8")
    elif args.code is not None:
        code = args.code
    else:
        code = sys.stdin.read()

    if not code.strip():
        print(json.dumps({"error": "Empty code payload."}, ensure_ascii=False), file=sys.stderr)
        return 2

    endpoint = _resolve_endpoint(args, auto_start=not args.no_auto_start)
    session_id = args.session_id or "desktop"
    client = DesktopClient(endpoint=endpoint)
    turn_output = client.execute(
        code=code,
        session_id=session_id,
        approve_fn=_confirm_prompt if args.confirm else None,
        artifact_dir=Path(args.out_dir) if args.out_dir else None,
    )
    summary = {
        "session_id": turn_output.session_id,
        "turn": turn_output.turn,
        "is_error": turn_output.is_error,
        "screen_size": turn_output.screen_size,
        "cursor": turn_output.cursor,
        "active_app": turn_output.active_app,
        "permissions": turn_output.permissions,
        "texts": turn_output.texts,
        "screenshots": [asdict(s) for s in turn_output.saved_screenshots],
    }
    print(json.dumps(summary, ensure_ascii=False, indent=2))
    return 1 if turn_output.is_error else 0


def _cmd_close(args: argparse.Namespace) -> int:
    endpoint = _resolve_endpoint(args, auto_start=False)
    client = DesktopClient(endpoint=endpoint)
    print(json.dumps(client.close_session(args.session_id), ensure_ascii=False, indent=2))
    return 0


def _cmd_stop_daemon(args: argparse.Namespace) -> int:
    parsed = urlparse(args.endpoint)
    host = parsed.hostname or DEFAULT_HOST
    port = parsed.port or DEFAULT_PORT
    stopped = stop_daemon(host=host, port=port)
    print(json.dumps({"stopped": stopped, "endpoint": args.endpoint}, ensure_ascii=False, indent=2))
    return 0


def _cmd_run_gemini(args: argparse.Namespace) -> int:
    try:
        driver = GeminiDriver(model=args.model)
    except RuntimeError as exc:
        print(str(exc), file=sys.stderr)
        return 2

    endpoint = _resolve_endpoint(args, auto_start=not args.no_auto_start)
    client = DesktopClient(endpoint=endpoint)
    result = run_computer_use_loop(
        prompt=args.prompt,
        driver=driver,
        client=client,
        session_id=args.session_id or f"gemini-{uuid.uuid4().hex[:8]}",
        max_turns=args.max_turns,
        approve_fn=_confirm_prompt if args.confirm else None,
        artifact_dir=Path(args.out_dir) if args.out_dir else None,
        close_on_exit=not args.keep_session,
    )
    summary = {
        "session_id": result.session_id,
        "completed": result.completed,
        "turn_count": len(result.turns),
        "final_text": result.final_text,
        "screenshots": [asdict(s) for s in result.screenshots],
    }
    print(json.dumps(summary, ensure_ascii=False, indent=2))
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Direct cross-platform desktop computer-use CLI (macOS + Windows)."
    )
    sub = parser.add_subparsers(dest="command", required=True)

    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--endpoint", default=f"http://{DEFAULT_HOST}:{DEFAULT_PORT}")

    p_perm = sub.add_parser("permissions", help="Check or request OS desktop permissions.")
    p_perm.add_argument("--request", action="store_true")
    p_perm.set_defaults(func=_cmd_permissions)

    p_shot = sub.add_parser("screenshot", help="Capture the live desktop immediately.")
    p_shot.add_argument("--out", default="output/screenshots/latest.png")
    p_shot.set_defaults(func=_cmd_screenshot)

    p_health = sub.add_parser("health", parents=[common], help="Check desktop runtime health.")
    p_health.add_argument("--auto-start", action="store_true")
    p_health.set_defaults(func=_cmd_health)

    p_sessions = sub.add_parser("sessions", parents=[common], help="List persistent sessions.")
    p_sessions.set_defaults(func=_cmd_sessions)

    p_step = sub.add_parser(
        "step",
        parents=[common],
        help="Execute one exec_py turn on the live desktop (auto-starts persistent daemon).",
    )
    p_step.add_argument("--session-id", default="desktop")
    p_step.add_argument("--code", default=None)
    p_step.add_argument("--code-file", default=None)
    p_step.add_argument("--out-dir", default="output/screenshots")
    p_step.add_argument("--confirm", action="store_true")
    p_step.add_argument("--no-auto-start", action="store_true")
    p_step.set_defaults(func=_cmd_step)

    p_close = sub.add_parser("close", parents=[common], help="Close a persistent session.")
    p_close.add_argument("--session-id", required=True)
    p_close.set_defaults(func=_cmd_close)

    p_stop = sub.add_parser("stop-daemon", parents=[common], help="Stop background desktop daemon.")
    p_stop.set_defaults(func=_cmd_stop_daemon)

    p_gemini = sub.add_parser(
        "run-gemini",
        parents=[common],
        help="Run autonomous desktop loop with Gemini (requires GEMINI_API_KEY).",
    )
    p_gemini.add_argument("--prompt", required=True)
    p_gemini.add_argument("--model", default=DEFAULT_GEMINI_MODEL)
    p_gemini.add_argument("--session-id", default=None)
    p_gemini.add_argument("--max-turns", type=int, default=20)
    p_gemini.add_argument("--out-dir", default="output/screenshots")
    p_gemini.add_argument("--confirm", action="store_true")
    p_gemini.add_argument("--keep-session", action="store_true")
    p_gemini.add_argument("--no-auto-start", action="store_true")
    p_gemini.set_defaults(func=_cmd_run_gemini)

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
