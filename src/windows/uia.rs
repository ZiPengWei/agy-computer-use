//! Native Windows COM UI Automation (UIA) tree inspection, background semantic actuation,
//! and UIPI integrity-level access verification.
//!
//! Isolated from `src/windows/mod.rs` raw Win32 FFI types so `windows` crate types never collide.

use std::collections::HashSet;
use std::ffi::c_void;
use std::thread;
use std::time::{Duration, Instant};

use windows::core::BSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, RECT, RPC_E_CHANGED_MODE};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_BSTR, VT_I4};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern,
    ToggleState_On, TreeScope, TreeScope_Children, TreeScope_Element,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId,
    UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId,
    UIA_CustomControlTypeId, UIA_DataItemControlTypeId, UIA_DocumentControlTypeId,
    UIA_EditControlTypeId, UIA_ExpandCollapsePatternId, UIA_GroupControlTypeId,
    UIA_HyperlinkControlTypeId, UIA_InvokePatternId, UIA_IsEnabledPropertyId,
    UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId, UIA_ListControlTypeId,
    UIA_ListItemControlTypeId,
    UIA_MenuBarControlTypeId, UIA_MenuControlTypeId, UIA_MenuItemControlTypeId,
    UIA_NamePropertyId, UIA_PaneControlTypeId, UIA_RadioButtonControlTypeId,
    UIA_ScrollBarControlTypeId, UIA_SelectionItemIsSelectedPropertyId,
    UIA_SelectionItemPatternId, UIA_SliderControlTypeId, UIA_SpinnerControlTypeId,
    UIA_SplitButtonControlTypeId, UIA_TabControlTypeId, UIA_TabItemControlTypeId,
    UIA_TextControlTypeId, UIA_TogglePatternId, UIA_ToggleToggleStatePropertyId,
    UIA_ToolBarControlTypeId, UIA_TreeControlTypeId, UIA_TreeItemControlTypeId,
    UIA_ValuePatternId, UIA_ValueValuePropertyId, UIA_CONTROLTYPE_ID,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

use crate::refusal::{refusal_err, RefusalCode};
use crate::types::{Bounds, Point, UiElement};

#[derive(Debug, Clone)]
pub struct UiaActOutcome {
    pub delivered_via: String,
    pub readback_value: Option<String>,
    pub value_verified: bool,
}

fn ensure_com_init() {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = hr == RPC_E_CHANGED_MODE;
    }
}

fn create_uia() -> Result<IUIAutomation, String> {
    ensure_com_init();
    unsafe {
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("CoCreateInstance(CUIAutomation) failed: {e}"))
    }
}

// ---------------------------------------------------------------------------
// UIPI integrity-level check (detect medium -> high elevation block)
// ---------------------------------------------------------------------------

unsafe fn token_integrity_rid(token: HANDLE) -> Option<u32> {
    let mut needed: u32 = 0;
    let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut needed);
    if needed == 0 || needed > 4096 {
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    if GetTokenInformation(
        token,
        TokenIntegrityLevel,
        Some(buf.as_mut_ptr() as *mut c_void),
        needed,
        &mut needed,
    )
    .is_err()
    {
        return None;
    }
    let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
    let sid = label.Label.Sid;
    if sid.0.is_null() {
        return None;
    }
    let count_ptr = GetSidSubAuthorityCount(sid);
    if count_ptr.is_null() || *count_ptr == 0 {
        return None;
    }
    let idx = (*count_ptr as u32) - 1;
    let rid_ptr = GetSidSubAuthority(sid, idx);
    if rid_ptr.is_null() {
        return None;
    }
    Some(*rid_ptr)
}

unsafe fn process_integrity_rid(process_handle: HANDLE) -> Option<u32> {
    let mut token = HANDLE::default();
    if OpenProcessToken(process_handle, TOKEN_QUERY, &mut token).is_err() {
        return None;
    }
    let rid = token_integrity_rid(token);
    let _ = CloseHandle(token);
    rid
}

