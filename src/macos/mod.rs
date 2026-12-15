pub mod ax;
pub mod hud;
pub mod ocr;
pub mod skylight;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use image::RgbaImage;
use objc::runtime::Object;
use objc::{class, msg_send, sel, sel_impl};

use crate::macos::ax::{
    cfstr, kCFBooleanTrue, nsstring_from_str, nsstring_to_string, AXIsProcessTrusted,
    AXIsProcessTrustedWithOptions, AutoReleasePool, CFRelease, CGDisplayPixelsHigh,
    CGDisplayPixelsWide, CGEventCreate, CGEventGetLocation, CGMainDisplayID,
    CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess,
};
use crate::types::{expand_app_aliases, ActiveApp, Bounds, Permissions, Point, ShellOutput};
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
        // Pump CFRunLoop briefly so NSWorkspace processes live activation notifications
        // even inside long-running stdin/stdout MCP daemon processes without an NSRunLoop.
        ax::CFRunLoopRunInMode(ax::kCFRunLoopDefaultMode, 0.002, false);

        let mut app: *mut Object = ptr::null_mut();
        if let Some(ax_pid) = ax::ax_focused_app_pid() {
            app = msg_send![
                class!(NSRunningApplication),
                runningApplicationWithProcessIdentifier: ax_pid as i32
            ];
        }
        if app.is_null() {
            let ws: *mut Object = msg_send![class!(NSWorkspace), sharedWorkspace];
            if !ws.is_null() {
                app = msg_send![ws, frontmostApplication];
            }
        }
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

fn read_plist_strings(path: &Path, keys: &[&str]) -> Vec<String> {
    if !path.is_file() {
        return Vec::new();
    }
    let _pool = AutoReleasePool::new();
    let mut vals = Vec::new();
    unsafe {
        let ns_path = nsstring_from_str(&path.to_string_lossy());
        let dict: *mut Object = msg_send![class!(NSDictionary), dictionaryWithContentsOfFile: ns_path];
        if dict.is_null() {
            return vals;
        }
        for k in keys {
            let ns_k = nsstring_from_str(k);
            let obj: *mut Object = msg_send![dict, objectForKey: ns_k];
            if !obj.is_null() {
                let is_str: objc::runtime::BOOL = msg_send![obj, isKindOfClass: class!(NSString)];
                if is_str == objc::runtime::YES {
                    let s = nsstring_to_string(obj).trim().to_string();
                    if !s.is_empty() {
                        vals.push(s);
                    }
                }
            }
        }
    }
    vals
}

fn bundle_names_for_app(bundle_path: &Path) -> Vec<String> {
    let mut names = Vec::new();
    if let Some(stem) = bundle_path.file_stem().and_then(|s| s.to_str()) {
        names.push(stem.to_string());
    }
    let contents = bundle_path.join("Contents");
    names.extend(read_plist_strings(
        &contents.join("Info.plist"),
        &["CFBundleDisplayName", "CFBundleName", "CFBundleIdentifier"],
    ));
    let res = contents.join("Resources");
    for lproj in ["zh-Hans.lproj", "zh_CN.lproj", "Base.lproj", "en.lproj"] {
        names.extend(read_plist_strings(
            &res.join(lproj).join("InfoPlist.strings"),
            &["CFBundleDisplayName", "CFBundleName"],
        ));
    }
    names
}

fn collect_app_bundles(dir: &Path, depth: usize, max_depth: usize, out: &mut Vec<PathBuf>) {
    if depth > max_depth || !dir.is_dir() {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        if p.extension().and_then(|s| s.to_str()).map(|e| e.eq_ignore_ascii_case("app")).unwrap_or(false) {
            out.push(p);
        } else if depth < max_depth {
            collect_app_bundles(&p, depth + 1, max_depth, out);
        }
    }
}

static BUNDLE_INDEX_CACHE: OnceLock<Mutex<Option<(Instant, Vec<(PathBuf, Vec<String>)>)>>> =
    OnceLock::new();

fn cached_installed_app_bundles() -> Vec<(PathBuf, Vec<String>)> {
    let lock = BUNDLE_INDEX_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = lock.lock() {
        if let Some((ts, ref cached)) = *guard {
            if ts.elapsed() < Duration::from_secs(60) {
                return cached.clone();
            }
        }
    }
    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Applications/Utilities"),
    ];
    if let Ok(home) = std::env::var("HOME") {
        roots.push(PathBuf::from(home).join("Applications"));
    }
    let mut bundles = Vec::new();
    for r in roots {
        collect_app_bundles(&r, 0, 3, &mut bundles);
    }
    let indexed: Vec<(PathBuf, Vec<String>)> = bundles
        .into_iter()
        .map(|b| {
            let names_l = bundle_names_for_app(&b)
                .into_iter()
                .map(|n| n.to_lowercase())
                .collect();
            (b, names_l)
        })
        .collect();
    if let Ok(mut guard) = lock.lock() {
        *guard = Some((Instant::now(), indexed.clone()));
    }
    indexed
}

