use std::collections::{HashMap, VecDeque};
use std::fs;
use std::net::UdpSocket;
use std::ptr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::hud_client::{hud_state_path, record_emergency_stop, HudAnnotationItem, HudStateFile};
use crate::types::Bounds;
use crate::windows::{
    ensure_dpi_aware, list_windows, resolve_app_window_from_list, GetWindowRect, IsIconic,
    IsWindow, IsWindowVisible, HDC, HGDIOBJ, HWND, LPARAM, POINT, RECT, WPARAM,
};

const PAD_X: i32 = 14;
const PAD_TOP: i32 = 42;
const PAD_BOTTOM: i32 = 14;
const MIN_OVERLAY_WIDTH: i32 = 340;

const IDLE_TIMEOUT_SEC: f64 = 12.0;
const RIPPLE_DURATION_SEC: f64 = 0.50;
const WINDOW_POLL_INTERVAL_SEC: f64 = 0.08;

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_LAYERED: u32 = 0x0008_0000;
const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const LWA_COLORKEY: u32 = 0x0000_0001;
const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;
const GW_HWNDPREV: u32 = 3;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_NOZORDER: u32 = 0x0004;
const SW_SHOWNOACTIVATE: i32 = 4;
const SW_HIDE: i32 = 0;
const WM_PAINT: u32 = 0x000F;
const PM_REMOVE: u32 = 0x0001;
const PS_SOLID: i32 = 0;
const TRANSPARENT_BK: i32 = 1;
const DT_LEFT: u32 = 0x0000;
const DT_VCENTER: u32 = 0x0004;
const DT_SINGLELINE: u32 = 0x0020;
const DT_CENTER: u32 = 0x0001;

// Color-key BGR = #010203
const CHROMA_KEY_BGR: u32 = 0x0003_0201;

// BGR executive accent colors for up to 4 concurrent tracks
const TRACK_COLORS_BGR: [u32; 4] = [
    0x00F7_8F4D, // Royal Sapphire (#4D8FF7)
    0x00E0_BD38, // Platinum Cyan (#38BDE0)
    0x0096_C733, // Emerald Sage (#33C796)
    0x00F2_7A8C, // Muted Indigo (#8C7AF2)
];

#[repr(C)]
struct WNDCLASSEXW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: extern "system" fn(HWND, u32, WPARAM, LPARAM) -> isize,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: isize,
    h_icon: isize,
    h_cursor: isize,
    hbr_background: isize,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: isize,
}

#[repr(C)]
#[derive(Default)]
struct MSG {
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    time: u32,
    pt: POINT,
}

