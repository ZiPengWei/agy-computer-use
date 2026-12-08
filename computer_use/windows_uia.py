"""Zero-dependency Windows UI element scanner (optional comtypes UIA + Win32 EnumChildWindows).

Produces the exact same numbered window-local element schema as `macos_ax.ax_scan_window_elements`
so `inspect_ui`, `find_text`, `click_text`, and Set-of-Marks work identically across macOS & Windows.
"""

from __future__ import annotations

import ctypes
import ctypes.wintypes as wintypes
import sys
import time
from collections import deque
from typing import Any

_ZERO_UIA_STRIKES: dict[int, tuple[int, float]] = {}
_ZERO_UIA_TTL_SEC = 120.0

WM_GETTEXT = 0x000D
WM_GETTEXTLENGTH = 0x000E

_WIN_CLASS_ROLE_MAP: dict[str, str] = {
    "button": "Button",
    "edit": "TextField",
    "richedit": "TextArea",
    "richedit20w": "TextArea",
    "richedit50w": "TextArea",
    "static": "Text",
    "combobox": "ComboBox",
    "listbox": "List",
    "syslistview32": "List",
    "systreeview32": "Tree",
    "systabcontrol32": "Tab",
    "toolbarwindow32": "ToolBar",
    "msctls_trackbar32": "Slider",
    "syslink": "Link",
}

_UIA_CONTROL_ROLES: dict[int, str] = {
    50000: "Button",
    50002: "CheckBox",
    50003: "ComboBox",
    50004: "TextField",
    50005: "Link",
    50007: "ListItem",
    50011: "MenuItem",
    50013: "RadioButton",
    50015: "Slider",
    50016: "Stepper",
    50019: "Tab",
    50020: "Text",
    50024: "TreeItem",
    50029: "Cell",
    50031: "Button",
}


def is_zero_uia_window(hwnd: int) -> bool:
    entry = _ZERO_UIA_STRIKES.get(int(hwnd))
    if entry is None:
        return False
    strikes, ts = entry
    if (time.monotonic() - ts) > _ZERO_UIA_TTL_SEC:
        _ZERO_UIA_STRIKES.pop(int(hwnd), None)
        return False
    return strikes >= 2


def clear_zero_uia_cache(hwnd: int | None = None) -> None:
    if hwnd is None:
        _ZERO_UIA_STRIKES.clear()
    else:
        _ZERO_UIA_STRIKES.pop(int(hwnd), None)


