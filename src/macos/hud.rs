use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::fs;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use objc::declare::ClassDecl;
use objc::runtime::{Class, Object, Sel, BOOL, NO, YES};
use objc::{class, msg_send, sel, sel_impl};
use serde_json::Value;

use crate::hud_client::{hud_state_path, HudStateFile};
use crate::macos::ax::{
    list_windows, nsstring_from_str, resolve_app_window_from_list, AutoReleasePool, CGPoint,
    CGRect, CGSize,
};
use crate::types::Bounds;

const IDLE_TIMEOUT_SEC: f64 = 12.0;
const FADE_DURATION_SEC: f64 = 1.0;
const RIPPLE_DURATION_SEC: f64 = 0.50;
const WINDOW_POLL_INTERVAL_SEC: f64 = 0.08;
const FPS_INTERVAL_SEC: f64 = 1.0 / 60.0;

const PAD_X: f64 = 14.0;
const PAD_TOP: f64 = 42.0;
const PAD_BOTTOM: f64 = 14.0;
const MIN_OVERLAY_WIDTH: f64 = 340.0;

const NS_WINDOW_ABOVE: isize = 1;
const NS_NORMAL_WINDOW_LEVEL: isize = 0;
const NS_WINDOW_SHARING_NONE: usize = 0;
const NS_BACKING_STORE_BUFFERED: usize = 2;
const NS_APP_ACTIVATION_POLICY_ACCESSORY: isize = 1;
const NS_WINDOW_COLLECTION_BEHAVIOR: usize = 8 | 64 | 256;

const TRACK_PALETTES: [(f64, f64, f64); 4] = [
    (1.00, 0.55, 0.26), // Warm Orange
    (0.22, 0.74, 0.98), // Sky Cyan
    (0.20, 0.84, 0.60), // Emerald
    (0.66, 0.55, 0.98), // Soft Violet
];

static SIGNAL_QUIT: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_signal(_sig: libc::c_int) {
    SIGNAL_QUIT.store(true, Ordering::SeqCst);
}

#[derive(Clone)]
struct ClickRipple {
    x: f64,
    y: f64,
    button: String,
    started_at: Instant,
    delay_sec: f64,
}

struct AppOverlayTrack {
    window_id: u64,
    target_app: String,
    display_app_name: String,
    palette_idx: usize,
    pid: u32,
    action_label: String,
    bounds: Option<Bounds>,
    visible_alpha: f64,
    last_event_at: Instant,
    cursor_x: Option<f64>,
    cursor_y: Option<f64>,
    dragging: bool,
    last_click_press_at: Option<Instant>,
    trail: VecDeque<(f64, f64, Instant)>,
    ripples: Vec<ClickRipple>,
    ns_window: *mut Object,
    ns_view: *mut Object,
    overlay_wid: u64,
    ordered_visible: bool,
    last_frame: Option<(f64, f64, f64, f64)>,
    needs_redraw: bool,
}

struct HudController {
    sock: UdpSocket,
    own_pid: u32,
    start_time: Instant,
    tracks: HashMap<u64, AppOverlayTrack>,
    track_order: Vec<u64>,
    next_palette_idx: usize,
    last_window_poll: Instant,
    should_quit: bool,
    view_class: *const Class,
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSFontAttributeName: *mut Object;
    static NSForegroundColorAttributeName: *mut Object;
}

unsafe fn rgba(r: f64, g: f64, b: f64, a: f64) -> *mut Object {
    msg_send![
        class!(NSColor),
        colorWithCalibratedRed: r
        green: g
        blue: b
        alpha: a.clamp(0.0, 1.0)
    ]
}

unsafe fn primary_screen_height() -> f64 {
    let screens: *mut Object = msg_send![class!(NSScreen), screens];
    if screens.is_null() {
        return 1080.0;
    }
    let count: usize = msg_send![screens, count];
    if count == 0 {
        return 1080.0;
    }
    let first: *mut Object = msg_send![screens, objectAtIndex: 0usize];
    let frame: CGRect = msg_send![first, frame];
    frame.size.height
}

fn compute_cocoa_frame(bounds: Bounds) -> CGRect {
    let bx = bounds.x as f64;
    let by = bounds.y as f64;
    let bw = bounds.width as f64;
    let bh = bounds.height as f64;
    let ox = bx - PAD_X;
    let oy = by - PAD_TOP;
    let ow = (bw + PAD_X * 2.0).max(MIN_OVERLAY_WIDTH);
    let oh = bh + PAD_TOP + PAD_BOTTOM;
    let primary_h = unsafe { primary_screen_height() };
    let cocoa_y = primary_h - (oy + oh);
    CGRect {
        origin: CGPoint { x: ox, y: cocoa_y },
        size: CGSize { width: ow, height: oh },
    }
}

