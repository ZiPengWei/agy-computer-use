"""macOS background window resolution, Accessibility (AXUIElement) actions,
and targeted per-PID CGEvent dispatch.

Enables zero-cursor-hijack, zero-focus-theft control of one or multiple
applications even when their windows are behind other foreground windows.
"""

from __future__ import annotations

import ctypes
import ctypes.util
import time
from typing import Any

import AppKit
import Quartz

IGNORED_WINDOW_OWNERS = frozenset(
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

_EDITABLE_ROLES = frozenset(
    {"AXTextField", "AXTextArea", "AXSearchField", "AXComboBox"}
)
_ACTIONABLE_ROLES = frozenset(
    {
        "AXButton",
        "AXLink",
        "AXMenuItem",
        "AXCheckBox",
        "AXRadioButton",
        "AXPopUpButton",
        "AXTab",
        "AXCell",
        "AXRow",
        "AXIncrementor",
        "AXDisclosureTriangle",
        "AXMenuButton",
    }
)

_ROLE_SHORT_MAP: dict[str, str] = {
    "AXButton": "Button",
    "AXTextField": "TextField",
    "AXTextArea": "TextArea",
    "AXSearchField": "SearchField",
    "AXCheckBox": "CheckBox",
    "AXRadioButton": "RadioButton",
    "AXPopUpButton": "PopUpButton",
    "AXComboBox": "ComboBox",
    "AXMenuItem": "MenuItem",
    "AXMenuButton": "MenuButton",
    "AXTab": "Tab",
    "AXLink": "Link",
    "AXCell": "Cell",
    "AXRow": "Row",
    "AXIncrementor": "Stepper",
    "AXSlider": "Slider",
    "AXDisclosureTriangle": "Disclosure",
    "AXStaticText": "Text",
}

_SKIP_SCAN_ROLES = frozenset(
    {"AXScrollBar", "AXSplitter", "AXValueIndicator", "AXMatte"}
)

_ZERO_AX_STRIKES: dict[int, tuple[int, float]] = {}
_ZERO_AX_TTL_SEC = 120.0

_UTF8_ENCODING = 0x08000100
_AX_VALUE_CGPOINT = 1
_AX_VALUE_CGSIZE = 2


class _CGPoint(ctypes.Structure):
    _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]


class _CGSize(ctypes.Structure):
    _fields_ = [("width", ctypes.c_double), ("height", ctypes.c_double)]