/// Verify that Windows UIPI will not silently drop background messages sent to `window_id`.
/// Returns `[REFUSAL:background_uipi_blocked]` when target process runs at a strictly higher
/// integrity level (e.g. Administrator High 0x3000 vs Medium 0x2000).
pub fn check_uipi_for_window(window_id: u64) -> Result<(), String> {
    if window_id == 0 {
        return Ok(());
    }
    unsafe {
        let hwnd = HWND(window_id as usize as *mut c_void);
        let mut target_pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut target_pid));
        if target_pid == 0 || target_pid == GetCurrentProcessId() {
            return Ok(());
        }
        let self_rid = process_integrity_rid(GetCurrentProcess());
        let Ok(proc_handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, target_pid)
        else {
            // Unable to inspect target token (e.g. PPL/Access Denied). If we are Medium (<0x3000),
            // Access Denied on OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION) is itself a strong
            // indicator of elevated/protected UIPI isolation, though fail-open on unknown OS errors.
            return Ok(());
        };
        let target_rid = process_integrity_rid(proc_handle);
        let _ = CloseHandle(proc_handle);

        if let (Some(sr), Some(tr)) = (self_rid, target_rid) {
            if tr > sr {
                return Err(refusal_err(
                    RefusalCode::BackgroundUipiBlocked,
                    format!(
                        "Windows UIPI blocks background input to elevated window wid={window_id} (pid={target_pid}, target_integrity=0x{tr:x} > current_integrity=0x{sr:x})"
                    ),
                    "Restart Antigravity / computer-use as Administrator to control elevated Windows apps",
                ));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Batched UIA tree inspection
// ---------------------------------------------------------------------------

#[allow(non_upper_case_globals)]
fn map_uia_control_type(ct: UIA_CONTROLTYPE_ID) -> (&'static str, bool) {
    // Returns (normalized_role, is_interactive_or_leaf)
    match ct {
        UIA_ButtonControlTypeId | UIA_SplitButtonControlTypeId => ("Button", true),
        UIA_EditControlTypeId => ("TextField", true),
        UIA_DocumentControlTypeId => ("Document", true),
        UIA_CheckBoxControlTypeId => ("CheckBox", true),
        UIA_RadioButtonControlTypeId => ("RadioButton", true),
        UIA_ComboBoxControlTypeId => ("ComboBox", true),
        UIA_HyperlinkControlTypeId => ("Link", true),
        UIA_MenuItemControlTypeId => ("MenuItem", true),
        UIA_TabItemControlTypeId => ("Tab", true),
        UIA_ListItemControlTypeId | UIA_DataItemControlTypeId => ("ListItem", true),
        UIA_TreeItemControlTypeId => ("TreeItem", true),
        UIA_SliderControlTypeId => ("Slider", true),
        UIA_SpinnerControlTypeId => ("Stepper", true),
        UIA_TextControlTypeId => ("Text", false),
        UIA_TabControlTypeId => ("TabGroup", false),
        UIA_ListControlTypeId => ("List", false),
        UIA_TreeControlTypeId => ("Tree", false),
        UIA_ToolBarControlTypeId => ("ToolBar", false),
        UIA_MenuBarControlTypeId => ("MenuBar", false),
        UIA_MenuControlTypeId => ("Menu", false),
        UIA_PaneControlTypeId => ("Pane", false),
        UIA_GroupControlTypeId => ("Group", false),
        UIA_CustomControlTypeId => ("Custom", false),
        UIA_ScrollBarControlTypeId => ("ScrollBar", false),
        _ => ("Control", false),
    }
}

fn variant_to_opt_string(v: &VARIANT) -> Option<String> {
    unsafe {
        if v.Anonymous.Anonymous.vt == VT_BSTR {
            let s = v.Anonymous.Anonymous.Anonymous.bstrVal.to_string();
            let t = s.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn variant_to_opt_bool(v: &VARIANT) -> Option<bool> {
    unsafe {
        let vt = v.Anonymous.Anonymous.vt;
        if vt == VT_BOOL {
            Some(v.Anonymous.Anonymous.Anonymous.boolVal.as_bool())
        } else if vt == VT_I4 {
            Some(v.Anonymous.Anonymous.Anonymous.lVal == ToggleState_On.0)
        } else {
            None
        }
    }
}

fn build_scan_cache_request(uia: &IUIAutomation) -> Result<IUIAutomationCacheRequest, String> {
    unsafe {
        let req = uia
            .CreateCacheRequest()
            .map_err(|e| format!("CreateCacheRequest failed: {e}"))?;
        for prop in [
            UIA_ControlTypePropertyId,
            UIA_NamePropertyId,
            UIA_IsPasswordPropertyId,
            UIA_AutomationIdPropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_IsEnabledPropertyId,
            UIA_IsOffscreenPropertyId,
            UIA_ToggleToggleStatePropertyId,
            UIA_SelectionItemIsSelectedPropertyId,
        ] {
            let _ = req.AddProperty(prop);
        }
        let _ = req.SetTreeScope(TreeScope(TreeScope_Element.0 | TreeScope_Children.0));
        Ok(req)
    }
}

/// Scan modern & Win32 UI elements inside `window_id` via batched COM UI Automation.
pub fn scan_uia_elements(
    window_id: u64,
    bounds: Bounds,
    max_elements: usize,
    include_static_text: bool,
) -> Vec<UiElement> {
    if window_id == 0 {
        return Vec::new();
    }
    let Ok(uia) = create_uia() else {
        return Vec::new();
    };
    let Ok(cache_req) = build_scan_cache_request(&uia) else {
        return Vec::new();
    };
    let hwnd = HWND(window_id as usize as *mut c_void);
    let Ok(root) = (unsafe { uia.ElementFromHandleBuildCache(hwnd, &cache_req) }) else {
        return Vec::new();
    };

    struct WalkCtx {
        bounds: Bounds,
        win_area: f64,
        include_static_text: bool,
        max_collect: usize,
        visited: usize,
        results: Vec<UiElement>,
        seen: HashSet<(String, String, i32, i32)>,
    }

    unsafe fn walk(
        elem: &IUIAutomationElement,
        cache_req: &IUIAutomationCacheRequest,
        depth: usize,
        logical_depth: usize,
        ctx: &mut WalkCtx,
    ) {
        if ctx.visited >= 2500
            || depth > 36
            || logical_depth > 20
            || ctx.results.len() >= ctx.max_collect
        {
            return;
        }
        ctx.visited += 1;

        let ct = elem.CachedControlType().unwrap_or(UIA_CONTROLTYPE_ID(0));
        if ct == UIA_ScrollBarControlTypeId {
            return;
        }
        // Hard privacy fence: password fields and their entire subtrees are never read or listed.
        let is_pwd = elem
            .CachedIsPassword()
            .map(|b| b.as_bool())
            .unwrap_or(false);
        if is_pwd {
            return;
        }
        let (role, is_inter) = map_uia_control_type(ct);

        let offscreen = elem
            .CachedIsOffscreen()
            .map(|b| b.as_bool())
            .unwrap_or(false);
        if depth > 0 && offscreen {
            return;
        }

        let rect: RECT = elem.CachedBoundingRectangle().unwrap_or_default();
        let gw = rect.right - rect.left;
        let gh = rect.bottom - rect.top;

        let name = elem
            .CachedName()
            .ok()
            .map(|b| b.to_string().trim().to_string())
            .unwrap_or_default();
        let should_read_val = matches!(
            role,
            "TextField" | "ComboBox" | "Slider" | "Document" | "ProgressBar" | "Spinner"
        ) || (ctx.include_static_text && role == "Text" && name.is_empty());
        let val = if should_read_val {
            elem.GetCurrentPropertyValue(UIA_ValueValuePropertyId)
                .ok()
                .and_then(|v| variant_to_opt_string(&v))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let auto_id = elem
            .CachedAutomationId()
            .ok()
            .map(|b| b.to_string().trim().to_string())
            .unwrap_or_default();
        let enabled = elem.CachedIsEnabled().ok().map(|b| b.as_bool());
        let selected = elem
            .GetCachedPropertyValue(UIA_SelectionItemIsSelectedPropertyId)
            .ok()
            .and_then(|v| variant_to_opt_bool(&v))
            .or_else(|| {
                elem.GetCachedPropertyValue(UIA_ToggleToggleStatePropertyId)
                    .ok()
                    .and_then(|v| variant_to_opt_bool(&v))
            });

        let label = if !name.is_empty() {
            name.clone()
        } else if !auto_id.is_empty() && is_inter {
            auto_id.clone()
        } else {
            String::new()
        };

        let mut emitted = false;
        let is_static = ctx.include_static_text && role == "Text";
        if depth > 0 && (is_inter || is_static) && gw >= 6 && gh >= 6 {
            let area = (gw as f64) * (gh as f64);
            let within_window = rect.right >= ctx.bounds.x - 8
                && rect.left <= ctx.bounds.x + ctx.bounds.width + 8
                && rect.bottom >= ctx.bounds.y - 8
                && rect.top <= ctx.bounds.y + ctx.bounds.height + 8;
            if within_window && (area / ctx.win_area < 0.85 || matches!(role, "TextField" | "Document"))
            {
                let short_label: String = label.chars().take(100).collect();
                let short_val: String = val.chars().take(100).collect();
                if !short_label.is_empty() || !short_val.is_empty() || (is_inter && gw <= 140 && gh <= 90)
                {
                    let lx = (rect.left - ctx.bounds.x).clamp(0, ctx.bounds.width.max(1) - 1);
                    let ly = (rect.top - ctx.bounds.y).clamp(0, ctx.bounds.height.max(1) - 1);
                    let lw = gw.clamp(1, (ctx.bounds.width - lx).max(1));
                    let lh = gh.clamp(1, (ctx.bounds.height - ly).max(1));
                    let key = (role.to_string(), short_label.clone(), lx / 10, ly / 10);
                    if ctx.seen.insert(key) {
                        emitted = true;
                        ctx.results.push(UiElement {
                            id: 0,
                            role: role.to_string(),
                            raw_role: format!("UIA_{role}"),
                            label: short_label,
                            value: short_val,
                            bounds: Bounds {
                                x: lx,
                                y: ly,
                                width: lw,
                                height: lh,
                            },
                            center: Point {
                                x: lx + lw / 2,
                                y: ly + lh / 2,
                            },
                            screen_bounds: Bounds {
                                x: rect.left,
                                y: rect.top,
                                width: gw,
                                height: gh,
                            },
                            screen_center: Point {
                                x: rect.left + gw / 2,
                                y: rect.top + gh / 2,
                            },
                            token: String::new(),
                            enabled,
                            selected,
                            actions: Vec::new(),
                        });
                    }
                }
            }
        }

        // Anonymous wrappers in Electron/Chromium/WPF trees do not burn logical depth.
        let is_anon_wrapper = !emitted
            && name.is_empty()
            && val.is_empty()
            && auto_id.is_empty()
            && matches!(role, "Pane" | "Group" | "Custom" | "Control");
        let next_logical = if is_anon_wrapper {
            logical_depth
        } else {
            logical_depth + 1
        };

        if let Ok(children) = elem.GetCachedChildren() {
            if let Ok(len) = children.Length() {
                for i in 0..len {
                    if ctx.visited >= 2500 || ctx.results.len() >= ctx.max_collect {
                        break;
                    }
                    if let Ok(ch) = children.GetElement(i) {
                        // Refresh each child's cached children layer in one RPC batch.
                        if let Ok(built) = ch.BuildUpdatedCache(cache_req) {
                            walk(&built, cache_req, depth + 1, next_logical, ctx);
                        } else {
                            walk(&ch, cache_req, depth + 1, next_logical, ctx);
                        }
                    }
                }
            }
        }
    }

    let mut ctx = WalkCtx {
        bounds,
        win_area: bounds.area().max(1.0),
        include_static_text,
        max_collect: max_elements.max(1) * 2,
        visited: 0,
        results: Vec::new(),
        seen: HashSet::new(),
    };

    unsafe {
        walk(&root, &cache_req, 0, 0, &mut ctx);
    }

    ctx.results
        .sort_by_key(|e| (e.bounds.y / 14, e.bounds.x));
    ctx.results.truncate(max_elements.max(1));
    for (idx, item) in ctx.results.iter_mut().enumerate() {
        item.id = idx + 1;
    }
    ctx.results
}

// ---------------------------------------------------------------------------
// Background semantic UIA actuation (Invoke / Toggle / Select / SetValue)
// ---------------------------------------------------------------------------

unsafe fn find_uia_element_at_point(
    uia: &IUIAutomation,
    hwnd: HWND,
    gx: i32,
    gy: i32,
) -> Option<IUIAutomationElement> {
    let mut target_pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut target_pid));

    // Fast path: ElementFromPoint verified to belong to target_pid.
    if let Ok(pt_el) = uia.ElementFromPoint(windows::Win32::Foundation::POINT { x: gx, y: gy }) {
        let el_pid = pt_el.CurrentProcessId().unwrap_or(0) as u32;
        if target_pid == 0 || el_pid == target_pid {
            return Some(pt_el);
        }
    }

    // Background/occluded path: bounded bounding-box walk rooted at hwnd.
    let cache_req = build_scan_cache_request(uia).ok()?;
    let root = uia.ElementFromHandleBuildCache(hwnd, &cache_req).ok()?;
    let mut best: Option<(IUIAutomationElement, i64)> = None;
    let mut visited = 0usize;

    unsafe fn walk_hit(
        elem: &IUIAutomationElement,
        cache_req: &IUIAutomationCacheRequest,
        gx: i32,
        gy: i32,
        depth: usize,
        visited: &mut usize,
        best: &mut Option<(IUIAutomationElement, i64)>,
    ) {
        if *visited >= 600 || depth > 22 {
            return;
        }
        *visited += 1;
        if let Ok(r) = elem.CachedBoundingRectangle() {
            let w = (r.right - r.left) as i64;
            let h = (r.bottom - r.top) as i64;
            if w > 0 && h > 0 {
                if gx >= r.left - 4 && gx <= r.right + 4 && gy >= r.top - 4 && gy <= r.bottom + 4 {
                    let area = w * h;
                    let replace = best.as_ref().map(|(_, ba)| area <= *ba).unwrap_or(true);
                    if replace {
                        *best = Some((elem.clone(), area));
                    }
                } else if depth > 0 {
                    return;
                }
            }
        }
        if let Ok(children) = elem.GetCachedChildren() {
            if let Ok(len) = children.Length() {
                for i in 0..len {
                    if *visited >= 600 {
                        break;
                    }
                    if let Ok(ch) = children.GetElement(i) {
                        if let Ok(built) = ch.BuildUpdatedCache(cache_req) {
                            walk_hit(&built, cache_req, gx, gy, depth + 1, visited, best);
                        } else {
                            walk_hit(&ch, cache_req, gx, gy, depth + 1, visited, best);
                        }
                    }
                }
            }
        }
    }

    walk_hit(&root, &cache_req, gx, gy, 0, &mut visited, &mut best);
    best.map(|(el, _)| el)
}

/// Try semantic background click (Invoke / Toggle / SelectionItem / ExpandCollapse) via UIA.
pub fn uia_click_at_point(window_id: u64, gx: f64, gy: f64, clicks: u32) -> bool {
    if window_id == 0 || clicks > 1 {
        return false;
    }
    let Ok(uia) = create_uia() else {
        return false;
    };
    let hwnd = HWND(window_id as usize as *mut c_void);
    unsafe {
        let Some(el) = find_uia_element_at_point(&uia, hwnd, gx.round() as i32, gy.round() as i32)
        else {
            return false;
        };
        if let Ok(invoke) = el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
        {
            if invoke.Invoke().is_ok() {
                return true;
            }
        }
        if let Ok(toggle) = el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
        {
            if toggle.Toggle().is_ok() {
                return true;
            }
        }
        if let Ok(sel) =
            el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        {
            if sel.Select().is_ok() {
                return true;
            }
        }
        if let Ok(exp) = el
            .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
        {
            if exp.Expand().is_ok() {
                return true;
            }
        }
    }
    false
}

/// Try semantic background text write via UIA `ValuePattern::SetValue` with readback verification.
pub fn uia_set_value_in_window(
    window_id: u64,
    text: &str,
    target_pt: Option<(f64, f64)>,
) -> Option<UiaActOutcome> {
    if window_id == 0 {
        return None;
    }
    let uia = create_uia().ok()?;
    let hwnd = HWND(window_id as usize as *mut c_void);
    unsafe {
        let mut target_pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut target_pid));

        let el = if let Some((gx, gy)) = target_pt {
            find_uia_element_at_point(&uia, hwnd, gx.round() as i32, gy.round() as i32)?
        } else {
            let focused = uia.GetFocusedElement().ok()?;
            let el_pid = focused.CurrentProcessId().unwrap_or(0) as u32;
            if target_pid > 0 && el_pid != target_pid {
                return None;
            }
            focused
        };

        if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
            return None;
        }
        let vp = el
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok()?;
        let bstr = BSTR::from(text);
        vp.SetValue(&bstr).ok()?;
        // Adaptive settle polling: exits immediately on Win32/UWP controls, waits up to 120ms for async Electron/WebView2.
        let deadline = Instant::now() + Duration::from_millis(120);
        let mut after = vp
            .CurrentValue()
            .ok()
            .map(|b| b.to_string())
            .unwrap_or_default();
        let mut verified = after == text || after.contains(text);
        while !verified && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(8));
            after = vp
                .CurrentValue()
                .ok()
                .map(|b| b.to_string())
                .unwrap_or_default();
            verified = after == text || after.contains(text);
        }
        Some(UiaActOutcome {
            delivered_via: "uia_value_pattern".into(),
            readback_value: Some(after),
            value_verified: verified,
        })
    }
}

