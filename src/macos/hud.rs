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

use crate::hud_client::{hud_state_path, record_emergency_stop, HudAnnotationItem, HudStateFile};
use crate::macos::ax::{
    list_windows, nsstring_from_str, resolve_app_window_from_list, AutoReleasePool, CGPoint,
    CGRect, CGSize, K_CG_EVENT_SOURCE_USER_DATA,
};
use crate::types::Bounds;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: extern "C" fn(*mut c_void, u32, *mut c_void, *mut c_void) -> *mut c_void,
        user_info: *mut c_void,
    ) -> *mut c_void;
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
    fn CGEventGetIntegerValueField(event: *mut c_void, field: u32) -> i64;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopCommonModes: *const c_void;
    fn CFMachPortCreateRunLoopSource(
        allocator: *const c_void,
        port: *mut c_void,
        order: isize,
    ) -> *mut c_void;
    fn CFRunLoopGetMain() -> *mut c_void;
    fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopRemoveSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
}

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
    (0.30, 0.56, 0.97), // Royal Sapphire (#4D8FF7)
    (0.22, 0.74, 0.88), // Platinum Cyan (#38BDE0)
    (0.20, 0.78, 0.59), // Emerald Sage (#33C796)
    (0.55, 0.48, 0.95), // Muted Indigo (#8C7AF2)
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

#[derive(Clone)]
struct ActiveAnnotation {
    item: HudAnnotationItem,
    created_at: Instant,
}