class _AXBridge:
    """Thin ctypes wrapper around CoreFoundation & ApplicationServices AX APIs."""

    def __init__(self) -> None:
        cf_path = ctypes.util.find_library("CoreFoundation")
        ax_path = ctypes.util.find_library("ApplicationServices")
        self.cf = ctypes.cdll.LoadLibrary(cf_path)
        self.ax = ctypes.cdll.LoadLibrary(ax_path)

        self.cf.CFStringCreateWithCString.argtypes = [
            ctypes.c_void_p,
            ctypes.c_char_p,
            ctypes.c_uint32,
        ]
        self.cf.CFStringCreateWithCString.restype = ctypes.c_void_p

        self.cf.CFStringGetCString.argtypes = [
            ctypes.c_void_p,
            ctypes.c_char_p,
            ctypes.c_long,
            ctypes.c_uint32,
        ]
        self.cf.CFStringGetCString.restype = ctypes.c_bool

        self.cf.CFArrayGetCount.argtypes = [ctypes.c_void_p]
        self.cf.CFArrayGetCount.restype = ctypes.c_long

        self.cf.CFArrayGetValueAtIndex.argtypes = [ctypes.c_void_p, ctypes.c_long]
        self.cf.CFArrayGetValueAtIndex.restype = ctypes.c_void_p

        self.cf.CFRelease.argtypes = [ctypes.c_void_p]
        self.cf.CFRelease.restype = None

        self.cf.CFRetain.argtypes = [ctypes.c_void_p]
        self.cf.CFRetain.restype = ctypes.c_void_p

        self.cf.CFGetTypeID.argtypes = [ctypes.c_void_p]
        self.cf.CFGetTypeID.restype = ctypes.c_ulong
        self.cf.CFStringGetTypeID.argtypes = []
        self.cf.CFStringGetTypeID.restype = ctypes.c_ulong
        self._cf_string_type_id = int(self.cf.CFStringGetTypeID())

        self.kCFBooleanTrue = ctypes.c_void_p.in_dll(self.cf, "kCFBooleanTrue").value

        self.ax.AXUIElementCreateApplication.argtypes = [ctypes.c_int]
        self.ax.AXUIElementCreateApplication.restype = ctypes.c_void_p

        self.ax.AXUIElementCopyAttributeValue.argtypes = [
            ctypes.c_void_p,
            ctypes.c_void_p,
            ctypes.POINTER(ctypes.c_void_p),
        ]
        self.ax.AXUIElementCopyAttributeValue.restype = ctypes.c_int32

        self.ax.AXUIElementSetAttributeValue.argtypes = [
            ctypes.c_void_p,
            ctypes.c_void_p,
            ctypes.c_void_p,
        ]
        self.ax.AXUIElementSetAttributeValue.restype = ctypes.c_int32

        self.ax.AXUIElementPerformAction.argtypes = [
            ctypes.c_void_p,
            ctypes.c_void_p,
        ]
        self.ax.AXUIElementPerformAction.restype = ctypes.c_int32

        self.ax.AXValueGetValue.argtypes = [
            ctypes.c_void_p,
            ctypes.c_int,
            ctypes.c_void_p,
        ]
        self.ax.AXValueGetValue.restype = ctypes.c_bool

        self.has_get_window = hasattr(self.ax, "_AXUIElementGetWindow")
        if self.has_get_window:
            self.ax._AXUIElementGetWindow.argtypes = [
                ctypes.c_void_p,
                ctypes.POINTER(ctypes.c_uint32),
            ]
            self.ax._AXUIElementGetWindow.restype = ctypes.c_int32

    def make_cfstr(self, text: str) -> int:
        return int(
            self.cf.CFStringCreateWithCString(
                None, text.encode("utf-8"), _UTF8_ENCODING
            )
            or 0
        )

    def release(self, ref: int | None) -> None:
        if ref:
            self.cf.CFRelease(ref)

    def retain(self, ref: int | None) -> int:
        if not ref:
            return 0
        return int(self.cf.CFRetain(ref) or 0)

    def copy_attr(self, elem: int, attr_name: str) -> int:
        key = self.make_cfstr(attr_name)
        if not key:
            return 0
        try:
            out = ctypes.c_void_p()
            rc = self.ax.AXUIElementCopyAttributeValue(elem, key, ctypes.byref(out))
            if rc == 0 and out.value:
                return int(out.value)
            return 0
        finally:
            self.release(key)

    def set_attr(self, elem: int, attr_name: str, cf_value: int) -> int:
        key = self.make_cfstr(attr_name)
        if not key:
            return -1
        try:
            return int(self.ax.AXUIElementSetAttributeValue(elem, key, cf_value))
        finally:
            self.release(key)

    def perform_action(self, elem: int, action_name: str) -> int:
        act = self.make_cfstr(action_name)
        if not act:
            return -1
        try:
            return int(self.ax.AXUIElementPerformAction(elem, act))
        finally:
            self.release(act)

    def read_cfstr(self, ref: int) -> str:
        if not ref:
            return ""
        if int(self.cf.CFGetTypeID(ref)) != self._cf_string_type_id:
            return ""
        buf = ctypes.create_string_buffer(2048)
        if self.cf.CFStringGetCString(ref, buf, len(buf), _UTF8_ENCODING):
            return buf.value.decode("utf-8", errors="replace")
        return ""

    def attr_str(self, elem: int, attr_name: str) -> str:
        ref = self.copy_attr(elem, attr_name)
        if not ref:
            return ""
        try:
            return self.read_cfstr(ref)
        finally:
            self.release(ref)

    def attr_rect(self, elem: int) -> tuple[float, float, float, float] | None:
        pos_ref = self.copy_attr(elem, "AXPosition")
        size_ref = self.copy_attr(elem, "AXSize")
        try:
            if not pos_ref or not size_ref:
                return None
            pt = _CGPoint()
            sz = _CGSize()
            ok1 = self.ax.AXValueGetValue(pos_ref, _AX_VALUE_CGPOINT, ctypes.byref(pt))
            ok2 = self.ax.AXValueGetValue(size_ref, _AX_VALUE_CGSIZE, ctypes.byref(sz))
            if ok1 and ok2:
                return (float(pt.x), float(pt.y), float(sz.width), float(sz.height))
            return None
        finally:
            self.release(pos_ref)
            self.release(size_ref)

    def window_id_of(self, ax_win: int) -> int:
        if not self.has_get_window or not ax_win:
            return 0
        wid = ctypes.c_uint32(0)
        rc = self.ax._AXUIElementGetWindow(ax_win, ctypes.byref(wid))
        return int(wid.value) if rc == 0 else 0


