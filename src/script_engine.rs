use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use image::RgbaImage;
use rhai::serde::to_dynamic;
use rhai::{Array, Dynamic, Engine, EvalAltResult, Scope};
use serde_json::{json, Value};

use crate::controller::{AppTarget, DesktopController};
use crate::types::Bounds;
use crate::vision_tools::{
    catmull_rom_subdivide, crop_logical_roi, draw_coordinate_grid, draw_coordinate_grid_with_offset,
    generate_shape_strokes,
};

pub struct ExecOutput {
    pub logs: Vec<String>,
    pub images: Vec<(String, RgbaImage)>,
    pub result: Option<String>,
}

// ---------------------------------------------------------------------------
// Declarative JSON batch executor (`desktop_batch`)
// ---------------------------------------------------------------------------

fn val_f64(v: &Value, key: &str, default: f64) -> f64 {
    v.get(key)
        .and_then(|x| x.as_f64().or_else(|| x.as_i64().map(|i| i as f64)))
        .unwrap_or(default)
}

fn val_i32(v: &Value, key: &str, default: i32) -> i32 {
    v.get(key)
        .and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f.round() as i64)))
        .map(|i| i as i32)
        .unwrap_or(default)
}

fn val_u32(v: &Value, key: &str, default: u32) -> u32 {
    val_i32(v, key, default as i32).max(0) as u32
}

fn val_bool(v: &Value, key: &str, default: bool) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn val_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn val_point_pair(v: &Value, key: &str) -> Option<(f64, f64)> {
    let arr = v.get(key)?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64().or_else(|| arr[0].as_i64().map(|i| i as f64))?;
    let y = arr[1].as_f64().or_else(|| arr[1].as_i64().map(|i| i as f64))?;
    Some((x, y))
}

fn val_bounds(v: &Value, key: &str) -> Option<Bounds> {
    let arr = v.get(key)?.as_array()?;
    if arr.len() < 4 {
        return None;
    }
    let x = arr[0].as_i64().or_else(|| arr[0].as_f64().map(|f| f.round() as i64))? as i32;
    let y = arr[1].as_i64().or_else(|| arr[1].as_f64().map(|f| f.round() as i64))? as i32;
    let w = arr[2].as_i64().or_else(|| arr[2].as_f64().map(|f| f.round() as i64))? as i32;
    let h = arr[3].as_i64().or_else(|| arr[3].as_f64().map(|f| f.round() as i64))? as i32;
    if w <= 0 || h <= 0 {
        return None;
    }
    Some(Bounds {
        x,
        y,
        width: w,
        height: h,
    })
}

