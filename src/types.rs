use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Bounds {
    pub fn area(&self) -> f64 {
        (self.width.max(0) as f64) * (self.height.max(0) as f64)
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        let bx = self.x as f64;
        let by = self.y as f64;
        x >= bx && x <= bx + (self.width as f64) && y >= by && y <= by + (self.height as f64)
    }

    pub fn intersection_area(&self, other: &Bounds) -> f64 {
        let x1 = self.x.max(other.x);
        let y1 = self.y.max(other.y);
        let x2 = (self.x + self.width).min(other.x + other.width);
        let y2 = (self.y + self.height).min(other.y + other.height);
        if x2 <= x1 || y2 <= y1 {
            0.0
        } else {
            ((x2 - x1) as f64) * ((y2 - y1) as f64)
        }
    }

    pub fn clamp_point(&self, x: f64, y: f64) -> (f64, f64) {
        let min_x = (self.x as f64) + 2.0;
        let max_x = ((self.x + self.width) as f64 - 2.0).max(min_x);
        let min_y = (self.y as f64) + 2.0;
        let max_y = ((self.y + self.height) as f64 - 2.0).max(min_y);
        (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Permissions {
    pub screen_recording: bool,
    pub accessibility: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActiveApp {
    pub name: String,
    pub bundle_id: String,
    pub pid: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WindowInfo {
    pub window_id: u64,
    pub owner: String,
    pub pid: u32,
    pub title: String,
    pub layer: i32,
    pub bounds: Bounds,
    pub z_index: i32,
    pub occluded: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UiElement {
    pub id: usize,
    pub role: String,
    pub raw_role: String,
    pub label: String,
    pub value: String,
    pub bounds: Bounds,
    pub center: Point,
    pub screen_bounds: Bounds,
    pub screen_center: Point,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OcrLine {
    pub text: String,
    pub confidence: f64,
    pub bounds: Bounds,
    pub center: Point,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TextMatch {
    pub index: usize,
    pub text: String,
    pub matched: String,
    pub query: String,
    pub source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub role: String,
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub element_id: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub element_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub snapshot_id: String,
    pub score: f64,
    pub bounds: Bounds,
    pub center: Point,
    pub screen_center: Point,
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IconMatch {
    pub score: f64,
    pub bounds: Bounds,
    pub center: Point,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShellOutput {
    pub returncode: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MenuItemInfo {
    pub path: Vec<String>,
    pub enabled: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub shortcut: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileDialogResult {
    pub ok: bool,
    pub directory: String,
    pub selected_files: Vec<String>,
    pub selected_count: usize,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub save_as: String,
    pub confirmed: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub button_clicked: String,
    pub message: String,
}

/// Expand common Chinese/English app names, bundle IDs, and executable aliases so
/// subfolder-installed apps (e.g. `/Applications/设计/VideoFusion-macOS.app` for "剪映")
/// resolve instantaneously on both macOS and Windows.
pub fn expand_app_aliases(query: &str) -> Vec<String> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let ql = q.to_lowercase();
    let mut out = vec![q.to_string()];

    const GROUPS: &[&[&str]] = &[
        &["剪映", "剪映专业版", "jianying", "jianyingpro", "videofusion-macos", "videofusion", "com.lemon.lvpro", "capcut", "com.lemon.lvoverseas"],
        &["微信", "wechat", "weixin", "com.tencent.xinwechat"],
        &["企业微信", "wecom", "weworkmac", "wxwork", "com.tencent.weworkmac"],
        &["钉钉", "dingtalk", "com.alibaba.dingtalkmac"],
        &["飞书", "feishu", "lark", "com.electron.lark", "com.bytedance.lark"],
        &["计算器", "calculator", "com.apple.calculator"],
        &["文本编辑", "textedit", "记事本", "notepad", "com.apple.textedit"],
        &["访达", "finder", "资源管理器", "explorer", "com.apple.finder"],
        &["系统设置", "系统偏好设置", "system settings", "system preferences", "com.apple.systempreferences"],
        &["safari", "safari浏览器", "com.apple.safari"],
        &["chrome", "google chrome", "谷歌浏览器", "com.google.chrome"],
        &["edge", "microsoft edge", "com.microsoft.edgemac"],
        &["备忘录", "notes", "com.apple.notes"],
        &["终端", "terminal", "com.apple.terminal"],
        &["预览", "preview", "com.apple.preview"],
        &["wps", "wps office", "com.kingsoft.wpsoffice.mac"],
        &["photoshop", "adobe photoshop"],
        &["figma", "com.figma.desktop"],
        &["vscode", "vs code", "visual studio code", "com.microsoft.vscode"],
    ];

    for group in GROUPS {
        let matched = group.iter().any(|&a| {
            let al = a.to_lowercase();
            ql == al || (ql.chars().count() >= 2 && al.chars().count() >= 3 && (al.contains(&ql) || ql.contains(&al)))
        });
        if matched {
            for &alias in *group {
                if !out.iter().any(|e| e.eq_ignore_ascii_case(alias)) {
                    out.push(alias.to_string());
                }
            }
        }
    }
    out
}

/// Normalize menu labels for resilient matching across trailing ellipses (`…`/`...`),
/// Windows shortcut tabs (`\tCtrl+O`), and Win32 access mnemonics (`(&O)` / `&`).
pub fn normalize_menu_label(raw: &str) -> String {
    let before_tab = raw.split('\t').next().unwrap_or(raw).trim();
    let mut s = before_tab.to_string();
    // Strip Windows parenthesized mnemonic like "打开(&O)"
    if let Some(pos) = s.find("(&") {
        if let Some(end_rel) = s[pos..].find(')') {
            s.replace_range(pos..=pos + end_rel, "");
        }
    }
    s = s.replace('&', "");
    loop {
        let trimmed = s.trim();
        if let Some(stripped) = trimmed.strip_suffix("...") {
            s = stripped.to_string();
        } else if let Some(stripped) = trimmed.strip_suffix('…') {
            s = stripped.to_string();
        } else {
            s = trimmed.to_string();
            break;
        }
    }
    s.to_lowercase()
}

pub fn menu_segment_matches(item_title: &str, pattern: &str) -> bool {
    let norm_item = normalize_menu_label(item_title);
    if norm_item.is_empty() {
        return false;
    }
    for alt in pattern.split('|') {
        let norm_alt = normalize_menu_label(alt);
        if norm_alt.is_empty() {
            continue;
        }
        if norm_item == norm_alt {
            return true;
        }
    }
    false
}

pub fn current_platform_name() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "macos"
    }
    #[cfg(target_os = "windows")]
    {
        "windows"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        std::env::consts::OS
    }
}