_BRIDGE: _AXBridge | None = None


def _get_bridge() -> _AXBridge:
    global _BRIDGE
    if _BRIDGE is None:
        _BRIDGE = _AXBridge()
    return _BRIDGE


def _rect_intersection_area(a: dict[str, int], b: dict[str, int]) -> float:
    x1 = max(a["x"], b["x"])
    y1 = max(a["y"], b["y"])
    x2 = min(a["x"] + a["width"], b["x"] + b["width"])
    y2 = min(a["y"] + a["height"], b["y"] + b["height"])
    if x2 <= x1 or y2 <= y1:
        return 0.0
    return float((x2 - x1) * (y2 - y1))


def annotate_windows_z_order(
    windows: list[dict[str, Any]],
    *,
    ignore_pids: set[int] | None = None,
) -> list[dict[str, Any]]:
    """Annotate normal-layer windows with front-to-back `z_index` and `occluded`."""
    ignored_pids = ignore_pids or set()
    front_boxes: list[dict[str, int]] = []
    z_counter = 0

    for w in windows:
        layer = int(w.get("layer", 0))
        owner = str(w.get("owner", "") or "")
        pid = int(w.get("pid", 0))
        b = w.get("bounds") or {}
        bw = int(b.get("width", 0))
        bh = int(b.get("height", 0))

        if layer != 0 or owner in IGNORED_WINDOW_OWNERS or pid in ignored_pids:
            w["z_index"] = -1
            w["occluded"] = False
            continue

        w["z_index"] = z_counter
        z_counter += 1

        area = float(max(1, bw * bh))
        occluded = False
        for fb in front_boxes:
            if _rect_intersection_area(b, fb) / area > 0.05:
                occluded = True
                break
        w["occluded"] = occluded
        if bw >= 50 and bh >= 40:
            front_boxes.append(b)

    return windows


def _pid_app_aliases(pid: int) -> set[str]:
    """Query LaunchServices directly by PID (never stale even without an AppKit runloop)."""
    aliases: set[str] = set()
    if pid <= 0:
        return aliases
    try:
        app = AppKit.NSRunningApplication.runningApplicationWithProcessIdentifier_(int(pid))
        if app is None:
            return aliases
        loc = str(app.localizedName() or "").strip().lower()
        bid = str(app.bundleIdentifier() or "").strip().lower()
        burl = app.bundleURL()
        if loc:
            aliases.add(loc)
        if bid:
            aliases.add(bid)
            tail = bid.rsplit(".", 1)[-1]
            if tail:
                aliases.add(tail)
        if burl is not None:
            bname = str(burl.lastPathComponent() or "").strip().lower()
            if bname.endswith(".app"):
                bname = bname[:-4]
            if bname:
                aliases.add(bname)
    except Exception:
        pass
    return aliases