/// Resolve an application query (Chinese display name, English name, alias, bundle ID, or path)
/// to an installed `.app` bundle path, including apps inside subfolders like `/Applications/设计/`.
pub fn resolve_installed_app_bundle(query: &str) -> Option<PathBuf> {
    let qt = query.trim();
    if qt.is_empty() {
        return None;
    }
    let direct = PathBuf::from(qt);
    if direct.exists()
        && direct
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("app"))
            .unwrap_or(false)
    {
        return Some(direct);
    }

    let aliases = expand_app_aliases(qt);
    let aliases_lower: Vec<String> = aliases.iter().map(|a| a.to_lowercase()).collect();

    // Fast path 1: Spotlight mdfind across expanded aliases
    let mut clauses = Vec::new();
    for a in aliases.iter().take(10) {
        let esc = a.replace('\\', "\\\\").replace('\'', "\\'");
        clauses.push(format!("kMDItemDisplayName == '*{esc}*'cd"));
        clauses.push(format!("kMDItemFSName == '*{esc}*'cd"));
        if esc.contains('.') {
            clauses.push(format!("kMDItemCFBundleIdentifier == '{esc}'cd"));
        }
    }
    if !clauses.is_empty() {
        let mdfind_expr = format!(
            "kMDItemContentType == 'com.apple.application-bundle' && ({})",
            clauses.join(" || ")
        );
        if let Ok(out) = Command::new("/usr/bin/mdfind").arg(&mdfind_expr).output() {
            if out.status.success() {
                let mut best: Option<(i32, PathBuf)> = None;
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    let p = PathBuf::from(line.trim());
                    if !p.exists() {
                        continue;
                    }
                    let ps = p.to_string_lossy();
                    // Prefer /Applications and /System/Applications over caches/trash/backups
                    let mut score = if ps.starts_with("/Applications/") || ps.starts_with("/System/Applications/") {
                        100
                    } else if ps.contains("/Applications/") {
                        80
                    } else if ps.contains("/Library/") || ps.contains("/.Trash/") || ps.contains("/DerivedData/") {
                        -50
                    } else {
                        20
                    };
                    let names = bundle_names_for_app(&p);
                    let names_l: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
                    if names_l.iter().any(|n| aliases_lower.contains(n)) {
                        score += 60;
                    } else if names_l.iter().any(|n| aliases_lower.iter().any(|a| n.contains(a) || a.contains(n))) {
                        score += 25;
                    }
                    // Prefer shallower paths
                    score -= (p.components().count() as i32) * 2;
                    if best.as_ref().map(|(bs, _)| score > *bs).unwrap_or(true) {
                        best = Some((score, p));
                    }
                }
                if let Some((score, path)) = best {
                    if score > 0 {
                        return Some(path);
                    }
                }
            }
        }
    }

    // Fast path 2: Cached recursive walk of /Applications, /System/Applications, ~/Applications (works even if Spotlight is off)
    let bundles = cached_installed_app_bundles();

    let mut best: Option<(i32, PathBuf)> = None;
    for (b, names_l) in bundles {
        let mut score = 0;
        if names_l.iter().any(|n| aliases_lower.contains(n)) {
            score = 100;
        } else if names_l.iter().any(|n| {
            aliases_lower
                .iter()
                .any(|a| a.chars().count() >= 2 && (n.contains(a) || a.contains(n)))
        }) {
            score = 50;
        }
        if score > 0 {
            score -= (b.components().count() as i32) * 2;
            if best.as_ref().map(|(bs, _)| score > *bs).unwrap_or(true) {
                best = Some((score, b));
            }
        }
    }
    best.map(|(_, p)| p)
}

pub fn open_app(app_name: &str, background: bool) -> Result<(), String> {
    let trimmed = app_name.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let mut cmd = Command::new("/usr/bin/open");
        if background {
            cmd.arg("-g");
        }
        cmd.arg(trimmed);
        let status = cmd
            .status()
            .map_err(|e| format!("open {trimmed} failed: {e}"))?;
        if !status.success() {
            return Err(format!("open {trimmed} exited with {status}"));
        }
        return Ok(());
    }

    if let Some(bundle) = resolve_installed_app_bundle(trimmed) {
        let mut cmd = Command::new("/usr/bin/open");
        if background {
            cmd.arg("-g");
        }
        cmd.arg(&bundle);
        let status = cmd
            .status()
            .map_err(|e| format!("open {} failed: {e}", bundle.display()))?;
        if status.success() {
            return Ok(());
        }
    }

    if trimmed.contains('.') && !trimmed.contains(' ') && !trimmed.contains('/') {
        let mut cmd = Command::new("/usr/bin/open");
        if background {
            cmd.arg("-g");
        }
        cmd.args(["-b", trimmed]);
        if let Ok(status) = cmd.status() {
            if status.success() {
                return Ok(());
            }
        }
    }

    let mut cmd = Command::new("/usr/bin/open");
    if background {
        cmd.arg("-g");
    }
    cmd.args(["-a", trimmed]);
    let status = cmd
        .status()
        .map_err(|e| format!("open -a {trimmed} failed: {e}"))?;
    if !status.success() {
        return Err(format!("open -a {trimmed} exited with {status}"));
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
    if let Some(win) = ax::resolve_app_window(app_name, 0) {
        if ax::activate_pid_window(win.pid, win.window_id, Some(win.bounds)) {
            return Ok(format!("activated {} (pid={})", win.owner, win.pid));
        }
    }
    if let Some(bundle) = resolve_installed_app_bundle(app_name) {
        let status = Command::new("/usr/bin/open").arg(&bundle).status();
        if let Ok(s) = status {
            if s.success() {
                return Ok(format!("activated {}", bundle.display()));
            }
        }
    }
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
