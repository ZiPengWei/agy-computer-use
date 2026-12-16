use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void, CStr};
use std::ptr;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use objc::runtime::{Object, BOOL};
use objc::{class, msg_send, sel, sel_impl, Encode, Encoding};

use crate::macos::skylight;
use crate::refusal::{refusal_err, RefusalCode};
use crate::types::{
    expand_app_aliases, menu_segment_matches, Bounds, FileDialogResult, MenuItemInfo, Point,
    UiElement, WindowInfo,
};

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

pub const K_CG_EVENT_SOURCE_STATE_PRIVATE: i32 = -1;
pub const K_CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;
pub const K_CG_MOUSE_EVENT_PRESSURE: u32 = 2;
pub const K_CG_MOUSE_EVENT_DELTA_X: u32 = 4;
pub const K_CG_MOUSE_EVENT_DELTA_Y: u32 = 5;
pub const K_CG_MOUSE_EVENT_WINDOW_NUMBER: u32 = 51;
pub const K_CG_MOUSE_EVENT_WINDOW_UNDER_MOUSE_POINTER: u32 = 91;
pub const K_CG_MOUSE_EVENT_WINDOW_UNDER_MOUSE_POINTER_THAT_CAN_HANDLE: u32 = 92;
pub const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;
pub const K_CG_SCROLL_EVENT_UNIT_LINE: u32 = 1;

pub const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 131_072;
pub const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 262_144;
pub const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 524_288;
pub const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 1_048_576;

#[repr(C)]
pub struct CFArrayCallBacks {
    _private: [u8; 0],
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub static kCFBooleanTrue: CFTypeRef;
    pub static kCFTypeArrayCallBacks: CFArrayCallBacks;
    pub static kCFRunLoopDefaultMode: CFStringRef;
    pub fn CFRunLoopRunInMode(
        mode: CFStringRef,
        seconds: f64,
        return_after_source_handled: bool,
    ) -> i32;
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
    pub fn CFArrayCreate(
        allocator: CFTypeRef,
        values: *const CFTypeRef,
        num_values: isize,
        call_backs: *const CFArrayCallBacks,
    ) -> CFArrayRef;
    pub fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
    pub fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> CFTypeRef;
    pub fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
    pub fn CFNumberGetValue(number: CFNumberRef, the_type: isize, value_ptr: *mut c_void) -> bool;
    pub fn CFBooleanGetTypeID() -> usize;
    pub fn CFBooleanGetValue(boolean: CFTypeRef) -> bool;
    pub fn CFGetTypeID(cf: CFTypeRef) -> usize;
    pub fn CFStringGetTypeID() -> usize;
    pub fn CFNumberGetTypeID() -> usize;
    pub fn CFDataGetBytePtr(the_data: CFTypeRef) -> *const u8;
    pub fn CFDataGetLength(the_data: CFTypeRef) -> isize;
    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFRelease(cf: CFTypeRef);
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    static kTISPropertyInputSourceID: CFStringRef;
    static kTISPropertyUnicodeKeyLayoutData: CFStringRef;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> CFTypeRef;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> CFTypeRef;
    fn TISGetInputSourceProperty(input_source: CFTypeRef, property_key: CFStringRef) -> *const c_void;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        key_layout_ptr: *const c_void,
        virtual_key_code: u16,
        key_action: u16,
        modifier_key_state: u32,
        keyboard_type: u32,
        key_translate_options: u32,
        dead_key_state: *mut u32,
        max_string_length: usize,
        actual_string_length: *mut usize,
        unicode_string: *mut u16,
    ) -> i32;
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
    pub fn CGEventSourceCreate(state_id: i32) -> *mut c_void;
    pub fn CGEventCreate(source: *const c_void) -> CGEventRef;
    pub fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    pub fn CGEventSetLocation(event: CGEventRef, location: CGPoint);
    pub fn CGEventSetWindowLocation(event: CGEventRef, location: CGPoint);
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
    pub fn CGEventSetDoubleValueField(event: CGEventRef, field: u32, value: f64);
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
    pub fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    pub fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    pub fn AXUIElementGetPid(element: AXUIElementRef, pid: *mut i32) -> i32;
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
    pub fn AXUIElementCopyActionNames(element: AXUIElementRef, names: *mut CFArrayRef) -> i32;
    pub fn AXUIElementCopyElementAtPosition(
        application: AXUIElementRef,
        x: f32,
        y: f32,
        element: *mut AXUIElementRef,
    ) -> i32;
    pub fn AXUIElementSetMessagingTimeout(
        element: AXUIElementRef,
        timeout_in_seconds: f32,
    ) -> i32;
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

    let q_orig = q_trim.to_lowercase();
    let q_candidates: Vec<String> = expand_app_aliases(q_trim)
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect();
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
        let exact_owner = q_candidates.iter().any(|q| owner_l == *q || aliases.contains(q));
        let partial_owner = owner_l.contains(&q_orig)
            || q_orig.contains(&owner_l)
            || aliases
                .iter()
                .any(|a| !a.is_empty() && (a.contains(&q_orig) || q_orig.contains(a)));
        let partial_title = title_l.contains(&q_orig);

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

unsafe fn ax_attr_bool(elem: AXUIElementRef, attr: &str) -> Option<bool> {
    let val = ax_copy_attr(elem, attr);
    if val.is_null() {
        return None;
    }
    let out = if CFGetTypeID(val) == CFBooleanGetTypeID() {
        Some(CFBooleanGetValue(val))
    } else {
        None
    };
    CFRelease(val);
    out
}

unsafe fn ax_has_action(elem: AXUIElementRef, target_action: &str) -> bool {
    let mut names_ref: CFArrayRef = ptr::null();
    if AXUIElementCopyActionNames(elem, &mut names_ref) != 0 || names_ref.is_null() {
        return false;
    }
    let cnt = CFArrayGetCount(names_ref);
    let mut found = false;
    for i in 0..cnt {
        let item = CFArrayGetValueAtIndex(names_ref, i);
        if cfstr_to_string(item) == target_action {
            found = true;
            break;
        }
    }
    CFRelease(names_ref);
    found
}

/// Returns true if an AX element is a protected password/secure text field.
/// Secure fields and their entire subtrees are strictly excluded from reading, listing, and actuation.
pub unsafe fn is_secure_ax_element(elem: AXUIElementRef, raw_role: &str) -> bool {
    if elem.is_null() {
        return false;
    }
    raw_role == "AXSecureTextField" || ax_attr_str(elem, "AXSubrole") == "AXSecureTextField"
}

unsafe fn extract_descendant_text(elem: AXUIElementRef, max_depth: usize) -> String {
    unsafe fn walk_txt(el: AXUIElementRef, depth: usize, max_depth: usize, visited: &mut usize) -> String {
        if el.is_null() || depth > max_depth || *visited >= 36 {
            return String::new();
        }
        *visited += 1;
        let r = ax_attr_str(el, "AXRole");
        if is_secure_ax_element(el, &r) {
            return String::new();
        }
        for attr in ["AXTitle", "AXDescription", "AXValue", "AXFilename"] {
            let s = ax_attr_str(el, attr).trim().to_string();
            if !s.is_empty() {
                return s;
            }
        }
        let ch_ref = ax_copy_attr(el, "AXChildren");
        if ch_ref.is_null() {
            return String::new();
        }
        let cnt = CFArrayGetCount(ch_ref).min(12);
        let mut found = String::new();
        for i in 0..cnt {
            let ch = CFArrayGetValueAtIndex(ch_ref, i);
            let t = walk_txt(ch, depth + 1, max_depth, visited);
            if !t.is_empty() {
                found = t;
                break;
            }
        }
        CFRelease(ch_ref);
        found
    }
    let mut visited = 0usize;
    walk_txt(elem, 0, max_depth, &mut visited)
}

pub fn ax_focused_app_pid() -> Option<u32> {
    unsafe {
        let sys = AXUIElementCreateSystemWide();
        if sys.is_null() {
            return None;
        }
        let app_el = ax_copy_attr(sys, "AXFocusedApplication");
        CFRelease(sys);
        if app_el.is_null() {
            return None;
        }
        let mut pid: i32 = 0;
        let rc = AXUIElementGetPid(app_el, &mut pid);
        CFRelease(app_el);
        if rc == 0 && pid > 0 {
            Some(pid as u32)
        } else {
            None
        }
    }
}