def resolve_macos_app_window(
    query: str | int,
    windows: list[dict[str, Any]],
    *,
    ignore_pids: set[int] | None = None,
) -> dict[str, Any] | None:
    """Resolve an app name, title substring, or numeric window_id to a live window dict."""
    ignored_pids = ignore_pids or set()

    # 1. Exact numeric window_id match
    wid_query: int | None = None
    if isinstance(query, int):
        wid_query = query
    elif isinstance(query, str) and query.strip().isdigit():
        wid_query = int(query.strip())

    if wid_query is not None:
        for w in windows:
            if int(w.get("window_id", 0)) == wid_query:
                return w
        return None

    q = str(query or "").strip().lower()
    if not q:
        return None

    pid_alias_cache: dict[int, set[str]] = {}
    best: dict[str, Any] | None = None
    best_score = -1.0

    for idx, w in enumerate(windows):
        if int(w.get("layer", 0)) != 0:
            continue
        pid = int(w.get("pid", 0))
        if pid in ignored_pids:
            continue
        owner = str(w.get("owner", "") or "")
        if owner in IGNORED_WINDOW_OWNERS:
            continue
        title = str(w.get("title", "") or "")
        b = w.get("bounds") or {}
        bw = int(b.get("width", 0))
        bh = int(b.get("height", 0))
        if bw < 80 or bh < 50:
            continue

        owner_l = owner.lower()
        title_l = title.lower()
        if pid not in pid_alias_cache:
            pid_alias_cache[pid] = _pid_app_aliases(pid)
        aliases = pid_alias_cache[pid] | {owner_l}

        exact_owner = q in aliases
        partial_owner = any(a and (q in a or a in q) for a in aliases)
        partial_title = q in title_l

        if not (exact_owner or partial_owner or partial_title):
            continue

        # Prefer exact owner/bundle match > partial > title match, then larger/higher Z-order window.
        priority = 3.0 if exact_owner else (2.0 if partial_owner else 1.0)
        area_bonus = min(1.0, (bw * bh) / 1_500_000.0)
        z_bonus = max(0.0, 0.25 - idx * 0.005)
        score = priority + area_bonus + z_bonus
        if score > best_score:
            best_score = score
            best = w

    return best


def _find_ax_window(
    bridge: _AXBridge,
    ax_app: int,
    window_id: int,
    bounds: dict[str, int] | None = None,
) -> int:
    """Return a retained AXWindow element matching window_id (or bounds), or 0."""
    wins_ref = bridge.copy_attr(ax_app, "AXWindows")
    if not wins_ref:
        return 0
    try:
        count = bridge.cf.CFArrayGetCount(wins_ref)
        fallback_elem = 0
        fallback_dist = float("inf")
        for i in range(count):
            el = int(bridge.cf.CFArrayGetValueAtIndex(wins_ref, i) or 0)
            if not el:
                continue
            if window_id > 0 and bridge.window_id_of(el) == window_id:
                return bridge.retain(el)
            if bounds is not None:
                rect = bridge.attr_rect(el)
                if rect is not None:
                    rx, ry, rw, rh = rect
                    dist = (
                        abs(rx - bounds["x"])
                        + abs(ry - bounds["y"])
                        + abs(rw - bounds["width"])
                        + abs(rh - bounds["height"])
                    )
                    if dist < fallback_dist:
                        fallback_dist = dist
                        fallback_elem = el
        if fallback_elem and fallback_dist < 40.0:
            return bridge.retain(fallback_elem)
        if count > 0:
            first = int(bridge.cf.CFArrayGetValueAtIndex(wins_ref, 0) or 0)
            return bridge.retain(first) if first else 0
        return 0
    finally:
        bridge.release(wins_ref)


