use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use image::RgbaImage;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::hud_client::{
    check_and_consume_emergency_stop, current_epoch_ms, read_hud_pid, HudAnnotationItem, HudClient,
};
use crate::refusal::{refusal_err, RefusalCode};
use crate::safety;
use crate::types::{
    ActiveApp, Bounds, FileDialogResult, IconMatch, MenuItemInfo, OcrLine, Permissions, Point,
    ShellOutput, TextMatch, UiElement, WindowInfo,
};
use crate::vision_tools::{
    compute_frame_diff, compute_luma_diff_and_rect, crop_logical_roi, detect_emerging_hotspot,
    draw_set_of_marks, find_icon_template, format_elements_table, fuzzy_similarity,
    load_rgba_from_path, normalize_text,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InspectResult {
    pub window: WindowInfo,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub snapshot_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tree_revision: String,
    pub element_count: usize,
    pub elements: Vec<UiElement>,
    pub summary: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ocr_lines: Vec<OcrLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActResult {
    pub ok: bool,
    pub action: String,
    pub app: String,
    pub window_id: u64,
    pub delivered_via: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub readback_value: Option<String>,
    pub value_verified: bool,
    pub verified_change: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_snapshot_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ui_delta: Option<Value>,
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

    pub fn process_start_stamp(pid: u32) -> Option<(u64, u64)> {
        macos::process_start_stamp(pid)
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

    pub fn activate_window(pid: u32, window_id: u64, bounds: Option<Bounds>) -> bool {
        ax::activate_pid_window(pid, window_id, bounds)
    }

    pub fn list_menus(pid: u32, _window_id: u64) -> Result<Vec<MenuItemInfo>, String> {
        ax::ax_list_menus(pid)
    }

    pub fn click_menu(pid: u32, _window_id: u64, menu_path: &[String]) -> Result<String, String> {
        ax::ax_click_menu(pid, menu_path)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn drive_file_dialog(
        pid: u32,
        window_id: u64,
        target_dir: &str,
        basenames: &[String],
        select_folder: bool,
        save_as: &str,
        confirm: bool,
        confirm_label: Option<&str>,
    ) -> Result<FileDialogResult, String> {
        ax::ax_drive_file_dialog(
            pid,
            window_id,
            target_dir,
            basenames,
            select_folder,
            save_as,
            confirm,
            confirm_label,
        )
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

    pub fn pid_has_window_at(pid: u32, gx: f64, gy: f64) -> bool {
        ax::pid_has_window_at(pid, gx, gy)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn post_move(
        pid: u32,
        window_id: u64,
        bounds: Option<Bounds>,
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
        let click_state = if dragging { 1 } else { 0 };
        if use_physical {
            ax::post_physical_mouse(ev_type, gx, gy, cg_btn, click_state, flags);
        } else if pid == 0 {
            return Err("No target application window resolved (pid=0); specify 'app' so the physical mouse is never hijacked.".into());
        } else {
            ax::post_mouse_to_pid(pid, window_id, bounds, ev_type, gx, gy, cg_btn, click_state, flags);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn post_hover(
        pid: u32,
        window_id: u64,
        bounds: Option<Bounds>,
        gx: f64,
        gy: f64,
        modifiers: &[String],
        use_physical: bool,
    ) -> Result<(), String> {
        let flags = ax::modifiers_to_cg_flags(modifiers);
        if use_physical {
            ax::post_physical_mouse(5, gx, gy, 0, 0, flags);
        } else if pid == 0 {
            return Err("No target application window resolved (pid=0); specify 'app' so the physical mouse is never hijacked.".into());
        } else {
            ax::post_hover_to_pid(pid, window_id, bounds, gx, gy, flags);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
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
        allow_ax_press: bool,
    ) -> Result<(), String> {
        let (down_ev, up_ev, _, cg_btn) = ax::button_event_types(button)?;
        let count = clicks.max(1);
        let flags = ax::modifiers_to_cg_flags(modifiers);

        if !use_physical {
            if pid == 0 {
                return Err("No target application window resolved (pid=0); specify 'app' so the physical mouse is never hijacked.".into());
            }
            if flags == 0
                && allow_ax_press
                && ax::ax_click_in_window(pid, window_id, gx, gy, button, count, bounds)
            {
                return Ok(());
            }
            ax::post_mouse_to_pid(pid, window_id, bounds, 5, gx, gy, cg_btn, 0, flags);
            thread::sleep(Duration::from_millis(5));
            for i in 0..count {
                let state = (i + 1) as i64;
                ax::post_mouse_to_pid(pid, window_id, bounds, down_ev, gx, gy, cg_btn, state, flags);
                thread::sleep(Duration::from_millis(16));
                ax::post_mouse_to_pid(pid, window_id, bounds, up_ev, gx, gy, cg_btn, state, flags);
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

    #[allow(clippy::too_many_arguments)]
    pub fn post_mouse_down_up(
        pid: u32,
        window_id: u64,
        bounds: Option<Bounds>,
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
            ax::post_mouse_to_pid(pid, window_id, bounds, ev, gx, gy, cg_btn, 1, flags);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn post_scroll(
        pid: u32,
        window_id: u64,
        bounds: Option<Bounds>,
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
            ax::post_scroll_to_pid(pid, window_id, bounds, gx, gy, clicks, horizontal, flags);
        }
        Ok(())
    }

    pub fn post_key_hold(
        pid: u32,
        window_id: u64,
        key: &str,
        down: bool,
        use_physical: bool,
    ) -> Result<(), String> {
        if !use_physical && down {
            ax::ensure_background_key_target_safe(pid, window_id)?;
        }
        ax::post_key_hold(pid, key, down, 0, use_physical)
    }

    pub fn post_key_press(
        pid: u32,
        window_id: u64,
        key: &str,
        presses: u32,
        interval_ms: u64,
        use_physical: bool,
    ) -> Result<(), String> {
        if !use_physical && pid == 0 {
            return Err("No target application window resolved (pid=0); specify 'app' so the physical keyboard is never hijacked.".into());
        }
        if !use_physical {
            ax::ensure_background_key_target_safe(pid, window_id)?;
        }
        let (code, layer_flags) = ax::resolve_key_stroke(key)
            .ok_or_else(|| format!("Unsupported key name on macOS: {key}"))?;
        let flags = layer_flags | ax::modifier_flag_for_name(key).unwrap_or(0);
        for i in 0..presses.max(1) {
            if use_physical {
                ax::post_physical_key(code, true, flags, None);
                thread::sleep(Duration::from_millis(14));
                ax::post_physical_key(code, false, 0, None);
            } else {
                ax::post_key_to_pid(pid, code, true, flags, None);
                thread::sleep(Duration::from_millis(14));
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
        window_id: u64,
        keys: &[String],
        use_physical: bool,
    ) -> Result<(), String> {
        if keys.is_empty() {
            return Ok(());
        }
        if !use_physical && pid == 0 {
            return Err("No target application window resolved (pid=0); specify 'app' so the physical keyboard is never hijacked.".into());
        }
        if !use_physical {
            ax::ensure_background_key_target_safe(pid, window_id)?;
        }
        let mut flags = 0u64;
        let mut non_mods: Vec<(u16, u64)> = Vec::new();
        let mut mod_codes: Vec<(u16, u64)> = Vec::new();
        for k in keys {
            if let Some(fl) = ax::modifier_flag_for_name(k) {
                flags |= fl;
                if let Some((c, _)) = ax::resolve_key_stroke(k) {
                    mod_codes.push((c, 0));
                }
            } else {
                let (code, layer_fl) = ax::resolve_key_stroke(k)
                    .ok_or_else(|| format!("Unsupported hotkey key on macOS: {k}"))?;
                non_mods.push((code, layer_fl));
            }
        }

        let target_codes = if non_mods.is_empty() {
            mod_codes
        } else {
            non_mods
        };

        for &(code, layer_fl) in &target_codes {
            let eff = flags | layer_fl;
            if use_physical {
                ax::post_physical_key(code, true, eff, None);
                thread::sleep(Duration::from_millis(16));
                ax::post_physical_key(code, false, eff, None);
            } else {
                ax::post_key_to_pid(pid, code, true, eff, None);
                thread::sleep(Duration::from_millis(16));
                ax::post_key_to_pid(pid, code, false, eff, None);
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
            ax::ensure_background_key_target_safe(pid, window_id)?;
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
            return post_write_text(pid, window_id, text, 0, bounds, false);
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

    pub fn act_at_point(
        pid: u32,
        window_id: u64,
        gx: f64,
        gy: f64,
        action: &str,
        value: Option<&str>,
        bounds: Option<Bounds>,
    ) -> Result<(String, Option<String>, bool), String> {
        let out = ax::ax_act_in_window(pid, window_id, gx, gy, action, value, bounds)?;
        Ok((out.delivered_via, out.readback_value, out.value_verified))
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

    pub fn process_start_stamp(pid: u32) -> Option<(u64, u64)> {
        windows::process_start_stamp(pid)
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

    pub fn activate_window(_pid: u32, window_id: u64, _bounds: Option<Bounds>) -> bool {
        windows::activate_window_hwnd(window_id)
    }

    pub fn list_menus(_pid: u32, window_id: u64) -> Result<Vec<MenuItemInfo>, String> {
        windows::list_menus(window_id)
    }

    pub fn click_menu(_pid: u32, window_id: u64, menu_path: &[String]) -> Result<String, String> {
        windows::click_menu(window_id, menu_path)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn drive_file_dialog(
        pid: u32,
        _window_id: u64,
        target_dir: &str,
        basenames: &[String],
        select_folder: bool,
        save_as: &str,
        confirm: bool,
        confirm_label: Option<&str>,
    ) -> Result<FileDialogResult, String> {
        windows::drive_file_dialog(
            pid,
            target_dir,
            basenames,
            select_folder,
            save_as,
            confirm,
            confirm_label,
        )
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

    pub fn pid_has_window_at(_pid: u32, _gx: f64, _gy: f64) -> bool {
        false
    }

    #[allow(clippy::too_many_arguments)]
    pub fn post_move(
        _pid: u32,
        window_id: u64,
        _bounds: Option<Bounds>,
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

    #[allow(clippy::too_many_arguments)]
    pub fn post_hover(
        pid: u32,
        window_id: u64,
        bounds: Option<Bounds>,
        gx: f64,
        gy: f64,
        modifiers: &[String],
        use_physical: bool,
    ) -> Result<(), String> {
        post_move(pid, window_id, bounds, gx, gy, false, "left", modifiers, use_physical)
    }

    #[allow(clippy::too_many_arguments)]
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
        allow_ax_press: bool,
    ) -> Result<(), String> {
        let mk_mods = windows::modifiers_to_mk_flags(modifiers);
        windows::post_click_in_window_ex(
            window_id,
            gx,
            gy,
            button,
            clicks,
            interval_ms,
            mk_mods,
            use_physical,
            allow_ax_press,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn post_mouse_down_up(
        _pid: u32,
        window_id: u64,
        _bounds: Option<Bounds>,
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

    #[allow(clippy::too_many_arguments)]
    pub fn post_scroll(
        _pid: u32,
        window_id: u64,
        _bounds: Option<Bounds>,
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

    pub fn act_at_point(
        _pid: u32,
        window_id: u64,
        gx: f64,
        gy: f64,
        action: &str,
        value: Option<&str>,
        _bounds: Option<Bounds>,
    ) -> Result<(String, Option<String>, bool), String> {
        let out = windows::uia::uia_act_in_window(window_id, gx, gy, action, value)?;
        Ok((out.delivered_via, out.readback_value, out.value_verified))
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

fn ensure_background_right_click_safe(
    pid: u32,
    owner: Option<&str>,
    button: &str,
    use_phys: bool,
) -> Result<(), String> {
    if !use_phys && button.eq_ignore_ascii_case("right") && pid > 0 && plat::active_app().pid != pid {
        let app_label = owner.unwrap_or("target application");
        return Err(format!(
            "Right-click context menu blocked because \"{app_label}\" is running in the background: OS popup context menus render at Topmost level (CGWindowLevel 101 / WS_EX_TOPMOST) over the user's active window. Use native menu bar commands (desktop_menu / click_menu, e.g. ['编辑','删除'] or ['排列','移到最后']), keyboard shortcuts (hotkey / press 'backspace'), or standard left-click instead."
        ));
    }
    Ok(())
}

/// Scoped foreground HID circuit-breaker guard.
///
/// Active ONLY when a caller explicitly opts into foreground mode (`app_bg(name, false)`
/// or `system_dnd=true`). Enforces two real-time circuit breakers:
/// 1. Focus-Loss Guard: immediately aborts with `[REFUSAL:focus_lost]` if active app changes
///    (e.g. user switches to WeChat on a secondary display).
/// 2. User Mouse Intervention Guard: immediately aborts with `[REFUSAL:user_intervention]`
///    if the user moves their physical mouse away from the expected trajectory, and
///    automatically restores the original cursor position on clean completion.
struct ForegroundGuard {
    target_pid: u32,
    target_owner: String,
    saved_cursor: Point,
    prev_expected: Option<Point>,
    last_expected: Option<Point>,
    user_intervened: bool,
    restore_cursor: bool,
}

impl ForegroundGuard {
    fn enter(
        target_pid: u32,
        target_wid: u64,
        bounds: Option<Bounds>,
        owner: &str,
        activate_if_needed: bool,
        restore_cursor: bool,
    ) -> Result<Self, String> {
        let saved_cursor = plat::physical_position();
        if saved_cursor.x <= 4 && saved_cursor.y <= 4 {
            return Err("Emergency fail-safe triggered: physical cursor at top-left corner (<=4, <=4)".into());
        }
        let mut active = plat::active_app();
        if active.pid != target_pid && activate_if_needed {
            let _ = plat::activate_window(target_pid, target_wid, bounds);
            let deadline = Instant::now() + Duration::from_millis(240);
            while Instant::now() < deadline {
                active = plat::active_app();
                if active.pid == target_pid {
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
        }
        if active.pid != target_pid {
            return Err(crate::refusal::refusal_err(
                crate::refusal::RefusalCode::FocusLost,
                format!(
                    "Foreground target \"{owner}\" (pid={target_pid}) does not hold active focus (active app is \"{}\" pid={}); aborted to prevent misdirected input",
                    active.name, active.pid
                ),
                "Bring the target window back to the front or use default background mode",
            ));
        }
        Ok(Self {
            target_pid,
            target_owner: owner.to_string(),
            saved_cursor,
            prev_expected: None,
            last_expected: None,
            user_intervened: false,
            restore_cursor,
        })
    }

    fn check(&mut self) -> Result<(), String> {
        let active = plat::active_app();
        if active.pid != self.target_pid {
            return Err(crate::refusal::refusal_err(
                crate::refusal::RefusalCode::FocusLost,
                format!(
                    "Foreground target \"{}\" (pid={}) lost focus to \"{}\" (pid={}); aborted immediately",
                    self.target_owner, self.target_pid, active.name, active.pid
                ),
                "Keep target window focused during foreground operations or switch to default background mode",
            ));
        }
        let cur = plat::physical_position();
        if cur.x <= 4 && cur.y <= 4 {
            self.user_intervened = true;
            return Err("Emergency fail-safe triggered: physical cursor at top-left corner (<=4, <=4)".into());
        }
        if let Some(exp) = self.last_expected {
            let dist_last = (cur.x - exp.x).abs().max((cur.y - exp.y).abs());
            let dist_prev = self
                .prev_expected
                .map(|p| (cur.x - p.x).abs().max((cur.y - p.y).abs()))
                .unwrap_or(dist_last);
            if dist_last.min(dist_prev) > 36 {
                self.user_intervened = true;
                return Err(crate::refusal::refusal_err(
                    crate::refusal::RefusalCode::UserIntervention,
                    format!(
                        "User physical mouse movement detected during foreground operation (expected ~({},{}), observed ({},{})); aborted immediately",
                        exp.x, exp.y, cur.x, cur.y
                    ),
                    "Keep physical mouse still during foreground drag/click or use default background mode",
                ));
            }
        }
        Ok(())
    }

    fn record_expected(&mut self, gx: f64, gy: f64) {
        self.prev_expected = self.last_expected;
        self.last_expected = Some(Point {
            x: gx.round() as i32,
            y: gy.round() as i32,
        });
    }
}

impl Drop for ForegroundGuard {
    fn drop(&mut self) {
        if self.restore_cursor && !self.user_intervened {
            thread::sleep(Duration::from_millis(25));
            let _ = plat::post_move(
                0,
                0,
                None,
                self.saved_cursor.x as f64,
                self.saved_cursor.y as f64,
                false,
                "left",
                &[],
                true,
            );
        }
    }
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
    bound_target: Option<(u32, u64)>,
}

pub struct DesktopController {
    pub hud: HudClient,
    state: Mutex<DesktopState>,
    op_started_epoch_ms: AtomicU64,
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
                pause_ms: 4,
                virtual_cursor: ((sw as f64) * 0.5, (sh as f64) * 0.5),
                window_cursors: HashMap::new(),
                last_obs_by_key: HashMap::new(),
                bound_target: None,
            }),
            op_started_epoch_ms: AtomicU64::new(current_epoch_ms() as u64),
        })
    }

    /// Snapshot the current wall-clock epoch at the start of an MCP/CLI/batch operation so
    /// a double-Esc press during execution aborts immediately without blocking future tasks.
    pub fn begin_operation(&self) {
        self.op_started_epoch_ms
            .store(current_epoch_ms() as u64, Ordering::Relaxed);
    }

    pub fn process_start_stamp(&self, pid: u32) -> Option<(u64, u64)> {
        plat::process_start_stamp(pid)
    }

    fn remember_bound_target(&self, pid: u32, window_id: u64) {
        if pid == 0 {
            return;
        }
        if let Ok(mut st) = self.state.lock() {
            st.bound_target = Some((pid, window_id));
        }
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
            .unwrap_or((false, true, true, 4))
    }

    pub fn check_failsafe(&self) -> Result<(), String> {
        let (_, _, failsafe, _) = self.settings();
        if !failsafe {
            return Ok(());
        }
        let op_start = self.op_started_epoch_ms.load(Ordering::Relaxed);
        if let Some(reason) = check_and_consume_emergency_stop(op_start.saturating_sub(1200) as u128) {
            return Err(refusal_err(
                RefusalCode::UserIntervention,
                format!("Emergency stop triggered by user ({reason})"),
                "All held keys and drags were rolled back; wait for user instructions before resuming",
            ));
        }
        let pt = plat::physical_position();
        if pt.x <= 4 && pt.y <= 4 {
            return Err(refusal_err(
                RefusalCode::UserIntervention,
                "Emergency fail-safe triggered: physical cursor at top-left corner (<=4, <=4)",
                "Wait for user instructions before resuming",
            ));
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
        let trimmed = app_name.trim();
        let is_url = trimmed.starts_with("http://") || trimmed.starts_with("https://");
        let is_explicit_path = trimmed.ends_with(".app")
            || trimmed.ends_with(".exe")
            || trimmed.contains('/')
            || trimmed.contains('\\');
        let eff_background = background || !physical_mouse_allowed_by_env();
        if eff_background && !is_url && !is_explicit_path {
            if let Some(existing) = self.resolve_app_window(trimmed) {
                self.remember_bound_target(existing.pid, existing.window_id);
                if self.hud.is_enabled() {
                    self.hud.focus_app(
                        &existing.owner,
                        Some(&format!("后台连接 {}", existing.owner)),
                        Some(existing.bounds),
                        Some(existing.window_id),
                        Some(existing.pid),
                    );
                }
                return Ok(Some(existing));
            }
        }
        plat::open_app(app_name, eff_background)?;
        let lookup_key = if is_explicit_path {
            std::path::Path::new(trimmed)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(trimmed)
        } else {
            trimmed
        };
        let deadline = Instant::now() + Duration::from_secs_f64(wait_sec.max(0.0));
        let mut found = None;
        while Instant::now() <= deadline {
            if let Some(win) = self.resolve_app_window(lookup_key) {
                found = Some(win);
                break;
            }
            thread::sleep(Duration::from_millis(120));
        }
        if let Some(ref w) = found {
            self.remember_bound_target(w.pid, w.window_id);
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
        let out = if let Some(w) = self.resolve_app_window(app_name) {
            if plat::activate_window(w.pid, w.window_id, Some(w.bounds)) {
                format!("activated {} (pid={}, wid={})", w.owner, w.pid, w.window_id)
            } else {
                plat::activate_app(app_name)?
            }
        } else {
            plat::activate_app(app_name)?
        };
        thread::sleep(Duration::from_millis(140));
        if let Some(w) = self.resolve_app_window(app_name) {
            self.remember_bound_target(w.pid, w.window_id);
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

    pub fn same_pid_front_modals(&self, target: &WindowInfo) -> Vec<WindowInfo> {
        filter_same_pid_front_modals(target, &self.list_windows(true))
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
        safety::check_terminal_command_safety(command)?;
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

    #[allow(dead_code)]
    pub fn check_frame_unchanged(
        &self,
        key: &str,
        img: &RgbaImage,
        threshold: f64,
    ) -> (bool, f64) {
        let (unchanged, diff, _) = self.check_frame_unchanged_with_rect(key, img, threshold);
        (unchanged, diff)
    }

    pub fn check_frame_unchanged_with_rect(
        &self,
        key: &str,
        img: &RgbaImage,
        threshold: f64,
    ) -> (bool, f64, Option<Bounds>) {
        let Ok(mut st) = self.state.lock() else {
            return (false, 100.0, None);
        };
        if let Some(prev) = st.last_obs_by_key.get(key) {
            let (diff, rect) = compute_luma_diff_and_rect(prev, img, 6);
            if diff <= threshold {
                return (true, diff, rect);
            }
            st.last_obs_by_key.insert(key.to_string(), img.clone());
            return (false, diff, rect);
        }
        st.last_obs_by_key.insert(key.to_string(), img.clone());
        (false, 100.0, None)
    }

    /// Capture a fast, compact native-AX `ui_delta` snapshot immediately after an action
    /// (~8-20ms, zero OCR, zero screenshots) so the LLM immediately receives fresh `snapshot_id`,
    /// blocking popup alerts, and `el_X_Y` tokens without wasting another round-trip on `inspect_ui`.
    pub fn capture_ui_delta(
        &self,
        win: &WindowInfo,
        prev_elements: Option<&[UiElement]>,
    ) -> Option<Value> {
        if win.pid == 0 || win.window_id == 0 || plat::is_zero_ax_window(win.window_id) {
            return None;
        }
        let mut post_els =
            plat::scan_window_elements(win.pid, win.window_id, win.bounds, 64, false);
        let stamp = plat::process_start_stamp(win.pid);
        let (snap_id, rev) =
            crate::snapshot::global_store().record_snapshot_with_stamp(win, stamp, &mut post_els);
        Some(self.build_ui_delta_json(win, &snap_id, &rev, &post_els, prev_elements))
    }

    fn build_ui_delta_json(
        &self,
        win: &WindowInfo,
        snapshot_id: &str,
        tree_revision: &str,
        post_els: &[UiElement],
        prev_elements: Option<&[UiElement]>,
    ) -> Value {
        let front_modals = self.same_pid_front_modals(win);
        let modals: Vec<Value> = front_modals
            .iter()
            .take(3)
            .map(|m| {
                json!({
                    "window_id": m.window_id,
                    "title": m.title,
                    "layer": m.layer,
                    "bounds": m.bounds
                })
            })
            .collect();

        let format_compact = |el: &UiElement| -> String {
            let lbl = el.label.replace('\n', " ").trim().to_string();
            let val = el.value.replace('\n', " ").trim().to_string();
            let mut s = format!("[{}] {}", el.id, el.role);
            if !lbl.is_empty() {
                s.push_str(&format!(" \"{lbl}\""));
            }
            if !val.is_empty() && val != lbl {
                let sv: String = val.chars().take(32).collect();
                s.push_str(&format!(" val=\"{sv}\""));
            }
            s.push_str(&format!(" @({},{})", el.center.x, el.center.y));
            if !el.token.is_empty() {
                s.push_str(&format!(" (token={})", el.token));
            }
            s
        };

        // Auto-penetrate topmost same-PID floating/modal child window (e.g., Export / Save / Sheet
        // dialogs at macOS layer=8 or Windows owned dialogs) so the caller immediately gets live
        // tokens and OCR preview without extra desktop_windows + desktop_inspect_ui turns.
        let active_modal: Option<Value> = front_modals.first().map(|m| {
            let mut m_els = plat::scan_window_elements(m.pid, m.window_id, m.bounds, 32, true);
            let m_stamp = plat::process_start_stamp(m.pid);
            let (m_snap_id, m_rev) = crate::snapshot::global_store()
                .record_snapshot_with_stamp(m, m_stamp, &mut m_els);
            let m_controls: Vec<String> = m_els.iter().take(16).map(format_compact).collect();
            let human_btn_count = m_els
                .iter()
                .filter(|e| {
                    e.role != "Text"
                        && !e.label.is_empty()
                        && !e.label.starts_with("automation")
                        && !e.label.ends_with("Btn")
                })
                .count();
            let mut ocr_preview: Vec<String> = Vec::new();
            if human_btn_count < 4 {
                if let Ok(m_img) = plat::screenshot_window(m.window_id) {
                    let lines = plat::ocr_image(&m_img, Some((m.bounds.width, m.bounds.height)));
                    for line in lines.into_iter().take(16) {
                        let t = line.text.replace('\n', " ").trim().to_string();
                        if !t.is_empty() {
                            ocr_preview.push(format!(
                                "\"{t}\" @({},{})",
                                line.center.x, line.center.y
                            ));
                        }
                    }
                }
            }
            json!({
                "window_id": m.window_id,
                "title": m.title,
                "layer": m.layer,
                "bounds": m.bounds,
                "snapshot_id": m_snap_id,
                "tree_revision": m_rev,
                "element_count": m_els.len(),
                "controls": m_controls,
                "ocr_preview": ocr_preview,
            })
        });

        let mut prioritized: Vec<String> = Vec::new();
        let mut used_ids = std::collections::HashSet::new();
        if let Some(prev) = prev_elements {
            let prev_sigs: std::collections::HashSet<(&str, &str, &str)> = prev
                .iter()
                .map(|e| (e.role.as_str(), e.label.as_str(), e.value.as_str()))
                .collect();
            for el in post_els {
                if prioritized.len() >= 16 {
                    break;
                }
                if !prev_sigs.contains(&(el.role.as_str(), el.label.as_str(), el.value.as_str())) {
                    used_ids.insert(el.id);
                    prioritized.push(format_compact(el));
                }
            }
        }
        for el in post_els {
            if prioritized.len() >= 16 {
                break;
            }
            if used_ids.insert(el.id) {
                prioritized.push(format_compact(el));
            }
        }

        let mut payload = json!({
            "snapshot_id": snapshot_id,
            "tree_revision": tree_revision,
            "window_id": win.window_id,
            "window_title": win.title,
            "element_count": post_els.len(),
            "blocking_popups": modals,
            "controls": prioritized,
        });
        if let Some(am) = active_modal {
            payload["active_modal"] = am;
        }
        payload
    }

    pub fn app(
        self: &Arc<Self>,
        app_name: &str,
        auto_launch: bool,
        background: bool,
    ) -> Result<AppTarget, String> {
        let eff_background = background || !physical_mouse_allowed_by_env();
        let mut win = self.resolve_app_window(app_name);
        if win.is_none() && auto_launch {
            let _ = plat::open_app(app_name, eff_background);
            let deadline = Instant::now() + Duration::from_secs_f64(3.5);
            while Instant::now() < deadline {
                if let Some(w) = self.resolve_app_window(app_name) {
                    win = Some(w);
                    break;
                }
                thread::sleep(Duration::from_millis(120));
            }
        }
        let mut info = win.ok_or_else(|| format!("Application window not found: {app_name}"))?;
        let foreground = !eff_background;
        if foreground {
            if !plat::activate_window(info.pid, info.window_id, Some(info.bounds)) {
                let _ = plat::activate_app(&info.owner);
            }
            thread::sleep(Duration::from_millis(120));
            if let Some(refreshed) = self.resolve_app_window(&info.window_id.to_string()).or_else(|| self.resolve_app_window(app_name)) {
                info = refreshed;
            }
        }
        self.remember_bound_target(info.pid, info.window_id);
        if self.hud.is_enabled() {
            self.hud.focus_app(
                &info.owner,
                Some(&format!(
                    "{} {}",
                    if foreground { "前台受控" } else { "正在控制" },
                    info.owner
                )),
                Some(info.bounds),
                Some(info.window_id),
                Some(info.pid),
            );
        }
        let mut target = AppTarget::from_window(Arc::clone(self), app_name.to_string(), info);
        target.foreground = foreground;
        Ok(target)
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
        self.click_text_ex(app_name, query, button, clicks, occurrence, match_mode, fuzzy, use_ocr, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn click_text_ex(
        self: &Arc<Self>,
        app_name: &str,
        query: &str,
        button: &str,
        clicks: u32,
        occurrence: usize,
        match_mode: &str,
        fuzzy: bool,
        use_ocr: bool,
        activate_first: bool,
    ) -> Result<TextMatch, String> {
        self.click_text_with_confirm(
            app_name,
            query,
            button,
            clicks,
            occurrence,
            match_mode,
            fuzzy,
            use_ocr,
            activate_first,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn click_text_with_confirm(
        self: &Arc<Self>,
        app_name: &str,
        query: &str,
        button: &str,
        clicks: u32,
        occurrence: usize,
        match_mode: &str,
        fuzzy: bool,
        use_ocr: bool,
        activate_first: bool,
        confirm: bool,
    ) -> Result<TextMatch, String> {
        safety::check_high_risk_action(Some(query), &[], confirm)?;
        let mut target = self.app(app_name, false, true)?;
        target.click_text_ex(query, button, clicks, occurrence, match_mode, fuzzy, use_ocr, activate_first)
    }

    /// Atomic form-filling action: locates an editable field matching `query` (or the nearest
    /// editable control beside a static label matching `query`) with reactive `wait_appear_ms`
    /// polling, writes `value` via semantic AX/UIA (with silent background fallback), optionally
    /// presses Return, and returns a live `ui_delta`.
    pub fn set_field(
        self: &Arc<Self>,
        app_name: &str,
        query: &str,
        value: &str,
        submit: bool,
        wait_appear_ms: u64,
    ) -> Result<Value, String> {
        self.check_failsafe()?;
        if safety::has_tab_escape_press_trap(value) {
            return Err(refusal_err(
                RefusalCode::PolicyDenied,
                "Refused set_field value containing a Tab + Enter focus-escape sequence",
                "Pass plain text into set_field and use submit=true or a separate click action",
            ));
        }
        let mut target = self.app(app_name, false, true)?;
        if safety::is_terminal_app(&target.owner) || safety::is_terminal_app(app_name) {
            safety::check_terminal_command_safety(value)?;
        }

        let deadline = Instant::now() + Duration::from_millis(wait_appear_ms.min(8000));
        let alts: Vec<String> = query
            .split('|')
            .map(normalize_text)
            .filter(|s| !s.is_empty())
            .collect();
        let is_editable = |role: &str| -> bool {
            matches!(
                role,
                "TextField" | "SearchField" | "TextArea" | "ComboBox" | "Document"
            )
        };

        let mut chosen: Option<UiElement> = None;
        let mut snapshot_els: Vec<UiElement> = Vec::new();
        loop {
            self.check_failsafe()?;
            let els = target.elements(120, true);
            // 1. Direct match on an editable control's label/value
            let mut best: Option<(f64, UiElement)> = None;
            for el in &els {
                if !is_editable(&el.role) {
                    continue;
                }
                let nl = normalize_text(&el.label);
                let nv = normalize_text(&el.value);
                for alt in &alts {
                    let score = if nl == *alt {
                        1.0
                    } else if !nl.is_empty() && nl.contains(alt) {
                        0.92
                    } else if !nv.is_empty() && nv.contains(alt) {
                        0.82
                    } else {
                        let sim = fuzzy_similarity(alt, &nl);
                        if sim >= 0.72 { sim } else { 0.0 }
                    };
                    if score > best.as_ref().map(|b| b.0).unwrap_or(0.0) {
                        best = Some((score, el.clone()));
                    }
                }
            }
            // 2. Fallback: find a static Text label matching query, then pick nearest editable field right/below it
            if best.is_none() {
                if let Some(lbl_el) = els.iter().find(|e| {
                    let nl = normalize_text(&e.label);
                    !nl.is_empty() && alts.iter().any(|a| nl == *a || nl.contains(a))
                }) {
                    let mut best_dist = f64::INFINITY;
                    for ed in els.iter().filter(|e| is_editable(&e.role)) {
                        let dx = (ed.center.x - lbl_el.center.x) as f64;
                        let dy = (ed.center.y - lbl_el.center.y) as f64;
                        let right_same_row = dx >= -10.0 && dy.abs() <= 45.0;
                        let directly_below = dy > 0.0 && dy <= 90.0 && dx.abs() <= 140.0;
                        if right_same_row || directly_below {
                            let d = dx.hypot(dy);
                            if d < best_dist {
                                best_dist = d;
                                best = Some((0.80, ed.clone()));
                            }
                        }
                    }
                }
            }

            if let Some((_, el)) = best {
                chosen = Some(el);
                snapshot_els = els;
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(45));
        }

        let el = chosen.ok_or_else(|| {
            refusal_err(
                RefusalCode::TargetNotFound,
                format!("No editable field matching \"{query}\" found in {}", target.owner),
                "Inspect the window with desktop_inspect_ui to verify the field label or token",
            )
        })?;

        let delivered_via = match self.act_element_with_opts(
            "set_value",
            Some(&target.owner),
            if el.token.is_empty() { None } else { Some(el.token.as_str()) },
            None,
            if el.token.is_empty() { Some(el.id) } else { None },
            None,
            None,
            None,
            Some(value),
            true,
            false,
            false,
        ) {
            Ok(res) if res.value_verified => res.delivered_via,
            _ => {
                // Silent background fallback: click field center, then Unicode background paste_text
                target.click(el.center.x as f64, el.center.y as f64, "left", 1, 50)?;
                target.paste_text(value)?;
                "background_click_paste".to_string()
            }
        };

        if submit {
            target.press("return", 1, 40)?;
        }

        let live_win = target.refresh().unwrap_or_else(|_| target.info());
        let ui_delta = self.capture_ui_delta(&live_win, Some(&snapshot_els));
        Ok(json!({
            "ok": true,
            "app": target.owner,
            "field_label": el.label,
            "field_role": el.role,
            "delivered_via": delivered_via,
            "submitted": submit,
            "ui_delta": ui_delta,
        }))
    }

    /// Guide Mode: render click-through visual teaching annotations on the Z-ordered HUD without
    /// posting any mouse or keyboard input. Refuses to draw over password/credential fields.
    pub fn annotate_target(
        self: &Arc<Self>,
        app_name: &str,
        raw_items: &[Value],
        replace: bool,
    ) -> Result<Value, String> {
        let mut target = self.app(app_name, false, true)?;
        let win = target.refresh()?;
        let store = crate::snapshot::global_store();
        let mut built: Vec<HudAnnotationItem> = Vec::new();

        for item in raw_items.iter().take(24) {
            let shape = item
                .get("shape")
                .and_then(Value::as_str)
                .unwrap_or("highlight")
                .to_string();
            let label = item
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let color = item
                .get("color")
                .and_then(Value::as_str)
                .unwrap_or("amber")
                .to_string();
            let ttl_sec = item
                .get("ttl_sec")
                .and_then(Value::as_f64)
                .unwrap_or(18.0)
                .clamp(1.0, 120.0);
            let radius = item.get("radius").and_then(Value::as_f64).unwrap_or(26.0);

            // Guard: never annotate password fields
            if let Some(q) = item.get("query").and_then(Value::as_str) {
                let ql = q.to_lowercase();
                if ql.contains("password") || ql.contains("密码") || ql.contains("passcode") {
                    return Err(refusal_err(
                        RefusalCode::PolicyDenied,
                        "Guide annotations cannot target password/secure fields",
                        "Guide the user with a general instruction instead",
                    ));
                }
            }

            let mut resolved_box: Option<Bounds> = None;
            if let Some(tok) = item
                .get("element_token")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                let live_stamp = plat::process_start_stamp(win.pid);
                let (_, el) = store.resolve_element_token_with_stamp(tok, Some(&win), live_stamp, None)?;
                resolved_box = Some(el.screen_bounds);
            } else if let Some(q) = item
                .get("query")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                let hits = target.find_text(q, "contains", true, true)?;
                if let Some(h) = hits.first() {
                    resolved_box = Some(Bounds {
                        x: win.bounds.x + h.bounds.x,
                        y: win.bounds.y + h.bounds.y,
                        width: h.bounds.width.max(20),
                        height: h.bounds.height.max(18),
                    });
                }
            }

            let ann = if let Some(sb) = resolved_box {
                let cx = (sb.x as f64) + (sb.width as f64) * 0.5;
                let cy = (sb.y as f64) + (sb.height as f64) * 0.5;
                if shape.eq_ignore_ascii_case("circle") || shape.eq_ignore_ascii_case("point") {
                    HudAnnotationItem {
                        shape,
                        x: cx,
                        y: cy,
                        width: sb.width as f64,
                        height: sb.height as f64,
                        radius: radius.max((sb.width.max(sb.height) as f64) * 0.55).min(96.0),
                        to_x: cx,
                        to_y: cy,
                        label,
                        color,
                        ttl_sec,
                    }
                } else if shape.eq_ignore_ascii_case("arrow") {
                    HudAnnotationItem {
                        shape,
                        x: cx - 54.0,
                        y: (cy - 44.0).max(win.bounds.y as f64 + 8.0),
                        width: 0.0,
                        height: 0.0,
                        radius,
                        to_x: cx,
                        to_y: cy,
                        label,
                        color,
                        ttl_sec,
                    }
                } else {
                    HudAnnotationItem {
                        shape,
                        x: sb.x as f64,
                        y: sb.y as f64,
                        width: sb.width as f64,
                        height: sb.height as f64,
                        radius,
                        to_x: cx,
                        to_y: cy,
                        label,
                        color,
                        ttl_sec,
                    }
                }
            } else {
                let lx = item.get("x").and_then(Value::as_f64).unwrap_or((win.bounds.width as f64) * 0.5);
                let ly = item.get("y").and_then(Value::as_f64).unwrap_or((win.bounds.height as f64) * 0.5);
                let (gx, gy) = target.local_to_screen(lx, ly);
                let (to_gx, to_gy) = match (
                    item.get("to_x").and_then(Value::as_f64),
                    item.get("to_y").and_then(Value::as_f64),
                ) {
                    (Some(tx), Some(ty)) => target.local_to_screen(tx, ty),
                    _ => (gx, gy),
                };
                HudAnnotationItem {
                    shape,
                    x: gx,
                    y: gy,
                    width: item.get("width").and_then(Value::as_f64).unwrap_or(120.0),
                    height: item.get("height").and_then(Value::as_f64).unwrap_or(36.0),
                    radius,
                    to_x: to_gx,
                    to_y: to_gy,
                    label,
                    color,
                    ttl_sec,
                }
            };
            built.push(ann);
        }

        if built.is_empty() {
            return Err("desktop_annotate requires at least one annotation item".into());
        }
        self.hud.set_enabled(true);
        self.hud.annotate(
            Some(&win.owner),
            Some(win.bounds),
            Some(win.window_id),
            Some(win.pid),
            &built,
            replace,
        );
        Ok(json!({
            "ok": true,
            "mode": "guide",
            "app": win.owner,
            "window_id": win.window_id,
            "annotated_count": built.len(),
            "hint": "User can press Esc once to clear screen annotations"
        }))
    }

    pub fn clear_annotations(&self, app_name: Option<&str>) {
        self.hud.clear_annotations(app_name, None);
    }

    pub fn list_menus(self: &Arc<Self>, app_name: &str) -> Result<Vec<MenuItemInfo>, String> {
        let mut target = self.app(app_name, false, true)?;
        target.list_menus()
    }

    pub fn click_menu(
        self: &Arc<Self>,
        app_name: &str,
        menu_path: &[String],
        activate: bool,
    ) -> Result<String, String> {
        let mut target = self.app(app_name, false, true)?;
        target.click_menu(menu_path, activate)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn file_dialog(
        self: &Arc<Self>,
        app_name: &str,
        paths: &[String],
        directory: Option<&str>,
        extensions: &[String],
        select_folder: bool,
        save_as: Option<&str>,
        confirm: bool,
        confirm_label: Option<&str>,
    ) -> Result<FileDialogResult, String> {
        let mut target = self.app(app_name, false, true)?;
        target.file_dialog(paths, directory, extensions, select_folder, save_as, confirm, confirm_label)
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

    /// Validate an optional `capture_id` against the live target window (or screen size) and process stamp.
    pub fn validate_optional_capture(
        &self,
        capture_id: Option<&str>,
        expected_window: Option<&WindowInfo>,
    ) -> Result<(), String> {
        let Some(cid) = capture_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        let screen = self.screen_size();
        let live_stamp = expected_window.and_then(|w| plat::process_start_stamp(w.pid));
        crate::snapshot::global_store()
            .validate_capture_with_stamp(cid, expected_window, live_stamp, screen)
            .map(|_| ())
    }

    /// Perform a stateful, drift-guarded semantic or coordinate action (`desktop_act`)
    /// with optional post-action readback verification and compact `ui_delta` observation.
    #[allow(clippy::too_many_arguments)]
    pub fn act_element(
        self: &Arc<Self>,
        action: &str,
        app_name: Option<&str>,
        element_token: Option<&str>,
        snapshot_id: Option<&str>,
        element_id: Option<usize>,
        capture_id: Option<&str>,
        x: Option<f64>,
        y: Option<f64>,
        value: Option<&str>,
        verify: bool,
    ) -> Result<ActResult, String> {
        self.act_element_with_opts(
            action,
            app_name,
            element_token,
            snapshot_id,
            element_id,
            capture_id,
            x,
            y,
            value,
            verify,
            false,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn act_element_with_opts(
        self: &Arc<Self>,
        action: &str,
        app_name: Option<&str>,
        element_token: Option<&str>,
        snapshot_id: Option<&str>,
        element_id: Option<usize>,
        capture_id: Option<&str>,
        x: Option<f64>,
        y: Option<f64>,
        value: Option<&str>,
        verify: bool,
        confirm: bool,
        observe_after: bool,
    ) -> Result<ActResult, String> {
        self.check_failsafe()?;
        if action.eq_ignore_ascii_case("set_value") {
            if let Some(txt) = value {
                if safety::has_tab_escape_press_trap(txt) {
                    return Err(refusal_err(
                        RefusalCode::PolicyDenied,
                        "Refused set_value containing Tab + Enter focus-escape sequence",
                        "Provide plain text without Tab followed by Return",
                    ));
                }
            }
        }
        let store = crate::snapshot::global_store();
        let token_opt = element_token.map(str::trim).filter(|s| !s.is_empty());
        let snap_opt = snapshot_id.map(str::trim).filter(|s| !s.is_empty());
        let cap_opt = capture_id.map(str::trim).filter(|s| !s.is_empty());

        let (target, gx, gy, used_token, used_snap, before_rev, before_els, target_label) =
            if let Some(tok) = token_opt {
                let (orig_snap, _) = store.resolve_element_token(tok, None, None)?;
                let mut t = if let Some(name) = app_name.filter(|s| !s.trim().is_empty()) {
                    self.app(name, false, true)?
                } else {
                    self.app(&orig_snap.window_id.to_string(), false, true)
                        .or_else(|_| self.app(&orig_snap.owner, false, true))?
                };
                t.last_refresh_at = None;
                let live_win = t.refresh()?;
                let live_stamp = plat::process_start_stamp(live_win.pid);
                let fresh_els = plat::scan_window_elements(
                    live_win.pid,
                    live_win.window_id,
                    live_win.bounds,
                    160,
                    true,
                );
                let (validated_snap, el) = store.resolve_element_token_with_stamp(
                    tok,
                    Some(&live_win),
                    live_stamp,
                    Some(&fresh_els),
                )?;
                let rev = validated_snap.tree_revision;
                let lbl = el.label.clone();
                (
                    t,
                    el.screen_center.x as f64,
                    el.screen_center.y as f64,
                    Some(tok.to_string()),
                    Some(validated_snap.snapshot_id),
                    Some(rev),
                    Some(fresh_els),
                    Some(lbl),
                )
            } else if let Some(eid) = element_id.filter(|&id| id > 0) {
                let name = app_name
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("desktop_act with 'element_id' requires 'app'")?;
                let mut t = self.app(name, false, true)?;
                t.last_refresh_at = None;
                let live_win = t.refresh()?;
                let live_stamp = plat::process_start_stamp(live_win.pid);
                if let Some(sid) = snap_opt {
                    let snap = store.validate_and_resolve_snapshot_with_stamp(sid, &live_win, live_stamp)?;
                    let el = snap
                        .elements
                        .iter()
                        .find(|e| e.id == eid)
                        .cloned()
                        .ok_or_else(|| {
                            refusal_err(
                                RefusalCode::TargetNotFound,
                                format!("Element id [{eid}] not found in snapshot \"{sid}\""),
                                "Re-run desktop_inspect_ui to list valid element IDs/tokens",
                            )
                        })?;
                    let gx = (live_win.bounds.x + el.center.x) as f64;
                    let gy = (live_win.bounds.y + el.center.y) as f64;
                    let lbl = el.label.clone();
                    (
                        t,
                        gx,
                        gy,
                        if el.token.is_empty() { None } else { Some(el.token) },
                        Some(snap.snapshot_id),
                        Some(snap.tree_revision),
                        Some(snap.elements),
                        Some(lbl),
                    )
                } else {
                    let els = t.elements(160, true);
                    let rev = crate::snapshot::compute_tree_revision(&els);
                    let el = els
                        .iter()
                        .find(|e| e.id == eid)
                        .cloned()
                        .ok_or_else(|| {
                            refusal_err(
                                RefusalCode::TargetNotFound,
                                format!("Element id [{eid}] not found in {}", t.owner),
                                "Call desktop_inspect_ui first to inspect element IDs",
                            )
                        })?;
                    let tok = if el.token.is_empty() { None } else { Some(el.token) };
                    let sid = tok
                        .as_deref()
                        .and_then(crate::snapshot::parse_element_token)
                        .map(|(s, _)| s);
                    let lbl = el.label.clone();
                    (
                        t,
                        el.screen_center.x as f64,
                        el.screen_center.y as f64,
                        tok,
                        sid,
                        Some(rev),
                        Some(els),
                        Some(lbl),
                    )
                }
            } else if let (Some(px), Some(py)) = (x, y) {
                let mut t = if let Some(name) = app_name.filter(|s| !s.trim().is_empty()) {
                    self.app(name, false, true)?
                } else if let Some(cid) = cap_opt {
                    let rec = store.get_capture(cid).ok_or_else(|| {
                        refusal_err(
                            RefusalCode::CaptureStale,
                            format!("Unknown or expired capture_id \"{cid}\""),
                            "Take a fresh desktop_screenshot before acting",
                        )
                    })?;
                    match rec.scope {
                        crate::snapshot::CaptureScope::Window { window_id, owner, .. } => self
                            .app(&window_id.to_string(), false, true)
                            .or_else(|_| self.app(&owner, false, true))?,
                        crate::snapshot::CaptureScope::Desktop { .. } => {
                            let win = self.window_at_point(px, py).ok_or_else(|| {
                                refusal_err(
                                    RefusalCode::TargetNotFound,
                                    format!("No window found at desktop ({px:.0},{py:.0})"),
                                    "Pass 'app' explicitly for background window targeting",
                                )
                            })?;
                            AppTarget::from_window(Arc::clone(self), win.owner.clone(), win)
                        }
                    }
                } else {
                    let win = self.window_at_point(px, py).ok_or_else(|| {
                        refusal_err(
                            RefusalCode::TargetNotFound,
                            format!("No window found at ({px:.0},{py:.0})"),
                            "Pass 'app' or 'element_token'",
                        )
                    })?;
                    AppTarget::from_window(Arc::clone(self), win.owner.clone(), win)
                };
                t.last_refresh_at = None;
                let live_win = t.refresh()?;
                self.validate_optional_capture(cap_opt, Some(&live_win))?;
                let (gx, gy) = if app_name.is_some()
                    || cap_opt
                        .and_then(|c| store.get_capture(c))
                        .map(|r| matches!(r.scope, crate::snapshot::CaptureScope::Window { .. }))
                        .unwrap_or(false)
                {
                    t.local_to_screen(px, py)
                } else {
                    (px, py)
                };
                let (pre_rev, pre_els) = if (verify || observe_after) && !plat::is_zero_ax_window(live_win.window_id) {
                    let els = plat::scan_window_elements(
                        live_win.pid,
                        live_win.window_id,
                        live_win.bounds,
                        120,
                        true,
                    );
                    let r = crate::snapshot::compute_tree_revision(&els);
                    (Some(r), Some(els))
                } else {
                    (None, None)
                };
                (t, gx, gy, None, snap_opt.map(str::to_string), pre_rev, pre_els, None)
            } else {
                return Err(
                    "desktop_act requires 'element_token', ('app' + 'element_id'), or ('x' + 'y')"
                        .into(),
                );
            };

        if let Some(ref lbl) = target_label {
            safety::check_high_risk_action(Some(lbl), &[], confirm)?;
        }
        if action.eq_ignore_ascii_case("set_value") && safety::is_terminal_app(&target.owner) {
            if let Some(txt) = value {
                safety::check_terminal_command_safety(txt)?;
            }
        }

        if let Some(cid) = cap_opt {
            self.validate_optional_capture(Some(cid), Some(&target.info()))?;
        }

        if self.hud.is_enabled() {
            let hud_lbl = format!("语义操作 {action}");
            self.hud.click(
                gx,
                gy,
                "left",
                if action.eq_ignore_ascii_case("double_click") { 2 } else { 1 },
                Some(&target.owner),
                Some(&hud_lbl),
                Some(target.bounds),
                Some(target.window_id),
                Some(target.pid),
            );
        }

        self.remember_bound_target(target.pid, target.window_id);
        let (delivered_via, readback_value, value_verified) = plat::act_at_point(
            target.pid,
            target.window_id,
            gx,
            gy,
            action,
            value,
            Some(target.bounds),
        )?;

        target.save_cursor_in_window(gx, gy);
        self.post_action_pause();

        let (verified_change, new_snapshot_id, ui_delta) = if verify || observe_after {
            // Adaptive settle wait: quick 10ms initial check; only wait an extra 22ms if tree unchanged.
            thread::sleep(Duration::from_millis(10));
            let mut post_els = plat::scan_window_elements(
                target.pid,
                target.window_id,
                target.bounds,
                120,
                false,
            );
            let mut post_rev = crate::snapshot::compute_tree_revision(&post_els);
            let mut tree_changed = before_rev.map(|b| b != post_rev).unwrap_or(false);
            if verify && !value_verified && !tree_changed {
                thread::sleep(Duration::from_millis(22));
                post_els = plat::scan_window_elements(
                    target.pid,
                    target.window_id,
                    target.bounds,
                    120,
                    false,
                );
                post_rev = crate::snapshot::compute_tree_revision(&post_els);
                tree_changed = before_rev.map(|b| b != post_rev).unwrap_or(false);
            }
            let live_info = target.info();
            let stamp = plat::process_start_stamp(live_info.pid);
            let (new_sid, new_rev_hex) =
                store.record_snapshot_with_stamp(&live_info, stamp, &mut post_els);
            let delta = if observe_after {
                Some(self.build_ui_delta_json(
                    &live_info,
                    &new_sid,
                    &new_rev_hex,
                    &post_els,
                    before_els.as_deref(),
                ))
            } else {
                None
            };
            (value_verified || tree_changed, Some(new_sid), delta)
        } else {
            (value_verified, None, None)
        };

        Ok(ActResult {
            ok: true,
            action: action.to_string(),
            app: target.owner,
            window_id: target.window_id,
            delivered_via,
            element_token: used_token,
            snapshot_id: used_snap,
            capture_id: cap_opt.map(str::to_string),
            readback_value,
            value_verified,
            verified_change,
            new_snapshot_id,
            ui_delta,
        })
    }

    /// Execute a loopback CDP browser action bound to an optional native window.
    #[allow(clippy::too_many_arguments)]
    pub fn browser_action(
        &self,
        action: &str,
        app_name: Option<&str>,
        port: Option<u16>,
        ws_url: Option<&str>,
        grant_existing_profile: bool,
        url_contains: Option<&str>,
        title_contains: Option<&str>,
        url: Option<&str>,
        selector: Option<&str>,
        text: Option<&str>,
        value: Option<&str>,
        expression: Option<&str>,
        allow_eval: bool,
        max_elements: usize,
    ) -> Result<serde_json::Value, String> {
        let win_opt = app_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|q| self.resolve_app_window(q));
        let same_pid_count = if let Some(ref w) = win_opt {
            self.list_windows(true)
                .into_iter()
                .filter(|x| x.pid == w.pid && x.bounds.width >= 40 && x.bounds.height >= 30)
                .count()
        } else {
            0
        };
        let req = crate::cdp::BrowserActionRequest {
            action,
            window: win_opt.as_ref(),
            same_pid_window_count: same_pid_count,
            port,
            ws_url,
            grant_existing_profile,
            url_contains,
            title_contains,
            url,
            selector,
            text,
            value,
            expression,
            allow_eval,
            max_elements: if max_elements == 0 { 80 } else { max_elements },
        };
        crate::cdp::execute_browser_action(&req)
    }

    // Whole-screen actions (resolve window under (x,y); never hijack physical mouse by default)
    fn window_at_point(&self, gx: f64, gy: f64) -> Option<WindowInfo> {
        let wins = self.list_windows(true);
        wins.into_iter().find(|w| w.bounds.contains(gx, gy))
    }

    fn bound_key_target(&self) -> Result<(u32, u64), String> {
        let bound = self.state.lock().ok().and_then(|s| s.bound_target);
        let Some((pid, wid)) = bound.filter(|&(p, _)| p > 0) else {
            return Err(crate::refusal::refusal_err(
                crate::refusal::RefusalCode::TargetNotFound,
                "Unbound global keyboard input blocked so shortcuts never leak into your active window",
                "Bind a target via app(\"...\") or pass 'app' explicitly",
            ));
        };
        let wins = self.list_windows(true);
        if let Some(exact) = wins.iter().find(|w| w.pid == pid && w.window_id == wid) {
            return Ok((exact.pid, exact.window_id));
        }
        if let Some(main) = wins.iter().find(|w| w.pid == pid) {
            self.remember_bound_target(main.pid, main.window_id);
            return Ok((main.pid, main.window_id));
        }
        Err(crate::refusal::refusal_err(
            crate::refusal::RefusalCode::TargetNotFound,
            format!("Bound target application (pid={pid}) no longer has a visible window; keyboard input refused to prevent leaking into your active window"),
            "Re-bind an active target via app(\"...\") or pass 'app' explicitly",
        ))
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
        if !use_phys && pid > 0 {
            plat::post_hover(pid, wid, bounds, x, y, &[], false)?;
        }
        if let Ok(mut st) = self.state.lock() {
            st.virtual_cursor = (x, y);
        }
        Ok(())
    }

    pub fn hover(&self, x: f64, y: f64) -> Result<(), String> {
        self.move_to(x, y, 0.04)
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
        ensure_background_right_click_safe(pid, owner, button, use_phys)?;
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
            if use_phys { 0.14 } else { 0.03 },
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
        plat::post_click(pid, wid, x, y, button, clicks, interval_ms, bounds, &[], use_phys, false)?;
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
        self.drag_to_ex(x, y, duration_sec, button, &[], true)
    }

    pub fn drag_to_ex(
        &self,
        x: f64,
        y: f64,
        duration_sec: f64,
        button: &str,
        modifiers: &[String],
        _straight: bool,
    ) -> Result<(), String> {
        let start = self
            .state
            .lock()
            .map(|s| s.virtual_cursor)
            .unwrap_or((x, y));
        self.drag_between(start.0, start.1, x, y, duration_sec, button, modifiers, 28)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn drag_between(
        &self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        duration_sec: f64,
        button: &str,
        modifiers: &[String],
        hold_end_ms: u64,
    ) -> Result<(), String> {
        self.check_failsafe()?;
        let (use_phys, _, _, _) = self.settings();
        let start = (x1, y1);
        let end = (x2, y2);
        let target_win = self.window_at_point(start.0, start.1).or_else(|| self.window_at_point(end.0, end.1));
        if target_win.is_none() && !use_phys {
            return Err(format!(
                "No target application window found along drag ({x1:.0},{y1:.0}) -> ({x2:.0},{y2:.0}); specify 'app' so the background virtual cursor never moves the physical mouse."
            ));
        }
        let (pid, wid, bounds, owner) = match &target_win {
            Some(w) => (w.pid, w.window_id, Some(w.bounds), Some(w.owner.as_str())),
            None => (0, 0, None, None),
        };
        ensure_background_right_click_safe(pid, owner, button, use_phys)?;
        self.execute_drag_gesture(
            start,
            end,
            bounds,
            pid,
            wid,
            owner,
            duration_sec,
            button,
            modifiers,
            hold_end_ms,
            use_phys,
            None,
        )?;
        if let Ok(mut st) = self.state.lock() {
            st.virtual_cursor = end;
        }
        self.post_action_pause();
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_drag_gesture(
        &self,
        start: (f64, f64),
        end: (f64, f64),
        clamp_bounds: Option<Bounds>,
        pid: u32,
        wid: u64,
        owner: Option<&str>,
        duration_sec: f64,
        button: &str,
        modifiers: &[String],
        hold_end_ms: u64,
        use_phys: bool,
        mut fg_guard: Option<&mut ForegroundGuard>,
    ) -> Result<(f64, f64), String> {
        let (sx, sy) = match clamp_bounds {
            Some(b) => b.clamp_point(start.0, start.1),
            None => start,
        };
        let (ex, ey) = match clamp_bounds {
            Some(b) => b.clamp_point(end.0, end.1),
            None => end,
        };
        let label = if modifiers.is_empty() {
            "拖拽".to_string()
        } else {
            format!("{}+拖拽", modifiers.join("+"))
        };
        let mut last_pt = (sx, sy);

        with_held_keys(pid, wid, modifiers, use_phys, || {
            self.check_failsafe()?;
            if let Some(g) = fg_guard.as_deref_mut() {
                g.check()?;
            }
            if self.hud.is_enabled() {
                self.hud.cursor(
                    sx,
                    sy,
                    false,
                    owner,
                    Some(&label),
                    clamp_bounds,
                    if wid > 0 { Some(wid) } else { None },
                    if pid > 0 { Some(pid) } else { None },
                );
            }
            if use_phys {
                plat::post_move(pid, wid, clamp_bounds, sx, sy, false, button, modifiers, true)?;
            } else {
                plat::post_hover(pid, wid, clamp_bounds, sx, sy, modifiers, false)?;
            }
            thread::sleep(Duration::from_millis(if use_phys { 18 } else { 8 }));
            if let Some(g) = fg_guard.as_deref_mut() {
                g.record_expected(sx, sy);
                g.check()?;
            }

            plat::post_mouse_down_up(pid, wid, clamp_bounds, sx, sy, button, true, modifiers, use_phys)?;
            thread::sleep(Duration::from_millis(if use_phys { 24 } else { 12 }));

            let drag_res: Result<(), String> = (|| {
                let dx = ex - sx;
                let dy = ey - sy;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist >= 1.0 {
                    let (ux, uy) = (dx / dist, dy / dist);
                    let mut waypoints: Vec<(f64, f64, bool)> = Vec::new();
                    let mut start_off = 0.0f64;
                    if dist >= 8.0 {
                        waypoints.push((sx + ux * 4.0, sy + uy * 4.0, false));
                        start_off = 4.0;
                    }
                    if dist >= 14.0 {
                        waypoints.push((sx + ux * 10.0, sy + uy * 10.0, true));
                        start_off = 10.0;
                    }
                    let rem = (dist - start_off).max(0.0);
                    let steps = ((rem / 10.0).round() as usize).clamp(4, 48);
                    for i in 1..=steps {
                        let frac = (i as f64) / (steps as f64);
                        let d = start_off + rem * frac;
                        waypoints.push((sx + ux * d, sy + uy * d, false));
                    }
                    // Ensure exact final endpoint
                    if let Some(last) = waypoints.last_mut() {
                        last.0 = ex;
                        last.1 = ey;
                    }

                    let dur = duration_sec.clamp(0.06, 2.5);
                    let sleep_ms = ((dur * 1000.0) / (waypoints.len().max(1) as f64))
                        .round()
                        .clamp(4.0, 22.0) as u64;

                    for (idx, &(raw_x, raw_y, is_thresh)) in waypoints.iter().enumerate() {
                        if idx % 3 == 0 || use_phys {
                            self.check_failsafe()?;
                            if let Some(g) = fg_guard.as_deref_mut() {
                                g.check()?;
                            }
                        }
                        let (px, py) = match clamp_bounds {
                            Some(b) => b.clamp_point(raw_x, raw_y),
                            None => (raw_x, raw_y),
                        };
                        if self.hud.is_enabled() {
                            self.hud.cursor(
                                px,
                                py,
                                true,
                                owner,
                                Some(&label),
                                clamp_bounds,
                                if wid > 0 { Some(wid) } else { None },
                                if pid > 0 { Some(pid) } else { None },
                            );
                        }
                        plat::post_move(pid, wid, clamp_bounds, px, py, true, button, modifiers, use_phys)?;
                        last_pt = (px, py);
                        if let Some(g) = fg_guard.as_deref_mut() {
                            g.record_expected(px, py);
                        }
                        if is_thresh && use_phys {
                            // Give CoreDrag / NSDraggingSession / QDrag time to spin up drag loop cleanly.
                            thread::sleep(Duration::from_millis(28));
                        } else if idx + 1 < waypoints.len() {
                            thread::sleep(Duration::from_millis(sleep_ms));
                        }
                    }
                }
                // Explicit exact-endpoint drag event + magnetic snap settle dwell before release
                plat::post_move(pid, wid, clamp_bounds, ex, ey, true, button, modifiers, use_phys)?;
                last_pt = (ex, ey);
                if let Some(g) = fg_guard.as_deref_mut() {
                    g.record_expected(ex, ey);
                }
                let settle_ms = if use_phys {
                    hold_end_ms.max(35).clamp(0, 1000)
                } else {
                    hold_end_ms.clamp(0, 1000)
                };
                if settle_ms > 0 {
                    thread::sleep(Duration::from_millis(settle_ms));
                }
                if let Some(g) = fg_guard.as_deref_mut() {
                    g.check()?;
                }
                Ok(())
            })();

            // Safe `let_go()` release: if interrupted mid-drag (failsafe / Esc×2 / error),
            // move back to the press origin `(sx, sy)` BEFORE releasing MouseUp so the control
            // currently under `last_pt` never receives an unintended click or drop.
            let release_pt = if drag_res.is_err() {
                let _ = plat::post_move(pid, wid, clamp_bounds, sx, sy, true, button, modifiers, use_phys);
                (sx, sy)
            } else {
                last_pt
            };
            let _ = plat::post_mouse_down_up(
                pid,
                wid,
                clamp_bounds,
                release_pt.0,
                release_pt.1,
                button,
                false,
                modifiers,
                use_phys,
            );
            drag_res
        })?;

        Ok(last_pt)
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
            let _ = plat::post_move(0, 0, None, orig.x as f64, orig.y as f64, false, "left", &[], true);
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
        ensure_background_right_click_safe(pid, owner, button, use_phys)?;
        let mut total_samples = 0usize;
        let mut last_pt = (0.0, 0.0);
        let per_stroke_dur = (duration_sec.clamp(0.04, 30.0)) / (strokes.len().max(1) as f64);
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
                    plat::post_click(pid, wid, p0.0, p0.1, button, 1, 50, clamp_bounds, modifiers, use_phys, false)?;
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
                plat::post_move(pid, wid, clamp_bounds, p0.0, p0.1, false, button, modifiers, use_phys)?;
                thread::sleep(Duration::from_millis(4));

                // Press down at start vertex
                plat::post_mouse_down_up(pid, wid, clamp_bounds, p0.0, p0.1, button, true, modifiers, use_phys)?;
                thread::sleep(Duration::from_millis(8));

                // Measure total geometric length for proportional deadline pacing
                let mut total_len = 0.0f64;
                for seg in mapped.windows(2) {
                    let dx = seg[1].0 - seg[0].0;
                    let dy = seg[1].1 - seg[0].1;
                    total_len += (dx * dx + dy * dy).sqrt();
                }
                let total_len = total_len.max(1.0);

                let stroke_res: Result<(), String> = (|| {
                    let stroke_start = Instant::now();
                    let mut accum_len = 0.0f64;
                    let mut last_hud_sent = Instant::now()
                        .checked_sub(Duration::from_millis(20))
                        .unwrap_or_else(Instant::now);
                    let mut since_check = 0usize;
                    let mut sample_idx = 0usize;
                    let seg_count = mapped.len().saturating_sub(1);
                    for (seg_i, seg) in mapped.windows(2).enumerate() {
                        let a = seg[0];
                        let b = seg[1];
                        let dx = b.0 - a.0;
                        let dy = b.1 - a.1;
                        let seg_len = (dx * dx + dy * dy).sqrt();
                        if seg_len < 0.5 {
                            continue;
                        }
                        let steps = ((seg_len / 6.0).round() as usize).clamp(1, 32);
                        let step_len = seg_len / (steps as f64);

                        for i in 1..=steps {
                            since_check += 1;
                            if since_check >= 12 {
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
                            accum_len += step_len;
                            let is_final = seg_i + 1 == seg_count && i == steps;
                            if self.hud.is_enabled()
                                && (is_final || last_hud_sent.elapsed() >= Duration::from_millis(16))
                            {
                                last_hud_sent = Instant::now();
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
                            plat::post_move(pid, wid, clamp_bounds, cx, cy, true, button, modifiers, use_phys)?;
                            total_samples += 1;
                            sample_idx += 1;
                            last_pt = (cx, cy);

                            let target_dur =
                                Duration::from_secs_f64(per_stroke_dur * (accum_len / total_len));
                            if let Some(rem) = target_dur.checked_sub(stroke_start.elapsed()) {
                                if rem >= Duration::from_millis(2) {
                                    thread::sleep(rem.min(Duration::from_millis(16)));
                                }
                            } else if sample_idx % 6 == 0 {
                                thread::sleep(Duration::from_millis(1));
                            }
                        }
                    }
                    Ok(())
                })();

                thread::sleep(Duration::from_millis(8));
                let rel_pt = if stroke_res.is_err() {
                    let _ = plat::post_move(pid, wid, clamp_bounds, p0.0, p0.1, true, button, modifiers, use_phys);
                    p0
                } else {
                    last_pt
                };
                let _ = plat::post_mouse_down_up(
                    pid,
                    wid,
                    clamp_bounds,
                    rel_pt.0,
                    rel_pt.1,
                    button,
                    false,
                    modifiers,
                    use_phys,
                );
                stroke_res?;
                if s_idx + 1 < strokes.len() {
                    thread::sleep(Duration::from_millis(8));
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
            plat::post_scroll(pid, wid, bounds, gx, gy, clicks, horizontal, modifiers, use_phys)
        })?;
        self.post_action_pause();
        Ok(())
    }

    pub fn key_down(&self, key: &str) -> Result<(), String> {
        self.check_failsafe()?;
        let (use_phys, _, _, _) = self.settings();
        let (pid, wid) = self.bound_key_target()?;
        plat::post_key_hold(pid, wid, key, true, use_phys)
    }

    pub fn key_up(&self, key: &str) -> Result<(), String> {
        let (use_phys, _, _, _) = self.settings();
        let (pid, wid) = self.bound_key_target()?;
        plat::post_key_hold(pid, wid, key, false, use_phys)
    }

    pub fn write(&self, text: &str, interval_ms: u64) -> Result<(), String> {
        self.check_failsafe()?;
        let (use_phys, _, _, _) = self.settings();
        let (pid, wid) = self.bound_key_target()?;
        plat::post_write_text(pid, wid, text, interval_ms, None, use_phys)?;
        self.post_action_pause();
        Ok(())
    }

    pub fn paste_text(&self, text: &str) -> Result<(), String> {
        self.check_failsafe()?;
        let (use_phys, _, _, _) = self.settings();
        let (pid, wid) = self.bound_key_target()?;
        plat::post_paste_text(pid, wid, text, None, use_phys)?;
        self.post_action_pause();
        Ok(())
    }

    pub fn press(&self, key: &str, presses: u32, interval_ms: u64) -> Result<(), String> {
        self.check_failsafe()?;
        let (use_phys, _, _, _) = self.settings();
        let (pid, wid) = self.bound_key_target()?;
        plat::post_key_press(pid, wid, key, presses, interval_ms, use_phys)?;
        self.post_action_pause();
        Ok(())
    }

    pub fn hotkey(&self, keys: &[String]) -> Result<(), String> {
        self.hotkey_with_confirm(keys, false)
    }

    pub fn hotkey_with_confirm(&self, keys: &[String], confirm: bool) -> Result<(), String> {
        self.check_failsafe()?;
        safety::check_high_risk_action(None, keys, confirm)?;
        let (use_phys, _, _, _) = self.settings();
        let (pid, wid) = self.bound_key_target()?;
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
        // All drags must move strictly straight so timeline tracks / trim handles never drift off-axis.
        let eff_straight = straight || dragging;
        let send_bg_hover = !dragging && !use_phys && pid > 0 && duration_sec >= 0.04;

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
            if dragging || use_phys || send_bg_hover {
                plat::post_move(pid, window_id, clamp_bounds, ex, ey, dragging, button, modifiers, use_phys)?;
            }
            return Ok(());
        }

        let dur = duration_sec.clamp(0.015, 1.5);
        let steps = if eff_straight {
            ((dist / 12.0).round() as usize).clamp(3, 48)
        } else if !dragging && dur <= 0.05 {
            3
        } else {
            ((dist / 26.0).round() as usize).clamp(4, 16)
        };
        let sleep_ms = ((dur * 1000.0) / (steps as f64)).round().clamp(4.0, 20.0) as u64;

        let arc_mag = if eff_straight { 0.0 } else { (dist * 0.045).min(18.0) };
        let (nx, ny) = (-dy / dist, dx / dist);
        let mid_step = steps / 2;

        for i in 1..=steps {
            let t = (i as f64) / (steps as f64);
            let ease = if eff_straight { t } else { t * t * (3.0 - 2.0 * t) };
            let arc = if eff_straight {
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
            let emit_hover_step = send_bg_hover && (i == steps || (dist > 40.0 && i == mid_step));
            if dragging || use_phys || emit_hover_step {
                plat::post_move(pid, window_id, clamp_bounds, px, py, dragging, button, modifiers, use_phys)?;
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
    pub foreground: bool,
    pub pid_start_stamp: Option<(u64, u64)>,
    pub last_shot_size: Option<(u32, u32)>,
    pub last_elements: Vec<UiElement>,
    pub last_obs_image: Option<RgbaImage>,
    pub last_refresh_at: Option<Instant>,
}

impl AppTarget {
    pub fn from_window(desktop: Arc<DesktopController>, query_name: String, info: WindowInfo) -> Self {
        let stamp = plat::process_start_stamp(info.pid);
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
            foreground: false,
            pid_start_stamp: stamp,
            last_shot_size: None,
            last_elements: Vec::new(),
            last_obs_image: None,
            last_refresh_at: Some(Instant::now()),
        }
    }

    pub fn set_foreground(&mut self, enabled: bool) -> Result<(), String> {
        if enabled && physical_mouse_allowed_by_env() {
            let _ = self.activate()?;
            self.foreground = true;
        } else {
            self.foreground = false;
        }
        Ok(())
    }

    fn effective_use_phys(&self, force_dnd: bool) -> bool {
        if !physical_mouse_allowed_by_env() {
            return false;
        }
        let (global_phys, _, _, _) = self.desktop.settings();
        global_phys || self.foreground || force_dnd
    }

    fn enter_fg_guard(
        &self,
        force_dnd: bool,
        restore_cursor: bool,
    ) -> Result<Option<ForegroundGuard>, String> {
        if self.effective_use_phys(force_dnd) && (self.foreground || force_dnd) {
            let activate_if_needed = force_dnd && !self.foreground;
            let guard = ForegroundGuard::enter(
                self.pid,
                self.window_id,
                Some(self.bounds),
                &self.owner,
                activate_if_needed,
                restore_cursor,
            )?;
            Ok(Some(guard))
        } else {
            Ok(None)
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
        if self
            .last_refresh_at
            .map(|t| t.elapsed() < Duration::from_millis(250))
            .unwrap_or(false)
        {
            return Ok(self.info());
        }
        let wins = self.desktop.list_windows(true);
        let found = wins
            .iter()
            .find(|w| w.window_id == self.window_id)
            .cloned()
            .or_else(|| self.desktop.resolve_app_window(&self.query_name))
            .or_else(|| self.desktop.resolve_app_window(&self.owner));
        let info = found.ok_or_else(|| format!("Window no longer found for {}", self.owner))?;
        if let Some(orig_stamp) = self.pid_start_stamp {
            if info.pid == self.pid {
                if let Some(cur_stamp) = plat::process_start_stamp(info.pid) {
                    if cur_stamp != orig_stamp {
                        return Err(refusal_err(
                            RefusalCode::ProcessRecycled,
                            format!("Process pid={} ({}) exited or its PID was recycled", info.pid, self.owner),
                            "Re-open or re-resolve the application window before continuing",
                        ));
                    }
                }
            } else {
                self.pid_start_stamp = plat::process_start_stamp(info.pid);
            }
        }
        self.window_id = info.window_id;
        self.pid = info.pid;
        self.owner = info.owner.clone();
        self.title = info.title.clone();
        self.bounds = info.bounds;
        self.z_index = info.z_index;
        self.occluded = info.occluded;
        self.last_refresh_at = Some(Instant::now());
        Ok(info)
    }

    fn local_to_screen(&self, lx: f64, ly: f64) -> (f64, f64) {
        let gx = (self.bounds.x as f64) + lx;
        let gy = (self.bounds.y as f64) + ly;
        if !self.bounds.contains(gx, gy) && plat::pid_has_window_at(self.pid, gx, gy) {
            return (gx, gy);
        }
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
        self.last_refresh_at = None;
        let _ = self.refresh();
        let mut elems = plat::scan_window_elements(
            self.pid,
            self.window_id,
            self.bounds,
            max_elements,
            include_static_text,
        );
        let win = self.info();
        let stamp = self.pid_start_stamp.or_else(|| plat::process_start_stamp(win.pid));
        let _ = crate::snapshot::global_store().record_snapshot_with_stamp(&win, stamp, &mut elems);
        self.last_elements = elems.clone();
        elems
    }

    pub fn inspect_ui(
        &mut self,
        max_elements: usize,
        include_static_text: bool,
        include_ocr: bool,
    ) -> Result<InspectResult, String> {
        self.last_refresh_at = None;
        let win = self.refresh()?;
        let mut elems = plat::scan_window_elements(
            self.pid,
            self.window_id,
            self.bounds,
            max_elements,
            include_static_text,
        );
        let stamp = self.pid_start_stamp.or_else(|| plat::process_start_stamp(win.pid));
        let (snapshot_id, tree_revision) =
            crate::snapshot::global_store().record_snapshot_with_stamp(&win, stamp, &mut elems);
        self.last_elements = elems.clone();
        let mut summary = String::new();
        let front_modals = self.desktop.same_pid_front_modals(&win);
        if !front_modals.is_empty() {
            summary.push_str("[BLOCKING_MODAL_DETECTED] Same-app popup window(s) stacked IN FRONT of target window:\n");
            for m in front_modals.iter().take(3) {
                summary.push_str(&format!(
                    "  - wid={} title=\"{}\" ({}x{} @ {},{}, z={}) — inspect/dismiss via app=\"{}\" if main clicks are blocked\n",
                    m.window_id, m.title, m.bounds.width, m.bounds.height, m.bounds.x, m.bounds.y, m.z_index, m.window_id
                ));
                let m_elems = plat::scan_window_elements(m.pid, m.window_id, m.bounds, 16, true);
                if !m_elems.is_empty() {
                    summary.push_str("    Modal controls: ");
                    let brief: Vec<String> = m_elems
                        .iter()
                        .take(10)
                        .map(|e| format!("{} \"{}\"", e.role, if e.label.is_empty() { &e.value } else { &e.label }))
                        .collect();
                    summary.push_str(&brief.join(" | "));
                    summary.push('\n');
                } else if let Ok(m_img) = plat::screenshot_window(m.window_id) {
                    let m_ocr = plat::ocr_image(&m_img, Some((m.bounds.width, m.bounds.height)));
                    if !m_ocr.is_empty() {
                        let brief: Vec<&str> = m_ocr.iter().take(10).map(|l| l.text.as_str()).collect();
                        summary.push_str(&format!("    Modal OCR: {}\n", brief.join(" | ")));
                    }
                }
            }
        }
        summary.push_str(&format!(
            "Window: {} (wid={}, pid={}, {}x{} @ {},{}) [snapshot_id={} rev={}]\n{}",
            win.owner,
            win.window_id,
            win.pid,
            win.bounds.width,
            win.bounds.height,
            win.bounds.x,
            win.bounds.y,
            snapshot_id,
            tree_revision,
            format_elements_table(&elems, max_elements)
        ));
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
            snapshot_id,
            tree_revision,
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
                            element_token: el.token.clone(),
                            snapshot_id: crate::snapshot::parse_element_token(&el.token)
                                .map(|(s, _)| s)
                                .unwrap_or_default(),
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
            let mut elems = plat::scan_window_elements(self.pid, self.window_id, self.bounds, 160, true);
            let win = self.info();
            let _ = crate::snapshot::global_store().record_snapshot(&win, &mut elems);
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
        self.click_text_ex(query, button, clicks, occurrence, match_mode, fuzzy, use_ocr, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn click_text_ex(
        &mut self,
        query: &str,
        button: &str,
        clicks: u32,
        occurrence: usize,
        match_mode: &str,
        fuzzy: bool,
        use_ocr: bool,
        activate_first: bool,
    ) -> Result<TextMatch, String> {
        if activate_first && physical_mouse_allowed_by_env() {
            let _ = self.activate();
        }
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
        let allow_ax = !chosen.source.starts_with("ocr");
        self.click_internal(
            chosen.center.x as f64,
            chosen.center.y as f64,
            button,
            clicks,
            70,
            Some(&label),
            allow_ax,
        )?;
        Ok(chosen)
    }

    pub fn list_menus(&mut self) -> Result<Vec<MenuItemInfo>, String> {
        let _ = self.refresh();
        plat::list_menus(self.pid, self.window_id)
    }

    pub fn click_menu(&mut self, menu_path: &[String], activate: bool) -> Result<String, String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        if activate && physical_mouse_allowed_by_env() {
            let _ = plat::activate_window(self.pid, self.window_id, Some(self.bounds));
            thread::sleep(Duration::from_millis(120));
        }
        if self.desktop.hud.is_enabled() {
            self.desktop.hud.action(
                &format!("菜单 {}", menu_path.join(" → ")),
                Some(&self.owner),
                Some(self.bounds),
                Some(self.window_id),
                Some(self.pid),
            );
        }
        let res = plat::click_menu(self.pid, self.window_id, menu_path)?;
        self.desktop.post_action_pause();
        Ok(res)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn file_dialog(
        &mut self,
        paths: &[String],
        directory: Option<&str>,
        extensions: &[String],
        select_folder: bool,
        save_as: Option<&str>,
        confirm: bool,
        confirm_label: Option<&str>,
    ) -> Result<FileDialogResult, String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let (target_dir, basenames) =
            resolve_file_dialog_targets(paths, directory, extensions, select_folder)?;
        if self.desktop.hud.is_enabled() {
            self.desktop.hud.action(
                &format!("文件框选择 ({}项)", basenames.len()),
                Some(&self.owner),
                Some(self.bounds),
                Some(self.window_id),
                Some(self.pid),
            );
        }
        let res = plat::drive_file_dialog(
            self.pid,
            self.window_id,
            &target_dir,
            &basenames,
            select_folder,
            save_as.unwrap_or(""),
            confirm,
            confirm_label,
        )?;
        self.desktop.post_action_pause();
        Ok(res)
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
            true,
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

    /// Fast adaptive settle wait (typically 75-120ms) replacing blind `sleep(0.4..0.9)` calls.
    /// Waits one initial reaction tick and returns as soon as the window's frame luma stays quiet
    /// for `quiet_ms`, bounded by `max_ms`.
    pub fn wait_settled(
        &mut self,
        max_ms: u64,
        quiet_ms: u64,
        poll_ms: u64,
    ) -> Result<(bool, u64), String> {
        self.desktop.check_failsafe()?;
        let start = Instant::now();
        let max_dur = Duration::from_millis(max_ms.clamp(60, 10_000));
        let poll = Duration::from_millis(poll_ms.clamp(25, 300));
        let quiet = Duration::from_millis(quiet_ms.clamp(poll_ms.clamp(25, 300), max_ms.clamp(60, 10_000)));

        thread::sleep(poll);
        let mut prev = self.screenshot()?;
        let mut stable_since = Instant::now();
        loop {
            self.desktop.check_failsafe()?;
            if start.elapsed() >= max_dur {
                return Ok((false, start.elapsed().as_millis() as u64));
            }
            thread::sleep(poll);
            let cur = self.screenshot()?;
            let diff = compute_frame_diff(&prev, &cur);
            if diff <= 0.25 {
                if stable_since.elapsed() >= quiet {
                    return Ok((true, start.elapsed().as_millis() as u64));
                }
            } else {
                stable_since = Instant::now();
            }
            prev = cur;
        }
    }

    /// Run fast local offline OCR on the full window or a logical window-local `crop` ROI,
    /// returning OCR lines with coordinates already offset back to window-local coordinates.
    pub fn ocr_region(&mut self, crop: Option<Bounds>) -> Result<Vec<OcrLine>, String> {
        let _ = self.refresh();
        let raw = self.screenshot()?;
        let logical = Some((self.bounds.width, self.bounds.height));
        if let Some(c) = crop {
            let (sub, clamped) = crop_logical_roi(&raw, logical, c)
                .ok_or_else(|| format!("Invalid crop region {:?} for window {}x{}", c, self.bounds.width, self.bounds.height))?;
            let mut lines = plat::ocr_image(&sub, Some((clamped.width, clamped.height)));
            for line in &mut lines {
                line.bounds.x += clamped.x;
                line.bounds.y += clamped.y;
                line.center.x += clamped.x;
                line.center.y += clamped.y;
            }
            Ok(lines)
        } else {
            Ok(plat::ocr_image(&raw, logical))
        }
    }

    /// Hover a custom Qt/Canvas card at `(lx, ly)`, detect the densest newly-emerged control
    /// (such as a bottom-right `+` add-to-track button) via O(W*H) pixel-diff hotspot search,
    /// and click it silently in the background.
    #[allow(clippy::too_many_arguments)]
    pub fn hover_click_emerging(
        &mut self,
        lx: f64,
        ly: f64,
        radius: i32,
        settle_ms: u64,
        prefer_corner: Option<&str>,
        button: &str,
    ) -> Result<Value, String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let use_phys = self.effective_use_phys(false);
        ensure_background_right_click_safe(self.pid, Some(&self.owner), button, use_phys)?;
        let rad = radius.clamp(24, 400);

        // If our virtual cursor is already hovering near the card, park it briefly outside so
        // `before` captures the true un-hovered card state.
        let cur_screen = self.current_cursor_in_window();
        let cur_lx = cur_screen.0 - (self.bounds.x as f64);
        let cur_ly = cur_screen.1 - (self.bounds.y as f64);
        if (cur_lx - lx).abs() <= (rad as f64) && (cur_ly - ly).abs() <= (rad as f64) {
            let park_x = if lx > 60.0 { 12.0 } else { (self.bounds.width - 12).max(12) as f64 };
            let park_y = if ly > 60.0 { 42.0 } else { (self.bounds.height - 12).max(42) as f64 };
            let _ = self.hover(park_x, park_y);
            thread::sleep(Duration::from_millis(60));
        }

        let before = self.screenshot()?;
        self.hover(lx, ly)?;
        thread::sleep(Duration::from_millis(settle_ms.clamp(40, 1000)));
        let after = self.screenshot()?;

        let roi = Bounds {
            x: (lx.round() as i32) - rad,
            y: (ly.round() as i32) - rad,
            width: rad * 2,
            height: rad * 2,
        };
        let Some((pt, patch, score)) = detect_emerging_hotspot(
            &before,
            &after,
            Some((self.bounds.width, self.bounds.height)),
            Some(roi),
            prefer_corner,
        ) else {
            return Err(format!(
                "No emerging hover control detected within radius={rad}px around ({lx:.0},{ly:.0})"
            ));
        };

        self.click(pt.x as f64, pt.y as f64, button, 1, 70)?;
        Ok(json!({
            "ok": true,
            "hovered": [lx, ly],
            "clicked": [pt.x, pt.y],
            "patch": patch,
            "score": score,
        }))
    }

    /// Scroll locally in a closed loop until `query` appears via AX or local OCR (stopping early
    /// if the scroll container hits its end across 2 unchanged frames), optionally clicking it.
    #[allow(clippy::too_many_arguments)]
    pub fn scroll_until_text(
        &mut self,
        query: &str,
        clicks_per_step: i32,
        max_steps: u32,
        lx: Option<f64>,
        ly: Option<f64>,
        settle_ms: u64,
        click_when_found: bool,
    ) -> Result<TextMatch, String> {
        let steps = max_steps.clamp(1, 25);
        let step_clicks = if clicks_per_step == 0 { -5 } else { clicks_per_step };
        let settle = Duration::from_millis(settle_ms.clamp(40, 800));
        let mut stale_scrolls = 0u32;

        for attempt in 0..=steps {
            self.desktop.check_failsafe()?;
            if let Ok(hits) = self.find_text(query, "contains", true, true) {
                if !hits.is_empty() {
                    let chosen = if let Some(px) = lx {
                        hits.iter()
                            .min_by_key(|h| ((h.center.x as f64) - px).abs().round() as i32)
                            .filter(|h| ((h.center.x as f64) - px).abs() <= 320.0)
                            .cloned()
                            .unwrap_or_else(|| hits[0].clone())
                    } else {
                        hits[0].clone()
                    };
                    if click_when_found {
                        self.click(chosen.center.x as f64, chosen.center.y as f64, "left", 1, 70)?;
                    }
                    return Ok(chosen);
                }
            }
            if attempt == steps {
                break;
            }
            let before = self.screenshot().ok();
            self.scroll(step_clicks, 0, lx, ly)?;
            thread::sleep(settle);
            if let (Some(b), Ok(a)) = (before, self.screenshot()) {
                if compute_frame_diff(&b, &a) < 0.03 {
                    stale_scrolls += 1;
                    if stale_scrolls >= 2 {
                        break;
                    }
                } else {
                    stale_scrolls = 0;
                }
            }
        }
        Err(format!(
            "scroll_until_text could not find '{query}' after scrolling up to {steps} step(s)"
        ))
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
            false,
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
        let (_, smooth, _, _) = self.desktop.settings();
        let use_phys = self.effective_use_phys(false);
        let _fg_guard = self.enter_fg_guard(false, false)?;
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
            duration_sec.max(0.04),
            smooth,
            false,
            &[],
            use_phys,
            Some("移动光标"),
        )?;
        if !use_phys && self.pid > 0 {
            plat::post_hover(self.pid, self.window_id, Some(self.bounds), end.0, end.1, &[], false)?;
        }
        self.save_cursor_in_window(end.0, end.1);
        Ok(())
    }

    pub fn hover(&mut self, lx: f64, ly: f64) -> Result<(), String> {
        self.move_to(lx, ly, 0.04)
    }

    #[allow(clippy::too_many_arguments)]
    fn click_internal(
        &mut self,
        lx: f64,
        ly: f64,
        button: &str,
        clicks: u32,
        interval_ms: u64,
        action_label: Option<&str>,
        allow_ax_press: bool,
    ) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let (_, smooth, _, _) = self.desktop.settings();
        let use_phys = self.effective_use_phys(false);
        ensure_background_right_click_safe(self.pid, Some(&self.owner), button, use_phys)?;
        let mut fg_guard = self.enter_fg_guard(false, true)?;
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
        if use_phys {
            if let Some(g) = fg_guard.as_mut() {
                g.check()?;
            }
            if self.desktop.hud.is_enabled() {
                self.desktop.hud.cursor(
                    gx,
                    gy,
                    false,
                    Some(&self.owner),
                    Some(label),
                    Some(self.bounds),
                    Some(self.window_id),
                    Some(self.pid),
                );
            }
            plat::post_move(self.pid, self.window_id, Some(self.bounds), gx, gy, false, button, &[], true)?;
            thread::sleep(Duration::from_millis(16));
            if let Some(g) = fg_guard.as_mut() {
                g.record_expected(gx, gy);
                g.check()?;
            }
        } else {
            self.desktop.glide_between(
                start,
                (gx, gy),
                Some(self.bounds),
                self.pid,
                self.window_id,
                Some(&self.owner),
                false,
                button,
                0.03,
                smooth,
                false,
                &[],
                false,
                Some(label),
            )?;
        }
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
            allow_ax_press,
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
        self.click_internal(lx, ly, button, clicks, interval_ms, None, false)
    }

    pub fn double_click(&mut self, lx: f64, ly: f64) -> Result<(), String> {
        self.click_internal(lx, ly, "left", 2, 70, Some("双击"), false)
    }

    pub fn right_click(&mut self, lx: f64, ly: f64) -> Result<(), String> {
        self.click_internal(lx, ly, "right", 1, 70, Some("右键"), false)
    }

    pub fn drag_to(
        &mut self,
        lx: f64,
        ly: f64,
        duration_sec: f64,
        button: &str,
    ) -> Result<(), String> {
        self.drag_to_ex(lx, ly, duration_sec, button, &[], true)
    }

    pub fn drag_to_ex(
        &mut self,
        lx: f64,
        ly: f64,
        duration_sec: f64,
        button: &str,
        modifiers: &[String],
        _straight: bool,
    ) -> Result<(), String> {
        self.drag_to_with_opts(lx, ly, duration_sec, button, modifiers, 28, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn drag_to_with_opts(
        &mut self,
        lx: f64,
        ly: f64,
        duration_sec: f64,
        button: &str,
        modifiers: &[String],
        hold_end_ms: u64,
        system_dnd: bool,
    ) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let use_phys = self.effective_use_phys(system_dnd);
        ensure_background_right_click_safe(self.pid, Some(&self.owner), button, use_phys)?;
        let mut fg_guard = self.enter_fg_guard(system_dnd, true)?;
        let start = self.current_cursor_in_window();
        let end = self.local_to_screen(lx, ly);
        let eff_hold_end = if system_dnd { hold_end_ms.max(40) } else { hold_end_ms };
        let final_pt = self.desktop.execute_drag_gesture(
            start,
            end,
            Some(self.bounds),
            self.pid,
            self.window_id,
            Some(&self.owner),
            duration_sec.max(0.14),
            button,
            modifiers,
            eff_hold_end,
            use_phys,
            fg_guard.as_mut(),
        )?;
        self.save_cursor_in_window(final_pt.0, final_pt.1);
        self.desktop.post_action_pause();
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn drag(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        duration_sec: f64,
        button: &str,
        modifiers: &[String],
        hold_end_ms: u64,
        system_dnd: bool,
    ) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let use_phys = self.effective_use_phys(system_dnd);
        ensure_background_right_click_safe(self.pid, Some(&self.owner), button, use_phys)?;
        let mut fg_guard = self.enter_fg_guard(system_dnd, true)?;
        let start = self.local_to_screen(x1, y1);
        let end = self.local_to_screen(x2, y2);
        let eff_hold_end = if system_dnd { hold_end_ms.max(40) } else { hold_end_ms };
        let final_pt = self.desktop.execute_drag_gesture(
            start,
            end,
            Some(self.bounds),
            self.pid,
            self.window_id,
            Some(&self.owner),
            duration_sec.max(0.14),
            button,
            modifiers,
            eff_hold_end,
            use_phys,
            fg_guard.as_mut(),
        )?;
        self.save_cursor_in_window(final_pt.0, final_pt.1);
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
            let _ = plat::post_move(0, 0, None, orig.x as f64, orig.y as f64, false, "left", &[], true);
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
        let use_phys = self.effective_use_phys(false);
        let _fg_guard = self.enter_fg_guard(false, true)?;
        let (gx, gy) = match (lx, ly) {
            (Some(x), Some(y)) => self.local_to_screen(x, y),
            _ => self.current_cursor_in_window(),
        };
        if use_phys {
            plat::post_move(self.pid, self.window_id, Some(self.bounds), gx, gy, false, "left", &[], true)?;
            thread::sleep(Duration::from_millis(12));
        }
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
            plat::post_scroll(
                self.pid,
                self.window_id,
                Some(self.bounds),
                gx,
                gy,
                clicks,
                horizontal,
                modifiers,
                use_phys,
            )
        })?;
        self.desktop.post_action_pause();
        Ok(())
    }

    pub fn key_down(&mut self, key: &str) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        let use_phys = self.effective_use_phys(false);
        let _fg_guard = self.enter_fg_guard(false, false)?;
        plat::post_key_hold(self.pid, self.window_id, key, true, use_phys)
    }

    pub fn key_up(&mut self, key: &str) -> Result<(), String> {
        let _ = self.refresh();
        let use_phys = self.effective_use_phys(false);
        plat::post_key_hold(self.pid, self.window_id, key, false, use_phys)
    }

    pub fn write(&mut self, text: &str, interval_ms: u64) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        let _ = self.refresh();
        if safety::is_terminal_app(&self.owner) {
            safety::check_terminal_command_safety(text)?;
        }
        let use_phys = self.effective_use_phys(false);
        let _fg_guard = self.enter_fg_guard(false, false)?;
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
        if safety::is_terminal_app(&self.owner) {
            safety::check_terminal_command_safety(text)?;
        }
        let use_phys = self.effective_use_phys(false);
        let _fg_guard = self.enter_fg_guard(false, false)?;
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
        let use_phys = self.effective_use_phys(false);
        let _fg_guard = self.enter_fg_guard(false, false)?;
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
        self.hotkey_with_confirm(keys, false)
    }

    pub fn hotkey_with_confirm(&mut self, keys: &[String], confirm: bool) -> Result<(), String> {
        self.desktop.check_failsafe()?;
        safety::check_high_risk_action(None, keys, confirm)?;
        let _ = self.refresh();
        let use_phys = self.effective_use_phys(false);
        let _fg_guard = self.enter_fg_guard(false, false)?;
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
        let _ = self.refresh();
        let out = if plat::activate_window(self.pid, self.window_id, Some(self.bounds)) {
            format!("activated {} (pid={}, wid={})", self.owner, self.pid, self.window_id)
        } else {
            self.desktop.activate_app(&self.owner)?
        };
        thread::sleep(Duration::from_millis(120));
        let _ = self.refresh();
        Ok(out)
    }

    pub fn clear_hud(&self) {
        self.desktop.clear_hud(Some(&self.owner), Some(self.window_id));
    }
}

fn expand_tilde_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
        #[cfg(windows)]
        let home = std::env::var("USERPROFILE").unwrap_or_default();
        #[cfg(not(windows))]
        let home = std::env::var("HOME").unwrap_or_default();
        if !home.is_empty() {
            if trimmed == "~" {
                return PathBuf::from(home);
            }
            return PathBuf::from(home).join(&trimmed[2..]);
        }
    }
    PathBuf::from(trimmed)
}

fn resolve_file_dialog_targets(
    paths: &[String],
    directory: Option<&str>,
    extensions: &[String],
    select_folder: bool,
) -> Result<(String, Vec<String>), String> {
    let norm_exts: Vec<String> = extensions
        .iter()
        .map(|e| e.trim().trim_start_matches('.').to_lowercase())
        .filter(|e| !e.is_empty())
        .collect();

    if !paths.is_empty() {
        let mut resolved_paths: Vec<PathBuf> = Vec::new();
        for p in paths {
            let pb = expand_tilde_path(p);
            if !pb.exists() {
                return Err(format!("File/path does not exist: {}", pb.display()));
            }
            let canon = fs::canonicalize(&pb).unwrap_or(pb);
            resolved_paths.push(canon);
        }
        let parent_dir = resolved_paths[0]
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut names = Vec::new();
        for p in &resolved_paths {
            if let Some(n) = p.file_name().and_then(|s| s.to_str()) {
                names.push(n.to_string());
            }
        }
        return Ok((parent_dir, names));
    }

    if let Some(dir_raw) = directory.filter(|s| !s.trim().is_empty()) {
        let dir_pb = expand_tilde_path(dir_raw);
        if !dir_pb.is_dir() {
            return Err(format!("Directory does not exist: {}", dir_pb.display()));
        }
        let canon_dir = fs::canonicalize(&dir_pb).unwrap_or(dir_pb);
        let dir_str = canon_dir.to_string_lossy().into_owned();
        if select_folder {
            return Ok((dir_str, Vec::new()));
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(&canon_dir)
            .map_err(|e| format!("Failed to read directory {}: {e}", canon_dir.display()))?
        {
            let Ok(entry) = entry else { continue };
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            if !norm_exts.is_empty() {
                let ext = p
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_lowercase())
                    .unwrap_or_default();
                if !norm_exts.contains(&ext) {
                    continue;
                }
            }
            names.push(name.to_string());
        }
        names.sort();
        if names.is_empty() {
            return Err(format!(
                "No matching files found in \"{}\" (extensions={:?})",
                dir_str, extensions
            ));
        }
        return Ok((dir_str, names));
    }

    Ok((String::new(), Vec::new()))
}

/// Pure filter identifying same-PID modal/floating windows stacked above `target`
/// (including macOS `layer=3..23` floating/modal dialogs that carry `z_index=-1`, as well
/// as same-layer child dialogs stacked in front with `0 <= w.z_index < target.z_index`).
pub fn filter_same_pid_front_modals(
    target: &WindowInfo,
    all_windows: &[WindowInfo],
) -> Vec<WindowInfo> {
    if target.pid == 0 {
        return Vec::new();
    }
    let mut modals: Vec<WindowInfo> = all_windows
        .iter()
        .filter(|w| {
            w.pid == target.pid
                && w.window_id != target.window_id
                && w.bounds.width >= 80
                && w.bounds.height >= 40
                && ((w.layer > target.layer && w.layer < 24)
                    || (w.layer == target.layer
                        && target.z_index >= 0
                        && w.z_index >= 0
                        && w.z_index < target.z_index))
        })
        .cloned()
        .collect();
    modals.sort_by(|a, b| {
        b.layer.cmp(&a.layer).then_with(|| {
            let za = if a.z_index < 0 { i32::MAX } else { a.z_index };
            let zb = if b.z_index < 0 { i32::MAX } else { b.z_index };
            za.cmp(&zb)
        })
    });
    modals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_pid_front_modals_detects_higher_layer_mac_dialogs_and_same_layer_front_z() {
        let main_win = WindowInfo {
            window_id: 138976,
            owner: "剪映专业版".into(),
            pid: 16704,
            title: "剪映专业版".into(),
            layer: 0,
            bounds: Bounds { x: 367, y: 157, width: 1258, height: 840 },
            z_index: 2,
            occluded: true,
        };
        let export_modal = WindowInfo {
            window_id: 139565,
            owner: "剪映专业版".into(),
            pid: 16704,
            title: "导出-12月16日".into(),
            layer: 8,
            bounds: Bounds { x: 676, y: 217, width: 640, height: 720 },
            z_index: -1,
            occluded: false,
        };
        let same_layer_front = WindowInfo {
            window_id: 139570,
            owner: "剪映专业版".into(),
            pid: 16704,
            title: "设置".into(),
            layer: 0,
            bounds: Bounds { x: 500, y: 250, width: 500, height: 400 },
            z_index: 0,
            occluded: false,
        };
        let tiny_tooltip = WindowInfo {
            window_id: 139566,
            owner: "剪映专业版".into(),
            pid: 16704,
            title: "".into(),
            layer: 8,
            bounds: Bounds { x: 20, y: 48, width: 63, height: 20 },
            z_index: -1,
            occluded: false,
        };
        let menubar_noise = WindowInfo {
            window_id: 139599,
            owner: "剪映专业版".into(),
            pid: 16704,
            title: "StatusItem".into(),
            layer: 24,
            bounds: Bounds { x: 0, y: 0, width: 100, height: 40 },
            z_index: -1,
            occluded: false,
        };
        let other_app = WindowInfo {
            window_id: 137027,
            owner: "Antigravity".into(),
            pid: 86144,
            title: "Antigravity".into(),
            layer: 0,
            bounds: Bounds { x: 100, y: 80, width: 1200, height: 900 },
            z_index: 0,
            occluded: false,
        };

        let all = vec![
            main_win.clone(),
            same_layer_front.clone(),
            export_modal.clone(),
            tiny_tooltip,
            menubar_noise,
            other_app,
        ];
        let detected = filter_same_pid_front_modals(&main_win, &all);
        assert_eq!(detected.len(), 2);
        // Higher-layer floating/modal dialog must be prioritized first
        assert_eq!(detected[0].window_id, 139565);
        assert_eq!(detected[1].window_id, 139570);
    }

    #[test]
    fn silent_background_lock_disables_physical_and_foreground_takeover_by_default() {
        // Default environment must never permit hijacking physical mouse or foreground focus.
        if std::env::var("COMPUTER_USE_ALLOW_PHYSICAL_MOUSE").is_err() {
            assert!(!physical_mouse_allowed_by_env());
            let ctrl = DesktopController::new(false);
            ctrl.set_use_physical_mouse(true);
            assert!(!ctrl.settings().0);

            let dummy = WindowInfo {
                window_id: 999999,
                owner: "MockQtApp".into(),
                pid: 99999,
                title: "Mock".into(),
                layer: 0,
                bounds: Bounds {
                    x: 100,
                    y: 100,
                    width: 600,
                    height: 400,
                },
                z_index: 5,
                occluded: true,
            };
            let mut target = AppTarget::from_window(Arc::clone(&ctrl), "MockQtApp".into(), dummy);
            target.set_foreground(true).expect("set_foreground should silently no-op");
            assert!(!target.foreground);
            assert!(!target.effective_use_phys(false));
            assert!(!target.effective_use_phys(true));
        }
    }
}
