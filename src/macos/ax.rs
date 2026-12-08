use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void, CStr};
use std::ptr;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use objc::runtime::{Object, BOOL};
use objc::{class, msg_send, sel, sel_impl, Encode, Encoding};

use crate::types::{Bounds, Point, UiElement, WindowInfo};

pub type CFTypeRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFArrayRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFNumberRef = *const c_void;
pub type AXUIElementRef = *const c_void;
pub type CGEventRef = *mut c_void;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct NSRange {
    pub location: usize,
    pub length: usize,
}

unsafe impl Encode for CGPoint {
    fn encode() -> Encoding {
        unsafe { Encoding::from_str("{CGPoint=dd}") }
    }
}

unsafe impl Encode for CGSize {
    fn encode() -> Encoding {
        unsafe { Encoding::from_str("{CGSize=dd}") }
    }
}

unsafe impl Encode for CGRect {
    fn encode() -> Encoding {
        unsafe { Encoding::from_str("{CGRect={CGPoint=dd}{CGSize=dd}}") }
    }
}

unsafe impl Encode for NSRange {
    fn encode() -> Encoding {
        unsafe { Encoding::from_str("{_NSRange=QQ}") }
    }
}

pub struct AutoReleasePool(*mut Object);

impl AutoReleasePool {
    pub fn new() -> Self {
        unsafe {
            let pool: *mut Object = msg_send![class!(NSAutoreleasePool), new];
            Self(pool)
        }
    }
}

impl Drop for AutoReleasePool {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _: () = msg_send![self.0, drain];
            }
        }
    }
}

pub const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
pub const K_CF_NUMBER_SINT64_TYPE: isize = 4;
pub const K_AX_VALUE_CGPOINT: i32 = 1;
pub const K_AX_VALUE_CGSIZE: i32 = 2;

pub const K_CG_WINDOW_LIST_OPTION_ALL: u32 = 0;
pub const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1;
pub const K_CG_NULL_WINDOW_ID: u32 = 0;

pub const K_CG_HID_EVENT_TAP: u32 = 0;
pub const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
pub const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
pub const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
pub const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
pub const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
pub const K_CG_EVENT_LEFT_MOUSE_DRAGGED: u32 = 6;
pub const K_CG_EVENT_RIGHT_MOUSE_DRAGGED: u32 = 7;
pub const K_CG_EVENT_OTHER_MOUSE_DOWN: u32 = 25;
pub const K_CG_EVENT_OTHER_MOUSE_UP: u32 = 26;
pub const K_CG_EVENT_OTHER_MOUSE_DRAGGED: u32 = 27;

pub const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
pub const K_CG_MOUSE_BUTTON_RIGHT: u32 = 1;
pub const K_CG_MOUSE_BUTTON_CENTER: u32 = 2;

pub const K_CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;
pub const K_CG_MOUSE_EVENT_WINDOW_UNDER_MOUSE_POINTER: u32 = 91;
pub const K_CG_MOUSE_EVENT_WINDOW_UNDER_MOUSE_POINTER_THAT_CAN_HANDLE: u32 = 92;
pub const K_CG_SCROLL_EVENT_UNIT_LINE: u32 = 1;

pub const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 131_072;
pub const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 262_144;
pub const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 524_288;
pub const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 1_048_576;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub static kCFBooleanTrue: CFTypeRef;
    pub fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        num_bytes: isize,
        encoding: u32,
        is_external: bool,
    ) -> CFStringRef;
    pub fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> bool;
    pub fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
    pub fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> CFTypeRef;
    pub fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
    pub fn CFNumberGetValue(number: CFNumberRef, the_type: isize, value_ptr: *mut c_void) -> bool;
    pub fn CFGetTypeID(cf: CFTypeRef) -> usize;
    pub fn CFStringGetTypeID() -> usize;
    pub fn CFNumberGetTypeID() -> usize;
    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFRelease(cf: CFTypeRef);
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    pub fn CGMainDisplayID() -> u32;
    pub fn CGDisplayPixelsWide(display: u32) -> usize;
    pub fn CGDisplayPixelsHigh(display: u32) -> usize;
    pub fn CGPreflightScreenCaptureAccess() -> bool;
    pub fn CGRequestScreenCaptureAccess() -> bool;
    pub fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> CFArrayRef;
    pub fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut CGRect) -> bool;
    pub fn CGEventCreate(source: *const c_void) -> CGEventRef;
    pub fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    pub fn CGEventCreateMouseEvent(
        source: *const c_void,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> CGEventRef;
    pub fn CGEventCreateKeyboardEvent(
        source: *const c_void,
        virtual_key: u16,
        key_down: bool,
    ) -> CGEventRef;
    pub fn CGEventCreateScrollWheelEvent(
        source: *const c_void,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
    ) -> CGEventRef;
    pub fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    pub fn CGEventSetFlags(event: CGEventRef, flags: u64);
    pub fn CGEventKeyboardSetUnicodeString(
        event: CGEventRef,
        string_length: usize,
        unicode_string: *const u16,
    );
    pub fn CGEventPost(tap: u32, event: CGEventRef);
    pub fn CGEventPostToPid(pid: i32, event: CGEventRef);
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    pub fn AXIsProcessTrusted() -> bool;
    pub fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    pub fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    pub fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    pub fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> i32;
    pub fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> i32;
    pub fn AXValueGetValue(value: CFTypeRef, the_type: i32, value_ptr: *mut c_void) -> bool;
    pub fn _AXUIElementGetWindow(element: AXUIElementRef, window_id: *mut u32) -> i32;
}