def _walk_hit_chain(
    bridge: _AXBridge,
    root_win: int,
    gx: float,
    gy: float,
    *,
    max_depth: int = 14,
    max_nodes: int = 600,
) -> list[int]:
    """Find deepest retained AXUIElement chain from root_win containing (gx, gy)."""
    best_chain: list[int] = []
    best_area = float("inf")
    best_depth = -1
    visited = 0

    def _visit(elem: int, chain: list[int], depth: int) -> None:
        nonlocal best_chain, best_area, best_depth, visited
        if visited >= max_nodes or depth > max_depth or not elem:
            return
        visited += 1

        rect = bridge.attr_rect(elem)
        contains = False
        area = float("inf")
        if rect is not None:
            rx, ry, rw, rh = rect
            if rw > 0.0 and rh > 0.0:
                if (rx - 4.0) <= gx <= (rx + rw + 4.0) and (ry - 4.0) <= gy <= (ry + rh + 4.0):
                    contains = True
                    area = rw * rh
                elif depth > 0:
                    # Prune branches whose positive bounds do not contain (gx, gy).
                    return

        cur_chain = chain + [elem]
        if contains and (area < best_area - 1.0 or (abs(area - best_area) <= 1.0 and depth > best_depth)):
            for old in best_chain:
                bridge.release(old)
            best_chain = [bridge.retain(e) for e in cur_chain]
            best_area = area
            best_depth = depth

        children_ref = bridge.copy_attr(elem, "AXChildren")
        if not children_ref:
            return
        try:
            cnt = bridge.cf.CFArrayGetCount(children_ref)
            for i in range(cnt):
                if visited >= max_nodes:
                    break
                child = int(bridge.cf.CFArrayGetValueAtIndex(children_ref, i) or 0)
                if child:
                    _visit(child, cur_chain, depth + 1)
        finally:
            bridge.release(children_ref)

    _visit(root_win, [], 0)
    return best_chain


def ax_click_in_window(
    pid: int,
    window_id: int,
    gx: float,
    gy: float,
    *,
    button: str = "left",
    clicks: int = 1,
    bounds: dict[str, int] | None = None,
) -> bool:
    """Click/focus an element inside a background app window via AXUIElement without moving physical cursor."""
    if pid <= 0:
        return False
    try:
        bridge = _get_bridge()
    except Exception:
        return False

    ax_app = int(bridge.ax.AXUIElementCreateApplication(int(pid)) or 0)
    if not ax_app:
        return False

    ax_win = 0
    hit_chain: list[int] = []
    try:
        ax_win = _find_ax_window(bridge, ax_app, window_id, bounds=bounds)
        if not ax_win:
            return False

        hit_chain = _walk_hit_chain(bridge, ax_win, gx, gy)
        if not hit_chain:
            return False

        # Candidate list from deepest hit upward (up to 4 ancestors inside window).
        candidates = list(reversed(hit_chain[-5:]))

        # Focus editable controls inside the background window (does not activate app).
        focused_editable = False
        for el in candidates[:3]:
            role = bridge.attr_str(el, "AXRole")
            if role in _EDITABLE_ROLES:
                if bridge.set_attr(el, "AXFocused", bridge.kCFBooleanTrue) == 0:
                    focused_editable = True
                break

        btn = button.lower()
        if btn == "right":
            for el in candidates:
                if bridge.perform_action(el, "AXShowMenu") == 0:
                    return True
            return False

        if btn == "middle":
            return False

        # Prioritize explicit actionable roles first, then deepest hit element.
        ordered_targets: list[int] = []
        for el in candidates:
            if bridge.attr_str(el, "AXRole") in _ACTIONABLE_ROLES:
                ordered_targets.append(el)
        for el in candidates:
            if el not in ordered_targets:
                ordered_targets.append(el)

        for el in ordered_targets:
            ok_any = False
            for i in range(max(1, clicks)):
                rc = bridge.perform_action(el, "AXPress")
                if rc != 0:
                    rc = bridge.perform_action(el, "AXConfirm")
                if rc != 0:
                    rc = bridge.perform_action(el, "AXPick")
                if rc == 0:
                    ok_any = True
                    if i + 1 < clicks:
                        time.sleep(0.05)
                else:
                    break
            if ok_any:
                return True

        return focused_editable
    except Exception:
        return False
    finally:
        for el in hit_chain:
            bridge.release(el)
        bridge.release(ax_win)
        bridge.release(ax_app)


