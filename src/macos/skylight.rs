//! Runtime-resolved SkyLight private SPI bridge for reliable macOS background input.
//!
//! All private symbols are loaded lazily via `dlopen` + `dlsym` (never hard-linked).
//! If any symbol is absent on a future or older macOS release, callers gracefully
//! fall back to public CoreGraphics / Accessibility APIs.

use std::ffi::{c_void, CStr};
use std::os::raw::{c_char, c_int, c_uint};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use crate::macos::ax::CGEventPostToPid;

type PostToPidFn = unsafe extern "C" fn(libc::pid_t, *mut c_void);
type SetAuthMsgFn = unsafe extern "C" fn(*mut c_void, *mut c_void);
type PostEventRecordToFn = unsafe extern "C" fn(*const c_void, *const u8) -> i32;
type ConnectionIdFn = unsafe extern "C" fn() -> u32;
type GetWindowOwnerFn = unsafe extern "C" fn(u32, u32, *mut u32) -> i32;
type GetConnectionPsnFn = unsafe extern "C" fn(u32, *mut c_void) -> i32;
type SetFrontProcessWithOptionsFn = unsafe extern "C" fn(*const c_void, u32, u32) -> i32;

type GetClassFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type ObjectGetClassFn = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type SelRegFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type ClassRespondsFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool;
type FactoryMsgSendFn =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, c_int, c_uint) -> *mut c_void;

pub const WINDOWSERVER_INVALID_CONNECTION: i32 = 1002;
static WS_CONN_INVALID: AtomicBool = AtomicBool::new(false);

fn ensure_skylight_loaded() {
    static LOADED: OnceLock<()> = OnceLock::new();
    LOADED.get_or_init(|| {
        let path = b"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight\0";
        unsafe {
            libc::dlopen(
                path.as_ptr() as *const c_char,
                libc::RTLD_LAZY | libc::RTLD_GLOBAL,
            );
        }
    });
}

fn find_sym(name: &[u8]) -> Option<*mut c_void> {
    ensure_skylight_loaded();
    let ptr = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr() as *const c_char) };
    if ptr.is_null() {
        None
    } else {
        Some(ptr)
    }
}

unsafe fn as_fn<T: Copy>(ptr: *mut c_void) -> T {
    std::mem::transmute_copy::<*mut c_void, T>(&ptr)
}

fn sl_post_to_pid_fn() -> Option<PostToPidFn> {
    static SYM: OnceLock<Option<PostToPidFn>> = OnceLock::new();
    *SYM.get_or_init(|| find_sym(b"SLEventPostToPid\0").map(|p| unsafe { as_fn(p) }))
}

fn sl_set_auth_msg_fn() -> Option<SetAuthMsgFn> {
    static SYM: OnceLock<Option<SetAuthMsgFn>> = OnceLock::new();
    *SYM.get_or_init(|| find_sym(b"SLEventSetAuthenticationMessage\0").map(|p| unsafe { as_fn(p) }))
}

fn sl_post_event_record_to_fn() -> Option<PostEventRecordToFn> {
    static SYM: OnceLock<Option<PostEventRecordToFn>> = OnceLock::new();
    *SYM.get_or_init(|| find_sym(b"SLPSPostEventRecordTo\0").map(|p| unsafe { as_fn(p) }))
}

fn cgs_main_connection_id_fn() -> Option<ConnectionIdFn> {
    static SYM: OnceLock<Option<ConnectionIdFn>> = OnceLock::new();
    *SYM.get_or_init(|| find_sym(b"CGSMainConnectionID\0").map(|p| unsafe { as_fn(p) }))
}

fn sls_get_window_owner_fn() -> Option<GetWindowOwnerFn> {
    static SYM: OnceLock<Option<GetWindowOwnerFn>> = OnceLock::new();
    *SYM.get_or_init(|| find_sym(b"SLSGetWindowOwner\0").map(|p| unsafe { as_fn(p) }))
}

fn sls_get_connection_psn_fn() -> Option<GetConnectionPsnFn> {
    static SYM: OnceLock<Option<GetConnectionPsnFn>> = OnceLock::new();
    *SYM.get_or_init(|| find_sym(b"SLSGetConnectionPSN\0").map(|p| unsafe { as_fn(p) }))
}

fn slps_set_front_process_fn() -> Option<SetFrontProcessWithOptionsFn> {
    static SYM: OnceLock<Option<SetFrontProcessWithOptionsFn>> = OnceLock::new();
    *SYM.get_or_init(|| {
        find_sym(b"_SLPSSetFrontProcessWithOptions\0").map(|p| unsafe { as_fn(p) })
    })
}