fn val_string_list(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn is_non_skippable_refusal(err: &str) -> bool {
    err.contains("[REFUSAL:user_intervention]")
        || err.contains("[REFUSAL:policy_denied]")
        || err.contains("[REFUSAL:confirmation_required]")
}

pub fn execute_batch(
    ctrl: &Arc<DesktopController>,
    steps: &[Value],
    default_app: Option<&str>,
) -> Result<ExecOutput, String> {
    ctrl.begin_operation();
    let mut logs: Vec<String> = Vec::new();
    let mut images: Vec<(String, RgbaImage)> = Vec::new();
    let mut app_cache: HashMap<String, AppTarget> = HashMap::new();
    let mut last_app_name: Option<String> = None;

    for (idx, step) in steps.iter().enumerate() {
        ctrl.check_failsafe()?;
        let action = step
            .get("action")
            .or_else(|| step.get("op"))
            .or_else(|| step.get("type"))
            .and_then(Value::as_str)
            .ok_or_else(|| format!("Batch step #{idx} missing 'action' field"))?
            .trim()
            .to_lowercase();

        let step_app = val_str(step, "app").or(default_app);
        let optional = val_bool(step, "optional", false)
            || val_str(step, "on_error")
                .map(|s| s.eq_ignore_ascii_case("continue") || s.eq_ignore_ascii_case("skip"))
                .unwrap_or(false);
        crate::policy::check_batch_step(&action, step, step_app)?;

        let get_or_open_target = |name: &str,
                                  cache: &mut HashMap<String, AppTarget>,
                                  auto_launch: bool,
                                  bg: bool|
         -> Result<AppTarget, String> {
            if let Some(existing) = cache.get(name) {
                let mut cloned = existing.clone();
                let _ = cloned.refresh();
                return Ok(cloned);
            }
            let t = ctrl.app(name, auto_launch, bg)?;
            cache.insert(name.to_string(), t.clone());
            Ok(t)
        };

        // Local zero-LLM micro-decision guards (`if_text` / `unless_text`)
        let cond_ocr = val_bool(step, "condition_ocr", false);
        if let Some(cond_q) = val_str(step, "if_text") {
            let cond_app = step_app.map(str::to_string).or_else(|| last_app_name.clone());
            let Some(name) = cond_app.as_deref() else {
                return Err(format!("step #{idx} if_text requires 'app'"));
            };
            let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
            let hits = target.find_text(cond_q, "contains", true, cond_ocr).unwrap_or_default();
            app_cache.insert(name.to_string(), target);
            if hits.is_empty() {
                logs.push(format!("[#{idx}] [SKIPPED if_text=\"{cond_q}\" absent] {action}"));
                continue;
            }
        }
        if let Some(cond_q) = val_str(step, "unless_text") {
            let cond_app = step_app.map(str::to_string).or_else(|| last_app_name.clone());
            let Some(name) = cond_app.as_deref() else {
                return Err(format!("step #{idx} unless_text requires 'app'"));
            };
            let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
            let hits = target.find_text(cond_q, "contains", true, cond_ocr).unwrap_or_default();
            app_cache.insert(name.to_string(), target);
            if !hits.is_empty() {
                logs.push(format!("[#{idx}] [SKIPPED unless_text=\"{cond_q}\" present] {action}"));
                continue;
            }
        }

        if let Some(name) = step_app {
            last_app_name = Some(name.to_string());
        }

        let step_res: Result<(), String> = (|| {
            match action.as_str() {
            "open_app" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} open_app requires 'app'"))?;
                let bg = val_bool(step, "background", true);
                let wait = val_f64(step, "wait", 2.0);
                let win = ctrl.open_app(name, bg, wait)?;
                if let Some(w) = win {
                    let mut target = AppTarget::from_window(Arc::clone(ctrl), name.to_string(), w.clone());
                    target.foreground = !bg && crate::controller::physical_mouse_allowed_by_env();
                    app_cache.insert(name.to_string(), target);
                    logs.push(format!("[#{idx}] open_app({name}, bg={bg}) -> wid={}", w.window_id));
                } else {
                    logs.push(format!("[#{idx}] open_app({name}, bg={bg}) launched"));
                }
            }
            "activate_app" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} activate_app requires 'app'"))?;
                ctrl.activate_app(name)?;
                logs.push(format!("[#{idx}] activate_app({name})"));
            }
            "quit_app" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} quit_app requires 'app'"))?;
                ctrl.quit_app(name)?;
                app_cache.remove(name);
                if last_app_name.as_deref() == Some(name) {
                    last_app_name = None;
                }
                logs.push(format!("[#{idx}] quit_app({name})"));
            }
            "inspect_ui" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} inspect_ui requires 'app'"))?;
                let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                let max_el = val_u32(step, "max_elements", 80) as usize;
                let inc_static = val_bool(step, "include_static_text", false);
                let inc_ocr = val_bool(step, "include_ocr", false);
                let res = target.inspect_ui(max_el, inc_static, inc_ocr)?;
                app_cache.insert(name.to_string(), target);
                logs.push(format!("[#{idx}] inspect_ui({name}) -> {} elements\n{}", res.element_count, res.summary));
            }
            "find_text" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} find_text requires 'app'"))?;
                let query = val_str(step, "query")
                    .or_else(|| val_str(step, "text"))
                    .ok_or_else(|| format!("step #{idx} find_text requires 'query'"))?;
                let mode = val_str(step, "match_mode").unwrap_or("contains");
                let fuzzy = val_bool(step, "fuzzy", true);
                let use_ocr = val_bool(step, "use_ocr", true);
                let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                let hits = target.find_text(query, mode, fuzzy, use_ocr)?;
                app_cache.insert(name.to_string(), target);
                logs.push(format!(
                    "[#{idx}] find_text({name}, \"{query}\") -> {} hits: {}",
                    hits.len(),
                    serde_json::to_string(&hits).unwrap_or_default()
                ));
            }
            "click_text" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} click_text requires 'app'"))?;
                let query = val_str(step, "query")
                    .or_else(|| val_str(step, "text"))
                    .ok_or_else(|| format!("step #{idx} click_text requires 'query'"))?;
                let button = val_str(step, "button").unwrap_or("left");
                let clicks = val_u32(step, "clicks", 1);
                let occ = val_u32(step, "occurrence", 0) as usize;
                let mode = val_str(step, "match_mode").unwrap_or("contains");
                let fuzzy = val_bool(step, "fuzzy", true);
                let use_ocr = val_bool(step, "use_ocr", true);
                let confirm = val_bool(step, "confirm", false);
                crate::safety::check_high_risk_action(Some(query), &[], confirm)?;
                let default_wait = if idx > 0 { 850 } else { 0 };
                let wait_appear_ms = step
                    .get("wait_appear_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(default_wait)
                    .min(8000);
                let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                let deadline = Instant::now() + Duration::from_millis(wait_appear_ms);
                let m = loop {
                    ctrl.check_failsafe()?;
                    // Fast native-AX polls while waiting for dialog/menu transition; run OCR only on final attempt.
                    let now = Instant::now();
                    let is_final = now >= deadline;
                    match target.click_text(query, button, clicks, occ, mode, fuzzy, use_ocr && is_final) {
                        Ok(hit) => break hit,
                        Err(e) if !is_final && !is_non_skippable_refusal(&e) => {
                            thread::sleep(Duration::from_millis(45));
                            let _ = target.refresh();
                        }
                        Err(e) => return Err(e),
                    }
                };
                app_cache.insert(name.to_string(), target);
                logs.push(format!(
                    "[#{idx}] click_text({name}, \"{query}\") -> \"{}\" [{}] @({},{})",
                    m.matched, m.source, m.center.x, m.center.y
                ));
            }
            "set_field" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} set_field requires 'app'"))?;
                let query = val_str(step, "query")
                    .or_else(|| val_str(step, "label"))
                    .ok_or_else(|| format!("step #{idx} set_field requires 'query' or 'label'"))?;
                let value = step
                    .get("value")
                    .or_else(|| step.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let submit = val_bool(step, "submit", false);
                let default_wait = if idx > 0 { 850 } else { 200 };
                let wait_appear_ms = step
                    .get("wait_appear_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(default_wait);
                let res = ctrl.set_field(name, query, value, submit, wait_appear_ms)?;
                let via = res.get("delivered_via").and_then(Value::as_str).unwrap_or("ok");
                logs.push(format!(
                    "[#{idx}] set_field({name}, \"{query}\", len={}, submit={submit}) -> via={via}",
                    value.len()
                ));
            }
            "annotate" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} annotate requires 'app'"))?;
                let replace = val_bool(step, "replace", false);
                let items: Vec<Value> = if let Some(arr) = step.get("items").and_then(Value::as_array) {
                    arr.clone()
                } else {
                    vec![step.clone()]
                };
                let res = ctrl.annotate_target(name, &items, replace)?;
                let cnt = res.get("annotated_count").and_then(Value::as_u64).unwrap_or(0);
                logs.push(format!("[#{idx}] annotate({name}, count={cnt})"));
            }
            "clear_annotations" => {
                ctrl.clear_annotations(step_app);
                logs.push(format!("[#{idx}] clear_annotations"));
            }
            "wait_text" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} wait_text requires 'app'"))?;
                let query = val_str(step, "query")
                    .or_else(|| val_str(step, "text"))
                    .ok_or_else(|| format!("step #{idx} wait_text requires 'query'"))?;
                let timeout = val_f64(step, "timeout", 8.0);
                let poll = val_f64(step, "poll_interval", 0.3);
                let mode = val_str(step, "match_mode").unwrap_or("contains");
                let fuzzy = val_bool(step, "fuzzy", true);
                let use_ocr = val_bool(step, "use_ocr", true);
                let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                let m = target.wait_text(query, timeout, poll, mode, fuzzy, use_ocr)?;
                app_cache.insert(name.to_string(), target);
                logs.push(format!(
                    "[#{idx}] wait_text({name}, \"{query}\") -> found \"{}\" [{}]",
                    m.matched, m.source
                ));
            }
            "click_element" => {
                let el_token = val_str(step, "element_token");
                let snap_id = val_str(step, "snapshot_id");
                if let Some(tok) = el_token {
                    let clicks = val_u32(step, "clicks", 1);
                    let res = ctrl.act_element(
                        if clicks >= 2 { "double_click" } else { "click" },
                        step_app,
                        Some(tok),
                        snap_id,
                        None,
                        None,
                        None,
                        None,
                        None,
                        true,
                    )?;
                    logs.push(format!(
                        "[#{idx}] click_element(token={tok}) -> {} via {}",
                        res.app, res.delivered_via
                    ));
                } else {
                    let name = step_app.ok_or_else(|| format!("step #{idx} click_element requires 'app'"))?;
                    let el_id = val_u32(step, "id", 0) as usize;
                    let button = val_str(step, "button").unwrap_or("left");
                    let clicks = val_u32(step, "clicks", 1);
                    let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                    if let Some(sid) = snap_id {
                        let _ = crate::snapshot::global_store()
                            .validate_and_resolve_snapshot(sid, &target.info())?;
                    }
                    let el = target.click_element(el_id, button, clicks)?;
                    app_cache.insert(name.to_string(), target);
                    logs.push(format!(
                        "[#{idx}] click_element({name}, [{el_id}]) -> {} \"{}\"",
                        el.role, el.label
                    ));
                }
            }
            "act" | "set_value" => {
                let act_name = if action == "set_value" {
                    "set_value"
                } else {
                    val_str(step, "act").or_else(|| val_str(step, "sub_action")).unwrap_or("click")
                };
                let el_token = val_str(step, "element_token");
                let snap_id = val_str(step, "snapshot_id");
                let cap_id = val_str(step, "capture_id");
                let el_id = step.get("element_id").or_else(|| step.get("id")).and_then(Value::as_u64).map(|n| n as usize);
                let x = step.get("x").and_then(Value::as_f64);
                let y = step.get("y").and_then(Value::as_f64);
                let value = step.get("value").or_else(|| step.get("text")).and_then(Value::as_str);
                let verify = val_bool(step, "verify", true);
                let confirm = val_bool(step, "confirm", false);
                let res = ctrl.act_element_with_opts(
                    act_name,
                    step_app,
                    el_token,
                    snap_id,
                    el_id,
                    cap_id,
                    x,
                    y,
                    value,
                    verify,
                    confirm,
                    false,
                )?;
                logs.push(format!(
                    "[#{idx}] act({act_name}, {}) -> via={}, verified_change={}",
                    res.app, res.delivered_via, res.verified_change
                ));
            }
            "browser" => {
                let b_act = val_str(step, "browser_action")
                    .or_else(|| val_str(step, "sub_action"))
                    .unwrap_or("inspect");
                let port = step.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok());
                let ws_url = val_str(step, "ws_url");
                let grant_existing = val_bool(step, "grant_existing_profile", false);
                let url_contains = val_str(step, "url_contains");
                let title_contains = val_str(step, "title_contains");
                let url = val_str(step, "url");
                let selector = val_str(step, "selector");
                let text = val_str(step, "text");
                let value = step.get("value").and_then(Value::as_str);
                let expression = val_str(step, "expression");
                let allow_eval = val_bool(step, "allow_eval", false);
                let max_el = val_u32(step, "max_elements", 80) as usize;
                let res = ctrl.browser_action(
                    b_act,
                    step_app,
                    port,
                    ws_url,
                    grant_existing,
                    url_contains,
                    title_contains,
                    url,
                    selector,
                    text,
                    value,
                    expression,
                    allow_eval,
                    max_el,
                )?;
                logs.push(format!("[#{idx}] browser({b_act}) -> {res}"));
            }
            "click" | "double_click" | "right_click" => {
                let x = val_f64(step, "x", 0.0);
                let y = val_f64(step, "y", 0.0);
                let cap_id = val_str(step, "capture_id");
                let button = if action == "right_click" {
                    "right"
                } else {
                    val_str(step, "button").unwrap_or("left")
                };
                let clicks = if action == "double_click" {
                    2
                } else {
                    val_u32(step, "clicks", 1)
                };
                if let Some(name) = step_app {
                    let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                    ctrl.validate_optional_capture(cap_id, Some(&target.info()))?;
                    target.click(x, y, button, clicks, 70)?;
                    app_cache.insert(name.to_string(), target);
                    logs.push(format!("[#{idx}] {action}({name}, {x}, {y})"));
                } else {
                    ctrl.validate_optional_capture(cap_id, None)?;
                    ctrl.click(x, y, button, clicks, 70)?;
                    logs.push(format!("[#{idx}] {action}({x}, {y})"));
                }
            }
            "move_to" | "hover" => {
                let x = val_f64(step, "x", 0.0);
                let y = val_f64(step, "y", 0.0);
                let dur = val_f64(step, "duration", if action == "hover" { 0.04 } else { 0.18 });
                if let Some(name) = step_app {
                    let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                    target.move_to(x, y, dur)?;
                    app_cache.insert(name.to_string(), target);
                    logs.push(format!("[#{idx}] {action}({name}, {x}, {y})"));
                } else {
                    ctrl.move_to(x, y, dur)?;
                    logs.push(format!("[#{idx}] {action}({x}, {y})"));
                }
            }
            "drag_to" => {
                let x = val_f64(step, "x", 0.0);
                let y = val_f64(step, "y", 0.0);
                let dur = val_f64(step, "duration", 0.22);
                let button = val_str(step, "button").unwrap_or("left");
                let modifiers = val_string_list(step, "modifiers");
                let hold_end_ms = val_u32(step, "hold_end_ms", 28) as u64;
                let system_dnd = val_bool(step, "system_dnd", false);
                if let Some(name) = step_app {
                    let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                    target.drag_to_with_opts(x, y, dur, button, &modifiers, hold_end_ms, system_dnd)?;
                    app_cache.insert(name.to_string(), target);
                    logs.push(format!(
                        "[#{idx}] drag_to({name}, {x}, {y}, hold_end_ms={hold_end_ms}, system_dnd={system_dnd})"
                    ));
                } else {
                    ctrl.drag_to_ex(x, y, dur, button, &modifiers, true)?;
                    logs.push(format!("[#{idx}] drag_to({x}, {y})"));
                }
            }
            "drag" => {
                let (x1, y1) = val_point_pair(step, "from").unwrap_or_else(|| {
                    (val_f64(step, "from_x", 0.0), val_f64(step, "from_y", 0.0))
                });
                let (x2, y2) = val_point_pair(step, "to").unwrap_or_else(|| {
                    let tx = step
                        .get("to_x")
                        .or_else(|| step.get("x"))
                        .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|i| i as f64)))
                        .unwrap_or(x1);
                    let ty = step
                        .get("to_y")
                        .or_else(|| step.get("y"))
                        .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|i| i as f64)))
                        .unwrap_or(y1);
                    (tx, ty)
                });
                let dur = val_f64(step, "duration", 0.22);
                let button = val_str(step, "button").unwrap_or("left");
                let modifiers = val_string_list(step, "modifiers");
                let hold_end_ms = val_u32(step, "hold_end_ms", 28) as u64;
                let system_dnd = val_bool(step, "system_dnd", false);
                if let Some(name) = step_app {
                    let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                    target.drag(x1, y1, x2, y2, dur, button, &modifiers, hold_end_ms, system_dnd)?;
                    app_cache.insert(name.to_string(), target);
                    logs.push(format!(
                        "[#{idx}] drag({name}, ({x1},{y1})->({x2},{y2}), hold_end_ms={hold_end_ms}, system_dnd={system_dnd})"
                    ));
                } else {
                    ctrl.drag_between(x1, y1, x2, y2, dur, button, &modifiers, hold_end_ms)?;
                    logs.push(format!("[#{idx}] drag(({x1},{y1})->({x2},{y2}))"));
                }
            }
            "draw" | "draw_path" | "draw_shape" => {
                let shape = val_str(step, "shape").unwrap_or("path");
                let strokes = generate_shape_strokes(shape, step)?;
                let default_dur = if strokes.len() > 1 {
                    ((strokes.len() as f64) * 0.28).clamp(0.32, 10.0)
                } else {
                    0.32
                };
                let dur = val_f64(step, "duration", default_dur);
                let button = val_str(step, "button").unwrap_or("left");
                let modifiers = val_string_list(step, "modifiers");
                let cap_id = val_str(step, "capture_id");
                if let Some(name) = step_app {
                    let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                    ctrl.validate_optional_capture(cap_id, Some(&target.info()))?;
                    let n = target.draw_strokes(&strokes, dur, button, &modifiers, None)?;
                    app_cache.insert(name.to_string(), target);
                    logs.push(format!("[#{idx}] draw({name}, shape={shape}, strokes={}, samples={n})", strokes.len()));
                } else {
                    ctrl.validate_optional_capture(cap_id, None)?;
                    let n = ctrl.draw_strokes(&strokes, dur, button, &modifiers, None)?;
                    logs.push(format!("[#{idx}] draw(screen, shape={shape}, strokes={}, samples={n})", strokes.len()));
                }
            }
            "scroll" => {
                let clicks = val_i32(step, "clicks", -3);
                let horiz = val_i32(step, "horizontal", 0);
                let x = step.get("x").and_then(Value::as_f64);
                let y = step.get("y").and_then(Value::as_f64);
                let modifiers = val_string_list(step, "modifiers");
                if let Some(name) = step_app {
                    let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                    target.scroll_ex(clicks, horiz, x, y, &modifiers)?;
                    app_cache.insert(name.to_string(), target);
                    logs.push(format!("[#{idx}] scroll({name}, {clicks})"));
                } else {
                    ctrl.scroll_ex(clicks, horiz, x, y, &modifiers)?;
                    logs.push(format!("[#{idx}] scroll({clicks})"));
                }
            }
            "key_down" => {
                let key = val_str(step, "key").ok_or_else(|| format!("step #{idx} key_down requires 'key'"))?;
                if let Some(name) = step_app {
                    let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                    target.key_down(key)?;
                    app_cache.insert(name.to_string(), target);
                    logs.push(format!("[#{idx}] key_down({name}, {key})"));
                } else {
                    ctrl.key_down(key)?;
                    logs.push(format!("[#{idx}] key_down({key})"));
                }
            }
            "key_up" => {
                let key = val_str(step, "key").ok_or_else(|| format!("step #{idx} key_up requires 'key'"))?;
                if let Some(name) = step_app {
                    let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                    target.key_up(key)?;
                    app_cache.insert(name.to_string(), target);
                    logs.push(format!("[#{idx}] key_up({name}, {key})"));
                } else {
                    ctrl.key_up(key)?;
                    logs.push(format!("[#{idx}] key_up({key})"));
                }
            }
            "write" => {
                let text = step.get("text").and_then(Value::as_str).unwrap_or("");
                let interval_ms = (val_f64(step, "interval", 0.0) * 1000.0).round() as u64;
                if let Some(name) = step_app {
                    let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                    target.write(text, interval_ms)?;
                    app_cache.insert(name.to_string(), target);
                    logs.push(format!("[#{idx}] write({name}, len={})", text.len()));
                } else {
                    ctrl.write(text, interval_ms)?;
                    logs.push(format!("[#{idx}] write(len={})", text.len()));
                }
            }
            "paste_text" => {
                let text = step.get("text").and_then(Value::as_str).unwrap_or("");
                if let Some(name) = step_app {
                    let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                    target.paste_text(text)?;
                    app_cache.insert(name.to_string(), target);
                    logs.push(format!("[#{idx}] paste_text({name}, len={})", text.len()));
                } else {
                    ctrl.paste_text(text)?;
                    logs.push(format!("[#{idx}] paste_text(len={})", text.len()));
                }
            }
            "press" => {
                let key = val_str(step, "key").ok_or_else(|| format!("step #{idx} press requires 'key'"))?;
                let presses = val_u32(step, "presses", 1);
                if let Some(name) = step_app {
                    let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                    target.press(key, presses, 60)?;
                    app_cache.insert(name.to_string(), target);
                    logs.push(format!("[#{idx}] press({name}, {key})"));
                } else {
                    ctrl.press(key, presses, 60)?;
                    logs.push(format!("[#{idx}] press({key})"));
                }
            }
            "hotkey" => {
                let keys = val_string_list(step, "keys");
                if keys.is_empty() {
                    return Err(format!("step #{idx} hotkey requires non-empty 'keys' array"));
                }
                let confirm = val_bool(step, "confirm", false);
                if let Some(name) = step_app {
                    let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                    target.hotkey_with_confirm(&keys, confirm)?;
                    app_cache.insert(name.to_string(), target);
                    logs.push(format!("[#{idx}] hotkey({name}, {})", keys.join("+")));
                } else {
                    ctrl.hotkey_with_confirm(&keys, confirm)?;
                    logs.push(format!("[#{idx}] hotkey({})", keys.join("+")));
                }
            }
            "menu" | "click_menu" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} menu requires 'app'"))?;
                let path = val_string_list(step, "path");
                if path.is_empty() {
                    return Err(format!("step #{idx} menu requires non-empty 'path' array"));
                }
                let activate = val_bool(step, "activate", false);
                let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                let clicked = target.click_menu(&path, activate)?;
                app_cache.insert(name.to_string(), target);
                logs.push(format!("[#{idx}] click_menu({name}, \"{clicked}\")"));
            }
            "file_dialog" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} file_dialog requires 'app'"))?;
                let paths = val_string_list(step, "paths");
                let directory = val_str(step, "directory");
                let extensions = val_string_list(step, "extensions");
                let select_folder = val_bool(step, "select_folder", false);
                let save_as = val_str(step, "save_as");
                let confirm = val_bool(step, "confirm", true);
                let confirm_label = val_str(step, "confirm_label");
                let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                let res = target.file_dialog(
                    &paths,
                    directory,
                    &extensions,
                    select_folder,
                    save_as,
                    confirm,
                    confirm_label,
                )?;
                app_cache.insert(name.to_string(), target);
                logs.push(format!(
                    "[#{idx}] file_dialog({name}, selected={}, confirmed={})",
                    res.selected_count, res.confirmed
                ));
            }
            "wait_change" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} wait_change requires 'app'"))?;
                let timeout = val_f64(step, "timeout", 5.0);
                let thresh = val_f64(step, "threshold", 1.0);
                let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                let (changed, diff, _) = target.wait_change(None, timeout, thresh, 0.2)?;
                app_cache.insert(name.to_string(), target);
                logs.push(format!("[#{idx}] wait_change({name}) -> changed={changed}, diff={diff:.3}%"));
            }
            "wait_stable" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} wait_stable requires 'app'"))?;
                let stable = val_f64(step, "stable_sec", 0.6);
                let timeout = val_f64(step, "timeout", 5.0);
                let thresh = val_f64(step, "threshold", 0.4);
                let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                let (ok, _) = target.wait_stable(stable, timeout, thresh, 0.2)?;
                app_cache.insert(name.to_string(), target);
                logs.push(format!("[#{idx}] wait_stable({name}) -> stable={ok}"));
            }
            "wait_settled" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} wait_settled requires 'app'"))?;
                let max_ms = val_u32(step, "max_ms", 450) as u64;
                let quiet_ms = val_u32(step, "quiet_ms", 75) as u64;
                let poll_ms = val_u32(step, "poll_ms", 45) as u64;
                let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                let (settled, elapsed_ms) = target.wait_settled(max_ms, quiet_ms, poll_ms)?;
                app_cache.insert(name.to_string(), target);
                logs.push(format!(
                    "[#{idx}] wait_settled({name}) -> settled={settled} in {elapsed_ms}ms"
                ));
            }
            "ocr_region" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} ocr_region requires 'app'"))?;
                let crop = val_bounds(step, "crop").or_else(|| val_bounds(step, "region"));
                let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                let lines = target.ocr_region(crop)?;
                app_cache.insert(name.to_string(), target);
                let formatted: Vec<String> = lines
                    .iter()
                    .take(25)
                    .map(|l| format!("\"{}\" @({},{})", l.text.replace('\n', " ").trim(), l.center.x, l.center.y))
                    .collect();
                let preview = if formatted.is_empty() {
                    "(no text)".to_string()
                } else {
                    formatted.join(" | ")
                };
                logs.push(format!("[#{idx}] ocr_region({name}, count={}): {preview}", lines.len()));
            }
            "hover_click_emerging" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} hover_click_emerging requires 'app'"))?;
                let x = val_f64(step, "x", 0.0);
                let y = val_f64(step, "y", 0.0);
                let radius = val_i32(step, "radius", 110);
                let settle_ms = val_u32(step, "settle_ms", 130) as u64;
                let prefer_corner = val_str(step, "prefer_corner");
                let button = val_str(step, "button").unwrap_or("left");
                let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                let res = target.hover_click_emerging(x, y, radius, settle_ms, prefer_corner, button)?;
                app_cache.insert(name.to_string(), target);
                logs.push(format!("[#{idx}] hover_click_emerging({name}, ({x},{y})) -> {res}"));
            }
            "scroll_until_text" => {
                let name = step_app.ok_or_else(|| format!("step #{idx} scroll_until_text requires 'app'"))?;
                let query = val_str(step, "query")
                    .ok_or_else(|| format!("step #{idx} scroll_until_text requires 'query'"))?;
                let clicks = val_i32(step, "clicks", -5);
                let max_steps = val_u32(step, "max_steps", 8);
                let x = step.get("x").and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|i| i as f64)));
                let y = step.get("y").and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|i| i as f64)));
                let settle_ms = val_u32(step, "settle_ms", 120) as u64;
                let click_found = val_bool(step, "click", false);
                let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                let m = target.scroll_until_text(query, clicks, max_steps, x, y, settle_ms, click_found)?;
                app_cache.insert(name.to_string(), target);
                logs.push(format!(
                    "[#{idx}] scroll_until_text({name}, \"{query}\") -> \"{}\" @({},{}) clicked={click_found}",
                    m.text, m.center.x, m.center.y
                ));
            }
            "sleep" => {
                let sec = val_f64(step, "seconds", val_f64(step, "sec", 0.3)).clamp(0.0, 60.0);
                thread::sleep(Duration::from_secs_f64(sec));
                logs.push(format!("[#{idx}] sleep({sec:.2}s)"));
            }
            "screenshot" => {
                let som = val_bool(step, "annotate_som", false);
                let grid = val_bool(step, "annotate_grid", false);
                let grid_step = val_i32(step, "grid_step", 100);
                let crop = val_bounds(step, "crop").or_else(|| val_bounds(step, "region"));
                let include_ocr = val_bool(step, "include_ocr", false);
                if let Some(name) = step_app {
                    let mut target = get_or_open_target(name, &mut app_cache, false, true)?;
                    let obs = target.observe(som, false, 0.0)?;
                    let full_logical = Some((target.bounds.width, target.bounds.height));
                    app_cache.insert(name.to_string(), target);
                    if let Some(raw_img) = obs.image {
                        let (mut img, eff_logical, offset) = if let Some(c) = crop {
                            if let Some((sub, clamped)) = crop_logical_roi(&raw_img, full_logical, c) {
                                (sub, Some((clamped.width, clamped.height)), (clamped.x, clamped.y))
                            } else {
                                (raw_img, full_logical, (0, 0))
                            }
                        } else {
                            (raw_img, full_logical, (0, 0))
                        };
                        if include_ocr {
                            let lines = ctrl.ocr_image(&img, eff_logical);
                            let brief: Vec<String> = lines
                                .iter()
                                .take(24)
                                .map(|l| {
                                    format!(
                                        "\"{}\" @({},{})",
                                        l.text.replace('\n', " ").trim(),
                                        l.center.x + offset.0,
                                        l.center.y + offset.1
                                    )
                                })
                                .collect();
                            if !brief.is_empty() {
                                logs.push(format!("[#{idx}] screenshot_ocr({name}): {}", brief.join(" | ")));
                            }
                        }
                        if grid {
                            img = draw_coordinate_grid_with_offset(&img, eff_logical, grid_step, offset);
                        }
                        logs.push(format!(
                            "[#{idx}] screenshot({name}, {}x{}, grid={grid}, crop={:?}, ocr={include_ocr})",
                            img.width(),
                            img.height(),
                            crop.map(|b| [b.x, b.y, b.width, b.height])
                        ));
                        images.push((format!("step_{idx}_{name}"), img));
                    }
                } else {
                    let raw_img = ctrl.screenshot(crop)?;
                    let eff_logical = crop
                        .map(|c| (c.width, c.height))
                        .or_else(|| Some(ctrl.screen_size()));
                    let offset = crop.map(|c| (c.x, c.y)).unwrap_or((0, 0));
                    if include_ocr {
                        let lines = ctrl.ocr_image(&raw_img, eff_logical);
                        let brief: Vec<String> = lines
                            .iter()
                            .take(24)
                            .map(|l| {
                                format!(
                                    "\"{}\" @({},{})",
                                    l.text.replace('\n', " ").trim(),
                                    l.center.x + offset.0,
                                    l.center.y + offset.1
                                )
                            })
                            .collect();
                        if !brief.is_empty() {
                            logs.push(format!("[#{idx}] screenshot_ocr(screen): {}", brief.join(" | ")));
                        }
                    }
                    let mut img = raw_img;
                    if grid {
                        img = draw_coordinate_grid_with_offset(&img, eff_logical, grid_step, offset);
                    }
                    logs.push(format!(
                        "[#{idx}] screenshot(screen, {}x{}, grid={grid}, crop={:?}, ocr={include_ocr})",
                        img.width(),
                        img.height(),
                        crop.map(|b| [b.x, b.y, b.width, b.height])
                    ));
                    images.push((format!("step_{idx}_screen"), img));
                }
            }
            "clear_hud" => {
                ctrl.clear_hud(step_app, None);
                logs.push(format!("[#{idx}] clear_hud"));
            }
            other => {
                return Err(format!("Unsupported batch action at step #{idx}: {other}"));
            }
            }
            Ok(())
        })();

        if let Err(err) = step_res {
            if optional && !is_non_skippable_refusal(&err) {
                logs.push(format!("[#{idx}] [SKIPPED optional] {action}: {err}"));
            } else {
                return Err(err);
            }
        }
    }

    // Attach compact final `ui_delta` for the last touched application so the LLM can proceed
    // immediately on the next turn without calling `desktop_inspect_ui`.
    let ui_delta = last_app_name.as_deref().and_then(|name| {
        let mut target = app_cache.get(name).cloned().or_else(|| ctrl.app(name, false, true).ok())?;
        target.last_refresh_at = None;
        let win = target.refresh().ok()?;
        ctrl.capture_ui_delta(&win, None)
    });

    Ok(ExecOutput {
        logs,
        images,
        result: Some(
            json!({
                "steps_executed": steps.len(),
                "ui_delta": ui_delta
            })
            .to_string(),
        ),
    })
}