impl HudController {
    fn ensure_track_window(track: &mut AppOverlayTrack, ctrl_ptr: *mut c_void, view_cls: *const Class) {
        if !track.ns_window.is_null() {
            return;
        }
        let Some(bounds) = track.bounds else {
            return;
        };
        let frame = compute_cocoa_frame(bounds);
        unsafe {
            let win_alloc: *mut Object = msg_send![class!(NSWindow), alloc];
            let win: *mut Object = msg_send![
                win_alloc,
                initWithContentRect: frame
                styleMask: 0usize // NSWindowStyleMaskBorderless
                backing: NS_BACKING_STORE_BUFFERED
                defer: NO
            ];
            if win.is_null() {
                return;
            }
            let clear: *mut Object = msg_send![class!(NSColor), clearColor];
            let _: () = msg_send![win, setOpaque: NO];
            let _: () = msg_send![win, setBackgroundColor: clear];
            let _: () = msg_send![win, setIgnoresMouseEvents: YES];
            let _: () = msg_send![win, setHasShadow: NO];
            let _: () = msg_send![win, setLevel: NS_NORMAL_WINDOW_LEVEL];
            let _: () = msg_send![win, setSharingType: NS_WINDOW_SHARING_NONE];
            let _: () = msg_send![win, setCollectionBehavior: NS_WINDOW_COLLECTION_BEHAVIOR];

            let view_rect = CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: frame.size,
            };
            let view_alloc: *mut Object = msg_send![view_cls, alloc];
            let view: *mut Object = msg_send![view_alloc, initWithFrame: view_rect];
            (*view).set_ivar::<*mut c_void>("_ctrl_ptr", ctrl_ptr);
            (*view).set_ivar::<u64>("_track_wid", track.window_id);
            let _: () = msg_send![win, setContentView: view];

            let ov_num: isize = msg_send![win, windowNumber];
            track.ns_window = win;
            track.ns_view = view;
            track.overlay_wid = ov_num.max(0) as u64;
            track.last_frame = Some((frame.origin.x, frame.origin.y, frame.size.width, frame.size.height));
        }
    }

    fn order_track_above_target(track: &mut AppOverlayTrack) {
        if track.ns_window.is_null() || track.window_id == 0 {
            return;
        }
        unsafe {
            let _: () = msg_send![
                track.ns_window,
                orderWindow: NS_WINDOW_ABOVE
                relativeTo: track.window_id as isize
            ];
            let ov_num: isize = msg_send![track.ns_window, windowNumber];
            track.overlay_wid = ov_num.max(0) as u64;
            track.ordered_visible = true;
        }
    }

    fn hide_and_remove_track(&mut self, wid: u64) {
        self.track_order.retain(|&w| w != wid);
        if let Some(mut tr) = self.tracks.remove(&wid) {
            if !tr.ns_window.is_null() {
                unsafe {
                    let _: () = msg_send![tr.ns_window, orderOut: std::ptr::null::<Object>()];
                    let _: () = msg_send![tr.ns_window, close];
                }
                tr.ns_window = std::ptr::null_mut();
                tr.ns_view = std::ptr::null_mut();
            }
        }
    }

    fn drain_udp(&mut self, ctrl_ptr: *mut c_void) {
        let mut buf = [0u8; 8192];
        loop {
            match self.sock.recv_from(&mut buf) {
                Ok((n, _)) => {
                    if let Ok(val) = serde_json::from_slice::<Value>(&buf[..n]) {
                        self.handle_message(&val, ctrl_ptr);
                    }
                }
                Err(_) => break,
            }
        }
    }

    fn handle_message(&mut self, msg: &Value, ctrl_ptr: *mut c_void) {
        let mtype = msg.get("type").and_then(Value::as_str).unwrap_or("");
        if mtype == "shutdown" {
            self.should_quit = true;
            return;
        }
        if mtype == "clear" {
            let twid = msg.get("window_id").and_then(Value::as_u64).unwrap_or(0);
            let tapp = msg.get("app").and_then(Value::as_str).unwrap_or("").trim().to_lowercase();
            if twid > 0 {
                self.hide_and_remove_track(twid);
            } else if !tapp.is_empty() {
                let to_drop: Vec<u64> = self
                    .tracks
                    .iter()
                    .filter(|(_, tr)| {
                        tr.target_app.to_lowercase().contains(&tapp)
                            || tr.display_app_name.to_lowercase().contains(&tapp)
                    })
                    .map(|(&w, _)| w)
                    .collect();
                for w in to_drop {
                    self.hide_and_remove_track(w);
                }
            } else {
                let all: Vec<u64> = self.tracks.keys().copied().collect();
                for w in all {
                    self.hide_and_remove_track(w);
                }
            }
            return;
        }

        let mut wid = msg.get("window_id").and_then(Value::as_u64).unwrap_or(0);
        let mut pid = msg.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32;
        let mut app_name = msg.get("app").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let mut bounds: Option<Bounds> = msg
            .get("bounds")
            .and_then(|v| serde_json::from_value::<Bounds>(v.clone()).ok())
            .filter(|b| b.width > 0 && b.height > 0);

        if wid == 0 && !app_name.is_empty() {
            let app_l = app_name.to_lowercase();
            if let Some((&existing_w, _)) = self.tracks.iter().find(|(_, tr)| {
                tr.target_app.to_lowercase() == app_l || tr.display_app_name.to_lowercase() == app_l
            }) {
                wid = existing_w;
            } else {
                let live = list_windows(true, self.own_pid);
                if let Some(w) = resolve_app_window_from_list(&app_name, &live) {
                    wid = w.window_id;
                    if pid == 0 {
                        pid = w.pid;
                    }
                    if !w.owner.is_empty() {
                        app_name = w.owner;
                    }
                    if bounds.is_none() {
                        bounds = Some(w.bounds);
                    }
                }
            }
        }
        if wid == 0 {
            return;
        }

        let now = Instant::now();
        let view_cls = self.view_class;
        let mut is_new = false;
        let track = self.tracks.entry(wid).or_insert_with(|| {
            is_new = true;
            let pidx = self.next_palette_idx % TRACK_PALETTES.len();
            self.next_palette_idx += 1;
            AppOverlayTrack {
                window_id: wid,
                target_app: if app_name.is_empty() { format!("Window {wid}") } else { app_name.clone() },
                display_app_name: if app_name.is_empty() { format!("Window {wid}") } else { app_name.clone() },
                palette_idx: pidx,
                pid,
                action_label: String::new(),
                bounds,
                visible_alpha: 1.0,
                last_event_at: now,
                cursor_x: None,
                cursor_y: None,
                dragging: false,
                last_click_press_at: None,
                trail: VecDeque::with_capacity(16),
                ripples: Vec::new(),
                ns_window: std::ptr::null_mut(),
                ns_view: std::ptr::null_mut(),
                overlay_wid: 0,
                ordered_visible: false,
                last_frame: None,
                needs_redraw: true,
            }
        });
        if is_new {
            self.track_order.push(wid);
            self.last_window_poll = now.checked_sub(std::time::Duration::from_secs(1)).unwrap_or(now);
        }

        track.visible_alpha = 1.0;
        track.last_event_at = now;
        track.needs_redraw = true;
        if !app_name.is_empty() {
            track.target_app = app_name.clone();
            track.display_app_name = app_name;
        }
        if pid > 0 {
            track.pid = pid;
        }
        if let Some(b) = bounds {
            track.bounds = Some(b);
        }
        if let Some(act) = msg.get("action").and_then(Value::as_str) {
            track.action_label = act.trim().to_string();
        }

        if mtype == "cursor" {
            let mut x = msg.get("x").and_then(Value::as_f64).unwrap_or(0.0);
            let mut y = msg.get("y").and_then(Value::as_f64).unwrap_or(0.0);
            if let Some(b) = track.bounds {
                (x, y) = b.clamp_point(x, y);
            }
            track.cursor_x = Some(x);
            track.cursor_y = Some(y);
            track.dragging = msg.get("dragging").and_then(Value::as_bool).unwrap_or(false);
            if track.trail.len() >= 15 {
                track.trail.pop_front();
            }
            track.trail.push_back((x, y, now));
        } else if mtype == "click" {
            let mut x = msg.get("x").and_then(Value::as_f64).unwrap_or(0.0);
            let mut y = msg.get("y").and_then(Value::as_f64).unwrap_or(0.0);
            if let Some(b) = track.bounds {
                (x, y) = b.clamp_point(x, y);
            }
            let btn = msg.get("button").and_then(Value::as_str).unwrap_or("left").to_string();
            let clicks = msg.get("clicks").and_then(Value::as_u64).unwrap_or(1).clamp(1, 3) as usize;
            track.cursor_x = Some(x);
            track.cursor_y = Some(y);
            track.dragging = false;
            track.last_click_press_at = Some(now);
            if track.trail.len() >= 15 {
                track.trail.pop_front();
            }
            track.trail.push_back((x, y, now));
            for i in 0..clicks {
                track.ripples.push(ClickRipple {
                    x,
                    y,
                    button: btn.clone(),
                    started_at: now,
                    delay_sec: (i as f64) * 0.11,
                });
            }
        }

        if track.bounds.is_some() && track.ns_window.is_null() {
            Self::ensure_track_window(track, ctrl_ptr, view_cls);
            Self::order_track_above_target(track);
        }
    }

    fn sync_windows_and_z_order(&mut self, ctrl_ptr: *mut c_void) {
        if self.tracks.is_empty() {
            return;
        }
        // Include our own overlay windows by passing hud_pid = 0!
        let all_wins = list_windows(true, 0);
        let mut normal_order: HashMap<u64, (usize, String, u32, Bounds)> = HashMap::new();
        let mut normal_pids: Vec<u32> = Vec::new();
        for w in all_wins {
            if w.layer != 0 {
                continue;
            }
            let z = normal_pids.len();
            normal_pids.push(w.pid);
            normal_order.insert(w.window_id, (z, w.owner, w.pid, w.bounds));
        }

        let view_cls = self.view_class;
        for (&wid, track) in self.tracks.iter_mut() {
            let Some((target_z, owner, pid, live_bounds)) = normal_order.get(&wid) else {
                if !track.ns_window.is_null() && track.ordered_visible {
                    unsafe {
                        let _: () = msg_send![track.ns_window, orderOut: std::ptr::null::<Object>()];
                    }
                    track.ordered_visible = false;
                }
                continue;
            };

            if !owner.is_empty() {
                track.display_app_name = owner.clone();
            }
            if *pid > 0 {
                track.pid = *pid;
            }

            if let (Some(old_b), Some(cx), Some(cy)) = (track.bounds, track.cursor_x, track.cursor_y) {
                let dx = (live_bounds.x - old_b.x) as f64;
                let dy = (live_bounds.y - old_b.y) as f64;
                if dx.abs() > 0.5 || dy.abs() > 0.5 {
                    let (nx, ny) = live_bounds.clamp_point(cx + dx, cy + dy);
                    track.cursor_x = Some(nx);
                    track.cursor_y = Some(ny);
                    track.trail.clear();
                }
            }
            track.bounds = Some(*live_bounds);

            Self::ensure_track_window(track, ctrl_ptr, view_cls);
            if track.ns_window.is_null() {
                continue;
            }

            let new_frame = compute_cocoa_frame(*live_bounds);
            let nf = (
                new_frame.origin.x,
                new_frame.origin.y,
                new_frame.size.width,
                new_frame.size.height,
            );
            let frame_changed = match track.last_frame {
                Some(lf) => {
                    (nf.0 - lf.0).abs() > 0.5
                        || (nf.1 - lf.1).abs() > 0.5
                        || (nf.2 - lf.2).abs() > 0.5
                        || (nf.3 - lf.3).abs() > 0.5
                }
                None => true,
            };
            if frame_changed {
                unsafe {
                    let _: () = msg_send![track.ns_window, setFrame: new_frame display: NO];
                    let vr = CGRect {
                        origin: CGPoint { x: 0.0, y: 0.0 },
                        size: new_frame.size,
                    };
                    let _: () = msg_send![track.ns_view, setFrame: vr];
                }
                track.last_frame = Some(nf);
                track.needs_redraw = true;
            }

            let ov_z = normal_order.get(&track.overlay_wid).map(|v| v.0);
            let z_aligned = track.ordered_visible
                && match ov_z {
                    Some(oz) if oz < *target_z => {
                        normal_pids[(oz + 1)..*target_z].iter().all(|&p| p == track.pid)
                    }
                    _ => false,
                };
            if !z_aligned {
                Self::order_track_above_target(track);
            }
        }
    }

    fn tick(&mut self, ctrl_ptr: *mut c_void) {
        let _pool = AutoReleasePool::new();
        self.drain_udp(ctrl_ptr);
        if self.should_quit || SIGNAL_QUIT.load(Ordering::SeqCst) {
            let all: Vec<u64> = self.tracks.keys().copied().collect();
            for w in all {
                self.hide_and_remove_track(w);
            }
            unsafe {
                let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
                let _: () = msg_send![app, terminate: std::ptr::null::<Object>()];
            }
            return;
        }

        let now = Instant::now();
        if !self.tracks.is_empty() && now.duration_since(self.last_window_poll).as_secs_f64() >= WINDOW_POLL_INTERVAL_SEC {
            self.last_window_poll = now;
            self.sync_windows_and_z_order(ctrl_ptr);
        }

        let mut expired = Vec::new();
        for (&wid, track) in self.tracks.iter_mut() {
            while let Some(&(_, _, ts)) = track.trail.front() {
                if now.duration_since(ts).as_secs_f64() > 0.35 {
                    track.trail.pop_front();
                    track.needs_redraw = true;
                } else {
                    break;
                }
            }
            let before_rip = track.ripples.len();
            track.ripples.retain(|r| {
                now.duration_since(r.started_at).as_secs_f64() <= (RIPPLE_DURATION_SEC + r.delay_sec)
            });
            if track.ripples.len() != before_rip || !track.ripples.is_empty() {
                track.needs_redraw = true;
            }

            let idle = now.duration_since(track.last_event_at).as_secs_f64();
            if idle > IDLE_TIMEOUT_SEC {
                let fade = idle - IDLE_TIMEOUT_SEC;
                if fade >= FADE_DURATION_SEC {
                    expired.push(wid);
                    continue;
                }
                track.visible_alpha = (1.0 - fade / FADE_DURATION_SEC).max(0.0);
                track.needs_redraw = true;
            } else {
                track.visible_alpha = 1.0;
                track.needs_redraw = true;
            }

            if track.needs_redraw && !track.ns_view.is_null() && track.ordered_visible {
                track.needs_redraw = false;
                unsafe {
                    let _: () = msg_send![track.ns_view, setNeedsDisplay: YES];
                }
            }
        }
        for w in expired {
            self.hide_and_remove_track(w);
        }
    }

    unsafe fn draw_track(&mut self, wid: u64) {
        let active_wids: Vec<u64> = self
            .track_order
            .iter()
            .copied()
            .filter(|w| self.tracks.get(w).map(|t| t.ordered_visible).unwrap_or(false))
            .collect();
        let total_active = active_wids.len();
        let rank = active_wids.iter().position(|&w| w == wid).map(|i| i + 1).unwrap_or(1);

        let now = Instant::now();
        let t_sec = now.duration_since(self.start_time).as_secs_f64();
        let Some(track) = self.tracks.get_mut(&wid) else {
            return;
        };
        if track.visible_alpha <= 0.005 {
            return;
        }
        let Some(wb) = track.bounds else {
            return;
        };

        let alpha = track.visible_alpha;
        let (bx, by, bw, bh) = (wb.x as f64, wb.y as f64, wb.width as f64, wb.height as f64);
        let (ar, ag, ab) = TRACK_PALETTES[track.palette_idx % TRACK_PALETTES.len()];
        let origin_x = bx - PAD_X;
        let origin_y = by - PAD_TOP;
        let win_rect = CGRect {
            origin: CGPoint { x: PAD_X, y: PAD_TOP },
            size: CGSize { width: bw, height: bh },
        };

        // 1. Pulsing glowing window border
        let pulse = 0.5 + 0.5 * (t_sec * 3.8).sin();
        let outer: *mut Object = msg_send![
            class!(NSBezierPath),
            bezierPathWithRoundedRect: win_rect
            xRadius: 11.0f64
            yRadius: 11.0f64
        ];
        let _: () = msg_send![outer, setLineWidth: 6.0f64];
        let c_outer = rgba(ar, ag, ab, alpha * (0.16 + 0.10 * pulse));
        let _: () = msg_send![c_outer, setStroke];
        let _: () = msg_send![outer, stroke];

        let inner: *mut Object = msg_send![
            class!(NSBezierPath),
            bezierPathWithRoundedRect: win_rect
            xRadius: 11.0f64
            yRadius: 11.0f64
        ];
        let _: () = msg_send![inner, setLineWidth: 2.2f64];
        let c_inner = rgba(ar, ag, ab, alpha * (0.80 + 0.16 * pulse));
        let _: () = msg_send![c_inner, setStroke];
        let _: () = msg_send![inner, stroke];

        // 2. Top-left pill badge
        let (badge_x, badge_y) = if by < 44.0 {
            (PAD_X + 10.0, PAD_TOP + 8.0)
        } else {
            (PAD_X + 6.0, 6.0)
        };
        Self::draw_badge_pill(track, badge_x, badge_y, alpha, t_sec, (ar, ag, ab), rank, total_active);

        // 3. Clipped in-window simulated cursor, comet trail & ripples
        let _: () = msg_send![class!(NSGraphicsContext), saveGraphicsState];
        let clip_path: *mut Object = msg_send![
            class!(NSBezierPath),
            bezierPathWithRoundedRect: win_rect
            xRadius: 10.0f64
            yRadius: 10.0f64
        ];
        let _: () = msg_send![clip_path, addClip];

        if track.trail.len() >= 2 {
            let total = track.trail.len() as f64;
            for (idx, &(tx, ty, ts)) in track.trail.iter().enumerate() {
                let age = now.duration_since(ts).as_secs_f64();
                let age_ratio = (1.0 - age / 0.35).max(0.0);
                let order_ratio = ((idx + 1) as f64) / total;
                let dot_alpha = alpha * age_ratio * order_ratio * 0.45;
                if dot_alpha <= 0.01 {
                    continue;
                }
                let px = tx - origin_x;
                let py = ty - origin_y;
                let rad = 2.4 + order_ratio * 6.0;
                let r = CGRect {
                    origin: CGPoint { x: px - rad, y: py - rad },
                    size: CGSize { width: rad * 2.0, height: rad * 2.0 },
                };
                let col = rgba(ar, ag, ab, dot_alpha);
                let _: () = msg_send![col, setFill];
                let oval: *mut Object = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: r];
                let _: () = msg_send![oval, fill];
            }
        }

        for rp in &track.ripples {
            let elapsed = now.duration_since(rp.started_at).as_secs_f64() - rp.delay_sec;
            if elapsed < 0.0 || elapsed > RIPPLE_DURATION_SEC {
                continue;
            }
            let prog = elapsed / RIPPLE_DURATION_SEC;
            let eased = 1.0 - (1.0 - prog).powi(3);
            let rx = rp.x - origin_x;
            let ry = rp.y - origin_y;
            let rad = 7.0 + eased * 34.0;
            let (cr, cg, cb) = if rp.button == "right" { (0.28, 0.78, 1.0) } else { (ar, ag, ab) };
            let r = CGRect {
                origin: CGPoint { x: rx - rad, y: ry - rad },
                size: CGSize { width: rad * 2.0, height: rad * 2.0 },
            };
            let oval: *mut Object = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: r];
            let cf = rgba(cr, cg, cb, alpha * (1.0 - prog) * 0.18);
            let _: () = msg_send![cf, setFill];
            let _: () = msg_send![oval, fill];
            let _: () = msg_send![oval, setLineWidth: 3.0 * (1.0 - prog * 0.5)];
            let cs = rgba(cr, cg, cb, alpha * (1.0 - prog) * 0.88);
            let _: () = msg_send![cs, setStroke];
            let _: () = msg_send![oval, stroke];
        }

        if let (Some(cx_g), Some(cy_g)) = (track.cursor_x, track.cursor_y) {
            let cx = cx_g - origin_x;
            let cy = cy_g - origin_y;
            Self::draw_simulated_cursor(track, cx, cy, alpha, now, t_sec, (ar, ag, ab));
        }

        let _: () = msg_send![class!(NSGraphicsContext), restoreGraphicsState];
    }

    unsafe fn draw_badge_pill(
        track: &mut AppOverlayTrack,
        bx: f64,
        by: f64,
        alpha: f64,
        t_sec: f64,
        accent: (f64, f64, f64),
        rank: usize,
        total_active: usize,
    ) {
        let (ar, ag, ab) = accent;
        let label = if total_active > 1 {
            if track.action_label.is_empty() {
                format!("协同控制 [{rank}/{total_active}] · {}", track.display_app_name)
            } else {
                format!(
                    "协同控制 [{rank}/{total_active}] · {} · {}",
                    track.display_app_name, track.action_label
                )
            }
        } else if track.action_label.is_empty() {
            format!("正在控制 · {}", track.display_app_name)
        } else {
            format!("正在控制 · {} · {}", track.display_app_name, track.action_label)
        };

        let font: *mut Object = msg_send![class!(NSFont), boldSystemFontOfSize: 12.0f64];
        let text_col = rgba(0.99, 0.97, 0.94, alpha);
        let keys: [*mut Object; 2] = [NSFontAttributeName, NSForegroundColorAttributeName];
        let vals: [*mut Object; 2] = [font, text_col];
        let attrs: *mut Object = msg_send![
            class!(NSDictionary),
            dictionaryWithObjects: vals.as_ptr()
            forKeys: keys.as_ptr()
            count: 2usize
        ];
        let ns_str = nsstring_from_str(&label);
        let attr_alloc: *mut Object = msg_send![class!(NSAttributedString), alloc];
        let attr_str: *mut Object = msg_send![attr_alloc, initWithString: ns_str attributes: attrs];
        let _: *mut Object = msg_send![attr_str, autorelease];
        let text_size: CGSize = msg_send![attr_str, size];

        let pill_h = 27.0;
        let pill_w = (text_size.width + 38.0).max(130.0);

        if let Some((fx, fy, fw, fh)) = track.last_frame {
            let needed_w = bx + pill_w + 14.0;
            if needed_w > fw + 1.0 && !track.ns_window.is_null() {
                let nf = CGRect {
                    origin: CGPoint { x: fx, y: fy },
                    size: CGSize { width: needed_w, height: fh },
                };
                let _: () = msg_send![track.ns_window, setFrame: nf display: NO];
                let vr = CGRect {
                    origin: CGPoint { x: 0.0, y: 0.0 },
                    size: nf.size,
                };
                let _: () = msg_send![track.ns_view, setFrame: vr];
                track.last_frame = Some((fx, fy, needed_w, fh));
            }
        }

        let shadow_r = CGRect {
            origin: CGPoint { x: bx, y: by + 2.0 },
            size: CGSize { width: pill_w, height: pill_h },
        };
        let shadow_p: *mut Object = msg_send![
            class!(NSBezierPath),
            bezierPathWithRoundedRect: shadow_r
            xRadius: pill_h / 2.0
            yRadius: pill_h / 2.0
        ];
        let cs = rgba(0.0, 0.0, 0.0, alpha * 0.34);
        let _: () = msg_send![cs, setFill];
        let _: () = msg_send![shadow_p, fill];

        let pill_r = CGRect {
            origin: CGPoint { x: bx, y: by },
            size: CGSize { width: pill_w, height: pill_h },
        };
        let pill_p: *mut Object = msg_send![
            class!(NSBezierPath),
            bezierPathWithRoundedRect: pill_r
            xRadius: pill_h / 2.0
            yRadius: pill_h / 2.0
        ];
        let cbg = rgba(0.10, 0.09, 0.12, alpha * 0.91);
        let _: () = msg_send![cbg, setFill];
        let _: () = msg_send![pill_p, fill];
        let _: () = msg_send![pill_p, setLineWidth: 1.5f64];
        let cbd = rgba(ar, ag, ab, alpha * 0.94);
        let _: () = msg_send![cbd, setStroke];
        let _: () = msg_send![pill_p, stroke];

        // Breathing live dot
        let pulse = 0.5 + 0.5 * (t_sec * 5.0).sin();
        let dcx = bx + 15.0;
        let dcy = by + pill_h / 2.0;
        let hr = 4.8 + 3.0 * pulse;
        let halo_r = CGRect {
            origin: CGPoint { x: dcx - hr, y: dcy - hr },
            size: CGSize { width: hr * 2.0, height: hr * 2.0 },
        };
        let ch = rgba(0.32, 0.92, 0.56, alpha * (0.28 * (1.0 - pulse * 0.5)));
        let _: () = msg_send![ch, setFill];
        let ho: *mut Object = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: halo_r];
        let _: () = msg_send![ho, fill];

        let cr = 3.8;
        let core_r = CGRect {
            origin: CGPoint { x: dcx - cr, y: dcy - cr },
            size: CGSize { width: cr * 2.0, height: cr * 2.0 },
        };
        let cc = rgba(0.30, 0.92, 0.56, alpha);
        let _: () = msg_send![cc, setFill];
        let co: *mut Object = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: core_r];
        let _: () = msg_send![co, fill];

        let ty = by + (pill_h - text_size.height) / 2.0 - 0.5;
        let _: () = msg_send![attr_str, drawAtPoint: CGPoint { x: bx + 26.0, y: ty }];
    }

    unsafe fn draw_simulated_cursor(
        track: &AppOverlayTrack,
        cx: f64,
        cy: f64,
        alpha: f64,
        now: Instant,
        t_sec: f64,
        accent: (f64, f64, f64),
    ) {
        let (ar, ag, ab) = accent;
        let scale = match track.last_click_press_at {
            Some(ts) if now.duration_since(ts).as_secs_f64() <= 0.12 => 0.86,
            _ => 1.0,
        };

        if track.dragging {
            let pulse = 0.5 + 0.5 * (t_sec * 8.0).sin();
            let hr = 13.0 + pulse * 4.0;
            let r = CGRect {
                origin: CGPoint { x: cx - hr, y: cy - hr },
                size: CGSize { width: hr * 2.0, height: hr * 2.0 },
            };
            let oval: *mut Object = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: r];
            let cf = rgba(ar, ag, ab, alpha * 0.22);
            let _: () = msg_send![cf, setFill];
            let _: () = msg_send![oval, fill];
            let _: () = msg_send![oval, setLineWidth: 2.0f64];
            let cs = rgba(ar, ag, ab, alpha * 0.85);
            let _: () = msg_send![cs, setStroke];
            let _: () = msg_send![oval, stroke];
        }

        let gr = 15.0;
        let glow_r = CGRect {
            origin: CGPoint { x: cx - gr, y: cy - gr },
            size: CGSize { width: gr * 2.0, height: gr * 2.0 },
        };
        let cg_col = rgba(ar, ag, ab, alpha * 0.20);
        let _: () = msg_send![cg_col, setFill];
        let glow: *mut Object = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: glow_r];
        let _: () = msg_send![glow, fill];

        let pts: [(f64, f64); 7] = [
            (0.0, 0.0),
            (0.0, 24.0),
            (6.2, 18.6),
            (10.6, 27.5),
            (14.3, 25.6),
            (9.9, 16.8),
            (17.6, 16.2),
        ];

        let shadow: *mut Object = msg_send![class!(NSBezierPath), bezierPath];
        for (i, &(px, py)) in pts.iter().enumerate() {
            let pt = CGPoint { x: cx + px * scale + 1.4, y: cy + py * scale + 1.8 };
            if i == 0 {
                let _: () = msg_send![shadow, moveToPoint: pt];
            } else {
                let _: () = msg_send![shadow, lineToPoint: pt];
            }
        }
        let _: () = msg_send![shadow, closePath];
        let csh = rgba(0.05, 0.04, 0.06, alpha * 0.42);
        let _: () = msg_send![csh, setFill];
        let _: () = msg_send![shadow, fill];

        let arrow: *mut Object = msg_send![class!(NSBezierPath), bezierPath];
        for (i, &(px, py)) in pts.iter().enumerate() {
            let pt = CGPoint { x: cx + px * scale, y: cy + py * scale };
            if i == 0 {
                let _: () = msg_send![arrow, moveToPoint: pt];
            } else {
                let _: () = msg_send![arrow, lineToPoint: pt];
            }
        }
        let _: () = msg_send![arrow, closePath];
        let _: () = msg_send![arrow, setLineJoinStyle: 1usize]; // NSLineJoinStyleRound
        let cfill = rgba(ar, ag, ab, alpha * 0.98);
        let _: () = msg_send![cfill, setFill];
        let _: () = msg_send![arrow, fill];
        let _: () = msg_send![arrow, setLineWidth: 2.0f64];
        let cstrk = rgba(1.0, 1.0, 1.0, alpha * 0.98);
        let _: () = msg_send![cstrk, setStroke];
        let _: () = msg_send![arrow, stroke];

        // "AI" tag kept cleanly inside window bounds
        let (tag_w, tag_h) = (22.0, 14.0);
        let mut tag_x = cx + 17.0;
        let mut tag_y = cy + 17.0;
        if let Some(wb) = track.bounds {
            let max_x = PAD_X + (wb.width as f64) - tag_w - 4.0;
            let max_y = PAD_TOP + (wb.height as f64) - tag_h - 4.0;
            if tag_x > max_x {
                tag_x = (cx - tag_w - 6.0).max(PAD_X + 4.0);
            }
            if tag_y > max_y {
                tag_y = (cy - tag_h - 6.0).max(PAD_TOP + 4.0);
            }
        }
        let tag_r = CGRect {
            origin: CGPoint { x: tag_x, y: tag_y },
            size: CGSize { width: tag_w, height: tag_h },
        };
        let tag_p: *mut Object = msg_send![
            class!(NSBezierPath),
            bezierPathWithRoundedRect: tag_r
            xRadius: 7.0f64
            yRadius: 7.0f64
        ];
        let ctbg = rgba(0.11, 0.09, 0.13, alpha * 0.90);
        let _: () = msg_send![ctbg, setFill];
        let _: () = msg_send![tag_p, fill];
        let _: () = msg_send![tag_p, setLineWidth: 1.1f64];
        let ctbd = rgba(ar, ag, ab, alpha * 0.95);
        let _: () = msg_send![ctbd, setStroke];
        let _: () = msg_send![tag_p, stroke];

        let ai_font: *mut Object = msg_send![class!(NSFont), boldSystemFontOfSize: 9.0f64];
        let ai_col = rgba(1.0, 0.95, 0.90, alpha);
        let keys: [*mut Object; 2] = [NSFontAttributeName, NSForegroundColorAttributeName];
        let vals: [*mut Object; 2] = [ai_font, ai_col];
        let attrs: *mut Object = msg_send![
            class!(NSDictionary),
            dictionaryWithObjects: vals.as_ptr()
            forKeys: keys.as_ptr()
            count: 2usize
        ];
        let ai_alloc: *mut Object = msg_send![class!(NSAttributedString), alloc];
        let ai_str: *mut Object = msg_send![ai_alloc, initWithString: nsstring_from_str("AI") attributes: attrs];
        let _: *mut Object = msg_send![ai_str, autorelease];
        let ai_sz: CGSize = msg_send![ai_str, size];
        let _: () = msg_send![
            ai_str,
            drawAtPoint: CGPoint {
                x: tag_x + (tag_w - ai_sz.width) / 2.0,
                y: tag_y + (tag_h - ai_sz.height) / 2.0,
            }
        ];
    }
}