fn annotation_rgb(color: &str) -> (f64, f64, f64) {
    match color.trim().to_lowercase().as_str() {
        "emerald" | "green" => (0.20, 0.80, 0.56),
        "sapphire" | "blue" => (0.30, 0.58, 0.98),
        "crimson" | "red" => (0.95, 0.34, 0.36),
        _ => (0.98, 0.72, 0.22), // Warm executive amber default
    }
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
    annotations: Vec<ActiveAnnotation>,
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
    window_class: *const Class,
    last_esc_at: Option<Instant>,
    esc_tap: *mut c_void,
    esc_source: *mut c_void,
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

unsafe fn usable_top_for_point(gx: f64, gy: f64, primary_h: f64) -> f64 {
    let screens: *mut Object = msg_send![class!(NSScreen), screens];
    if screens.is_null() {
        return 30.0;
    }
    let count: usize = msg_send![screens, count];
    if count == 0 {
        return 30.0;
    }
    let mut fallback = 30.0;
    for i in 0..count {
        let scr: *mut Object = msg_send![screens, objectAtIndex: i];
        if scr.is_null() {
            continue;
        }
        let f: CGRect = msg_send![scr, frame];
        let v: CGRect = msg_send![scr, visibleFrame];
        let s_top = primary_h - (f.origin.y + f.size.height);
        let v_top = primary_h - (v.origin.y + v.size.height);
        if i == 0 {
            fallback = v_top;
        }
        if gx >= f.origin.x
            && gx <= f.origin.x + f.size.width
            && gy >= s_top
            && gy <= s_top + f.size.height
        {
            return v_top;
        }
    }
    fallback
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
    fn ensure_track_window(
        track: &mut AppOverlayTrack,
        ctrl_ptr: *mut c_void,
        view_cls: *const Class,
        window_cls: *const Class,
    ) {
        if !track.ns_window.is_null() {
            return;
        }
        let Some(bounds) = track.bounds else {
            return;
        };
        let frame = compute_cocoa_frame(bounds);
        unsafe {
            let win_alloc: *mut Object = msg_send![window_cls, alloc];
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
        if mtype == "clear_annotations" {
            let twid = msg.get("window_id").and_then(Value::as_u64).unwrap_or(0);
            let tapp = msg.get("app").and_then(Value::as_str).unwrap_or("").trim().to_lowercase();
            for (&w, tr) in self.tracks.iter_mut() {
                let matched = if twid > 0 {
                    w == twid
                } else if !tapp.is_empty() {
                    tr.target_app.to_lowercase().contains(&tapp)
                        || tr.display_app_name.to_lowercase().contains(&tapp)
                } else {
                    true
                };
                if matched && !tr.annotations.is_empty() {
                    tr.annotations.clear();
                    tr.needs_redraw = true;
                }
            }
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
        let window_cls = self.window_class;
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
                annotations: Vec::new(),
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
        } else if mtype == "annotate" {
            let replace = msg.get("replace").and_then(Value::as_bool).unwrap_or(false);
            if replace {
                track.annotations.clear();
            }
            if let Some(arr) = msg.get("items").and_then(Value::as_array) {
                for raw_item in arr.iter().take(24) {
                    if let Ok(mut item) = serde_json::from_value::<HudAnnotationItem>(raw_item.clone()) {
                        if item.ttl_sec <= 0.0 {
                            item.ttl_sec = 18.0;
                        }
                        item.ttl_sec = item.ttl_sec.clamp(1.0, 120.0);
                        track.annotations.push(ActiveAnnotation {
                            item,
                            created_at: now,
                        });
                    }
                }
            }
        }

        if track.bounds.is_some() && track.ns_window.is_null() {
            Self::ensure_track_window(track, ctrl_ptr, view_cls, window_cls);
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
        let window_cls = self.window_class;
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

            if let Some(old_b) = track.bounds {
                let dx = (live_bounds.x - old_b.x) as f64;
                let dy = (live_bounds.y - old_b.y) as f64;
                if dx.abs() > 0.5 || dy.abs() > 0.5 {
                    if let (Some(cx), Some(cy)) = (track.cursor_x, track.cursor_y) {
                        let (nx, ny) = live_bounds.clamp_point(cx + dx, cy + dy);
                        track.cursor_x = Some(nx);
                        track.cursor_y = Some(ny);
                        track.trail.clear();
                    }
                    for ann in track.annotations.iter_mut() {
                        ann.item.x += dx;
                        ann.item.y += dy;
                        ann.item.to_x += dx;
                        ann.item.to_y += dy;
                    }
                    track.needs_redraw = true;
                }
            }
            track.bounds = Some(*live_bounds);

            Self::ensure_track_window(track, ctrl_ptr, view_cls, window_cls);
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

            let before_ann = track.annotations.len();
            track.annotations.retain(|a| {
                now.duration_since(a.created_at).as_secs_f64() <= a.item.ttl_sec
            });
            if track.annotations.len() != before_ann || !track.annotations.is_empty() {
                track.needs_redraw = true;
            }

            let idle = now.duration_since(track.last_event_at).as_secs_f64();
            if idle > IDLE_TIMEOUT_SEC && track.annotations.is_empty() {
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
        let primary_h = primary_screen_height();
        let actual_cocoa: CGRect = if !track.ns_window.is_null() {
            msg_send![track.ns_window, frame]
        } else {
            compute_cocoa_frame(wb)
        };
        let origin_x = actual_cocoa.origin.x;
        let origin_y = primary_h - (actual_cocoa.origin.y + actual_cocoa.size.height);
        let rel_x = bx - origin_x;
        let rel_y = by - origin_y;
        let win_rect = CGRect {
            origin: CGPoint { x: rel_x, y: rel_y },
            size: CGSize { width: bw, height: bh },
        };

        // 1. Refined architectural dual-hairline focus border
        let pulse = 0.5 + 0.5 * (t_sec * 2.8).sin();
        let outer: *mut Object = msg_send![
            class!(NSBezierPath),
            bezierPathWithRoundedRect: win_rect
            xRadius: 10.0f64
            yRadius: 10.0f64
        ];
        let _: () = msg_send![outer, setLineWidth: 3.5f64];
        let c_outer = rgba(ar, ag, ab, alpha * (0.10 + 0.05 * pulse));
        let _: () = msg_send![c_outer, setStroke];
        let _: () = msg_send![outer, stroke];

        let inner: *mut Object = msg_send![
            class!(NSBezierPath),
            bezierPathWithRoundedRect: win_rect
            xRadius: 10.0f64
            yRadius: 10.0f64
        ];
        let _: () = msg_send![inner, setLineWidth: 1.35f64];
        let c_inner = rgba(ar, ag, ab, alpha * (0.74 + 0.12 * pulse));
        let _: () = msg_send![c_inner, setStroke];
        let _: () = msg_send![inner, stroke];

        // 2. Top-left executive obsidian control capsule
        let usable_top = usable_top_for_point(bx + 20.0, by + 10.0, primary_h);
        let (badge_x, badge_y) = if by - 33.0 < usable_top + 2.0 {
            (rel_x + 12.0, rel_y + 42.0)
        } else {
            (rel_x + 6.0, rel_y - 33.0)
        };
        Self::draw_badge_pill(track, badge_x, badge_y, alpha, t_sec, (ar, ag, ab), rank, total_active);

        // 3. Clipped in-window simulated cursor, silk light-ribbon trail & precision sonar ripples
        let _: () = msg_send![class!(NSGraphicsContext), saveGraphicsState];
        let clip_path: *mut Object = msg_send![
            class!(NSBezierPath),
            bezierPathWithRoundedRect: win_rect
            xRadius: 10.0f64
            yRadius: 10.0f64
        ];
        let _: () = msg_send![clip_path, addClip];

        if track.trail.len() >= 2 {
            let total = (track.trail.len() - 1) as f64;
            for idx in 1..track.trail.len() {
                let (x0, y0, _) = track.trail[idx - 1];
                let (x1, y1, ts1) = track.trail[idx];
                let dist = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
                if dist > 180.0 || dist < 0.5 {
                    continue;
                }
                let age = now.duration_since(ts1).as_secs_f64();
                let age_ratio = (1.0 - age / 0.30).max(0.0);
                let order_ratio = (idx as f64) / total;
                let seg_alpha = alpha * age_ratio * order_ratio * 0.36;
                if seg_alpha <= 0.01 {
                    continue;
                }
                let seg: *mut Object = msg_send![class!(NSBezierPath), bezierPath];
                let _: () = msg_send![seg, moveToPoint: CGPoint { x: x0 - origin_x, y: y0 - origin_y }];
                let _: () = msg_send![seg, lineToPoint: CGPoint { x: x1 - origin_x, y: y1 - origin_y }];
                let _: () = msg_send![seg, setLineCapStyle: 1usize]; // NSLineCapStyleRound
                let _: () = msg_send![seg, setLineWidth: 0.8 + order_ratio * 2.0];
                let col = rgba(ar, ag, ab, seg_alpha);
                let _: () = msg_send![col, setStroke];
                let _: () = msg_send![seg, stroke];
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
            let rad = 5.0 + eased * 24.0;
            let (cr, cg, cb) = if rp.button == "right" { (0.96, 0.74, 0.32) } else { (ar, ag, ab) };
            let r = CGRect {
                origin: CGPoint { x: rx - rad, y: ry - rad },
                size: CGSize { width: rad * 2.0, height: rad * 2.0 },
            };
            let oval: *mut Object = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: r];
            let cf = rgba(cr, cg, cb, alpha * (1.0 - prog) * 0.07);
            let _: () = msg_send![cf, setFill];
            let _: () = msg_send![oval, fill];
            let _: () = msg_send![oval, setLineWidth: 1.25f64];
            let cs = rgba(cr, cg, cb, alpha * (1.0 - prog) * 0.78);
            let _: () = msg_send![cs, setStroke];
            let _: () = msg_send![oval, stroke];

            let irad = 2.5 + eased * 9.0;
            let ir = CGRect {
                origin: CGPoint { x: rx - irad, y: ry - irad },
                size: CGSize { width: irad * 2.0, height: irad * 2.0 },
            };
            let ioval: *mut Object = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: ir];
            let _: () = msg_send![ioval, setLineWidth: 0.9f64];
            let ics = rgba(0.96, 0.98, 1.0, alpha * (1.0 - prog) * 0.55);
            let _: () = msg_send![ics, setStroke];
            let _: () = msg_send![ioval, stroke];
        }

        if let (Some(cx_g), Some(cy_g)) = (track.cursor_x, track.cursor_y) {
            let cx = cx_g - origin_x;
            let cy = cy_g - origin_y;
            Self::draw_simulated_cursor(track, cx, cy, rel_x, rel_y, alpha, now, t_sec, (ar, ag, ab));
        }

        let _: () = msg_send![class!(NSGraphicsContext), restoreGraphicsState];

        // 4. Guide Mode visual teaching annotations (highlight / circle / point / arrow / card)
        for ann in &track.annotations {
            Self::draw_annotation(&ann.item, origin_x, origin_y, alpha, t_sec);
        }
    }

    unsafe fn draw_annotation(
        item: &HudAnnotationItem,
        origin_x: f64,
        origin_y: f64,
        alpha: f64,
        t_sec: f64,
    ) {
        let (cr, cg, cb) = annotation_rgb(&item.color);
        let pulse = 0.5 + 0.5 * (t_sec * 3.4).sin();
        let x = item.x - origin_x;
        let y = item.y - origin_y;
        let shape = item.shape.trim().to_lowercase();
        let label_anchor = match shape.as_str() {
            "highlight" | "box" | "rect" => {
                let w = item.width.max(20.0);
                let h = item.height.max(18.0);
                let r = CGRect {
                    origin: CGPoint { x, y },
                    size: CGSize { width: w, height: h },
                };
                let p: *mut Object = msg_send![
                    class!(NSBezierPath),
                    bezierPathWithRoundedRect: r
                    xRadius: 8.0f64
                    yRadius: 8.0f64
                ];
                let fill = rgba(cr, cg, cb, alpha * (0.12 + 0.05 * pulse));
                let _: () = msg_send![fill, setFill];
                let _: () = msg_send![p, fill];
                let _: () = msg_send![p, setLineWidth: 2.2f64];
                let stroke = rgba(cr, cg, cb, alpha * (0.85 + 0.12 * pulse));
                let _: () = msg_send![stroke, setStroke];
                let _: () = msg_send![p, stroke];
                (x, y - 24.0)
            }
            "circle" | "point" => {
                let rad = item.radius.clamp(12.0, 120.0);
                let outer_r = rad + pulse * 4.5;
                let or = CGRect {
                    origin: CGPoint { x: x - outer_r, y: y - outer_r },
                    size: CGSize { width: outer_r * 2.0, height: outer_r * 2.0 },
                };
                let op: *mut Object = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: or];
                let of = rgba(cr, cg, cb, alpha * 0.10);
                let _: () = msg_send![of, setFill];
                let _: () = msg_send![op, fill];
                let _: () = msg_send![op, setLineWidth: 2.2f64];
                let os = rgba(cr, cg, cb, alpha * 0.92);
                let _: () = msg_send![os, setStroke];
                let _: () = msg_send![op, stroke];

                let dot_r = CGRect {
                    origin: CGPoint { x: x - 4.0, y: y - 4.0 },
                    size: CGSize { width: 8.0, height: 8.0 },
                };
                let dp: *mut Object = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: dot_r];
                let df = rgba(cr, cg, cb, alpha);
                let _: () = msg_send![df, setFill];
                let _: () = msg_send![dp, fill];
                (x + rad * 0.7 + 6.0, y - 12.0)
            }
            "arrow" => {
                let tx = item.to_x - origin_x;
                let ty = item.to_y - origin_y;
                let line: *mut Object = msg_send![class!(NSBezierPath), bezierPath];
                let _: () = msg_send![line, moveToPoint: CGPoint { x, y }];
                let _: () = msg_send![line, lineToPoint: CGPoint { x: tx, y: ty }];
                let _: () = msg_send![line, setLineCapStyle: 1usize];
                let _: () = msg_send![line, setLineWidth: 2.6f64];
                let st = rgba(cr, cg, cb, alpha * 0.95);
                let _: () = msg_send![st, setStroke];
                let _: () = msg_send![line, stroke];

                let dx = tx - x;
                let dy = ty - y;
                let len = (dx * dx + dy * dy).sqrt().max(1.0);
                let ux = dx / len;
                let uy = dy / len;
                let head_len = 13.0;
                let head_w = 6.5;
                let bx = tx - ux * head_len;
                let by = ty - uy * head_len;
                let p1 = CGPoint { x: tx, y: ty };
                let p2 = CGPoint { x: bx - uy * head_w, y: by + ux * head_w };
                let p3 = CGPoint { x: bx + uy * head_w, y: by - ux * head_w };
                let tri: *mut Object = msg_send![class!(NSBezierPath), bezierPath];
                let _: () = msg_send![tri, moveToPoint: p1];
                let _: () = msg_send![tri, lineToPoint: p2];
                let _: () = msg_send![tri, lineToPoint: p3];
                let _: () = msg_send![tri, closePath];
                let tf = rgba(cr, cg, cb, alpha * 0.98);
                let _: () = msg_send![tf, setFill];
                let _: () = msg_send![tri, fill];
                (x, y - 24.0)
            }
            _ => {
                // "card"
                (x, y)
            }
        };

        if !item.label.trim().is_empty() {
            let font: *mut Object = msg_send![class!(NSFont), boldSystemFontOfSize: 11.5f64];
            let txt_col = rgba(0.98, 0.99, 1.0, alpha);
            let keys: [*mut Object; 2] = [NSFontAttributeName, NSForegroundColorAttributeName];
            let vals: [*mut Object; 2] = [font, txt_col];
            let attrs: *mut Object = msg_send![
                class!(NSDictionary),
                dictionaryWithObjects: vals.as_ptr()
                forKeys: keys.as_ptr()
                count: 2usize
            ];
            let alloc_s: *mut Object = msg_send![class!(NSAttributedString), alloc];
            let attr_s: *mut Object = msg_send![alloc_s, initWithString: nsstring_from_str(item.label.trim()) attributes: attrs];
            let _: *mut Object = msg_send![attr_s, autorelease];
            let sz: CGSize = msg_send![attr_s, size];
            let pw = sz.width + 16.0;
            let ph = (sz.height + 8.0).max(22.0);
            let lx = label_anchor.0.max(4.0);
            let ly = label_anchor.1.max(4.0);
            let pill_r = CGRect {
                origin: CGPoint { x: lx, y: ly },
                size: CGSize { width: pw, height: ph },
            };
            let pill: *mut Object = msg_send![
                class!(NSBezierPath),
                bezierPathWithRoundedRect: pill_r
                xRadius: 6.5f64
                yRadius: 6.5f64
            ];
            let bg = rgba(0.08, 0.10, 0.14, alpha * 0.94);
            let _: () = msg_send![bg, setFill];
            let _: () = msg_send![pill, fill];
            let _: () = msg_send![pill, setLineWidth: 1.2f64];
            let bd = rgba(cr, cg, cb, alpha * 0.90);
            let _: () = msg_send![bd, setStroke];
            let _: () = msg_send![pill, stroke];
            let _: () = msg_send![
                attr_s,
                drawAtPoint: CGPoint {
                    x: lx + 8.0,
                    y: ly + (ph - sz.height) / 2.0,
                }
            ];
        }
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
                    "协同控制 [{rank}/{total_active}] · {}  |  {}",
                    track.display_app_name, track.action_label
                )
            }
        } else if track.action_label.is_empty() {
            format!("正在控制 · {}", track.display_app_name)
        } else {
            format!("正在控制 · {}  |  {}", track.display_app_name, track.action_label)
        };

        let font: *mut Object = msg_send![class!(NSFont), boldSystemFontOfSize: 11.5f64];
        let text_col = rgba(0.95, 0.97, 1.00, alpha);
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

        let pill_h = 25.0;
        let pill_w = (text_size.width + 36.0).max(126.0);
        let corner_r = 7.0;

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
            origin: CGPoint { x: bx, y: by + 1.6 },
            size: CGSize { width: pill_w, height: pill_h },
        };
        let shadow_p: *mut Object = msg_send![
            class!(NSBezierPath),
            bezierPathWithRoundedRect: shadow_r
            xRadius: corner_r
            yRadius: corner_r
        ];
        let cs = rgba(0.0, 0.0, 0.0, alpha * 0.30);
        let _: () = msg_send![cs, setFill];
        let _: () = msg_send![shadow_p, fill];

        let pill_r = CGRect {
            origin: CGPoint { x: bx, y: by },
            size: CGSize { width: pill_w, height: pill_h },
        };
        let pill_p: *mut Object = msg_send![
            class!(NSBezierPath),
            bezierPathWithRoundedRect: pill_r
            xRadius: corner_r
            yRadius: corner_r
        ];
        let cbg = rgba(0.06, 0.08, 0.12, alpha * 0.93);
        let _: () = msg_send![cbg, setFill];
        let _: () = msg_send![pill_p, fill];
        let _: () = msg_send![pill_p, setLineWidth: 1.0f64];
        let cbd = rgba(
            ar * 0.72 + 0.28,
            ag * 0.72 + 0.28,
            ab * 0.72 + 0.28,
            alpha * 0.58,
        );
        let _: () = msg_send![cbd, setStroke];
        let _: () = msg_send![pill_p, stroke];

        // Refined emerald jewel status indicator with hairline breathing ring
        let pulse = 0.5 + 0.5 * (t_sec * 4.2).sin();
        let dcx = bx + 13.5;
        let dcy = by + pill_h / 2.0;
        let hr = 4.6 + 2.2 * pulse;
        let halo_r = CGRect {
            origin: CGPoint { x: dcx - hr, y: dcy - hr },
            size: CGSize { width: hr * 2.0, height: hr * 2.0 },
        };
        let ho: *mut Object = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: halo_r];
        let _: () = msg_send![ho, setLineWidth: 1.0f64];
        let ch = rgba(0.20, 0.84, 0.58, alpha * (0.48 * (1.0 - pulse * 0.55)));
        let _: () = msg_send![ch, setStroke];
        let _: () = msg_send![ho, stroke];

        let cr = 3.1;
        let core_r = CGRect {
            origin: CGPoint { x: dcx - cr, y: dcy - cr },
            size: CGSize { width: cr * 2.0, height: cr * 2.0 },
        };
        let cc = rgba(0.20, 0.84, 0.58, alpha);
        let _: () = msg_send![cc, setFill];
        let co: *mut Object = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: core_r];
        let _: () = msg_send![co, fill];

        let ty = by + (pill_h - text_size.height) / 2.0 - 0.5;
        let _: () = msg_send![attr_str, drawAtPoint: CGPoint { x: bx + 24.0, y: ty }];
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_simulated_cursor(
        track: &AppOverlayTrack,
        cx: f64,
        cy: f64,
        rel_x: f64,
        rel_y: f64,
        alpha: f64,
        now: Instant,
        t_sec: f64,
        accent: (f64, f64, f64),
    ) {
        let (ar, ag, ab) = accent;
        let scale = match track.last_click_press_at {
            Some(ts) if now.duration_since(ts).as_secs_f64() <= 0.12 => 0.88,
            _ => 1.0,
        };

        if track.dragging {
            let pulse = 0.5 + 0.5 * (t_sec * 6.5).sin();
            let hr = 11.0 + pulse * 2.5;
            let r = CGRect {
                origin: CGPoint { x: cx - hr, y: cy - hr },
                size: CGSize { width: hr * 2.0, height: hr * 2.0 },
            };
            let oval: *mut Object = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: r];
            let cf = rgba(ar, ag, ab, alpha * 0.12);
            let _: () = msg_send![cf, setFill];
            let _: () = msg_send![oval, fill];
            let _: () = msg_send![oval, setLineWidth: 1.2f64];
            let cs = rgba(ar, ag, ab, alpha * 0.78);
            let _: () = msg_send![cs, setStroke];
            let _: () = msg_send![oval, stroke];
        }

        // Subtle ambient focus halo at cursor tip
        let gr = 9.0;
        let glow_r = CGRect {
            origin: CGPoint { x: cx - gr, y: cy - gr },
            size: CGSize { width: gr * 2.0, height: gr * 2.0 },
        };
        let cg_col = rgba(ar, ag, ab, alpha * 0.12);
        let _: () = msg_send![cg_col, setFill];
        let glow: *mut Object = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: glow_r];
        let _: () = msg_send![glow, fill];

        // Sleek 4-vertex executive faceted chevron dart (Linear / Figma / Pitch style)
        let pts: [(f64, f64); 4] = [
            (0.0, 0.0),
            (1.0, 18.5),
            (6.4, 13.8),
            (14.2, 11.8),
        ];

        // Ambient drop shadow
        let shadow: *mut Object = msg_send![class!(NSBezierPath), bezierPath];
        for (i, &(px, py)) in pts.iter().enumerate() {
            let pt = CGPoint { x: cx + px * scale + 1.0, y: cy + py * scale + 1.6 };
            if i == 0 {
                let _: () = msg_send![shadow, moveToPoint: pt];
            } else {
                let _: () = msg_send![shadow, lineToPoint: pt];
            }
        }
        let _: () = msg_send![shadow, closePath];
        let csh = rgba(0.02, 0.03, 0.06, alpha * 0.36);
        let _: () = msg_send![csh, setFill];
        let _: () = msg_send![shadow, fill];

        // Obsidian-graphite dart body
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
        let cfill = rgba(0.07, 0.09, 0.13, alpha * 0.97);
        let _: () = msg_send![cfill, setFill];
        let _: () = msg_send![arrow, fill];

        // Machined right-wing sapphire sheen facet
        let facet: *mut Object = msg_send![class!(NSBezierPath), bezierPath];
        let _: () = msg_send![facet, moveToPoint: CGPoint { x: cx, y: cy }];
        let _: () = msg_send![facet, lineToPoint: CGPoint { x: cx + pts[2].0 * scale, y: cy + pts[2].1 * scale }];
        let _: () = msg_send![facet, lineToPoint: CGPoint { x: cx + pts[3].0 * scale, y: cy + pts[3].1 * scale }];
        let _: () = msg_send![facet, closePath];
        let cfac = rgba(ar, ag, ab, alpha * 0.34);
        let _: () = msg_send![cfac, setFill];
        let _: () = msg_send![facet, fill];

        // Crisp platinum-white rim border for universal light/dark UI legibility
        let _: () = msg_send![arrow, setLineWidth: 1.35f64];
        let cstrk = rgba(0.98, 0.99, 1.0, alpha * 0.98);
        let _: () = msg_send![cstrk, setStroke];
        let _: () = msg_send![arrow, stroke];

        // Minimal architectural "AI" monogram badge strictly inside window bounds
        let (tag_w, tag_h) = (20.0, 13.0);
        let mut tag_x = cx + 12.5;
        let mut tag_y = cy + 13.5;
        if let Some(wb) = track.bounds {
            let max_x = rel_x + (wb.width as f64) - tag_w - 4.0;
            let max_y = rel_y + (wb.height as f64) - tag_h - 4.0;
            if tag_x > max_x {
                tag_x = (cx - tag_w - 6.0).max(rel_x + 4.0);
            }
            if tag_y > max_y {
                tag_y = (cy - tag_h - 6.0).max(rel_y + 4.0);
            }
        }
        let tag_r = CGRect {
            origin: CGPoint { x: tag_x, y: tag_y },
            size: CGSize { width: tag_w, height: tag_h },
        };
        let tag_p: *mut Object = msg_send![
            class!(NSBezierPath),
            bezierPathWithRoundedRect: tag_r
            xRadius: 4.0f64
            yRadius: 4.0f64
        ];
        let ctbg = rgba(0.07, 0.09, 0.13, alpha * 0.94);
        let _: () = msg_send![ctbg, setFill];
        let _: () = msg_send![tag_p, fill];
        let _: () = msg_send![tag_p, setLineWidth: 1.0f64];
        let ctbd = rgba(ar, ag, ab, alpha * 0.82);
        let _: () = msg_send![ctbd, setStroke];
        let _: () = msg_send![tag_p, stroke];

        let ai_font: *mut Object = msg_send![class!(NSFont), boldSystemFontOfSize: 8.5f64];
        let ai_col = rgba(0.96, 0.98, 1.0, alpha);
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