// ---------------------------------------------------------------------------
// Persistent embedded Rhai script sandbox (`desktop_exec`)
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct AppHandle {
    inner: Arc<Mutex<AppTarget>>,
}

#[derive(Clone)]
pub struct ImgHandle {
    inner: Arc<RgbaImage>,
}

struct CaptureBuf {
    logs: Vec<String>,
    images: Vec<(String, RgbaImage)>,
}

fn err_box(msg: impl Into<String>) -> Box<EvalAltResult> {
    EvalAltResult::ErrorRuntime(Dynamic::from(msg.into()), rhai::Position::NONE).into()
}

fn dyn_to_f64(v: Dynamic) -> Result<f64, Box<EvalAltResult>> {
    if let Ok(f) = v.as_float() {
        Ok(f)
    } else if let Ok(i) = v.as_int() {
        Ok(i as f64)
    } else {
        Err(err_box(format!("Expected number, got {}", v.type_name())))
    }
}

fn dyn_to_i64(v: Dynamic) -> Result<i64, Box<EvalAltResult>> {
    if let Ok(i) = v.as_int() {
        Ok(i)
    } else if let Ok(f) = v.as_float() {
        Ok(f.round() as i64)
    } else {
        Err(err_box(format!("Expected integer, got {}", v.type_name())))
    }
}