pub unsafe fn cfstr(s: &str) -> CFStringRef {
    CFStringCreateWithBytes(
        ptr::null(),
        s.as_ptr(),
        s.len() as isize,
        K_CF_STRING_ENCODING_UTF8,
        false,
    )
}

pub unsafe fn cfstr_to_string(ref_val: CFTypeRef) -> String {
    if ref_val.is_null() {
        return String::new();
    }
    if CFGetTypeID(ref_val) != CFStringGetTypeID() {
        return String::new();
    }
    let mut buf = [0u8; 4096];
    if CFStringGetCString(
        ref_val,
        buf.as_mut_ptr() as *mut c_char,
        buf.len() as isize,
        K_CF_STRING_ENCODING_UTF8,
    ) {
        CStr::from_ptr(buf.as_ptr() as *const c_char)
            .to_string_lossy()
            .into_owned()
    } else {
        String::new()
    }
}

pub unsafe fn cfnum_to_i64(ref_val: CFTypeRef) -> Option<i64> {
    if ref_val.is_null() || CFGetTypeID(ref_val) != CFNumberGetTypeID() {
        return None;
    }
    let mut out: i64 = 0;
    if CFNumberGetValue(ref_val, K_CF_NUMBER_SINT64_TYPE, &mut out as *mut i64 as *mut c_void) {
        Some(out)
    } else {
        None
    }
}

pub unsafe fn nsstring_from_str(s: &str) -> *mut Object {
    let alloc: *mut Object = msg_send![class!(NSString), alloc];
    let obj: *mut Object = msg_send![
        alloc,
        initWithBytes: s.as_ptr() as *const c_void
        length: s.len()
        encoding: 4usize // NSUTF8StringEncoding
    ];
    let _: *mut Object = msg_send![obj, autorelease];
    obj
}

pub unsafe fn nsstring_to_string(obj: *mut Object) -> String {
    if obj.is_null() {
        return String::new();
    }
    let ptr: *const c_char = msg_send![obj, UTF8String];
    if ptr.is_null() {
        return String::new();
    }
    CStr::from_ptr(ptr).to_string_lossy().into_owned()
}

pub fn is_ignored_owner(owner: &str) -> bool {
    matches!(
        owner,
        "" | "Window Server"
            | "Dock"
            | "程序坞"
            | "Control Center"
            | "控制中心"
            | "Notification Center"
            | "通知中心"
            | "SystemUIServer"
            | "Spotlight"
            | "聚焦"
    )
}

pub fn list_windows(on_screen_only: bool, hud_pid: u32) -> Vec<WindowInfo> {
    let option = if on_screen_only {
        K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY
    } else {
        K_CG_WINDOW_LIST_OPTION_ALL
    };

    let mut windows = Vec::new();
    unsafe {
        let raw = CGWindowListCopyWindowInfo(option, K_CG_NULL_WINDOW_ID);
        if raw.is_null() {
            return windows;
        }
        let k_num = cfstr("kCGWindowNumber");
        let k_owner = cfstr("kCGWindowOwnerName");
        let k_pid = cfstr("kCGWindowOwnerPID");
        let k_name = cfstr("kCGWindowName");
        let k_layer = cfstr("kCGWindowLayer");
        let k_bounds = cfstr("kCGWindowBounds");

        let count = CFArrayGetCount(raw);
        for i in 0..count {
            let dict = CFArrayGetValueAtIndex(raw, i);
            if dict.is_null() {
                continue;
            }
            let pid = cfnum_to_i64(CFDictionaryGetValue(dict, k_pid)).unwrap_or(0) as u32;
            if hud_pid > 0 && pid == hud_pid {
                continue;
            }
            let b_dict = CFDictionaryGetValue(dict, k_bounds);
            let mut cg_rect = CGRect::default();
            if b_dict.is_null() || !CGRectMakeWithDictionaryRepresentation(b_dict, &mut cg_rect) {
                continue;
            }
            let width = cg_rect.size.width.round() as i32;
            let height = cg_rect.size.height.round() as i32;
            if width <= 0 || height <= 0 {
                continue;
            }
            let wid = cfnum_to_i64(CFDictionaryGetValue(dict, k_num)).unwrap_or(0) as u64;
            let layer = cfnum_to_i64(CFDictionaryGetValue(dict, k_layer)).unwrap_or(0) as i32;
            let owner = cfstr_to_string(CFDictionaryGetValue(dict, k_owner));
            let title = cfstr_to_string(CFDictionaryGetValue(dict, k_name));

            windows.push(WindowInfo {
                window_id: wid,
                owner,
                pid,
                title,
                layer,
                bounds: Bounds {
                    x: cg_rect.origin.x.round() as i32,
                    y: cg_rect.origin.y.round() as i32,
                    width,
                    height,
                },
                z_index: -1,
                occluded: false,
            });
        }

        CFRelease(k_num);
        CFRelease(k_owner);
        CFRelease(k_pid);
        CFRelease(k_name);
        CFRelease(k_layer);
        CFRelease(k_bounds);
        CFRelease(raw);
    }

    annotate_z_order(&mut windows);
    windows
}

pub fn annotate_z_order(windows: &mut [WindowInfo]) {
    let mut front_boxes: Vec<Bounds> = Vec::new();
    let mut z_counter: i32 = 0;

    for w in windows.iter_mut() {
        if w.layer != 0 || is_ignored_owner(&w.owner) {
            w.z_index = -1;
            w.occluded = false;
            continue;
        }
        w.z_index = z_counter;
        z_counter += 1;
        let area = w.bounds.area().max(1.0);
        w.occluded = front_boxes
            .iter()
            .any(|fb| w.bounds.intersection_area(fb) / area > 0.05);
        if w.bounds.width >= 50 && w.bounds.height >= 40 {
            front_boxes.push(w.bounds);
        }
    }
}

