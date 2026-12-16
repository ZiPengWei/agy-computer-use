use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hud_client::{plugin_root, stop_hud_daemon};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GITHUB_REPO: &str = "ZiPengWei/agy-computer-use";

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckInfo {
    pub current_version: String,
    pub latest_version: String,
    pub latest_tag: String,
    pub update_available: bool,
    pub release_title: String,
    pub release_notes: String,
    pub release_url: String,
    pub published_at: String,
    pub asset_zip_url: String,
    pub asset_bin_url: String,
    pub platform: String,
    pub install_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateApplyInfo {
    pub ok: bool,
    pub updated: bool,
    pub already_latest: bool,
    pub previous_version: String,
    pub target_version: String,
    pub platform: String,
    pub install_dir: String,
    pub release_title: String,
    pub release_url: String,
    pub message: String,
}

pub fn current_arch_platform() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "darwin-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "darwin-x64"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "win32-x64"
    }
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64")
    )))]
    {
        "unknown"
    }
}

fn binary_filename() -> &'static str {
    #[cfg(windows)]
    {
        "computer-use.exe"
    }
    #[cfg(not(windows))]
    {
        "computer-use"
    }
}

fn release_binary_asset_name(plat: &str) -> String {
    if plat.starts_with("win32") {
        format!("computer-use-{plat}.exe")
    } else {
        format!("computer-use-{plat}")
    }
}

pub fn resolve_install_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("ANTIGRAVITY_PLUGIN_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let root = plugin_root();
    if root.join("plugin.json").exists() && !root.join("Cargo.toml").exists() {
        return root;
    }
    #[cfg(windows)]
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".to_string());
    #[cfg(not(windows))]
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());

    PathBuf::from(home)
        .join(".gemini")
        .join("config")
        .join("plugins")
        .join("computer-use")
}

pub fn cleanup_old_binaries() {
    let install_dir = resolve_install_dir();
    let plat = current_arch_platform();
    let bin_dir = install_dir.join("bin").join(plat);
    for name in [
        "computer-use.old",
        "computer-use.exe.old",
        "computer-use.new",
        "computer-use.exe.new",
    ] {
        let candidate = bin_dir.join(name);
        if candidate.exists() {
            let _ = fs::remove_file(candidate);
        }
    }
}

pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let stripped = raw.trim().trim_start_matches(['v', 'V']);
    let core = stripped.split(['-', '+']).next().unwrap_or(stripped);
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(c), Some(l)) => l > c,
        _ => false,
    }
}

fn new_hidden_cmd(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn curl_executable() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        if Path::new("/usr/bin/curl").exists() {
            "/usr/bin/curl"
        } else {
            "curl"
        }
    }
    #[cfg(target_os = "windows")]
    {
        if Path::new(r"C:\Windows\System32\curl.exe").exists() {
            r"C:\Windows\System32\curl.exe"
        } else {
            "curl.exe"
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        "curl"
    }
}

fn http_get_text(url: &str, timeout_sec: u32) -> Result<String, String> {
    let t_str = timeout_sec.to_string();
    let out = new_hidden_cmd(curl_executable())
        .args([
            "-fsSL",
            "--max-time",
            &t_str,
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: agy-computer-use",
            url,
        ])
        .output();

    match out {
        Ok(o) if o.status.success() => {
            Ok(String::from_utf8_lossy(&o.stdout).into_owned())
        }
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            #[cfg(windows)]
            {
                if let Ok(ps_txt) = ps_http_get_text(url, timeout_sec) {
                    return Ok(ps_txt);
                }
            }
            Err(format!("HTTP GET failed ({url}): {err}"))
        }
        Err(e) => {
            #[cfg(windows)]
            {
                if let Ok(ps_txt) = ps_http_get_text(url, timeout_sec) {
                    return Ok(ps_txt);
                }
            }
            Err(format!("Failed to run curl for {url}: {e}"))
        }
    }
}