def _find_editable_element(
    bridge: _AXBridge,
    root: int,
    *,
    max_depth: int = 10,
    max_nodes: int = 300,
) -> int:
    visited = 0

    def _search(elem: int, depth: int) -> int:
        nonlocal visited
        if visited >= max_nodes or depth > max_depth or not elem:
            return 0
        visited += 1
        if bridge.attr_str(elem, "AXRole") in _EDITABLE_ROLES:
            return bridge.retain(elem)
        children_ref = bridge.copy_attr(elem, "AXChildren")
        if not children_ref:
            return 0
        try:
            cnt = bridge.cf.CFArrayGetCount(children_ref)
            for i in range(cnt):
                if visited >= max_nodes:
                    break
                ch = int(bridge.cf.CFArrayGetValueAtIndex(children_ref, i) or 0)
                if ch:
                    found = _search(ch, depth + 1)
                    if found:
                        return found
        finally:
            bridge.release(children_ref)
        return 0

    return _search(root, 0)


def ax_insert_text_in_window(
    pid: int,
    window_id: int,
    text: str,
    *,
    bounds: dict[str, int] | None = None,
) -> bool:
    """Insert Unicode text directly into a background app's focused editable AX element."""
    if pid <= 0:
        return False
    try:
        bridge = _get_bridge()
    except Exception:
        return False

    ax_app = int(bridge.ax.AXUIElementCreateApplication(int(pid)) or 0)
    if not ax_app:
        return False

    ax_win = 0
    target_el = 0
    cf_text = 0
    try:
        focused = bridge.copy_attr(ax_app, "AXFocusedUIElement")
        if focused:
            if bridge.attr_str(focused, "AXRole") in _EDITABLE_ROLES:
                target_el = focused
            else:
                bridge.release(focused)

        if not target_el:
            ax_win = _find_ax_window(bridge, ax_app, window_id, bounds=bounds)
            if ax_win:
                target_el = _find_editable_element(bridge, ax_win)

        if not target_el:
            return False

        cf_text = bridge.make_cfstr(text)
        if not cf_text:
            return False

        # Prefer AXSelectedText (inserts cleanly at caret without erasing existing content).
        if bridge.set_attr(target_el, "AXSelectedText", cf_text) == 0:
            return True

        existing = bridge.attr_str(target_el, "AXValue")
        combined = bridge.make_cfstr(existing + text)
        if combined:
            try:
                if bridge.set_attr(target_el, "AXValue", combined) == 0:
                    return True
            finally:
                bridge.release(combined)
        return False
    except Exception:
        return False
    finally:
        bridge.release(cf_text)
        bridge.release(target_el)
        bridge.release(ax_win)
        bridge.release(ax_app)


def post_mouse_to_pid(
    pid: int,
    window_id: int,
    event_type: int,
    gx: float,
    gy: float,
    cg_button: int,
    click_state: int = 1,
) -> None:
    """Post a CGMouseEvent directly to target PID without moving the user's physical cursor."""
    if pid <= 0:
        return
    ev = Quartz.CGEventCreateMouseEvent(
        None, event_type, (float(gx), float(gy)), cg_button
    )
    if click_state > 0:
        Quartz.CGEventSetIntegerValueField(
            ev, Quartz.kCGMouseEventClickState, int(click_state)
        )
    if window_id > 0:
        if hasattr(Quartz, "kCGMouseEventWindowUnderMousePointer"):
            Quartz.CGEventSetIntegerValueField(
                ev, Quartz.kCGMouseEventWindowUnderMousePointer, int(window_id)
            )
        if hasattr(Quartz, "kCGMouseEventWindowUnderMousePointerThatCanHandleThisEvent"):
            Quartz.CGEventSetIntegerValueField(
                ev,
                Quartz.kCGMouseEventWindowUnderMousePointerThatCanHandleThisEvent,
                int(window_id),
            )
    Quartz.CGEventPostToPid(int(pid), ev)