pub fn pid_app_aliases(pid: u32) -> HashSet<String> {
    let mut aliases = HashSet::new();
    if pid == 0 {
        return aliases;
    }
    let _pool = AutoReleasePool::new();
    unsafe {
        let app: *mut Object = msg_send![
            class!(NSRunningApplication),
            runningApplicationWithProcessIdentifier: pid as i32
        ];
        if app.is_null() {
            return aliases;
        }
        let loc_obj: *mut Object = msg_send![app, localizedName];
        let loc = nsstring_to_string(loc_obj).trim().to_lowercase();
        if !loc.is_empty() {
            aliases.insert(loc);
        }
        let bid_obj: *mut Object = msg_send![app, bundleIdentifier];
        let bid = nsstring_to_string(bid_obj).trim().to_lowercase();
        if !bid.is_empty() {
            if let Some(tail) = bid.rsplit('.').next() {
                if !tail.is_empty() {
                    aliases.insert(tail.to_string());
                }
            }
            aliases.insert(bid);
        }
        let burl: *mut Object = msg_send![app, bundleURL];
        if !burl.is_null() {
            let last_obj: *mut Object = msg_send![burl, lastPathComponent];
            let mut bname = nsstring_to_string(last_obj).trim().to_lowercase();
            if let Some(stripped) = bname.strip_suffix(".app") {
                bname = stripped.to_string();
            }
            if !bname.is_empty() {
                aliases.insert(bname);
            }
        }
    }
    aliases
}

pub fn resolve_app_window(query: &str, hud_pid: u32) -> Option<WindowInfo> {
    let windows = list_windows(true, hud_pid);
    resolve_app_window_from_list(query, &windows)
}

pub fn resolve_app_window_from_list(query: &str, windows: &[WindowInfo]) -> Option<WindowInfo> {
    let q_trim = query.trim();
    if q_trim.is_empty() {
        return None;
    }
    if let Ok(wid) = q_trim.parse::<u64>() {
        return windows.iter().find(|w| w.window_id == wid).cloned();
    }

    let q = q_trim.to_lowercase();
    let mut pid_cache: HashMap<u32, HashSet<String>> = HashMap::new();
    let mut best: Option<WindowInfo> = None;
    let mut best_score = -1.0f64;

    for (idx, w) in windows.iter().enumerate() {
        if w.layer != 0 || is_ignored_owner(&w.owner) {
            continue;
        }
        if w.bounds.width < 80 || w.bounds.height < 50 {
            continue;
        }
        let owner_l = w.owner.to_lowercase();
        let title_l = w.title.to_lowercase();

        let aliases = pid_cache
            .entry(w.pid)
            .or_insert_with(|| pid_app_aliases(w.pid));
        let exact_owner = owner_l == q || aliases.contains(&q);
        let partial_owner = owner_l.contains(&q)
            || q.contains(&owner_l)
            || aliases.iter().any(|a| !a.is_empty() && (a.contains(&q) || q.contains(a)));
        let partial_title = title_l.contains(&q);

        if !(exact_owner || partial_owner || partial_title) {
            continue;
        }

        let priority = if exact_owner {
            3.0
        } else if partial_owner {
            2.0
        } else {
            1.0
        };
        let area_bonus = (w.bounds.area() / 1_500_000.0).min(1.0);
        let z_bonus = (0.25 - (idx as f64) * 0.005).max(0.0);
        let score = priority + area_bonus + z_bonus;
        if score > best_score {
            best_score = score;
            best = Some(w.clone());
        }
    }
    best
}

// --- Accessibility (AXUIElement) Helpers ---

unsafe fn ax_copy_attr(elem: AXUIElementRef, attr: &str) -> CFTypeRef {
    let key = cfstr(attr);
    if key.is_null() {
        return ptr::null();
    }
    let mut out: CFTypeRef = ptr::null();
    let rc = AXUIElementCopyAttributeValue(elem, key, &mut out);
    CFRelease(key);
    if rc == 0 {
        out
    } else {
        ptr::null()
    }
}

unsafe fn ax_set_attr(elem: AXUIElementRef, attr: &str, val: CFTypeRef) -> i32 {
    let key = cfstr(attr);
    if key.is_null() {
        return -1;
    }
    let rc = AXUIElementSetAttributeValue(elem, key, val);
    CFRelease(key);
    rc
}

unsafe fn ax_perform(elem: AXUIElementRef, action: &str) -> i32 {
    let act = cfstr(action);
    if act.is_null() {
        return -1;
    }
    let rc = AXUIElementPerformAction(elem, act);
    CFRelease(act);
    rc
}

unsafe fn ax_attr_str(elem: AXUIElementRef, attr: &str) -> String {
    let val = ax_copy_attr(elem, attr);
    if val.is_null() {
        return String::new();
    }
    let s = cfstr_to_string(val);
    CFRelease(val);
    s
}

unsafe fn ax_attr_rect(elem: AXUIElementRef) -> Option<(f64, f64, f64, f64)> {
    let pos_ref = ax_copy_attr(elem, "AXPosition");
    let size_ref = ax_copy_attr(elem, "AXSize");
    let mut result = None;
    if !pos_ref.is_null() && !size_ref.is_null() {
        let mut pt = CGPoint::default();
        let mut sz = CGSize::default();
        let ok1 = AXValueGetValue(pos_ref, K_AX_VALUE_CGPOINT, &mut pt as *mut CGPoint as *mut c_void);
        let ok2 = AXValueGetValue(size_ref, K_AX_VALUE_CGSIZE, &mut sz as *mut CGSize as *mut c_void);
        if ok1 && ok2 {
            result = Some((pt.x, pt.y, sz.width, sz.height));
        }
    }
    if !pos_ref.is_null() {
        CFRelease(pos_ref);
    }
    if !size_ref.is_null() {
        CFRelease(size_ref);
    }
    result
}

