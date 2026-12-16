pub mod hud;
pub mod ocr;
pub mod uia;
pub mod wgc;

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, Once, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use image::RgbaImage;

use crate::types::{
    expand_app_aliases, menu_segment_matches, ActiveApp, Bounds, FileDialogResult, MenuItemInfo,
    Permissions, Point, ShellOutput, UiElement, WindowInfo,
};

pub type HWND = isize;
pub type HMENU = isize;
pub type HDC = isize;
pub type HBITMAP = isize;
pub type HGDIOBJ = isize;
pub type WPARAM = usize;
pub type LPARAM = isize;

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
const MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
const MOUSEEVENTF_WHEEL: u32 = 0x0800;
const MOUSEEVENTF_HWHEEL: u32 = 0x01000;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const KEYEVENTF_UNICODE: u32 = 0x0004;
const INPUT_KEYBOARD: u32 = 1;

const WM_SETTEXT: u32 = 0x000C;
const WM_GETTEXT: u32 = 0x000D;
const WM_GETTEXTLENGTH: u32 = 0x000E;
const WM_COMMAND: u32 = 0x0111;
const BM_CLICK: u32 = 0x00F5;
const SW_RESTORE: i32 = 9;
const MF_BYPOSITION: u32 = 0x0400;
const MF_GRAYED: u32 = 0x0001;
const MF_DISABLED: u32 = 0x0002;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_MBUTTONDOWN: u32 = 0x0207;
const WM_MBUTTONUP: u32 = 0x0208;
const WM_MOUSEWHEEL: u32 = 0x020A;
const WM_MOUSEHWHEEL: u32 = 0x020E;
const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_CHAR: u32 = 0x0102;

const MK_LBUTTON: usize = 0x0001;
const MK_RBUTTON: usize = 0x0002;
const MK_SHIFT: usize = 0x0004;
const MK_CONTROL: usize = 0x0008;
const MK_MBUTTON: usize = 0x0010;

const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;
const BI_RGB: u32 = 0;
const DIB_RGB_COLORS: u32 = 0;
const SRCCOPY: u32 = 0x00CC_0020;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BITMAPINFOHEADER {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct BITMAPINFO {
    bmi_header: BITMAPINFOHEADER,
    bmi_colors: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct KEYBDINPUT {
    w_vk: u16,
    w_scan: u16,
    dw_flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MOUSEINPUT {
    dx: i32,
    dy: i32,
    mouse_data: u32,
    dw_flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
union InputUnion {
    ki: KEYBDINPUT,
    mi: MOUSEINPUT,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct INPUT {
    r#type: u32,
    u: InputUnion,
}

#[link(name = "user32")]
extern "system" {
    fn SetProcessDPIAware() -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetCursorPos(lp_point: *mut POINT) -> i32;
    fn SetCursorPos(x: i32, y: i32) -> i32;
    fn mouse_event(dw_flags: u32, dx: i32, dy: i32, dw_data: u32, dw_extra_info: usize);
    fn keybd_event(b_vk: u8, b_scan: u8, dw_flags: u32, dw_extra_info: usize);
    fn SendInput(c_inputs: u32, p_inputs: *const INPUT, cb_size: i32) -> u32;
    fn EnumWindows(lp_enum_func: extern "system" fn(HWND, LPARAM) -> i32, lparam: LPARAM) -> i32;
    fn EnumChildWindows(
        hwnd_parent: HWND,
        lp_enum_func: extern "system" fn(HWND, LPARAM) -> i32,
        lparam: LPARAM,
    ) -> i32;
    pub fn IsWindow(hwnd: HWND) -> i32;
    pub fn IsWindowVisible(hwnd: HWND) -> i32;
    pub fn IsIconic(hwnd: HWND) -> i32;
    pub fn GetWindowTextLengthW(hwnd: HWND) -> i32;
    pub fn GetWindowTextW(hwnd: HWND, lp_string: *mut u16, n_max_count: i32) -> i32;
    fn GetClassNameW(hwnd: HWND, lp_class_name: *mut u16, n_max_count: i32) -> i32;
    pub fn GetWindowRect(hwnd: HWND, lp_rect: *mut RECT) -> i32;
    fn GetWindowThreadProcessId(hwnd: HWND, lpdw_process_id: *mut u32) -> u32;
    fn GetForegroundWindow() -> HWND;
    fn ShowWindow(hwnd: HWND, n_cmd_show: i32) -> i32;
    fn SetForegroundWindow(hwnd: HWND) -> i32;
    fn BringWindowToTop(hwnd: HWND) -> i32;
    fn GetMenu(hwnd: HWND) -> HMENU;
    fn GetSubMenu(hmenu: HMENU, n_pos: i32) -> HMENU;
    fn GetMenuItemCount(hmenu: HMENU) -> i32;
    fn GetMenuItemID(hmenu: HMENU, n_pos: i32) -> u32;
    fn GetMenuState(hmenu: HMENU, u_id: u32, u_flags: u32) -> u32;
    fn GetMenuStringW(
        hmenu: HMENU,
        u_id_item: u32,
        lp_string: *mut u16,
        cch_max: i32,
        flags: u32,
    ) -> i32;
    fn GetDlgItem(h_dlg: HWND, n_id_dlg_item: i32) -> HWND;
    fn ScreenToClient(hwnd: HWND, lp_point: *mut POINT) -> i32;
    fn ChildWindowFromPointEx(hwnd_parent: HWND, pt: POINT, flags: u32) -> HWND;
    fn PostMessageW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> i32;
    fn SendMessageW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> isize;
    fn GetDC(hwnd: HWND) -> HDC;
    fn GetWindowDC(hwnd: HWND) -> HDC;
    fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
    fn PrintWindow(hwnd: HWND, hdc_blt: HDC, n_flags: u32) -> i32;
    fn GetKeyboardLayout(id_thread: u32) -> isize;
    fn VkKeyScanExW(ch: u16, dwhkl: isize) -> i16;
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FILETIME {
    dw_low_date_time: u32,
    dw_high_date_time: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn GetExitCodeProcess(handle: isize, exit_code: *mut u32) -> i32;
    fn GetProcessTimes(
        handle: isize,
        creation_time: *mut FILETIME,
        exit_time: *mut FILETIME,
        kernel_time: *mut FILETIME,
        user_time: *mut FILETIME,
    ) -> i32;
    fn CloseHandle(handle: isize) -> i32;
}

/// Read the immutable `(creation_high, creation_low)` FILETIME stamp for a live Windows process.
/// Returns `None` if the process has exited or cannot be queried, preventing PID-reuse aliasing.
pub fn process_start_stamp(pid: u32) -> Option<(u64, u64)> {
    if pid == 0 {
        return None;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            return None;
        }
        let mut code: u32 = 0;
        let alive = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE;
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let got_times = alive && GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user) != 0;
        CloseHandle(h);
        if got_times {
            Some((creation.dw_high_date_time as u64, creation.dw_low_date_time as u64))
        } else {
            None
        }
    }
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: HDC) -> HDC;
    fn CreateCompatibleBitmap(hdc: HDC, cx: i32, cy: i32) -> HBITMAP;
    fn SelectObject(hdc: HDC, h: HGDIOBJ) -> HGDIOBJ;
    fn DeleteObject(ho: HGDIOBJ) -> i32;
    fn DeleteDC(hdc: HDC) -> i32;
    fn BitBlt(
        hdc: HDC,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        hdc_src: HDC,
        x1: i32,
        y1: i32,
        rop: u32,
    ) -> i32;
    fn GetDIBits(
        hdc: HDC,
        hbm: HBITMAP,
        start: u32,
        c_lines: u32,
        lpv_bits: *mut c_void,
        lpbmi: *mut BITMAPINFO,
        usage: u32,
    ) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: HWND,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
}

static DPI_INIT: Once = Once::new();

pub fn ensure_dpi_aware() {
    DPI_INIT.call_once(|| unsafe {
        SetProcessDPIAware();
    });
}

fn make_lparam(x: i32, y: i32) -> LPARAM {
    (((y as u32 & 0xFFFF) << 16) | (x as u32 & 0xFFFF)) as isize
}

pub fn check_permissions(_prompt: bool) -> Permissions {
    ensure_dpi_aware();
    Permissions {
        screen_recording: true,
        accessibility: true,
    }
}

pub fn screen_size() -> (i32, i32) {
    ensure_dpi_aware();
    unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) }
}

pub fn physical_position() -> Point {
    ensure_dpi_aware();
    let mut pt = POINT::default();
    unsafe {
        GetCursorPos(&mut pt);
    }
    Point { x: pt.x, y: pt.y }
}

pub fn window_text_w(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 || len > 4096 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
        if copied > 0 {
            String::from_utf16_lossy(&buf[..copied as usize])
        } else {
            String::new()
        }
    }
}