extern "C" fn view_is_flipped(_this: &Object, _cmd: Sel) -> BOOL {
    YES
}

extern "C" fn view_draw_rect(this: &Object, _cmd: Sel, _rect: CGRect) {
    unsafe {
        let ctrl_ptr: *mut c_void = *this.get_ivar("_ctrl_ptr");
        let wid: u64 = *this.get_ivar("_track_wid");
        if !ctrl_ptr.is_null() {
            let ctrl = &mut *(ctrl_ptr as *mut HudController);
            ctrl.draw_track(wid);
        }
    }
}

extern "C" fn timer_tick(this: &Object, _cmd: Sel, _timer: *mut Object) {
    unsafe {
        let ctrl_ptr: *mut c_void = *this.get_ivar("_ctrl_ptr");
        if !ctrl_ptr.is_null() {
            let ctrl = &mut *(ctrl_ptr as *mut HudController);
            ctrl.tick(ctrl_ptr);
        }
    }
}

fn register_hud_classes() -> (*const Class, *const Class) {
    let view_cls = if let Some(c) = Class::get("CuaOverlayView") {
        c as *const Class
    } else {
        let mut decl = ClassDecl::new("CuaOverlayView", class!(NSView)).expect("CuaOverlayView decl");
        decl.add_ivar::<*mut c_void>("_ctrl_ptr");
        decl.add_ivar::<u64>("_track_wid");
        unsafe {
            decl.add_method(sel!(isFlipped), view_is_flipped as extern "C" fn(&Object, Sel) -> BOOL);
            decl.add_method(sel!(drawRect:), view_draw_rect as extern "C" fn(&Object, Sel, CGRect));
        }
        decl.register() as *const Class
    };

    let timer_cls = if let Some(c) = Class::get("CuaTimerTarget") {
        c as *const Class
    } else {
        let mut decl = ClassDecl::new("CuaTimerTarget", class!(NSObject)).expect("CuaTimerTarget decl");
        decl.add_ivar::<*mut c_void>("_ctrl_ptr");
        unsafe {
            decl.add_method(sel!(tick:), timer_tick as extern "C" fn(&Object, Sel, *mut Object));
        }
        decl.register() as *const Class
    };

    (view_cls, timer_cls)
}