unsafe fn find_ax_window(
    ax_app: AXUIElementRef,
    window_id: u64,
    bounds: Option<Bounds>,
) -> AXUIElementRef {
    let wins_ref = ax_copy_attr(ax_app, "AXWindows");
    if wins_ref.is_null() {
        return ptr::null();
    }
    let count = CFArrayGetCount(wins_ref);
    let mut fallback: AXUIElementRef = ptr::null();
    let mut fallback_dist = f64::INFINITY;
    let mut matched: AXUIElementRef = ptr::null();

    for i in 0..count {
        let el = CFArrayGetValueAtIndex(wins_ref, i);
        if el.is_null() {
            continue;
        }
        if window_id > 0 {
            let mut wid: u32 = 0;
            if _AXUIElementGetWindow(el, &mut wid) == 0 && (wid as u64) == window_id {
                matched = CFRetain(el);
                break;
            }
        }
        if let Some(b) = bounds {
            if let Some((rx, ry, rw, rh)) = ax_attr_rect(el) {
                let dist = (rx - b.x as f64).abs()
                    + (ry - b.y as f64).abs()
                    + (rw - b.width as f64).abs()
                    + (rh - b.height as f64).abs();
                if dist < fallback_dist {
                    fallback_dist = dist;
                    fallback = el;
                }
            }
        }
    }

    if matched.is_null() {
        if !fallback.is_null() && fallback_dist < 40.0 {
            matched = CFRetain(fallback);
        } else if count > 0 {
            let first = CFArrayGetValueAtIndex(wins_ref, 0);
            if !first.is_null() {
                matched = CFRetain(first);
            }
        }
    }
    CFRelease(wins_ref);
    matched
}

fn is_editable_role(role: &str) -> bool {
    matches!(role, "AXTextField" | "AXTextArea" | "AXSearchField" | "AXComboBox")
}

fn is_actionable_role(role: &str) -> bool {
    matches!(
        role,
        "AXButton"
            | "AXLink"
            | "AXMenuItem"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXPopUpButton"
            | "AXTab"
            | "AXCell"
            | "AXRow"
            | "AXIncrementor"
            | "AXDisclosureTriangle"
            | "AXMenuButton"
    )
}

fn is_skip_scan_role(role: &str) -> bool {
    matches!(role, "AXScrollBar" | "AXSplitter" | "AXValueIndicator" | "AXMatte")
}

fn short_role_name(raw_role: &str) -> String {
    match raw_role {
        "AXButton" => "Button".into(),
        "AXTextField" => "TextField".into(),
        "AXTextArea" => "TextArea".into(),
        "AXSearchField" => "SearchField".into(),
        "AXCheckBox" => "CheckBox".into(),
        "AXRadioButton" => "RadioButton".into(),
        "AXPopUpButton" => "PopUpButton".into(),
        "AXComboBox" => "ComboBox".into(),
        "AXMenuItem" => "MenuItem".into(),
        "AXMenuButton" => "MenuButton".into(),
        "AXTab" => "Tab".into(),
        "AXLink" => "Link".into(),
        "AXCell" => "Cell".into(),
        "AXRow" => "Row".into(),
        "AXIncrementor" => "Stepper".into(),
        "AXSlider" => "Slider".into(),
        "AXDisclosureTriangle" => "Disclosure".into(),
        "AXStaticText" => "Text".into(),
        other => other.strip_prefix("AX").unwrap_or("Control").to_string(),
    }
}

static ZERO_AX_CACHE: OnceLock<Mutex<HashMap<u64, (u32, Instant)>>> = OnceLock::new();

fn zero_ax_cache() -> &'static Mutex<HashMap<u64, (u32, Instant)>> {
    ZERO_AX_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn is_zero_ax_window(window_id: u64) -> bool {
    let Ok(mut map) = zero_ax_cache().lock() else {
        return false;
    };
    if let Some(&(strikes, ts)) = map.get(&window_id) {
        if ts.elapsed() > Duration::from_secs(120) {
            map.remove(&window_id);
            return false;
        }
        return strikes >= 2;
    }
    false
}