pub fn list_windows(on_screen_only: bool, hud_pid: u32) -> Vec<WindowInfo> {
    ensure_dpi_aware();
    struct EnumCtx {
        on_screen_only: bool,
        hud_pid: u32,
        results: Vec<WindowInfo>,
    }
    extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> i32 {
        let ctx = unsafe { &mut *(lparam as *mut EnumCtx) };
        unsafe {
            if ctx.on_screen_only && (IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0) {
                return 1;
            }
            let title = window_text_w(hwnd);
            if title.is_empty() || title == "Computer Use HUD" {
                return 1;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if ctx.hud_pid > 0 && pid == ctx.hud_pid {
                return 1;
            }
            let mut r = RECT::default();
            GetWindowRect(hwnd, &mut r);
            let width = r.right - r.left;
            let height = r.bottom - r.top;
            if width <= 0 || height <= 0 {
                return 1;
            }
            ctx.results.push(WindowInfo {
                window_id: hwnd as u64,
                owner: title.clone(),
                pid,
                title,
                layer: 0,
                bounds: Bounds {
                    x: r.left,
                    y: r.top,
                    width,
                    height,
                },
                z_index: 0,
                occluded: false,
            });
        }
        1
    }

    let mut ctx = EnumCtx {
        on_screen_only,
        hud_pid,
        results: Vec::new(),
    };
    unsafe {
        EnumWindows(cb, &mut ctx as *mut EnumCtx as LPARAM);
    }

    let mut front_boxes: Vec<Bounds> = Vec::new();
    for (idx, w) in ctx.results.iter_mut().enumerate() {
        w.z_index = idx as i32;
        let area = w.bounds.area().max(1.0);
        w.occluded = front_boxes
            .iter()
            .any(|fb| w.bounds.intersection_area(fb) / area > 0.05);
        if w.bounds.width >= 50 && w.bounds.height >= 40 {
            front_boxes.push(w.bounds);
        }
    }
    ctx.results
}

pub fn resolve_app_window(query: &str, hud_pid: u32) -> Option<WindowInfo> {
    let wins = list_windows(true, hud_pid);
    resolve_app_window_from_list(query, &wins)
}

pub fn resolve_app_window_from_list(query: &str, wins: &[WindowInfo]) -> Option<WindowInfo> {
    let qt = query.trim();
    if qt.is_empty() {
        return None;
    }
    if let Ok(wid) = qt.parse::<u64>() {
        return wins.iter().find(|w| w.window_id == wid).cloned();
    }
    let q_orig = qt.to_lowercase();
    let candidates: Vec<String> = expand_app_aliases(qt)
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect();
    if let Some(exact) = wins.iter().find(|w| {
        let ol = w.owner.to_lowercase();
        let tl = w.title.to_lowercase();
        candidates.iter().any(|c| ol == *c || tl == *c)
    }) {
        return Some(exact.clone());
    }
    wins.iter()
        .find(|w| {
            let tl = w.title.to_lowercase();
            let ol = w.owner.to_lowercase();
            tl.contains(&q_orig) || ol.contains(&q_orig)
        })
        .cloned()
}

pub fn active_app() -> ActiveApp {
    ensure_dpi_aware();
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd == 0 {
            return ActiveApp::default();
        }
        let name = window_text_w(hwnd);
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        ActiveApp {
            name,
            bundle_id: String::new(),
            pid,
        }
    }
}

fn bgra_to_rgba_image(w: u32, h: u32, mut buf: Vec<u8>) -> Result<RgbaImage, String> {
    for px in buf.chunks_exact_mut(4) {
        px.swap(0, 2); // B <-> R
        px[3] = 255;
    }
    RgbaImage::from_raw(w, h, buf).ok_or_else(|| "Failed to build RgbaImage from DIB".into())
}

