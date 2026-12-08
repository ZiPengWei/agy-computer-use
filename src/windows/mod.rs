pub mod hud;
pub mod ocr;

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Mutex, Once, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use image::RgbaImage;

use crate::types::{ActiveApp, Bounds, Permissions, Point, ShellOutput, UiElement, WindowInfo};

pub type HWND = isize;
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

const WM_GETTEXT: u32 = 0x000D;
const WM_GETTEXTLENGTH: u32 = 0x000E;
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
    fn ScreenToClient(hwnd: HWND, lp_point: *mut POINT) -> i32;
    fn ChildWindowFromPointEx(hwnd_parent: HWND, pt: POINT, flags: u32) -> HWND;
    fn PostMessageW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> i32;
    fn SendMessageW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> isize;
    fn GetDC(hwnd: HWND) -> HDC;
    fn GetWindowDC(hwnd: HWND) -> HDC;
    fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
    fn PrintWindow(hwnd: HWND, hdc_blt: HDC, n_flags: u32) -> i32;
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
    let ql = qt.to_lowercase();
    wins.iter()
        .find(|w| w.title.to_lowercase().contains(&ql) || w.owner.to_lowercase().contains(&ql))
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

        if rows > 0 {
            return bgra_to_rgba_image(w as u32, h as u32, buf);
        }
    }
    screenshot(Some(Bounds {
        x: r.left,
        y: r.top,
        width: w,
        height: h,
    }))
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
    if use_physical {
        let (dn, up) = phys_btn_flags(button)?;
        unsafe {
            SetCursorPos(gx.round() as i32, gy.round() as i32);
            for i in 0..clicks.max(1) {
                mouse_event(dn, 0, 0, 0, 0);
                thread::sleep(Duration::from_millis(20));
                mouse_event(up, 0, 0, 0, 0);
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
            mouse_event(if down { dn } else { up }, 0, 0, 0, 0);
        }
        return Ok(());
    }
    if window_id == 0 {
        return Err("No target application window resolved (window_id=0); specify 'app' so the physical mouse is never hijacked.".into());
    }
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
        unsafe {
            if clicks != 0 {
                mouse_event(MOUSEEVENTF_WHEEL, 0, 0, (clicks * 120) as u32, 0);
            }
            if horizontal != 0 {
                mouse_event(MOUSEEVENTF_HWHEEL, 0, 0, (horizontal * 120) as u32, 0);
            }
        }
        return Ok(());
    }
    if window_id == 0 {
        return Err("No target application window resolved (window_id=0); specify 'app' so the physical mouse is never hijacked.".into());
    }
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

pub fn post_key_hold(
    window_id: u64,
    key: &str,
    down: bool,
    use_physical: bool,
) -> Result<(), String> {
    let vk = vk_for_name(key)?;
    if !use_physical && window_id == 0 {
        return Err("No target application window resolved (window_id=0); specify 'app' so the physical keyboard is never hijacked.".into());
    }
    unsafe {
        if use_physical {
            keybd_event(vk, 0, if down { 0 } else { KEYEVENTF_KEYUP }, 0);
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
    let vk = vk_for_name(key)?;
    for i in 0..presses.max(1) {
        unsafe {
            if use_physical {
                keybd_event(vk, 0, 0, 0);
                thread::sleep(Duration::from_millis(20));
                keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
            } else {
                PostMessageW(window_id as HWND, WM_KEYDOWN, vk as WPARAM, 0);
                thread::sleep(Duration::from_millis(20));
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
    let mut vks = Vec::with_capacity(keys.len());
    for k in keys {
        vks.push(vk_for_name(k)?);
    }
    unsafe {
        for &vk in &vks {
            if use_physical {
                keybd_event(vk, 0, 0, 0);
            } else {
                PostMessageW(window_id as HWND, WM_KEYDOWN, vk as WPARAM, 0);
            }
            thread::sleep(Duration::from_millis(15));
        }
        for &vk in vks.iter().rev() {
            if use_physical {
                keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
            } else {
                PostMessageW(window_id as HWND, WM_KEYUP, vk as WPARAM, 0);
            }
            thread::sleep(Duration::from_millis(15));
        }
    }
    Ok(())
}

fn send_physical_unicode_unit(unit: u16) {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            u: InputUnion {
                ki: KEYBDINPUT {
                    w_vk: 0,
                    w_scan: unit,
                    dw_flags: KEYEVENTF_UNICODE,
                    time: 0,
                    dw_extra_info: 0,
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
                    dw_extra_info: 0,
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

pub fn open_app(app_name: &str, background: bool) -> Result<(), String> {
    if background {
        let _ = Command::new("cmd")
            .args(["/c", "start", "/min", "", app_name])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to launch {app_name}: {e}"))?;
    } else {
        let _ = Command::new("cmd")
            .args(["/c", "start", "", app_name])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to launch {app_name}: {e}"))?;
    }
    Ok(())
}

pub fn activate_app(app_name: &str) -> Result<String, String> {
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