pub fn run_hud_daemon(host: &str, port: u16) -> Result<(), String> {
    let sock = UdpSocket::bind(format!("{host}:{port}"))
        .or_else(|_| UdpSocket::bind(format!("{host}:0")))
        .map_err(|e| format!("HUD UDP bind failed: {e}"))?;
    sock.set_nonblocking(true)
        .map_err(|e| format!("HUD set_nonblocking failed: {e}"))?;
    let bound_port = sock.local_addr().map(|a| a.port()).unwrap_or(port);

    unsafe {
        libc::signal(libc::SIGINT, handle_signal as *const () as usize);
        libc::signal(libc::SIGTERM, handle_signal as *const () as usize);
    }

    let _pool = AutoReleasePool::new();
    let (view_cls, timer_cls) = register_hud_classes();

    let now = Instant::now();
    let ctrl_box = Box::new(HudController {
        sock,
        own_pid: std::process::id(),
        start_time: now,
        tracks: HashMap::new(),
        track_order: Vec::new(),
        next_palette_idx: 0,
        last_window_poll: now,
        should_quit: false,
        view_class: view_cls,
    });
    let ctrl_ptr = Box::into_raw(ctrl_box) as *mut c_void;

    let state_path = hud_state_path();
    if let Some(parent) = state_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let st = HudStateFile {
        pid: std::process::id(),
        host: host.to_string(),
        port: bound_port,
    };
    let _ = fs::write(&state_path, serde_json::to_string_pretty(&st).unwrap_or_default());

    unsafe {
        let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
        let _: BOOL = msg_send![app, setActivationPolicy: NS_APP_ACTIVATION_POLICY_ACCESSORY];

        let target_alloc: *mut Object = msg_send![timer_cls, alloc];
        let target: *mut Object = msg_send![target_alloc, init];
        (*target).set_ivar::<*mut c_void>("_ctrl_ptr", ctrl_ptr);

        let _: *mut Object = msg_send![
            class!(NSTimer),
            scheduledTimerWithTimeInterval: FPS_INTERVAL_SEC
            target: target
            selector: sel!(tick:)
            userInfo: std::ptr::null::<Object>()
            repeats: YES
        ];

        let _: () = msg_send![app, run];
    }

    unsafe {
        drop(Box::from_raw(ctrl_ptr as *mut HudController));
    }

    if let Ok(raw) = fs::read_to_string(&state_path) {
        if let Ok(cur) = serde_json::from_str::<HudStateFile>(&raw) {
            if cur.pid == std::process::id() {
                let _ = fs::remove_file(&state_path);
            }
        }
    }
    Ok(())
}