pub fn ax_scan_window_elements(
    pid: u32,
    window_id: u64,
    bounds: Bounds,
    max_elements: usize,
    include_static_text: bool,
) -> Vec<UiElement> {
    if pid == 0 {
        return Vec::new();
    }
    let mut collected: Vec<UiElement> = Vec::new();
    let mut seen_keys: HashSet<(String, String, i32, i32)> = HashSet::new();
    let mut interactive_count: usize = 0;
    let mut visited: usize = 0;

    unsafe {
        let ax_app = AXUIElementCreateApplication(pid as i32);
        if ax_app.is_null() {
            return collected;
        }
        let ax_win = find_ax_window(ax_app, window_id, Some(bounds));
        if !ax_win.is_null() {
            struct WalkCtx<'a> {
                bounds: Bounds,
                win_area: f64,
                include_static_text: bool,
                collected: &'a mut Vec<UiElement>,
                seen: &'a mut HashSet<(String, String, i32, i32)>,
                interactive_count: &'a mut usize,
                visited: &'a mut usize,
            }

            unsafe fn walk(elem: AXUIElementRef, depth: usize, ctx: &mut WalkCtx<'_>) {
                if *ctx.visited >= 800 || depth > 14 || elem.is_null() {
                    return;
                }
                *ctx.visited += 1;

                let raw_role = ax_attr_str(elem, "AXRole");
                if is_skip_scan_role(&raw_role) {
                    return;
                }

                let rect = ax_attr_rect(elem);
                let wx = ctx.bounds.x as f64;
                let wy = ctx.bounds.y as f64;
                let ww = ctx.bounds.width.max(1) as f64;
                let wh = ctx.bounds.height.max(1) as f64;

                if depth > 0 {
                    if let Some((rx, ry, rw, rh)) = rect {
                        if rw > 0.0 && rh > 0.0 {
                            if rx + rw < wx - 6.0
                                || rx > wx + ww + 6.0
                                || ry + rh < wy - 6.0
                                || ry > wy + wh + 6.0
                            {
                                return;
                            }
                        }
                    }
                }

                if depth > 0 {
                    if let Some((rx, ry, rw, rh)) = rect {
                        let is_inter = is_actionable_role(&raw_role)
                            || is_editable_role(&raw_role)
                            || raw_role == "AXSlider";
                        let is_static = ctx.include_static_text && raw_role == "AXStaticText";
                        if (is_inter || is_static) && rw >= 6.0 && rh >= 6.0 {
                            let area_ratio = (rw * rh) / ctx.win_area;
                            if area_ratio < 0.85 || is_editable_role(&raw_role) {
                                let title = ax_attr_str(elem, "AXTitle").trim().to_string();
                                let desc = ax_attr_str(elem, "AXDescription").trim().to_string();
                                let val_raw = ax_attr_str(elem, "AXValue").trim().to_string();
                                let val: String = val_raw.chars().take(100).collect();
                                let placeholder = ax_attr_str(elem, "AXPlaceholderValue").trim().to_string();
                                let help_txt = ax_attr_str(elem, "AXHelp").trim().to_string();

                                let label = if !title.is_empty() {
                                    title
                                } else if !desc.is_empty() {
                                    desc
                                } else if !placeholder.is_empty() {
                                    placeholder
                                } else if !help_txt.is_empty() {
                                    help_txt
                                } else if is_static {
                                    val.clone()
                                } else {
                                    String::new()
                                };

                                if !label.is_empty()
                                    || !val.is_empty()
                                    || (is_inter && rw <= 120.0 && rh <= 80.0)
                                {
                                    let gx = rx.round() as i32;
                                    let gy = ry.round() as i32;
                                    let gw = rw.round() as i32;
                                    let gh = rh.round() as i32;
                                    let lx = (gx - ctx.bounds.x).clamp(0, ctx.bounds.width.max(1) - 1);
                                    let ly = (gy - ctx.bounds.y).clamp(0, ctx.bounds.height.max(1) - 1);
                                    let lw = gw.clamp(1, (ctx.bounds.width - lx).max(1));
                                    let lh = gh.clamp(1, (ctx.bounds.height - ly).max(1));
                                    let short_role = short_role_name(&raw_role);
                                    let key = (short_role.clone(), label.clone(), lx / 10, ly / 10);
                                    if ctx.seen.insert(key) {
                                        if is_inter {
                                            *ctx.interactive_count += 1;
                                        }
                                        ctx.collected.push(UiElement {
                                            id: 0,
                                            role: short_role,
                                            raw_role,
                                            label,
                                            value: val,
                                            bounds: Bounds { x: lx, y: ly, width: lw, height: lh },
                                            center: Point { x: lx + lw / 2, y: ly + lh / 2 },
                                            screen_bounds: Bounds { x: gx, y: gy, width: gw, height: gh },
                                            screen_center: Point { x: gx + gw / 2, y: gy + gh / 2 },
                                        });
                                    }
                                }
                            }
                        }
                    }
                }

                let children_ref = ax_copy_attr(elem, "AXChildren");
                if !children_ref.is_null() {
                    let cnt = CFArrayGetCount(children_ref);
                    for i in 0..cnt {
                        if *ctx.visited >= 800 {
                            break;
                        }
                        let ch = CFArrayGetValueAtIndex(children_ref, i);
                        if !ch.is_null() {
                            walk(ch, depth + 1, ctx);
                        }
                    }
                    CFRelease(children_ref);
                }
            }

            let mut ctx = WalkCtx {
                bounds,
                win_area: bounds.area().max(1.0),
                include_static_text,
                collected: &mut collected,
                seen: &mut seen_keys,
                interactive_count: &mut interactive_count,
                visited: &mut visited,
            };
            walk(ax_win, 0, &mut ctx);
            CFRelease(ax_win);
        }
        CFRelease(ax_app);
    }

    if window_id > 0 {
        if let Ok(mut map) = zero_ax_cache().lock() {
            if interactive_count == 0 {
                let prev = map.get(&window_id).map(|v| v.0).unwrap_or(0);
                map.insert(window_id, (prev + 1, Instant::now()));
            } else {
                map.remove(&window_id);
            }
        }
    }

    collected.sort_by_key(|e| (e.bounds.y / 14, e.bounds.x));
    collected.truncate(max_elements.max(1));
    for (idx, item) in collected.iter_mut().enumerate() {
        item.id = idx + 1;
    }
    collected
}