fn objc_get_class(name: &CStr) -> *mut c_void {
    static SYM: OnceLock<Option<GetClassFn>> = OnceLock::new();
    let f = *SYM.get_or_init(|| find_sym(b"objc_getClass\0").map(|p| unsafe { as_fn(p) }));
    match f {
        Some(f) => unsafe { f(name.as_ptr()) },
        None => std::ptr::null_mut(),
    }
}

fn objc_object_get_class(obj: *mut c_void) -> *mut c_void {
    static SYM: OnceLock<Option<ObjectGetClassFn>> = OnceLock::new();
    let f = *SYM.get_or_init(|| find_sym(b"object_getClass\0").map(|p| unsafe { as_fn(p) }));
    match f {
        Some(f) if !obj.is_null() => unsafe { f(obj) },
        _ => std::ptr::null_mut(),
    }
}

fn sel_register(name: &CStr) -> *mut c_void {
    static SYM: OnceLock<Option<SelRegFn>> = OnceLock::new();
    let f = *SYM.get_or_init(|| find_sym(b"sel_registerName\0").map(|p| unsafe { as_fn(p) }));
    match f {
        Some(f) => unsafe { f(name.as_ptr()) },
        None => std::ptr::null_mut(),
    }
}

fn class_responds_to_class_selector(cls: *mut c_void, sel: *mut c_void) -> bool {
    if cls.is_null() || sel.is_null() {
        return false;
    }
    static SYM: OnceLock<Option<ClassRespondsFn>> = OnceLock::new();
    let f = *SYM
        .get_or_init(|| find_sym(b"class_respondsToSelector\0").map(|p| unsafe { as_fn(p) }));
    let meta = objc_object_get_class(cls);
    match f {
        Some(f) if !meta.is_null() => unsafe { f(meta, sel) },
        _ => false,
    }
}

fn factory_msg_send_fn() -> Option<FactoryMsgSendFn> {
    static SYM: OnceLock<Option<FactoryMsgSendFn>> = OnceLock::new();
    *SYM.get_or_init(|| find_sym(b"objc_msgSend\0").map(|p| unsafe { as_fn(p) }))
}

/// Extract embedded `SLSEventRecord *` from a `CGEventRef` (64-bit layout probe).
unsafe fn extract_event_record(event_ptr: *mut c_void) -> *mut c_void {
    for &offset in &[24usize, 32, 16] {
        let slot = (event_ptr as *const u8).add(offset).cast::<*mut c_void>();
        let p = std::ptr::read_unaligned(slot);
        if !p.is_null() {
            return p;
        }
    }
    std::ptr::null_mut()
}

/// Post a `CGEventRef` to `pid` via `SLEventPostToPid` (tickling activity monitor so
/// Chromium/Electron/Catalyst accept background events), attaching macOS 15+
/// `SLSEventAuthenticationMessage` for keyboard events when supported.
/// Falls back cleanly to public `CGEventPostToPid` if SkyLight SPI is unavailable.
pub unsafe fn post_event_to_pid(pid: u32, event_ptr: *mut c_void, is_keyboard: bool) {
    if pid == 0 || event_ptr.is_null() {
        return;
    }
    if let Some(post_fn) = sl_post_to_pid_fn() {
        if is_keyboard {
            let cls = objc_get_class(c"SLSEventAuthenticationMessage");
            let sel = sel_register(c"messageWithEventRecord:pid:version:");
            if class_responds_to_class_selector(cls, sel) {
                if let (Some(factory_fn), Some(set_auth)) =
                    (factory_msg_send_fn(), sl_set_auth_msg_fn())
                {
                    let record = extract_event_record(event_ptr);
                    if !record.is_null() {
                        let msg = factory_fn(cls, sel, record, pid as c_int, 0u32);
                        if !msg.is_null() {
                            set_auth(event_ptr, msg);
                        }
                    }
                }
            }
        }
        post_fn(pid as libc::pid_t, event_ptr);
        return;
    }
    CGEventPostToPid(pid as i32, event_ptr);
}

fn get_process_psn_for_window(wid: u32, _pid: u32, psn_out: &mut [u8; 8]) -> bool {
    if wid > 0 {
        if let (Some(main_cid), Some(get_owner), Some(get_psn)) = (
            cgs_main_connection_id_fn(),
            sls_get_window_owner_fn(),
            sls_get_connection_psn_fn(),
        ) {
            unsafe {
                let cid = main_cid();
                let mut owner_cid = 0u32;
                if get_owner(cid, wid, &mut owner_cid) == 0
                    && owner_cid != 0
                    && get_psn(owner_cid, psn_out.as_mut_ptr() as *mut c_void) == 0
                {
                    return true;
                }
            }
        }
    }
    false
}