#[repr(C)]
#[derive(Default)]
struct PAINTSTRUCT {
    hdc: HDC,
    f_erase: i32,
    rc_paint: RECT,
    f_restore: i32,
    f_inc_update: i32,
    rgb_reserved: [u8; 32],
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> isize;
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassExW(lpwcx: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(
        dw_ex_style: u32,
        lp_class_name: *const u16,
        lp_window_name: *const u16,
        dw_style: u32,
        x: i32,
        y: i32,
        n_width: i32,
        n_height: i32,
        hwnd_parent: HWND,
        h_menu: isize,
        h_instance: isize,
        lp_param: *const std::ffi::c_void,
    ) -> HWND;
    fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> isize;
    fn DestroyWindow(hwnd: HWND) -> i32;
    fn ShowWindow(hwnd: HWND, n_cmd_show: i32) -> i32;
    fn SetLayeredWindowAttributes(hwnd: HWND, cr_key: u32, b_alpha: u8, dw_flags: u32) -> i32;
    fn SetWindowDisplayAffinity(hwnd: HWND, dw_affinity: u32) -> i32;
    fn GetWindow(hwnd: HWND, u_cmd: u32) -> HWND;
    fn SetWindowPos(
        hwnd: HWND,
        hwnd_insert_after: HWND,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        u_flags: u32,
    ) -> i32;
    fn PeekMessageW(
        lp_msg: *mut MSG,
        hwnd: HWND,
        w_msg_filter_min: u32,
        w_msg_filter_max: u32,
        w_remove_msg: u32,
    ) -> i32;
    fn TranslateMessage(lp_msg: *const MSG) -> i32;
    fn DispatchMessageW(lp_msg: *const MSG) -> isize;
    fn InvalidateRect(hwnd: HWND, lp_rect: *const RECT, b_erase: i32) -> i32;
    fn BeginPaint(hwnd: HWND, lp_paint: *mut PAINTSTRUCT) -> HDC;
    fn EndPaint(hwnd: HWND, lp_paint: *const PAINTSTRUCT) -> i32;
    fn FillRect(hdc: HDC, lprc: *const RECT, hbr: HGDIOBJ) -> i32;
    fn DrawTextW(hdc: HDC, lpch_text: *const u16, cch_text: i32, lprc: *mut RECT, format: u32) -> i32;
    fn SetWindowsHookExW(
        id_hook: i32,
        lpfn: extern "system" fn(i32, WPARAM, LPARAM) -> isize,
        hmod: isize,
        dw_thread_id: u32,
    ) -> isize;
    fn UnhookWindowsHookEx(hhk: isize) -> i32;
    fn CallNextHookEx(hhk: isize, n_code: i32, wparam: WPARAM, lparam: LPARAM) -> isize;
}

#[repr(C)]
struct KBDLLHOOKSTRUCT {
    vk_code: u32,
    scan_code: u32,
    flags: u32,
    time: u32,
    dw_extra_info: usize,
}

static WIN_LAST_ESC: Mutex<Option<Instant>> = Mutex::new(None);

extern "system" fn win_ll_kbd_proc(n_code: i32, wparam: WPARAM, lparam: LPARAM) -> isize {
    const WM_KEYDOWN: usize = 0x0100;
    const WM_SYSKEYDOWN: usize = 0x0104;
    const VK_ESCAPE: u32 = 0x1B;
    if n_code >= 0 && (wparam == WM_KEYDOWN || wparam == WM_SYSKEYDOWN) && lparam != 0 {
        unsafe {
            let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
            if kb.dw_extra_info != crate::safety::CUA_EVENT_TAG as usize && kb.vk_code == VK_ESCAPE {
                let now = Instant::now();
                let mut is_double = false;
                if let Ok(mut g) = WIN_LAST_ESC.lock() {
                    if let Some(prev) = *g {
                        if now.duration_since(prev).as_secs_f64() <= 1.0 {
                            is_double = true;
                            *g = None;
                        } else {
                            *g = Some(now);
                        }
                    } else {
                        *g = Some(now);
                    }
                }
                if is_double {
                    record_emergency_stop("double_esc");
                }
                if let Ok(mut hg) = WIN_HUD_GLOBAL.lock() {
                    if let Some(ref mut st) = *hg {
                        for tr in st.tracks.values_mut() {
                            tr.annotations.clear();
                            if is_double {
                                tr.action = "⏹ 已触发急停 (Esc×2)".to_string();
                                tr.last_event = now;
                            }
                            if tr.visible && tr.overlay_hwnd != 0 {
                                InvalidateRect(tr.overlay_hwnd, ptr::null(), 0);
                            }
                        }
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(0, n_code, wparam, lparam) }
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateSolidBrush(color: u32) -> HGDIOBJ;
    fn CreatePen(i_style: i32, c_width: i32, color: u32) -> HGDIOBJ;
    fn GetStockObject(i: i32) -> HGDIOBJ;
    fn SelectObject(hdc: HDC, h: HGDIOBJ) -> HGDIOBJ;
    fn DeleteObject(ho: HGDIOBJ) -> i32;
    fn RoundRect(hdc: HDC, left: i32, top: i32, right: i32, bottom: i32, width: i32, height: i32) -> i32;
    fn Ellipse(hdc: HDC, left: i32, top: i32, right: i32, bottom: i32) -> i32;
    fn Polygon(hdc: HDC, apt: *const POINT, cpt: i32) -> i32;
    fn MoveToEx(hdc: HDC, x: i32, y: i32, lppt: *mut POINT) -> i32;
    fn LineTo(hdc: HDC, x: i32, y: i32) -> i32;
    fn SetBkMode(hdc: HDC, mode: i32) -> i32;
    fn SetTextColor(hdc: HDC, color: u32) -> u32;
    fn CreateFontW(
        c_height: i32,
        c_width: i32,
        c_escapement: i32,
        c_orientation: i32,
        c_weight: i32,
        b_italic: u32,
        b_underline: u32,
        b_strike_out: u32,
        i_char_set: u32,
        i_out_precision: u32,
        i_clip_precision: u32,
        i_quality: u32,
        i_pitch_and_family: u32,
        psz_face_name: *const u16,
    ) -> HGDIOBJ;
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct WinRipple {
    x: f64,
    y: f64,
    button: String,
    started_at: Instant,
    delay_sec: f64,
}

struct WinAnnotation {
    item: HudAnnotationItem,
    created_at: Instant,
}

fn win_annotation_bgr(color: &str) -> u32 {
    match color.trim().to_lowercase().as_str() {
        "emerald" | "green" => 0x008F_CC33,
        "sapphire" | "blue" => 0x00FA_944D,
        "crimson" | "red" => 0x005C_57F2,
        _ => 0x0038_B8FA, // Warm executive amber in BGR
    }
}

struct WinAppTrack {
    #[allow(dead_code)]
    target_hwnd: HWND,
    app_name: String,
    palette_idx: usize,
    action: String,
    bounds: Option<Bounds>,
    last_event: Instant,
    cx: Option<f64>,
    cy: Option<f64>,
    trail: VecDeque<(f64, f64, Instant)>,
    ripples: Vec<WinRipple>,
    annotations: Vec<WinAnnotation>,
    overlay_hwnd: HWND,
    visible: bool,
}

struct WinHudState {
    tracks: HashMap<HWND, WinAppTrack>,
    order: Vec<HWND>,
    overlay_to_target: HashMap<HWND, HWND>,
}

static WIN_HUD_GLOBAL: Mutex<Option<WinHudState>> = Mutex::new(None);

extern "system" fn hud_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> isize {
    if msg == WM_PAINT {
        let mut ps = PAINTSTRUCT::default();
        unsafe {
            let hdc = BeginPaint(hwnd, &mut ps);
            paint_overlay_hwnd(hwnd, hdc, ps.rc_paint);
            EndPaint(hwnd, &ps);
        }
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe fn paint_overlay_hwnd(ov_hwnd: HWND, hdc: HDC, paint_rc: RECT) {
    // Clear with chroma key so window is transparent everywhere we don't draw.
    let bg_brush = CreateSolidBrush(CHROMA_KEY_BGR);
    FillRect(hdc, &paint_rc, bg_brush);
    DeleteObject(bg_brush);

    let Ok(guard) = WIN_HUD_GLOBAL.lock() else {
        return;
    };
    let Some(ref st) = *guard else {
        return;
    };
    let Some(&target_hwnd) = st.overlay_to_target.get(&ov_hwnd) else {
        return;
    };
    let Some(tr) = st.tracks.get(&target_hwnd) else {
        return;
    };
    if !tr.visible {
        return;
    }
    let Some(wb) = tr.bounds else {
        return;
    };

    let visible_list: Vec<HWND> = st
        .order
        .iter()
        .copied()
        .filter(|h| st.tracks.get(h).map(|t| t.visible).unwrap_or(false))
        .collect();
    let total_vis = visible_list.len();
    let rank = visible_list.iter().position(|&h| h == target_hwnd).map(|i| i + 1).unwrap_or(1);

    let col = TRACK_COLORS_BGR[tr.palette_idx % TRACK_COLORS_BGR.len()];
    let (bx, by, bw, bh) = (wb.x, wb.y, wb.width, wb.height);
    let (ox, oy) = (bx - PAD_X, by - PAD_TOP);

    // 1. Sleek architectural hollow rounded border strictly around the controlled app window
    let null_brush = GetStockObject(5); // NULL_BRUSH
    let border_pen = CreatePen(PS_SOLID, 2, col);
    let old_pen = SelectObject(hdc, border_pen);
    let old_brush = SelectObject(hdc, null_brush);
    RoundRect(hdc, PAD_X, PAD_TOP, PAD_X + bw, PAD_TOP + bh, 12, 12);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
    DeleteObject(border_pen);

    // 2. Top-left executive obsidian squircle control capsule
    let label = if total_vis > 1 {
        if tr.action.is_empty() {
            format!("协同控制 [{rank}/{total_vis}] · {}", tr.app_name)
        } else {
            format!("协同控制 [{rank}/{total_vis}] · {}  |  {}", tr.app_name, tr.action)
        }
    } else if tr.action.is_empty() {
        format!("正在控制 · {}", tr.app_name)
    } else {
        format!("正在控制 · {}  |  {}", tr.app_name, tr.action)
    };
    let pill_w = ((label.chars().count() as i32) * 11 + 42).max(150);
    let (px0, py0) = if by < 36 {
        (PAD_X + 12, PAD_TOP + 40)
    } else {
        (PAD_X + 6, 9)
    };
    let pill_brush = CreateSolidBrush(0x001E_140F); // Deep obsidian (#0F141E)
    let pill_pen = CreatePen(PS_SOLID, 1, col);
    let op = SelectObject(hdc, pill_pen);
    let ob = SelectObject(hdc, pill_brush);
    RoundRect(hdc, px0, py0, px0 + pill_w, py0 + 25, 12, 12);
    SelectObject(hdc, op);
    SelectObject(hdc, ob);
    DeleteObject(pill_pen);
    DeleteObject(pill_brush);

    // Emerald jewel status indicator
    let dot_brush = CreateSolidBrush(0x0094_D634); // Emerald (#34D694)
    let dot_pen = CreatePen(PS_SOLID, 1, 0x0094_D634);
    let op2 = SelectObject(hdc, dot_pen);
    let ob2 = SelectObject(hdc, dot_brush);
    Ellipse(hdc, px0 + 10, py0 + 9, px0 + 17, py0 + 16);
    SelectObject(hdc, op2);
    SelectObject(hdc, ob2);
    DeleteObject(dot_pen);
    DeleteObject(dot_brush);

    let font_face = to_wide("Microsoft YaHei UI");
    let font = CreateFontW(14, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 0, 0, font_face.as_ptr());
    let of = SelectObject(hdc, font);
    SetBkMode(hdc, TRANSPARENT_BK);
    SetTextColor(hdc, 0x00FF_F8F4);
    let mut text_rc = RECT {
        left: px0 + 24,
        top: py0,
        right: px0 + pill_w - 8,
        bottom: py0 + 25,
    };
    let wlabel = to_wide(&label);
    DrawTextW(hdc, wlabel.as_ptr(), (wlabel.len() - 1) as i32, &mut text_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    SelectObject(hdc, of);
    DeleteObject(font);

    let now = Instant::now();

    // 3. Connected silk light-ribbon trail strictly inside window rect
    if tr.trail.len() >= 2 {
        let t_pen = CreatePen(PS_SOLID, 2, col);
        let opt = SelectObject(hdc, t_pen);
        for idx in 1..tr.trail.len() {
            let (tx0, ty0, _) = tr.trail[idx - 1];
            let (tx1, ty1, _) = tr.trail[idx];
            let dist = ((tx1 - tx0).powi(2) + (ty1 - ty0).powi(2)).sqrt();
            if dist > 180.0 || dist < 0.5 {
                continue;
            }
            let (c0x, c0y) = wb.clamp_point(tx0, ty0);
            let (c1x, c1y) = wb.clamp_point(tx1, ty1);
            let x0 = ((c0x.round() as i32) - ox).clamp(PAD_X, PAD_X + bw);
            let y0 = ((c0y.round() as i32) - oy).clamp(PAD_TOP, PAD_TOP + bh);
            let x1 = ((c1x.round() as i32) - ox).clamp(PAD_X, PAD_X + bw);
            let y1 = ((c1y.round() as i32) - oy).clamp(PAD_TOP, PAD_TOP + bh);
            MoveToEx(hdc, x0, y0, ptr::null_mut());
            LineTo(hdc, x1, y1);
        }
        SelectObject(hdc, opt);
        DeleteObject(t_pen);
    }

    // 4. Precision concentric sonar click ripples inside window rect
    for rp in &tr.ripples {
        let el = now.duration_since(rp.started_at).as_secs_f64() - rp.delay_sec;
        if el < 0.0 || el > RIPPLE_DURATION_SEC {
            continue;
        }
        let prog = el / RIPPLE_DURATION_SEC;
        let eased = 1.0 - (1.0 - prog).powi(3);
        let rad = (5.0 + eased * 24.0).round() as i32;
        let rx = (rp.x.round() as i32) - ox;
        let ry = (rp.y.round() as i32) - oy;
        let rcol = if rp.button == "right" { 0x0052_BDF5 } else { col };
        let rpen = CreatePen(PS_SOLID, 2, rcol);
        let op3 = SelectObject(hdc, rpen);
        let ob3 = SelectObject(hdc, null_brush);
        Ellipse(
            hdc,
            (rx - rad).max(PAD_X),
            (ry - rad).max(PAD_TOP),
            (rx + rad).min(PAD_X + bw),
            (ry + rad).min(PAD_TOP + bh),
        );
        SelectObject(hdc, op3);
        SelectObject(hdc, ob3);
        DeleteObject(rpen);
    }

    // 5. Sleek 4-vertex obsidian precision chevron dart cursor + AI monogram strictly inside window
    if let (Some(cx_g), Some(cy_g)) = (tr.cx, tr.cy) {
        let (cxc, cyc) = wb.clamp_point(cx_g, cy_g);
        let cx = (cxc.round() as i32) - ox;
        let cy = (cyc.round() as i32) - oy;
        let poly = [
            POINT { x: cx, y: cy },
            POINT { x: (cx + 1).min(PAD_X + bw), y: (cy + 19).min(PAD_TOP + bh) },
            POINT { x: (cx + 6).min(PAD_X + bw), y: (cy + 14).min(PAD_TOP + bh) },
            POINT { x: (cx + 14).min(PAD_X + bw), y: (cy + 12).min(PAD_TOP + bh) },
        ];
        let cbrush = CreateSolidBrush(0x0021_1712); // Obsidian-graphite (#121721)
        let cpen = CreatePen(PS_SOLID, 2, 0x00FF_FFFF);
        let op4 = SelectObject(hdc, cpen);
        let ob4 = SelectObject(hdc, cbrush);
        Polygon(hdc, poly.as_ptr(), poly.len() as i32);
        SelectObject(hdc, op4);
        SelectObject(hdc, ob4);
        DeleteObject(cpen);
        DeleteObject(cbrush);

        let tx1 = if cx + 36 <= PAD_X + bw { cx + 13 } else { (cx - 26).max(PAD_X + 4) };
        let ty1 = if cy + 28 <= PAD_TOP + bh { cy + 14 } else { (cy - 18).max(PAD_TOP + 4) };
        let tb = CreateSolidBrush(0x001E_140F);
        let tp = CreatePen(PS_SOLID, 1, col);
        let op5 = SelectObject(hdc, tp);
        let ob5 = SelectObject(hdc, tb);
        RoundRect(hdc, tx1, ty1, tx1 + 20, ty1 + 13, 6, 6);
        SelectObject(hdc, op5);
        SelectObject(hdc, ob5);
        DeleteObject(tp);
        DeleteObject(tb);

        let ai_font = CreateFontW(10, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 0, 0, font_face.as_ptr());
        let oaf = SelectObject(hdc, ai_font);
        let mut arc = RECT { left: tx1, top: ty1, right: tx1 + 20, bottom: ty1 + 13 };
        let wai = to_wide("AI");
        DrawTextW(hdc, wai.as_ptr(), 2, &mut arc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        SelectObject(hdc, oaf);
        DeleteObject(ai_font);
    }

    // 6. Guide Mode visual teaching annotations (highlight / circle / point / arrow / card)
    for ann in &tr.annotations {
        let it = &ann.item;
        let acol = win_annotation_bgr(&it.color);
        let ax = (it.x.round() as i32) - ox;
        let ay = (it.y.round() as i32) - oy;
        let shape = it.shape.trim().to_lowercase();
        let apen = CreatePen(PS_SOLID, 2, acol);
        let prev_p = SelectObject(hdc, apen);
        let prev_b = SelectObject(hdc, null_brush);
        let mut lx = ax;
        let mut ly = (ay - 22).max(2);

        match shape.as_str() {
            "highlight" | "box" | "rect" => {
                let aw = it.width.max(20.0).round() as i32;
                let ah = it.height.max(18.0).round() as i32;
                RoundRect(hdc, ax, ay, ax + aw, ay + ah, 10, 10);
            }
            "circle" | "point" => {
                let rad = it.radius.clamp(12.0, 120.0).round() as i32;
                Ellipse(hdc, ax - rad, ay - rad, ax + rad, ay + rad);
                lx = ax + rad + 6;
                ly = (ay - 10).max(2);
            }
            "arrow" => {
                let tx = (it.to_x.round() as i32) - ox;
                let ty = (it.to_y.round() as i32) - oy;
                MoveToEx(hdc, ax, ay, ptr::null_mut());
                LineTo(hdc, tx, ty);
                let dx = (tx - ax) as f64;
                let dy = (ty - ay) as f64;
                let len = (dx * dx + dy * dy).sqrt().max(1.0);
                let ux = dx / len;
                let uy = dy / len;
                let bx = (tx as f64) - ux * 12.0;
                let by = (ty as f64) - uy * 12.0;
                let tri = [
                    POINT { x: tx, y: ty },
                    POINT { x: (bx - uy * 6.0).round() as i32, y: (by + ux * 6.0).round() as i32 },
                    POINT { x: (bx + uy * 6.0).round() as i32, y: (by - ux * 6.0).round() as i32 },
                ];
                let tbrush = CreateSolidBrush(acol);
                let ob_t = SelectObject(hdc, tbrush);
                Polygon(hdc, tri.as_ptr(), 3);
                SelectObject(hdc, ob_t);
                DeleteObject(tbrush);
            }
            _ => {
                lx = ax;
                ly = ay.max(2);
            }
        }
        SelectObject(hdc, prev_p);
        SelectObject(hdc, prev_b);
        DeleteObject(apen);

        if !it.label.trim().is_empty() {
            let txt = it.label.trim();
            let pw = ((txt.chars().count() as i32) * 9 + 18).clamp(52, 320);
            let ph = 22;
            let pbg = CreateSolidBrush(0x0021_1712);
            let pbd = CreatePen(PS_SOLID, 1, acol);
            let op_l = SelectObject(hdc, pbd);
            let ob_l = SelectObject(hdc, pbg);
            RoundRect(hdc, lx, ly, lx + pw, ly + ph, 8, 8);
            SelectObject(hdc, op_l);
            SelectObject(hdc, ob_l);
            DeleteObject(pbd);
            DeleteObject(pbg);

            let lfont = CreateFontW(13, 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 0, 0, font_face.as_ptr());
            let olf = SelectObject(hdc, lfont);
            let wlbl = to_wide(txt);
            let mut lrc = RECT { left: lx + 8, top: ly, right: lx + pw - 6, bottom: ly + ph };
            DrawTextW(hdc, wlbl.as_ptr(), (wlbl.len() - 1) as i32, &mut lrc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            SelectObject(hdc, olf);
            DeleteObject(lfont);
        }
    }
}

pub fn run_hud_daemon(host: &str, port: u16) -> Result<(), String> {
    ensure_dpi_aware();
    let sock = UdpSocket::bind(format!("{host}:{port}"))
        .or_else(|_| UdpSocket::bind(format!("{host}:0")))
        .map_err(|e| format!("HUD UDP bind failed: {e}"))?;
    sock.set_nonblocking(true)
        .map_err(|e| format!("HUD set_nonblocking failed: {e}"))?;
    let bound_port = sock.local_addr().map(|a| a.port()).unwrap_or(port);

    let class_name = to_wide("ComputerUseHudOverlayClass");
    let win_title = to_wide("Computer Use HUD");
    let h_instance = unsafe { GetModuleHandleW(ptr::null()) };

    let wc = WNDCLASSEXW {
        cb_size: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfn_wnd_proc: hud_wnd_proc,
        cb_cls_extra: 0,
        cb_wnd_extra: 0,
        h_instance,
        h_icon: 0,
        h_cursor: 0,
        hbr_background: 0,
        lpsz_menu_name: ptr::null(),
        lpsz_class_name: class_name.as_ptr(),
        h_icon_sm: 0,
    };
    unsafe {
        RegisterClassExW(&wc);
    }

    if let Ok(mut g) = WIN_HUD_GLOBAL.lock() {
        *g = Some(WinHudState {
            tracks: HashMap::new(),
            order: Vec::new(),
            overlay_to_target: HashMap::new(),
        });
    }

    let state_path = hud_state_path();
    if let Some(parent) = state_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let st_file = HudStateFile {
        pid: std::process::id(),
        host: host.to_string(),
        port: bound_port,
    };
    let _ = fs::write(&state_path, serde_json::to_string_pretty(&st_file).unwrap_or_default());

    let own_pid = std::process::id();
    let kbd_hook = unsafe { SetWindowsHookExW(13 /* WH_KEYBOARD_LL */, win_ll_kbd_proc, 0, 0) };
    let mut next_palette = 0usize;
    let mut last_poll = Instant::now();
    let mut buf = [0u8; 8192];
    let mut running = true;

    while running {
        // 1. Drain UDP events
        loop {
            match sock.recv_from(&mut buf) {
                Ok((n, _)) => {
                    if let Ok(msg) = serde_json::from_slice::<Value>(&buf[..n]) {
                        let mtype = msg.get("type").and_then(Value::as_str).unwrap_or("");
                        if mtype == "shutdown" {
                            running = false;
                            break;
                        }
                        handle_win_hud_msg(
                            &msg,
                            own_pid,
                            &mut next_palette,
                            &class_name,
                            &win_title,
                            h_instance,
                        );
                    }
                }
                Err(_) => break,
            }
        }
        if !running {
            break;
        }

        // 2. Sync bounds, Z-order & fadeouts every 80ms
        let now = Instant::now();
        if now.duration_since(last_poll).as_secs_f64() >= WINDOW_POLL_INTERVAL_SEC {
            last_poll = now;
            sync_win_tracks(now);
        }

        // 3. Redraw active overlays
        if let Ok(mut g) = WIN_HUD_GLOBAL.lock() {
            if let Some(ref mut st) = *g {
                for tr in st.tracks.values_mut() {
                    while let Some(&(_, _, ts)) = tr.trail.front() {
                        if now.duration_since(ts).as_secs_f64() > 0.35 {
                            tr.trail.pop_front();
                        } else {
                            break;
                        }
                    }
                    tr.ripples.retain(|r| {
                        now.duration_since(r.started_at).as_secs_f64() <= (RIPPLE_DURATION_SEC + r.delay_sec)
                    });
                    tr.annotations.retain(|a| {
                        now.duration_since(a.created_at).as_secs_f64() <= a.item.ttl_sec
                    });
                    if tr.visible && tr.overlay_hwnd != 0 {
                        unsafe {
                            InvalidateRect(tr.overlay_hwnd, ptr::null(), 0);
                        }
                    }
                }
            }
        }

        // 4. Pump Win32 messages non-blocking
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, 0, 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        std::thread::sleep(Duration::from_millis(16));
    }

    if kbd_hook != 0 {
        unsafe {
            UnhookWindowsHookEx(kbd_hook);
        }
    }

    // Cleanup all overlay windows
    if let Ok(mut g) = WIN_HUD_GLOBAL.lock() {
        if let Some(mut st) = g.take() {
            for (_, tr) in st.tracks.drain() {
                if tr.overlay_hwnd != 0 {
                    unsafe {
                        DestroyWindow(tr.overlay_hwnd);
                    }
                }
            }
        }
    }
    if let Ok(raw) = fs::read_to_string(&state_path) {
        if let Ok(cur) = serde_json::from_str::<HudStateFile>(&raw) {
            if cur.pid == own_pid {
                let _ = fs::remove_file(&state_path);
            }
        }
    }
    Ok(())
}

fn handle_win_hud_msg(
    msg: &Value,
    own_pid: u32,
    next_palette: &mut usize,
    class_name: &[u16],
    win_title: &[u16],
    h_instance: isize,
) {
    let mtype = msg.get("type").and_then(Value::as_str).unwrap_or("");
    let Ok(mut g) = WIN_HUD_GLOBAL.lock() else {
        return;
    };
    let Some(ref mut st) = *g else {
        return;
    };

    if mtype == "clear_annotations" {
        let twid = msg.get("window_id").and_then(Value::as_u64).unwrap_or(0) as HWND;
        let tapp = msg.get("app").and_then(Value::as_str).unwrap_or("").trim().to_lowercase();
        for (&h, tr) in st.tracks.iter_mut() {
            let matched = if twid != 0 {
                h == twid
            } else if !tapp.is_empty() {
                tr.app_name.to_lowercase().contains(&tapp)
            } else {
                true
            };
            if matched {
                tr.annotations.clear();
            }
        }
        return;
    }

    if mtype == "clear" {
        let twid = msg.get("window_id").and_then(Value::as_u64).unwrap_or(0) as HWND;
        let tapp = msg.get("app").and_then(Value::as_str).unwrap_or("").trim().to_lowercase();
        let drop_keys: Vec<HWND> = if twid != 0 {
            vec![twid]
        } else if !tapp.is_empty() {
            st.tracks
                .iter()
                .filter(|(_, tr)| tr.app_name.to_lowercase().contains(&tapp))
                .map(|(&h, _)| h)
                .collect()
        } else {
            st.tracks.keys().copied().collect()
        };
        for h in drop_keys {
            st.order.retain(|&x| x != h);
            if let Some(tr) = st.tracks.remove(&h) {
                st.overlay_to_target.remove(&tr.overlay_hwnd);
                if tr.overlay_hwnd != 0 {
                    unsafe {
                        DestroyWindow(tr.overlay_hwnd);
                    }
                }
            }
        }
        return;
    }

    let mut hwnd = msg.get("window_id").and_then(Value::as_u64).unwrap_or(0) as HWND;
    let mut app_name = msg.get("app").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let mut bounds: Option<Bounds> = msg
        .get("bounds")
        .and_then(|v| serde_json::from_value::<Bounds>(v.clone()).ok())
        .filter(|b| b.width > 0 && b.height > 0);

    if hwnd == 0 && !app_name.is_empty() {
        let live = list_windows(true, own_pid);
        if let Some(w) = resolve_app_window_from_list(&app_name, &live) {
            hwnd = w.window_id as HWND;
            if !w.owner.is_empty() {
                app_name = w.owner;
            }
            if bounds.is_none() {
                bounds = Some(w.bounds);
            }
        }
    }
    if hwnd == 0 {
        return;
    }

    let now = Instant::now();
    let mut is_new = false;
    let tr = st.tracks.entry(hwnd).or_insert_with(|| {
        is_new = true;
        let pidx = *next_palette % TRACK_COLORS_BGR.len();
        *next_palette += 1;
        WinAppTrack {
            target_hwnd: hwnd,
            app_name: if app_name.is_empty() { format!("Window {hwnd}") } else { app_name.clone() },
            palette_idx: pidx,
            action: String::new(),
            bounds,
            last_event: now,
            cx: None,
            cy: None,
            trail: VecDeque::with_capacity(14),
            ripples: Vec::new(),
            annotations: Vec::new(),
            overlay_hwnd: 0,
            visible: false,
        }
    });
    if is_new {
        st.order.push(hwnd);
    }

    tr.last_event = now;
    if !app_name.is_empty() {
        tr.app_name = app_name;
    }
    if let Some(b) = bounds {
        tr.bounds = Some(b);
    }
    if let Some(act) = msg.get("action").and_then(Value::as_str) {
        tr.action = act.trim().to_string();
    }

    if mtype == "cursor" {
        let mut x = msg.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let mut y = msg.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        if let Some(b) = tr.bounds {
            (x, y) = b.clamp_point(x, y);
        }
        tr.cx = Some(x);
        tr.cy = Some(y);
        if tr.trail.len() >= 12 {
            tr.trail.pop_front();
        }
        tr.trail.push_back((x, y, now));
    } else if mtype == "click" {
        let mut x = msg.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let mut y = msg.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        if let Some(b) = tr.bounds {
            (x, y) = b.clamp_point(x, y);
        }
        tr.cx = Some(x);
        tr.cy = Some(y);
        let btn = msg.get("button").and_then(Value::as_str).unwrap_or("left").to_string();
        let clicks = msg.get("clicks").and_then(Value::as_u64).unwrap_or(1).clamp(1, 3) as usize;
        for i in 0..clicks {
            tr.ripples.push(WinRipple {
                x,
                y,
                button: btn.clone(),
                started_at: now,
                delay_sec: (i as f64) * 0.11,
            });
        }
    } else if mtype == "annotate" {
        let replace = msg.get("replace").and_then(Value::as_bool).unwrap_or(false);
        if replace {
            tr.annotations.clear();
        }
        if let Some(arr) = msg.get("items").and_then(Value::as_array) {
            for raw_item in arr.iter().take(24) {
                if let Ok(mut item) = serde_json::from_value::<HudAnnotationItem>(raw_item.clone()) {
                    if item.ttl_sec <= 0.0 {
                        item.ttl_sec = 18.0;
                    }
                    item.ttl_sec = item.ttl_sec.clamp(1.0, 120.0);
                    tr.annotations.push(WinAnnotation {
                        item,
                        created_at: now,
                    });
                }
            }
        }
    }

    if tr.overlay_hwnd == 0 {
        if let Some(b) = tr.bounds {
            let ox = b.x - PAD_X;
            let oy = b.y - PAD_TOP;
            let ow = (b.width + PAD_X * 2).max(MIN_OVERLAY_WIDTH);
            let oh = b.height + PAD_TOP + PAD_BOTTOM;
            unsafe {
                let ov = CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class_name.as_ptr(),
                    win_title.as_ptr(),
                    WS_POPUP,
                    ox,
                    oy,
                    ow,
                    oh,
                    0,
                    0,
                    h_instance,
                    ptr::null(),
                );
                if ov != 0 {
                    SetLayeredWindowAttributes(ov, CHROMA_KEY_BGR, 0, LWA_COLORKEY);
                    SetWindowDisplayAffinity(ov, WDA_EXCLUDEFROMCAPTURE);
                    ShowWindow(ov, SW_SHOWNOACTIVATE);
                    tr.overlay_hwnd = ov;
                    tr.visible = true;
                    st.overlay_to_target.insert(ov, hwnd);
                }
            }
        }
    }
}

fn sync_win_tracks(now: Instant) {
    let Ok(mut g) = WIN_HUD_GLOBAL.lock() else {
        return;
    };
    let Some(ref mut st) = *g else {
        return;
    };
    let mut expired = Vec::new();
    for (&hwnd, tr) in st.tracks.iter_mut() {
        if now.duration_since(tr.last_event).as_secs_f64() > IDLE_TIMEOUT_SEC
            && tr.annotations.is_empty()
        {
            expired.push(hwnd);
            continue;
        }
        unsafe {
            if IsWindow(hwnd) == 0 || IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                if tr.overlay_hwnd != 0 && tr.visible {
                    ShowWindow(tr.overlay_hwnd, SW_HIDE);
                    tr.visible = false;
                }
                continue;
            }
            let mut r = RECT::default();
            GetWindowRect(hwnd, &mut r);
            let bw = r.right - r.left;
            let bh = r.bottom - r.top;
            if bw < 60 || bh < 40 {
                continue;
            }
            if let Some(old_b) = tr.bounds {
                let dx = (r.left - old_b.x) as f64;
                let dy = (r.top - old_b.y) as f64;
                if dx.abs() > 0.5 || dy.abs() > 0.5 {
                    for ann in tr.annotations.iter_mut() {
                        ann.item.x += dx;
                        ann.item.y += dy;
                        ann.item.to_x += dx;
                        ann.item.to_y += dy;
                    }
                }
            }
            tr.bounds = Some(Bounds { x: r.left, y: r.top, width: bw, height: bh });
            if tr.overlay_hwnd == 0 {
                continue;
            }
            if !tr.visible {
                ShowWindow(tr.overlay_hwnd, SW_SHOWNOACTIVATE);
                tr.visible = true;
            }
            let ox = r.left - PAD_X;
            let oy = r.top - PAD_TOP;
            let ow = (bw + PAD_X * 2).max(MIN_OVERLAY_WIDTH);
            let oh = bh + PAD_TOP + PAD_BOTTOM;
            let prev = GetWindow(hwnd, GW_HWNDPREV);
            if prev == tr.overlay_hwnd {
                SetWindowPos(tr.overlay_hwnd, 0, ox, oy, ow, oh, SWP_NOACTIVATE | SWP_NOZORDER);
            } else {
                SetWindowPos(tr.overlay_hwnd, prev, ox, oy, ow, oh, SWP_NOACTIVATE);
            }
        }
    }
    for h in expired {
        st.order.retain(|&x| x != h);
        if let Some(tr) = st.tracks.remove(&h) {
            st.overlay_to_target.remove(&tr.overlay_hwnd);
            if tr.overlay_hwnd != 0 {
                unsafe {
                    DestroyWindow(tr.overlay_hwnd);
                }
            }
        }
    }
}