pub fn activate_pid_window(pid: u32, window_id: u64, bounds: Option<Bounds>) -> bool {
    if pid == 0 {
        return false;
    }
    let _pool = AutoReleasePool::new();
    let mut ok = false;
    let eff_wid = if window_id > 0 {
        window_id as u32
    } else {
        pid_windows_snapshot(pid)
            .first()
            .map(|(w, _)| *w as u32)
            .unwrap_or(0)
    };
    if eff_wid > 0 && skylight::set_front_process_window(pid, eff_wid) {
        ok = true;
    }
    unsafe {
        let app: *mut Object = msg_send![
            class!(NSRunningApplication),
            runningApplicationWithProcessIdentifier: pid as i32
        ];
        if !app.is_null() {
            // NSApplicationActivateAllWindows (1) | NSApplicationActivateIgnoringOtherApps (2) = 3
            let activated: BOOL = msg_send![app, activateWithOptions: 3usize];
            if activated == objc::runtime::YES {
                ok = true;
            }
        }
        let ax_app = AXUIElementCreateApplication(pid as i32);
        if !ax_app.is_null() {
            if ax_set_attr(ax_app, "AXFrontmost", kCFBooleanTrue) == 0 {
                ok = true;
            }
            let ax_win = find_ax_window(ax_app, window_id, bounds);
            if !ax_win.is_null() {
                let _ = ax_set_attr(ax_win, "AXMain", kCFBooleanTrue);
                let _ = ax_perform(ax_win, "AXRaise");
                CFRelease(ax_win);
                ok = true;
            }
            CFRelease(ax_app);
        }
    }
    ok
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
        let mut wid: u32 = 0;
        let has_wid = _AXUIElementGetWindow(el, &mut wid) == 0 && wid > 0;
        if window_id > 0 {
            if has_wid {
                if (wid as u64) == window_id {
                    matched = CFRetain(el);
                    break;
                }
                // Explicit different CGWindowID: never fall back to a sibling window.
                continue;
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
        } else if window_id == 0 && count == 1 {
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

unsafe fn collect_ax_windows_with_overlays(
    ax_app: AXUIElementRef,
    pid: u32,
    main_wid: u64,
    bounds: Option<Bounds>,
) -> (Vec<AXUIElementRef>, AXUIElementRef) {
    let ax_win = find_ax_window(ax_app, main_wid, bounds);
    let mut overlays: Vec<AXUIElementRef> = Vec::new();
    let wins_ref = ax_copy_attr(ax_app, "AXWindows");
    if wins_ref.is_null() {
        return (overlays, ax_win);
    }
    let snap = pid_windows_snapshot(pid);
    let main_pos = snap.iter().position(|(w, _)| *w == main_wid);
    let main_area = bounds.map(|b| b.area().max(1.0)).unwrap_or(900_000.0);
    let cnt = CFArrayGetCount(wins_ref);
    for i in 0..cnt {
        let el = CFArrayGetValueAtIndex(wins_ref, i);
        if el.is_null() || el == ax_win {
            continue;
        }
        let mut w_id: u32 = 0;
        let has_wid = _AXUIElementGetWindow(el, &mut w_id) == 0 && w_id > 0;
        if has_wid && (w_id as u64) == main_wid {
            continue;
        }
        let subrole = ax_attr_str(el, "AXSubrole");
        let title = ax_attr_str(el, "AXTitle");
        let is_standard_doc_win = subrole == "AXStandardWindow" && !title.trim().is_empty();
        if is_standard_doc_win {
            continue;
        }
        let in_front_of_main = has_wid
            && snap
                .iter()
                .position(|(w, _)| *w == (w_id as u64))
                .map(|pos| pos < main_pos.unwrap_or(usize::MAX))
                .unwrap_or(false);
        let is_transient_panel = matches!(
            subrole.as_str(),
            "AXPopover" | "AXDialog" | "AXSystemDialog" | "AXFloatingWindow" | "AXSheet"
        ) || ax_attr_rect(el)
            .map(|(_, _, rw, rh)| rw >= 24.0 && rh >= 24.0 && (rw * rh) < main_area * 0.55)
            .unwrap_or(false);
        if in_front_of_main && is_transient_panel {
            overlays.push(CFRetain(el));
        }
    }
    CFRelease(wins_ref);
    (overlays, ax_win)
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
    let mut collected: Vec<(bool, UiElement)> = Vec::new();
    let mut seen_keys: HashSet<(String, String, i32, i32)> = HashSet::new();
    let mut interactive_count: usize = 0;
    let mut visited: usize = 0;

    unsafe {
        let ax_app = AXUIElementCreateApplication(pid as i32);
        if ax_app.is_null() {
            return Vec::new();
        }
        let _ = AXUIElementSetMessagingTimeout(ax_app, 1.5);
        ensure_process_ax_enabled(pid, ax_app);
        let (overlays, ax_win) =
            collect_ax_windows_with_overlays(ax_app, pid, window_id, Some(bounds));
        if !ax_win.is_null() {
            flush_pending_web_updates(pid, ax_app, ax_win);
        }
        if !overlays.is_empty() || !ax_win.is_null() {
            struct WalkCtx<'a> {
                bounds: Bounds,
                win_area: f64,
                include_static_text: bool,
                collected: &'a mut Vec<(bool, UiElement)>,
                seen: &'a mut HashSet<(String, String, i32, i32)>,
                interactive_count: &'a mut usize,
                visited: &'a mut usize,
            }

            unsafe fn walk(
                elem: AXUIElementRef,
                depth: usize,
                logical_depth: usize,
                in_overlay: bool,
                ctx: &mut WalkCtx<'_>,
            ) {
                if *ctx.visited >= 2500 || depth > 36 || logical_depth > 18 || elem.is_null() {
                    return;
                }
                *ctx.visited += 1;

                let raw_role = ax_attr_str(elem, "AXRole");
                if is_skip_scan_role(&raw_role) || is_secure_ax_element(elem, &raw_role) {
                    return;
                }

                let rect = ax_attr_rect(elem);
                let wx = ctx.bounds.x as f64;
                let wy = ctx.bounds.y as f64;
                let ww = ctx.bounds.width.max(1) as f64;
                let wh = ctx.bounds.height.max(1) as f64;

                let is_overlay_node = in_overlay
                    || matches!(
                        raw_role.as_str(),
                        "AXPopover" | "AXSheet" | "AXDialog" | "AXMenu"
                    );
                if depth > 0 && !is_overlay_node {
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

                let mut is_named_or_emitted = false;
                if depth > 0 {
                    if let Some((rx, ry, rw, rh)) = rect {
                        let is_file_item = matches!(raw_role.as_str(), "AXGroup" | "AXImage")
                            && rw <= 260.0
                            && rh <= 220.0
                            && ax_has_action(elem, "AXOpen");
                        let is_inter = is_actionable_role(&raw_role)
                            || is_editable_role(&raw_role)
                            || raw_role == "AXSlider"
                            || is_file_item;
                        let is_static = ctx.include_static_text && raw_role == "AXStaticText";
                        if (is_inter || is_static) && rw >= 6.0 && rh >= 6.0 {
                            let area_ratio = (rw * rh) / ctx.win_area;
                            if area_ratio < 0.85 || is_editable_role(&raw_role) {
                                let title = ax_attr_str(elem, "AXTitle").trim().to_string();
                                let desc = ax_attr_str(elem, "AXDescription").trim().to_string();
                                let val_raw = ax_attr_str(elem, "AXValue").trim().to_string();
                                let val: String = val_raw.chars().take(100).collect();
                                let placeholder =
                                    ax_attr_str(elem, "AXPlaceholderValue").trim().to_string();
                                let help_txt = ax_attr_str(elem, "AXHelp").trim().to_string();

                                let mut label = if !title.is_empty() {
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

                                if label.is_empty()
                                    && (matches!(raw_role.as_str(), "AXRow" | "AXCell")
                                        || is_file_item)
                                {
                                    label = extract_descendant_text(elem, 3);
                                }

                                if !label.is_empty()
                                    || !val.is_empty()
                                    || (is_inter && rw <= 120.0 && rh <= 80.0)
                                {
                                    is_named_or_emitted = true;
                                    let gx = rx.round() as i32;
                                    let gy = ry.round() as i32;
                                    let gw = rw.round() as i32;
                                    let gh = rh.round() as i32;
                                    let lx = gx - ctx.bounds.x;
                                    let ly = gy - ctx.bounds.y;
                                    let lw = gw.max(1);
                                    let lh = gh.max(1);
                                    let short_role = if is_file_item {
                                        "FileItem".to_string()
                                    } else {
                                        short_role_name(&raw_role)
                                    };
                                    let key = (short_role.clone(), label.clone(), lx / 10, ly / 10);
                                    if ctx.seen.insert(key) {
                                        if is_inter {
                                            *ctx.interactive_count += 1;
                                        }
                                        let enabled = ax_attr_bool(elem, "AXEnabled");
                                        let selected = ax_attr_bool(elem, "AXSelected");
                                        ctx.collected.push((
                                            is_overlay_node,
                                            UiElement {
                                                id: 0,
                                                role: short_role,
                                                raw_role: raw_role.clone(),
                                                label,
                                                value: val,
                                                bounds: Bounds {
                                                    x: lx,
                                                    y: ly,
                                                    width: lw,
                                                    height: lh,
                                                },
                                                center: Point {
                                                    x: lx + lw / 2,
                                                    y: ly + lh / 2,
                                                },
                                                screen_bounds: Bounds {
                                                    x: gx,
                                                    y: gy,
                                                    width: gw,
                                                    height: gh,
                                                },
                                                screen_center: Point {
                                                    x: gx + gw / 2,
                                                    y: gy + gh / 2,
                                                },
                                                token: String::new(),
                                                enabled,
                                                selected,
                                                actions: Vec::new(),
                                            },
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }

                // Anonymous layout wrappers in Chromium/Electron DOM trees do not spend logical depth.
                let is_anon_wrapper = !is_named_or_emitted
                    && matches!(
                        raw_role.as_str(),
                        "AXGroup" | "AXScrollArea" | "AXSplitGroup" | "AXLayoutArea" | "AXGenericElement"
                    );
                let next_logical = if is_anon_wrapper {
                    logical_depth
                } else {
                    logical_depth + 1
                };

                let children_ref = ax_copy_attr(elem, "AXChildren");
                if !children_ref.is_null() {
                    let cnt = CFArrayGetCount(children_ref);
                    // Always prioritize AXPopover / AXSheet / AXDialog / AXMenu children at any depth
                    let mut priority_children: Vec<AXUIElementRef> = Vec::new();
                    let mut normal_children: Vec<AXUIElementRef> = Vec::new();
                    for i in 0..cnt {
                        let ch = CFArrayGetValueAtIndex(children_ref, i);
                        if ch.is_null() {
                            continue;
                        }
                        let r = ax_attr_str(ch, "AXRole");
                        if matches!(
                            r.as_str(),
                            "AXPopover" | "AXSheet" | "AXDialog" | "AXMenu"
                        ) {
                            priority_children.push(ch);
                        } else {
                            normal_children.push(ch);
                        }
                    }
                    for ch in priority_children.into_iter().chain(normal_children) {
                        if *ctx.visited >= 2500 {
                            break;
                        }
                        walk(ch, depth + 1, next_logical, is_overlay_node, ctx);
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
            for &ov in &overlays {
                walk(ov, 0, 0, true, &mut ctx);
            }
            if !ax_win.is_null() {
                walk(ax_win, 0, 0, false, &mut ctx);
            }
            for ov in overlays {
                CFRelease(ov);
            }
            if !ax_win.is_null() {
                CFRelease(ax_win);
            }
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

    collected.sort_by_key(|(is_ov, e)| (!*is_ov, e.bounds.y / 14, e.bounds.x));
    let mut out: Vec<UiElement> = collected
        .into_iter()
        .take(max_elements.max(1))
        .map(|(_, e)| e)
        .collect();
    for (idx, item) in out.iter_mut().enumerate() {
        item.id = idx + 1;
    }
    out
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
        let _ = AXUIElementSetMessagingTimeout(ax_app, 1.5);
        ensure_process_ax_enabled(pid, ax_app);
        let (overlays, ax_win) =
            collect_ax_windows_with_overlays(ax_app, pid, window_id, bounds);
        if overlays.is_empty() && ax_win.is_null() {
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

        unsafe fn walk_hit(
            elem: AXUIElementRef,
            chain: &mut Vec<AXUIElementRef>,
            depth: usize,
            in_overlay: bool,
            st: &mut HitState,
        ) {
            if st.visited >= 1600 || depth > 28 || elem.is_null() {
                return;
            }
            st.visited += 1;

            let raw_role = ax_attr_str(elem, "AXRole");
            let next_overlay = in_overlay
                || matches!(
                    raw_role.as_str(),
                    "AXPopover" | "AXSheet" | "AXDialog" | "AXMenu"
                );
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
                    } else if depth > 0 && !next_overlay {
                        return;
                    }
                }
            }

            chain.push(elem);
            if contains
                && (area < st.best_area - 1.0
                    || ((area - st.best_area).abs() <= 1.0 && depth > st.best_depth))
            {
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
                    if st.visited >= 1600 {
                        break;
                    }
                    let ch = CFArrayGetValueAtIndex(children_ref, i);
                    if !ch.is_null() {
                        walk_hit(ch, chain, depth + 1, next_overlay, st);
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

        // O(1) direct AX hit-test fast path: resolves deep Chromium/Electron WebUI popups
        // and dense multi-tab browser windows without exhausting top-down tree traversal budgets.
        let mut direct_hit: AXUIElementRef = ptr::null();
        if AXUIElementCopyElementAtPosition(ax_app, gx as f32, gy as f32, &mut direct_hit) == 0
            && !direct_hit.is_null()
        {
            let hit_wid = ax_element_window_id(direct_hit);
            let wid_ok = window_id == 0
                || !overlays.is_empty()
                || hit_wid.map(|w| w as u64 == window_id).unwrap_or(true);
            if wid_ok {
                let mut rev_chain: Vec<AXUIElementRef> = Vec::with_capacity(6);
                let mut cur = direct_hit;
                let mut hit_secure = false;
                for _ in 0..6 {
                    if cur.is_null() {
                        break;
                    }
                    let r = ax_attr_str(cur, "AXRole");
                    if is_secure_ax_element(cur, &r) {
                        hit_secure = true;
                        break;
                    }
                    if r == "AXApplication" {
                        break;
                    }
                    let next_parent = ax_copy_attr(cur, "AXParent");
                    rev_chain.push(cur);
                    cur = next_parent;
                }
                if !cur.is_null() {
                    CFRelease(cur);
                }
                if hit_secure {
                    for e in rev_chain {
                        CFRelease(e);
                    }
                } else {
                    rev_chain.reverse();
                    st.best_chain = rev_chain;
                }
            } else {
                CFRelease(direct_hit);
            }
        }

        if st.best_chain.is_empty() {
            let mut chain = Vec::new();
            for &ov in &overlays {
                walk_hit(ov, &mut chain, 0, true, &mut st);
            }
            if st.best_chain.is_empty() && !ax_win.is_null() {
                walk_hit(ax_win, &mut chain, 0, false, &mut st);
            }
        }

        let max_control_area = 36_000.0;
        let max_row_cell_area = 16_000.0;
        let mut ok = false;
        if !st.best_chain.is_empty() {
            let take_n = st.best_chain.len().min(5);
            let candidates: Vec<AXUIElementRef> = st.best_chain[st.best_chain.len() - take_n..]
                .iter()
                .rev()
                .copied()
                .collect();

            for &el in candidates.iter().take(3) {
                let role = ax_attr_str(el, "AXRole");
                if is_editable_role(&role) {
                    let _ = ax_set_attr(el, "AXFocused", kCFBooleanTrue);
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
                // Only trigger AXPress on tightly-bounded genuine actionable controls;
                // never swallow coordinate clicks on large canvas / layout containers.
                let mut ordered: Vec<AXUIElementRef> = Vec::new();
                for &el in &candidates {
                    let role = ax_attr_str(el, "AXRole");
                    if is_actionable_role(&role) {
                        let limit = if matches!(role.as_str(), "AXRow" | "AXCell") {
                            max_row_cell_area
                        } else {
                            max_control_area
                        };
                        let within_control_size = ax_attr_rect(el)
                            .map(|(_, _, rw, rh)| rw > 0.0 && rh > 0.0 && (rw * rh) <= limit)
                            .unwrap_or(false);
                        if within_control_size {
                            ordered.push(el);
                        }
                    }
                }
                'outer: for &el in &ordered {
                    if clicks >= 2 && ax_has_action(el, "AXOpen") && ax_perform(el, "AXOpen") == 0 {
                        ok = true;
                        break 'outer;
                    }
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
                    if clicks == 1
                        && ax_has_action(el, "AXOpen")
                        && ax_set_attr(el, "AXSelected", kCFBooleanTrue) == 0
                    {
                        ok = true;
                        break 'outer;
                    }
                }
            }
        }

        for el in st.best_chain {
            CFRelease(el);
        }
        for ov in overlays {
            CFRelease(ov);
        }
        if !ax_win.is_null() {
            if ok {
                flush_pending_web_updates(pid, ax_app, ax_win);
            }
            CFRelease(ax_win);
        }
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
        let _ = AXUIElementSetMessagingTimeout(ax_app, 1.5);
        ensure_process_ax_enabled(pid, ax_app);
        let mut target_el: AXUIElementRef = ptr::null();
        let focused = ax_copy_attr(ax_app, "AXFocusedUIElement");
        if !focused.is_null() {
            // Guard: only trust AXFocusedUIElement if it belongs to the exact requested window_id.
            let same_window = if window_id == 0 {
                true
            } else {
                ax_element_window_id(focused).map(|w| w as u64 == window_id).unwrap_or(false)
            };
            let focused_role = ax_attr_str(focused, "AXRole");
            if same_window
                && !is_secure_ax_element(focused, &focused_role)
                && is_editable_role(&focused_role)
            {
                target_el = focused;
            } else {
                CFRelease(focused);
            }
        }

        if target_el.is_null() {
            let ax_win = find_ax_window(ax_app, window_id, bounds);
            if !ax_win.is_null() {
                unsafe fn find_edit(el: AXUIElementRef, depth: usize, visited: &mut usize) -> AXUIElementRef {
                    if *visited >= 300 || depth > 14 || el.is_null() {
                        return ptr::null();
                    }
                    *visited += 1;
                    let r = ax_attr_str(el, "AXRole");
                    if is_secure_ax_element(el, &r) {
                        return ptr::null();
                    }
                    if is_editable_role(&r) {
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
            let role = ax_attr_str(target_el, "AXRole");
            let before_val = ax_attr_str(target_el, "AXValue");
            let cf_txt = cfstr(text);
            if !cf_txt.is_null() {
                if ax_set_attr(target_el, "AXSelectedText", cf_txt) == 0 {
                    ok = true;
                } else {
                    let combined = format!("{before_val}{text}");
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
            // Post-write readback confirmation (never trust bare AXWebArea echo without value change).
            if ok && role != "AXWebArea" && !text.is_empty() {
                let after_val = ax_attr_str(target_el, "AXValue");
                if after_val == before_val && !after_val.contains(text) {
                    ok = false;
                }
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

static PID_WINDOWS_CACHE: OnceLock<Mutex<HashMap<u32, (Instant, Vec<(u64, Bounds)>)>>> =
    OnceLock::new();
static LAST_MOUSE_BY_WIN: OnceLock<Mutex<HashMap<u64, (f64, f64)>>> = OnceLock::new();
static ACTIVE_DRAG_TARGET: OnceLock<Mutex<HashMap<u32, (u64, Option<Bounds>)>>> = OnceLock::new();
static BG_KEY_PRIMED_WIN: OnceLock<Mutex<HashMap<u32, (u32, u64, Instant)>>> = OnceLock::new();

/// Prime a background window's in-process key/active state without raising Z-order,
/// stealing OS foreground focus, moving the physical mouse, or injecting any phantom UI click.
unsafe fn ensure_background_key_window(pid: u32, eff_wid: u64) {
    if pid == 0 || eff_wid == 0 {
        return;
    }
    let front_pid = crate::macos::active_app().pid;
    if front_pid == pid {
        return;
    }
    let map = BG_KEY_PRIMED_WIN.get_or_init(|| Mutex::new(HashMap::new()));
    let now = Instant::now();
    if let Ok(mut guard) = map.lock() {
        if let Some(&(prev_front, prev_wid, ts)) = guard.get(&pid) {
            if prev_front == front_pid
                && prev_wid == eff_wid
                && now.duration_since(ts) < Duration::from_millis(1500)
            {
                return;
            }
        }
        guard.insert(pid, (front_pid, eff_wid, now));
    }

    let _ = skylight::prime_window_key_fast(pid, eff_wid as u32);

    let _pool = AutoReleasePool::new();
    let ns_ev: *mut Object = msg_send![
        class!(NSEvent),
        otherEventWithType: 13usize
        location: CGPoint { x: 0.0, y: 0.0 }
        modifierFlags: 0usize
        timestamp: 0.0f64
        windowNumber: eff_wid as isize
        context: ptr::null::<Object>()
        subtype: 1isize
        data1: 0isize
        data2: 0isize
    ];
    if !ns_ev.is_null() {
        let cg_ev: CGEventRef = msg_send![ns_ev, CGEvent];
        if !cg_ev.is_null() {
            skylight::post_event_to_pid(pid, cg_ev, false);
        }
    }
}

fn pid_windows_snapshot(pid: u32) -> Vec<(u64, Bounds)> {
    if pid == 0 {
        return Vec::new();
    }
    let cache = PID_WINDOWS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let now = Instant::now();
    if let Ok(guard) = cache.lock() {
        if let Some((ts, wins)) = guard.get(&pid) {
            if now.duration_since(*ts) < Duration::from_millis(80) {
                return wins.clone();
            }
        }
    }
    let wins: Vec<(u64, Bounds)> = list_windows(true, 0)
        .into_iter()
        .filter(|w| w.pid == pid && w.bounds.width >= 24 && w.bounds.height >= 24)
        .map(|w| (w.window_id, w.bounds))
        .collect();
    if let Ok(mut guard) = cache.lock() {
        guard.insert(pid, (now, wins.clone()));
    }
    wins
}

pub fn pid_has_window_at(pid: u32, gx: f64, gy: f64) -> bool {
    pid_windows_snapshot(pid)
        .into_iter()
        .any(|(_, b)| b.contains(gx, gy))
}

fn resolve_pid_window_for_event(
    pid: u32,
    default_wid: u64,
    default_bounds: Option<Bounds>,
    gx: f64,
    gy: f64,
) -> (u64, Option<Bounds>) {
    let wins = pid_windows_snapshot(pid);
    if let Some(&(wid, b)) = wins.iter().find(|(_, b)| b.contains(gx, gy)) {
        return (wid, Some(b));
    }
    if default_bounds.is_some() {
        return (default_wid, default_bounds);
    }
    if default_wid > 0 {
        if let Some(&(_, b)) = wins.iter().find(|(w, _)| *w == default_wid) {
            return (default_wid, Some(b));
        }
    }
    (default_wid, default_bounds)
}

#[allow(clippy::too_many_arguments)]
pub fn post_mouse_to_pid(
    pid: u32,
    window_id: u64,
    bounds: Option<Bounds>,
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
    let is_down = matches!(
        event_type,
        K_CG_EVENT_LEFT_MOUSE_DOWN | K_CG_EVENT_RIGHT_MOUSE_DOWN | K_CG_EVENT_OTHER_MOUSE_DOWN
    );
    let is_drag = matches!(
        event_type,
        K_CG_EVENT_LEFT_MOUSE_DRAGGED | K_CG_EVENT_RIGHT_MOUSE_DRAGGED | K_CG_EVENT_OTHER_MOUSE_DRAGGED
    );
    let is_up = matches!(
        event_type,
        K_CG_EVENT_LEFT_MOUSE_UP | K_CG_EVENT_RIGHT_MOUSE_UP | K_CG_EVENT_OTHER_MOUSE_UP
    );

    let drag_map = ACTIVE_DRAG_TARGET.get_or_init(|| Mutex::new(HashMap::new()));
    let (eff_wid, eff_bounds) = if is_down {
        let resolved = resolve_pid_window_for_event(pid, window_id, bounds, gx, gy);
        if let Ok(mut g) = drag_map.lock() {
            g.insert(pid, resolved);
        }
        resolved
    } else if is_drag {
        let cached = drag_map.lock().ok().and_then(|g| g.get(&pid).copied());
        cached.unwrap_or_else(|| resolve_pid_window_for_event(pid, window_id, bounds, gx, gy))
    } else if is_up {
        let cached = drag_map.lock().ok().and_then(|mut g| g.remove(&pid));
        cached.unwrap_or_else(|| resolve_pid_window_for_event(pid, window_id, bounds, gx, gy))
    } else {
        resolve_pid_window_for_event(pid, window_id, bounds, gx, gy)
    };

    let (dx, dy) = {
        let map = LAST_MOUSE_BY_WIN.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(mut g) = map.lock() {
            let prev = g.insert(eff_wid, (gx, gy));
            if let Some((px, py)) = prev {
                ((gx - px).round() as i64, (gy - py).round() as i64)
            } else {
                (0, 0)
            }
        } else {
            (0, 0)
        }
    };

    let eff_click_state = if click_state > 0 {
        click_state
    } else if is_drag {
        1
    } else {
        0
    };
    let pressure = if is_down || is_drag { 1.0 } else { 0.0 };

    unsafe {
        if (is_down || event_type == K_CG_EVENT_MOUSE_MOVED) && eff_wid > 0 {
            ensure_background_key_window(pid, eff_wid);
        }
        let src = CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_PRIVATE);
        let ev = CGEventCreateMouseEvent(src, event_type, CGPoint { x: gx, y: gy }, cg_button);
        if !src.is_null() {
            CFRelease(src as CFTypeRef);
        }
        if ev.is_null() {
            return;
        }
        CGEventSetIntegerValueField(ev, K_CG_EVENT_SOURCE_USER_DATA, crate::safety::CUA_EVENT_TAG);
        if flags != 0 {
            CGEventSetFlags(ev, flags);
        }
        if eff_click_state > 0 {
            CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_CLICK_STATE, eff_click_state);
        }
        CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_DELTA_X, dx);
        CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_DELTA_Y, dy);
        CGEventSetDoubleValueField(ev, K_CG_MOUSE_EVENT_PRESSURE, pressure);
        if eff_wid > 0 {
            CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_WINDOW_NUMBER, eff_wid as i64);
            CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_WINDOW_UNDER_MOUSE_POINTER, eff_wid as i64);
            CGEventSetIntegerValueField(
                ev,
                K_CG_MOUSE_EVENT_WINDOW_UNDER_MOUSE_POINTER_THAT_CAN_HANDLE,
                eff_wid as i64,
            );
            if let Some(b) = eff_bounds {
                CGEventSetWindowLocation(
                    ev,
                    CGPoint {
                        x: gx - (b.x as f64),
                        y: gy - (b.y as f64),
                    },
                );
            }
        }
        skylight::post_event_to_pid(pid, ev, false);
        CFRelease(ev as CFTypeRef);
    }
}

/// Deliver a silent background hover/move event to `(pid, window_id)` at `(gx, gy)`.
/// Sends standard `kCGEventMouseMoved` for AppKit/Chromium/Electron, and for Qt (`is_qt_family`)
/// appends a zero-side-effect `OtherMouseDown`+`OtherMouseUp` (`cg_button = 6`, `Qt::ExtraButton4`)
/// so `QNSView::handleMouseEvent` synthesizes `QMouseEvent(MouseMove, NoButton)` + `QHoverEvent(HoverMove)`
/// in the background without moving the physical cursor, raising the window, or clicking Left/Right/Middle/Back/Forward.
pub fn post_hover_to_pid(
    pid: u32,
    window_id: u64,
    bounds: Option<Bounds>,
    gx: f64,
    gy: f64,
    flags: u64,
) {
    if pid == 0 {
        return;
    }
    post_mouse_to_pid(
        pid,
        window_id,
        bounds,
        K_CG_EVENT_MOUSE_MOVED,
        gx,
        gy,
        K_CG_MOUSE_BUTTON_LEFT,
        0,
        flags,
    );
    if is_qt_family(pid) {
        const QT_HOVER_EXTRA_BUTTON: u32 = 6; // Maps to Qt::ExtraButton4 (ignored by buttons/tabs/menus)
        post_mouse_to_pid(
            pid,
            window_id,
            bounds,
            K_CG_EVENT_OTHER_MOUSE_DOWN,
            gx,
            gy,
            QT_HOVER_EXTRA_BUTTON,
            1,
            flags,
        );
        post_mouse_to_pid(
            pid,
            window_id,
            bounds,
            K_CG_EVENT_OTHER_MOUSE_UP,
            gx,
            gy,
            QT_HOVER_EXTRA_BUTTON,
            1,
            flags,
        );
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
        CGEventSetIntegerValueField(ev, K_CG_EVENT_SOURCE_USER_DATA, crate::safety::CUA_EVENT_TAG);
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

#[allow(clippy::too_many_arguments)]
pub fn post_scroll_to_pid(
    pid: u32,
    window_id: u64,
    bounds: Option<Bounds>,
    gx: f64,
    gy: f64,
    clicks: i32,
    horizontal: i32,
    flags: u64,
) {
    if pid == 0 {
        return;
    }
    let (eff_wid, eff_bounds) = resolve_pid_window_for_event(pid, window_id, bounds, gx, gy);
    post_mouse_to_pid(
        pid,
        eff_wid,
        eff_bounds,
        K_CG_EVENT_MOUSE_MOVED,
        gx,
        gy,
        K_CG_MOUSE_BUTTON_LEFT,
        0,
        flags,
    );
    unsafe {
        let src = CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_PRIVATE);
        let ev = CGEventCreateScrollWheelEvent(
            src,
            K_CG_SCROLL_EVENT_UNIT_LINE,
            2,
            clicks,
            horizontal,
        );
        if !src.is_null() {
            CFRelease(src as CFTypeRef);
        }
        if !ev.is_null() {
            CGEventSetIntegerValueField(ev, K_CG_EVENT_SOURCE_USER_DATA, crate::safety::CUA_EVENT_TAG);
            CGEventSetLocation(ev, CGPoint { x: gx, y: gy });
            if flags != 0 {
                CGEventSetFlags(ev, flags);
            }
            if eff_wid > 0 {
                CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_WINDOW_NUMBER, eff_wid as i64);
                CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_WINDOW_UNDER_MOUSE_POINTER, eff_wid as i64);
                CGEventSetIntegerValueField(
                    ev,
                    K_CG_MOUSE_EVENT_WINDOW_UNDER_MOUSE_POINTER_THAT_CAN_HANDLE,
                    eff_wid as i64,
                );
                if let Some(b) = eff_bounds {
                    CGEventSetWindowLocation(
                        ev,
                        CGPoint {
                            x: gx - (b.x as f64),
                            y: gy - (b.y as f64),
                        },
                    );
                }
            }
            skylight::post_event_to_pid(pid, ev, false);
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
            CGEventSetIntegerValueField(ev, K_CG_EVENT_SOURCE_USER_DATA, crate::safety::CUA_EVENT_TAG);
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
    let (code, layer_flags) = resolve_key_stroke(key)
        .ok_or_else(|| format!("Unsupported key name on macOS: {key}"))?;
    let eff_flags = if down {
        flags | layer_flags | modifier_flag_for_name(key).unwrap_or(0)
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
        CGEventSetIntegerValueField(ev, K_CG_EVENT_SOURCE_USER_DATA, crate::safety::CUA_EVENT_TAG);
        if flags != 0 {
            CGEventSetFlags(ev, flags);
        }
        if let Some(ch) = unicode_char {
            let mut buf = [0u16; 2];
            let slice = ch.encode_utf16(&mut buf);
            CGEventKeyboardSetUnicodeString(ev, slice.len(), slice.as_ptr());
        }
        skylight::post_event_to_pid(pid, ev, true);
        CFRelease(ev as CFTypeRef);
    }
}

pub fn post_physical_key(keycode: u16, key_down: bool, flags: u64, unicode_char: Option<char>) {
    unsafe {
        let ev = CGEventCreateKeyboardEvent(ptr::null(), keycode, key_down);
        if ev.is_null() {
            return;
        }
        CGEventSetIntegerValueField(ev, K_CG_EVENT_SOURCE_USER_DATA, crate::safety::CUA_EVENT_TAG);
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

/// Build a character -> `(virtual_keycode, extra_modifier_flags)` table using a layout probe.
/// Main-keyboard codes are scanned before auxiliary/keypad codes across unshifted/Shift/Option layers
/// so keypad symbols never shadow shifted punctuation on ISO/AZERTY/QWERTZ layouts.
pub fn build_key_stroke_table<F>(probe: F) -> HashMap<char, (u16, u64)>
where
    F: Fn(u16, u32) -> Option<char>,
{
    const UC_SHIFT: u32 = 2; // (shiftKey >> 8) & 0xff
    const UC_OPTION: u32 = 8; // (optionKey >> 8) & 0xff
    let layers: [(u32, u64); 4] = [
        (0, 0),
        (UC_SHIFT, K_CG_EVENT_FLAG_MASK_SHIFT),
        (UC_OPTION, K_CG_EVENT_FLAG_MASK_ALTERNATE),
        (
            UC_SHIFT | UC_OPTION,
            K_CG_EVENT_FLAG_MASK_SHIFT | K_CG_EVENT_FLAG_MASK_ALTERNATE,
        ),
    ];
    let mut main_codes: Vec<u16> = (0u16..=50).collect();
    main_codes.push(93);
    main_codes.push(94);
    let aux_codes: Vec<u16> = (65u16..128).collect();

    let mut out = HashMap::new();
    for codes in [&main_codes, &aux_codes] {
        for &(uc_mod, cg_flags) in &layers {
            for &code in codes {
                let Some(ch) = probe(code, uc_mod) else {
                    continue;
                };
                if (ch as u32) < 0x20 {
                    continue;
                }
                let lower = ch.to_lowercase().next().unwrap_or(ch);
                out.entry(lower).or_insert((code, cg_flags));
            }
        }
    }
    out
}

#[derive(Default)]
struct CachedKeyboardLayout {
    layout_id: String,
    table: HashMap<char, (u16, u64)>,
    warmed: bool,
}

static KEYBOARD_LAYOUT_CACHE: OnceLock<Mutex<CachedKeyboardLayout>> = OnceLock::new();

fn keyboard_layout_cache() -> &'static Mutex<CachedKeyboardLayout> {
    KEYBOARD_LAYOUT_CACHE.get_or_init(|| Mutex::new(CachedKeyboardLayout::default()))
}

unsafe fn table_for_tis_source(source: CFTypeRef, kbd_type: u32) -> HashMap<char, (u16, u64)> {
    if source.is_null() {
        return HashMap::new();
    }
    let data_ptr = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData) as CFTypeRef;
    if data_ptr.is_null() || CFDataGetLength(data_ptr) <= 0 {
        return HashMap::new();
    }
    let layout_bytes = CFDataGetBytePtr(data_ptr) as *const c_void;
    if layout_bytes.is_null() {
        return HashMap::new();
    }
    const K_UC_KEY_ACTION_DOWN: u16 = 0;
    const K_UC_KEY_TRANSLATE_NO_DEAD_KEYS_MASK: u32 = 1;
    build_key_stroke_table(|code, uc_mod| {
        let mut dead: u32 = 0;
        let mut chars = [0u16; 4];
        let mut actual_len: usize = 0;
        let err = UCKeyTranslate(
            layout_bytes,
            code,
            K_UC_KEY_ACTION_DOWN,
            uc_mod,
            kbd_type,
            K_UC_KEY_TRANSLATE_NO_DEAD_KEYS_MASK,
            &mut dead,
            chars.len(),
            &mut actual_len,
            chars.as_mut_ptr(),
        );
        if err != 0 || actual_len != 1 {
            return None;
        }
        char::from_u32(chars[0] as u32)
    })
}

/// Safely warm/refresh the macOS Carbon keyboard layout cache on the main thread.
/// Never calls Carbon TIS APIs off the main thread (avoiding HIToolbox main-queue assertions).
pub fn warm_keyboard_layout_on_main() {
    let on_main = unsafe { libc::pthread_main_np() != 0 };
    if !on_main {
        return;
    }
    unsafe {
        let kbd_type = LMGetKbdType() as u32;
        let src = TISCopyCurrentKeyboardLayoutInputSource();
        if src.is_null() {
            return;
        }
        let id_ref = TISGetInputSourceProperty(src, kTISPropertyInputSourceID) as CFTypeRef;
        let id = cfstr_to_string(id_ref);
        if let Ok(cache) = keyboard_layout_cache().lock() {
            if cache.warmed && cache.layout_id == id && !cache.table.is_empty() {
                CFRelease(src);
                return;
            }
        }
        let mut next = table_for_tis_source(src, kbd_type);
        CFRelease(src);

        // Merge ASCII-capable layout fallback so CJK/Cyrillic IMEs still map Latin shortcuts (e.g. Cmd+C/Cmd+A).
        let ascii_src = TISCopyCurrentASCIICapableKeyboardLayoutInputSource();
        if !ascii_src.is_null() {
            for (k, v) in table_for_tis_source(ascii_src, kbd_type) {
                next.entry(k).or_insert(v);
            }
            CFRelease(ascii_src);
        }

        if let Ok(mut cache) = keyboard_layout_cache().lock() {
            cache.layout_id = id;
            cache.table = next;
            cache.warmed = true;
        }
    }
}

/// Resolve a key name to `(virtual_keycode, extra_layer_flags)` using the user's live
/// macOS keyboard layout for single-character keys (AZERTY/QWERTZ/ISO aware) and fixed
/// codes for named keys (`return`, `tab`, arrows, F-keys, modifiers).
pub fn resolve_key_stroke(key: &str) -> Option<(u16, u64)> {
    let trimmed = key.trim();
    let mut chars = trimmed.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        if (ch as u32) >= 0x20 {
            warm_keyboard_layout_on_main();
            let lower = ch.to_lowercase().next().unwrap_or(ch);
            if let Ok(cache) = keyboard_layout_cache().lock() {
                if let Some(&(code, flags)) = cache.table.get(&lower) {
                    return Some((code, flags));
                }
            }
        }
    }
    keycode_for_name(trimmed).map(|code| (code, 0))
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

// ---------------------------------------------------------------------------
// Native Menu Bar Operations (AXMenuBar)
// ---------------------------------------------------------------------------

pub fn ax_list_menus(pid: u32) -> Result<Vec<MenuItemInfo>, String> {
    if pid == 0 {
        return Err("Cannot list menus: invalid pid=0".into());
    }
    let mut items = Vec::new();
    unsafe {
        let ax_app = AXUIElementCreateApplication(pid as i32);
        if ax_app.is_null() {
            return Err(format!("Failed to attach AXUIElement for pid={pid}"));
        }
        let menu_bar = ax_copy_attr(ax_app, "AXMenuBar");
        if menu_bar.is_null() {
            CFRelease(ax_app);
            return Err("Application exposes no AXMenuBar".into());
        }

        unsafe fn walk_menu(
            menu_el: AXUIElementRef,
            prefix: &mut Vec<String>,
            depth: usize,
            out: &mut Vec<MenuItemInfo>,
        ) {
            if menu_el.is_null() || depth > 3 || out.len() >= 300 {
                return;
            }
            let ch_ref = ax_copy_attr(menu_el, "AXChildren");
            if ch_ref.is_null() {
                return;
            }
            let cnt = CFArrayGetCount(ch_ref);
            for i in 0..cnt {
                if out.len() >= 300 {
                    break;
                }
                let mi = CFArrayGetValueAtIndex(ch_ref, i);
                if mi.is_null() {
                    continue;
                }
                let title = ax_attr_str(mi, "AXTitle").trim().to_string();
                if title.is_empty() {
                    continue;
                }
                let enabled = ax_attr_bool(mi, "AXEnabled").unwrap_or(true);
                let cmd_char = ax_attr_str(mi, "AXMenuItemCmdChar").trim().to_string();
                prefix.push(title);

                // Check for submenu child
                let sub_ref = ax_copy_attr(mi, "AXChildren");
                let mut has_submenu = false;
                if !sub_ref.is_null() {
                    let scnt = CFArrayGetCount(sub_ref);
                    for j in 0..scnt {
                        let sub = CFArrayGetValueAtIndex(sub_ref, j);
                        if !sub.is_null() && ax_attr_str(sub, "AXRole") == "AXMenu" {
                            has_submenu = true;
                            walk_menu(sub, prefix, depth + 1, out);
                        }
                    }
                    CFRelease(sub_ref);
                }
                if !has_submenu {
                    out.push(MenuItemInfo {
                        path: prefix.clone(),
                        enabled,
                        shortcut: cmd_char,
                    });
                }
                prefix.pop();
            }
            CFRelease(ch_ref);
        }

        let top_ref = ax_copy_attr(menu_bar, "AXChildren");
        if !top_ref.is_null() {
            let cnt = CFArrayGetCount(top_ref);
            for i in 0..cnt {
                let mbi = CFArrayGetValueAtIndex(top_ref, i);
                if mbi.is_null() {
                    continue;
                }
                let mtitle = ax_attr_str(mbi, "AXTitle").trim().to_string();
                if mtitle.is_empty() || mtitle == "Apple" || mtitle == "" {
                    continue;
                }
                let sub_ref = ax_copy_attr(mbi, "AXChildren");
                if !sub_ref.is_null() {
                    let scnt = CFArrayGetCount(sub_ref);
                    let mut prefix = vec![mtitle];
                    for j in 0..scnt {
                        let sub = CFArrayGetValueAtIndex(sub_ref, j);
                        if !sub.is_null() && ax_attr_str(sub, "AXRole") == "AXMenu" {
                            walk_menu(sub, &mut prefix, 1, &mut items);
                        }
                    }
                    CFRelease(sub_ref);
                }
            }
            CFRelease(top_ref);
        }
        CFRelease(menu_bar);
        CFRelease(ax_app);
    }
    Ok(items)
}

pub fn ax_click_menu(pid: u32, menu_path: &[String]) -> Result<String, String> {
    if pid == 0 {
        return Err("Cannot click menu: invalid pid=0".into());
    }
    if menu_path.is_empty() {
        return Err("menu path must contain at least one menu item name".into());
    }
    unsafe {
        let ax_app = AXUIElementCreateApplication(pid as i32);
        if ax_app.is_null() {
            return Err(format!("Failed to attach AXUIElement for pid={pid}"));
        }
        let menu_bar = ax_copy_attr(ax_app, "AXMenuBar");
        if menu_bar.is_null() {
            CFRelease(ax_app);
            return Err("Application exposes no AXMenuBar".into());
        }

        let mut current_container: AXUIElementRef = CFRetain(menu_bar);
        let mut matched_titles: Vec<String> = Vec::new();
        let mut target_item: AXUIElementRef = ptr::null();

        for (seg_idx, seg) in menu_path.iter().enumerate() {
            let ch_ref = ax_copy_attr(current_container, "AXChildren");
            if ch_ref.is_null() {
                CFRelease(current_container);
                CFRelease(menu_bar);
                CFRelease(ax_app);
                return Err(format!("Menu container has no children at segment \"{seg}\""));
            }
            let cnt = CFArrayGetCount(ch_ref);
            let mut found: AXUIElementRef = ptr::null();
            let mut found_title = String::new();
            for i in 0..cnt {
                let el = CFArrayGetValueAtIndex(ch_ref, i);
                if el.is_null() {
                    continue;
                }
                let title = ax_attr_str(el, "AXTitle");
                if menu_segment_matches(&title, seg) {
                    found = CFRetain(el);
                    found_title = title.trim().to_string();
                    break;
                }
            }
            CFRelease(ch_ref);

            if found.is_null() {
                CFRelease(current_container);
                CFRelease(menu_bar);
                CFRelease(ax_app);
                return Err(format!(
                    "Menu segment \"{seg}\" not found (matched so far: {:?})",
                    matched_titles
                ));
            }
            matched_titles.push(found_title);

            if seg_idx + 1 == menu_path.len() {
                target_item = found;
                break;
            }

            // Descend into child AXMenu of the matched AXMenuBarItem / AXMenuItem
            let sub_ref = ax_copy_attr(found, "AXChildren");
            let mut next_menu: AXUIElementRef = ptr::null();
            if !sub_ref.is_null() {
                let scnt = CFArrayGetCount(sub_ref);
                for j in 0..scnt {
                    let sub = CFArrayGetValueAtIndex(sub_ref, j);
                    if !sub.is_null() && ax_attr_str(sub, "AXRole") == "AXMenu" {
                        next_menu = CFRetain(sub);
                        break;
                    }
                }
                CFRelease(sub_ref);
            }
            CFRelease(found);
            CFRelease(current_container);
            if next_menu.is_null() {
                CFRelease(menu_bar);
                CFRelease(ax_app);
                return Err(format!("Submenu not found under \"{}\"", matched_titles.join(" > ")));
            }
            current_container = next_menu;
        }

        CFRelease(current_container);
        CFRelease(menu_bar);

        if target_item.is_null() {
            CFRelease(ax_app);
            return Err("Menu target could not be resolved".into());
        }

        let enabled = ax_attr_bool(target_item, "AXEnabled").unwrap_or(true);
        if !enabled {
            CFRelease(target_item);
            CFRelease(ax_app);
            return Err(format!(
                "Menu item \"{}\" is currently disabled",
                matched_titles.join(" > ")
            ));
        }

        let rc = ax_perform(target_item, "AXPress");
        CFRelease(target_item);
        CFRelease(ax_app);

        if rc != 0 {
            return Err(format!(
                "AXPress failed (code={rc}) on menu item \"{}\"",
                matched_titles.join(" > ")
            ));
        }
        Ok(matched_titles.join(" > "))
    }
}

// ---------------------------------------------------------------------------
// Native Open / Import / Save File Dialog Automation (NSOpenPanel / NSSavePanel)
// ---------------------------------------------------------------------------

unsafe fn cf_array_from_elements(elems: &[AXUIElementRef]) -> CFArrayRef {
    CFArrayCreate(
        ptr::null(),
        elems.as_ptr(),
        elems.len() as isize,
        &kCFTypeArrayCallBacks as *const CFArrayCallBacks,
    )
}

unsafe fn find_descendants_by_role(
    root: AXUIElementRef,
    roles: &[&str],
    max_depth: usize,
    max_nodes: usize,
) -> Vec<AXUIElementRef> {
    let mut out = Vec::new();
    let mut visited = 0usize;
    unsafe fn walk(
        el: AXUIElementRef,
        roles: &[&str],
        depth: usize,
        max_depth: usize,
        max_nodes: usize,
        visited: &mut usize,
        out: &mut Vec<AXUIElementRef>,
    ) {
        if el.is_null() || depth > max_depth || *visited >= max_nodes {
            return;
        }
        *visited += 1;
        let r = ax_attr_str(el, "AXRole");
        if roles.iter().any(|&want| want == r) {
            out.push(CFRetain(el));
        }
        let ch_ref = ax_copy_attr(el, "AXChildren");
        if !ch_ref.is_null() {
            let cnt = CFArrayGetCount(ch_ref);
            for i in 0..cnt {
                if *visited >= max_nodes {
                    break;
                }
                let ch = CFArrayGetValueAtIndex(ch_ref, i);
                walk(ch, roles, depth + 1, max_depth, max_nodes, visited, out);
            }
            CFRelease(ch_ref);
        }
    }
    walk(root, roles, 0, max_depth, max_nodes, &mut visited, &mut out);
    out
}

unsafe fn release_all(elems: Vec<AXUIElementRef>) {
    for el in elems {
        if !el.is_null() {
            CFRelease(el);
        }
    }
}

unsafe fn find_file_panel_root(ax_app: AXUIElementRef, _window_id: u64) -> AXUIElementRef {
    let wins_ref = ax_copy_attr(ax_app, "AXWindows");
    if wins_ref.is_null() {
        return ptr::null();
    }
    let cnt = CFArrayGetCount(wins_ref);
    // Pass 1: Look for an AXSheet attached to any window of this app (e.g. Jianying/PS/Chrome import sheet)
    for i in 0..cnt {
        let w = CFArrayGetValueAtIndex(wins_ref, i);
        if w.is_null() {
            continue;
        }
        let sheets = find_descendants_by_role(w, &["AXSheet"], 2, 120);
        if let Some(&first_sheet) = sheets.first() {
            let retained = CFRetain(first_sheet);
            release_all(sheets);
            CFRelease(wins_ref);
            return retained;
        }
        release_all(sheets);
    }
    // Pass 2: Look for a standalone NSOpenPanel / NSSavePanel window (e.g. TextEdit "打开" / "Open" panel)
    for i in 0..cnt {
        let w = CFArrayGetValueAtIndex(wins_ref, i);
        if w.is_null() {
            continue;
        }
        let splits = find_descendants_by_role(w, &["AXSplitGroup"], 4, 240);
        let has_split = !splits.is_empty();
        release_all(splits);
        if !has_split {
            continue;
        }
        let pops = find_descendants_by_role(w, &["AXPopUpButton"], 6, 360);
        let has_pop = !pops.is_empty();
        release_all(pops);
        let confirm = find_confirm_button(w, None);
        let has_confirm = !confirm.is_null();
        if !confirm.is_null() {
            CFRelease(confirm);
        }
        let subrole = ax_attr_str(w, "AXSubrole");
        if has_pop || has_confirm || subrole == "AXDialog" {
            let retained = CFRetain(w);
            CFRelease(wins_ref);
            return retained;
        }
    }
    CFRelease(wins_ref);
    ptr::null()
}

unsafe fn panel_current_folder_name(panel: AXUIElementRef) -> String {
    let pops = find_descendants_by_role(panel, &["AXPopUpButton"], 5, 220);
    let mut best = String::new();
    for &p in &pops {
        let v = ax_attr_str(p, "AXValue").trim().to_string();
        if !v.is_empty() {
            best = v;
            break;
        }
        let t = ax_attr_str(p, "AXTitle").trim().to_string();
        if !t.is_empty() {
            best = t;
            break;
        }
    }
    release_all(pops);
    best
}

fn filename_matches_target(item_text: &str, target_name: &str) -> bool {
    let raw = item_text.trim();
    if raw.is_empty() {
        return false;
    }
    // Strip macOS Finder/VoiceOver size suffix like "clip_01.txt、18 字节" or "clip_01.txt, 18 bytes"
    let it = raw.split(['、', ',']).next().unwrap_or(raw).trim();
    if it.eq_ignore_ascii_case(target_name) {
        return true;
    }
    // macOS Finder/NSOpenPanel may hide filename extensions (e.g. "clip_01" for "clip_01.MP4")
    if let Some(stem) = std::path::Path::new(target_name)
        .file_stem()
        .and_then(|s| s.to_str())
    {
        if !stem.is_empty() && it.eq_ignore_ascii_case(stem) {
            return true;
        }
    }
    false
}

unsafe fn find_goto_text_field(panel: AXUIElementRef) -> AXUIElementRef {
    // On macOS 13–15+, Cmd+Shift+G opens either a child AXSheet or AXPopover/AXGroup containing an AXTextField / AXComboBox
    let sub_sheets = find_descendants_by_role(panel, &["AXSheet", "AXPopover"], 3, 150);
    for &sh in &sub_sheets {
        if sh == panel {
            continue;
        }
        let fields = find_descendants_by_role(sh, &["AXTextField", "AXComboBox"], 5, 160);
        if let Some(&f) = fields.first() {
            let ret = CFRetain(f);
            release_all(fields);
            release_all(sub_sheets);
            return ret;
        }
        release_all(fields);
    }
    release_all(sub_sheets);

    // Fallback: look for a focused AXTextField / AXComboBox inside panel (or its AXWindow)
    let fields = find_descendants_by_role(panel, &["AXTextField", "AXComboBox"], 6, 300);
    let mut fallback: AXUIElementRef = ptr::null();
    for &f in &fields {
        let subrole = ax_attr_str(f, "AXSubrole");
        if subrole == "AXSearchField" {
            continue;
        }
        if ax_attr_bool(f, "AXFocused") == Some(true) {
            let ret = CFRetain(f);
            release_all(fields);
            return ret;
        }
        let desc = ax_attr_str(f, "AXDescription").to_lowercase();
        let ph = ax_attr_str(f, "AXPlaceholderValue").to_lowercase();
        if desc.contains("folder") || desc.contains("文件夹") || desc.contains("path") || ph.contains("文件夹") || ph.contains("folder") {
            fallback = f;
        }
    }
    let ret = if !fallback.is_null() {
        CFRetain(fallback)
    } else {
        ptr::null()
    };
    release_all(fields);
    ret
}

unsafe fn find_file_outline(panel: AXUIElementRef) -> AXUIElementRef {
    // Distinguish main file-list AXOutline from the left sidebar AXOutline (sidebar sits on the far left and is narrow ~177px)
    let outlines = find_descendants_by_role(panel, &["AXOutline"], 16, 2200);
    let mut best: AXUIElementRef = ptr::null();
    let mut best_w = 0.0f64;
    let panel_x = ax_attr_rect(panel).map(|(x, _, _, _)| x).unwrap_or(0.0);
    for &ol in &outlines {
        if let Some((rx, _ry, rw, rh)) = ax_attr_rect(ol) {
            let is_sidebar = (rx - panel_x) < 60.0 && rw < 260.0;
            if !is_sidebar && rw >= 220.0 && rh >= 80.0 && rw > best_w {
                best = ol;
                best_w = rw;
            }
        }
    }
    let ret = if !best.is_null() {
        CFRetain(best)
    } else {
        ptr::null()
    };
    release_all(outlines);
    ret
}

unsafe fn find_file_icon_lists(panel: AXUIElementRef) -> (AXUIElementRef, AXUIElementRef) {
    // Returns (outer_collection_list, inner_section_list) for NSOpenPanel Icon/Grid View
    let lists = find_descendants_by_role(panel, &["AXList"], 16, 2200);
    let mut best_section: AXUIElementRef = ptr::null();
    let mut best_groups = 0isize;
    for &lv in &lists {
        let ch_ref = ax_copy_attr(lv, "AXChildren");
        if ch_ref.is_null() {
            continue;
        }
        let cnt = CFArrayGetCount(ch_ref);
        let mut gcnt = 0isize;
        for i in 0..cnt.min(60) {
            let ch = CFArrayGetValueAtIndex(ch_ref, i);
            if !ch.is_null() {
                let r = ax_attr_str(ch, "AXRole");
                if r == "AXGroup" || r == "AXImage" {
                    gcnt += 1;
                }
            }
        }
        CFRelease(ch_ref);
        if gcnt > best_groups {
            best_groups = gcnt;
            best_section = lv;
        }
    }
    if best_section.is_null() {
        release_all(lists);
        return (ptr::null(), ptr::null());
    }
    let parent = ax_copy_attr(best_section, "AXParent");
    let outer = if !parent.is_null() && ax_attr_str(parent, "AXRole") == "AXList" {
        parent
    } else {
        if !parent.is_null() {
            CFRelease(parent);
        }
        CFRetain(best_section)
    };
    let sec_ret = CFRetain(best_section);
    release_all(lists);
    (outer, sec_ret)
}

unsafe fn open_folder_by_name_in_panel(panel: AXUIElementRef, folder_name: &str) -> bool {
    // Try icon view AXGroup / AXImage first
    let items = find_descendants_by_role(panel, &["AXGroup", "AXRow"], 10, 900);
    let mut opened = false;
    for &it in &items {
        let txt = extract_descendant_text(it, 3);
        if filename_matches_target(&txt, folder_name) {
            if ax_has_action(it, "AXOpen") && ax_perform(it, "AXOpen") == 0 {
                opened = true;
                break;
            }
            // Check child AXImage with AXOpen
            let imgs = find_descendants_by_role(it, &["AXImage"], 2, 16);
            for &im in &imgs {
                if ax_has_action(im, "AXOpen") && ax_perform(im, "AXOpen") == 0 {
                    opened = true;
                    break;
                }
            }
            release_all(imgs);
            if opened {
                break;
            }
        }
    }
    release_all(items);
    opened
}

fn send_panel_key_to_pid(pid: u32, keycode: u16, flags: u64) {
    post_key_to_pid(pid, keycode, true, flags, None);
    thread::sleep(Duration::from_millis(18));
    post_key_to_pid(pid, keycode, false, flags, None);
}

unsafe fn find_confirm_button(panel: AXUIElementRef, confirm_label: Option<&str>) -> AXUIElementRef {
    let btns = find_descendants_by_role(panel, &["AXButton"], 6, 400);
    if let Some(lbl) = confirm_label {
        for &b in &btns {
            let t = ax_attr_str(b, "AXTitle");
            if menu_segment_matches(&t, lbl) {
                let ret = CFRetain(b);
                release_all(btns);
                return ret;
            }
        }
    }
    // Check AXDefaultButton attribute directly on panel first
    let def_btn = ax_copy_attr(panel, "AXDefaultButton");
    if !def_btn.is_null() {
        release_all(btns);
        return def_btn;
    }
    const DEFAULTS: &[&str] = &[
        "导入", "打开", "存储", "保存", "选择", "上传", "确定",
        "Open", "Import", "Choose", "Save", "Upload", "OK",
    ];
    for &want in DEFAULTS {
        for &b in &btns {
            let t = ax_attr_str(b, "AXTitle");
            if menu_segment_matches(&t, want) {
                let ret = CFRetain(b);
                release_all(btns);
                return ret;
            }
        }
    }
    release_all(btns);
    ptr::null()
}

pub fn ax_drive_file_dialog(
    pid: u32,
    window_id: u64,
    target_dir: &str,
    basenames: &[String],
    select_folder: bool,
    save_as: &str,
    confirm: bool,
    confirm_label: Option<&str>,
) -> Result<FileDialogResult, String> {
    if pid == 0 {
        return Err("Cannot drive file dialog: invalid pid=0".into());
    }
    // Keep host app silently in its current Z-order; never pop the window to top
    unsafe {
        ensure_background_key_window(pid, window_id);
    }

    unsafe {
        let ax_app = AXUIElementCreateApplication(pid as i32);
        if ax_app.is_null() {
            return Err(format!("Failed to attach AXUIElement for pid={pid}"));
        }

        // Wait up to 2.5s for NSOpenPanel / NSSavePanel AXSheet or Dialog to appear
        let deadline = Instant::now() + Duration::from_millis(2500);
        let mut panel: AXUIElementRef = ptr::null();
        while Instant::now() < deadline {
            panel = find_file_panel_root(ax_app, window_id);
            if !panel.is_null() {
                break;
            }
            thread::sleep(Duration::from_millis(120));
        }
        if panel.is_null() {
            CFRelease(ax_app);
            return Err("No open/save file dialog (AXSheet/AXDialog) found for target application. Trigger File -> Open / Import first.".into());
        }

        let target_path = std::path::Path::new(target_dir);
        let target_dir_name = target_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();

        // Step 1: Navigate directory if needed (clipboard-free & IME-safe via AXValue injection)
        if !target_dir.is_empty() {
            let cur_loc = panel_current_folder_name(panel);
            let already_there = !target_dir_name.is_empty()
                && cur_loc.eq_ignore_ascii_case(&target_dir_name);
            if !already_there {
                send_panel_key_to_pid(
                    pid,
                    5,
                    K_CG_EVENT_FLAG_MASK_COMMAND | K_CG_EVENT_FLAG_MASK_SHIFT,
                );
                let mut goto_field: AXUIElementRef = ptr::null();
                let gf_deadline = Instant::now() + Duration::from_millis(1000);
                while Instant::now() < gf_deadline {
                    goto_field = find_goto_text_field(panel);
                    if !goto_field.is_null() {
                        break;
                    }
                    // Also check application-level focused element (macOS 14/15 Go-To popover may live as a separate panel window)
                    let focused = ax_copy_attr(ax_app, "AXFocusedUIElement");
                    if !focused.is_null() {
                        let r = ax_attr_str(focused, "AXRole");
                        if matches!(r.as_str(), "AXTextField" | "AXComboBox") {
                            goto_field = focused;
                            break;
                        }
                        CFRelease(focused);
                    }
                    thread::sleep(Duration::from_millis(80));
                }

                if !goto_field.is_null() {
                    let cf_dir = cfstr(target_dir);
                    if !cf_dir.is_null() {
                        let _ = ax_set_attr(goto_field, "AXValue", cf_dir);
                        CFRelease(cf_dir);
                    }
                    CFRelease(goto_field);
                    thread::sleep(Duration::from_millis(180));
                    send_panel_key_to_pid(pid, 36, 0);
                    thread::sleep(Duration::from_millis(320));
                    // On macOS Sequoia, Go-to-Folder autocomplete popover may take a second Return
                    let still_open = find_goto_text_field(panel);
                    if !still_open.is_null() {
                        CFRelease(still_open);
                        send_panel_key_to_pid(pid, 36, 0);
                        thread::sleep(Duration::from_millis(320));
                    }
                }

                // Wait for panel location to update
                let nav_deadline = Instant::now() + Duration::from_millis(1200);
                let mut arrived = false;
                while Instant::now() < nav_deadline {
                    let loc_now = panel_current_folder_name(panel);
                    if !target_dir_name.is_empty() && loc_now.eq_ignore_ascii_case(&target_dir_name) {
                        arrived = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }

                // Deterministic fallback for paths under ~/Desktop: Cmd+Shift+D + AXOpen subfolder steps
                if !arrived {
                    if let Ok(home) = std::env::var("HOME") {
                        let desktop_prefix = std::path::PathBuf::from(home).join("Desktop");
                        if let Ok(rel) = target_path.strip_prefix(&desktop_prefix) {
                            send_panel_key_to_pid(
                                pid,
                                2,
                                K_CG_EVENT_FLAG_MASK_COMMAND | K_CG_EVENT_FLAG_MASK_SHIFT,
                            );
                            thread::sleep(Duration::from_millis(450));
                            for comp in rel.components() {
                                if let Some(seg) = comp.as_os_str().to_str() {
                                    let _ = open_folder_by_name_in_panel(panel, seg);
                                    thread::sleep(Duration::from_millis(350));
                                }
                            }
                        }
                    }
                }
            }
        }

        // Step 2: Set Save-As filename if requested
        if !save_as.is_empty() {
            let fields = find_descendants_by_role(panel, &["AXTextField"], 5, 250);
            for &f in &fields {
                if ax_attr_str(f, "AXSubrole") == "AXSearchField" {
                    continue;
                }
                let cf_name = cfstr(save_as);
                if !cf_name.is_null() {
                    let rc = ax_set_attr(f, "AXValue", cf_name);
                    CFRelease(cf_name);
                    if rc == 0 {
                        break;
                    }
                }
            }
            release_all(fields);
        }

        // Step 3: Select target files (or folder) cleanly
        let mut selected_files: Vec<String> = Vec::new();
        if !basenames.is_empty() && !select_folder {
            // For multi-file selection, List View (Cmd+2 -> AXOutline + AXSelectedRows) is 100% deterministic
            let mut outline = find_file_outline(panel);
            if outline.is_null() && basenames.len() > 1 {
                send_panel_key_to_pid(pid, 19, K_CG_EVENT_FLAG_MASK_COMMAND);
                thread::sleep(Duration::from_millis(380));
                outline = find_file_outline(panel);
            }

            if !outline.is_null() {
                let rows_ref = ax_copy_attr(outline, "AXRows");
                let mut matched_rows: Vec<AXUIElementRef> = Vec::new();
                if !rows_ref.is_null() {
                    let rcnt = CFArrayGetCount(rows_ref);
                    for i in 0..rcnt {
                        let row = CFArrayGetValueAtIndex(rows_ref, i);
                        if row.is_null() {
                            continue;
                        }
                        let txt = extract_descendant_text(row, 4);
                        if let Some(matched_name) = basenames
                            .iter()
                            .find(|want| filename_matches_target(&txt, want))
                        {
                            matched_rows.push(CFRetain(row));
                            if !selected_files.contains(matched_name) {
                                selected_files.push(matched_name.clone());
                            }
                        }
                    }
                    CFRelease(rows_ref);
                }

                if !matched_rows.is_empty() {
                    let _ = ax_set_attr(outline, "AXFocused", kCFBooleanTrue);
                    thread::sleep(Duration::from_millis(80));
                    let cf_arr = cf_array_from_elements(&matched_rows);
                    if !cf_arr.is_null() {
                        let _ = ax_set_attr(outline, "AXSelectedRows", cf_arr);
                        CFRelease(cf_arr);
                    }
                    // Verify actual selected count; if outline rejected bulk array, set AXSelected on each row
                    let mut actual_sel = 0usize;
                    let sel_check = ax_copy_attr(outline, "AXSelectedRows");
                    if !sel_check.is_null() {
                        actual_sel = CFArrayGetCount(sel_check).max(0) as usize;
                        CFRelease(sel_check);
                    }
                    if actual_sel < matched_rows.len() {
                        for &r in &matched_rows {
                            let _ = ax_set_attr(r, "AXSelected", kCFBooleanTrue);
                        }
                        let sel_check2 = ax_copy_attr(outline, "AXSelectedRows");
                        if !sel_check2.is_null() {
                            actual_sel = CFArrayGetCount(sel_check2).max(0) as usize;
                            CFRelease(sel_check2);
                        }
                    }
                    // Final fallback for contiguous multi-row selection: select first row then Shift+Down
                    if actual_sel < matched_rows.len() && matched_rows.len() > 1 {
                        let first_arr = cf_array_from_elements(&matched_rows[0..1]);
                        if !first_arr.is_null() {
                            let _ = ax_set_attr(outline, "AXSelectedRows", first_arr);
                            CFRelease(first_arr);
                        }
                        thread::sleep(Duration::from_millis(80));
                        let steps = matched_rows.len() - 1;
                        for _ in 0..steps {
                            send_panel_key_to_pid(pid, 125, K_CG_EVENT_FLAG_MASK_SHIFT);
                            thread::sleep(Duration::from_millis(30));
                        }
                        thread::sleep(Duration::from_millis(120));
                        let sel_check3 = ax_copy_attr(outline, "AXSelectedRows");
                        if !sel_check3.is_null() {
                            actual_sel = CFArrayGetCount(sel_check3).max(0) as usize;
                            CFRelease(sel_check3);
                        }
                    }
                    if actual_sel > 0 && actual_sel < selected_files.len() {
                        selected_files.truncate(actual_sel);
                    }
                }
                release_all(matched_rows);
                CFRelease(outline);
            } else {
                // Icon/Grid view selection via outer & section AXList + AXSelectedChildren
                let (outer_list, section_list) = find_file_icon_lists(panel);
                if !section_list.is_null() {
                    let ch_ref = ax_copy_attr(section_list, "AXChildren");
                    let mut matched_groups: Vec<AXUIElementRef> = Vec::new();
                    if !ch_ref.is_null() {
                        let cnt = CFArrayGetCount(ch_ref);
                        for i in 0..cnt {
                            let g = CFArrayGetValueAtIndex(ch_ref, i);
                            if g.is_null() {
                                continue;
                            }
                            let txt = extract_descendant_text(g, 3);
                            if let Some(matched_name) = basenames
                                .iter()
                                .find(|want| filename_matches_target(&txt, want))
                            {
                                matched_groups.push(CFRetain(g));
                                if !selected_files.contains(matched_name) {
                                    selected_files.push(matched_name.clone());
                                }
                            }
                        }
                        CFRelease(ch_ref);
                    }
                    if !matched_groups.is_empty() {
                        let _ = ax_set_attr(outer_list, "AXFocused", kCFBooleanTrue);
                        let cf_arr = cf_array_from_elements(&matched_groups);
                        if !cf_arr.is_null() {
                            let _ = ax_set_attr(outer_list, "AXSelectedChildren", cf_arr);
                            let _ = ax_set_attr(section_list, "AXSelectedChildren", cf_arr);
                            CFRelease(cf_arr);
                        }
                        for &g in &matched_groups {
                            let _ = ax_set_attr(g, "AXSelected", kCFBooleanTrue);
                        }
                    }
                    release_all(matched_groups);
                    CFRelease(section_list);
                    if !outer_list.is_null() {
                        CFRelease(outer_list);
                    }
                }
            }
        }

        // Step 4: Confirm dialog if requested
        let mut confirmed = false;
        let mut button_clicked = String::new();
        if confirm {
            let btn = find_confirm_button(panel, confirm_label);
            if !btn.is_null() {
                button_clicked = ax_attr_str(btn, "AXTitle").trim().to_string();
                let wait_dl = Instant::now() + Duration::from_millis(600);
                while Instant::now() < wait_dl {
                    if ax_attr_bool(btn, "AXEnabled").unwrap_or(true) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(60));
                }
                if ax_perform(btn, "AXPress") == 0 {
                    confirmed = true;
                }
                CFRelease(btn);
                thread::sleep(Duration::from_millis(250));
            }
        }

        CFRelease(panel);
        CFRelease(ax_app);

        let selected_count = selected_files.len();
        if !basenames.is_empty() && !select_folder && selected_count == 0 {
            return Err(format!(
                "Navigated to \"{target_dir}\", but none of the requested files ({:?}) could be selected in the file dialog.",
                basenames
            ));
        }

        Ok(FileDialogResult {
            ok: true,
            directory: target_dir.to_string(),
            selected_count,
            selected_files,
            save_as: save_as.to_string(),
            confirmed,
            button_clicked: button_clicked.clone(),
            message: if confirmed {
                format!(
                    "已选择 {selected_count} 个文件并点击「{}」确认导入/打开",
                    if button_clicked.is_empty() { "确定" } else { &button_clicked }
                )
            } else {
                format!("已在文件对话框中选中 {selected_count} 个文件（confirm=false，尚未点击确认）")
            },
        })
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

// ---------------------------------------------------------------------------
// Process-lifetime Chromium / Electron / CEF AX enablement + web area flush
// ---------------------------------------------------------------------------

const K_AX_ERROR_ATTRIBUTE_UNSUPPORTED: i32 = -25205;
const AX_ENABLE_MAX_ATTEMPTS: u32 = 3;
const AX_ENABLE_REFUSED_BACKOFF_SECS: u64 = 3;
const AX_ENABLE_TIMEOUT_BACKOFF_SECS: u64 = 20;

type ProcessStartStamp = (u64, u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AxEnableState {
    Complete,
    NotNeeded,
    TimedOut { attempts: u32, at: Instant },
    Refused { prior_timeouts: u32, at: Instant },
}

#[derive(Debug, Clone, Copy)]
struct CachedAxEnablement {
    stamp: ProcessStartStamp,
    state: AxEnableState,
}

static AX_ENABLEMENT_CACHE: OnceLock<Mutex<HashMap<u32, CachedAxEnablement>>> = OnceLock::new();

fn ax_enablement_cache() -> &'static Mutex<HashMap<u32, CachedAxEnablement>> {
    AX_ENABLEMENT_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn process_start_stamp(pid: u32) -> Option<ProcessStartStamp> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let filled = libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            &mut info as *mut _ as *mut c_void,
            size,
        );
        if filled != size {
            return None;
        }
        Some((info.pbi_start_tvsec, info.pbi_start_tvusec))
    }
}

fn should_attempt_ax_enable(
    cached: Option<&CachedAxEnablement>,
    observed: Option<ProcessStartStamp>,
    now: Instant,
) -> Option<u32> {
    let (Some(c), Some(obs)) = (cached, observed) else {
        return Some(0);
    };
    if c.stamp != obs {
        return Some(0);
    }
    match c.state {
        AxEnableState::Complete | AxEnableState::NotNeeded => None,
        AxEnableState::TimedOut { attempts, at } => {
            if attempts < AX_ENABLE_MAX_ATTEMPTS
                && now.saturating_duration_since(at) >= Duration::from_secs(AX_ENABLE_TIMEOUT_BACKOFF_SECS)
            {
                Some(attempts)
            } else {
                None
            }
        }
        AxEnableState::Refused { prior_timeouts, at } => {
            if prior_timeouts < AX_ENABLE_MAX_ATTEMPTS
                && now.saturating_duration_since(at) >= Duration::from_secs(AX_ENABLE_REFUSED_BACKOFF_SECS)
            {
                Some(prior_timeouts)
            } else {
                None
            }
        }
    }
}

static QT_FAMILY_CACHE: OnceLock<Mutex<HashMap<u32, (ProcessStartStamp, bool)>>> = OnceLock::new();

pub fn is_qt_family(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let stamp = process_start_stamp(pid);
    let cache = QT_FAMILY_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(st) = stamp {
        if let Ok(g) = cache.lock() {
            if let Some(&(cached_st, val)) = g.get(&pid) {
                if cached_st == st {
                    return val;
                }
            }
        }
    }
    let detected = {
        let _pool = AutoReleasePool::new();
        let mut found = false;
        unsafe {
            let app: *mut Object = msg_send![
                class!(NSRunningApplication),
                runningApplicationWithProcessIdentifier: pid as i32
            ];
            if !app.is_null() {
                let name = nsstring_to_string(msg_send![app, localizedName]).to_lowercase();
                let bid = nsstring_to_string(msg_send![app, bundleIdentifier]).to_lowercase();
                if name.contains("videofusion")
                    || name.contains("jianying")
                    || bid.contains("com.lemon.lvpro")
                    || bid.contains("com.lemon.lvoverseas")
                {
                    found = true;
                } else {
                    let bundle_url: *mut Object = msg_send![app, bundleURL];
                    if !bundle_url.is_null() {
                        let path_obj: *mut Object = msg_send![bundle_url, path];
                        let path = nsstring_to_string(path_obj);
                        if !path.is_empty() {
                            let contents = std::path::Path::new(&path).join("Contents");
                            let fw = contents.join("Frameworks");
                            if fw.join("QtGui.framework").exists()
                                || fw.join("QtCore.framework").exists()
                                || contents.join("PlugIns/platforms/libqcocoa.dylib").exists()
                                || contents.join("Plugins/platforms/libqcocoa.dylib").exists()
                            {
                                found = true;
                            }
                        }
                    }
                }
            }
        }
        found
    };
    if let Some(st) = stamp {
        if let Ok(mut g) = cache.lock() {
            g.insert(pid, (st, detected));
        }
    }
    detected
}

fn is_chromium_or_cef_family(pid: u32) -> bool {
    let _pool = AutoReleasePool::new();
    unsafe {
        let app: *mut Object = msg_send![
            class!(NSRunningApplication),
            runningApplicationWithProcessIdentifier: pid as i32
        ];
        if app.is_null() {
            return false;
        }
        let name = nsstring_to_string(msg_send![app, localizedName]).to_lowercase();
        let bid = nsstring_to_string(msg_send![app, bundleIdentifier]).to_lowercase();
        const KNOWN: &[&str] = &[
            "chrome",
            "chromium",
            "edge",
            "arc",
            "brave",
            "opera",
            "vivaldi",
            "vscode",
            "com.microsoft.vscode",
            "electron",
            "cursor",
            "antigravity",
            "windsurf",
            "slack",
            "discord",
            "notion",
            "obsidian",
            "figma",
            "feishu",
            "lark",
            "dingtalk",
            "wework",
            "spotify",
        ];
        if KNOWN.iter().any(|k| name.contains(k) || bid.contains(k)) {
            return true;
        }
        let bundle_url: *mut Object = msg_send![app, bundleURL];
        if !bundle_url.is_null() {
            let path_obj: *mut Object = msg_send![bundle_url, path];
            let path = nsstring_to_string(path_obj);
            if !path.is_empty() {
                let fw = std::path::Path::new(&path).join("Contents").join("Frameworks");
                if fw.join("Electron Framework.framework").exists()
                    || fw.join("Chromium Embedded Framework.framework").exists()
                {
                    return true;
                }
            }
        }
    }
    false
}

unsafe fn ax_element_window_id(elem: AXUIElementRef) -> Option<u32> {
    if elem.is_null() {
        return None;
    }
    let mut wid: u32 = 0;
    if _AXUIElementGetWindow(elem, &mut wid) == 0 && wid > 0 {
        return Some(wid);
    }
    let win = ax_copy_attr(elem, "AXWindow");
    if win.is_null() {
        return None;
    }
    let mut w2: u32 = 0;
    let res = if _AXUIElementGetWindow(win, &mut w2) == 0 && w2 > 0 {
        Some(w2)
    } else {
        None
    };
    CFRelease(win);
    res
}

unsafe fn count_descendants_sample(elem: AXUIElementRef, depth: u32, cap: &mut u32) -> u32 {
    if depth == 0 || *cap == 0 || elem.is_null() {
        return 0;
    }
    let ch_ref = ax_copy_attr(elem, "AXChildren");
    if ch_ref.is_null() {
        return 0;
    }
    let cnt = CFArrayGetCount(ch_ref);
    let mut total = 0u32;
    for i in 0..cnt {
        if *cap == 0 {
            break;
        }
        let ch = CFArrayGetValueAtIndex(ch_ref, i);
        if !ch.is_null() {
            *cap -= 1;
            total += 1;
            total += count_descendants_sample(ch, depth - 1, cap);
        }
    }
    CFRelease(ch_ref);
    total
}

unsafe fn find_web_area_in(elem: AXUIElementRef, depth: u32, visits: &mut u32) -> AXUIElementRef {
    if depth == 0 || *visits == 0 || elem.is_null() {
        return ptr::null();
    }
    let ch_ref = ax_copy_attr(elem, "AXChildren");
    if ch_ref.is_null() {
        return ptr::null();
    }
    let cnt = CFArrayGetCount(ch_ref);
    let mut found: AXUIElementRef = ptr::null();
    for i in 0..cnt {
        if *visits == 0 || !found.is_null() {
            break;
        }
        let ch = CFArrayGetValueAtIndex(ch_ref, i);
        if ch.is_null() {
            continue;
        }
        *visits -= 1;
        let role = ax_attr_str(ch, "AXRole");
        if role == "AXMenuBar" {
            continue;
        }
        if role == "AXWebArea" {
            found = CFRetain(ch);
            break;
        }
        found = find_web_area_in(ch, depth - 1, visits);
    }
    CFRelease(ch_ref);
    found
}

unsafe fn probe_web_area_nodes(ax_app: AXUIElementRef) -> u32 {
    let mut visits = 300u32;
    let web = find_web_area_in(ax_app, 10, &mut visits);
    if web.is_null() {
        return 0;
    }
    let mut cap = 96u32;
    let n = count_descendants_sample(web, 4, &mut cap);
    CFRelease(web);
    n
}

fn is_pid_opted_in_chromium(pid: u32) -> bool {
    let Some(obs) = process_start_stamp(pid) else {
        return false;
    };
    ax_enablement_cache()
        .lock()
        .ok()
        .and_then(|g| g.get(&pid).copied())
        .map(|c| {
            c.stamp == obs
                && !matches!(
                    c.state,
                    AxEnableState::NotNeeded | AxEnableState::Refused { .. }
                )
        })
        .unwrap_or(false)
}

/// Enable Chromium/Electron/CEF accessibility trees on demand (`AXManualAccessibility`
/// with fallback to `AXEnhancedUserInterface`) keyed by `(pid, kernel_start_stamp)`.
unsafe fn ensure_process_ax_enabled(pid: u32, ax_app: AXUIElementRef) {
    let stamp = process_start_stamp(pid);
    let cached = ax_enablement_cache()
        .lock()
        .ok()
        .and_then(|g| g.get(&pid).copied());
    let now = Instant::now();
    let Some(prior_timeouts) = should_attempt_ax_enable(cached.as_ref(), stamp, now) else {
        return;
    };

    let rc_manual = ax_set_attr(ax_app, "AXManualAccessibility", kCFBooleanTrue);
    let (accepted, deferred, refused, not_needed) = if rc_manual == 0 {
        (true, false, false, false)
    } else if rc_manual != K_AX_ERROR_ATTRIBUTE_UNSUPPORTED {
        // Transient error: do not cache NotNeeded.
        return;
    } else if is_qt_family(pid) {
        // Qt's QCocoaAccessibility wakes on AXEnhancedUserInterface with no AXWebArea subtree.
        let _ = ax_set_attr(ax_app, "AXEnhancedUserInterface", kCFBooleanTrue);
        let pid_wids: HashSet<u64> = pid_windows_snapshot(pid)
            .into_iter()
            .map(|(w, _)| w)
            .collect();
        if let Ok(mut zmap) = zero_ax_cache().lock() {
            zmap.retain(|w, _| !pid_wids.contains(w));
        }
        if let Some(st) = stamp {
            if let Ok(mut g) = ax_enablement_cache().lock() {
                g.insert(
                    pid,
                    CachedAxEnablement {
                        stamp: st,
                        state: AxEnableState::Complete,
                    },
                );
            }
        }
        return;
    } else if !is_chromium_or_cef_family(pid) {
        (false, false, false, true)
    } else if ax_set_attr(ax_app, "AXEnhancedUserInterface", kCFBooleanTrue) == 0 {
        (true, false, false, false)
    } else if ax_attr_bool(ax_app, "AXEnhancedUserInterface") == Some(true) {
        (true, true, false, false)
    } else {
        (false, false, true, false)
    };

    let next_state = if not_needed {
        AxEnableState::NotNeeded
    } else if refused {
        AxEnableState::Refused {
            prior_timeouts,
            at: now,
        }
    } else if accepted {
        // Bounded poll (up to 800ms) for AXWebArea descendants to materialize, then settle briefly.
        let mut materialized = false;
        for step in 0..16 {
            let n = probe_web_area_nodes(ax_app);
            if n > 0 {
                if !deferred {
                    let _ = ax_set_attr(ax_app, "AXManualAccessibility", kCFBooleanTrue);
                }
                let mut prev = n;
                for _ in 0..4 {
                    thread::sleep(Duration::from_millis(50));
                    let cur = probe_web_area_nodes(ax_app);
                    if cur > 0 && cur == prev {
                        break;
                    }
                    prev = cur;
                }
                materialized = true;
                break;
            }
            if step == 8 && !deferred {
                let _ = ax_set_attr(ax_app, "AXManualAccessibility", kCFBooleanTrue);
            }
            thread::sleep(Duration::from_millis(50));
        }
        if materialized {
            // Evict stale zero-AX cache entries for this pid's windows now that AX is active.
            let pid_wids: HashSet<u64> = pid_windows_snapshot(pid)
                .into_iter()
                .map(|(w, _)| w)
                .collect();
            if let Ok(mut zmap) = zero_ax_cache().lock() {
                zmap.retain(|w, _| !pid_wids.contains(w));
            }
            AxEnableState::Complete
        } else {
            AxEnableState::TimedOut {
                attempts: prior_timeouts + 1,
                at: now,
            }
        }
    } else {
        return;
    };

    if let Some(st) = stamp {
        if let Ok(mut g) = ax_enablement_cache().lock() {
            g.insert(
                pid,
                CachedAxEnablement {
                    stamp: st,
                    state: next_state,
                },
            );
        }
    }
}

/// Force a covered/background Chromium/Electron window to flush pending renderer
/// accessibility mutations by issuing a zero-side-effect hit-test inside its `AXWebArea`.
unsafe fn flush_pending_web_updates(pid: u32, ax_app: AXUIElementRef, ax_win: AXUIElementRef) {
    if !is_pid_opted_in_chromium(pid) || ax_win.is_null() {
        return;
    }
    let mut visits = 240u32;
    let web = find_web_area_in(ax_win, 10, &mut visits);
    if web.is_null() {
        return;
    }
    let web_rect = ax_attr_rect(web);
    CFRelease(web);
    let Some((wx, wy, ww, wh)) = web_rect else {
        return;
    };
    let (hx, hy) = if let Some((rx, ry, rw, rh)) = ax_attr_rect(ax_win) {
        let left = wx.max(rx);
        let top = wy.max(ry);
        let right = (wx + ww).min(rx + rw);
        let bottom = (wy + wh).min(ry + rh);
        if right - left >= 2.0 && bottom - top >= 2.0 {
            ((left + right) * 0.5, (top + bottom) * 0.5)
        } else {
            (wx + ww * 0.5, wy + wh * 0.5)
        }
    } else {
        (wx + ww * 0.5, wy + wh * 0.5)
    };
    let mut hit: AXUIElementRef = ptr::null();
    if AXUIElementCopyElementAtPosition(ax_app, hx as f32, hy as f32, &mut hit) == 0
        && !hit.is_null()
    {
        CFRelease(hit);
    }
}

// ---------------------------------------------------------------------------
// Multi-window same-PID background keyboard safety guard
// ---------------------------------------------------------------------------

unsafe fn focused_window_id_of_pid(ax_app: AXUIElementRef) -> Option<u32> {
    let fw = ax_copy_attr(ax_app, "AXFocusedWindow");
    if fw.is_null() {
        return None;
    }
    let mut wid: u32 = 0;
    let res = if _AXUIElementGetWindow(fw, &mut wid) == 0 && wid > 0 {
        Some(wid)
    } else {
        None
    };
    CFRelease(fw);
    res
}

fn evaluate_multi_window_key_safety(
    target_wid: u64,
    pid_window_ids: &[u64],
    focused_wid: Option<u32>,
) -> Result<(), Option<u32>> {
    // Single-window process (or unspecified window_id): unambiguous PID delivery.
    if target_wid == 0 || pid_window_ids.len() <= 1 {
        return Ok(());
    }
    if focused_wid.map(|w| w as u64 == target_wid).unwrap_or(false) {
        return Ok(());
    }
    Err(focused_wid)
}

/// Prove that raw process-scoped keyboard events posted to `pid` will land in `window_id`
/// (not a sibling document or modal dialog of the same app). Never activates or raises.
pub fn ensure_background_key_target_safe(pid: u32, window_id: u64) -> Result<(), String> {
    if pid == 0 || window_id == 0 {
        return Ok(());
    }
    if crate::macos::active_app().pid == pid {
        return Ok(());
    }
    let pid_wins: Vec<WindowInfo> = list_windows(true, 0)
        .into_iter()
        .filter(|w| w.pid == pid && w.bounds.width >= 40 && w.bounds.height >= 30)
        .collect();
    let pid_wids: Vec<u64> = pid_wins.iter().map(|w| w.window_id).collect();
    if pid_wids.len() <= 1 {
        return Ok(());
    }

    unsafe {
        let ax_app = AXUIElementCreateApplication(pid as i32);
        if ax_app.is_null() {
            return Ok(());
        }
        let _ = AXUIElementSetMessagingTimeout(ax_app, 1.0);
        let initial_focused = focused_window_id_of_pid(ax_app);
        if evaluate_multi_window_key_safety(window_id, &pid_wids, initial_focused).is_ok() {
            CFRelease(ax_app);
            return Ok(());
        }

        // Try no-raise in-app key window priming via SkyLight event records first, then AXFocusedWindow.
        let _ = skylight::prime_window_key_without_raise(pid, initial_focused, window_id as u32);
        let deadline = Instant::now() + Duration::from_millis(180);
        let mut confirmed = false;
        while Instant::now() < deadline {
            if focused_window_id_of_pid(ax_app) == Some(window_id as u32) {
                confirmed = true;
                break;
            }
            thread::sleep(Duration::from_millis(35));
        }
        if !confirmed {
            let ax_win = find_ax_window(ax_app, window_id, None);
            if !ax_win.is_null() {
                let _ = ax_set_attr(ax_app, "AXFocusedWindow", ax_win);
                CFRelease(ax_win);
                thread::sleep(Duration::from_millis(50));
                confirmed = focused_window_id_of_pid(ax_app) == Some(window_id as u32);
            }
        }
        let final_focused = focused_window_id_of_pid(ax_app);
        CFRelease(ax_app);

        if confirmed {
            return Ok(());
        }

        let blocker_desc = final_focused
            .map(|fwid| {
                let title = pid_wins
                    .iter()
                    .find(|w| w.window_id == fwid as u64)
                    .map(|w| w.title.as_str())
                    .unwrap_or("");
                if title.is_empty() {
                    format!("sibling window wid={fwid}")
                } else {
                    format!("sibling window \"{title}\" (wid={fwid})")
                }
            })
            .unwrap_or_else(|| "an unresolved sibling window".to_string());

        Err(refusal_err(
            RefusalCode::BackgroundUnavailable,
            format!(
                "Refused background PID keyboard input to wid={window_id} (pid={pid}) because process has {} open windows and keyboard focus stays on {blocker_desc}",
                pid_wins.len()
            ),
            "Inspect/close the blocking sibling dialog, use desktop_act(action='set_value') for exact semantic AX input, or explicitly activate the window first",
        ))
    }
}

// ---------------------------------------------------------------------------
// Semantic element actuation with post-action readback (for `desktop_act`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct AxActOutcome {
    pub delivered_via: String,
    pub readback_value: Option<String>,
    pub value_verified: bool,
}

/// Perform a targeted semantic AX action (`click`, `double_click`, `set_value`, `focus`,
/// `toggle`, `select`) on the control at `(gx, gy)` inside `(pid, window_id)` with
/// post-action readback verification.
pub fn ax_act_in_window(
    pid: u32,
    window_id: u64,
    gx: f64,
    gy: f64,
    action: &str,
    value: Option<&str>,
    bounds: Option<Bounds>,
) -> Result<AxActOutcome, String> {
    if pid == 0 {
        return Err(refusal_err(
            RefusalCode::TargetNotFound,
            "No target application resolved (pid=0)",
            "Specify a valid app or element_token",
        ));
    }
    let act = action.trim().to_lowercase();
    unsafe {
        let ax_app = AXUIElementCreateApplication(pid as i32);
        if ax_app.is_null() {
            return Err("AXUIElementCreateApplication returned null".into());
        }
        let _ = AXUIElementSetMessagingTimeout(ax_app, 1.5);
        ensure_process_ax_enabled(pid, ax_app);
        let (overlays, ax_win) =
            collect_ax_windows_with_overlays(ax_app, pid, window_id, bounds);
        if overlays.is_empty() && ax_win.is_null() {
            CFRelease(ax_app);
            return Err(refusal_err(
                RefusalCode::BackgroundUnavailable,
                format!("AX window wid={window_id} (pid={pid}) could not be resolved"),
                "Window may be on another Space or closed; refresh with desktop_windows / desktop_inspect_ui",
            ));
        }

        // Hit-test via AXUIElementCopyElementAtPosition first (fast & exact), verifying window ownership.
        let mut target: AXUIElementRef = ptr::null();
        let mut hit: AXUIElementRef = ptr::null();
        if AXUIElementCopyElementAtPosition(ax_app, gx as f32, gy as f32, &mut hit) == 0
            && !hit.is_null()
        {
            let hit_wid = ax_element_window_id(hit);
            if window_id == 0 || hit_wid.map(|w| w as u64 == window_id).unwrap_or(true) {
                target = hit;
            } else {
                CFRelease(hit);
            }
        }

        // Fallback to bounding-box walk inside exact window/overlays if hit-test missed.
        if target.is_null() {
            struct Best {
                el: AXUIElementRef,
                area: f64,
                visited: usize,
            }
            unsafe fn find_at(
                elem: AXUIElementRef,
                gx: f64,
                gy: f64,
                depth: usize,
                best: &mut Best,
            ) {
                if best.visited >= 700 || depth > 24 || elem.is_null() {
                    return;
                }
                best.visited += 1;
                if let Some((rx, ry, rw, rh)) = ax_attr_rect(elem) {
                    if rw > 0.0 && rh > 0.0 {
                        if gx >= rx - 4.0 && gx <= rx + rw + 4.0 && gy >= ry - 4.0 && gy <= ry + rh + 4.0
                        {
                            let area = rw * rh;
                            if area <= best.area {
                                if !best.el.is_null() {
                                    CFRelease(best.el);
                                }
                                best.el = CFRetain(elem);
                                best.area = area;
                            }
                        } else if depth > 0 {
                            return;
                        }
                    }
                }
                let ch_ref = ax_copy_attr(elem, "AXChildren");
                if !ch_ref.is_null() {
                    let cnt = CFArrayGetCount(ch_ref);
                    for i in 0..cnt {
                        if best.visited >= 700 {
                            break;
                        }
                        let ch = CFArrayGetValueAtIndex(ch_ref, i);
                        if !ch.is_null() {
                            find_at(ch, gx, gy, depth + 1, best);
                        }
                    }
                    CFRelease(ch_ref);
                }
            }
            let mut best = Best {
                el: ptr::null(),
                area: f64::INFINITY,
                visited: 0,
            };
            for &ov in &overlays {
                find_at(ov, gx, gy, 0, &mut best);
            }
            if best.el.is_null() && !ax_win.is_null() {
                find_at(ax_win, gx, gy, 0, &mut best);
            }
            target = best.el;
        }

        let target_is_secure = !target.is_null() && {
            let tr = ax_attr_str(target, "AXRole");
            is_secure_ax_element(target, &tr)
        };
        if target_is_secure {
            if !target.is_null() {
                CFRelease(target);
            }
            if !ax_win.is_null() {
                CFRelease(ax_win);
            }
            for ov in overlays {
                CFRelease(ov);
            }
            CFRelease(ax_app);
            return Err(refusal_err(
                RefusalCode::PolicyDenied,
                "Target is a protected password/secure text field; reading or modifying it via semantic AX is blocked",
                "Ask the user to enter credentials manually (or use desktop_annotate to guide them)",
            ));
        }

        let res = match act.as_str() {
            "set_value" => {
                let text = value.unwrap_or("");
                if target.is_null() {
                    Err(refusal_err(
                        RefusalCode::TargetNotFound,
                        format!("No AX element found at ({gx:.0},{gy:.0}) for set_value"),
                        "Re-run desktop_inspect_ui and target an editable TextField/TextArea token",
                    ))
                } else {
                    let role = ax_attr_str(target, "AXRole");
                    let _ = ax_set_attr(target, "AXFocused", kCFBooleanTrue);
                    let cf_val = cfstr(text);
                    let rc = if !cf_val.is_null() {
                        let r = ax_set_attr(target, "AXValue", cf_val);
                        CFRelease(cf_val);
                        r
                    } else {
                        -1
                    };
                    if rc == 0 {
                        // Adaptive settle polling: returns immediately (<2ms) on native AppKit controls,
                        // and waits up to 180ms in 8ms steps for async Chromium/Electron contenteditable fields.
                        let deadline = Instant::now() + Duration::from_millis(180);
                        let mut after = ax_attr_str(target, "AXValue");
                        let mut verified = role != "AXWebArea" && (after == text || after.contains(text));
                        while !verified && Instant::now() < deadline {
                            thread::sleep(Duration::from_millis(8));
                            after = ax_attr_str(target, "AXValue");
                            verified = role != "AXWebArea" && (after == text || after.contains(text));
                        }
                        Ok(AxActOutcome {
                            delivered_via: "ax_set_value".into(),
                            readback_value: Some(after),
                            value_verified: verified,
                        })
                    } else {
                        Err(refusal_err(
                            RefusalCode::BackgroundUnavailable,
                            format!("AXValue write rejected on {role} (AXError={rc})"),
                            "Click the field and use desktop_batch write/paste_text or desktop_browser for web inputs",
                        ))
                    }
                }
            }
            "focus" => {
                if !target.is_null() && ax_set_attr(target, "AXFocused", kCFBooleanTrue) == 0 {
                    Ok(AxActOutcome {
                        delivered_via: "ax_focus".into(),
                        readback_value: None,
                        value_verified: ax_attr_bool(target, "AXFocused").unwrap_or(false),
                    })
                } else {
                    Err(refusal_err(
                        RefusalCode::BackgroundUnavailable,
                        "Element does not accept AXFocused in background",
                        "Use click action instead",
                    ))
                }
            }
            "select" => {
                if !target.is_null()
                    && (ax_set_attr(target, "AXSelected", kCFBooleanTrue) == 0
                        || ax_perform(target, "AXPick") == 0
                        || ax_perform(target, "AXPress") == 0)
                {
                    let sel = ax_attr_bool(target, "AXSelected").unwrap_or(true);
                    Ok(AxActOutcome {
                        delivered_via: "ax_select".into(),
                        readback_value: Some(sel.to_string()),
                        value_verified: sel,
                    })
                } else {
                    Err(refusal_err(
                        RefusalCode::BackgroundUnavailable,
                        "Element did not accept AXSelected/AXPick",
                        "Try click action instead",
                    ))
                }
            }
            "toggle" => {
                if !target.is_null() {
                    let before = ax_attr_str(target, "AXValue");
                    if ax_perform(target, "AXPress") == 0 {
                        let deadline = Instant::now() + Duration::from_millis(48);
                        let mut after = ax_attr_str(target, "AXValue");
                        while after == before && Instant::now() < deadline {
                            thread::sleep(Duration::from_millis(8));
                            after = ax_attr_str(target, "AXValue");
                        }
                        Ok(AxActOutcome {
                            delivered_via: "ax_toggle".into(),
                            readback_value: Some(after.clone()),
                            value_verified: after != before,
                        })
                    } else {
                        Err(refusal_err(
                            RefusalCode::BackgroundUnavailable,
                            "AXPress toggle not supported on element",
                            "Use click action instead",
                        ))
                    }
                } else {
                    Err(refusal_err(
                        RefusalCode::TargetNotFound,
                        "No element found at target coordinates for toggle",
                        "Refresh with desktop_inspect_ui",
                    ))
                }
            }
            "click" | "invoke" | "double_click" => {
                let clicks = if act == "double_click" { 2 } else { 1 };
                if ax_click_in_window(pid, window_id, gx, gy, "left", clicks, bounds) {
                    let readback = if !target.is_null() {
                        let v = ax_attr_str(target, "AXValue");
                        if v.is_empty() { None } else { Some(v) }
                    } else {
                        None
                    };
                    Ok(AxActOutcome {
                        delivered_via: "ax_semantic".into(),
                        readback_value: readback,
                        value_verified: true,
                    })
                } else {
                    // Fallback to SkyLight window-local routed pointer event (no cursor hijack).
                    post_mouse_to_pid(pid, window_id, bounds, K_CG_EVENT_MOUSE_MOVED, gx, gy, K_CG_MOUSE_BUTTON_LEFT, 0, 0);
                    thread::sleep(Duration::from_millis(5));
                    for i in 0..clicks {
                        let st = (i + 1) as i64;
                        post_mouse_to_pid(pid, window_id, bounds, K_CG_EVENT_LEFT_MOUSE_DOWN, gx, gy, K_CG_MOUSE_BUTTON_LEFT, st, 0);
                        thread::sleep(Duration::from_millis(16));
                        post_mouse_to_pid(pid, window_id, bounds, K_CG_EVENT_LEFT_MOUSE_UP, gx, gy, K_CG_MOUSE_BUTTON_LEFT, st, 0);
                        if i + 1 < clicks {
                            thread::sleep(Duration::from_millis(60));
                        }
                    }
                    Ok(AxActOutcome {
                        delivered_via: "skylight_window_pointer".into(),
                        readback_value: None,
                        value_verified: false,
                    })
                }
            }
            other => Err(format!("Unsupported desktop_act action: {other}")),
        };

        if !target.is_null() {
            CFRelease(target);
        }
        if !ax_win.is_null() {
            if res.is_ok() {
                flush_pending_web_updates(pid, ax_app, ax_win);
            }
            CFRelease(ax_win);
        }
        for ov in overlays {
            CFRelease(ov);
        }
        CFRelease(ax_app);
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_start_stamp_reads_self_and_rejects_zero() {
        let own = process_start_stamp(std::process::id());
        assert!(own.is_some(), "current process start stamp must be readable");
        assert_eq!(process_start_stamp(0), None);
    }

    #[test]
    fn ax_enablement_cache_prevents_pid_reuse_aliasing_and_respects_backoff() {
        let now = Instant::now();
        let stamp_a = (1000, 1);
        let stamp_b = (1001, 2);
        let done = CachedAxEnablement {
            stamp: stamp_a,
            state: AxEnableState::Complete,
        };
        assert_eq!(should_attempt_ax_enable(Some(&done), Some(stamp_a), now), None);
        assert_eq!(
            should_attempt_ax_enable(Some(&done), Some(stamp_b), now),
            Some(0),
            "recycled pid with new start stamp must re-enable"
        );

        let refused = CachedAxEnablement {
            stamp: stamp_a,
            state: AxEnableState::Refused {
                prior_timeouts: 1,
                at: now,
            },
        };
        assert_eq!(
            should_attempt_ax_enable(Some(&refused), Some(stamp_a), now + Duration::from_secs(1)),
            None
        );
        assert_eq!(
            should_attempt_ax_enable(
                Some(&refused),
                Some(stamp_a),
                now + Duration::from_secs(AX_ENABLE_REFUSED_BACKOFF_SECS)
            ),
            Some(1)
        );
    }

    #[test]
    fn multi_window_key_safety_allows_single_window_and_blocks_wrong_focus() {
        // Single window always safe
        assert!(evaluate_multi_window_key_safety(10, &[10], None).is_ok());
        // Multi-window with exact focus match is safe
        assert!(evaluate_multi_window_key_safety(10, &[10, 20], Some(10)).is_ok());
        // Multi-window with sibling focus or unknown focus must refuse
        assert_eq!(
            evaluate_multi_window_key_safety(10, &[10, 20], Some(20)),
            Err(Some(20))
        );
        assert_eq!(
            evaluate_multi_window_key_safety(10, &[10, 20], None),
            Err(None)
        );
    }

    #[test]
    fn key_stroke_table_maps_azerty_and_iso_punctuation() {
        // Simulate an AZERTY layout: physical code 0 types 'q', code 12 types 'a',
        // Shift+code 29 types '0', unshifted code 29 types 'à', keypad code 81 types '=' while Shift+code 44 types '='.
        let tbl = build_key_stroke_table(|code, uc_mod| match (code, uc_mod) {
            (0, 0) => Some('q'),
            (12, 0) => Some('a'),
            (44, 2) => Some('='),
            (81, 0) => Some('='),
            _ => None,
        });
        assert_eq!(tbl.get(&'q'), Some(&(0, 0)));
        assert_eq!(tbl.get(&'a'), Some(&(12, 0)));
        // Main-keyboard Shift+'=' must win over auxiliary keypad '='
        assert_eq!(tbl.get(&'='), Some(&(44, K_CG_EVENT_FLAG_MASK_SHIFT)));
    }
}
