use std::fs::{self, OpenOptions};
use std::net::UdpSocket;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::types::Bounds;

pub const DEFAULT_HUD_HOST: &str = "127.0.0.1";
pub const DEFAULT_HUD_PORT: u16 = 18903;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HudStateFile {
    pub pid: u32,
    pub host: String,
    pub port: u16,
}

pub fn plugin_root() -> PathBuf {
    if let Ok(root) = std::env::var("COMPUTER_USE_ROOT") {
        let p = PathBuf::from(root);
        if !p.as_os_str().is_empty() {
            return p;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        // Handle `<root>/bin/<platform>/computer-use` or `<root>/bin/computer-use` or `<root>/target/release/computer-use`
        if let Some(p1) = exe.parent() {
            if p1.file_name().and_then(|s| s.to_str()) == Some("bin") {
                if let Some(root) = p1.parent() {
                    return root.to_path_buf();
                }
            }
            if let Some(p2) = p1.parent() {
                let p2_name = p2.file_name().and_then(|s| s.to_str());
                if matches!(p2_name, Some("bin") | Some("target")) {
                    if let Some(root) = p2.parent() {
                        return root.to_path_buf();
                    }
                }
            }
            if let Some(p3) = p1.parent().and_then(|p| p.parent()) {
                if p3.file_name().and_then(|s| s.to_str()) == Some("target") {
                    if let Some(root) = p3.parent() {
                        return root.to_path_buf();
                    }
                }
            }
            return p1.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn hud_state_path() -> PathBuf {
    plugin_root().join(".runtime").join("hud_service.json")
}

pub fn hud_log_path() -> PathBuf {
    plugin_root().join(".runtime").join("hud_daemon.log")
}

pub fn killswitch_path() -> PathBuf {
    plugin_root().join(".runtime").join("killswitch.json")
}

pub fn current_epoch_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KillSwitchFile {
    triggered_epoch_ms: u128,
    reason: String,
    #[serde(default)]
    consumed: bool,
}

/// Record a user-triggered global emergency stop (e.g., double-Esc within 1 second).
pub fn record_emergency_stop(reason: &str) {
    let path = killswitch_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let rec = KillSwitchFile {
        triggered_epoch_ms: current_epoch_ms(),
        reason: reason.to_string(),
        consumed: false,
    };
    if let Ok(txt) = serde_json::to_string(&rec) {
        let _ = fs::write(&path, txt);
    }
}

/// Check whether a global emergency stop occurred at or after `min_epoch_ms` and has not
/// yet been consumed. Consumes the stamp once observed so future new user commands can proceed.
pub fn check_and_consume_emergency_stop(min_epoch_ms: u128) -> Option<String> {
    let path = killswitch_path();
    let raw = fs::read_to_string(&path).ok()?;
    let mut rec: KillSwitchFile = serde_json::from_str(&raw).ok()?;
    if rec.consumed || rec.triggered_epoch_ms < min_epoch_ms {
        return None;
    }
    rec.consumed = true;
    if let Ok(txt) = serde_json::to_string(&rec) {
        let _ = fs::write(&path, txt);
    }
    Some(rec.reason)
}

/// Visual teaching/guiding annotation rendered on the click-through Z-ordered HUD.
/// Never injects mouse or keyboard input; cleared immediately when the user presses Esc.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HudAnnotationItem {
    #[serde(default = "default_ann_shape")]
    pub shape: String,
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(default)]
    pub width: f64,
    #[serde(default)]
    pub height: f64,
    #[serde(default = "default_ann_radius")]
    pub radius: f64,
    #[serde(default)]
    pub to_x: f64,
    #[serde(default)]
    pub to_y: f64,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_ann_color")]
    pub color: String,
    #[serde(default = "default_ann_ttl")]
    pub ttl_sec: f64,
}

fn default_ann_shape() -> String {
    "highlight".to_string()
}

fn default_ann_radius() -> f64 {
    26.0
}

fn default_ann_color() -> String {
    "amber".to_string()
}

fn default_ann_ttl() -> f64 {
    18.0
}

#[cfg(unix)]
pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

#[cfg(windows)]
pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn GetExitCodeProcess(handle: isize, code: *mut u32) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        ok && code == STILL_ACTIVE
    }
}

#[cfg(not(any(unix, windows)))]
pub fn pid_alive(_pid: u32) -> bool {
    false
}