pub fn ax_click_in_window(
    pid: u32,
    window_id: u64,
    gx: f64,
    gy: f64,
    button: &str,
    clicks: u32,
    bounds: Option<Bounds>,
) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let ax_app = AXUIElementCreateApplication(pid as i32);
        if ax_app.is_null() {
            return false;
        }
        let ax_win = find_ax_window(ax_app, window_id, bounds);
        if ax_win.is_null() {
            CFRelease(ax_app);
            return false;
        }

        struct HitState {
            gx: f64,
            gy: f64,
            best_chain: Vec<AXUIElementRef>,
            best_area: f64,
            best_depth: usize,
            visited: usize,
        }

        unsafe fn walk_hit(elem: AXUIElementRef, chain: &mut Vec<AXUIElementRef>, depth: usize, st: &mut HitState) {
            if st.visited >= 600 || depth > 14 || elem.is_null() {
                return;
            }
            st.visited += 1;

            let rect = ax_attr_rect(elem);
            let mut contains = false;
            let mut area = f64::INFINITY;
            if let Some((rx, ry, rw, rh)) = rect {
                if rw > 0.0 && rh > 0.0 {
                    if st.gx >= rx - 4.0
                        && st.gx <= rx + rw + 4.0
                        && st.gy >= ry - 4.0
                        && st.gy <= ry + rh + 4.0
                    {
                        contains = true;
                        area = rw * rh;
                    } else if depth > 0 {
                        return;
                    }
                }
            }

            chain.push(elem);
            if contains && (area < st.best_area - 1.0 || ((area - st.best_area).abs() <= 1.0 && depth > st.best_depth)) {
                for old in st.best_chain.drain(..) {
                    CFRelease(old);
                }
                st.best_chain = chain.iter().map(|&e| CFRetain(e)).collect();
                st.best_area = area;
                st.best_depth = depth;
            }

            let children_ref = ax_copy_attr(elem, "AXChildren");
            if !children_ref.is_null() {
                let cnt = CFArrayGetCount(children_ref);
                for i in 0..cnt {
                    if st.visited >= 600 {
                        break;
                    }
                    let ch = CFArrayGetValueAtIndex(children_ref, i);
                    if !ch.is_null() {
                        walk_hit(ch, chain, depth + 1, st);
                    }
                }
                CFRelease(children_ref);
            }
            chain.pop();
        }

        let mut st = HitState {
            gx,
            gy,
            best_chain: Vec::new(),
            best_area: f64::INFINITY,
            best_depth: 0,
            visited: 0,
        };
        let mut chain = Vec::new();
        walk_hit(ax_win, &mut chain, 0, &mut st);

        let mut ok = false;
        if !st.best_chain.is_empty() {
            let take_n = st.best_chain.len().min(5);
            let candidates: Vec<AXUIElementRef> = st.best_chain[st.best_chain.len() - take_n..]
                .iter()
                .rev()
                .copied()
                .collect();

            let mut focused_editable = false;
            for &el in candidates.iter().take(3) {
                let role = ax_attr_str(el, "AXRole");
                if is_editable_role(&role) {
                    if ax_set_attr(el, "AXFocused", kCFBooleanTrue) == 0 {
                        focused_editable = true;
                    }
                    break;
                }
            }

            let btn = button.to_lowercase();
            if btn == "right" {
                for &el in &candidates {
                    if ax_perform(el, "AXShowMenu") == 0 {
                        ok = true;
                        break;
                    }
                }
            } else if btn == "left" {
                let mut ordered: Vec<AXUIElementRef> = Vec::new();
                for &el in &candidates {
                    if is_actionable_role(&ax_attr_str(el, "AXRole")) {
                        ordered.push(el);
                    }
                }
                for &el in &candidates {
                    if !ordered.contains(&el) {
                        ordered.push(el);
                    }
                }
                'outer: for &el in &ordered {
                    let mut ok_any = false;
                    for i in 0..clicks.max(1) {
                        let mut rc = ax_perform(el, "AXPress");
                        if rc != 0 {
                            rc = ax_perform(el, "AXConfirm");
                        }
                        if rc != 0 {
                            rc = ax_perform(el, "AXPick");
                        }
                        if rc == 0 {
                            ok_any = true;
                            if i + 1 < clicks {
                                thread::sleep(Duration::from_millis(50));
                            }
                        } else {
                            break;
                        }
                    }
                    if ok_any {
                        ok = true;
                        break 'outer;
                    }
                }
                if !ok && focused_editable {
                    ok = true;
                }
            }
        }

        for el in st.best_chain {
            CFRelease(el);
        }
        CFRelease(ax_win);
        CFRelease(ax_app);
        ok
    }
}

pub fn ax_insert_text_in_window(
    pid: u32,
    window_id: u64,
    text: &str,
    bounds: Option<Bounds>,
) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let ax_app = AXUIElementCreateApplication(pid as i32);
        if ax_app.is_null() {
            return false;
        }
        let mut target_el: AXUIElementRef = ptr::null();
        let focused = ax_copy_attr(ax_app, "AXFocusedUIElement");
        if !focused.is_null() {
            if is_editable_role(&ax_attr_str(focused, "AXRole")) {
                target_el = focused;
            } else {
                CFRelease(focused);
            }
        }

        if target_el.is_null() {
            let ax_win = find_ax_window(ax_app, window_id, bounds);
            if !ax_win.is_null() {
                unsafe fn find_edit(el: AXUIElementRef, depth: usize, visited: &mut usize) -> AXUIElementRef {
                    if *visited >= 300 || depth > 10 || el.is_null() {
                        return ptr::null();
                    }
                    *visited += 1;
                    if is_editable_role(&ax_attr_str(el, "AXRole")) {
                        return CFRetain(el);
                    }
                    let ch_ref = ax_copy_attr(el, "AXChildren");
                    let mut found = ptr::null();
                    if !ch_ref.is_null() {
                        let cnt = CFArrayGetCount(ch_ref);
                        for i in 0..cnt {
                            let ch = CFArrayGetValueAtIndex(ch_ref, i);
                            found = find_edit(ch, depth + 1, visited);
                            if !found.is_null() {
                                break;
                            }
                        }
                        CFRelease(ch_ref);
                    }
                    found
                }
                let mut visited = 0;
                target_el = find_edit(ax_win, 0, &mut visited);
                CFRelease(ax_win);
            }
        }

        let mut ok = false;
        if !target_el.is_null() {
            let cf_txt = cfstr(text);
            if !cf_txt.is_null() {
                if ax_set_attr(target_el, "AXSelectedText", cf_txt) == 0 {
                    ok = true;
                } else {
                    let existing = ax_attr_str(target_el, "AXValue");
                    let combined = format!("{existing}{text}");
                    let cf_comb = cfstr(&combined);
                    if !cf_comb.is_null() {
                        if ax_set_attr(target_el, "AXValue", cf_comb) == 0 {
                            ok = true;
                        }
                        CFRelease(cf_comb);
                    }
                }
                CFRelease(cf_txt);
            }
            CFRelease(target_el);
        }
        CFRelease(ax_app);
        ok
    }
}