def _scan_via_comtypes_uia(
    hwnd: int,
    *,
    bounds: dict[str, int],
    max_elements: int,
    include_static_text: bool,
) -> list[dict[str, Any]] | None:
    """Fast cached BFS using UIAutomationCore.dll when optional `comtypes` is installed."""
    try:
        import comtypes  # type: ignore
        import comtypes.client  # type: ignore
    except Exception:
        return None

    wx, wy = int(bounds["x"]), int(bounds["y"])
    ww, wh = max(1, int(bounds["width"])), max(1, int(bounds["height"]))
    win_area = float(ww * wh)

    try:
        comtypes.CoInitialize()
        mod = comtypes.client.GetModule("UIAutomationCore.dll")
        uia = comtypes.client.CreateObject(
            "{ff48dba4-60ef-4201-aa87-54103eef594e}",
            interface=mod.IUIAutomation,
        )
        root = uia.ElementFromHandle(hwnd)
        if not root:
            return []
        walker = uia.ControlViewWalker
        cache_req = uia.CreateCacheRequest()
        for pid in (30001, 30003, 30005, 30013, 30022, 30045):
            cache_req.AddProperty(pid)
        cache_req.TreeScope = 1

        results: list[dict[str, Any]] = []
        seen: set[tuple[str, str, int, int]] = set()
        queue: deque[tuple[Any, int]] = deque([(root, 0)])
        visited = 0
        deadline = time.monotonic() + 0.65

        while queue and visited < 1200 and time.monotonic() < deadline:
            el, depth = queue.popleft()
            visited += 1
            if depth > 14:
                continue
            try:
                ctype = int(el.CurrentControlType if depth == 0 else el.CachedControlType)
            except Exception:
                continue
            if ctype in (50014, 50022, 50038):  # ScrollBar, ToolTip, Separator
                continue

            if depth > 0:
                try:
                    br = el.CachedBoundingRectangle
                    gx, gy = int(br.left), int(br.top)
                    gw, gh = int(br.right - br.left), int(br.bottom - br.top)
                except Exception:
                    gx = gy = gw = gh = 0

                if gw >= 6 and gh >= 6:
                    if gx + gw < wx - 6 or gx > wx + ww + 6 or gy + gh < wy - 6 or gy > wy + wh + 6:
                        continue
                    role = _UIA_CONTROL_ROLES.get(ctype)
                    if role and (include_static_text or role != "Text"):
                        if (gw * gh) / win_area < 0.85 or role == "TextField":
                            name = str(el.GetCachedPropertyValue(30005) or "").strip()
                            help_t = str(el.GetCachedPropertyValue(30013) or "").strip()
                            raw_val = el.GetCachedPropertyValue(30045)
                            val = str(raw_val).strip()[:100] if isinstance(raw_val, str) else ""
                            label = name or help_t or (val if role == "Text" else "")
                            if label or val or (role != "Text" and gw <= 120 and gh <= 80):
                                lx = max(0, min(ww - 1, gx - wx))
                                ly = max(0, min(wh - 1, gy - wy))
                                lw = max(1, min(ww - lx, gw))
                                lh = max(1, min(wh - ly, gh))
                                key = (role, label, lx // 10, ly // 10)
                                if key not in seen:
                                    seen.add(key)
                                    results.append(
                                        {
                                            "role": role,
                                            "raw_role": f"UIA_{ctype}",
                                            "label": label,
                                            "value": val,
                                            "bounds": {"x": lx, "y": ly, "width": lw, "height": lh},
                                            "center": {"x": lx + lw // 2, "y": ly + lh // 2},
                                            "screen_bounds": {"x": gx, "y": gy, "width": gw, "height": gh},
                                            "screen_center": {"x": gx + gw // 2, "y": gy + gh // 2},
                                        }
                                    )
            try:
                child = walker.GetFirstChildElementBuildCache(el, cache_req)
                while child:
                    queue.append((child, depth + 1))
                    child = walker.GetNextSiblingElementBuildCache(child, cache_req)
            except Exception:
                pass

        return results[:max_elements]
    except Exception:
        return None


def _scan_via_enum_children(
    hwnd: int,
    *,
    bounds: dict[str, int],
    max_elements: int,
    include_static_text: bool,
) -> list[dict[str, Any]]:
    """Pure ctypes Win32 EnumChildWindows scanner (<5ms, zero extra dependencies)."""
    user32 = ctypes.windll.user32  # type: ignore[attr-defined]
    wx, wy = int(bounds["x"]), int(bounds["y"])
    ww, wh = max(1, int(bounds["width"])), max(1, int(bounds["height"]))
    results: list[dict[str, Any]] = []
    seen: set[tuple[str, str, int, int]] = set()
    enum_proc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    def _cb(child: int, _lp: int) -> bool:
        if len(results) >= max_elements * 2:
            return False
        if not user32.IsWindowVisible(child):
            return True
        rect = wintypes.RECT()
        user32.GetWindowRect(child, ctypes.byref(rect))
        gw = int(rect.right - rect.left)
        gh = int(rect.bottom - rect.top)
        if gw < 6 or gh < 6:
            return True
        gx, gy = int(rect.left), int(rect.top)
        if gx + gw < wx - 4 or gx > wx + ww + 4 or gy + gh < wy - 4 or gy > wy + wh + 4:
            return True

        cls_buf = ctypes.create_unicode_buffer(128)
        user32.GetClassNameW(child, cls_buf, 128)
        cls_raw = cls_buf.value
        role = _WIN_CLASS_ROLE_MAP.get(cls_raw.lower(), "Control")
        if role == "Text" and not include_static_text:
            return True

        tlen = int(user32.SendMessageW(child, WM_GETTEXTLENGTH, 0, 0) or 0)
        text = ""
        if 0 < tlen < 4096:
            tbuf = ctypes.create_unicode_buffer(tlen + 1)
            user32.SendMessageW(child, WM_GETTEXT, tlen + 1, ctypes.byref(tbuf))
            text = tbuf.value.strip()
        if not text:
            wlen = int(user32.GetWindowTextLengthW(child) or 0)
            if 0 < wlen < 4096:
                wbuf = ctypes.create_unicode_buffer(wlen + 1)
                user32.GetWindowTextW(child, wbuf, wlen + 1)
                text = wbuf.value.strip()

        label = text[:100]
        if not label and role == "Control":
            return True

        lx = max(0, min(ww - 1, gx - wx))
        ly = max(0, min(wh - 1, gy - wy))
        lw = max(1, min(ww - lx, gw))
        lh = max(1, min(wh - ly, gh))
        key = (role, label, lx // 10, ly // 10)
        if key not in seen:
            seen.add(key)
            results.append(
                {
                    "role": role,
                    "raw_role": cls_raw,
                    "label": label,
                    "value": label if role in ("TextField", "TextArea") else "",
                    "bounds": {"x": lx, "y": ly, "width": lw, "height": lh},
                    "center": {"x": lx + lw // 2, "y": ly + lh // 2},
                    "screen_bounds": {"x": gx, "y": gy, "width": gw, "height": gh},
                    "screen_center": {"x": gx + gw // 2, "y": gy + gh // 2},
                }
            )
        return True

    user32.EnumChildWindows(hwnd, enum_proc(_cb), 0)
    return results


def win_scan_window_elements(
    hwnd: int,
    *,
    bounds: dict[str, int],
    max_elements: int = 120,
    include_static_text: bool = True,
) -> list[dict[str, Any]]:
    """Scan a Windows HWND into numbered window-local UI elements (0 screenshots!)."""
    if sys.platform != "win32" or hwnd <= 0:
        return []

    elems = _scan_via_comtypes_uia(
        hwnd, bounds=bounds, max_elements=max_elements, include_static_text=include_static_text
    )
    if elems is None or len(elems) == 0:
        child_elems = _scan_via_enum_children(
            hwnd, bounds=bounds, max_elements=max_elements, include_static_text=include_static_text
        )
        if child_elems:
            elems = child_elems
        elif elems is None:
            elems = []

    if len(elems) == 0:
        prev = _ZERO_UIA_STRIKES.get(int(hwnd), (0, 0.0))[0]
        _ZERO_UIA_STRIKES[int(hwnd)] = (prev + 1, time.monotonic())
    else:
        _ZERO_UIA_STRIKES.pop(int(hwnd), None)

    elems.sort(key=lambda e: (e["bounds"]["y"] // 14, e["bounds"]["x"]))
    trimmed = elems[: max(1, int(max_elements))]
    for idx, item in enumerate(trimmed, start=1):
        item["id"] = idx
    return trimmed