/// Full semantic action entrypoint on Windows for `desktop_act`.
pub fn uia_act_in_window(
    window_id: u64,
    gx: f64,
    gy: f64,
    action: &str,
    value: Option<&str>,
) -> Result<UiaActOutcome, String> {
    check_uipi_for_window(window_id)?;
    let act = action.trim().to_lowercase();
    let uia = create_uia()?;
    let hwnd = HWND(window_id as usize as *mut c_void);
    unsafe {
        let el = find_uia_element_at_point(&uia, hwnd, gx.round() as i32, gy.round() as i32);
        if let Some(ref e) = el {
            if e.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
                return Err(refusal_err(
                    RefusalCode::PolicyDenied,
                    "Target is a protected password field; reading or modifying it via semantic UIA is blocked",
                    "Ask the user to enter credentials manually (or use desktop_annotate to guide them)",
                ));
            }
        }
        match act.as_str() {
            "set_value" => {
                let txt = value.unwrap_or("");
                if let Some(outcome) = uia_set_value_in_window(window_id, txt, Some((gx, gy))) {
                    Ok(outcome)
                } else {
                    Err(refusal_err(
                        RefusalCode::BackgroundUnavailable,
                        "Target control does not support UIA ValuePattern in background",
                        "Click the field and use desktop_batch write/paste_text or desktop_browser",
                    ))
                }
            }
            "focus" => {
                if let Some(e) = el {
                    e.SetFocus()
                        .map_err(|err| format!("UIA SetFocus failed: {err}"))?;
                    Ok(UiaActOutcome {
                        delivered_via: "uia_focus".into(),
                        readback_value: None,
                        value_verified: true,
                    })
                } else {
                    Err(refusal_err(
                        RefusalCode::TargetNotFound,
                        "No UIA control found at target point for focus",
                        "Refresh with desktop_inspect_ui",
                    ))
                }
            }
            "toggle" => {
                if let Some(e) = el {
                    if let Ok(tp) =
                        e.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    {
                        tp.Toggle()
                            .map_err(|err| format!("UIA Toggle failed: {err}"))?;
                        let after = tp.CurrentToggleState().ok().map(|s| format!("{s:?}"));
                        return Ok(UiaActOutcome {
                            delivered_via: "uia_toggle_pattern".into(),
                            readback_value: after,
                            value_verified: true,
                        });
                    }
                }
                Err(refusal_err(
                    RefusalCode::BackgroundUnavailable,
                    "Control does not expose UIA TogglePattern",
                    "Use click action instead",
                ))
            }
            "select" => {
                if let Some(e) = el {
                    if let Ok(sp) = e.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                        UIA_SelectionItemPatternId,
                    ) {
                        sp.Select()
                            .map_err(|err| format!("UIA Select failed: {err}"))?;
                        let selected = sp.CurrentIsSelected().map(|b| b.as_bool()).unwrap_or(true);
                        return Ok(UiaActOutcome {
                            delivered_via: "uia_selection_pattern".into(),
                            readback_value: Some(selected.to_string()),
                            value_verified: selected,
                        });
                    }
                }
                Err(refusal_err(
                    RefusalCode::BackgroundUnavailable,
                    "Control does not expose UIA SelectionItemPattern",
                    "Use click action instead",
                ))
            }
            "click" | "invoke" | "double_click" => {
                let clicks = if act == "double_click" { 2 } else { 1 };
                if uia_click_at_point(window_id, gx, gy, clicks) {
                    return Ok(UiaActOutcome {
                        delivered_via: "uia_semantic".into(),
                        readback_value: None,
                        value_verified: true,
                    });
                }
                crate::windows::post_click_in_window(
                    window_id, gx, gy, "left", clicks, 65, 0, false,
                )?;
                Ok(UiaActOutcome {
                    delivered_via: "win32_post_message".into(),
                    readback_value: None,
                    value_verified: false,
                })
            }
            other => Err(format!("Unsupported desktop_act action: {other}")),
        }
    }
}