fn focus_record(wid: u32, focus_marker: u8) -> [u8; 0xF8] {
    let mut rec = [0u8; 0xF8];
    rec[0x04] = 0xF8;
    rec[0x08] = 0x0D;
    rec[0x3C..0x40].copy_from_slice(&wid.to_le_bytes());
    rec[0x8A] = focus_marker;
    rec
}

fn make_key_window_record(wid: u32, event_kind: u8) -> [u8; 0xF8] {
    let mut rec = [0u8; 0xF8];
    rec[0x04] = 0xF8;
    rec[0x08] = event_kind;
    rec[0x3C..0x40].copy_from_slice(&wid.to_le_bytes());
    rec
}

/// Move key status inside `pid` to `target_wid` without activating the app, raising its
/// Z-order, or moving the physical mouse cursor.
pub fn prime_window_key_without_raise(
    pid: u32,
    current_key_wid: Option<u32>,
    target_wid: u32,
) -> bool {
    if pid == 0 || target_wid == 0 || WS_CONN_INVALID.load(Ordering::Relaxed) {
        return false;
    }
    let Some(post) = sl_post_event_record_to_fn() else {
        return false;
    };
    let mut psn = [0u8; 8];
    if !get_process_psn_for_window(target_wid, pid, &mut psn) {
        return false;
    }
    let send = |record: &[u8; 0xF8]| -> bool {
        let status = unsafe { post(psn.as_ptr() as *const c_void, record.as_ptr()) };
        if status == WINDOWSERVER_INVALID_CONNECTION {
            WS_CONN_INVALID.store(true, Ordering::Relaxed);
        }
        status == 0
    };
    let mut ok = true;
    if let Some(cur) = current_key_wid.filter(|&c| c != target_wid) {
        ok &= send(&focus_record(cur, 0x02));
        thread::sleep(Duration::from_millis(45));
    }
    ok &= send(&focus_record(target_wid, 0x01));
    thread::sleep(Duration::from_millis(45));
    ok &= send(&make_key_window_record(target_wid, 0x01));
    ok &= send(&make_key_window_record(target_wid, 0x02));
    ok
}

/// Lightweight zero-click, zero-raise key-window prime for background mouse/hover delivery.
/// Sends only the AppKitDefined focus record (never 0x01/0x02 mouse-down/up at (0,0)).
pub fn prime_window_key_fast(pid: u32, target_wid: u32) -> bool {
    if pid == 0 || target_wid == 0 || WS_CONN_INVALID.load(Ordering::Relaxed) {
        return false;
    }
    let Some(post) = sl_post_event_record_to_fn() else {
        return false;
    };
    let mut psn = [0u8; 8];
    if !get_process_psn_for_window(target_wid, pid, &mut psn) {
        return false;
    }
    let rec = focus_record(target_wid, 0x01);
    let status = unsafe { post(psn.as_ptr() as *const c_void, rec.as_ptr()) };
    if status == WINDOWSERVER_INVALID_CONNECTION {
        WS_CONN_INVALID.store(true, Ordering::Relaxed);
    }
    status == 0
}

/// Explicitly bring `(pid, target_wid)` to the OS foreground on macOS 14/15/26+ where
/// `NSApplicationActivateIgnoringOtherApps` has no effect for background daemons.
/// Must ONLY be called by explicit foreground activation (`activate_pid_window`).
pub fn set_front_process_window(pid: u32, target_wid: u32) -> bool {
    if pid == 0 || target_wid == 0 || WS_CONN_INVALID.load(Ordering::Relaxed) {
        return false;
    }
    let Some(set_front) = slps_set_front_process_fn() else {
        return false;
    };
    let mut psn = [0u8; 8];
    if !get_process_psn_for_window(target_wid, pid, &mut psn) {
        return false;
    }
    // kCPSUserGenerated = 0x200
    let status = unsafe { set_front(psn.as_ptr() as *const c_void, target_wid, 0x200) };
    if status == WINDOWSERVER_INVALID_CONNECTION {
        WS_CONN_INVALID.store(true, Ordering::Relaxed);
    }
    status == 0
}

#[allow(dead_code)]
pub fn is_available() -> bool {
    sl_post_to_pid_fn().is_some()
}
