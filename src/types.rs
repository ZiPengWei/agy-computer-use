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
