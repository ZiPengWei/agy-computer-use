"""End-to-end verification on the live macOS desktop (no isolation, no web UI)."""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import time
from pathlib import Path

from computer_use.loop import (
    DesktopClient,
    DriverDecision,
    ScriptedCallableDriver,
    ToolCallRequest,
    ToolCallResult,
    run_computer_use_loop,
)

PROJECT_ROOT = Path(__file__).resolve().parent
ARTIFACT_ROOT = PROJECT_ROOT / "output" / "screenshots"


def _find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def _wait_ready(client: DesktopClient, timeout: float = 15.0) -> dict:
    deadline = time.monotonic() + timeout
    last_err: Exception | None = None
    while time.monotonic() < deadline:
        try:
            return client.health()
        except Exception as exc:
            last_err = exc
            time.sleep(0.1)
    raise RuntimeError(f"desktop_service did not become ready: {last_err}")


def main() -> None:
    port = _find_free_port()
    proc = subprocess.Popen(
        [
            sys.executable,
            "-m",
            "computer_use.desktop_service",
            "--host",
            "127.0.0.1",
            "--port",
            str(port),
        ],
        cwd=str(PROJECT_ROOT),
        env=dict(os.environ),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )

    client = DesktopClient(endpoint=f"http://127.0.0.1:{port}")
    try:
        health = _wait_ready(client)
        assert health["status"] == "ok", health
        assert health["mode"] == "direct-desktop", health
        logical_w = health["screen_size"]["width"]
        logical_h = health["screen_size"]["height"]
        print(
            f"[PASS] 本机桌面运行时已就绪 (127.0.0.1:{port}, "
            f"screen={logical_w}x{logical_h}, permissions={health['permissions']})"
        )

        # 1. Verify direct host execution (NO environment isolation).
        host_home = os.environ.get("HOME", "")
        direct_check = client.execute(
            code="log({'home': os.environ.get('HOME', ''), 'user': os.environ.get('USER', '')})",
            session_id="verify-direct-host",
            artifact_dir=None,
        )
        assert not direct_check.is_error, direct_check.texts
        env_info = json.loads(direct_check.texts[0])
        assert env_info["home"] == host_home and host_home != "", env_info
        client.close_session("verify-direct-host")
        print(f"[PASS] 非隔离直控宿主环境校验通过 (HOME={env_info['home']})")

        # 2. Run 3-turn persistent loop on the real macOS desktop.
        def decide(
            turn_index: int,
            prompt: str,
            last_results: list[ToolCallResult] | None,
        ) -> DriverDecision:
            if turn_index == 0:
                code = (
                    "saved_size = pyautogui.size()\n"
                    "phys_pos_before = desktop.physical_position()\n"
                    "wins_before = desktop.list_windows()\n"
                    "was_calc_open = any(w['owner'] in ('Calculator', '计算器') for w in wins_before)\n"
                    "log({'turn': 1, 'screen_size': list(saved_size), 'active_app': desktop.active_app(), "
                    "'window_count': len(wins_before), 'was_calc_open': was_calc_open, "
                    "'phys_pos_before': list(phys_pos_before), "
                    "'permissions': desktop.check_permissions()})\n"
                    "display(pyautogui.screenshot())\n"
                )
                return DriverDecision(
                    tool_calls=[
                        ToolCallRequest(call_id="mac_t1", name="exec_py", arguments={"code": code})
                    ]
                )

            if turn_index == 1:
                code = (
                    "# Reuse saved_size and was_calc_open preserved from Turn 1\n"
                    "desktop.open_app('Calculator')\n"
                    "calc_win = None\n"
                    "for _ in range(25):\n"
                    "    for w in desktop.list_windows():\n"
                    "        if w['owner'] in ('Calculator', '计算器') and w['bounds']['width'] >= 120:\n"
                    "            calc_win = w\n"
                    "            break\n"
                    "    if calc_win:\n"
                    "        break\n"
                    "    time.sleep(0.15)\n"
                    "perms = desktop.check_permissions()\n"
                    "moved_to_calc = False\n"
                    "target_xy = None\n"
                    "if calc_win and perms.get('accessibility'):\n"
                    "    b = calc_win['bounds']\n"
                    "    target_xy = [b['x'] + b['width'] // 2, b['y'] + b['height'] // 2]\n"
                    "    pyautogui.moveTo(target_xy[0], target_xy[1], duration=0.1)\n"
                    "    moved_to_calc = True\n"
                    "phys_pos_after = desktop.physical_position()\n"
                    "virt_pos_after = desktop.position()\n"
                    "log({'turn': 2, 'reused_screen_size': list(saved_size), 'was_calc_open': was_calc_open, "
                    "'calc_window_found': calc_win is not None, "
                    "'calc_bounds': calc_win['bounds'] if calc_win else None, "
                    "'moved_to_calc': moved_to_calc, "
                    "'use_physical_mouse': desktop.USE_PHYSICAL_MOUSE, "
                    "'target_xy': target_xy, 'virt_pos_after': list(virt_pos_after), "
                    "'phys_pos_before': list(phys_pos_before), 'phys_pos_after': list(phys_pos_after)})\n"
                    "display(pyautogui.screenshot())\n"
                )
                return DriverDecision(
                    tool_calls=[
                        ToolCallRequest(call_id="mac_t2", name="exec_py", arguments={"code": code})
                    ]
                )

            if turn_index == 2:
                code = (
                    "closed_calc = False\n"
                    "if not was_calc_open:\n"
                    "    desktop.quit_app('Calculator')\n"
                    "    time.sleep(0.4)\n"
                    "    closed_calc = True\n"
                    "log({'turn': 3, 'reused_screen_size': list(saved_size), 'closed_calc': closed_calc})\n"
                    "display(pyautogui.screenshot())\n"
                )
                return DriverDecision(
                    tool_calls=[
                        ToolCallRequest(call_id="mac_t3", name="exec_py", arguments={"code": code})
                    ]
                )

            return DriverDecision(
                final_text="本机 macOS 真实桌面 3 轮工具调用循环验证完成。"
            )

        result = run_computer_use_loop(
            prompt="验证本机 macOS 真实桌面截屏、跨轮状态保持与应用窗口操控",
            driver=ScriptedCallableDriver(decide),
            client=client,
            session_id="verify-macos-desktop",
            max_turns=6,
            artifact_dir=ARTIFACT_ROOT,
            close_on_exit=True,
        )

        assert result.completed, "Desktop loop did not complete."
        assert len(result.turns) == 3, f"Expected 3 turns, got {len(result.turns)}"
        assert len(result.screenshots) == 3, f"Expected 3 screenshots, got {len(result.screenshots)}"

        t1 = json.loads(result.turns[0].result.texts[0])
        t2 = json.loads(result.turns[1].result.texts[0])
        t3 = json.loads(result.turns[2].result.texts[0])

        assert t1["screen_size"] == [logical_w, logical_h], t1
        assert t2["reused_screen_size"] == [logical_w, logical_h], t2
        assert t2["calc_window_found"] is True, f"Calculator window not found on desktop: {t2}"
        assert t2["use_physical_mouse"] is False, f"Expected USE_PHYSICAL_MOUSE=False by default: {t2}"
        if t2.get("target_xy"):
            tx, ty = t2["target_xy"]
            vx, vy = t2["virt_pos_after"]
            assert abs(vx - tx) <= 2 and abs(vy - ty) <= 2, f"Virtual cursor did not reach target: {t2}"
            pbx, pby = t2["phys_pos_before"]
            pax, pay = t2["phys_pos_after"]
            if abs(pbx - tx) > 30 or abs(pby - ty) > 30:
                assert abs(pax - tx) > 10 or abs(pay - ty) > 10, (
                    f"Physical mouse unexpectedly jumped to AI target: {t2}"
                )
        assert t3["reused_screen_size"] == [logical_w, logical_h], t3

        print(f"[PASS] 真实桌面窗口检测通过 (Calculator bounds={t2['calc_bounds']}, 虚拟光标={t2['virt_pos_after']}, 零物理鼠标抢占)")
        for idx, shot in enumerate(result.screenshots, start=1):
            assert shot.detail == "original", shot
            assert shot.width >= logical_w and shot.height >= logical_h, shot
            assert Path(shot.path).is_file() and Path(shot.path).stat().st_size > 1000, shot
            print(
                f"[PASS] 第 {idx} 轮真实桌面截图通过: {shot.path} "
                f"({shot.width}x{shot.height}, detail={shot.detail})"
            )

        assert client.list_sessions() == [], "Expected sessions to be closed after loop exit."
        print("[PASS] 循环退出后会话已清理，本机桌面端到端验证全部通过！")
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5.0)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=3.0)


if __name__ == "__main__":
    main()