fn dyn_points_from_array(arr: Array) -> Result<Vec<(f64, f64)>, Box<EvalAltResult>> {
    let mut pts = Vec::with_capacity(arr.len());
    for item in arr {
        if let Ok(pair) = item.into_array() {
            if pair.len() >= 2 {
                let x = dyn_to_f64(pair[0].clone())?;
                let y = dyn_to_f64(pair[1].clone())?;
                pts.push((x, y));
                continue;
            }
        }
        return Err(err_box("Each waypoint must be a [x, y] pair"));
    }
    if pts.is_empty() {
        return Err(err_box("Points array cannot be empty"));
    }
    Ok(pts)
}

fn build_rhai_engine(ctrl: Arc<DesktopController>, cap: Arc<Mutex<CaptureBuf>>) -> Engine {
    let mut engine = Engine::new();
    engine.set_max_expr_depths(64, 64);

    engine.register_type_with_name::<AppHandle>("AppTarget");
    engine.register_type_with_name::<ImgHandle>("Image");

    // Capture `print(...)` and `debug(...)`
    {
        let c = Arc::clone(&cap);
        engine.on_print(move |s| {
            if let Ok(mut g) = c.lock() {
                g.logs.push(s.to_string());
            }
        });
    }
    {
        let c = Arc::clone(&cap);
        engine.on_debug(move |s, _src, _pos| {
            if let Ok(mut g) = c.lock() {
                g.logs.push(format!("[debug] {s}"));
            }
        });
    }

    // Logging & image display
    {
        let c = Arc::clone(&cap);
        engine.register_fn("log", move |v: Dynamic| {
            if let Ok(mut g) = c.lock() {
                g.logs.push(v.to_string());
            }
        });
    }
    {
        let c = Arc::clone(&cap);
        engine.register_fn("display", move |img: ImgHandle| {
            if let Ok(mut g) = c.lock() {
                let idx = g.images.len();
                g.images.push((format!("img_{idx}"), (*img.inner).clone()));
            }
        });
    }

    // Image helpers
    engine.register_fn("width", |img: &mut ImgHandle| img.inner.width() as i64);
    engine.register_fn("height", |img: &mut ImgHandle| img.inner.height() as i64);
    engine.register_fn("save", |img: &mut ImgHandle, path: &str| -> Result<(), Box<EvalAltResult>> {
        img.inner.save(path).map_err(|e| err_box(format!("save image failed: {e}")))
    });

    // Global desktop functions
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("app", move |name: &str| -> Result<AppHandle, Box<EvalAltResult>> {
            let t = d.app(name, true, true).map_err(err_box)?;
            Ok(AppHandle { inner: Arc::new(Mutex::new(t)) })
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("app_bg", move |name: &str, bg: bool| -> Result<AppHandle, Box<EvalAltResult>> {
            let t = d.app(name, true, bg).map_err(err_box)?;
            Ok(AppHandle { inner: Arc::new(Mutex::new(t)) })
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("open_app", move |name: &str| -> Result<Dynamic, Box<EvalAltResult>> {
            let w = d.open_app(name, true, 2.0).map_err(err_box)?;
            to_dynamic(&w)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("open_app", move |name: &str, bg: bool| -> Result<Dynamic, Box<EvalAltResult>> {
            let w = d.open_app(name, bg, 2.0).map_err(err_box)?;
            to_dynamic(&w)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("activate_app", move |name: &str| -> Result<String, Box<EvalAltResult>> {
            d.activate_app(name).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("quit_app", move |name: &str| -> Result<String, Box<EvalAltResult>> {
            d.quit_app(name).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("windows", move || -> Result<Dynamic, Box<EvalAltResult>> {
            to_dynamic(&d.list_windows(true))
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("active_app", move || -> Result<Dynamic, Box<EvalAltResult>> {
            to_dynamic(&d.active_app())
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("screen_size", move || -> Result<Dynamic, Box<EvalAltResult>> {
            let (w, h) = d.screen_size();
            to_dynamic(&json!({ "width": w, "height": h }))
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("screenshot", move || -> Result<ImgHandle, Box<EvalAltResult>> {
            let img = d.screenshot(None).map_err(err_box)?;
            Ok(ImgHandle { inner: Arc::new(img) })
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("screenshot_grid", move |step: Dynamic| -> Result<ImgHandle, Box<EvalAltResult>> {
            let raw = d.screenshot(None).map_err(err_box)?;
            let img = draw_coordinate_grid(&raw, Some(d.screen_size()), dyn_to_i64(step)? as i32);
            Ok(ImgHandle { inner: Arc::new(img) })
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("screenshot_app", move |name: &str| -> Result<ImgHandle, Box<EvalAltResult>> {
            let mut t = d.app(name, false, true).map_err(err_box)?;
            let img = t.screenshot().map_err(err_box)?;
            Ok(ImgHandle { inner: Arc::new(img) })
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("inspect_ui", move |name: &str| -> Result<String, Box<EvalAltResult>> {
            let res = d.inspect_ui(name, 80, false, false).map_err(err_box)?;
            Ok(res.summary)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("find_text", move |app: &str, q: &str| -> Result<Dynamic, Box<EvalAltResult>> {
            let hits = d.find_text(app, q, "contains", true, true).map_err(err_box)?;
            to_dynamic(&hits)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("click_text", move |app: &str, q: &str| -> Result<Dynamic, Box<EvalAltResult>> {
            let m = d.click_text(app, q, "left", 1, 0, "contains", true, true).map_err(err_box)?;
            to_dynamic(&m)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("wait_text", move |app: &str, q: &str, timeout: Dynamic| -> Result<Dynamic, Box<EvalAltResult>> {
            let t = dyn_to_f64(timeout)?;
            let m = d.wait_text(app, q, t, 0.3, "contains", true, true).map_err(err_box)?;
            to_dynamic(&m)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("click", move |x: Dynamic, y: Dynamic| -> Result<(), Box<EvalAltResult>> {
            d.click(dyn_to_f64(x)?, dyn_to_f64(y)?, "left", 1, 70).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("double_click", move |x: Dynamic, y: Dynamic| -> Result<(), Box<EvalAltResult>> {
            d.double_click(dyn_to_f64(x)?, dyn_to_f64(y)?).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("right_click", move |x: Dynamic, y: Dynamic| -> Result<(), Box<EvalAltResult>> {
            d.right_click(dyn_to_f64(x)?, dyn_to_f64(y)?).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("move_to", move |x: Dynamic, y: Dynamic| -> Result<(), Box<EvalAltResult>> {
            d.move_to(dyn_to_f64(x)?, dyn_to_f64(y)?, 0.18).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("hover", move |x: Dynamic, y: Dynamic| -> Result<(), Box<EvalAltResult>> {
            d.hover(dyn_to_f64(x)?, dyn_to_f64(y)?).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("drag_to", move |x: Dynamic, y: Dynamic| -> Result<(), Box<EvalAltResult>> {
            d.drag_to(dyn_to_f64(x)?, dyn_to_f64(y)?, 0.22, "left").map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("drag", move |x1: Dynamic, y1: Dynamic, x2: Dynamic, y2: Dynamic| -> Result<(), Box<EvalAltResult>> {
            d.drag_between(dyn_to_f64(x1)?, dyn_to_f64(y1)?, dyn_to_f64(x2)?, dyn_to_f64(y2)?, 0.22, "left", &[], 28).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("scroll", move |clicks: Dynamic| -> Result<(), Box<EvalAltResult>> {
            d.scroll(dyn_to_i64(clicks)? as i32, 0, None, None).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("write", move |text: &str| -> Result<(), Box<EvalAltResult>> {
            d.write(text, 0).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("paste_text", move |text: &str| -> Result<(), Box<EvalAltResult>> {
            d.paste_text(text).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("press", move |key: &str| -> Result<(), Box<EvalAltResult>> {
            d.press(key, 1, 60).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("key_down", move |key: &str| -> Result<(), Box<EvalAltResult>> {
            d.key_down(key).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("key_up", move |key: &str| -> Result<(), Box<EvalAltResult>> {
            d.key_up(key).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("hotkey", move |k1: &str, k2: &str| -> Result<(), Box<EvalAltResult>> {
            d.hotkey(&[k1.to_string(), k2.to_string()]).map_err(err_box)
        });
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("hotkey", move |k1: &str, k2: &str, k3: &str| -> Result<(), Box<EvalAltResult>> {
            d.hotkey(&[k1.to_string(), k2.to_string(), k3.to_string()]).map_err(err_box)
        });
    }
    engine.register_fn("sleep", |sec: Dynamic| -> Result<(), Box<EvalAltResult>> {
        let s = dyn_to_f64(sec)?.clamp(0.0, 60.0);
        thread::sleep(Duration::from_secs_f64(s));
        Ok(())
    });
    engine.register_fn("sleep_ms", |ms: Dynamic| -> Result<(), Box<EvalAltResult>> {
        let m = dyn_to_i64(ms)?.clamp(0, 60_000) as u64;
        thread::sleep(Duration::from_millis(m));
        Ok(())
    });
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("set_hud", move |enabled: bool| d.set_hud(enabled));
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("clear_hud", move || d.clear_hud(None, None));
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("set_smooth_move", move |enabled: bool| d.set_smooth_move(enabled));
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("set_physical_mouse", move |enabled: bool| d.set_use_physical_mouse(enabled));
    }
    {
        let d = Arc::clone(&ctrl);
        engine.register_fn("run_shell", move |cmd: &str| -> Result<Dynamic, Box<EvalAltResult>> {
            let out = d.run_shell(cmd).map_err(err_box)?;
            to_dynamic(&out)
        });
    }

    // AppHandle methods
    engine.register_fn("info", |a: &mut AppHandle| -> Result<Dynamic, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let _ = g.refresh();
        to_dynamic(&g.info())
    });
    engine.register_fn("screenshot", |a: &mut AppHandle| -> Result<ImgHandle, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let img = g.screenshot().map_err(err_box)?;
        Ok(ImgHandle { inner: Arc::new(img) })
    });
    engine.register_fn("screenshot_grid", |a: &mut AppHandle, step: Dynamic| -> Result<ImgHandle, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let raw = g.screenshot().map_err(err_box)?;
        let img = draw_coordinate_grid(&raw, Some((g.bounds.width, g.bounds.height)), dyn_to_i64(step)? as i32);
        Ok(ImgHandle { inner: Arc::new(img) })
    });
    engine.register_fn(
        "screenshot_crop",
        |a: &mut AppHandle, x: Dynamic, y: Dynamic, w: Dynamic, h: Dynamic| -> Result<ImgHandle, Box<EvalAltResult>> {
            let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
            let raw = g.screenshot().map_err(err_box)?;
            let crop = Bounds {
                x: dyn_to_i64(x)? as i32,
                y: dyn_to_i64(y)? as i32,
                width: dyn_to_i64(w)? as i32,
                height: dyn_to_i64(h)? as i32,
            };
            let (sub, _) = crop_logical_roi(&raw, Some((g.bounds.width, g.bounds.height)), crop)
                .ok_or_else(|| err_box("Invalid screenshot_crop bounds"))?;
            Ok(ImgHandle { inner: Arc::new(sub) })
        },
    );
    engine.register_fn(
        "screenshot_crop_grid",
        |a: &mut AppHandle, x: Dynamic, y: Dynamic, w: Dynamic, h: Dynamic, step: Dynamic| -> Result<ImgHandle, Box<EvalAltResult>> {
            let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
            let raw = g.screenshot().map_err(err_box)?;
            let crop = Bounds {
                x: dyn_to_i64(x)? as i32,
                y: dyn_to_i64(y)? as i32,
                width: dyn_to_i64(w)? as i32,
                height: dyn_to_i64(h)? as i32,
            };
            let (sub, clamped) = crop_logical_roi(&raw, Some((g.bounds.width, g.bounds.height)), crop)
                .ok_or_else(|| err_box("Invalid screenshot_crop_grid bounds"))?;
            let img = draw_coordinate_grid_with_offset(
                &sub,
                Some((clamped.width, clamped.height)),
                dyn_to_i64(step)? as i32,
                (clamped.x, clamped.y),
            );
            Ok(ImgHandle { inner: Arc::new(img) })
        },
    );
    engine.register_fn(
        "ocr_region",
        |a: &mut AppHandle, x: Dynamic, y: Dynamic, w: Dynamic, h: Dynamic| -> Result<String, Box<EvalAltResult>> {
            let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
            let crop = Bounds {
                x: dyn_to_i64(x)? as i32,
                y: dyn_to_i64(y)? as i32,
                width: dyn_to_i64(w)? as i32,
                height: dyn_to_i64(h)? as i32,
            };
            let lines = g.ocr_region(Some(crop)).map_err(err_box)?;
            let out: Vec<String> = lines
                .iter()
                .take(30)
                .map(|l| format!("\"{}\" @({},{})", l.text.replace('\n', " ").trim(), l.center.x, l.center.y))
                .collect();
            Ok(out.join("\n"))
        },
    );
    engine.register_fn("wait_settled", |a: &mut AppHandle| -> Result<bool, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let (ok, _) = g.wait_settled(450, 75, 45).map_err(err_box)?;
        Ok(ok)
    });
    engine.register_fn("wait_settled", |a: &mut AppHandle, max_ms: Dynamic| -> Result<bool, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let (ok, _) = g.wait_settled(dyn_to_i64(max_ms)?.max(60) as u64, 75, 45).map_err(err_box)?;
        Ok(ok)
    });
    engine.register_fn(
        "hover_click_emerging",
        |a: &mut AppHandle, x: Dynamic, y: Dynamic| -> Result<Dynamic, Box<EvalAltResult>> {
            let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
            let res = g
                .hover_click_emerging(dyn_to_f64(x)?, dyn_to_f64(y)?, 110, 130, None, "left")
                .map_err(err_box)?;
            to_dynamic(&res)
        },
    );
    engine.register_fn(
        "hover_click_emerging",
        |a: &mut AppHandle, x: Dynamic, y: Dynamic, prefer_corner: &str| -> Result<Dynamic, Box<EvalAltResult>> {
            let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
            let corner = if prefer_corner.trim().is_empty() { None } else { Some(prefer_corner) };
            let res = g
                .hover_click_emerging(dyn_to_f64(x)?, dyn_to_f64(y)?, 110, 130, corner, "left")
                .map_err(err_box)?;
            to_dynamic(&res)
        },
    );
    engine.register_fn(
        "scroll_until_text",
        |a: &mut AppHandle, query: &str, clicks: Dynamic, max_steps: Dynamic| -> Result<Dynamic, Box<EvalAltResult>> {
            let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
            let m = g
                .scroll_until_text(query, dyn_to_i64(clicks)? as i32, dyn_to_i64(max_steps)?.max(1) as u32, None, None, 120, false)
                .map_err(err_box)?;
            to_dynamic(&m)
        },
    );
    engine.register_fn(
        "scroll_until_text",
        |a: &mut AppHandle, query: &str, clicks: Dynamic, max_steps: Dynamic, x: Dynamic, y: Dynamic| -> Result<Dynamic, Box<EvalAltResult>> {
            let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
            let m = g
                .scroll_until_text(
                    query,
                    dyn_to_i64(clicks)? as i32,
                    dyn_to_i64(max_steps)?.max(1) as u32,
                    Some(dyn_to_f64(x)?),
                    Some(dyn_to_f64(y)?),
                    120,
                    false,
                )
                .map_err(err_box)?;
            to_dynamic(&m)
        },
    );
    engine.register_fn("inspect_ui", |a: &mut AppHandle| -> Result<String, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let res = g.inspect_ui(80, false, false).map_err(err_box)?;
        Ok(res.summary)
    });
    engine.register_fn("elements", |a: &mut AppHandle| -> Result<Dynamic, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let els = g.elements(120, false);
        to_dynamic(&els)
    });
    engine.register_fn("click_element", |a: &mut AppHandle, id: Dynamic| -> Result<Dynamic, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let el = g.click_element(dyn_to_i64(id)?.max(0) as usize, "left", 1).map_err(err_box)?;
        to_dynamic(&el)
    });
    engine.register_fn("find_text", |a: &mut AppHandle, q: &str| -> Result<Dynamic, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let hits = g.find_text(q, "contains", true, true).map_err(err_box)?;
        to_dynamic(&hits)
    });
    engine.register_fn("click_text", |a: &mut AppHandle, q: &str| -> Result<Dynamic, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let m = g.click_text(q, "left", 1, 0, "contains", true, true).map_err(err_box)?;
        to_dynamic(&m)
    });
    engine.register_fn("click_text", |a: &mut AppHandle, q: &str, button: &str| -> Result<Dynamic, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let m = g.click_text(q, button, 1, 0, "contains", true, true).map_err(err_box)?;
        to_dynamic(&m)
    });
    engine.register_fn("wait_text", |a: &mut AppHandle, q: &str, timeout: Dynamic| -> Result<Dynamic, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let m = g.wait_text(q, dyn_to_f64(timeout)?, 0.3, "contains", true, true).map_err(err_box)?;
        to_dynamic(&m)
    });
    engine.register_fn("find_icon", |a: &mut AppHandle, path: &str| -> Result<Dynamic, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let m = g.find_icon(Path::new(path), 0.82, 5).map_err(err_box)?;
        to_dynamic(&m)
    });
    engine.register_fn("click_icon", |a: &mut AppHandle, path: &str| -> Result<Dynamic, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let m = g.click_icon(Path::new(path), 0.82, "left", 1).map_err(err_box)?;
        to_dynamic(&m)
    });
    engine.register_fn("click", |a: &mut AppHandle, x: Dynamic, y: Dynamic| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.click(dyn_to_f64(x)?, dyn_to_f64(y)?, "left", 1, 70).map_err(err_box)
    });
    engine.register_fn("double_click", |a: &mut AppHandle, x: Dynamic, y: Dynamic| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.double_click(dyn_to_f64(x)?, dyn_to_f64(y)?).map_err(err_box)
    });
    engine.register_fn("right_click", |a: &mut AppHandle, x: Dynamic, y: Dynamic| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.right_click(dyn_to_f64(x)?, dyn_to_f64(y)?).map_err(err_box)
    });
    engine.register_fn("move_to", |a: &mut AppHandle, x: Dynamic, y: Dynamic| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.move_to(dyn_to_f64(x)?, dyn_to_f64(y)?, 0.04).map_err(err_box)
    });
    engine.register_fn("hover", |a: &mut AppHandle, x: Dynamic, y: Dynamic| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.hover(dyn_to_f64(x)?, dyn_to_f64(y)?).map_err(err_box)
    });
    engine.register_fn("drag_to", |a: &mut AppHandle, x: Dynamic, y: Dynamic| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.drag_to(dyn_to_f64(x)?, dyn_to_f64(y)?, 0.20, "left").map_err(err_box)
    });
    engine.register_fn("drag_to_mod", |a: &mut AppHandle, x: Dynamic, y: Dynamic, modifier: &str| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let mods = if modifier.trim().is_empty() { vec![] } else { vec![modifier.to_string()] };
        g.drag_to_ex(dyn_to_f64(x)?, dyn_to_f64(y)?, 0.20, "left", &mods, true).map_err(err_box)
    });
    engine.register_fn("drag", |a: &mut AppHandle, x1: Dynamic, y1: Dynamic, x2: Dynamic, y2: Dynamic| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.drag(dyn_to_f64(x1)?, dyn_to_f64(y1)?, dyn_to_f64(x2)?, dyn_to_f64(y2)?, 0.22, "left", &[], 28, false).map_err(err_box)
    });
    engine.register_fn("drag", |a: &mut AppHandle, x1: Dynamic, y1: Dynamic, x2: Dynamic, y2: Dynamic, duration: Dynamic| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.drag(dyn_to_f64(x1)?, dyn_to_f64(y1)?, dyn_to_f64(x2)?, dyn_to_f64(y2)?, dyn_to_f64(duration)?, "left", &[], 28, false).map_err(err_box)
    });
    engine.register_fn("drag_dnd", |a: &mut AppHandle, x1: Dynamic, y1: Dynamic, x2: Dynamic, y2: Dynamic| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.drag(dyn_to_f64(x1)?, dyn_to_f64(y1)?, dyn_to_f64(x2)?, dyn_to_f64(y2)?, 0.28, "left", &[], 40, true).map_err(err_box)
    });
    engine.register_fn("set_foreground", |a: &mut AppHandle, enabled: bool| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.set_foreground(enabled).map_err(err_box)
    });
    engine.register_fn("draw_path", |a: &mut AppHandle, pts: Array| -> Result<i64, Box<EvalAltResult>> {
        let points = dyn_points_from_array(pts)?;
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let n = g.draw_path(&points, false, 0.24, "left", &[], None).map_err(err_box)?;
        Ok(n as i64)
    });
    engine.register_fn("draw_path_closed", |a: &mut AppHandle, pts: Array, closed: bool| -> Result<i64, Box<EvalAltResult>> {
        let points = dyn_points_from_array(pts)?;
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let dur = if closed { 0.32 } else { 0.24 };
        let n = g.draw_path(&points, closed, dur, "left", &[], None).map_err(err_box)?;
        Ok(n as i64)
    });
    engine.register_fn("draw_curve", |a: &mut AppHandle, pts: Array, closed: bool| -> Result<i64, Box<EvalAltResult>> {
        let raw = dyn_points_from_array(pts)?;
        let smooth = catmull_rom_subdivide(&raw, closed, 8);
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let dur = if closed { 0.32 } else { 0.24 };
        let n = g.draw_strokes(&[smooth], dur, "left", &[], None).map_err(err_box)?;
        Ok(n as i64)
    });
    engine.register_fn("draw_line", |a: &mut AppHandle, x1: Dynamic, y1: Dynamic, x2: Dynamic, y2: Dynamic| -> Result<i64, Box<EvalAltResult>> {
        let pts = vec![(dyn_to_f64(x1)?, dyn_to_f64(y1)?), (dyn_to_f64(x2)?, dyn_to_f64(y2)?)];
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let n = g.draw_strokes(&[pts], 0.12, "left", &[], None).map_err(err_box)?;
        Ok(n as i64)
    });
    engine.register_fn("draw_rect", |a: &mut AppHandle, x: Dynamic, y: Dynamic, w: Dynamic, h: Dynamic| -> Result<i64, Box<EvalAltResult>> {
        let v = json!({ "x": dyn_to_f64(x)?, "y": dyn_to_f64(y)?, "width": dyn_to_f64(w)?, "height": dyn_to_f64(h)? });
        let strokes = generate_shape_strokes("rect", &v).map_err(err_box)?;
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let n = g.draw_strokes(&strokes, 0.32, "left", &[], None).map_err(err_box)?;
        Ok(n as i64)
    });
    engine.register_fn("draw_rounded_rect", |a: &mut AppHandle, x: Dynamic, y: Dynamic, w: Dynamic, h: Dynamic, r: Dynamic| -> Result<i64, Box<EvalAltResult>> {
        let v = json!({
            "x": dyn_to_f64(x)?,
            "y": dyn_to_f64(y)?,
            "width": dyn_to_f64(w)?,
            "height": dyn_to_f64(h)?,
            "radius": dyn_to_f64(r)?
        });
        let strokes = generate_shape_strokes("rounded_rect", &v).map_err(err_box)?;
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let n = g.draw_strokes(&strokes, 0.32, "left", &[], None).map_err(err_box)?;
        Ok(n as i64)
    });
    engine.register_fn("draw_circle", |a: &mut AppHandle, cx: Dynamic, cy: Dynamic, r: Dynamic| -> Result<i64, Box<EvalAltResult>> {
        let v = json!({ "cx": dyn_to_f64(cx)?, "cy": dyn_to_f64(cy)?, "radius": dyn_to_f64(r)? });
        let strokes = generate_shape_strokes("circle", &v).map_err(err_box)?;
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let n = g.draw_strokes(&strokes, 0.32, "left", &[], None).map_err(err_box)?;
        Ok(n as i64)
    });
    engine.register_fn("draw_ellipse", |a: &mut AppHandle, cx: Dynamic, cy: Dynamic, rx: Dynamic, ry: Dynamic| -> Result<i64, Box<EvalAltResult>> {
        let v = json!({ "cx": dyn_to_f64(cx)?, "cy": dyn_to_f64(cy)?, "rx": dyn_to_f64(rx)?, "ry": dyn_to_f64(ry)? });
        let strokes = generate_shape_strokes("ellipse", &v).map_err(err_box)?;
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let n = g.draw_strokes(&strokes, 0.32, "left", &[], None).map_err(err_box)?;
        Ok(n as i64)
    });
    engine.register_fn("draw_arrow", |a: &mut AppHandle, x1: Dynamic, y1: Dynamic, x2: Dynamic, y2: Dynamic| -> Result<i64, Box<EvalAltResult>> {
        let v = json!({ "from": [dyn_to_f64(x1)?, dyn_to_f64(y1)?], "to": [dyn_to_f64(x2)?, dyn_to_f64(y2)?] });
        let strokes = generate_shape_strokes("arrow", &v).map_err(err_box)?;
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let n = g.draw_strokes(&strokes, 0.16, "left", &[], None).map_err(err_box)?;
        Ok(n as i64)
    });
    engine.register_fn("draw_batch", |a: &mut AppHandle, items: Array| -> Result<i64, Box<EvalAltResult>> {
        let val = serde_json::to_value(Dynamic::from(items))
            .map_err(|e| err_box(format!("draw_batch serialize failed: {e}")))?;
        let wrapped = json!({ "items": val });
        let strokes = generate_shape_strokes("batch", &wrapped).map_err(err_box)?;
        let dur = ((strokes.len() as f64) * 0.28).clamp(0.32, 10.0);
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let n = g.draw_strokes(&strokes, dur, "left", &[], None).map_err(err_box)?;
        Ok(n as i64)
    });
    engine.register_fn("drag_box", |a: &mut AppHandle, x1: Dynamic, y1: Dynamic, x2: Dynamic, y2: Dynamic, modifier: &str| -> Result<i64, Box<EvalAltResult>> {
        let pts = vec![(dyn_to_f64(x1)?, dyn_to_f64(y1)?), (dyn_to_f64(x2)?, dyn_to_f64(y2)?)];
        let mods = if modifier.trim().is_empty() { vec![] } else { vec![modifier.to_string()] };
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let n = g.draw_strokes(&[pts], 0.10, "left", &mods, None).map_err(err_box)?;
        Ok(n as i64)
    });
    engine.register_fn("scroll", |a: &mut AppHandle, clicks: Dynamic| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.scroll(dyn_to_i64(clicks)? as i32, 0, None, None).map_err(err_box)
    });
    engine.register_fn("scroll_mod", |a: &mut AppHandle, clicks: Dynamic, modifier: &str| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let mods = if modifier.trim().is_empty() { vec![] } else { vec![modifier.to_string()] };
        g.scroll_ex(dyn_to_i64(clicks)? as i32, 0, None, None, &mods).map_err(err_box)
    });
    engine.register_fn("key_down", |a: &mut AppHandle, key: &str| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.key_down(key).map_err(err_box)
    });
    engine.register_fn("key_up", |a: &mut AppHandle, key: &str| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.key_up(key).map_err(err_box)
    });
    engine.register_fn("write", |a: &mut AppHandle, text: &str| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.write(text, 0).map_err(err_box)
    });
    engine.register_fn("paste_text", |a: &mut AppHandle, text: &str| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.paste_text(text).map_err(err_box)
    });
    engine.register_fn("press", |a: &mut AppHandle, key: &str| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.press(key, 1, 60).map_err(err_box)
    });
    engine.register_fn("hotkey", |a: &mut AppHandle, k1: &str, k2: &str| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.hotkey(&[k1.to_string(), k2.to_string()]).map_err(err_box)
    });
    engine.register_fn("hotkey", |a: &mut AppHandle, k1: &str, k2: &str, k3: &str| -> Result<(), Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.hotkey(&[k1.to_string(), k2.to_string(), k3.to_string()]).map_err(err_box)
    });
    engine.register_fn("activate", |a: &mut AppHandle| -> Result<String, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.activate().map_err(err_box)
    });
    engine.register_fn("click_menu", |a: &mut AppHandle, m1: &str, m2: &str| -> Result<String, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.click_menu(&[m1.to_string(), m2.to_string()], false).map_err(err_box)
    });
    engine.register_fn("click_menu", |a: &mut AppHandle, m1: &str, m2: &str, m3: &str| -> Result<String, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.click_menu(&[m1.to_string(), m2.to_string(), m3.to_string()], false).map_err(err_box)
    });
    engine.register_fn("click_menu", |a: &mut AppHandle, path: Array| -> Result<String, Box<EvalAltResult>> {
        let segs: Vec<String> = path.into_iter().filter_map(|v| v.into_string().ok()).collect();
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        g.click_menu(&segs, false).map_err(err_box)
    });
    engine.register_fn("file_dialog_dir", |a: &mut AppHandle, dir: &str, confirm: bool| -> Result<Dynamic, Box<EvalAltResult>> {
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let res = g.file_dialog(&[], Some(dir), &[], false, None, confirm, None).map_err(err_box)?;
        to_dynamic(&res)
    });
    engine.register_fn("file_dialog_files", |a: &mut AppHandle, files: Array, confirm: bool| -> Result<Dynamic, Box<EvalAltResult>> {
        let paths: Vec<String> = files.into_iter().filter_map(|v| v.into_string().ok()).collect();
        let mut g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
        let res = g.file_dialog(&paths, None, &[], false, None, confirm, None).map_err(err_box)?;
        to_dynamic(&res)
    });
    engine.register_fn("set_field", |a: &mut AppHandle, query: &str, value: &str| -> Result<Dynamic, Box<EvalAltResult>> {
        let (ctrl, owner) = {
            let g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
            (Arc::clone(&g.desktop), g.owner.clone())
        };
        let res = ctrl.set_field(&owner, query, value, false, 600).map_err(err_box)?;
        to_dynamic(&res)
    });
    engine.register_fn("annotate_text", |a: &mut AppHandle, query: &str, label: &str| -> Result<Dynamic, Box<EvalAltResult>> {
        let (ctrl, owner) = {
            let g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
            (Arc::clone(&g.desktop), g.owner.clone())
        };
        let item = json!({ "shape": "highlight", "query": query, "label": label });
        let res = ctrl.annotate_target(&owner, &[item], false).map_err(err_box)?;
        to_dynamic(&res)
    });
    engine.register_fn("annotate_point", |a: &mut AppHandle, x: Dynamic, y: Dynamic, label: &str| -> Result<Dynamic, Box<EvalAltResult>> {
        let px = dyn_to_f64(x)?;
        let py = dyn_to_f64(y)?;
        let (ctrl, owner) = {
            let g = a.inner.lock().map_err(|_| err_box("AppTarget lock poisoned"))?;
            (Arc::clone(&g.desktop), g.owner.clone())
        };
        let item = json!({ "shape": "circle", "x": px, "y": py, "label": label });
        let res = ctrl.annotate_target(&owner, &[item], false).map_err(err_box)?;
        to_dynamic(&res)
    });
    engine.register_fn("clear_annotations", |a: &mut AppHandle| {
        if let Ok(g) = a.inner.lock() {
            g.desktop.clear_annotations(Some(&g.owner));
        }
    });
    engine.register_fn("clear_hud", |a: &mut AppHandle| {
        if let Ok(g) = a.inner.lock() {
            g.clear_hud();
        }
    });

    engine
}

struct SessionEntry {
    ctrl: Arc<DesktopController>,
    engine: Engine,
    scope: Scope<'static>,
    capture: Arc<Mutex<CaptureBuf>>,
}

pub struct SessionManager {
    sessions: Mutex<HashMap<String, SessionEntry>>,
}

impl SessionManager {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
        }
    }

    pub fn exec(&self, session_id: &str, code: &str, show_hud: bool) -> Result<ExecOutput, String> {
        let sid = if session_id.trim().is_empty() {
            "default".to_string()
        } else {
            session_id.trim().to_string()
        };

        let mut map = self
            .sessions
            .lock()
            .map_err(|_| "Session manager lock poisoned".to_string())?;
        let entry = map.entry(sid).or_insert_with(|| {
            let ctrl = DesktopController::new(show_hud);
            let capture = Arc::new(Mutex::new(CaptureBuf {
                logs: Vec::new(),
                images: Vec::new(),
            }));
            let engine = build_rhai_engine(Arc::clone(&ctrl), Arc::clone(&capture));
            SessionEntry {
                ctrl,
                engine,
                scope: Scope::new(),
                capture,
            }
        });

        entry.ctrl.set_hud(show_hud);
        if let Ok(mut c) = entry.capture.lock() {
            c.logs.clear();
            c.images.clear();
        }

        let eval_res = entry.engine.eval_with_scope::<Dynamic>(&mut entry.scope, code);

        let (logs, images) = if let Ok(mut c) = entry.capture.lock() {
            (std::mem::take(&mut c.logs), std::mem::take(&mut c.images))
        } else {
            (Vec::new(), Vec::new())
        };

        match eval_res {
            Ok(val) => {
                let result = if val.is_unit() {
                    None
                } else {
                    Some(val.to_string())
                };
                Ok(ExecOutput {
                    logs,
                    images,
                    result,
                })
            }
            Err(e) => {
                let mut msg = format!("Rhai script error: {e}");
                if !logs.is_empty() {
                    msg.push_str("\nLogs before error:\n");
                    msg.push_str(&logs.join("\n"));
                }
                Err(msg)
            }
        }
    }

    pub fn close(&self, session_id: &str) -> bool {
        let sid = if session_id.trim().is_empty() {
            "default"
        } else {
            session_id.trim()
        };
        if let Ok(mut map) = self.sessions.lock() {
            if let Some(entry) = map.remove(sid) {
                entry.ctrl.clear_hud(None, None);
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn val_bounds_parses_valid_and_rejects_invalid_crops() {
        let ok = json!({ "crop": [100, 200, 320, 240] });
        assert_eq!(
            val_bounds(&ok, "crop"),
            Some(Bounds { x: 100, y: 200, width: 320, height: 240 })
        );
        let zero = json!({ "crop": [10, 20, 0, 50] });
        assert_eq!(val_bounds(&zero, "crop"), None);
        let short = json!({ "crop": [10, 20, 30] });
        assert_eq!(val_bounds(&short, "crop"), None);
    }

    #[test]
    fn batch_validates_v27_action_arguments_and_rhai_compiles_new_methods() {
        let ctrl = DesktopController::new(false);
        let err1 = execute_batch(&ctrl, &[json!({ "action": "scroll_until_text", "app": "NonExistentAppXYZ" })], None)
            .err()
            .expect("missing query should fail");
        assert!(err1.contains("requires 'query'"));

        let err2 = execute_batch(&ctrl, &[json!({ "action": "hover_click_emerging", "x": 100, "y": 100 })], None)
            .err()
            .expect("missing app should fail");
        assert!(err2.contains("requires 'app'"));

        let err3 = execute_batch(&ctrl, &[json!({ "action": "ocr_region", "crop": [0, 0, 100, 100] })], None)
            .err()
            .expect("missing app should fail");
        assert!(err3.contains("requires 'app'"));

        let err4 = execute_batch(&ctrl, &[json!({ "action": "wait_settled", "max_ms": 200 })], None)
            .err()
            .expect("missing app should fail");
        assert!(err4.contains("requires 'app'"));

        // Verify Rhai engine compiles a script referencing all v2.7.0 AppHandle methods
        let capture = Arc::new(Mutex::new(CaptureBuf {
            logs: Vec::new(),
            images: Vec::new(),
        }));
        let engine = build_rhai_engine(ctrl, capture);
        engine
            .compile(
                r#"
                fn check(a) {
                    let _ok = a.wait_settled();
                    let _ok2 = a.wait_settled(300);
                    let _txt = a.ocr_region(0, 0, 100, 100);
                    let _i1 = a.screenshot_crop(0, 0, 100, 100);
                    let _i2 = a.screenshot_crop_grid(0, 0, 100, 100, 50);
                    let _h1 = a.hover_click_emerging(100, 100);
                    let _h2 = a.hover_click_emerging(100, 100, "bottom_right");
                    let _s1 = a.scroll_until_text("暗角", -5, 6);
                    let _s2 = a.scroll_until_text("暗角", -5, 6, 1100, 260);
                }
                "#,
            )
            .expect("Rhai script with v2.7.0 AppHandle methods should compile cleanly");
    }
}