extern "C" fn window_constrain_frame_rect(
    _this: &Object,
    _cmd: Sel,
    frame_rect: CGRect,
    _screen: *mut Object,
) -> CGRect {
    frame_rect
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

extern "C" fn esc_tap_callback(
    _proxy: *mut c_void,
    event_type: u32,
    event: *mut c_void,
    user_info: *mut c_void,
) -> *mut c_void {
    if user_info.is_null() {
        return event;
    }
    unsafe {
        let ctrl = &mut *(user_info as *mut HudController);
        // kCGEventTapDisabledByTimeout (0xFFFFFFFE) / kCGEventTapDisabledByUserInput (0xFFFFFFFF)
        if event_type == 0xFFFF_FFFE || event_type == 0xFFFF_FFFF {
            if !ctrl.esc_tap.is_null() {
                CGEventTapEnable(ctrl.esc_tap, true);
            }
            return event;
        }
        // kCGEventKeyDown == 10
        if event_type == 10 && !event.is_null() {
            let tag = CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA);
            if tag == crate::safety::CUA_EVENT_TAG {
                return event;
            }
            // kCGKeyboardEventKeycode == 9; macOS Escape keycode == 53
            let keycode = CGEventGetIntegerValueField(event, 9);
            if keycode == 53 {
                let now = Instant::now();
                let mut cleared_any = false;
                for tr in ctrl.tracks.values_mut() {
                    if !tr.annotations.is_empty() {
                        tr.annotations.clear();
                        tr.needs_redraw = true;
                        cleared_any = true;
                    }
                }
                let is_double = ctrl
                    .last_esc_at
                    .map(|prev| now.duration_since(prev).as_secs_f64() <= 1.0)
                    .unwrap_or(false);
                if is_double {
                    ctrl.last_esc_at = None;
                    record_emergency_stop("double_esc");
                    for tr in ctrl.tracks.values_mut() {
                        tr.action_label = "⏹ 已触发急停 (Esc×2)".to_string();
                        tr.last_event_at = now;
                        tr.needs_redraw = true;
                    }
                } else {
                    ctrl.last_esc_at = Some(now);
                    if cleared_any {
                        for tr in ctrl.tracks.values_mut() {
                            tr.action_label = "已清除屏幕标注".to_string();
                            tr.needs_redraw = true;
                        }
                    }
                }
            }
        }
    }
    event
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

fn register_hud_classes() -> (*const Class, *const Class, *const Class) {
    let window_cls = if let Some(c) = Class::get("CuaOverlayWindow") {
        c as *const Class
    } else {
        let mut decl = ClassDecl::new("CuaOverlayWindow", class!(NSWindow)).expect("CuaOverlayWindow decl");
        unsafe {
            decl.add_method(
                sel!(constrainFrameRect:toScreen:),
                window_constrain_frame_rect as extern "C" fn(&Object, Sel, CGRect, *mut Object) -> CGRect,
            );
        }
        decl.register() as *const Class
    };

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

    (window_cls, view_cls, timer_cls)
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
    let (window_cls, view_cls, timer_cls) = register_hud_classes();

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
        window_class: window_cls,
        last_esc_at: None,
        esc_tap: std::ptr::null_mut(),
        esc_source: std::ptr::null_mut(),
    });
    let ctrl_ptr = Box::into_raw(ctrl_box) as *mut c_void;

    // Install listen-only CGEventTap for single-Esc (clear Guide ink) and double-Esc (global emergency stop).
    unsafe {
        // kCGSessionEventTap = 1, kCGHeadInsertEventTap = 0, kCGEventTapOptionListenOnly = 1, mask = (1 << kCGEventKeyDown(10))
        let tap = CGEventTapCreate(1, 0, 1, 1u64 << 10, esc_tap_callback, ctrl_ptr);
        if !tap.is_null() {
            let src = CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0);
            if !src.is_null() {
                CFRunLoopAddSource(CFRunLoopGetMain(), src, kCFRunLoopCommonModes);
                CGEventTapEnable(tap, true);
                let ctrl_mut = &mut *(ctrl_ptr as *mut HudController);
                ctrl_mut.esc_tap = tap;
                ctrl_mut.esc_source = src;
            }
        }
    }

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
        let ctrl_mut = &mut *(ctrl_ptr as *mut HudController);
        if !ctrl_mut.esc_tap.is_null() {
            CGEventTapEnable(ctrl_mut.esc_tap, false);
        }
        if !ctrl_mut.esc_source.is_null() {
            CFRunLoopRemoveSource(CFRunLoopGetMain(), ctrl_mut.esc_source, kCFRunLoopCommonModes);
        }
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