pub fn button_event_types(button: &str) -> Result<(u32, u32, u32, u32), String> {
    match button.to_lowercase().as_str() {
        "left" => Ok((
            K_CG_EVENT_LEFT_MOUSE_DOWN,
            K_CG_EVENT_LEFT_MOUSE_UP,
            K_CG_EVENT_LEFT_MOUSE_DRAGGED,
            K_CG_MOUSE_BUTTON_LEFT,
        )),
        "right" => Ok((
            K_CG_EVENT_RIGHT_MOUSE_DOWN,
            K_CG_EVENT_RIGHT_MOUSE_UP,
            K_CG_EVENT_RIGHT_MOUSE_DRAGGED,
            K_CG_MOUSE_BUTTON_RIGHT,
        )),
        "middle" => Ok((
            K_CG_EVENT_OTHER_MOUSE_DOWN,
            K_CG_EVENT_OTHER_MOUSE_UP,
            K_CG_EVENT_OTHER_MOUSE_DRAGGED,
            K_CG_MOUSE_BUTTON_CENTER,
        )),
        other => Err(format!("Unsupported mouse button: {other}")),
    }
}

pub fn modifiers_to_cg_flags(modifiers: &[String]) -> u64 {
    let mut flags = 0u64;
    for m in modifiers {
        if let Some(f) = modifier_flag_for_name(m) {
            flags |= f;
        }
    }
    flags
}

pub fn post_mouse_to_pid(
    pid: u32,
    window_id: u64,
    event_type: u32,
    gx: f64,
    gy: f64,
    cg_button: u32,
    click_state: i64,
    flags: u64,
) {
    if pid == 0 {
        return;
    }
    unsafe {
        let ev = CGEventCreateMouseEvent(ptr::null(), event_type, CGPoint { x: gx, y: gy }, cg_button);
        if ev.is_null() {
            return;
        }
        if flags != 0 {
            CGEventSetFlags(ev, flags);
        }
        if click_state > 0 {
            CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_CLICK_STATE, click_state);
        }
        if window_id > 0 {
            CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_WINDOW_UNDER_MOUSE_POINTER, window_id as i64);
            CGEventSetIntegerValueField(
                ev,
                K_CG_MOUSE_EVENT_WINDOW_UNDER_MOUSE_POINTER_THAT_CAN_HANDLE,
                window_id as i64,
            );
        }
        CGEventPostToPid(pid as i32, ev);
        CFRelease(ev as CFTypeRef);
    }
}

pub fn post_physical_mouse(
    event_type: u32,
    gx: f64,
    gy: f64,
    cg_button: u32,
    click_state: i64,
    flags: u64,
) {
    unsafe {
        let ev = CGEventCreateMouseEvent(ptr::null(), event_type, CGPoint { x: gx, y: gy }, cg_button);
        if ev.is_null() {
            return;
        }
        if flags != 0 {
            CGEventSetFlags(ev, flags);
        }
        if click_state > 0 {
            CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_CLICK_STATE, click_state);
        }
        CGEventPost(K_CG_HID_EVENT_TAP, ev);
        CFRelease(ev as CFTypeRef);
    }
}

pub fn post_scroll_to_pid(
    pid: u32,
    window_id: u64,
    gx: f64,
    gy: f64,
    clicks: i32,
    horizontal: i32,
    flags: u64,
) {
    if pid == 0 {
        return;
    }
    post_mouse_to_pid(pid, window_id, K_CG_EVENT_MOUSE_MOVED, gx, gy, K_CG_MOUSE_BUTTON_LEFT, 0, flags);
    unsafe {
        let ev = CGEventCreateScrollWheelEvent(
            ptr::null(),
            K_CG_SCROLL_EVENT_UNIT_LINE,
            2,
            clicks,
            horizontal,
        );
        if !ev.is_null() {
            if flags != 0 {
                CGEventSetFlags(ev, flags);
            }
            CGEventPostToPid(pid as i32, ev);
            CFRelease(ev as CFTypeRef);
        }
    }
}

pub fn post_physical_scroll(clicks: i32, horizontal: i32, flags: u64) {
    unsafe {
        let ev = CGEventCreateScrollWheelEvent(
            ptr::null(),
            K_CG_SCROLL_EVENT_UNIT_LINE,
            2,
            clicks,
            horizontal,
        );
        if !ev.is_null() {
            if flags != 0 {
                CGEventSetFlags(ev, flags);
            }
            CGEventPost(K_CG_HID_EVENT_TAP, ev);
            CFRelease(ev as CFTypeRef);
        }
    }
}