def post_scroll_to_pid(
    pid: int,
    window_id: int,
    gx: float,
    gy: float,
    clicks: int,
    horizontal: int = 0,
) -> None:
    """Post a scroll wheel event directly to target PID without touching physical cursor."""
    if pid <= 0:
        return
    post_mouse_to_pid(
        pid,
        window_id,
        Quartz.kCGEventMouseMoved,
        gx,
        gy,
        Quartz.kCGMouseButtonLeft,
        click_state=0,
    )
    ev = Quartz.CGEventCreateScrollWheelEvent(
        None,
        Quartz.kCGScrollEventUnitLine,
        2,
        int(clicks),
        int(horizontal),
    )
    Quartz.CGEventPostToPid(int(pid), ev)


def post_key_to_pid(
    pid: int,
    keycode: int,
    key_down: bool,
    *,
    flags: int = 0,
    unicode_char: str | None = None,
) -> None:
    """Post a keyboard or Unicode event directly to target PID without stealing focus."""
    if pid <= 0:
        return
    ev = Quartz.CGEventCreateKeyboardEvent(None, int(keycode), bool(key_down))
    if flags:
        Quartz.CGEventSetFlags(ev, flags)
    if unicode_char is not None:
        utf16_len = len(unicode_char.encode("utf-16-le")) // 2
        Quartz.CGEventKeyboardSetUnicodeString(ev, utf16_len, unicode_char)
    Quartz.CGEventPostToPid(int(pid), ev)


def is_zero_ax_window(window_id: int) -> bool:
    """Return True if a window repeatedly returned 0 interactive AX elements (e.g. GPU canvas)."""
    entry = _ZERO_AX_STRIKES.get(int(window_id))
    if entry is None:
        return False
    strikes, updated_at = entry
    if (time.monotonic() - updated_at) > _ZERO_AX_TTL_SEC:
        _ZERO_AX_STRIKES.pop(int(window_id), None)
        return False
    return strikes >= 2


def clear_zero_ax_cache(window_id: int | None = None) -> None:
    if window_id is None:
        _ZERO_AX_STRIKES.clear()
    else:
        _ZERO_AX_STRIKES.pop(int(window_id), None)


