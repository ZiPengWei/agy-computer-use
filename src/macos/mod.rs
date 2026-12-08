pub mod ax;
pub mod hud;
pub mod ocr;

use std::fs;
use std::process::Command;
use std::ptr;
use std::time::{SystemTime, UNIX_EPOCH};

use image::RgbaImage;
use objc::runtime::Object;
use objc::{class, msg_send, sel, sel_impl};

use crate::macos::ax::{
    cfstr, kCFBooleanTrue, nsstring_from_str, nsstring_to_string, AXIsProcessTrusted,
    AXIsProcessTrustedWithOptions, AutoReleasePool, CFRelease, CGDisplayPixelsHigh,
    CGDisplayPixelsWide, CGEventCreate, CGEventGetLocation, CGMainDisplayID,
    CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess,
};
use crate::types::{ActiveApp, Bounds, Permissions, Point, ShellOutput};
use crate::vision_tools::load_rgba_from_path;

pub fn check_permissions(prompt: bool) -> Permissions {
    let mut screen_ok = unsafe { CGPreflightScreenCaptureAccess() };
    let mut ax_ok = unsafe { AXIsProcessTrusted() };

    if prompt {
        if !screen_ok {
            screen_ok = unsafe { CGRequestScreenCaptureAccess() };
        }
        if !ax_ok {
            let _pool = AutoReleasePool::new();
            unsafe {
                let key = cfstr("AXTrustedCheckOptionPrompt");
                let dict: *mut Object = msg_send![
                    class!(NSDictionary),
                    dictionaryWithObject: kCFBooleanTrue as *mut Object
                    forKey: key as *mut Object
                ];
                ax_ok = AXIsProcessTrustedWithOptions(dict as *const _);
                CFRelease(key);
            }
        }
    }

    Permissions {
        screen_recording: screen_ok,
        accessibility: ax_ok,
    }
}

pub fn screen_size() -> (i32, i32) {
    unsafe {
        let did = CGMainDisplayID();
        (CGDisplayPixelsWide(did) as i32, CGDisplayPixelsHigh(did) as i32)
    }
}

pub fn physical_position() -> Point {
    unsafe {
        let ev = CGEventCreate(ptr::null());
        if ev.is_null() {
            return Point { x: 0, y: 0 };
        }
        let loc = CGEventGetLocation(ev);
        CFRelease(ev as *const _);
        Point {
            x: loc.x.round() as i32,
            y: loc.y.round() as i32,
        }
    }
}

fn temp_png_path(prefix: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("{prefix}_{}_{nanos}.png", std::process::id()))
}

pub fn screenshot(region: Option<Bounds>) -> Result<RgbaImage, String> {
    let tmp = temp_png_path("cua_mac_shot");
    let mut cmd = Command::new("/usr/sbin/screencapture");
    cmd.args(["-x", "-t", "png"]);
    if let Some(r) = region {
        cmd.args(["-R", &format!("{},{},{},{}", r.x, r.y, r.width, r.height)]);
    }
    cmd.arg(&tmp);
    let out = cmd.output().map_err(|e| format!("screencapture failed: {e}"))?;
    let res = if out.status.success() {
        load_rgba_from_path(&tmp)
    } else {
        Err(format!(
            "screencapture exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ))
    };
    let _ = fs::remove_file(&tmp);
    res
}

pub fn screenshot_window(window_id: u64) -> Result<RgbaImage, String> {
    let tmp = temp_png_path("cua_mac_win");
    let out = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-o", "-l", &window_id.to_string()])
        .arg(&tmp)
        .output()
        .map_err(|e| format!("screencapture -l failed: {e}"))?;
    let res = if out.status.success() {
        load_rgba_from_path(&tmp)
    } else {
        Err(format!(
            "screencapture -l {window_id} exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ))
    };
    let _ = fs::remove_file(&tmp);
    res
}

pub fn active_app() -> ActiveApp {
    let _pool = AutoReleasePool::new();
    unsafe {
        let ws: *mut Object = msg_send![class!(NSWorkspace), sharedWorkspace];
        if ws.is_null() {
            return ActiveApp::default();
        }
        let app: *mut Object = msg_send![ws, frontmostApplication];
        if app.is_null() {
            return ActiveApp::default();
        }
        let name_obj: *mut Object = msg_send![app, localizedName];
        let bid_obj: *mut Object = msg_send![app, bundleIdentifier];
        let pid: i32 = msg_send![app, processIdentifier];
        ActiveApp {
            name: nsstring_to_string(name_obj),
            bundle_id: nsstring_to_string(bid_obj),
            pid: pid.max(0) as u32,
        }
    }
}

pub fn open_app(app_name: &str, background: bool) -> Result<(), String> {
    let mut cmd = Command::new("/usr/bin/open");
    if background {
        cmd.arg("-g");
    }
    cmd.args(["-a", app_name]);
    let status = cmd
        .status()
        .map_err(|e| format!("open -a {app_name} failed: {e}"))?;
    if !status.success() {
        return Err(format!("open -a {app_name} exited with {status}"));
    }
    Ok(())
}

pub fn run_applescript(script: &str) -> Result<String, String> {
    let out = Command::new("/usr/bin/osascript")
        .args(["-e", script])
        .output()
        .map_err(|e| format!("osascript failed: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn activate_app(app_name: &str) -> Result<String, String> {
    let safe = app_name.replace('\\', "\\\\").replace('"', "\\\"");
    run_applescript(&format!("tell application \"{safe}\" to activate"))
}

pub fn quit_app(app_name: &str) -> Result<String, String> {
    let safe = app_name.replace('\\', "\\\\").replace('"', "\\\"");
    run_applescript(&format!("tell application \"{safe}\" to quit"))
}

pub fn run_shell(command: &str) -> Result<ShellOutput, String> {
    let out = Command::new("/bin/sh")
        .args(["-c", command])
        .output()
        .map_err(|e| format!("shell exec failed: {e}"))?;
    Ok(ShellOutput {
        returncode: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

pub fn set_clipboard_text(text: &str) {
    let _pool = AutoReleasePool::new();
    unsafe {
        let pb: *mut Object = msg_send![class!(NSPasteboard), generalPasteboard];
        if pb.is_null() {
            return;
        }
        let _: isize = msg_send![pb, clearContents];
        let ns_txt = nsstring_from_str(text);
        let ns_type = nsstring_from_str("public.utf8-plain-text");
        let _: objc::runtime::BOOL = msg_send![pb, setString: ns_txt forType: ns_type];
    }
}
