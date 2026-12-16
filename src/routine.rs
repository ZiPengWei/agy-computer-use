//! Coordinate-free semantic workflow routines (`desktop_routine`).
//!
//! Inspired by Freefall's Saved Routines: stores reusable multi-step desktop workflows as
//! portable JSON using semantic actions (`open_app`, `menu`, `click_text`, `set_field`,
//! `file_dialog`, `hotkey`, `press`, `wait_text`, `annotate`) and `{{param}}` placeholders —
//! never raw pixel coordinates, ephemeral `el_X_Y` tokens, or password fields.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::controller::DesktopController;
use crate::hud_client::plugin_root;
use crate::refusal::{refusal_err, RefusalCode};
use crate::safety;
use crate::script_engine::execute_batch;

pub const MAX_ROUTINE_STEPS: usize = 40;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedRoutine {
    pub name: String,
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub params: Vec<String>,
    pub steps: Vec<Value>,
}

pub fn routines_dir() -> PathBuf {
    plugin_root().join("routines")
}

/// Sanitize a routine name (alphanumeric, `_`, `-`, or CJK; rejects path traversal).
pub fn sanitize_routine_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err("Routine name must be 1..=64 characters".into());
    }
    if name.contains("..") || name.contains('/') || name.contains('\\') {
        return Err(format!("Invalid routine name (path separator forbidden): \"{name}\""));
    }
    let valid = name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'));
    if !valid {
        return Err(format!(
            "Routine name \"{name}\" may contain only letters, digits, CJK characters, '_' or '-'"
        ));
    }
    Ok(name.to_string())
}

/// Validate that a routine contains only portable semantic steps (no raw pixel clicks/drags).
pub fn validate_routine_steps(steps: &[Value]) -> Result<(), String> {
    if steps.is_empty() || steps.len() > MAX_ROUTINE_STEPS {
        return Err(format!(
            "Routine must have 1..={MAX_ROUTINE_STEPS} steps (got {})",
            steps.len()
        ));
    }
    const ALLOWED_ACTIONS: &[&str] = &[
        "open_app",
        "menu",
        "click_menu",
        "click_text",
        "set_field",
        "file_dialog",
        "hotkey",
        "press",
        "wait_text",
        "sleep",
        "annotate",
        "clear_annotations",
    ];
    for (idx, step) in steps.iter().enumerate() {
        let Some(obj) = step.as_object() else {
            return Err(format!("Routine step #{idx} must be a JSON object"));
        };
        let action = obj
            .get("action")
            .or_else(|| obj.get("op"))
            .and_then(Value::as_str)
            .ok_or_else(|| format!("Routine step #{idx} missing 'action'"))?
            .trim()
            .to_lowercase();
        if !ALLOWED_ACTIONS.contains(&action.as_str()) {
            return Err(format!(
                "Routine step #{idx} uses non-portable action \"{action}\" (raw coordinates/drags/tokens cannot be saved in semantic routines)"
            ));
        }
        if obj.contains_key("x")
            || obj.contains_key("y")
            || obj.contains_key("element_token")
            || obj.contains_key("snapshot_id")
            || obj.contains_key("capture_id")
        {
            return Err(format!(
                "Routine step #{idx} must not contain raw coordinates or ephemeral tokens"
            ));
        }
        // Reject password-like queries inside stored routines
        if let Some(q) = obj
            .get("query")
            .or_else(|| obj.get("label"))
            .and_then(Value::as_str)
        {
            let ql = q.to_lowercase();
            if ql.contains("password") || ql.contains("密码") || ql.contains("passcode") {
                return Err(refusal_err(
                    RefusalCode::PolicyDenied,
                    format!("Routine step #{idx} references a password/credential field"),
                    "Never store credential entry steps in saved routines",
                ));
            }
        }
    }
    Ok(())
}

fn interpolate_string(raw: &str, params: &HashMap<String, String>) -> Result<String, String> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("}}") else {
            return Err(format!("Unclosed parameter placeholder in \"{raw}\""));
        };
        let key = after_open[..close].trim();
        let val = params
            .get(key)
            .ok_or_else(|| format!("Missing required routine parameter \"{}\"", key))?;
        if safety::has_tab_escape_press_trap(val) {
            return Err(refusal_err(
                RefusalCode::PolicyDenied,
                format!("Routine parameter \"{key}\" contains a tab+enter focus-escape sequence"),
                "Provide plain parameter values without tab+newline sequences",
            ));
        }
        out.push_str(val);
        rest = &after_open[close + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

fn interpolate_value(v: &Value, params: &HashMap<String, String>) -> Result<Value, String> {
    match v {
        Value::String(s) => Ok(Value::String(interpolate_string(s, params)?)),
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(interpolate_value(item, params)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, val) in map {
                out.insert(k.clone(), interpolate_value(val, params)?);
            }
            Ok(Value::Object(out))
        }
        other => Ok(other.clone()),
    }
}

