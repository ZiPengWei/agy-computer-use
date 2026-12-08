"""Cross-platform desktop controller factory (macOS + Windows)."""

from __future__ import annotations

import platform
import sys
from typing import Any

from .macos_desktop import FailSafeException, PyAutoGUICompat


def current_platform_name() -> str:
    if sys.platform == "darwin":
        return "macos"
    if sys.platform == "win32":
        return "windows"
    return platform.system().lower() or sys.platform


def check_platform_permissions(*, prompt: bool = False) -> dict[str, bool]:
    if sys.platform == "darwin":
        from .macos_desktop import check_permissions

        return check_permissions(prompt=prompt)
    if sys.platform == "win32":
        from .windows_desktop import check_windows_permissions

        return check_windows_permissions(prompt=prompt)
    return {"screen_recording": True, "accessibility": True}


def create_desktop(
    *,
    failsafe: bool = True,
    pause: float = 0.05,
    show_hud: bool = True,
    smooth_move: bool = True,
    use_physical_mouse: bool = False,
) -> Any:
    """Instantiate the native desktop controller for the current OS."""
    if sys.platform == "darwin":
        from .macos_desktop import MacOSDesktop

        return MacOSDesktop(
            failsafe=failsafe,
            pause=pause,
            show_hud=show_hud,
            smooth_move=smooth_move,
            use_physical_mouse=use_physical_mouse,
        )
    if sys.platform == "win32":
        from .windows_desktop import WindowsDesktop

        return WindowsDesktop(
            failsafe=failsafe,
            pause=pause,
            show_hud=show_hud,
            smooth_move=smooth_move,
            use_physical_mouse=use_physical_mouse,
        )
    raise RuntimeError(
        f"Unsupported OS platform {sys.platform!r}: native controller supports macOS and Windows."
    )


def create_pyautogui_compat(desktop: Any) -> PyAutoGUICompat:
    return PyAutoGUICompat(desktop)


__all__ = [
    "FailSafeException",
    "PyAutoGUICompat",
    "check_platform_permissions",
    "create_desktop",
    "create_pyautogui_compat",
    "current_platform_name",
]