pub fn post_key_hold(
    pid: u32,
    key: &str,
    down: bool,
    flags: u64,
    use_physical: bool,
) -> Result<(), String> {
    let code = keycode_for_name(key)
        .ok_or_else(|| format!("Unsupported key name on macOS: {key}"))?;
    let eff_flags = if down {
        flags | modifier_flag_for_name(key).unwrap_or(0)
    } else {
        flags
    };
    if use_physical {
        post_physical_key(code, down, eff_flags, None);
    } else if pid == 0 {
        return Err("No target application window resolved (pid=0); specify 'app' so the physical keyboard is never hijacked.".into());
    } else {
        post_key_to_pid(pid, code, down, eff_flags, None);
    }
    Ok(())
}

pub fn post_key_to_pid(pid: u32, keycode: u16, key_down: bool, flags: u64, unicode_char: Option<char>) {
    if pid == 0 {
        return;
    }
    unsafe {
        let ev = CGEventCreateKeyboardEvent(ptr::null(), keycode, key_down);
        if ev.is_null() {
            return;
        }
        if flags != 0 {
            CGEventSetFlags(ev, flags);
        }
        if let Some(ch) = unicode_char {
            let mut buf = [0u16; 2];
            let slice = ch.encode_utf16(&mut buf);
            CGEventKeyboardSetUnicodeString(ev, slice.len(), slice.as_ptr());
        }
        CGEventPostToPid(pid as i32, ev);
        CFRelease(ev as CFTypeRef);
    }
}

pub fn post_physical_key(keycode: u16, key_down: bool, flags: u64, unicode_char: Option<char>) {
    unsafe {
        let ev = CGEventCreateKeyboardEvent(ptr::null(), keycode, key_down);
        if ev.is_null() {
            return;
        }
        if flags != 0 {
            CGEventSetFlags(ev, flags);
        }
        if let Some(ch) = unicode_char {
            let mut buf = [0u16; 2];
            let slice = ch.encode_utf16(&mut buf);
            CGEventKeyboardSetUnicodeString(ev, slice.len(), slice.as_ptr());
        }
        CGEventPost(K_CG_HID_EVENT_TAP, ev);
        CFRelease(ev as CFTypeRef);
    }
}

pub fn keycode_for_name(key: &str) -> Option<u16> {
    match key.trim().to_lowercase().as_str() {
        "a" => Some(0), "s" => Some(1), "d" => Some(2), "f" => Some(3), "h" => Some(4),
        "g" => Some(5), "z" => Some(6), "x" => Some(7), "c" => Some(8), "v" => Some(9),
        "b" => Some(11), "q" => Some(12), "w" => Some(13), "e" => Some(14), "r" => Some(15),
        "y" => Some(16), "t" => Some(17), "1" => Some(18), "2" => Some(19), "3" => Some(20),
        "4" => Some(21), "6" => Some(22), "5" => Some(23), "=" => Some(24), "9" => Some(25),
        "7" => Some(26), "-" => Some(27), "8" => Some(28), "0" => Some(29), "]" => Some(30),
        "o" => Some(31), "u" => Some(32), "[" => Some(33), "i" => Some(34), "p" => Some(35),
        "return" | "enter" => Some(36), "l" => Some(37), "j" => Some(38), "'" => Some(39),
        "k" => Some(40), ";" => Some(41), "\\" => Some(42), "," => Some(43), "/" => Some(44),
        "n" => Some(45), "m" => Some(46), "." => Some(47), "tab" => Some(48), "space" => Some(49),
        "`" => Some(50), "backspace" | "delete" => Some(51), "escape" | "esc" => Some(53),
        "command" | "cmd" | "win" | "super" => Some(55), "shift" | "shiftleft" => Some(56),
        "capslock" => Some(57), "option" | "alt" | "altleft" => Some(58),
        "control" | "ctrl" | "ctrlleft" => Some(59), "shiftright" => Some(60),
        "altright" | "optionright" => Some(61), "ctrlright" => Some(62), "fn" => Some(63),
        "f5" => Some(96), "f6" => Some(97), "f7" => Some(98), "f3" => Some(99), "f8" => Some(100),
        "f9" => Some(101), "f11" => Some(103), "f10" => Some(109), "f12" => Some(111),
        "home" => Some(115), "pageup" | "pgup" => Some(116), "forwarddelete" | "del" => Some(117),
        "f4" => Some(118), "end" => Some(119), "f2" => Some(120), "pagedown" | "pgdn" => Some(121),
        "f1" => Some(122), "left" => Some(123), "right" => Some(124), "down" => Some(125), "up" => Some(126),
        _ => None,
    }
}

pub fn modifier_flag_for_name(key: &str) -> Option<u64> {
    match key.trim().to_lowercase().as_str() {
        "command" | "cmd" | "win" | "super" => Some(K_CG_EVENT_FLAG_MASK_COMMAND),
        "shift" | "shiftleft" | "shiftright" => Some(K_CG_EVENT_FLAG_MASK_SHIFT),
        "option" | "alt" | "altleft" | "altright" => Some(K_CG_EVENT_FLAG_MASK_ALTERNATE),
        "control" | "ctrl" | "ctrlleft" | "ctrlright" => Some(K_CG_EVENT_FLAG_MASK_CONTROL),
        _ => None,
    }
}

#[allow(dead_code)]
pub unsafe fn objc_bool_to_rust(b: BOOL) -> bool {
    b != objc::runtime::NO
}
