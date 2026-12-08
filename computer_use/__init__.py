"""Cross-platform desktop computer-use runtime and tool-calling loop."""

from __future__ import annotations

import importlib
from typing import Any

_EXPORT_MAP: dict[str, tuple[str, str]] = {
    "FailSafeException": (".platform_desktop", "FailSafeException"),
    "PyAutoGUICompat": (".platform_desktop", "PyAutoGUICompat"),
    "check_platform_permissions": (".platform_desktop", "check_platform_permissions"),
    "create_desktop": (".platform_desktop", "create_desktop"),
    "create_pyautogui_compat": (".platform_desktop", "create_pyautogui_compat"),
    "current_platform_name": (".platform_desktop", "current_platform_name"),
    "MacOSDesktop": (".macos_desktop", "MacOSDesktop"),
    "check_permissions": (".macos_desktop", "check_permissions"),
    "WindowsDesktop": (".windows_desktop", "WindowsDesktop"),
    "AppTarget": (".app_target", "AppTarget"),
    "HudClient": (".hud", "HudClient"),
    "stop_hud_daemon": (".hud", "stop_hud_daemon"),
    "ocr_image": (".ocr_engine", "ocr_image"),
    "find_text_in_image": (".ocr_engine", "find_text_in_image"),
    "compute_frame_diff": (".vision_tools", "compute_frame_diff"),
    "draw_set_of_marks": (".vision_tools", "draw_set_of_marks"),
    "find_icon_template": (".vision_tools", "find_icon_template"),
    "format_elements_table": (".vision_tools", "format_elements_table"),
    "DesktopService": (".desktop_service", "DesktopService"),
    "DesktopSession": (".desktop_service", "DesktopSession"),
    "DesktopSessionManager": (".desktop_service", "DesktopSessionManager"),
    "ensure_daemon_running": (".desktop_service", "ensure_daemon_running"),
    "stop_daemon": (".desktop_service", "stop_daemon"),
    "ComputerUseDriver": (".loop", "ComputerUseDriver"),
    "DESKTOP_SYSTEM_INSTRUCTIONS": (".loop", "DESKTOP_SYSTEM_INSTRUCTIONS"),
    "DesktopClient": (".loop", "DesktopClient"),
    "DesktopTurnOutput": (".loop", "DesktopTurnOutput"),
    "DriverDecision": (".loop", "DriverDecision"),
    "EXEC_PY_TOOL_DECLARATION": (".loop", "EXEC_PY_TOOL_DECLARATION"),
    "RunResult": (".loop", "RunResult"),
    "SAFETY_SYSTEM_INSTRUCTIONS": (".loop", "SAFETY_SYSTEM_INSTRUCTIONS"),
    "SandboxClient": (".loop", "SandboxClient"),
    "SandboxTurnOutput": (".loop", "SandboxTurnOutput"),
    "SavedScreenshot": (".loop", "SavedScreenshot"),
    "ScriptedCallableDriver": (".loop", "ScriptedCallableDriver"),
    "ToolCallRequest": (".loop", "ToolCallRequest"),
    "ToolCallResult": (".loop", "ToolCallResult"),
    "ToolCallTurn": (".loop", "ToolCallTurn"),
    "run_computer_use_loop": (".loop", "run_computer_use_loop"),
}

__all__ = sorted(_EXPORT_MAP.keys())


def __getattr__(name: str) -> Any:
    target = _EXPORT_MAP.get(name)
    if target is None:
        raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
    module_name, attr_name = target
    mod = importlib.import_module(module_name, __name__)
    value = getattr(mod, attr_name)
    globals()[name] = value
    return value