pub fn interpolate_routine_steps(
    steps: &[Value],
    params: &HashMap<String, String>,
) -> Result<Vec<Value>, String> {
    let mut out = Vec::with_capacity(steps.len());
    for step in steps {
        out.push(interpolate_value(step, params)?);
    }
    Ok(out)
}

pub fn list_routines_in(dir: &Path) -> Vec<SavedRoutine> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(r) = serde_json::from_str::<SavedRoutine>(&raw) {
                out.push(r);
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn save_routine_in(dir: &Path, mut routine: SavedRoutine) -> Result<SavedRoutine, String> {
    routine.name = sanitize_routine_name(&routine.name)?;
    validate_routine_steps(&routine.steps)?;
    fs::create_dir_all(dir).map_err(|e| format!("Failed to create routines dir: {e}"))?;
    let path = dir.join(format!("{}.json", routine.name));
    let txt = serde_json::to_string_pretty(&routine)
        .map_err(|e| format!("Failed to serialize routine: {e}"))?;
    fs::write(&path, txt).map_err(|e| format!("Failed to write routine {}: {e}", path.display()))?;
    Ok(routine)
}

pub fn load_routine_in(dir: &Path, name: &str) -> Result<SavedRoutine, String> {
    let clean = sanitize_routine_name(name)?;
    let path = dir.join(format!("{clean}.json"));
    let raw = fs::read_to_string(&path)
        .map_err(|_| format!("Saved routine \"{clean}\" not found"))?;
    let r: SavedRoutine = serde_json::from_str(&raw)
        .map_err(|e| format!("Corrupted routine \"{clean}\": {e}"))?;
    validate_routine_steps(&r.steps)?;
    Ok(r)
}

pub fn delete_routine_in(dir: &Path, name: &str) -> Result<bool, String> {
    let clean = sanitize_routine_name(name)?;
    let path = dir.join(format!("{clean}.json"));
    if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("Failed to delete routine \"{clean}\": {e}"))?;
        Ok(true)
    } else {
        Ok(false)
    }
}

pub fn list_routines() -> Vec<SavedRoutine> {
    list_routines_in(&routines_dir())
}

pub fn save_routine(routine: SavedRoutine) -> Result<SavedRoutine, String> {
    save_routine_in(&routines_dir(), routine)
}

pub fn delete_routine(name: &str) -> Result<bool, String> {
    delete_routine_in(&routines_dir(), name)
}

pub fn run_routine(
    ctrl: &Arc<DesktopController>,
    name: &str,
    params: &HashMap<String, String>,
) -> Result<Value, String> {
    let routine = load_routine_in(&routines_dir(), name)?;
    let resolved_steps = interpolate_routine_steps(&routine.steps, params)?;
    let default_app = if routine.app.trim().is_empty() {
        None
    } else {
        Some(routine.app.as_str())
    };
    let out = execute_batch(ctrl, &resolved_steps, default_app)?;
    let parsed_result: Value = out
        .result
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| json!({}));
    Ok(json!({
        "ok": true,
        "routine": routine.name,
        "app": routine.app,
        "steps_executed": resolved_steps.len(),
        "logs": out.logs,
        "ui_delta": parsed_result.get("ui_delta").cloned().unwrap_or(Value::Null),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "cua_routine_test_{}_{}",
            tag,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn routine_save_load_interpolate_and_delete_roundtrip() {
        let dir = temp_dir("roundtrip");
        let r = SavedRoutine {
            name: "search_contact".into(),
            app: "Contacts".into(),
            description: "Search a person by name".into(),
            params: vec!["keyword".into()],
            steps: vec![
                json!({ "action": "open_app", "app": "Contacts" }),
                json!({ "action": "set_field", "query": "搜索|Search", "value": "{{keyword}}", "submit": true }),
            ],
        };
        save_routine_in(&dir, r).expect("save routine");
        let listed = list_routines_in(&dir);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "search_contact");

        let loaded = load_routine_in(&dir, "search_contact").expect("load routine");
        let mut params = HashMap::new();
        params.insert("keyword".into(), "Alice".into());
        let resolved = interpolate_routine_steps(&loaded.steps, &params).expect("interpolate");
        assert_eq!(resolved[1]["value"], "Alice");

        // Missing param must error clearly
        assert!(interpolate_routine_steps(&loaded.steps, &HashMap::new()).is_err());

        assert!(delete_routine_in(&dir, "search_contact").unwrap());
        assert!(list_routines_in(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn routine_rejects_raw_coordinates_password_fields_and_path_traversal() {
        assert!(sanitize_routine_name("../evil").is_err());
        assert!(sanitize_routine_name("a/b").is_err());
        assert!(validate_routine_steps(&[json!({ "action": "click", "x": 100, "y": 200 })]).is_err());
        assert!(validate_routine_steps(&[json!({ "action": "click_text", "query": "OK", "element_token": "el_1_2" })]).is_err());
        assert!(validate_routine_steps(&[json!({ "action": "set_field", "query": "Password", "value": "123" })]).is_err());
    }
}
