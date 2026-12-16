use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::refusal::{refusal_err, RefusalCode};
use crate::types::{Bounds, Point, UiElement, WindowInfo};

const MAX_SNAPSHOTS: usize = 64;
const MAX_CAPTURES: usize = 64;
const MAX_RESIZE_DRIFT_PX: i32 = 12;
const MAX_ELEMENT_DRIFT_PX: i32 = 28;

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct UiSnapshot {
    pub snapshot_id: String,
    pub seq: u64,
    pub window_id: u64,
    pub pid: u32,
    pub pid_start_stamp: Option<(u64, u64)>,
    pub owner: String,
    pub title: String,
    pub window_bounds: Bounds,
    pub tree_revision: u64,
    pub elements: Vec<UiElement>,
    pub created_at: Instant,
}

impl UiSnapshot {
    #[allow(dead_code)]
    pub fn revision_hex(&self) -> String {
        format!("{:016x}", self.tree_revision)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum CaptureScope {
    Window {
        window_id: u64,
        pid: u32,
        pid_start_stamp: Option<(u64, u64)>,
        owner: String,
        bounds: Bounds,
    },
    Desktop {
        region: Option<Bounds>,
        screen_size: (i32, i32),
    },
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct CaptureRecord {
    pub capture_id: String,
    pub seq: u64,
    pub scope: CaptureScope,
    pub image_size: (u32, u32),
    pub created_at: Instant,
}

#[derive(Default)]
struct StoreInner {
    next_snap_seq: u64,
    next_cap_seq: u64,
    snap_order: VecDeque<String>,
    snapshots: HashMap<String, UiSnapshot>,
    cap_order: VecDeque<String>,
    captures: HashMap<String, CaptureRecord>,
}

pub struct SnapshotStore {
    inner: Mutex<StoreInner>,
}

static GLOBAL_STORE: OnceLock<SnapshotStore> = OnceLock::new();

pub fn global_store() -> &'static SnapshotStore {
    GLOBAL_STORE.get_or_init(SnapshotStore::new)
}

pub fn compute_tree_revision(elements: &[UiElement]) -> u64 {
    // Stable FNV-1a 64-bit hash across structural element properties (quantized to 4px grid).
    let mut hash: u64 = 0xcbf29ce484222325;
    let mix_bytes = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= b as u64;
            *h = h.wrapping_mul(0x100000001b3);
        }
        *h ^= 0xff;
        *h = h.wrapping_mul(0x100000001b3);
    };
    for el in elements {
        mix_bytes(&mut hash, el.role.as_bytes());
        mix_bytes(&mut hash, el.label.as_bytes());
        mix_bytes(&mut hash, el.value.as_bytes());
        let q = [
            (el.bounds.x / 4).to_le_bytes(),
            (el.bounds.y / 4).to_le_bytes(),
            (el.bounds.width / 4).to_le_bytes(),
            (el.bounds.height / 4).to_le_bytes(),
        ];
        for bytes in &q {
            mix_bytes(&mut hash, bytes);
        }
    }
    hash
}

pub fn parse_element_token(token: &str) -> Option<(String, usize)> {
    let rest = token.trim().strip_prefix("el_")?;
    let (seq_str, id_str) = rest.split_once('_')?;
    let seq = seq_str.parse::<u64>().ok()?;
    let id = id_str.parse::<usize>().ok()?;
    if seq == 0 || id == 0 {
        return None;
    }
    Some((format!("snap_{seq}"), id))
}