pub fn screenshot(region: Option<Bounds>) -> Result<RgbaImage, String> {
    ensure_dpi_aware();
    let (sw, sh) = screen_size();
    let r = region.unwrap_or(Bounds {
        x: 0,
        y: 0,
        width: sw,
        height: sh,
    });
    let w = r.width.max(1);
    let h = r.height.max(1);
    unsafe {
        let screen_dc = GetDC(0);
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmp = CreateCompatibleBitmap(screen_dc, w, h);
        let old = SelectObject(mem_dc, bmp);
        let ok = BitBlt(mem_dc, 0, 0, w, h, screen_dc, r.x, r.y, SRCCOPY) != 0;

        let mut bmi = BITMAPINFO::default();
        bmi.bmi_header.bi_size = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmi_header.bi_width = w;
        bmi.bmi_header.bi_height = -h;
        bmi.bmi_header.bi_planes = 1;
        bmi.bmi_header.bi_bit_count = 32;
        bmi.bmi_header.bi_compression = BI_RGB;
        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        let rows = if ok {
            GetDIBits(
                mem_dc,
                bmp,
                0,
                h as u32,
                buf.as_mut_ptr() as *mut c_void,
                &mut bmi,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };
        SelectObject(mem_dc, old);
        DeleteObject(bmp);
        DeleteDC(mem_dc);
        ReleaseDC(0, screen_dc);

        if rows <= 0 {
            return Err("Win32 BitBlt screen capture failed".into());
        }
        bgra_to_rgba_image(w as u32, h as u32, buf)
    }
}

pub fn screenshot_window(window_id: u64) -> Result<RgbaImage, String> {
    ensure_dpi_aware();
    let hwnd = window_id as HWND;
    let mut r = RECT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut r) == 0 {
            return Err(format!("Invalid window handle {window_id}"));
        }
    }
    let w = (r.right - r.left).max(1);
    let h = (r.bottom - r.top).max(1);
    unsafe {
        let hwnd_dc = GetWindowDC(hwnd);
        let mem_dc = CreateCompatibleDC(hwnd_dc);
        let bmp = CreateCompatibleBitmap(hwnd_dc, w, h);
        let old = SelectObject(mem_dc, bmp);
        let mut ok = PrintWindow(hwnd, mem_dc, PW_RENDERFULLCONTENT) != 0;
        if !ok {
            ok = PrintWindow(hwnd, mem_dc, 0) != 0;
        }
        let mut bmi = BITMAPINFO::default();
        bmi.bmi_header.bi_size = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmi_header.bi_width = w;
        bmi.bmi_header.bi_height = -h;
        bmi.bmi_header.bi_planes = 1;
        bmi.bmi_header.bi_bit_count = 32;
        bmi.bmi_header.bi_compression = BI_RGB;
        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        let rows = if ok {
            GetDIBits(
                mem_dc,
                bmp,
                0,
                h as u32,
                buf.as_mut_ptr() as *mut c_void,
                &mut bmi,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };
        SelectObject(mem_dc, old);
        DeleteObject(bmp);
        DeleteDC(mem_dc);
        ReleaseDC(hwnd, hwnd_dc);

        if rows > 0 && !is_effectively_black_bgra(&buf) {
            return bgra_to_rgba_image(w as u32, h as u32, buf);
        }
    }
    // PrintWindow failed or returned a blank DirectComposition/DXGI frame -> try WGC.
    if let Ok(wgc_img) = wgc::capture_window_wgc(window_id) {
        return Ok(wgc_img);
    }
    // Only fall back to screen-region BitBlt when the window is NOT occluded,
    // so an occluding foreground window is never mistaken for the background target.
    let occluded = list_windows(true, 0)
        .into_iter()
        .find(|win| win.window_id == window_id)
        .map(|win| win.occluded)
        .unwrap_or(false);
    if occluded {
        return Err(crate::refusal::refusal_err(
            crate::refusal::RefusalCode::BackgroundOccluded,
            format!("Window wid={window_id} is occluded and both PrintWindow and WGC failed to capture it"),
            "Use desktop_inspect_ui (UIA tree works even while occluded) or uncover the window",
        ));
    }
    screenshot(Some(Bounds {
        x: r.left,
        y: r.top,
        width: w,
        height: h,
    }))
}

fn is_effectively_black_bgra(buf: &[u8]) -> bool {
    let pixel_count = buf.len() / 4;
    if pixel_count == 0 {
        return true;
    }
    let step = (pixel_count / 2048).max(1);
    let mut sampled = 0usize;
    let mut non_black = 0usize;
    let mut i = 0usize;
    while i < pixel_count {
        let off = i * 4;
        sampled += 1;
        if buf[off] != 0 || buf[off + 1] != 0 || buf[off + 2] != 0 {
            non_black += 1;
        }
        i += step;
    }
    sampled > 0 && (non_black * 200) < sampled
}

static ZERO_UIA_CACHE: OnceLock<Mutex<HashMap<u64, (u32, Instant)>>> = OnceLock::new();