pub fn read_hud_state() -> Option<HudStateFile> {
    let path = hud_state_path();
    let raw = fs::read_to_string(&path).ok()?;
    let state: HudStateFile = serde_json::from_str(&raw).ok()?;
    if pid_alive(state.pid) {
        Some(state)
    } else {
        None
    }
}

pub fn read_hud_pid() -> u32 {
    read_hud_state().map(|s| s.pid).unwrap_or(0)
}

pub struct HudClient {
    host: String,
    inner: Mutex<HudClientInner>,
}

struct HudClientInner {
    port: u16,
    enabled: bool,
    sock: Option<UdpSocket>,
    last_start_attempt: Option<Instant>,
}

impl HudClient {
    pub fn new(enabled: bool) -> Self {
        let sock = UdpSocket::bind("127.0.0.1:0").ok();
        if let Some(ref s) = sock {
            let _ = s.set_nonblocking(true);
        }
        Self {
            host: DEFAULT_HUD_HOST.to_string(),
            inner: Mutex::new(HudClientInner {
                port: DEFAULT_HUD_PORT,
                enabled,
                sock,
                last_start_attempt: None,
            }),
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.enabled = enabled;
        }
        if !enabled {
            self.clear(None, None);
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.lock().map(|g| g.enabled).unwrap_or(false)
    }

    fn ensure_started(&self) -> Option<u16> {
        let (enabled, cur_port, should_spawn) = {
            let mut g = self.inner.lock().ok()?;
            if !g.enabled {
                return None;
            }
            if let Some(existing) = read_hud_state() {
                g.port = existing.port;
                return Some(existing.port);
            }
            let now = Instant::now();
            if let Some(prev) = g.last_start_attempt {
                if now.duration_since(prev) < Duration::from_secs(2) {
                    return None;
                }
            }
            g.last_start_attempt = Some(now);
            (g.enabled, g.port, true)
        };
        if !enabled || !should_spawn {
            return None;
        }

        let state_path = hud_state_path();
        if let Some(parent) = state_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let log_path = hud_log_path();
        let exe = std::env::current_exe().ok()?;

        let mut cmd = Command::new(exe);
        cmd.args(["hud", "--host", &self.host, "--port", &cur_port.to_string()])
            .current_dir(plugin_root())
            .stdin(Stdio::null());

        if let Ok(log_file) = OpenOptions::new().create(true).append(true).open(&log_path) {
            if let Ok(err_file) = log_file.try_clone() {
                cmd.stdout(Stdio::from(log_file)).stderr(Stdio::from(err_file));
            }
        } else {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
            cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        }

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            unsafe {
                cmd.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
        }

        if cmd.spawn().is_err() {
            return None;
        }

        let deadline = Instant::now() + Duration::from_millis(900);
        while Instant::now() < deadline {
            if let Some(st) = read_hud_state() {
                if let Ok(mut g) = self.inner.lock() {
                    g.port = st.port;
                }
                return Some(st.port);
            }
            std::thread::sleep(Duration::from_millis(35));
        }
        read_hud_state().map(|st| st.port)
    }

    pub fn send(&self, event: Value, auto_start: bool) {
        let port = if auto_start {
            match self.ensure_started() {
                Some(p) => p,
                None => return,
            }
        } else {
            match read_hud_state() {
                Some(st) => st.port,
                None => return,
            }
        };

        let payload = match serde_json::to_vec(&event) {
            Ok(b) => b,
            Err(_) => return,
        };
        if let Ok(g) = self.inner.lock() {
            if let Some(ref sock) = g.sock {
                let _ = sock.send_to(&payload, format!("{}:{port}", self.host));
            }
        }
    }

    pub fn cursor(
        &self,
        x: f64,
        y: f64,
        dragging: bool,
        app: Option<&str>,
        action: Option<&str>,
        bounds: Option<Bounds>,
        window_id: Option<u64>,
        pid: Option<u32>,
    ) {
        let mut ev = json!({
            "type": "cursor",
            "x": x,
            "y": y,
            "dragging": dragging,
        });
        attach_meta(&mut ev, app, action, bounds, window_id, pid);
        self.send(ev, true);
    }

    pub fn click(
        &self,
        x: f64,
        y: f64,
        button: &str,
        clicks: u32,
        app: Option<&str>,
        action: Option<&str>,
        bounds: Option<Bounds>,
        window_id: Option<u64>,
        pid: Option<u32>,
    ) {
        let mut ev = json!({
            "type": "click",
            "x": x,
            "y": y,
            "button": button,
            "clicks": clicks,
        });
        attach_meta(&mut ev, app, action, bounds, window_id, pid);
        self.send(ev, true);
    }

    pub fn focus_app(
        &self,
        app: &str,
        action: Option<&str>,
        bounds: Option<Bounds>,
        window_id: Option<u64>,
        pid: Option<u32>,
    ) {
        let mut ev = json!({
            "type": "focus_app",
            "app": app,
        });
        attach_meta(&mut ev, None, action, bounds, window_id, pid);
        self.send(ev, true);
    }

    pub fn action(
        &self,
        action: &str,
        app: Option<&str>,
        bounds: Option<Bounds>,
        window_id: Option<u64>,
        pid: Option<u32>,
    ) {
        let mut ev = json!({
            "type": "action",
            "action": action,
        });
        attach_meta(&mut ev, app, None, bounds, window_id, pid);
        self.send(ev, true);
    }

    pub fn annotate(
        &self,
        app: Option<&str>,
        bounds: Option<Bounds>,
        window_id: Option<u64>,
        pid: Option<u32>,
        items: &[HudAnnotationItem],
        replace: bool,
    ) {
        let mut ev = json!({
            "type": "annotate",
            "items": items,
            "replace": replace,
        });
        attach_meta(
            &mut ev,
            app,
            Some("导览标注 (按 Esc 清除)"),
            bounds,
            window_id,
            pid,
        );
        self.send(ev, true);
    }

    pub fn clear_annotations(&self, app: Option<&str>, window_id: Option<u64>) {
        if read_hud_state().is_none() {
            return;
        }
        let mut ev = json!({ "type": "clear_annotations" });
        if let Some(a) = app {
            if !a.is_empty() {
                ev["app"] = json!(a);
            }
        }
        if let Some(w) = window_id {
            if w > 0 {
                ev["window_id"] = json!(w);
            }
        }
        self.send(ev, false);
    }

    pub fn clear(&self, app: Option<&str>, window_id: Option<u64>) {
        if read_hud_state().is_none() {
            return;
        }
        let mut ev = json!({ "type": "clear" });
        if let Some(a) = app {
            if !a.is_empty() {
                ev["app"] = json!(a);
            }
        }
        if let Some(w) = window_id {
            if w > 0 {
                ev["window_id"] = json!(w);
            }
        }
        self.send(ev, false);
    }
}

fn attach_meta(
    ev: &mut Value,
    app: Option<&str>,
    action: Option<&str>,
    bounds: Option<Bounds>,
    window_id: Option<u64>,
    pid: Option<u32>,
) {
    if let Some(a) = app {
        if !a.is_empty() {
            ev["app"] = json!(a);
        }
    }
    if let Some(act) = action {
        if !act.is_empty() {
            ev["action"] = json!(act);
        }
    }
    if let Some(b) = bounds {
        if b.width > 0 && b.height > 0 {
            ev["bounds"] = json!(b);
        }
    }
    if let Some(w) = window_id {
        if w > 0 {
            ev["window_id"] = json!(w);
        }
    }
    if let Some(p) = pid {
        if p > 0 {
            ev["pid"] = json!(p);
        }
    }
}

pub fn stop_hud_daemon() -> bool {
    let state = read_hud_state();
    let target_port = state.as_ref().map(|s| s.port).unwrap_or(DEFAULT_HUD_PORT);
    let mut stopped = false;

    if let Ok(sock) = UdpSocket::bind("127.0.0.1:0") {
        if sock
            .send_to(br#"{"type":"shutdown"}"#, format!("{DEFAULT_HUD_HOST}:{target_port}"))
            .is_ok()
        {
            stopped = true;
        }
    }

    if let Some(st) = state {
        for _ in 0..20 {
            if !pid_alive(st.pid) {
                stopped = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        #[cfg(unix)]
        if pid_alive(st.pid) {
            unsafe {
                libc::kill(st.pid as i32, libc::SIGTERM);
            }
            stopped = true;
        }
    }

    let path = hud_state_path();
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    stopped
}