#[cfg(windows)]
fn ps_http_get_text(url: &str, timeout_sec: u32) -> Result<String, String> {
    let script = format!(
        "[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; \
         $r = Invoke-WebRequest -Uri '{}' -UseBasicParsing -TimeoutSec {} \
         -Headers @{{ 'User-Agent'='agy-computer-use'; 'Accept'='application/vnd.github+json' }}; \
         [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Write-Output $r.Content",
        url.replace('\'', "''"),
        timeout_sec
    );
    let out = new_hidden_cmd("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .output()
        .map_err(|e| format!("PowerShell HTTP GET failed: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn http_resolve_latest_tag_via_redirect() -> Result<String, String> {
    let url = format!("https://github.com/{GITHUB_REPO}/releases/latest");
    let out = new_hidden_cmd(curl_executable())
        .args([
            "-fsSLI",
            "--max-time",
            "12",
            "-o",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
            "-w",
            "%{url_effective}",
            "-H",
            "User-Agent: agy-computer-use",
            &url,
        ])
        .output()
        .map_err(|e| format!("Redirect probe failed: {e}"))?;

    if !out.status.success() {
        return Err(format!(
            "Redirect probe exited with error: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let effective = String::from_utf8_lossy(&out.stdout).trim().to_string();
    extract_tag_from_release_url(&effective)
        .ok_or_else(|| format!("Could not parse release tag from URL: {effective}"))
}

fn extract_tag_from_release_url(url: &str) -> Option<String> {
    let idx = url.find("/releases/tag/")?;
    let tail = &url[idx + "/releases/tag/".len()..];
    let tag = tail.split(['?', '#', '/']).next()?.trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

fn http_download_file(url: &str, dest: &Path, timeout_sec: u32) -> Result<u64, String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create directory {}: {e}", parent.display()))?;
    }
    let t_str = timeout_sec.to_string();
    let dest_str = dest.to_string_lossy().into_owned();
    let out = new_hidden_cmd(curl_executable())
        .args([
            "-fsSL",
            "--max-time",
            &t_str,
            "-H",
            "User-Agent: agy-computer-use",
            "-o",
            &dest_str,
            url,
        ])
        .output();

    let ok = match out {
        Ok(o) if o.status.success() => true,
        _ => {
            #[cfg(windows)]
            {
                let script = format!(
                    "[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; \
                     Invoke-WebRequest -Uri '{}' -OutFile '{}' -UseBasicParsing -TimeoutSec {}",
                    url.replace('\'', "''"),
                    dest_str.replace('\'', "''"),
                    timeout_sec
                );
                new_hidden_cmd("powershell")
                    .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script])
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false)
            }
            #[cfg(not(windows))]
            {
                false
            }
        }
    };

    if !ok {
        let _ = fs::remove_file(dest);
        return Err(format!("Failed to download {url}"));
    }
    let meta = fs::metadata(dest)
        .map_err(|e| format!("Downloaded file missing ({}): {e}", dest.display()))?;
    if meta.len() < 100_000 {
        let _ = fs::remove_file(dest);
        return Err(format!(
            "Downloaded artifact too small ({} bytes) from {url}",
            meta.len()
        ));
    }
    Ok(meta.len())
}

pub fn check_latest_release() -> Result<UpdateCheckInfo, String> {
    let plat = current_arch_platform().to_string();
    let install_dir = resolve_install_dir().to_string_lossy().into_owned();
    let api_url = std::env::var("COMPUTER_USE_RELEASE_API_URL").unwrap_or_else(|_| {
        format!("https://api.github.com/repos/{GITHUB_REPO}/releases/latest")
    });
    let bin_asset_name = release_binary_asset_name(&plat);

    if let Ok(raw_json) = http_get_text(&api_url, 12) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw_json) {
            if let Some(tag) = v.get("tag_name").and_then(Value::as_str) {
                let latest_tag = tag.trim().to_string();
                let latest_version = latest_tag.trim_start_matches(['v', 'V']).to_string();
                let release_title = v
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&latest_tag)
                    .to_string();
                let release_notes = v
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let release_url = v
                    .get("html_url")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        format!("https://github.com/{GITHUB_REPO}/releases/tag/{latest_tag}")
                    });
                let published_at = v
                    .get("published_at")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();

                let mut asset_zip_url = format!(
                    "https://github.com/{GITHUB_REPO}/releases/download/{latest_tag}/computer-use-plugin.zip"
                );
                let mut asset_bin_url = format!(
                    "https://github.com/{GITHUB_REPO}/releases/download/{latest_tag}/{bin_asset_name}"
                );
                if let Some(assets) = v.get("assets").and_then(Value::as_array) {
                    for a in assets {
                        let name = a.get("name").and_then(Value::as_str).unwrap_or("");
                        let dl = a
                            .get("browser_download_url")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if dl.is_empty() {
                            continue;
                        }
                        if name == "computer-use-plugin.zip" {
                            asset_zip_url = dl.to_string();
                        } else if name == bin_asset_name {
                            asset_bin_url = dl.to_string();
                        }
                    }
                }

                return Ok(UpdateCheckInfo {
                    current_version: CURRENT_VERSION.to_string(),
                    update_available: is_newer_version(CURRENT_VERSION, &latest_version),
                    latest_version,
                    latest_tag,
                    release_title,
                    release_notes,
                    release_url,
                    published_at,
                    asset_zip_url,
                    asset_bin_url,
                    platform: plat,
                    install_dir,
                });
            }
        }
    }

    // Fallback: GitHub HTML redirect (immune to 60/hr unauthenticated API rate limits)
    let latest_tag = http_resolve_latest_tag_via_redirect()?;
    let latest_version = latest_tag.trim_start_matches(['v', 'V']).to_string();
    let release_url = format!("https://github.com/{GITHUB_REPO}/releases/tag/{latest_tag}");
    let asset_zip_url = format!(
        "https://github.com/{GITHUB_REPO}/releases/download/{latest_tag}/computer-use-plugin.zip"
    );
    let asset_bin_url = format!(
        "https://github.com/{GITHUB_REPO}/releases/download/{latest_tag}/{bin_asset_name}"
    );
    Ok(UpdateCheckInfo {
        current_version: CURRENT_VERSION.to_string(),
        update_available: is_newer_version(CURRENT_VERSION, &latest_version),
        latest_version,
        release_title: latest_tag.clone(),
        release_notes: String::new(),
        latest_tag,
        release_url,
        published_at: String::new(),
        asset_zip_url,
        asset_bin_url,
        platform: plat,
        install_dir,
    })
}