def ax_scan_window_elements(
    pid: int,
    window_id: int,
    *,
    bounds: dict[str, int],
    max_elements: int = 120,
    include_static_text: bool = True,
) -> list[dict[str, Any]]:
    """Scan a macOS app window's AXUIElement tree into numbered window-local UI elements (0 screenshots!)."""
    if pid <= 0:
        return []
    try:
        bridge = _get_bridge()
    except Exception:
        return []

    ax_app = int(bridge.ax.AXUIElementCreateApplication(int(pid)) or 0)
    if not ax_app:
        return []

    wx = int(bounds.get("x", 0))
    wy = int(bounds.get("y", 0))
    ww = max(1, int(bounds.get("width", 1)))
    wh = max(1, int(bounds.get("height", 1)))
    win_area = float(ww * wh)

    ax_win = 0
    collected: list[dict[str, Any]] = []
    seen_keys: set[tuple[str, str, int, int]] = set()
    interactive_count = 0
    visited = 0
    max_nodes = 800
    max_depth = 14

    keep_roles = _ACTIONABLE_ROLES | _EDITABLE_ROLES | {"AXSlider"}

    def _walk(elem: int, depth: int) -> None:
        nonlocal visited, interactive_count
        if visited >= max_nodes or depth > max_depth or not elem:
            return
        visited += 1

        raw_role = bridge.attr_str(elem, "AXRole")
        if raw_role in _SKIP_SCAN_ROLES:
            return

        rect = bridge.attr_rect(elem)
        if depth > 0 and rect is not None:
            rx, ry, rw, rh = rect
            if rw > 0.0 and rh > 0.0:
                if (
                    rx + rw < wx - 6
                    or rx > wx + ww + 6
                    or ry + rh < wy - 6
                    or ry > wy + wh + 6
                ):
                    return

        if depth > 0 and rect is not None:
            rx, ry, rw, rh = rect
            is_inter = raw_role in keep_roles
            is_static = include_static_text and raw_role == "AXStaticText"
            if (is_inter or is_static) and rw >= 6.0 and rh >= 6.0:
                area_ratio = (rw * rh) / win_area
                if area_ratio < 0.85 or raw_role in _EDITABLE_ROLES:
                    title = bridge.attr_str(elem, "AXTitle").strip()
                    desc = bridge.attr_str(elem, "AXDescription").strip()
                    val = bridge.attr_str(elem, "AXValue").strip()[:100]
                    placeholder = bridge.attr_str(elem, "AXPlaceholderValue").strip()
                    help_txt = bridge.attr_str(elem, "AXHelp").strip()

                    label = (
                        title
                        or desc
                        or placeholder
                        or help_txt
                        or (val if is_static else "")
                    )
                    if label or val or (is_inter and rw <= 120.0 and rh <= 80.0):
                        gx = int(round(rx))
                        gy = int(round(ry))
                        gw = int(round(rw))
                        gh = int(round(rh))
                        lx = max(0, min(ww - 1, gx - wx))
                        ly = max(0, min(wh - 1, gy - wy))
                        lw = max(1, min(ww - lx, gw))
                        lh = max(1, min(wh - ly, gh))
                        short_role = _ROLE_SHORT_MAP.get(raw_role, raw_role.removeprefix("AX") or "Control")
                        dedup_key = (short_role, label, lx // 10, ly // 10)
                        if dedup_key not in seen_keys:
                            seen_keys.add(dedup_key)
                            if is_inter:
                                interactive_count += 1
                            collected.append(
                                {
                                    "role": short_role,
                                    "raw_role": raw_role,
                                    "label": label,
                                    "value": val,
                                    "bounds": {"x": lx, "y": ly, "width": lw, "height": lh},
                                    "center": {"x": lx + lw // 2, "y": ly + lh // 2},
                                    "screen_bounds": {"x": gx, "y": gy, "width": gw, "height": gh},
                                    "screen_center": {"x": gx + gw // 2, "y": gy + gh // 2},
                                }
                            )

        children_ref = bridge.copy_attr(elem, "AXChildren")
        if not children_ref:
            return
        try:
            cnt = bridge.cf.CFArrayGetCount(children_ref)
            for i in range(cnt):
                if visited >= max_nodes:
                    break
                ch = int(bridge.cf.CFArrayGetValueAtIndex(children_ref, i) or 0)
                if ch:
                    _walk(ch, depth + 1)
        finally:
            bridge.release(children_ref)

    try:
        ax_win = _find_ax_window(bridge, ax_app, window_id, bounds=bounds)
        if ax_win:
            _walk(ax_win, 0)
    except Exception:
        pass
    finally:
        bridge.release(ax_win)
        bridge.release(ax_app)

    if interactive_count == 0 and window_id > 0:
        prev_strikes = _ZERO_AX_STRIKES.get(int(window_id), (0, 0.0))[0]
        _ZERO_AX_STRIKES[int(window_id)] = (prev_strikes + 1, time.monotonic())
    elif window_id > 0:
        _ZERO_AX_STRIKES.pop(int(window_id), None)

    collected.sort(key=lambda e: (e["bounds"]["y"] // 14, e["bounds"]["x"]))
    trimmed = collected[: max(1, int(max_elements))]
    for idx, item in enumerate(trimmed, start=1):
        item["id"] = idx
    return trimmed