impl SnapshotStore {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(StoreInner::default()),
        }
    }

    /// Register a fresh UI tree snapshot for `win`, tagging every element with a
    /// deterministic `el_<seq>_<id>` token. Returns `(snapshot_id, tree_revision_hex)`.
    #[allow(dead_code)]
    pub fn record_snapshot(
        &self,
        win: &WindowInfo,
        elements: &mut [UiElement],
    ) -> (String, String) {
        self.record_snapshot_with_stamp(win, None, elements)
    }

    pub fn record_snapshot_with_stamp(
        &self,
        win: &WindowInfo,
        pid_start_stamp: Option<(u64, u64)>,
        elements: &mut [UiElement],
    ) -> (String, String) {
        let rev = compute_tree_revision(elements);
        let rev_hex = format!("{rev:016x}");
        let Ok(mut guard) = self.inner.lock() else {
            return ("snap_0".to_string(), rev_hex);
        };
        guard.next_snap_seq += 1;
        let seq = guard.next_snap_seq;
        let snap_id = format!("snap_{seq}");
        for el in elements.iter_mut() {
            el.token = format!("el_{seq}_{}", el.id);
        }
        let snap = UiSnapshot {
            snapshot_id: snap_id.clone(),
            seq,
            window_id: win.window_id,
            pid: win.pid,
            pid_start_stamp,
            owner: win.owner.clone(),
            title: win.title.clone(),
            window_bounds: win.bounds,
            tree_revision: rev,
            elements: elements.to_vec(),
            created_at: Instant::now(),
        };
        guard.snapshots.insert(snap_id.clone(), snap);
        guard.snap_order.push_back(snap_id.clone());
        while guard.snap_order.len() > MAX_SNAPSHOTS {
            if let Some(evicted) = guard.snap_order.pop_front() {
                guard.snapshots.remove(&evicted);
            }
        }
        (snap_id, rev_hex)
    }

    pub fn get_snapshot(&self, snapshot_id: &str) -> Option<UiSnapshot> {
        let guard = self.inner.lock().ok()?;
        guard.snapshots.get(snapshot_id.trim()).cloned()
    }

    /// Validate that `snapshot_id` exists, belongs to `live_win`, its process instance has not
    /// exited/reused its PID, and the window has not resized beyond tolerance.
    pub fn validate_and_resolve_snapshot(
        &self,
        snapshot_id: &str,
        live_win: &WindowInfo,
    ) -> Result<UiSnapshot, String> {
        self.validate_and_resolve_snapshot_with_stamp(snapshot_id, live_win, None)
    }

    pub fn validate_and_resolve_snapshot_with_stamp(
        &self,
        snapshot_id: &str,
        live_win: &WindowInfo,
        live_stamp: Option<(u64, u64)>,
    ) -> Result<UiSnapshot, String> {
        let snap = self.get_snapshot(snapshot_id).ok_or_else(|| {
            refusal_err(
                RefusalCode::SnapshotStale,
                format!("Unknown or expired snapshot_id \"{snapshot_id}\""),
                "Call desktop_inspect_ui to obtain a fresh snapshot_id and element_token",
            )
        })?;
        if snap.window_id != live_win.window_id || snap.pid != live_win.pid {
            return Err(refusal_err(
                RefusalCode::SnapshotStale,
                format!(
                    "Snapshot \"{snapshot_id}\" belongs to wid={} (pid={}), but live target is wid={} (pid={})",
                    snap.window_id, snap.pid, live_win.window_id, live_win.pid
                ),
                "Call desktop_inspect_ui on the target window to refresh snapshot_id",
            ));
        }
        if let Some(expected_stamp) = snap.pid_start_stamp {
            if let Some(cur_stamp) = live_stamp {
                if cur_stamp != expected_stamp {
                    return Err(refusal_err(
                        RefusalCode::ProcessRecycled,
                        format!(
                            "Process pid={} for snapshot \"{snapshot_id}\" exited or its PID was recycled",
                            live_win.pid
                        ),
                        "Re-open or re-inspect target application to bind to the new process instance",
                    ));
                }
            }
        }
        let dw = (live_win.bounds.width - snap.window_bounds.width).abs();
        let dh = (live_win.bounds.height - snap.window_bounds.height).abs();
        if dw > MAX_RESIZE_DRIFT_PX || dh > MAX_RESIZE_DRIFT_PX {
            return Err(refusal_err(
                RefusalCode::SnapshotStale,
                format!(
                    "Window \"{}\" resized since snapshot \"{snapshot_id}\" ({}x{} -> {}x{})",
                    live_win.owner,
                    snap.window_bounds.width,
                    snap.window_bounds.height,
                    live_win.bounds.width,
                    live_win.bounds.height
                ),
                "Call desktop_inspect_ui again before clicking or setting values",
            ));
        }
        Ok(snap)
    }

    /// Resolve an `element_token` (`el_<seq>_<id>`), rebasing its screen coordinates to
    /// `live_win` if the window merely moved without resizing, and rejecting if the window
    /// resized or if `fresh_elements` shows the element vanished.
    #[allow(dead_code)]
    pub fn resolve_element_token(
        &self,
        token: &str,
        live_win_opt: Option<&WindowInfo>,
        fresh_elements: Option<&[UiElement]>,
    ) -> Result<(UiSnapshot, UiElement), String> {
        self.resolve_element_token_with_stamp(token, live_win_opt, None, fresh_elements)
    }

    pub fn resolve_element_token_with_stamp(
        &self,
        token: &str,
        live_win_opt: Option<&WindowInfo>,
        live_stamp: Option<(u64, u64)>,
        fresh_elements: Option<&[UiElement]>,
    ) -> Result<(UiSnapshot, UiElement), String> {
        let (snap_id, el_id) = parse_element_token(token).ok_or_else(|| {
            refusal_err(
                RefusalCode::SnapshotStale,
                format!("Malformed element_token \"{token}\" (expected \"el_<snap>_<id>\")"),
                "Pass a token returned by desktop_inspect_ui",
            )
        })?;

        let snap = if let Some(live_win) = live_win_opt {
            self.validate_and_resolve_snapshot_with_stamp(&snap_id, live_win, live_stamp)?
        } else {
            self.get_snapshot(&snap_id).ok_or_else(|| {
                refusal_err(
                    RefusalCode::SnapshotStale,
                    format!("Snapshot for element_token \"{token}\" has expired"),
                    "Call desktop_inspect_ui again to obtain a fresh token",
                )
            })?
        };

        let mut el = snap
            .elements
            .iter()
            .find(|e| e.id == el_id)
            .cloned()
            .ok_or_else(|| {
                refusal_err(
                    RefusalCode::TargetNotFound,
                    format!("Element id {el_id} not present in snapshot \"{snap_id}\""),
                    "Re-run desktop_inspect_ui and choose a listed element token",
                )
            })?;

        // Rebase screen coordinates cleanly when the window translated on screen without resizing.
        if let Some(live_win) = live_win_opt {
            el.screen_bounds = Bounds {
                x: live_win.bounds.x + el.bounds.x,
                y: live_win.bounds.y + el.bounds.y,
                width: el.bounds.width,
                height: el.bounds.height,
            };
            el.screen_center = Point {
                x: live_win.bounds.x + el.center.x,
                y: live_win.bounds.y + el.center.y,
            };
        }

        // Optional live tree verification: if fresh elements exist and none match role + (label or locality), refuse.
        if let Some(fresh) = fresh_elements {
            if !fresh.is_empty() {
                let still_present = fresh.iter().any(|cur| {
                    let role_ok = cur.role.eq_ignore_ascii_case(&el.role);
                    let label_ok = !el.label.is_empty()
                        && cur.label.trim().eq_ignore_ascii_case(el.label.trim());
                    let dx = (cur.center.x - el.center.x).abs();
                    let dy = (cur.center.y - el.center.y).abs();
                    let near_ok = dx <= MAX_ELEMENT_DRIFT_PX && dy <= MAX_ELEMENT_DRIFT_PX;
                    (role_ok && (label_ok || near_ok)) || (label_ok && near_ok)
                });
                if !still_present {
                    return Err(refusal_err(
                        RefusalCode::SnapshotStale,
                        format!(
                            "Element \"{}\" ({} \"{}\") is no longer at ({},{}) in the live UI tree",
                            token, el.role, el.label, el.center.x, el.center.y
                        ),
                        "UI layout changed or modal closed; call desktop_inspect_ui to refresh tokens",
                    ));
                }
            }
        }

        Ok((snap, el))
    }

    #[allow(dead_code)]
    pub fn record_window_capture(&self, win: &WindowInfo, image_size: (u32, u32)) -> String {
        self.record_window_capture_with_stamp(win, None, image_size)
    }

    pub fn record_window_capture_with_stamp(
        &self,
        win: &WindowInfo,
        pid_start_stamp: Option<(u64, u64)>,
        image_size: (u32, u32),
    ) -> String {
        self.record_capture(
            CaptureScope::Window {
                window_id: win.window_id,
                pid: win.pid,
                pid_start_stamp,
                owner: win.owner.clone(),
                bounds: win.bounds,
            },
            image_size,
        )
    }

    pub fn record_desktop_capture(
        &self,
        region: Option<Bounds>,
        screen_size: (i32, i32),
        image_size: (u32, u32),
    ) -> String {
        self.record_capture(
            CaptureScope::Desktop {
                region,
                screen_size,
            },
            image_size,
        )
    }

    fn record_capture(&self, scope: CaptureScope, image_size: (u32, u32)) -> String {
        let Ok(mut guard) = self.inner.lock() else {
            return "cap_0".to_string();
        };
        guard.next_cap_seq += 1;
        let seq = guard.next_cap_seq;
        let cap_id = format!("cap_{seq}");
        let rec = CaptureRecord {
            capture_id: cap_id.clone(),
            seq,
            scope,
            image_size,
            created_at: Instant::now(),
        };
        guard.captures.insert(cap_id.clone(), rec);
        guard.cap_order.push_back(cap_id.clone());
        while guard.cap_order.len() > MAX_CAPTURES {
            if let Some(evicted) = guard.cap_order.pop_front() {
                guard.captures.remove(&evicted);
            }
        }
        cap_id
    }

    pub fn get_capture(&self, capture_id: &str) -> Option<CaptureRecord> {
        let guard = self.inner.lock().ok()?;
        guard.captures.get(capture_id.trim()).cloned()
    }

    /// Validate that `capture_id` still matches the live target window geometry (or screen size)
    /// and process start stamp.
    #[allow(dead_code)]
    pub fn validate_capture(
        &self,
        capture_id: &str,
        expected_window: Option<&WindowInfo>,
        current_screen: (i32, i32),
    ) -> Result<CaptureRecord, String> {
        self.validate_capture_with_stamp(capture_id, expected_window, None, current_screen)
    }

    pub fn validate_capture_with_stamp(
        &self,
        capture_id: &str,
        expected_window: Option<&WindowInfo>,
        live_stamp: Option<(u64, u64)>,
        current_screen: (i32, i32),
    ) -> Result<CaptureRecord, String> {
        let rec = self.get_capture(capture_id).ok_or_else(|| {
            refusal_err(
                RefusalCode::CaptureStale,
                format!("Unknown or expired capture_id \"{capture_id}\""),
                "Call desktop_screenshot again to obtain a fresh capture_id",
            )
        })?;
        match &rec.scope {
            CaptureScope::Window {
                window_id,
                pid,
                pid_start_stamp,
                owner,
                bounds,
            } => {
                let Some(live) = expected_window else {
                    return Err(refusal_err(
                        RefusalCode::CaptureStale,
                        format!(
                            "Capture \"{capture_id}\" was bound to window \"{owner}\" (wid={window_id}), which is not resolved"
                        ),
                        "Specify the matching app/window or take a fresh screenshot",
                    ));
                };
                if live.window_id != *window_id || live.pid != *pid {
                    return Err(refusal_err(
                        RefusalCode::CaptureStale,
                        format!(
                            "Capture \"{capture_id}\" belongs to wid={window_id}, but target is wid={}",
                            live.window_id
                        ),
                        "Take a fresh desktop_screenshot of the current target window",
                    ));
                }
                if let (Some(expected_st), Some(cur_st)) = (pid_start_stamp, live_stamp) {
                    if *expected_st != cur_st {
                        return Err(refusal_err(
                            RefusalCode::ProcessRecycled,
                            format!(
                                "Process pid={pid} for capture \"{capture_id}\" exited or its PID was recycled"
                            ),
                            "Take a fresh desktop_screenshot of the new process window",
                        ));
                    }
                }
                let dw = (live.bounds.width - bounds.width).abs();
                let dh = (live.bounds.height - bounds.height).abs();
                if dw > MAX_RESIZE_DRIFT_PX || dh > MAX_RESIZE_DRIFT_PX {
                    return Err(refusal_err(
                        RefusalCode::CaptureStale,
                        format!(
                            "Window \"{owner}\" resized since capture \"{capture_id}\" ({}x{} -> {}x{})",
                            bounds.width, bounds.height, live.bounds.width, live.bounds.height
                        ),
                        "Call desktop_screenshot again so coordinates match the resized window",
                    ));
                }
            }
            CaptureScope::Desktop { screen_size, .. } => {
                if current_screen != *screen_size {
                    return Err(refusal_err(
                        RefusalCode::CaptureStale,
                        format!(
                            "Display resolution changed since capture \"{capture_id}\" ({}x{} -> {}x{})",
                            screen_size.0, screen_size.1, current_screen.0, current_screen.1
                        ),
                        "Call desktop_screenshot again to refresh desktop coordinates",
                    ));
                }
            }
        }
        Ok(rec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_win(x: i32, y: i32, w: i32, h: i32) -> WindowInfo {
        WindowInfo {
            window_id: 101,
            owner: "Calculator".into(),
            pid: 4242,
            title: "Calculator".into(),
            layer: 0,
            bounds: Bounds {
                x,
                y,
                width: w,
                height: h,
            },
            z_index: 0,
            occluded: false,
        }
    }

    fn sample_el(id: usize, role: &str, label: &str, cx: i32, cy: i32) -> UiElement {
        UiElement {
            id,
            role: role.into(),
            raw_role: format!("AX{role}"),
            label: label.into(),
            value: String::new(),
            bounds: Bounds {
                x: cx - 20,
                y: cy - 12,
                width: 40,
                height: 24,
            },
            center: Point { x: cx, y: cy },
            screen_bounds: Bounds {
                x: 100 + cx - 20,
                y: 100 + cy - 12,
                width: 40,
                height: 24,
            },
            screen_center: Point {
                x: 100 + cx,
                y: 100 + cy,
            },
            token: String::new(),
            enabled: Some(true),
            selected: None,
            actions: Vec::new(),
        }
    }

    #[test]
    fn snapshot_token_rebases_on_pure_window_translation() {
        let store = SnapshotStore::new();
        let win1 = sample_win(100, 100, 300, 400);
        let mut els = vec![sample_el(1, "Button", "8", 50, 80)];
        let (snap_id, rev) = store.record_snapshot(&win1, &mut els);
        assert_eq!(snap_id, "snap_1");
        assert!(!rev.is_empty());
        assert_eq!(els[0].token, "el_1_1");

        // Move window to (400, 250) without resizing.
        let win_moved = sample_win(400, 250, 300, 400);
        let (_, resolved) = store
            .resolve_element_token("el_1_1", Some(&win_moved), Some(&els))
            .expect("pure translation must stay valid");
        assert_eq!(resolved.center, Point { x: 50, y: 80 });
        assert_eq!(resolved.screen_center, Point { x: 450, y: 330 });
    }

    #[test]
    fn snapshot_refuses_when_window_resized_or_element_vanished() {
        let store = SnapshotStore::new();
        let win1 = sample_win(100, 100, 300, 400);
        let mut els = vec![sample_el(1, "Button", "Submit", 120, 200)];
        store.record_snapshot(&win1, &mut els);

        // Resized beyond 12px tolerance -> snapshot_stale
        let win_resized = sample_win(100, 100, 500, 400);
        let err = store
            .resolve_element_token("el_1_1", Some(&win_resized), None)
            .unwrap_err();
        assert!(err.contains("[REFUSAL:snapshot_stale]"), "got: {err}");

        // Element disappeared in fresh tree -> snapshot_stale
        let other_els = vec![sample_el(1, "Button", "Cancel", 20, 20)];
        let err2 = store
            .resolve_element_token("el_1_1", Some(&win1), Some(&other_els))
            .unwrap_err();
        assert!(err2.contains("[REFUSAL:snapshot_stale]"), "got: {err2}");
    }

    #[test]
    fn capture_refuses_on_window_resize_and_screen_change() {
        let store = SnapshotStore::new();
        let win1 = sample_win(50, 50, 600, 400);
        let cap_win = store.record_window_capture(&win1, (1200, 800));
        assert!(store
            .validate_capture(&cap_win, Some(&win1), (1920, 1080))
            .is_ok());
        let win_resized = sample_win(50, 50, 800, 400);
        let err = store
            .validate_capture(&cap_win, Some(&win_resized), (1920, 1080))
            .unwrap_err();
        assert!(err.contains("[REFUSAL:capture_stale]"), "got: {err}");

        let cap_desk = store.record_desktop_capture(None, (1920, 1080), (1920, 1080));
        assert!(store
            .validate_capture(&cap_desk, None, (1920, 1080))
            .is_ok());
        let err_desk = store
            .validate_capture(&cap_desk, None, (2560, 1440))
            .unwrap_err();
        assert!(err_desk.contains("[REFUSAL:capture_stale]"), "got: {err_desk}");
    }

    #[test]
    fn ring_buffer_evicts_oldest_snapshots_beyond_capacity() {
        let store = SnapshotStore::new();
        let win = sample_win(0, 0, 400, 300);
        for _ in 0..(MAX_SNAPSHOTS + 5) {
            let mut els = vec![sample_el(1, "Button", "OK", 40, 40)];
            store.record_snapshot(&win, &mut els);
        }
        assert!(store.get_snapshot("snap_1").is_none());
        assert!(store.get_snapshot("snap_5").is_none());
        assert!(store
            .get_snapshot(&format!("snap_{}", MAX_SNAPSHOTS + 5))
            .is_some());
    }

    #[test]
    fn snapshot_and_capture_refuse_when_pid_is_recycled() {
        let store = SnapshotStore::new();
        let win = sample_win(10, 10, 500, 400);
        let mut els = vec![sample_el(1, "Button", "OK", 40, 40)];
        let (sid, _) = store.record_snapshot_with_stamp(&win, Some((1000, 1)), &mut els);
        assert!(store
            .validate_and_resolve_snapshot_with_stamp(&sid, &win, Some((1000, 1)))
            .is_ok());
        let err = store
            .validate_and_resolve_snapshot_with_stamp(&sid, &win, Some((1001, 99)))
            .unwrap_err();
        assert!(err.contains("[REFUSAL:process_recycled]"), "got: {err}");

        let cid = store.record_window_capture_with_stamp(&win, Some((1000, 1)), (1000, 800));
        let cerr = store
            .validate_capture_with_stamp(&cid, Some(&win), Some((1001, 99)), (1920, 1080))
            .unwrap_err();
        assert!(cerr.contains("[REFUSAL:process_recycled]"), "got: {cerr}");
    }
}