fn extract_zip_archive(zip_path: &Path, out_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(out_dir)
        .map_err(|e| format!("Failed to create extract dir {}: {e}", out_dir.display()))?;
    let zip_str = zip_path.to_string_lossy().into_owned();
    let out_str = out_dir.to_string_lossy().into_owned();

    #[cfg(target_os = "macos")]
    {
        if Path::new("/usr/bin/ditto").exists() {
            let status = new_hidden_cmd("/usr/bin/ditto")
                .args(["-x", "-k", &zip_str, &out_str])
                .status();
            if let Ok(s) = status {
                if s.success() {
                    return Ok(());
                }
            }
        }
        let unzip_cmd = if Path::new("/usr/bin/unzip").exists() {
            "/usr/bin/unzip"
        } else {
            "unzip"
        };
        let out = new_hidden_cmd(unzip_cmd)
            .args(["-q", "-o", &zip_str, "-d", &out_str])
            .output()
            .map_err(|e| format!("Failed to extract zip: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        return Err(format!(
            "unzip failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    #[cfg(target_os = "windows")]
    {
        let tar_cmd = if Path::new(r"C:\Windows\System32\tar.exe").exists() {
            r"C:\Windows\System32\tar.exe"
        } else {
            "tar.exe"
        };
        if let Ok(s) = new_hidden_cmd(tar_cmd)
            .args(["-xf", &zip_str, "-C", &out_str])
            .status()
        {
            if s.success() {
                return Ok(());
            }
        }
        let script = format!(
            "Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
            zip_str.replace('\'', "''"),
            out_str.replace('\'', "''")
        );
        let out = new_hidden_cmd("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script])
            .output()
            .map_err(|e| format!("Expand-Archive failed: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        return Err(format!(
            "Expand-Archive error: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (zip_str, out_str);
        Err("Unsupported platform for zip extraction".into())
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    if !src.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dst)
        .map_err(|e| format!("Failed to create dir {}: {e}", dst.display()))?;
    for entry in fs::read_dir(src)
        .map_err(|e| format!("Failed to read dir {}: {e}", src.display()))?
    {
        let entry = entry.map_err(|e| format!("Dir entry error: {e}"))?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if src_path.is_file() {
            fs::copy(&src_path, &dst_path).map_err(|e| {
                format!(
                    "Failed to copy {} -> {}: {e}",
                    src_path.display(),
                    dst_path.display()
                )
            })?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn set_executable_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(0o755);
        let _ = fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
fn set_executable_mode(_path: &Path) {}

fn prepare_and_verify_binary(staged_bin: &Path) -> Result<String, String> {
    set_executable_mode(staged_bin);

    #[cfg(target_os = "macos")]
    {
        let bin_str = staged_bin.to_string_lossy().into_owned();
        if Path::new("/usr/bin/xattr").exists() {
            let _ = new_hidden_cmd("/usr/bin/xattr")
                .args(["-cr", &bin_str])
                .output();
        }
        if Path::new("/usr/bin/codesign").exists() {
            let _ = new_hidden_cmd("/usr/bin/codesign")
                .args(["--force", "--sign", "-", &bin_str])
                .output();
        }
    }

    #[cfg(target_os = "windows")]
    {
        // Strip NTFS Mark-of-the-Web alternate data stream if present
        let zone_path = format!("{}:Zone.Identifier", staged_bin.display());
        let _ = fs::remove_file(zone_path);
    }

    let out = new_hidden_cmd(&staged_bin.to_string_lossy())
        .arg("--version")
        .output()
        .map_err(|e| format!("Smoke-test execution of downloaded binary failed: {e}"))?;

    if !out.status.success() {
        return Err(format!(
            "Downloaded binary failed smoke-test (exit {:?}): {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let ver_line = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !ver_line.starts_with("computer-use") {
        return Err(format!(
            "Downloaded binary returned unexpected --version output: {ver_line}"
        ));
    }
    Ok(ver_line)
}

fn sync_bundle_files(extracted_root: &Path, install_dir: &Path) -> Result<(), String> {
    for file_name in ["plugin.json", "README.md", "README_EN.md", "LICENSE"] {
        let src = extracted_root.join(file_name);
        if src.is_file() {
            fs::copy(&src, install_dir.join(file_name)).map_err(|e| {
                format!("Failed to update {file_name}: {e}")
            })?;
        }
    }
    for subdir in ["agents", "assets", "docs", "scripts", "skills"] {
        let src = extracted_root.join(subdir);
        if src.is_dir() {
            let dst = install_dir.join(subdir);
            let _ = fs::remove_dir_all(&dst);
            copy_dir_recursive(&src, &dst)?;
        }
    }
    #[cfg(unix)]
    {
        set_executable_mode(&install_dir.join("scripts").join("run-mcp.sh"));
        set_executable_mode(&install_dir.join("scripts").join("run-cli.sh"));
    }

    let mcp_cfg = install_dir.join("mcp_config.json");
    if !mcp_cfg.exists() {
        #[cfg(windows)]
        let cmd_path = install_dir.join("scripts").join("run-mcp.cmd");
        #[cfg(not(windows))]
        let cmd_path = install_dir.join("scripts").join("run-mcp.sh");
        let cfg = serde_json::json!({
            "mcpServers": {
                "computer-use": {
                    "command": cmd_path.to_string_lossy(),
                    "args": []
                }
            }
        });
        let _ = fs::write(
            mcp_cfg,
            serde_json::to_string_pretty(&cfg).unwrap_or_default(),
        );
    }
    Ok(())
}

pub fn perform_self_update(force: bool) -> Result<UpdateApplyInfo, String> {
    cleanup_old_binaries();
    let info = check_latest_release()?;
    if !force && !info.update_available {
        return Ok(UpdateApplyInfo {
            ok: true,
            updated: false,
            already_latest: true,
            previous_version: CURRENT_VERSION.to_string(),
            target_version: info.latest_version.clone(),
            platform: info.platform,
            install_dir: info.install_dir,
            release_title: info.release_title,
            release_url: info.release_url,
            message: format!("当前已是最新版本 v{}", CURRENT_VERSION),
        });
    }

    let install_dir = PathBuf::from(&info.install_dir);
    let plat = info.platform.clone();
    let bin_name = binary_filename();
    let target_bin_dir = install_dir.join("bin").join(&plat);
    let target_bin = target_bin_dir.join(bin_name);
    let staged_new_bin = target_bin_dir.join(format!("{bin_name}.new"));
    let old_bin = target_bin_dir.join(format!("{bin_name}.old"));

    fs::create_dir_all(&target_bin_dir).map_err(|e| {
        format!(
            "Failed to create plugin binary directory {}: {e}",
            target_bin_dir.display()
        )
    })?;

    let staging_dir = install_dir
        .join(".runtime")
        .join(format!("update-staging-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging_dir);
    fs::create_dir_all(&staging_dir)
        .map_err(|e| format!("Failed to create update staging dir: {e}"))?;

    let result = (|| -> Result<UpdateApplyInfo, String> {
        let zip_path = staging_dir.join("plugin.zip");
        let extracted_dir = staging_dir.join("extracted");
        let mut extracted_root: Option<PathBuf> = None;

        if http_download_file(&info.asset_zip_url, &zip_path, 90).is_ok()
            && extract_zip_archive(&zip_path, &extracted_dir).is_ok()
        {
            let nested = extracted_dir.join("computer-use");
            if nested.join("plugin.json").exists() {
                extracted_root = Some(nested);
            } else if extracted_dir.join("plugin.json").exists() {
                extracted_root = Some(extracted_dir.clone());
            }
        }

        let _ = fs::remove_file(&staged_new_bin);
        if let Some(ref root) = extracted_root {
            let bundled_bin = root.join("bin").join(&plat).join(bin_name);
            if bundled_bin.is_file() {
                fs::copy(&bundled_bin, &staged_new_bin).map_err(|e| {
                    format!("Failed to stage binary from zip: {e}")
                })?;
            } else {
                http_download_file(&info.asset_bin_url, &staged_new_bin, 90)?;
            }
        } else {
            http_download_file(&info.asset_bin_url, &staged_new_bin, 90)?;
        }

        // Verify downloaded binary BEFORE touching installed binary or files
        let _ver_line = match prepare_and_verify_binary(&staged_new_bin) {
            Ok(v) => v,
            Err(e) => {
                let _ = fs::remove_file(&staged_new_bin);
                return Err(e);
            }
        };

        // Stop HUD daemon cleanly so next action spawns HUD from the updated binary
        let _ = stop_hud_daemon();

        // Atomic swap safe while current process is running on both macOS and Windows
        let _ = fs::remove_file(&old_bin);
        let had_existing = target_bin.exists();
        if had_existing {
            fs::rename(&target_bin, &old_bin).map_err(|e| {
                let _ = fs::remove_file(&staged_new_bin);
                format!(
                    "Failed to move existing binary {} aside: {e}",
                    target_bin.display()
                )
            })?;
        }

        if let Err(e) = fs::rename(&staged_new_bin, &target_bin) {
            if had_existing {
                let _ = fs::rename(&old_bin, &target_bin);
            }
            let _ = fs::remove_file(&staged_new_bin);
            return Err(format!(
                "Failed to atomically install new binary {}: {e}",
                target_bin.display()
            ));
        }

        // Unlink old binary immediately on macOS (best-effort on Windows)
        let _ = fs::remove_file(&old_bin);

        // Sync plugin manifest, skills, scripts, assets, and docs from archive
        if let Some(ref root) = extracted_root {
            sync_bundle_files(root, &install_dir)?;
        }

        Ok(UpdateApplyInfo {
            ok: true,
            updated: true,
            already_latest: false,
            previous_version: CURRENT_VERSION.to_string(),
            target_version: info.latest_version.clone(),
            platform: plat,
            install_dir: install_dir.to_string_lossy().into_owned(),
            release_title: info.release_title.clone(),
            release_url: info.release_url.clone(),
            message: format!(
                "已成功将 Computer Use 从 v{} 热升级至 v{}",
                CURRENT_VERSION, info.latest_version
            ),
        })
    })();

    let _ = fs::remove_dir_all(&staging_dir);
    result
}

pub fn trigger_host_mcp_reload() -> bool {
    let csrf = match std::env::var("ANTIGRAVITY_CSRF_TOKEN") {
        Ok(v) if !v.trim().is_empty() => v,
        _ => return false,
    };
    let addr = std::env::var("ANTIGRAVITY_LS_ADDRESS")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "localhost:5387".to_string());
    let url = format!(
        "http://{addr}/exa.language_server_pb.LanguageServerService/RefreshMcpServers"
    );
    new_hidden_cmd(curl_executable())
        .args([
            "-sf",
            "--max-time",
            "3",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "-H",
            &format!("x-codeium-csrf-token: {csrf}"),
            "-d",
            r#"{"serverName":"computer-use_computer-use"}"#,
            &url,
        ])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}