fn zero_uia_cache() -> &'static Mutex<HashMap<u64, (u32, Instant)>> {
    ZERO_UIA_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn is_zero_ax_window(window_id: u64) -> bool {
    let Ok(mut map) = zero_uia_cache().lock() else {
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

fn map_win_class_role(cls: &str) -> &'static str {
    match cls.to_lowercase().as_str() {
        "button" => "Button",
        "edit" => "TextField",
        "richedit" | "richedit20w" | "richedit50w" => "TextArea",
        "static" => "Text",
        "combobox" => "ComboBox",
        "listbox" | "syslistview32" => "List",
        "systreeview32" => "Tree",
        "systabcontrol32" => "Tab",
        "toolbarwindow32" => "ToolBar",
        "msctls_trackbar32" => "Slider",
        "syslink" => "Link",
        _ => "Control",
    }
}

pub fn scan_window_elements(
    window_id: u64,
    bounds: Bounds,
    max_elements: usize,
    include_static_text: bool,
) -> Vec<UiElement> {
    let hwnd = window_id as HWND;
    if hwnd == 0 {
        return Vec::new();
    }
    // Stage 1: Native Windows COM UI Automation (covers WPF, WinUI3, UWP, Electron, Chromium, Win32).
    let uia_els = uia::scan_uia_elements(window_id, bounds, max_elements, include_static_text);
    if !uia_els.is_empty() {
        if let Ok(mut map) = zero_uia_cache().lock() {
            map.remove(&window_id);
        }
        return uia_els;
    }
    struct ChildCtx {
        bounds: Bounds,
        max_elements: usize,
        include_static_text: bool,
        results: Vec<UiElement>,
        seen: HashSet<(String, String, i32, i32)>,
    }

    extern "system" fn cb(child: HWND, lparam: LPARAM) -> i32 {
        let ctx = unsafe { &mut *(lparam as *mut ChildCtx) };
        if ctx.results.len() >= ctx.max_elements * 2 {
            return 0;
        }
        unsafe {
            if IsWindowVisible(child) == 0 {
                return 1;
            }
            let mut r = RECT::default();
            GetWindowRect(child, &mut r);
            let gw = r.right - r.left;
            let gh = r.bottom - r.top;
            if gw < 6 || gh < 6 {
                return 1;
            }
            let gx = r.left;
            let gy = r.top;
            if gx + gw < ctx.bounds.x - 4
                || gx > ctx.bounds.x + ctx.bounds.width + 4
                || gy + gh < ctx.bounds.y - 4
                || gy > ctx.bounds.y + ctx.bounds.height + 4
            {
                return 1;
            }
            let mut cls_buf = [0u16; 128];
            let clen = GetClassNameW(child, cls_buf.as_mut_ptr(), 128);
            let cls_raw = if clen > 0 {
                String::from_utf16_lossy(&cls_buf[..clen as usize])
            } else {
                String::new()
            };
            let role = map_win_class_role(&cls_raw);
            if role == "Text" && !ctx.include_static_text {
                return 1;
            }
            let tlen = SendMessageW(child, WM_GETTEXTLENGTH, 0, 0);
            let mut text = String::new();
            if tlen > 0 && tlen < 4096 {
                let mut tbuf = vec![0u16; (tlen + 1) as usize];
                let copied = SendMessageW(
                    child,
                    WM_GETTEXT,
                    (tlen + 1) as usize,
                    tbuf.as_mut_ptr() as LPARAM,
                );
                if copied > 0 {
                    text = String::from_utf16_lossy(&tbuf[..copied as usize])
                        .trim()
                        .to_string();
                }
            }
            if text.is_empty() {
                text = window_text_w(child).trim().to_string();
            }
            let label: String = text.chars().take(100).collect();
            if label.is_empty() && role == "Control" {
                return 1;
            }
            let lx = (gx - ctx.bounds.x).clamp(0, ctx.bounds.width.max(1) - 1);
            let ly = (gy - ctx.bounds.y).clamp(0, ctx.bounds.height.max(1) - 1);
            let lw = gw.clamp(1, (ctx.bounds.width - lx).max(1));
            let lh = gh.clamp(1, (ctx.bounds.height - ly).max(1));
            let key = (role.to_string(), label.clone(), lx / 10, ly / 10);
            if ctx.seen.insert(key) {
                let val = if matches!(role, "TextField" | "TextArea") {
                    label.clone()
                } else {
                    String::new()
                };
                ctx.results.push(UiElement {
                    id: 0,
                    role: role.to_string(),
                    raw_role: cls_raw,
                    label,
                    value: val,
                    bounds: Bounds { x: lx, y: ly, width: lw, height: lh },
                    center: Point { x: lx + lw / 2, y: ly + lh / 2 },
                    screen_bounds: Bounds { x: gx, y: gy, width: gw, height: gh },
                    screen_center: Point { x: gx + gw / 2, y: gy + gh / 2 },
                    token: String::new(),
                    enabled: None,
                    selected: None,
                    actions: Vec::new(),
                });
            }
        }
        1
    }

    let mut ctx = ChildCtx {
        bounds,
        max_elements,
        include_static_text,
        results: Vec::new(),
        seen: HashSet::new(),
    };
    unsafe {
        EnumChildWindows(hwnd, cb, &mut ctx as *mut ChildCtx as LPARAM);
    }

    if let Ok(mut map) = zero_uia_cache().lock() {
        if ctx.results.is_empty() {
            let prev = map.get(&window_id).map(|v| v.0).unwrap_or(0);
            map.insert(window_id, (prev + 1, Instant::now()));
        } else {
            map.remove(&window_id);
        }
    }

    ctx.results.sort_by_key(|e| (e.bounds.y / 14, e.bounds.x));
    ctx.results.truncate(max_elements.max(1));
    for (idx, item) in ctx.results.iter_mut().enumerate() {
        item.id = idx + 1;
    }
    ctx.results
}

fn resolve_child_client_xy(hwnd: HWND, gx: f64, gy: f64) -> (HWND, i32, i32) {
    unsafe {
        let mut pt = POINT {
            x: gx.round() as i32,
            y: gy.round() as i32,
        };
        ScreenToClient(hwnd, &mut pt);
        let child = ChildWindowFromPointEx(hwnd, pt, 0x0001 | 0x0002);
        if child != 0 && child != hwnd {
            let mut pt2 = POINT {
                x: gx.round() as i32,
                y: gy.round() as i32,
            };
            ScreenToClient(child, &mut pt2);
            return (child, pt2.x, pt2.y);
        }
        (hwnd, pt.x, pt.y)
    }
}

fn wm_btn_msgs(button: &str) -> Result<(u32, u32, usize), String> {
    match button.to_lowercase().as_str() {
        "left" => Ok((WM_LBUTTONDOWN, WM_LBUTTONUP, MK_LBUTTON)),
        "right" => Ok((WM_RBUTTONDOWN, WM_RBUTTONUP, MK_RBUTTON)),
        "middle" => Ok((WM_MBUTTONDOWN, WM_MBUTTONUP, MK_MBUTTON)),
        other => Err(format!("Unsupported mouse button: {other}")),
    }
}

fn phys_btn_flags(button: &str) -> Result<(u32, u32), String> {
    match button.to_lowercase().as_str() {
        "left" => Ok((MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)),
        "right" => Ok((MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)),
        "middle" => Ok((MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP)),
        other => Err(format!("Unsupported mouse button: {other}")),
    }
}

pub fn modifiers_to_mk_flags(modifiers: &[String]) -> usize {
    let mut flags = 0usize;
    for m in modifiers {
        match m.trim().to_lowercase().as_str() {
            "shift" | "shiftleft" | "shiftright" => flags |= MK_SHIFT,
            "ctrl" | "control" | "ctrlleft" | "ctrlright" => flags |= MK_CONTROL,
            _ => {}
        }
    }
    flags
}

pub fn post_move_in_window(
    window_id: u64,
    gx: f64,
    gy: f64,
    dragging: bool,
    button: &str,
    mk_mods: usize,
    use_physical: bool,
) -> Result<(), String> {
    if use_physical {
        unsafe {
            SetCursorPos(gx.round() as i32, gy.round() as i32);
        }
        return Ok(());
    }
    if window_id == 0 {
        return Err("No target application window resolved (window_id=0); specify 'app' so the physical mouse is never hijacked.".into());
    }
    let (_, _, mk) = wm_btn_msgs(button)?;
    let (th, cx, cy) = resolve_child_client_xy(window_id as HWND, gx, gy);
    let wp = if dragging { mk | mk_mods } else { mk_mods };
    unsafe {
        PostMessageW(th, WM_MOUSEMOVE, wp, make_lparam(cx, cy));
    }
    Ok(())
}

pub fn post_click_in_window(
    window_id: u64,
    gx: f64,
    gy: f64,
    button: &str,
    clicks: u32,
    interval_ms: u64,
    mk_mods: usize,
    use_physical: bool,
) -> Result<(), String> {
    post_click_in_window_ex(
        window_id,
        gx,
        gy,
        button,
        clicks,
        interval_ms,
        mk_mods,
        use_physical,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn post_click_in_window_ex(
    window_id: u64,
    gx: f64,
    gy: f64,
    button: &str,
    clicks: u32,
    interval_ms: u64,
    mk_mods: usize,
    use_physical: bool,
    allow_uia_invoke: bool,
) -> Result<(), String> {
    if use_physical {
        let (dn, up) = phys_btn_flags(button)?;
        let tag = crate::safety::CUA_EVENT_TAG as usize;
        unsafe {
            SetCursorPos(gx.round() as i32, gy.round() as i32);
            for i in 0..clicks.max(1) {
                mouse_event(dn, 0, 0, 0, tag);
                thread::sleep(Duration::from_millis(20));
                mouse_event(up, 0, 0, 0, tag);
                if i + 1 < clicks {
                    thread::sleep(Duration::from_millis(interval_ms));
                }
            }
        }
        return Ok(());
    }
    if window_id == 0 {
        return Err("No target application window resolved (window_id=0); specify 'app' so the physical mouse is never hijacked.".into());
    }
    uia::check_uipi_for_window(window_id)?;

    if allow_uia_invoke
        && button.eq_ignore_ascii_case("left")
        && mk_mods == 0
        && clicks <= 1
        && uia::uia_click_at_point(window_id, gx, gy, clicks)
    {
        return Ok(());
    }

    let (dn_msg, up_msg, mk) = wm_btn_msgs(button)?;
    let (th, cx, cy) = resolve_child_client_xy(window_id as HWND, gx, gy);
    let lp = make_lparam(cx, cy);
    unsafe {
        for i in 0..clicks.max(1) {
            PostMessageW(th, WM_MOUSEMOVE, mk_mods, lp);
            let msg = if i == 1 && button.eq_ignore_ascii_case("left") {
                WM_LBUTTONDBLCLK
            } else {
                dn_msg
            };
            PostMessageW(th, msg, mk | mk_mods, lp);
            thread::sleep(Duration::from_millis(20));
            PostMessageW(th, up_msg, mk_mods, lp);
            if i + 1 < clicks {
                thread::sleep(Duration::from_millis(interval_ms));
            }
        }
    }
    Ok(())
}

pub fn post_mouse_down_up(
    window_id: u64,
    gx: f64,
    gy: f64,
    button: &str,
    down: bool,
    mk_mods: usize,
    use_physical: bool,
) -> Result<(), String> {
    if use_physical {
        let (dn, up) = phys_btn_flags(button)?;
        unsafe {
            SetCursorPos(gx.round() as i32, gy.round() as i32);
            mouse_event(
                if down { dn } else { up },
                0,
                0,
                0,
                crate::safety::CUA_EVENT_TAG as usize,
            );
        }
        return Ok(());
    }
    if window_id == 0 {
        return Err("No target application window resolved (window_id=0); specify 'app' so the physical mouse is never hijacked.".into());
    }
    uia::check_uipi_for_window(window_id)?;
    let (dn_msg, up_msg, mk) = wm_btn_msgs(button)?;
    let (th, cx, cy) = resolve_child_client_xy(window_id as HWND, gx, gy);
    unsafe {
        PostMessageW(
            th,
            if down { dn_msg } else { up_msg },
            if down { mk | mk_mods } else { mk_mods },
            make_lparam(cx, cy),
        );
    }
    Ok(())
}

pub fn post_scroll_in_window(
    window_id: u64,
    gx: f64,
    gy: f64,
    clicks: i32,
    horizontal: i32,
    mk_mods: usize,
    use_physical: bool,
) -> Result<(), String> {
    if use_physical {
        let tag = crate::safety::CUA_EVENT_TAG as usize;
        unsafe {
            if clicks != 0 {
                mouse_event(MOUSEEVENTF_WHEEL, 0, 0, (clicks * 120) as u32, tag);
            }
            if horizontal != 0 {
                mouse_event(MOUSEEVENTF_HWHEEL, 0, 0, (horizontal * 120) as u32, tag);
            }
        }
        return Ok(());
    }
    if window_id == 0 {
        return Err("No target application window resolved (window_id=0); specify 'app' so the physical mouse is never hijacked.".into());
    }
    uia::check_uipi_for_window(window_id)?;
    let (th, _, _) = resolve_child_client_xy(window_id as HWND, gx, gy);
    let lp = make_lparam(gx.round() as i32, gy.round() as i32);
    unsafe {
        if clicks != 0 {
            let wp = ((((clicks * 120) as u32 & 0xFFFF) << 16) as WPARAM) | (mk_mods & 0xFFFF);
            PostMessageW(th, WM_MOUSEWHEEL, wp, lp);
        }
        if horizontal != 0 {
            let wp = ((((horizontal * 120) as u32 & 0xFFFF) << 16) as WPARAM) | (mk_mods & 0xFFFF);
            PostMessageW(th, WM_MOUSEHWHEEL, wp, lp);
        }
    }
    Ok(())
}

/// Resolve a key name to `(vk, shift_state_bits)` using the target window thread's active
/// keyboard layout via `VkKeyScanExW` for single-character keys (AZERTY/QWERTZ/ISO aware),
/// falling back cleanly to `vk_for_name`.
pub fn resolve_vk_stroke(window_id: u64, key: &str) -> Result<(u8, u8), String> {
    let trimmed = key.trim();
    let mut chars = trimmed.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        if ch.is_ascii() && (ch as u32) > 0x20 {
            let hkl = unsafe {
                let tid = if window_id > 0 {
                    let mut pid = 0u32;
                    GetWindowThreadProcessId(window_id as HWND, &mut pid)
                } else {
                    0
                };
                let layout = GetKeyboardLayout(tid);
                if layout != 0 {
                    layout
                } else {
                    GetKeyboardLayout(0)
                }
            };
            let scan = unsafe { VkKeyScanExW(ch as u16, hkl) };
            if scan != -1 {
                let vk = (scan & 0xFF) as u8;
                let shift_bits = ((scan >> 8) & 0xFF) as u8;
                if vk != 0 && vk != 0xFF {
                    return Ok((vk, shift_bits));
                }
            }
        }
    }
    vk_for_name(trimmed).map(|vk| (vk, 0))
}

pub fn post_key_hold(
    window_id: u64,
    key: &str,
    down: bool,
    use_physical: bool,
) -> Result<(), String> {
    let (vk, _) = resolve_vk_stroke(window_id, key)?;
    if !use_physical && window_id == 0 {
        return Err("No target application window resolved (window_id=0); specify 'app' so the physical keyboard is never hijacked.".into());
    }
    unsafe {
        if use_physical {
            keybd_event(
                vk,
                0,
                if down { 0 } else { KEYEVENTF_KEYUP },
                crate::safety::CUA_EVENT_TAG as usize,
            );
        } else {
            PostMessageW(
                window_id as HWND,
                if down { WM_KEYDOWN } else { WM_KEYUP },
                vk as WPARAM,
                0,
            );
        }
    }
    Ok(())
}

pub fn vk_for_name(key: &str) -> Result<u8, String> {
    let norm = key.trim().to_lowercase();
    if norm.len() == 1 {
        let b = norm.as_bytes()[0];
        if b.is_ascii_lowercase() {
            return Ok(b.to_ascii_uppercase());
        }
        if b.is_ascii_digit() {
            return Ok(b);
        }
    }
    match norm.as_str() {
        "backspace" => Ok(0x08),
        "tab" => Ok(0x09),
        "return" | "enter" => Ok(0x0D),
        "shift" => Ok(0x10),
        "shiftleft" => Ok(0xA0),
        "shiftright" => Ok(0xA1),
        "ctrl" | "control" => Ok(0x11),
        "ctrlleft" => Ok(0xA2),
        "ctrlright" => Ok(0xA3),
        "alt" | "option" => Ok(0x12),
        "altleft" => Ok(0xA4),
        "altright" => Ok(0xA5),
        "capslock" => Ok(0x14),
        "esc" | "escape" => Ok(0x1B),
        "space" => Ok(0x20),
        "pageup" | "pgup" => Ok(0x21),
        "pagedown" | "pgdn" => Ok(0x22),
        "end" => Ok(0x23),
        "home" => Ok(0x24),
        "left" => Ok(0x25),
        "up" => Ok(0x26),
        "right" => Ok(0x27),
        "down" => Ok(0x28),
        "delete" | "del" | "forwarddelete" => Ok(0x2E),
        "win" | "super" | "command" | "cmd" => Ok(0x5B),
        "f1" => Ok(0x70), "f2" => Ok(0x71), "f3" => Ok(0x72), "f4" => Ok(0x73),
        "f5" => Ok(0x74), "f6" => Ok(0x75), "f7" => Ok(0x76), "f8" => Ok(0x77),
        "f9" => Ok(0x78), "f10" => Ok(0x79), "f11" => Ok(0x7A), "f12" => Ok(0x7B),
        ";" => Ok(0xBA), "=" => Ok(0xBB), "," => Ok(0xBC), "-" => Ok(0xBD),
        "." => Ok(0xBE), "/" => Ok(0xBF), "`" => Ok(0xC0), "[" => Ok(0xDB),
        "\\" => Ok(0xDC), "]" => Ok(0xDD), "'" => Ok(0xDE),
        _ => Err(format!("Unsupported key name on Windows: {key}")),
    }
}

pub fn post_key_press(
    window_id: u64,
    key: &str,
    presses: u32,
    interval_ms: u64,
    use_physical: bool,
) -> Result<(), String> {
    if !use_physical && window_id == 0 {
        return Err("No target application window resolved (window_id=0); specify 'app' so the physical keyboard is never hijacked.".into());
    }
    if !use_physical {
        uia::check_uipi_for_window(window_id)?;
    }
    let (vk, shift_bits) = resolve_vk_stroke(window_id, key)?;
    let tag = crate::safety::CUA_EVENT_TAG as usize;
    let need_shift = use_physical && (shift_bits & 0x01) != 0;
    let need_ctrl = use_physical && (shift_bits & 0x02) != 0;
    let need_alt = use_physical && (shift_bits & 0x04) != 0;
    for i in 0..presses.max(1) {
        unsafe {
            if use_physical {
                if need_shift {
                    keybd_event(0x10, 0, 0, tag);
                }
                if need_ctrl {
                    keybd_event(0x11, 0, 0, tag);
                }
                if need_alt {
                    keybd_event(0x12, 0, 0, tag);
                }
                keybd_event(vk, 0, 0, tag);
                thread::sleep(Duration::from_millis(16));
                keybd_event(vk, 0, KEYEVENTF_KEYUP, tag);
                if need_alt {
                    keybd_event(0x12, 0, KEYEVENTF_KEYUP, tag);
                }
                if need_ctrl {
                    keybd_event(0x11, 0, KEYEVENTF_KEYUP, tag);
                }
                if need_shift {
                    keybd_event(0x10, 0, KEYEVENTF_KEYUP, tag);
                }
            } else {
                PostMessageW(window_id as HWND, WM_KEYDOWN, vk as WPARAM, 0);
                thread::sleep(Duration::from_millis(16));
                PostMessageW(window_id as HWND, WM_KEYUP, vk as WPARAM, 0);
            }
        }
        if i + 1 < presses {
            thread::sleep(Duration::from_millis(interval_ms));
        }
    }
    Ok(())
}

pub fn post_hotkey(window_id: u64, keys: &[String], use_physical: bool) -> Result<(), String> {
    if !use_physical && window_id == 0 {
        return Err("No target application window resolved (window_id=0); specify 'app' so the physical keyboard is never hijacked.".into());
    }
    if !use_physical {
        uia::check_uipi_for_window(window_id)?;
    }
    let mut vks = Vec::with_capacity(keys.len());
    for k in keys {
        let (vk, _) = resolve_vk_stroke(window_id, k)?;
        vks.push(vk);
    }
    let tag = crate::safety::CUA_EVENT_TAG as usize;
    unsafe {
        for &vk in &vks {
            if use_physical {
                keybd_event(vk, 0, 0, tag);
            } else {
                PostMessageW(window_id as HWND, WM_KEYDOWN, vk as WPARAM, 0);
            }
            thread::sleep(Duration::from_millis(12));
        }
        for &vk in vks.iter().rev() {
            if use_physical {
                keybd_event(vk, 0, KEYEVENTF_KEYUP, tag);
            } else {
                PostMessageW(window_id as HWND, WM_KEYUP, vk as WPARAM, 0);
            }
            thread::sleep(Duration::from_millis(12));
        }
    }
    Ok(())
}

fn send_physical_unicode_unit(unit: u16) {
    let tag = crate::safety::CUA_EVENT_TAG as usize;
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            u: InputUnion {
                ki: KEYBDINPUT {
                    w_vk: 0,
                    w_scan: unit,
                    dw_flags: KEYEVENTF_UNICODE,
                    time: 0,
                    dw_extra_info: tag,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            u: InputUnion {
                ki: KEYBDINPUT {
                    w_vk: 0,
                    w_scan: unit,
                    dw_flags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    time: 0,
                    dw_extra_info: tag,
                },
            },
        },
    ];
    unsafe {
        SendInput(2, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn post_write_text(
    window_id: u64,
    text: &str,
    interval_ms: u64,
    use_physical: bool,
) -> Result<(), String> {
    if !use_physical && window_id == 0 {
        return Err("No target application window resolved (window_id=0); specify 'app' so the physical keyboard is never hijacked.".into());
    }
    if !use_physical {
        uia::check_uipi_for_window(window_id)?;
        if let Some(outcome) = uia::uia_set_value_in_window(window_id, text, None) {
            if outcome.value_verified {
                return Ok(());
            }
        }
    }
    for ch in text.chars() {
        if ch == '\n' {
            post_key_press(window_id, "return", 1, 0, use_physical)?;
        } else if ch == '\t' {
            post_key_press(window_id, "tab", 1, 0, use_physical)?;
        } else if !use_physical {
            let mut buf = [0u16; 2];
            for u in ch.encode_utf16(&mut buf).iter().copied() {
                unsafe {
                    PostMessageW(window_id as HWND, WM_CHAR, u as WPARAM, 0);
                }
            }
        } else {
            let mut buf = [0u16; 2];
            for u in ch.encode_utf16(&mut buf).iter().copied() {
                send_physical_unicode_unit(u);
            }
        }
        if interval_ms > 0 {
            thread::sleep(Duration::from_millis(interval_ms));
        }
    }
    Ok(())
}

fn find_start_menu_shortcut(query: &str) -> Option<PathBuf> {
    let aliases: Vec<String> = expand_app_aliases(query)
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect();
    let mut roots = Vec::new();
    if let Ok(pd) = std::env::var("ProgramData") {
        roots.push(PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Ok(ad) = std::env::var("APPDATA") {
        roots.push(PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    fn walk_lnk(dir: &Path, depth: usize, aliases: &[String]) -> Option<PathBuf> {
        if depth > 3 || !dir.is_dir() {
            return None;
        }
        let rd = fs::read_dir(dir).ok()?;
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if let Some(hit) = walk_lnk(&p, depth + 1, aliases) {
                    return Some(hit);
                }
            } else if p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("lnk"))
                .unwrap_or(false)
            {
                let stem = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_lowercase();
                if aliases.iter().any(|a| !a.is_empty() && (stem == *a || stem.contains(a))) {
                    return Some(p);
                }
            }
        }
        None
    }
    for r in roots {
        if let Some(hit) = walk_lnk(&r, 0, &aliases) {
            return Some(hit);
        }
    }
    None
}

pub fn open_app(app_name: &str, background: bool) -> Result<(), String> {
    let trimmed = app_name.trim();
    let launch_target = if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || Path::new(trimmed).exists()
    {
        trimmed.to_string()
    } else if let Some(lnk) = find_start_menu_shortcut(trimmed) {
        lnk.to_string_lossy().into_owned()
    } else {
        trimmed.to_string()
    };

    let op_open: Vec<u16> = "open\0".encode_utf16().collect();
    let target_w: Vec<u16> = launch_target
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let show_cmd = if background { 4 } else { 1 }; // SW_SHOWNOACTIVATE = 4, SW_SHOWNORMAL = 1
    let rc = unsafe {
        ShellExecuteW(
            0,
            op_open.as_ptr(),
            target_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            show_cmd,
        )
    };
    if rc <= 32 {
        let _ = Command::new("cmd")
            .args(["/c", "start", "", &launch_target])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to launch {app_name}: {e}"))?;
    }
    Ok(())
}

pub fn activate_window_hwnd(window_id: u64) -> bool {
    if window_id == 0 {
        return false;
    }
    let hwnd = window_id as HWND;
    unsafe {
        if IsWindow(hwnd) == 0 {
            return false;
        }
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd) != 0
    }
}

pub fn activate_app(app_name: &str) -> Result<String, String> {
    if let Some(win) = resolve_app_window(app_name, 0) {
        if activate_window_hwnd(win.window_id) {
            return Ok(format!("activated {} (hwnd={})", win.title, win.window_id));
        }
    }
    let safe = app_name.replace('\'', "''");
    let out = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!("(New-Object -ComObject WScript.Shell).AppActivate('{safe}')"),
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("AppActivate failed: {e}"))?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn list_menus(window_id: u64) -> Result<Vec<MenuItemInfo>, String> {
    if window_id == 0 {
        return Err("Cannot list menus: invalid window_id=0".into());
    }
    let mut out = Vec::new();
    unsafe {
        let hmenu = GetMenu(window_id as HWND);
        if hmenu == 0 {
            return Err("Window exposes no standard Win32 HMENU".into());
        }
        unsafe fn walk_hmenu(
            hmenu: HMENU,
            prefix: &mut Vec<String>,
            depth: usize,
            out: &mut Vec<MenuItemInfo>,
        ) {
            if hmenu == 0 || depth > 3 || out.len() >= 300 {
                return;
            }
            let cnt = GetMenuItemCount(hmenu);
            for pos in 0..cnt {
                if out.len() >= 300 {
                    break;
                }
                let mut buf = [0u16; 256];
                let len = GetMenuStringW(
                    hmenu,
                    pos as u32,
                    buf.as_mut_ptr(),
                    buf.len() as i32,
                    MF_BYPOSITION,
                );
                if len <= 0 {
                    continue;
                }
                let raw = String::from_utf16_lossy(&buf[..len as usize]);
                let mut parts = raw.splitn(2, '\t');
                let label = parts.next().unwrap_or("").replace('&', "").trim().to_string();
                let shortcut = parts.next().unwrap_or("").trim().to_string();
                if label.is_empty() {
                    continue;
                }
                let state = GetMenuState(hmenu, pos as u32, MF_BYPOSITION);
                let enabled = (state & (MF_GRAYED | MF_DISABLED)) == 0;
                prefix.push(label);
                let sub = GetSubMenu(hmenu, pos);
                if sub != 0 {
                    walk_hmenu(sub, prefix, depth + 1, out);
                } else {
                    out.push(MenuItemInfo {
                        path: prefix.clone(),
                        enabled,
                        shortcut,
                    });
                }
                prefix.pop();
            }
        }
        let mut prefix = Vec::new();
        walk_hmenu(hmenu, &mut prefix, 0, &mut out);
    }
    Ok(out)
}

pub fn click_menu(window_id: u64, menu_path: &[String]) -> Result<String, String> {
    if window_id == 0 {
        return Err("Cannot click menu: invalid window_id=0".into());
    }
    if menu_path.is_empty() {
        return Err("menu path must contain at least one item".into());
    }
    unsafe {
        let mut hmenu = GetMenu(window_id as HWND);
        if hmenu == 0 {
            return Err("Window exposes no standard Win32 HMENU".into());
        }
        let mut matched = Vec::new();
        let mut target_cmd_id: Option<u32> = None;

        for (idx, seg) in menu_path.iter().enumerate() {
            let cnt = GetMenuItemCount(hmenu);
            let mut found_pos: Option<i32> = None;
            let mut found_label = String::new();
            for pos in 0..cnt {
                let mut buf = [0u16; 256];
                let len = GetMenuStringW(
                    hmenu,
                    pos as u32,
                    buf.as_mut_ptr(),
                    buf.len() as i32,
                    MF_BYPOSITION,
                );
                if len <= 0 {
                    continue;
                }
                let raw = String::from_utf16_lossy(&buf[..len as usize]);
                if menu_segment_matches(&raw, seg) {
                    found_pos = Some(pos);
                    found_label = raw.split('\t').next().unwrap_or(&raw).replace('&', "").trim().to_string();
                    break;
                }
            }
            let pos = found_pos.ok_or_else(|| {
                format!("Menu segment \"{seg}\" not found (matched: {:?})", matched)
            })?;
            matched.push(found_label);
            if idx + 1 == menu_path.len() {
                let state = GetMenuState(hmenu, pos as u32, MF_BYPOSITION);
                if (state & (MF_GRAYED | MF_DISABLED)) != 0 {
                    return Err(format!("Menu item \"{}\" is disabled", matched.join(" > ")));
                }
                let id = GetMenuItemID(hmenu, pos);
                if id == u32::MAX {
                    return Err(format!("Menu item \"{}\" has no command ID", matched.join(" > ")));
                }
                target_cmd_id = Some(id);
            } else {
                hmenu = GetSubMenu(hmenu, pos);
                if hmenu == 0 {
                    return Err(format!("Submenu not found under \"{}\"", matched.join(" > ")));
                }
            }
        }
        if let Some(cmd_id) = target_cmd_id {
            PostMessageW(window_id as HWND, WM_COMMAND, (cmd_id as usize) & 0xFFFF, 0);
            Ok(matched.join(" > "))
        } else {
            Err("Menu command ID could not be resolved".into())
        }
    }
}

fn class_name_w(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len > 0 {
        String::from_utf16_lossy(&buf[..len as usize])
    } else {
        String::new()
    }
}

fn find_win32_file_dialog(target_pid: u32) -> Option<HWND> {
    struct DlgSearch {
        pid: u32,
        exact: HWND,
        any_dlg: HWND,
    }
    extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> i32 {
        unsafe {
            let st = &mut *(lparam as *mut DlgSearch);
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let cls = class_name_w(hwnd);
            if cls == "#32770" {
                let mut wpid: u32 = 0;
                GetWindowThreadProcessId(hwnd, &mut wpid);
                if st.pid > 0 && wpid == st.pid {
                    st.exact = hwnd;
                    return 0;
                }
                if st.any_dlg == 0 {
                    st.any_dlg = hwnd;
                }
            }
            1
        }
    }
    let mut st = DlgSearch {
        pid: target_pid,
        exact: 0,
        any_dlg: 0,
    };
    unsafe {
        EnumWindows(cb, &mut st as *mut DlgSearch as LPARAM);
    }
    if st.exact != 0 {
        Some(st.exact)
    } else if st.any_dlg != 0 {
        Some(st.any_dlg)
    } else {
        None
    }
}

fn set_edit_text_w(edit_hwnd: HWND, text: &str) {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    unsafe {
        SendMessageW(edit_hwnd, WM_SETTEXT, 0, wide.as_ptr() as LPARAM);
    }
}

fn find_filename_edit(dlg: HWND) -> Option<HWND> {
    unsafe {
        let mut h = GetDlgItem(dlg, 0x047C);
        if h != 0 {
            let cls = class_name_w(h);
            if cls.eq_ignore_ascii_case("Edit") {
                return Some(h);
            }
            // ComboBoxEx32 -> ComboBox -> Edit
            struct EditFind {
                found: HWND,
            }
            extern "system" fn find_cb(child: HWND, lp: LPARAM) -> i32 {
                unsafe {
                    let s = &mut *(lp as *mut EditFind);
                    if class_name_w(child).eq_ignore_ascii_case("Edit") {
                        s.found = child;
                        return 0;
                    }
                    1
                }
            }
            let mut ef = EditFind { found: 0 };
            EnumChildWindows(h, find_cb, &mut ef as *mut EditFind as LPARAM);
            if ef.found != 0 {
                return Some(ef.found);
            }
        }
        // Fallback: last visible Edit inside dialog
        struct LastEdit {
            found: HWND,
        }
        extern "system" fn last_cb(child: HWND, lp: LPARAM) -> i32 {
            unsafe {
                let s = &mut *(lp as *mut LastEdit);
                if IsWindowVisible(child) != 0 && class_name_w(child).eq_ignore_ascii_case("Edit") {
                    s.found = child;
                }
                1
            }
        }
        let mut le = LastEdit { found: 0 };
        EnumChildWindows(dlg, last_cb, &mut le as *mut LastEdit as LPARAM);
        h = le.found;
        if h != 0 { Some(h) } else { None }
    }
}

pub fn drive_file_dialog(
    target_pid: u32,
    target_dir: &str,
    basenames: &[String],
    select_folder: bool,
    save_as: &str,
    confirm: bool,
    confirm_label: Option<&str>,
) -> Result<FileDialogResult, String> {
    let deadline = Instant::now() + Duration::from_millis(2500);
    let mut dlg: Option<HWND> = None;
    while Instant::now() < deadline {
        dlg = find_win32_file_dialog(target_pid);
        if dlg.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(120));
    }
    let dlg = dlg.ok_or_else(|| "No Win32 #32770 file open/save dialog found.".to_string())?;
    let edit = find_filename_edit(dlg)
        .ok_or_else(|| "Could not find filename Edit control in Win32 file dialog.".to_string())?;

    let ok_btn = unsafe { GetDlgItem(dlg, 1) };
    let mut btn_label = if ok_btn != 0 {
        window_text_w(ok_btn).replace('&', "")
    } else {
        confirm_label.unwrap_or("打开").to_string()
    };
    if btn_label.trim().is_empty() {
        btn_label = "确定".to_string();
    }

    if select_folder || (!target_dir.is_empty() && basenames.is_empty() && save_as.is_empty()) {
        set_edit_text_w(edit, target_dir);
    } else if !save_as.is_empty() {
        let full = if target_dir.is_empty() {
            save_as.to_string()
        } else {
            Path::new(target_dir).join(save_as).to_string_lossy().into_owned()
        };
        set_edit_text_w(edit, &full);
    } else if basenames.len() == 1 {
        let full = if target_dir.is_empty() {
            basenames[0].clone()
        } else {
            Path::new(target_dir).join(&basenames[0]).to_string_lossy().into_owned()
        };
        set_edit_text_w(edit, &full);
    } else {
        // Multi-file: navigate into target_dir first, then inject quoted basenames
        if !target_dir.is_empty() {
            set_edit_text_w(edit, target_dir);
            unsafe {
                if ok_btn != 0 {
                    SendMessageW(ok_btn, BM_CLICK, 0, 0);
                } else {
                    PostMessageW(edit, WM_KEYDOWN, 0x0D, 0);
                    PostMessageW(edit, WM_KEYUP, 0x0D, 0);
                }
            }
            thread::sleep(Duration::from_millis(320));
        }
        let quoted: Vec<String> = basenames.iter().map(|b| format!("\"{b}\"")).collect();
        set_edit_text_w(edit, &quoted.join(" "));
    }

    let mut confirmed = false;
    if confirm {
        thread::sleep(Duration::from_millis(80));
        unsafe {
            if ok_btn != 0 {
                PostMessageW(ok_btn, BM_CLICK, 0, 0);
                confirmed = true;
            } else {
                PostMessageW(edit, WM_KEYDOWN, 0x0D, 0);
                PostMessageW(edit, WM_KEYUP, 0x0D, 0);
                confirmed = true;
            }
        }
    }

    let selected_count = basenames.len();
    Ok(FileDialogResult {
        ok: true,
        directory: target_dir.to_string(),
        selected_files: basenames.to_vec(),
        selected_count,
        save_as: save_as.to_string(),
        confirmed,
        button_clicked: if confirmed { btn_label.clone() } else { String::new() },
        message: format!("Win32 file dialog processed {selected_count} file(s), confirmed={confirmed}"),
    })
}

pub fn quit_app(app_name: &str) -> Result<String, String> {
    let img_name = if app_name.to_lowercase().ends_with(".exe") {
        app_name.to_string()
    } else {
        format!("{app_name}.exe")
    };
    let out = Command::new("taskkill")
        .args(["/IM", &img_name])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("taskkill failed: {e}"))?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn run_shell(command: &str) -> Result<ShellOutput, String> {
    let out = Command::new("cmd")
        .args(["/C", command])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("cmd /C failed: {e}"))?;
    Ok(ShellOutput {
        returncode: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

pub fn set_clipboard_text(text: &str) {
    let _ = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "Set-Clipboard -Value ([Console]::In.ReadToEnd())",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .and_then(|mut child| {
            if let Some(mut stdin) = child.stdin.take() {
                use std::io::Write;
                let _ = stdin.write_all(text.as_bytes());
            }
            child.wait()
        });
}
