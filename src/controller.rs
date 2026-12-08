use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use image::RgbaImage;
use serde::{Deserialize, Serialize};

use crate::hud_client::{read_hud_pid, HudClient};
use crate::types::{
    ActiveApp, Bounds, IconMatch, OcrLine, Permissions, Point, ShellOutput, TextMatch, UiElement,
    WindowInfo,
};
use crate::vision_tools::{
    compute_frame_diff, draw_set_of_marks, find_icon_template, format_elements_table,
    fuzzy_similarity, load_rgba_from_path, normalize_text,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InspectResult {
    pub window: WindowInfo,
    pub element_count: usize,
    pub elements: Vec<UiElement>,
    pub summary: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ocr_lines: Vec<OcrLine>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ObserveResult {
    pub changed: bool,
    pub diff_pct: f64,
    pub image: Option<RgbaImage>,
    pub elements: Vec<UiElement>,
    pub summary: String,
}

pub fn physical_mouse_allowed_by_env() -> bool {
    std::env::var("COMPUTER_USE_ALLOW_PHYSICAL_MOUSE")
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Cross-platform OS bridge (macOS / Windows)
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod plat {
    use super::*;
    use crate::macos::{self, ax, ocr};

    pub fn check_permissions(prompt: bool) -> Permissions {
        macos::check_permissions(prompt)
    }

    pub fn screen_size() -> (i32, i32) {
        macos::screen_size()
    }

    pub fn physical_position() -> Point {
        macos::physical_position()
    }

    pub fn active_app() -> ActiveApp {
        macos::active_app()
    }

    pub fn list_windows(on_screen_only: bool, hud_pid: u32) -> Vec<WindowInfo> {
        ax::list_windows(on_screen_only, hud_pid)
    }

    pub fn resolve_app_window(query: &str, hud_pid: u32) -> Option<WindowInfo> {
        ax::resolve_app_window(query, hud_pid)
    }

    pub fn open_app(app_name: &str, background: bool) -> Result<(), String> {
        macos::open_app(app_name, background)
    }

    pub fn activate_app(app_name: &str) -> Result<String, String> {
        macos::activate_app(app_name)
    }

    pub fn quit_app(app_name: &str) -> Result<String, String> {
        macos::quit_app(app_name)
    }

    pub fn run_shell(command: &str) -> Result<ShellOutput, String> {
        macos::run_shell(command)
    }

    pub fn set_clipboard_text(text: &str) {
        macos::set_clipboard_text(text)
    }

    pub fn screenshot(region: Option<Bounds>) -> Result<RgbaImage, String> {
        macos::screenshot(region)
    }

    pub fn screenshot_window(window_id: u64) -> Result<RgbaImage, String> {
        macos::screenshot_window(window_id)
    }

    pub fn ocr_image(img: &RgbaImage, logical_size: Option<(i32, i32)>) -> Vec<OcrLine> {
        ocr::ocr_image(img, logical_size)
    }

    pub fn find_text_in_image(
        img: &RgbaImage,
        query: &str,
        match_mode: &str,
        fuzzy: bool,
        logical_size: Option<(i32, i32)>,
    ) -> Vec<TextMatch> {
        ocr::find_text_in_image(img, query, match_mode, fuzzy, logical_size)
    }

    pub fn is_zero_ax_window(window_id: u64) -> bool {
        ax::is_zero_ax_window(window_id)
    }

    pub fn scan_window_elements(
        pid: u32,
        window_id: u64,
        bounds: Bounds,
        max_elements: usize,
        include_static_text: bool,
    ) -> Vec<UiElement> {
        ax::ax_scan_window_elements(pid, window_id, bounds, max_elements, include_static_text)
    }

    pub fn post_move(
        pid: u32,
        window_id: u64,
        gx: f64,
        gy: f64,
        dragging: bool,
        button: &str,
        modifiers: &[String],
        use_physical: bool,
    ) -> Result<(), String> {
        let (_, _, drag_ev, cg_btn) = ax::button_event_types(button)?;
        let ev_type = if dragging { drag_ev } else { 5u32 }; // kCGEventMouseMoved = 5
        let flags = ax::modifiers_to_cg_flags(modifiers);
        if use_physical {
            ax::post_physical_mouse(ev_type, gx, gy, cg_btn, 0, flags);
        } else if pid == 0 {
            return Err("No target application window resolved (pid=0); specify 'app' so the physical mouse is never hijacked.".into());
        } else {
            ax::post_mouse_to_pid(pid, window_id, ev_type, gx, gy, cg_btn, 0, flags);
        }
        Ok(())
    }

    pub fn post_click(
        pid: u32,
        window_id: u64,
        gx: f64,
        gy: f64,
        button: &str,
        clicks: u32,
        interval_ms: u64,
        bounds: Option<Bounds>,
        modifiers: &[String],
        use_physical: bool,
    ) -> Result<(), String> {
        let (down_ev, up_ev, _, cg_btn) = ax::button_event_types(button)?;
        let count = clicks.max(1);
        let flags = ax::modifiers_to_cg_flags(modifiers);

        if !use_physical {
            if pid == 0 {
                return Err("No target application window resolved (pid=0); specify 'app' so the physical mouse is never hijacked.".into());
            }
            if flags == 0 && ax::ax_click_in_window(pid, window_id, gx, gy, button, count, bounds) {
                return Ok(());
            }
            for i in 0..count {
                let state = (i + 1) as i64;
                ax::post_mouse_to_pid(pid, window_id, down_ev, gx, gy, cg_btn, state, flags);
                thread::sleep(Duration::from_millis(22));
                ax::post_mouse_to_pid(pid, window_id, up_ev, gx, gy, cg_btn, state, flags);
                if i + 1 < count {
                    thread::sleep(Duration::from_millis(interval_ms));
                }
            }
            return Ok(());
        }

        for i in 0..count {
            let state = (i + 1) as i64;
            ax::post_physical_mouse(down_ev, gx, gy, cg_btn, state, flags);
            thread::sleep(Duration::from_millis(22));
            ax::post_physical_mouse(up_ev, gx, gy, cg_btn, state, flags);
            if i + 1 < count {
                thread::sleep(Duration::from_millis(interval_ms));
            }
        }
        Ok(())
    }

    pub fn post_mouse_down_up(
        pid: u32,
        window_id: u64,
        gx: f64,
        gy: f64,
        button: &str,
        down: bool,
        modifiers: &[String],
        use_physical: bool,
    ) -> Result<(), String> {
        let (down_ev, up_ev, _, cg_btn) = ax::button_event_types(button)?;
        let ev = if down { down_ev } else { up_ev };
        let flags = ax::modifiers_to_cg_flags(modifiers);
        if use_physical {
            ax::post_physical_mouse(ev, gx, gy, cg_btn, 1, flags);
        } else if pid == 0 {
            return Err("No target application window resolved (pid=0); specify 'app' so the physical mouse is never hijacked.".into());
        } else {
            ax::post_mouse_to_pid(pid, window_id, ev, gx, gy, cg_btn, 1, flags);
        }
        Ok(())
    }

    pub fn post_scroll(
        pid: u32,
        window_id: u64,
        gx: f64,
        gy: f64,
        clicks: i32,
        horizontal: i32,
        modifiers: &[String],
        use_physical: bool,
    ) -> Result<(), String> {
        let flags = ax::modifiers_to_cg_flags(modifiers);
        if use_physical {
            ax::post_physical_scroll(clicks, horizontal, flags);
        } else if pid == 0 {
            return Err("No target application window resolved (pid=0); specify 'app' so the physical mouse is never hijacked.".into());
        } else {
            ax::post_scroll_to_pid(pid, window_id, gx, gy, clicks, horizontal, flags);
        }
        Ok(())
    }

    pub fn post_key_hold(
        pid: u32,
        _window_id: u64,
        key: &str,
        down: bool,
        use_physical: bool,
    ) -> Result<(), String> {
        ax::post_key_hold(pid, key, down, 0, use_physical)
    }

    pub fn post_key_press(
        pid: u32,
        _window_id: u64,
        key: &str,
        presses: u32,
        interval_ms: u64,
        use_physical: bool,
    ) -> Result<(), String> {
        if !use_physical && pid == 0 {
            return Err("No target application window resolved (pid=0); specify 'app' so the physical keyboard is never hijacked.".into());
        }
        let code = ax::keycode_for_name(key)
            .ok_or_else(|| format!("Unsupported key name on macOS: {key}"))?;
        let flags = ax::modifier_flag_for_name(key).unwrap_or(0);
        for i in 0..presses.max(1) {
            if use_physical {
                ax::post_physical_key(code, true, flags, None);
                thread::sleep(Duration::from_millis(18));
                ax::post_physical_key(code, false, 0, None);
            } else {
                ax::post_key_to_pid(pid, code, true, flags, None);
                thread::sleep(Duration::from_millis(18));
                ax::post_key_to_pid(pid, code, false, 0, None);
            }
            if i + 1 < presses {
                thread::sleep(Duration::from_millis(interval_ms));
            }
        }
        Ok(())
    }

    pub fn post_hotkey(
        pid: u32,
        _window_id: u64,
        keys: &[String],
        use_physical: bool,
    ) -> Result<(), String> {
        if keys.is_empty() {
            return Ok(());
        }
        if !use_physical && pid == 0 {
            return Err("No target application window resolved (pid=0); specify 'app' so the physical keyboard is never hijacked.".into());
        }
        let mut flags = 0u64;
        let mut non_mods: Vec<u16> = Vec::new();
        let mut mod_codes: Vec<u16> = Vec::new();
        for k in keys {
            if let Some(fl) = ax::modifier_flag_for_name(k) {
                flags |= fl;
                if let Some(c) = ax::keycode_for_name(k) {
                    mod_codes.push(c);
                }
            } else {
                let code = ax::keycode_for_name(k)
                    .ok_or_else(|| format!("Unsupported hotkey key on macOS: {k}"))?;
                non_mods.push(code);
            }
        }

        let target_codes = if non_mods.is_empty() {
            mod_codes
        } else {
            non_mods
        };

        for &code in &target_codes {
            if use_physical {
                ax::post_physical_key(code, true, flags, None);
                thread::sleep(Duration::from_millis(20));
                ax::post_physical_key(code, false, flags, None);
            } else {
                ax::post_key_to_pid(pid, code, true, flags, None);
                thread::sleep(Duration::from_millis(20));
                ax::post_key_to_pid(pid, code, false, flags, None);
            }
        }
        Ok(())
    }

    pub fn post_write_text(
        pid: u32,
        window_id: u64,
        text: &str,
        interval_ms: u64,
        bounds: Option<Bounds>,
        use_physical: bool,
    ) -> Result<(), String> {
        if !use_physical && pid == 0 {
            return Err("No target application window resolved (pid=0); specify 'app' so the physical keyboard is never hijacked.".into());
        }
        if !use_physical && pid > 0 {
            if ax::ax_insert_text_in_window(pid, window_id, text, bounds) {
                return Ok(());
            }
        }
        for ch in text.chars() {
            if ch == '\n' {
                post_key_press(pid, window_id, "return", 1, 0, use_physical)?;
            } else if ch == '\t' {
                post_key_press(pid, window_id, "tab", 1, 0, use_physical)?;
            } else if use_physical {
                ax::post_physical_key(0, true, 0, Some(ch));
                thread::sleep(Duration::from_millis(12));
                ax::post_physical_key(0, false, 0, Some(ch));
            } else {
                ax::post_key_to_pid(pid, 0, true, 0, Some(ch));
                thread::sleep(Duration::from_millis(12));
                ax::post_key_to_pid(pid, 0, false, 0, Some(ch));
            }
            if interval_ms > 0 {
                thread::sleep(Duration::from_millis(interval_ms));
            }
        }
        Ok(())
    }

    pub fn post_paste_text(
        pid: u32,
        window_id: u64,
        text: &str,
        bounds: Option<Bounds>,
        use_physical: bool,
    ) -> Result<(), String> {
        if !use_physical && pid == 0 {
            return Err("No target application window resolved (pid=0); specify 'app' so clipboard and keyboard are never hijacked.".into());
        }
        if !use_physical && pid > 0 {
            if ax::ax_insert_text_in_window(pid, window_id, text, bounds) {
                return Ok(());
            }
        }
        set_clipboard_text(text);
        thread::sleep(Duration::from_millis(35));
        post_hotkey(
            pid,
            window_id,
            &["command".to_string(), "v".to_string()],
            use_physical,
        )
    }
}

#[cfg(target_os = "windows")]
mod plat {
    use super::*;
    use crate::windows::{self, ocr};

    pub fn check_permissions(prompt: bool) -> Permissions {
        windows::check_permissions(prompt)
    }

    pub fn screen_size() -> (i32, i32) {
        windows::screen_size()
    }

    pub fn physical_position() -> Point {
        windows::physical_position()
    }

    pub fn active_app() -> ActiveApp {
        windows::active_app()
    }

    pub fn list_windows(on_screen_only: bool, hud_pid: u32) -> Vec<WindowInfo> {
        windows::list_windows(on_screen_only, hud_pid)
    }

    pub fn resolve_app_window(query: &str, hud_pid: u32) -> Option<WindowInfo> {
        windows::resolve_app_window(query, hud_pid)
    }

    pub fn open_app(app_name: &str, background: bool) -> Result<(), String> {
        windows::open_app(app_name, background)
    }

    pub fn activate_app(app_name: &str) -> Result<String, String> {
        windows::activate_app(app_name)
    }

    pub fn quit_app(app_name: &str) -> Result<String, String> {
        windows::quit_app(app_name)
    }

    pub fn run_shell(command: &str) -> Result<ShellOutput, String> {
        windows::run_shell(command)
    }

    pub fn set_clipboard_text(text: &str) {
        windows::set_clipboard_text(text)
    }

    pub fn screenshot(region: Option<Bounds>) -> Result<RgbaImage, String> {
        windows::screenshot(region)
    }

    pub fn screenshot_window(window_id: u64) -> Result<RgbaImage, String> {
        windows::screenshot_window(window_id)
    }

    pub fn ocr_image(img: &RgbaImage, logical_size: Option<(i32, i32)>) -> Vec<OcrLine> {
        ocr::ocr_image(img, logical_size)
    }

    pub fn find_text_in_image(
        img: &RgbaImage,
        query: &str,
        match_mode: &str,
        fuzzy: bool,
        logical_size: Option<(i32, i32)>,
    ) -> Vec<TextMatch> {
        ocr::find_text_in_image(img, query, match_mode, fuzzy, logical_size)
    }

    pub fn is_zero_ax_window(window_id: u64) -> bool {
        windows::is_zero_ax_window(window_id)
    }

    pub fn scan_window_elements(
        _pid: u32,
        window_id: u64,
        bounds: Bounds,
        max_elements: usize,
        include_static_text: bool,
    ) -> Vec<UiElement> {
        windows::scan_window_elements(window_id, bounds, max_elements, include_static_text)
    }

    pub fn post_move(
        _pid: u32,
        window_id: u64,
        gx: f64,
        gy: f64,
        dragging: bool,
        button: &str,
        modifiers: &[String],
        use_physical: bool,
    ) -> Result<(), String> {
        let mk_mods = windows::modifiers_to_mk_flags(modifiers);
        windows::post_move_in_window(window_id, gx, gy, dragging, button, mk_mods, use_physical)
    }

    pub fn post_click(
        _pid: u32,
        window_id: u64,
        gx: f64,
        gy: f64,
        button: &str,
        clicks: u32,
        interval_ms: u64,
        _bounds: Option<Bounds>,
        modifiers: &[String],
        use_physical: bool,
    ) -> Result<(), String> {
        let mk_mods = windows::modifiers_to_mk_flags(modifiers);
        windows::post_click_in_window(
            window_id,
            gx,
            gy,
            button,
            clicks,
            interval_ms,
            mk_mods,
            use_physical,
        )
    }

    pub fn post_mouse_down_up(
        _pid: u32,
        window_id: u64,
        gx: f64,
        gy: f64,
        button: &str,
        down: bool,
        modifiers: &[String],
        use_physical: bool,
    ) -> Result<(), String> {
        let mk_mods = windows::modifiers_to_mk_flags(modifiers);
        windows::post_mouse_down_up(window_id, gx, gy, button, down, mk_mods, use_physical)
    }

    pub fn post_scroll(
        _pid: u32,
        window_id: u64,
        gx: f64,
        gy: f64,
        clicks: i32,
        horizontal: i32,
        modifiers: &[String],
        use_physical: bool,
    ) -> Result<(), String> {
        let mk_mods = windows::modifiers_to_mk_flags(modifiers);
        windows::post_scroll_in_window(window_id, gx, gy, clicks, horizontal, mk_mods, use_physical)
    }

    pub fn post_key_hold(
        _pid: u32,
        window_id: u64,
        key: &str,
        down: bool,
        use_physical: bool,
    ) -> Result<(), String> {
        windows::post_key_hold(window_id, key, down, use_physical)
    }

    pub fn post_key_press(
        _pid: u32,
        window_id: u64,
        key: &str,
        presses: u32,
        interval_ms: u64,
        use_physical: bool,
    ) -> Result<(), String> {
        windows::post_key_press(window_id, key, presses, interval_ms, use_physical)
    }

    pub fn post_hotkey(
        _pid: u32,
        window_id: u64,
        keys: &[String],
        use_physical: bool,
    ) -> Result<(), String> {
        windows::post_hotkey(window_id, keys, use_physical)
    }

    pub fn post_write_text(
        _pid: u32,
        window_id: u64,
        text: &str,
        interval_ms: u64,
        _bounds: Option<Bounds>,
        use_physical: bool,
    ) -> Result<(), String> {
        windows::post_write_text(window_id, text, interval_ms, use_physical)
    }

    pub fn post_paste_text(
        _pid: u32,
        window_id: u64,
        text: &str,
        _bounds: Option<Bounds>,
        use_physical: bool,
    ) -> Result<(), String> {
        if !use_physical && window_id == 0 {
            return Err("No target application window resolved (window_id=0); specify 'app' so clipboard and keyboard are never hijacked.".into());
        }
        if !use_physical && window_id > 0 {
            return windows::post_write_text(window_id, text, 0, false);
        }
        set_clipboard_text(text);
        thread::sleep(Duration::from_millis(35));
        windows::post_hotkey(
            window_id,
            &["ctrl".to_string(), "v".to_string()],
            use_physical,
        )
    }
}

fn with_held_keys<T, F: FnOnce() -> Result<T, String>>(
    pid: u32,
    window_id: u64,
    keys: &[String],
    use_physical: bool,
    f: F,
) -> Result<T, String> {
    let mut pressed: Vec<&str> = Vec::new();
    for k in keys {
        let kt = k.trim();
        if kt.is_empty() {
            continue;
        }
        if let Err(e) = plat::post_key_hold(pid, window_id, kt, true, use_physical) {
            for pk in pressed.iter().rev() {
                let _ = plat::post_key_hold(pid, window_id, pk, false, use_physical);
            }
            return Err(e);
        }
        pressed.push(kt);
    }
    if !pressed.is_empty() {
        thread::sleep(Duration::from_millis(16));
    }
    let res = f();
    if !pressed.is_empty() {
        thread::sleep(Duration::from_millis(12));
        for pk in pressed.iter().rev() {
            let _ = plat::post_key_hold(pid, window_id, pk, false, use_physical);
        }
    }
    res
}

// ---------------------------------------------------------------------------
// DesktopController
// ---------------------------------------------------------------------------

struct DesktopState {
    use_physical_mouse: bool,
    smooth_move: bool,
    failsafe: bool,
    pause_ms: u64,
    virtual_cursor: (f64, f64),
    window_cursors: HashMap<u64, (f64, f64)>,
    last_obs_by_key: HashMap<String, RgbaImage>,
}

pub struct DesktopController {
    pub hud: HudClient,
    state: Mutex<DesktopState>,
}

impl DesktopController {
    pub fn new(show_hud: bool) -> Arc<Self> {
        let (sw, sh) = plat::screen_size();
        Arc::new(Self {
            hud: HudClient::new(show_hud),
            state: Mutex::new(DesktopState {
                use_physical_mouse: false,
                smooth_move: true,
                failsafe: true,
                pause_ms: 40,
                virtual_cursor: ((sw as f64) * 0.5, (sh as f64) * 0.5),
                window_cursors: HashMap::new(),
                last_obs_by_key: HashMap::new(),
            }),
        })
    }

    pub fn set_hud(&self, enabled: bool) {
        self.hud.set_enabled(enabled);
    }

    pub fn clear_hud(&self, app: Option<&str>, window_id: Option<u64>) {
        self.hud.clear(app, window_id);
    }

    pub fn set_smooth_move(&self, enabled: bool) {
        if let Ok(mut st) = self.state.lock() {
            st.smooth_move = enabled;
        }
    }

    pub fn set_use_physical_mouse(&self, enabled: bool) {
        if let Ok(mut st) = self.state.lock() {
            st.use_physical_mouse = enabled && physical_mouse_allowed_by_env();
        }
    }

    #[allow(dead_code)]
    pub fn set_failsafe(&self, enabled: bool) {
        if let Ok(mut st) = self.state.lock() {
            st.failsafe = enabled;
        }
    }

    #[allow(dead_code)]
    pub fn set_pause_ms(&self, ms: u64) {
        if let Ok(mut st) = self.state.lock() {
            st.pause_ms = ms;
        }
    }

    fn settings(&self) -> (bool, bool, bool, u64) {
        self.state
            .lock()
            .map(|s| (s.use_physical_mouse, s.smooth_move, s.failsafe, s.pause_ms))
            .unwrap_or((false, true, true, 40))
    }

    pub fn check_failsafe(&self) -> Result<(), String> {
        let (_, _, failsafe, _) = self.settings();
        if !failsafe {
            return Ok(());
        }
        let pt = plat::physical_position();
        if pt.x <= 4 && pt.y <= 4 {
            return Err("Emergency fail-safe triggered: physical cursor at top-left corner (<=4, <=4)".into());
        }
        Ok(())
    }

    fn post_action_pause(&self) {
        let (_, _, _, pause_ms) = self.settings();
        if pause_ms > 0 {
            thread::sleep(Duration::from_millis(pause_ms));
        }
    }

    pub fn permissions(&self, prompt: bool) -> Permissions {
        plat::check_permissions(prompt)
    }

    pub fn screen_size(&self) -> (i32, i32) {
        plat::screen_size()
    }

    #[allow(dead_code)]
    pub fn physical_position(&self) -> Point {
        plat::physical_position()
    }

    #[allow(dead_code)]
    pub fn position(&self) -> Point {
        let (use_phys, _, _, _) = self.settings();
        if use_phys {
            return plat::physical_position();
        }
        self.state
            .lock()
            .map(|s| Point {
                x: s.virtual_cursor.0.round() as i32,
                y: s.virtual_cursor.1.round() as i32,
            })
            .unwrap_or_default()
    }

    pub fn active_app(&self) -> ActiveApp {
        plat::active_app()
    }

    pub fn list_windows(&self, on_screen_only: bool) -> Vec<WindowInfo> {
        plat::list_windows(on_screen_only, read_hud_pid())
    }

    pub fn resolve_app_window(&self, query: &str) -> Option<WindowInfo> {
        plat::resolve_app_window(query, read_hud_pid())
    }

    pub fn open_app(
        &self,
        app_name: &str,
        background: bool,
        wait_sec: f64,
    ) -> Result<Option<WindowInfo>, String> {
        self.check_failsafe()?;
        plat::open_app(app_name, background)?;
        let deadline = Instant::now() + Duration::from_secs_f64(wait_sec.max(0.0));
        let mut found = None;
        while Instant::now() <= deadline {
            if let Some(win) = self.resolve_app_window(app_name) {
                found = Some(win);
                break;
            }
            thread::sleep(Duration::from_millis(120));
        }
        if let Some(ref w) = found {
            if self.hud.is_enabled() {
                self.hud.focus_app(
                    &w.owner,
                    Some(&format!("打开 {}", w.owner)),
                    Some(w.bounds),
                    Some(w.window_id),
                    Some(w.pid),
                );
            }
        }
        Ok(found)
    }

    pub fn activate_app(&self, app_name: &str) -> Result<String, String> {
        self.check_failsafe()?;
        let out = plat::activate_app(app_name)?;
        thread::sleep(Duration::from_millis(150));
        if let Some(w) = self.resolve_app_window(app_name) {
            if self.hud.is_enabled() {
                self.hud.focus_app(
                    &w.owner,
                    Some(&format!("切至前台 {}", w.owner)),
                    Some(w.bounds),
                    Some(w.window_id),
                    Some(w.pid),
                );
            }
        }
        Ok(out)
    }

    pub fn quit_app(&self, app_name: &str) -> Result<String, String> {
        let win = self.resolve_app_window(app_name);
        let out = plat::quit_app(app_name)?;
        if let Some(w) = win {
            self.hud.clear(Some(&w.owner), Some(w.window_id));
            if let Ok(mut st) = self.state.lock() {
                st.window_cursors.remove(&w.window_id);
            }
        } else {
            self.hud.clear(Some(app_name), None);
        }
        Ok(out)
    }

    pub fn run_shell(&self, command: &str) -> Result<ShellOutput, String> {
        plat::run_shell(command)
    }

    pub fn screenshot(&self, region: Option<Bounds>) -> Result<RgbaImage, String> {
        plat::screenshot(region)
    }

    pub fn screenshot_window(&self, window_id: u64) -> Result<RgbaImage, String> {
        plat::screenshot_window(window_id)
    }

    pub fn ocr_image(&self, img: &RgbaImage, logical_size: Option<(i32, i32)>) -> Vec<OcrLine> {
        plat::ocr_image(img, logical_size)
    }

    pub fn check_frame_unchanged(
        &self,
        key: &str,
        img: &RgbaImage,
        threshold: f64,
    ) -> (bool, f64) {
        let Ok(mut st) = self.state.lock() else {
            return (false, 100.0);
        };
        if let Some(prev) = st.last_obs_by_key.get(key) {
            let diff = compute_frame_diff(prev, img);
            if diff <= threshold {
                return (true, diff);
            }
            st.last_obs_by_key.insert(key.to_string(), img.clone());
            return (false, diff);
        }
        st.last_obs_by_key.insert(key.to_string(), img.clone());
        (false, 100.0)
    }

    pub fn app(
        self: &Arc<Self>,
        app_name: &str,
        auto_launch: bool,
        background: bool,
    ) -> Result<AppTarget, String> {
        let mut win = self.resolve_app_window(app_name);
        if win.is_none() && auto_launch {
            let _ = plat::open_app(app_name, background);
            let deadline = Instant::now() + Duration::from_secs_f64(3.5);
            while Instant::now() < deadline {
                if let Some(w) = self.resolve_app_window(app_name) {
                    win = Some(w);
                    break;
                }
                thread::sleep(Duration::from_millis(120));
            }
        }
        let info = win.ok_or_else(|| format!("Application window not found: {app_name}"))?;
        if self.hud.is_enabled() {
            self.hud.focus_app(
                &info.owner,
                Some(&format!("正在控制 {}", info.owner)),
                Some(info.bounds),
                Some(info.window_id),
                Some(info.pid),
            );
        }
        Ok(AppTarget::from_window(Arc::clone(self), app_name.to_string(), info))
    }

    pub fn inspect_ui(
        self: &Arc<Self>,
        app_name: &str,
        max_elements: usize,
        include_static_text: bool,
        include_ocr: bool,
    ) -> Result<InspectResult, String> {
        let mut target = self.app(app_name, false, true)?;
        target.inspect_ui(max_elements, include_static_text, include_ocr)
    }

    pub fn find_text(
        self: &Arc<Self>,
        app_name: &str,
        query: &str,
        match_mode: &str,
        fuzzy: bool,
        use_ocr: bool,
    ) -> Result<Vec<TextMatch>, String> {
        let mut target = self.app(app_name, false, true)?;
        target.find_text(query, match_mode, fuzzy, use_ocr)
    }

    pub fn click_text(
        self: &Arc<Self>,
        app_name: &str,
        query: &str,
        button: &str,
        clicks: u32,
        occurrence: usize,
        match_mode: &str,
        fuzzy: bool,
        use_ocr: bool,
    ) -> Result<TextMatch, String> {
        let mut target = self.app(app_name, false, true)?;
        target.click_text(query, button, clicks, occurrence, match_mode, fuzzy, use_ocr)
    }

    pub fn wait_text(
        self: &Arc<Self>,
        app_name: &str,
        query: &str,
        timeout_sec: f64,
        poll_sec: f64,
        match_mode: &str,
        fuzzy: bool,
        use_ocr: bool,
    ) -> Result<TextMatch, String> {
        let mut target = self.app(app_name, false, true)?;
        target.wait_text(query, timeout_sec, poll_sec, match_mode, fuzzy, use_ocr)
    }

    // Whole-screen actions (resolve window under (x,y); never hijack physical mouse by default)
    fn window_at_point(&self, gx: f64, gy: f64) -> Option<WindowInfo> {
        let wins = self.list_windows(true);
        wins.into_iter().find(|w| w.bounds.contains(gx, gy))
    }

    fn front_target_ids(&self) -> (u32, u64) {
        let front = plat::active_app();
        let wins = self.list_windows(true);
        if front.pid > 0 {
            if let Some(w) = wins.iter().find(|w| w.pid == front.pid) {
                return (front.pid, w.window_id);
            }
            return (front.pid, 0);
        }
        wins.first().map(|w| (w.pid, w.window_id)).unwrap_or((0, 0))
    }

    pub fn move_to(&self, x: f64, y: f64, duration_sec: f64) -> Result<(), String> {
        self.check_failsafe()?;
        let (use_phys, smooth, _, _) = self.settings();
        let target_win = self.window_at_point(x, y);
        if target_win.is_none() && !use_phys {
            if let Ok(mut st) = self.state.lock() {
                st.virtual_cursor = (x, y);
            }
            if self.hud.is_enabled() {
                self.hud.cursor(x, y, false, None, Some("移动光标"), None, None, None);
            }
            return Ok(());
        }
        let (pid, wid, bounds, owner) = match &target_win {
            Some(w) => (w.pid, w.window_id, Some(w.bounds), Some(w.owner.as_str())),
            None => (0, 0, None, None),
        };
        let start = self
            .state
            .lock()
            .map(|s| s.virtual_cursor)
            .unwrap_or((x, y));
        self.glide_between(
            start,
            (x, y),
            bounds,
            pid,
            wid,
            owner,
            false,
            "left",
            duration_sec,
            smooth,
            false,
            &[],
            use_phys,
            Some("移动光标"),
        )?;
        if let Ok(mut st) = self.state.lock() {
            st.virtual_cursor = (x, y);
        }
        Ok(())
    }

    pub fn click(
        &self,
        x: f64,
        y: f64,
        button: &str,
        clicks: u32,
        interval_ms: u64,
    ) -> Result<(), String> {
        self.check_failsafe()?;
        let (use_phys, smooth, _, _) = self.settings();
        let target_win = self.window_at_point(x, y);
        if target_win.is_none() && !use_phys {
            return Err(format!(
                "No target application window found at ({x:.0}, {y:.0}); specify 'app' so the background virtual cursor never moves the physical mouse."
            ));
        }
        let (pid, wid, bounds, owner) = match &target_win {
            Some(w) => (w.pid, w.window_id, Some(w.bounds), Some(w.owner.as_str())),
            None => (0, 0, None, None),
        };
        let start = self
            .state
            .lock()
            .map(|s| s.virtual_cursor)
            .unwrap_or((x, y));
        let act = if clicks >= 2 {
            "双击"
        } else if button.eq_ignore_ascii_case("right") {
            "右键点击"
        } else {
            "点击"
        };
        self.glide_between(
            start,
            (x, y),
            bounds,
            pid,
            wid,
            owner,
            false,
            button,
            0.18,
            smooth,
            false,
            &[],
            use_phys,
            Some(act),
        )?;
        if self.hud.is_enabled() {
            self.hud.click(
                x,
                y,
                button,
                clicks,
                owner,
                Some(act),
                bounds,
                if wid > 0 { Some(wid) } else { None },
                if pid > 0 { Some(pid) } else { None },
            );
        }
        plat::post_click(pid, wid, x, y, button, clicks, interval_ms, bounds, &[], use_phys)?;
        if let Ok(mut st) = self.state.lock() {
            st.virtual_cursor = (x, y);
        }
        self.post_action_pause();
        Ok(())
    }

    pub fn double_click(&self, x: f64, y: f64) -> Result<(), String> {
        self.click(x, y, "left", 2, 70)
    }

    pub fn right_click(&self, x: f64, y: f64) -> Result<(), String> {
        self.click(x, y, "right", 1, 70)
    }

    pub fn drag_to(
        &self,
        x: f64,
        y: f64,
        duration_sec: f64,
        button: &str,
    ) -> Result<(), String> {
        self.drag_to_ex(x, y, duration_sec, button, &[], false)
    }

    pub fn drag_to_ex(
        &self,
        x: f64,
        y: f64,
        duration_sec: f64,
        button: &str,
        modifiers: &[String],
        straight: bool,
    ) -> Result<(), String> {
        self.check_failsafe()?;
        let (use_phys, _, _, _) = self.settings();
        let start = self
            .state
            .lock()
            .map(|s| s.virtual_cursor)
            .unwrap_or((x, y));
        let target_win = self.window_at_point(start.0, start.1).or_else(|| self.window_at_point(x, y));
        if target_win.is_none() && !use_phys {
            return Err(format!(
                "No target application window found along drag to ({x:.0}, {y:.0}); specify 'app' so the background virtual cursor never moves the physical mouse."
            ));
        }
        let (pid, wid, bounds, owner) = match &target_win {
            Some(w) => (w.pid, w.window_id, Some(w.bounds), Some(w.owner.as_str())),
            None => (0, 0, None, None),
        };
        let label = if modifiers.is_empty() {
            "拖拽".to_string()
        } else {
            format!("{}+拖拽", modifiers.join("+"))
        };
        with_held_keys(pid, wid, modifiers, use_phys, || {
            plat::post_mouse_down_up(pid, wid, start.0, start.1, button, true, modifiers, use_phys)?;
            let res = self.glide_between(
                start,
                (x, y),
                bounds,
                pid,
                wid,
                owner,
                true,
                button,
                duration_sec.max(0.18),
                true,
                straight,
                modifiers,
                use_phys,
                Some(&label),
            );
            let _ = plat::post_mouse_down_up(pid, wid, x, y, button, false, modifiers, use_phys);
            res
        })?;
        if let Ok(mut st) = self.state.lock() {
            st.virtual_cursor = (x, y);
        }
        self.post_action_pause();
        Ok(())
    }

    pub fn draw_strokes(
        &self,
        strokes: &[Vec<(f64, f64)>],
        duration_sec: f64,
        button: &str,
        modifiers: &[String],
        physical_override: Option<bool>,
    ) -> Result<usize, String> {
        if strokes.is_empty() {
            return Err("draw_strokes requires at least one stroke".into());
        }
        self.check_failsafe()?;
        let (default_phys, _, _, _) = self.settings();
        let use_phys = physical_override
            .map(|b| b && physical_mouse_allowed_by_env())
            .unwrap_or(default_phys);
        let restore_phys = if use_phys && !default_phys {
            Some(plat::physical_position())
        } else {
            None
        };

        let target_win = strokes
            .iter()
            .flat_map(|s| s.iter())
            .find_map(|&(x, y)| self.window_at_point(x, y));
        if target_win.is_none() && !use_phys {
            return Err("No target application window found at drawing coordinates; pass 'app' to desktop_draw so the background virtual cursor stays inside the target window without moving the physical mouse.".into());
        }
        let (pid, wid, bounds, owner) = match &target_win {
            Some(w) => (w.pid, w.window_id, Some(w.bounds), Some(w.owner.as_str())),
            None => (0, 0, None, None),
        };

        let res = self.execute_strokes_in_coords(
            strokes,
            bounds,
            pid,
            wid,
            owner,
            duration_sec,
            button,
            modifiers,
            use_phys,
        );

        if let Some(orig) = restore_phys {
            thread::sleep(Duration::from_millis(25));
            let _ = plat::post_move(0, 0, orig.x as f64, orig.y as f64, false, "left", &[], true);
        }

        if let Ok((_, last_xy)) = &res {
            if let Ok(mut st) = self.state.lock() {
                st.virtual_cursor = *last_xy;
            }
        }
        self.post_action_pause();
        res.map(|(samples, _)| samples)
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_strokes_in_coords(
        &self,
        strokes: &[Vec<(f64, f64)>],
        clamp_bounds: Option<Bounds>,
        pid: u32,
        wid: u64,
        owner: Option<&str>,
        duration_sec: f64,
        button: &str,
        modifiers: &[String],
        use_phys: bool,
    ) -> Result<(usize, (f64, f64)), String> {
        let mut total_samples = 0usize;
        let mut last_pt = (0.0, 0.0);
        let per_stroke_dur = (duration_sec.clamp(0.08, 8.0)) / (strokes.len().max(1) as f64);
        let label = if modifiers.is_empty() {
            "绘制路径".to_string()
        } else {
            format!("{}+绘制", modifiers.join("+"))
        };

        with_held_keys(pid, wid, modifiers, use_phys, || {
            for (s_idx, stroke) in strokes.iter().enumerate() {
                if stroke.is_empty() {
                    continue;
                }
                self.check_failsafe()?;
                let mapped: Vec<(f64, f64)> = stroke
                    .iter()
                    .map(|&(x, y)| match clamp_bounds {
                        Some(b) => b.clamp_point(x, y),
                        None => (x, y),
                    })
                    .collect();
                let p0 = mapped[0];
                last_pt = p0;

                if mapped.len() == 1 {
                    if self.hud.is_enabled() {
                        self.hud.click(
                            p0.0,
                            p0.1,
                            button,
                            1,
                            owner,
                            Some(&label),
                            clamp_bounds,
                            if wid > 0 { Some(wid) } else { None },
                            if pid > 0 { Some(pid) } else { None },
                        );
                    }
                    plat::post_click(pid, wid, p0.0, p0.1, button, 1, 50, clamp_bounds, modifiers, use_phys)?;
                    total_samples += 1;
                    continue;
                }

                // Move cleanly to start vertex before pressing pen down
                if self.hud.is_enabled() {
                    self.hud.cursor(
                        p0.0,
                        p0.1,
                        false,
                        owner,
                        Some("准备落笔"),
                        clamp_bounds,
                        if wid > 0 { Some(wid) } else { None },
                        if pid > 0 { Some(pid) } else { None },
                    );
                }
                plat::post_move(pid, wid, p0.0, p0.1, false, button, modifiers, use_phys)?;
                thread::sleep(Duration::from_millis(18));

                // Press down at start vertex
                plat::post_mouse_down_up(pid, wid, p0.0, p0.1, button, true, modifiers, use_phys)?;
                thread::sleep(Duration::from_millis(18));

                // Measure total geometric length for proportional timing
                let mut total_len = 0.0f64;
                for seg in mapped.windows(2) {
                    let dx = seg[1].0 - seg[0].0;
                    let dy = seg[1].1 - seg[0].1;
                    total_len += (dx * dx + dy * dy).sqrt();
                }
                let total_len = total_len.max(1.0);

                let stroke_res: Result<(), String> = (|| {
                    let mut since_check = 0usize;
                    for seg in mapped.windows(2) {
                        let a = seg[0];
                        let b = seg[1];
                        let dx = b.0 - a.0;
                        let dy = b.1 - a.1;
                        let seg_len = (dx * dx + dy * dy).sqrt();
                        if seg_len < 0.5 {
                            continue;
                        }
                        let steps = ((seg_len / 9.0).round() as usize).clamp(2, 40);
                        let seg_dur = per_stroke_dur * (seg_len / total_len);
                        let sleep_ms = ((seg_dur * 1000.0) / (steps as f64))
                            .round()
                            .clamp(4.0, 16.0) as u64;

                        for i in 1..=steps {
                            since_check += 1;
                            if since_check >= 8 {
                                self.check_failsafe()?;
                                since_check = 0;
                            }
                            let t = (i as f64) / (steps as f64);
                            let px = a.0 + dx * t;
                            let py = a.1 + dy * t;
                            let (cx, cy) = match clamp_bounds {
                                Some(bnd) => bnd.clamp_point(px, py),
                                None => (px, py),
                            };
                            if self.hud.is_enabled() {
                                self.hud.cursor(
                                    cx,
                                    cy,
                                    true,
                                    owner,
                                    Some(&label),
                                    clamp_bounds,
                                    if wid > 0 { Some(wid) } else { None },
                                    if pid > 0 { Some(pid) } else { None },
                                );
                            }
                            plat::post_move(pid, wid, cx, cy, true, button, modifiers, use_phys)?;
                            total_samples += 1;
                            last_pt = (cx, cy);
                            thread::sleep(Duration::from_millis(sleep_ms));
                        }
                    }
                    Ok(())
                })();

                thread::sleep(Duration::from_millis(16));
                let _ = plat::post_mouse_down_up(
                    pid,
                    wid,
                    last_pt.0,
                    last_pt.1,
                    button,
                    false,
                    modifiers,
                    use_phys,
                );
                stroke_res?;
                if s_idx + 1 < strokes.len() {
                    thread::sleep(Duration::from_millis(24));
                }
            }
            Ok((total_samples, last_pt))
        })
    }

    pub fn scroll(&self, clicks: i32, horizontal: i32, x: Option<f64>, y: Option<f64>) -> Result<(), String> {
        self.scroll_ex(clicks, horizontal, x, y, &[])
    }

    pub fn scroll_ex(
        &self,
        clicks: i32,
        horizontal: i32,
        x: Option<f64>,
        y: Option<f64>,
        modifiers: &[String],
    ) -> Result<(), String> {
        self.check_failsafe()?;
        let (use_phys, _, _, _) = self.settings();
        let cur = self.state.lock().map(|s| s.virtual_cursor).unwrap_or((0.0, 0.0));
        let (gx, gy) = (x.unwrap_or(cur.0), y.unwrap_or(cur.1));
        let target_win = self.window_at_point(gx, gy);
        if target_win.is_none() && !use_phys {
            return Err(format!(
                "No target application window found at ({gx:.0}, {gy:.0}); specify 'app' so scroll never hijacks the physical mouse."
            ));
        }
        let (pid, wid, bounds, owner) = match &target_win {
            Some(w) => (w.pid, w.window_id, Some(w.bounds), Some(w.owner.as_str())),
            None => (0, 0, None, None),
        };
        if self.hud.is_enabled() {
            let act = if modifiers.is_empty() {
                format!("滚动 {clicks}")
            } else {
                format!("{}+滚动 {clicks}", modifiers.join("+"))
            };
            self.hud.action(
                &act,
                owner,
                bounds,
                if wid > 0 { Some(wid) } else { None },
                if pid > 0 { Some(pid) } else { None },
            );
        }
        with_held_keys(pid, wid, modifiers, use_phys, || {
            plat::post_scroll(pid, wid, gx, gy, clicks, horizontal, modifiers, use_phys)
        })?;
        self.post_action_pause();
        Ok(())
    }

    pub fn key_down(&self, key: &str) -> Result<(), String> {
        self.check_failsafe()?;
        let (use_phys, _, _, _) = self.settings();
        let (pid, wid) = self.front_target_ids();
        plat::post_key_hold(pid, wid, key, true, use_phys)
    }

    pub fn key_up(&self, key: &str) -> Result<(), String> {
        let (use_phys, _, _, _) = self.settings();
        let (pid, wid) = self.front_target_ids();
        plat::post_key_hold(pid, wid, key, false, use_phys)
    }

    pub fn write(&self, text: &str, interval_ms: u64) -> Result<(), String> {
        self.check_failsafe()?;
        let (use_phys, _, _, _) = self.settings();
        let (pid, wid) = self.front_target_ids();
        plat::post_write_text(pid, wid, text, interval_ms, None, use_phys)?;
        self.post_action_pause();
        Ok(())
    }

    pub fn paste_text(&self, text: &str) -> Result<(), String> {
        self.check_failsafe()?;
        let (use_phys, _, _, _) = self.settings();
        let (pid, wid) = self.front_target_ids();
        plat::post_paste_text(pid, wid, text, None, use_phys)?;
        self.post_action_pause();
        Ok(())
    }

    pub fn press(&self, key: &str, presses: u32, interval_ms: u64) -> Result<(), String> {
        self.check_failsafe()?;
        let (use_phys, _, _, _) = self.settings();
        let (pid, wid) = self.front_target_ids();
        plat::post_key_press(pid, wid, key, presses, interval_ms, use_phys)?;
        self.post_action_pause();
        Ok(())
    }

    pub fn hotkey(&self, keys: &[String]) -> Result<(), String> {
        self.check_failsafe()?;
        let (use_phys, _, _, _) = self.settings();
        let (pid, wid) = self.front_target_ids();
        plat::post_hotkey(pid, wid, keys, use_phys)?;
        self.post_action_pause();
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn glide_between(
        &self,
        start: (f64, f64),
        end: (f64, f64),
        clamp_bounds: Option<Bounds>,
        pid: u32,
        window_id: u64,
        owner: Option<&str>,
        dragging: bool,
        button: &str,
        duration_sec: f64,
        smooth: bool,
        straight: bool,
        modifiers: &[String],
        use_phys: bool,
        action_label: Option<&str>,
    ) -> Result<(), String> {
        let (sx, sy) = match clamp_bounds {
            Some(b) => b.clamp_point(start.0, start.1),
            None => start,
        };
        let (ex, ey) = match clamp_bounds {
            Some(b) => b.clamp_point(end.0, end.1),
            None => end,
        };

        let dx = ex - sx;
        let dy = ey - sy;
        let dist = (dx * dx + dy * dy).sqrt();

        if !smooth || dist < 5.0 {
            if self.hud.is_enabled() {
                self.hud.cursor(
                    ex,
                    ey,
                    dragging,
                    owner,
                    action_label,
                    clamp_bounds,
                    if window_id > 0 { Some(window_id) } else { None },
                    if pid > 0 { Some(pid) } else { None },
                );
            }
            if dragging || use_phys {
                plat::post_move(pid, window_id, ex, ey, dragging, button, modifiers, use_phys)?;
            }
            return Ok(());
        }

        let steps = if straight {
            ((dist / 10.0).round() as usize).clamp(4, 60)
        } else {
            ((dist / 22.0).round() as usize).clamp(6, 20)
        };
        let dur = duration_sec.clamp(0.08, 1.5);
        let sleep_ms = ((dur * 1000.0) / (steps as f64)).round().clamp(5.0, 22.0) as u64;

        let arc_mag = if straight { 0.0 } else { (dist * 0.045).min(18.0) };
        let (nx, ny) = (-dy / dist, dx / dist);

        for i in 1..=steps {
            let t = (i as f64) / (steps as f64);
            let ease = if straight { t } else { t * t * (3.0 - 2.0 * t) };
            let arc = if straight {
                0.0
            } else {
                (std::f64::consts::PI * t).sin() * arc_mag
            };
            let raw_x = sx + dx * ease + nx * arc;
            let raw_y = sy + dy * ease + ny * arc;
            let (px, py) = match clamp_bounds {
                Some(b) => b.clamp_point(raw_x, raw_y),
                None => (raw_x, raw_y),
            };
            if self.hud.is_enabled() {
                self.hud.cursor(
                    px,
                    py,
                    dragging,
                    owner,
                    action_label,
                    clamp_bounds,
                    if window_id > 0 { Some(window_id) } else { None },
                    if pid > 0 { Some(pid) } else { None },
                );
            }
            if dragging || use_phys {
                plat::post_move(pid, window_id, px, py, dragging, button, modifiers, use_phys)?;
            }
            if i < steps {
                thread::sleep(Duration::from_millis(sleep_ms));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// AppTarget: Window-scoped background controller
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct AppTarget {
    pub desktop: Arc<DesktopController>,
    pub query_name: String,
    pub window_id: u64,
    pub pid: u32,
    pub owner: String,
    pub title: String,
    pub bounds: Bounds,
    pub z_index: i32,
    pub occluded: bool,
    pub last_shot_size: Option<(u32, u32)>,
    pub last_elements: Vec<UiElement>,
    pub last_obs_image: Option<RgbaImage>,
}

impl AppTarget {
    pub fn from_window(desktop: Arc<DesktopController>, query_name: String, info: WindowInfo) -> Self {
        Self {
            desktop,
            query_name,
            window_id: info.window_id,
            pid: info.pid,
            owner: info.owner,
            title: info.title,
            bounds: info.bounds,
            z_index: info.z_index,
            occluded: info.occluded,
            last_shot_size: None,
            last_elements: Vec::new(),
            last_obs_image: None,
        }
    }

    pub fn info(&self) -> WindowInfo {
        WindowInfo {
            window_id: self.window_id,
            owner: self.owner.clone(),
            pid: self.pid,
            title: self.title.clone(),
            layer: 0,
            bounds: self.bounds,
            z_index: self.z_index,
            occluded: self.occluded,
        }
    }

    pub fn refresh(&mut self) -> Result<WindowInfo, String> {
        let wins = self.desktop.list_windows(true);
        let found = wins
            .iter()
            .find(|w| w.window_id == self.window_id)
            .cloned()
            .or_else(|| self.desktop.resolve_app_window(&self.query_name))
            .or_else(|| self.desktop.resolve_app_window(&self.owner));
        let info = found.ok_or_else(|| format!("Window no longer found for {}", self.owner))?;
        self.window_id = info.window_id;
        self.pid = info.pid;
        self.owner = info.owner.clone();
        self.title = info.title.clone();
        self.bounds = info.bounds;
        self.z_index = info.z_index;
        self.occluded = info.occluded;
        Ok(info)
    }

    fn local_to_screen(&self, lx: f64, ly: f64) -> (f64, f64) {
        let gx = (self.bounds.x as f64) + lx;
        let gy = (self.bounds.y as f64) + ly;
        self.bounds.clamp_point(gx, gy)
    }

    fn current_cursor_in_window(&self) -> (f64, f64) {
        if let Ok(st) = self.desktop.state.lock() {
            if let Some(&(cx, cy)) = st.window_cursors.get(&self.window_id) {
                return self.bounds.clamp_point(cx, cy);
            }
        }
        let cx = (self.bounds.x as f64) + (self.bounds.width as f64) * 0.5;
        let cy = (self.bounds.y as f64) + (self.bounds.height as f64) * 0.5;
        self.bounds.clamp_point(cx, cy)
    }

    fn save_cursor_in_window(&self, gx: f64, gy: f64) {
        if let Ok(mut st) = self.desktop.state.lock() {
            st.window_cursors.insert(self.window_id, (gx, gy));
            st.virtual_cursor = (gx, gy);
        }
    }

    pub fn screenshot(&mut self) -> Result<RgbaImage, String> {
        let _ = self.refresh();
        let img = plat::screenshot_window(self.window_id)?;
        self.last_shot_size = Some((img.width(), img.height()));
        Ok(img)
    }

    pub fn elements(&mut self, max_elements: usize, include_static_text: bool) -> Vec<UiElement> {
        let _ = self.refresh();
        let elems = plat::scan_window_elements(
            self.pid,
            self.window_id,
            self.bounds,
            max_elements,
            include_static_text,
        );
        self.last_elements = elems.clone();
        elems
    }

    pub fn inspect_ui(
        &mut self,
        max_elements: usize,
        include_static_text: bool,
        include_ocr: bool,
    ) -> Result<InspectResult, String> {
        let win = self.refresh()?;
        let elems = plat::scan_window_elements(
            self.pid,
            self.window_id,
            self.bounds,
            max_elements,
            include_static_text,
        );
        self.last_elements = elems.clone();
        let mut summary = format!(
            "Window: {} (wid={}, pid={}, {}x{} @ {},{})\n{}",
            win.owner,
            win.window_id,
            win.pid,
            win.bounds.width,
            win.bounds.height,
            win.bounds.x,
            win.bounds.y,
            format_elements_table(&elems, max_elements)
        );
        let mut ocr_lines = Vec::new();
        if include_ocr || elems.is_empty() {
            if let Ok(img) = self.screenshot() {
                ocr_lines = plat::ocr_image(&img, Some((self.bounds.width, self.bounds.height)));
                if !ocr_lines.is_empty() {
                    summary.push_str("\n--- Native OCR ---\n");
                    for ln in ocr_lines.iter().take(40) {
                        summary.push_str(&format!(
                            "\"{}\" @({},{}) [{}x{}]\n",
                            ln.text, ln.center.x, ln.center.y, ln.bounds.width, ln.bounds.height
                        ));
                    }
                }
            }
        }
        Ok(InspectResult {
            window: win,
            element_count: elems.len(),
            elements: elems,
            summary,
            ocr_lines,
        })
    }

    fn search_elements_for_text(
        &self,
        elements: &[UiElement],
        query: &str,
        match_mode: &str,
        fuzzy: bool,
    ) -> Vec<TextMatch> {
        let queries: Vec<&str> = query
            .split('|')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if queries.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<(f64, bool, TextMatch)> = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for &q_raw in &queries {
            let q_norm = normalize_text(q_raw);
            if q_norm.is_empty() {
                continue;
            }
            let q_trim = q_raw.trim();
            for el in elements {
                let is_actionable = el.role != "Text";
                let label_trim = el.label.trim();
                let val_trim = el.value.trim();
                let label_norm = normalize_text(label_trim);
                let val_norm = normalize_text(val_trim);

                let mut score = 0.0f64;
                let mut matched_text = String::new();

                if !label_norm.is_empty() {
                    if label_norm == q_norm || label_trim.eq_ignore_ascii_case(q_trim) {
                        score = 1.0;
                        matched_text = label_trim.to_string();
                    } else if match_mode != "exact" && label_norm.contains(&q_norm) {
                        let ratio = (q_norm.chars().count() as f64)
                            / (label_norm.chars().count().max(1) as f64);
                        score = 0.85 + 0.12 * ratio;
                        matched_text = label_trim.to_string();
                    }
                }

                if score == 0.0 && !val_norm.is_empty() {
                    if val_norm == q_norm || val_trim.eq_ignore_ascii_case(q_trim) {
                        score = 0.96;
                        matched_text = val_trim.to_string();
                    } else if match_mode != "exact" && val_norm.contains(&q_norm) {
                        let ratio = (q_norm.chars().count() as f64)
                            / (val_norm.chars().count().max(1) as f64);
                        score = 0.80 + 0.12 * ratio;
                        matched_text = val_trim.to_string();
                    }
                }

                if score == 0.0 && fuzzy && q_norm.chars().count() >= 3 {
                    let cand = if !label_norm.is_empty() {
                        &label_norm
                    } else {
                        &val_norm
                    };
                    if !cand.is_empty() {
                        let sim = fuzzy_similarity(&q_norm, cand);
                        if sim >= 0.72 {
                            score = sim * 0.82;
                            matched_text = if !label_trim.is_empty() {
                                label_trim.to_string()
                            } else {
                                val_trim.to_string()
                            };
                        }
                    }
                }

                if score > 0.0 && seen.insert(el.id) {
                    hits.push((
                        score,
                        is_actionable,
                        TextMatch {
                            index: 0,
                            text: if !el.label.is_empty() {
                                el.label.clone()
                            } else {
                                el.value.clone()
                            },
                            matched: matched_text,
                            query: q_raw.to_string(),
                            source: "ax".into(),
                            role: el.role.clone(),
                            element_id: el.id,
                            score: (score * 1000.0).round() / 1000.0,
                            bounds: el.bounds,
                            center: el.center,
                            screen_center: el.screen_center,
                        },
                    ));
                }
            }
        }

        // Prefer higher score, then actionable controls (Button etc.) over static Text, then top-to-bottom.
        hits.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| (a.2.bounds.y / 14).cmp(&(b.2.bounds.y / 14)))
                .then_with(|| a.2.bounds.x.cmp(&b.2.bounds.x))
        });

        hits.into_iter()
            .enumerate()
            .map(|(i, (_, _, mut m))| {
                m.index = i;
                m
            })
            .collect()
    }

    pub fn find_text(
        &mut self,
        query: &str,
        match_mode: &str,
        fuzzy: bool,
        use_ocr: bool,
    ) -> Result<Vec<TextMatch>, String> {
        let _ = self.refresh();

        // Stage 1: Zero-screenshot AX / UIA tree (skipped for known 0-AX canvas windows)
        if !plat::is_zero_ax_window(self.window_id) {
            let elems = plat::scan_window_elements(self.pid, self.window_id, self.bounds, 160, true);
            self.last_elements = elems.clone();
            let ax_hits = self.search_elements_for_text(&elems, query, match_mode, fuzzy);
            if !ax_hits.is_empty() {
                return Ok(ax_hits);
            }
        }

        if !use_ocr {
            return Ok(Vec::new());
        }

        // Stage 2: In-memory background window capture + native offline OCR
        let img = self.screenshot()?;
        let mut ocr_hits = plat::find_text_in_image(
            &img,
            query,
            match_mode,
            fuzzy,
            Some((self.bounds.width, self.bounds.height)),
        );
        for (idx, m) in ocr_hits.iter_mut().enumerate() {
            m.index = idx;
            m.screen_center = Point {
                x: self.bounds.x + m.center.x,
                y: self.bounds.y + m.center.y,
            };
        }
        Ok(ocr_hits)
    }

    pub fn click_text(
        &mut self,
        query: &str,
        button: &str,
        clicks: u32,
        occurrence: usize,
        match_mode: &str,
        fuzzy: bool,
        use_ocr: bool,
    ) -> Result<TextMatch, String> {
        let hits = self.find_text(query, match_mode, fuzzy, use_ocr)?;
        if hits.is_empty() {
            return Err(format!(
                "Text \"{query}\" not found in window \"{}\" (wid={})",
                self.owner, self.window_id
            ));
        }
        let chosen = hits
            .get(occurrence)
            .cloned()
            .unwrap_or_else(|| hits[0].clone());
        let label = format!("点击「{}」", chosen.matched);
        self.click_internal(
            chosen.center.x as f64,
            chosen.center.y as f64,
            button,
            clicks,
            70,
            Some(&label),
        )?;
        Ok(chosen)
    }

    pub fn wait_text(
        &mut self,
        query: &str,
        timeout_sec: f64,
        poll_sec: f64,
        match_mode: &str,
        fuzzy: bool,
        use_ocr: bool,
    ) -> Result<TextMatch, String> {
        let deadline = Instant::now() + Duration::from_secs_f64(timeout_sec.max(0.1));
        let poll = Duration::from_secs_f64(poll_sec.clamp(0.08, 2.0));
        loop {
            let hits = self.find_text(query, match_mode, fuzzy, use_ocr)?;
            if let Some(first) = hits.into_iter().next() {
                return Ok(first);
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "Timed out after {:.1}s waiting for text \"{query}\" in {}",
                    timeout_sec, self.owner
                ));
            }
            thread::sleep(poll);
        }
    }

    pub fn click_element(
        &mut self,
        element_id: usize,
        button: &str,
        clicks: u32,
    ) -> Result<UiElement, String> {
        if self.last_elements.is_empty() {
            let _ = self.elements(160, true);
        }
        let el = self
            .last_elements
            .iter()
            .find(|e| e.id == element_id)
            .cloned()
            .ok_or_else(|| format!("UI element [{element_id}] not found in {}", self.owner))?;
        let label = if el.label.is_empty() {
            format!("点击 [{}] {}", el.id, el.role)
        } else {
            format!("点击 [{}] {}", el.id, el.label)
        };
        self.click_internal(
            el.center.x as f64,
            el.center.y as f64,
            button,
            clicks,
            70,
            Some(&label),
        )?;
        Ok(el)
    }

    pub fn wait_change(
        &mut self,
        baseline: Option<&RgbaImage>,
        timeout_sec: f64,
        threshold: f64,
        poll_sec: f64,
    ) -> Result<(bool, f64, RgbaImage), String> {
        let base_owned = match baseline {
            Some(b) => b.clone(),
            None => self.screenshot()?,
        };
        let deadline = Instant::now() + Duration::from_secs_f64(timeout_sec.max(0.1));
        let poll = Duration::from_secs_f64(poll_sec.clamp(0.08, 1.0));
        loop {
            thread::sleep(poll);
            let cur = self.screenshot()?;
            let diff = compute_frame_diff(&base_owned, &cur);
            if diff >= threshold {
                return Ok((true, diff, cur));
            }
            if Instant::now() >= deadline {
                return Ok((false, diff, cur));
            }
        }
    }

    pub fn wait_stable(
        &mut self,
        stable_sec: f64,
        timeout_sec: f64,
        threshold: f64,
        poll_sec: f64,
    ) -> Result<(bool, RgbaImage), String> {
        let deadline = Instant::now() + Duration::from_secs_f64(timeout_sec.max(0.2));
        let poll = Duration::from_secs_f64(poll_sec.clamp(0.08, 0.5));
        let mut prev = self.screenshot()?;
        let mut stable_since = Instant::now();
        loop {
            thread::sleep(poll);
            let cur = self.screenshot()?;
            let diff = compute_frame_diff(&prev, &cur);
            if diff <= threshold {
                if stable_since.elapsed().as_secs_f64() >= stable_sec {
                    return Ok((true, cur));
                }
            } else {
                stable_since = Instant::now();
            }
            prev = cur;
            if Instant::now() >= deadline {
                return Ok((false, prev));
            }
        }
    }

    pub fn find_icon(
        &mut self,
        template_path: &std::path::Path,
        threshold: f64,
        max_matches: usize,
    ) -> Result<Vec<IconMatch>, String> {
        let needle = load_rgba_from_path(template_path)?;
        let hay = self.screenshot()?;
        let (sx, sy) = crate::vision_tools::compute_downscale_factors(
            (hay.width(), hay.height()),
            Some((self.bounds.width, self.bounds.height)),
        );
        let mut matches = find_icon_template(&hay, &needle, threshold, max_matches);
        for m in &mut matches {
            m.bounds.x = ((m.bounds.x as f64) * sx).round() as i32;
            m.bounds.y = ((m.bounds.y as f64) * sy).round() as i32;
            m.bounds.width = (((m.bounds.width as f64) * sx).round() as i32).max(1);
            m.bounds.height = (((m.bounds.height as f64) * sy).round() as i32).max(1);
            m.center.x = m.bounds.x + m.bounds.width / 2;
            m.center.y = m.bounds.y + m.bounds.height / 2;
        }
        Ok(matches)
    }

    pub fn click_icon(
        &mut self,
        template_path: &std::path::Path,
        threshold: f64,
        button: &str,
        clicks: u32,
    ) -> Result<IconMatch, String> {
        let matches = self.find_icon(template_path, threshold, 3)?;
        let first = matches
            .into_iter()
            .next()
            .ok_or_else(|| format!("Icon template not found in {}", self.owner))?;
        self.click_internal(
            first.center.x as f64,
            first.center.y as f64,
            button,
            clicks,
            70,
            Some("点击图标"),
        )?;
        Ok(first)
    }

    pub fn observe(
        &mut self,
        annotate_som: bool,
        skip_if_unchanged: bool,
        diff_threshold: f64,
    ) -> Result<ObserveResult, String> {
        let img = self.screenshot()?;
        let mut changed = true;
        let mut diff_pct = 100.0;
        if let Some(ref prev) = self.last_obs_image {
            diff_pct = compute_frame_diff(prev, &img);
            if skip_if_unchanged && diff_pct <= diff_threshold {
                changed = false;
            }
        }
        if changed {
            self.last_obs_image = Some(img.clone());
        }
        let elems = self.elements(120, false);
        let summary = format_elements_table(&elems, 80);
        let out_img = if !changed {
            None
        } else if annotate_som && !elems.is_empty() {
            Some(draw_set_of_marks(
                &img,
                &elems,
                Some((self.bounds.width, self.bounds.height)),
            ))
        } else {
            Some(img)
        };
        Ok(ObserveResult {
            changed,
            diff_pct,
            image: out_img,
            elements: elems,
            summary,
        })
    }

    pub fn move_to(&mut self, lx: f64, ly: f64, duration_sec: f64) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let (use_phys, smooth, _, _) = self.desktop.settings();
        let start = self.current_cursor_in_window();
        let end = self.local_to_screen(lx, ly);
        self.desktop.glide_between(
            start,
            end,
            Some(self.bounds),
            self.pid,
            self.window_id,
            Some(&self.owner),
            false,
            "left",
            duration_sec,
            smooth,
            false,
            &[],
            use_phys,
            Some("移动光标"),
        )?;
        self.save_cursor_in_window(end.0, end.1);
        Ok(())
    }

    fn click_internal(
        &mut self,
        lx: f64,
        ly: f64,
        button: &str,
        clicks: u32,
        interval_ms: u64,
        action_label: Option<&str>,
    ) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let (use_phys, smooth, _, _) = self.desktop.settings();
        let start = self.current_cursor_in_window();
        let (gx, gy) = self.local_to_screen(lx, ly);
        let act_default = if clicks >= 2 {
            "双击"
        } else if button.eq_ignore_ascii_case("right") {
            "右键"
        } else {
            "点击"
        };
        let label = action_label.unwrap_or(act_default);
        self.desktop.glide_between(
            start,
            (gx, gy),
            Some(self.bounds),
            self.pid,
            self.window_id,
            Some(&self.owner),
            false,
            button,
            0.16,
            smooth,
            false,
            &[],
            use_phys,
            Some(label),
        )?;
        if self.desktop.hud.is_enabled() {
            self.desktop.hud.click(
                gx,
                gy,
                button,
                clicks,
                Some(&self.owner),
                Some(label),
                Some(self.bounds),
                Some(self.window_id),
                Some(self.pid),
            );
        }
        plat::post_click(
            self.pid,
            self.window_id,
            gx,
            gy,
            button,
            clicks,
            interval_ms,
            Some(self.bounds),
            &[],
            use_phys,
        )?;
        self.save_cursor_in_window(gx, gy);
        self.desktop.post_action_pause();
        Ok(())
    }

    pub fn click(
        &mut self,
        lx: f64,
        ly: f64,
        button: &str,
        clicks: u32,
        interval_ms: u64,
    ) -> Result<(), String> {
        self.click_internal(lx, ly, button, clicks, interval_ms, None)
    }

    pub fn double_click(&mut self, lx: f64, ly: f64) -> Result<(), String> {
        self.click_internal(lx, ly, "left", 2, 70, Some("双击"))
    }

    pub fn right_click(&mut self, lx: f64, ly: f64) -> Result<(), String> {
        self.click_internal(lx, ly, "right", 1, 70, Some("右键"))
    }

    pub fn drag_to(
        &mut self,
        lx: f64,
        ly: f64,
        duration_sec: f64,
        button: &str,
    ) -> Result<(), String> {
        self.drag_to_ex(lx, ly, duration_sec, button, &[], false)
    }

    pub fn drag_to_ex(
        &mut self,
        lx: f64,
        ly: f64,
        duration_sec: f64,
        button: &str,
        modifiers: &[String],
        straight: bool,
    ) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let (use_phys, _, _, _) = self.desktop.settings();
        let start = self.current_cursor_in_window();
        let end = self.local_to_screen(lx, ly);
        let label = if modifiers.is_empty() {
            "拖拽".to_string()
        } else {
            format!("{}+拖拽", modifiers.join("+"))
        };
        with_held_keys(self.pid, self.window_id, modifiers, use_phys, || {
            plat::post_mouse_down_up(
                self.pid,
                self.window_id,
                start.0,
                start.1,
                button,
                true,
                modifiers,
                use_phys,
            )?;
            let res = self.desktop.glide_between(
                start,
                end,
                Some(self.bounds),
                self.pid,
                self.window_id,
                Some(&self.owner),
                true,
                button,
                duration_sec.max(0.18),
                true,
                straight,
                modifiers,
                use_phys,
                Some(&label),
            );
            let _ = plat::post_mouse_down_up(
                self.pid,
                self.window_id,
                end.0,
                end.1,
                button,
                false,
                modifiers,
                use_phys,
            );
            res
        })?;
        self.save_cursor_in_window(end.0, end.1);
        self.desktop.post_action_pause();
        Ok(())
    }

    pub fn draw_strokes(
        &mut self,
        local_strokes: &[Vec<(f64, f64)>],
        duration_sec: f64,
        button: &str,
        modifiers: &[String],
        physical_override: Option<bool>,
    ) -> Result<usize, String> {
        if local_strokes.is_empty() {
            return Err("draw_strokes requires at least one stroke".into());
        }
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let (default_phys, _, _, _) = self.desktop.settings();
        let use_phys = physical_override
            .map(|b| b && physical_mouse_allowed_by_env())
            .unwrap_or(default_phys);
        let restore_phys = if use_phys && !default_phys {
            Some(plat::physical_position())
        } else {
            None
        };

        let screen_strokes: Vec<Vec<(f64, f64)>> = local_strokes
            .iter()
            .map(|st| {
                st.iter()
                    .map(|&(lx, ly)| self.local_to_screen(lx, ly))
                    .collect()
            })
            .collect();

        let res = self.desktop.execute_strokes_in_coords(
            &screen_strokes,
            Some(self.bounds),
            self.pid,
            self.window_id,
            Some(&self.owner),
            duration_sec,
            button,
            modifiers,
            use_phys,
        );

        if let Some(orig) = restore_phys {
            thread::sleep(Duration::from_millis(25));
            let _ = plat::post_move(0, 0, orig.x as f64, orig.y as f64, false, "left", &[], true);
        }

        if let Ok((_, last_xy)) = &res {
            self.save_cursor_in_window(last_xy.0, last_xy.1);
        }
        self.desktop.post_action_pause();
        res.map(|(samples, _)| samples)
    }

    pub fn draw_path(
        &mut self,
        points: &[(f64, f64)],
        closed: bool,
        duration_sec: f64,
        button: &str,
        modifiers: &[String],
        physical_override: Option<bool>,
    ) -> Result<usize, String> {
        let mut pts = points.to_vec();
        if closed && pts.len() >= 3 {
            pts.push(pts[0]);
        }
        self.draw_strokes(&[pts], duration_sec, button, modifiers, physical_override)
    }

    pub fn scroll(&mut self, clicks: i32, horizontal: i32, lx: Option<f64>, ly: Option<f64>) -> Result<(), String> {
        self.scroll_ex(clicks, horizontal, lx, ly, &[])
    }

    pub fn scroll_ex(
        &mut self,
        clicks: i32,
        horizontal: i32,
        lx: Option<f64>,
        ly: Option<f64>,
        modifiers: &[String],
    ) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let (use_phys, _, _, _) = self.desktop.settings();
        let (gx, gy) = match (lx, ly) {
            (Some(x), Some(y)) => self.local_to_screen(x, y),
            _ => self.current_cursor_in_window(),
        };
        if self.desktop.hud.is_enabled() {
            let act = if modifiers.is_empty() {
                format!("滚动 {clicks}")
            } else {
                format!("{}+滚动 {clicks}", modifiers.join("+"))
            };
            self.desktop.hud.action(
                &act,
                Some(&self.owner),
                Some(self.bounds),
                Some(self.window_id),
                Some(self.pid),
            );
        }
        with_held_keys(self.pid, self.window_id, modifiers, use_phys, || {
            plat::post_scroll(self.pid, self.window_id, gx, gy, clicks, horizontal, modifiers, use_phys)
        })?;
        self.desktop.post_action_pause();
        Ok(())
    }

    pub fn key_down(&mut self, key: &str) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let (use_phys, _, _, _) = self.desktop.settings();
        plat::post_key_hold(self.pid, self.window_id, key, true, use_phys)
    }

    pub fn key_up(&mut self, key: &str) -> Result<(), String> {
        let _ = self.refresh();
        let (use_phys, _, _, _) = self.desktop.settings();
        plat::post_key_hold(self.pid, self.window_id, key, false, use_phys)
    }

    pub fn write(&mut self, text: &str, interval_ms: u64) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let (use_phys, _, _, _) = self.desktop.settings();
        if self.desktop.hud.is_enabled() {
            let preview: String = text.chars().take(16).collect();
            self.desktop.hud.action(
                &format!("输入 \"{preview}\""),
                Some(&self.owner),
                Some(self.bounds),
                Some(self.window_id),
                Some(self.pid),
            );
        }
        plat::post_write_text(
            self.pid,
            self.window_id,
            text,
            interval_ms,
            Some(self.bounds),
            use_phys,
        )?;
        self.desktop.post_action_pause();
        Ok(())
    }

    pub fn paste_text(&mut self, text: &str) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let (use_phys, _, _, _) = self.desktop.settings();
        if self.desktop.hud.is_enabled() {
            let preview: String = text.chars().take(16).collect();
            self.desktop.hud.action(
                &format!("输入 \"{preview}\""),
                Some(&self.owner),
                Some(self.bounds),
                Some(self.window_id),
                Some(self.pid),
            );
        }
        plat::post_paste_text(self.pid, self.window_id, text, Some(self.bounds), use_phys)?;
        self.desktop.post_action_pause();
        Ok(())
    }

    pub fn press(&mut self, key: &str, presses: u32, interval_ms: u64) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let (use_phys, _, _, _) = self.desktop.settings();
        if self.desktop.hud.is_enabled() {
            self.desktop.hud.action(
                &format!("按键 {key}"),
                Some(&self.owner),
                Some(self.bounds),
                Some(self.window_id),
                Some(self.pid),
            );
        }
        plat::post_key_press(self.pid, self.window_id, key, presses, interval_ms, use_phys)?;
        self.desktop.post_action_pause();
        Ok(())
    }

    pub fn hotkey(&mut self, keys: &[String]) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let (use_phys, _, _, _) = self.desktop.settings();
        if self.desktop.hud.is_enabled() {
            self.desktop.hud.action(
                &format!("快捷键 {}", keys.join("+")),
                Some(&self.owner),
                Some(self.bounds),
                Some(self.window_id),
                Some(self.pid),
            );
        }
        plat::post_hotkey(self.pid, self.window_id, keys, use_phys)?;
        self.desktop.post_action_pause();
        Ok(())
    }

    pub fn activate(&mut self) -> Result<String, String> {
        let out = self.desktop.activate_app(&self.owner)?;
        let _ = self.refresh();
        Ok(out)
    }

    pub fn clear_hud(&self) {
        self.desktop.clear_hud(Some(&self.owner), Some(self.window_id));
    }
}
