use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::refusal::{refusal_err, RefusalCode};

pub const POLICY_FILE_ENV: &str = "COMPUTER_USE_POLICY_FILE";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyDocument {
    #[serde(default)]
    pub allow: AllowSection,
    #[serde(default)]
    pub deny: DenySection,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllowSection {
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub rules: Vec<ToolRule>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DenySection {
    #[serde(default)]
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolRule {
    pub tool: String,
    #[serde(default)]
    pub constraints: HashMap<String, ArgConstraint>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArgConstraint {
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub min_length: Option<usize>,
    #[serde(default)]
    pub max_length: Option<usize>,
    #[serde(default)]
    pub allowed: Option<Vec<String>>,
    #[serde(default)]
    pub pattern: Option<String>,
}

#[derive(Debug, Clone)]
pub enum PolicyEngine {
    Unrestricted,
    Enforced {
        source: String,
        allow_tools: HashSet<String>,
        deny_tools: HashSet<String>,
        rules: Vec<ToolRule>,
    },
}

static GLOBAL_POLICY: OnceLock<RwLock<PolicyEngine>> = OnceLock::new();

fn policy_lock() -> &'static RwLock<PolicyEngine> {
    GLOBAL_POLICY.get_or_init(|| RwLock::new(PolicyEngine::Unrestricted))
}

/// Initialize the process-wide security policy from `COMPUTER_USE_POLICY_FILE`.
///
/// Fail-closed contract:
/// - If `COMPUTER_USE_POLICY_FILE` is unset or empty -> `Unrestricted` (backward compatible).
/// - If set -> must exist and parse cleanly as JSON or supported YAML; any error fails startup.
pub fn init_global_policy() -> Result<(), String> {
    let raw_env = std::env::var(POLICY_FILE_ENV).ok();
    let Some(path_str) = raw_env.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        if let Ok(mut guard) = policy_lock().write() {
            *guard = PolicyEngine::Unrestricted;
        }
        return Ok(());
    };
    let engine = PolicyEngine::from_file(Path::new(path_str))?;
    if let Ok(mut guard) = policy_lock().write() {
        *guard = engine;
    }
    Ok(())
}

/// Summary for diagnostics / dashboard status.
#[allow(dead_code)]
pub fn policy_status_summary() -> Value {
    match policy_lock().read() {
        Ok(guard) => match &*guard {
            PolicyEngine::Unrestricted => json!({ "enforced": false, "mode": "unrestricted" }),
            PolicyEngine::Enforced {
                source,
                allow_tools,
                deny_tools,
                rules,
            } => json!({
                "enforced": true,
                "mode": "policy_file",
                "source": source,
                "allow_tools_count": allow_tools.len(),
                "deny_tools_count": deny_tools.len(),
                "rules_count": rules.len()
            }),
        },
        Err(_) => json!({ "enforced": false, "mode": "unknown" }),
    }
}

pub fn check_tool_call(tool_name: &str, args: &Value) -> Result<(), String> {
    let guard = policy_lock()
        .read()
        .map_err(|_| "Policy lock poisoned".to_string())?;
    guard.check_tool_call(tool_name, args)
}

/// Map a `desktop_batch` step action to the corresponding MCP tool name(s) and check policy
/// so `desktop_batch` cannot bypass tool-level deny/rule constraints.
pub fn check_batch_step(action: &str, step: &Value, default_app: Option<&str>) -> Result<(), String> {
    let guard = policy_lock()
        .read()
        .map_err(|_| "Policy lock poisoned".to_string())?;
    if matches!(&*guard, PolicyEngine::Unrestricted) {
        return Ok(());
    }
    let mapped = match action {
        "open_app" => "desktop_open_app",
        "menu" | "click_menu" => "desktop_menu",
        "file_dialog" => "desktop_file_dialog",
        "inspect_ui" => "desktop_inspect_ui",
        "find_text" => "desktop_find_text",
        "click_text" => "desktop_click_text",
        "wait_text" => "desktop_wait_text",
        "screenshot" => "desktop_screenshot",
        "draw" | "draw_path" | "draw_shape" => "desktop_draw",
        "drag" | "drag_to" => "drag",
        "hover" => "move_to",
        "act" | "click_element" | "set_value" | "set_field" => "desktop_act",
        "annotate" | "clear_annotations" => "desktop_annotate",
        "routine" => "desktop_routine",
        "browser" => "desktop_browser",
        other => other,
    };

    let mut effective_args = step.clone();
    if let Some(obj) = effective_args.as_object_mut() {
        if !obj.contains_key("app") {
            if let Some(app_name) = default_app {
                obj.insert("app".to_string(), Value::String(app_name.to_string()));
            }
        }
    }

    // Deny overrides apply to both the raw batch action name and its mapped MCP tool name.
    if let PolicyEngine::Enforced { deny_tools, .. } = &*guard {
        if deny_tools.contains(&action.to_lowercase()) || deny_tools.contains(&mapped.to_lowercase()) {
            return Err(refusal_err(
                RefusalCode::PolicyDenied,
                format!("Batch step action \"{action}\" (mapped to \"{mapped}\") is explicitly denied by policy"),
                "Remove this step or update COMPUTER_USE_POLICY_FILE",
            ));
        }
    }

    // If `desktop_batch` itself was allowed via `allow.tools`, still verify any tool-specific
    // rules declared for the mapped tool (or raw action) if such rules exist.
    if let PolicyEngine::Enforced {
        allow_tools, rules, ..
    } = &*guard
    {
        let mapped_lc = mapped.to_lowercase();
        let action_lc = action.to_lowercase();
        let has_specific_rule = rules.iter().any(|r| {
            let rt = r.tool.to_lowercase();
            rt == mapped_lc || rt == action_lc
        });
        if has_specific_rule && !allow_tools.contains(&mapped_lc) && !allow_tools.contains(&action_lc) {
            return guard.check_tool_call(mapped, &effective_args);
        }
    }
    Ok(())
}

impl PolicyEngine {
    pub fn from_file(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Err(format!(
                "Policy file set in {POLICY_FILE_ENV} does not exist or is not a regular file: {}",
                path.display()
            ));
        }
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read policy file {}: {e}", path.display()))?;
        let doc = parse_policy_str(&raw, path)?;
        Self::from_document(doc, path.display().to_string())
    }

    #[cfg(test)]
    pub fn from_str_for_test(raw: &str, ext: &str) -> Result<Self, String> {
        let p = Path::new(if ext == "json" { "policy.json" } else { "policy.yaml" });
        let doc = parse_policy_str(raw, p)?;
        Self::from_document(doc, format!("inline.{ext}"))
    }

    fn from_document(doc: PolicyDocument, source: String) -> Result<Self, String> {
        // Validate every regex pattern upfront (fail-closed at startup).
        for rule in &doc.allow.rules {
            if rule.tool.trim().is_empty() {
                return Err(format!("Policy {source}: rule has empty 'tool' name"));
            }
            for (field, c) in &rule.constraints {
                if let Some(ref pat) = c.pattern {
                    compile_simple_pattern(pat).map_err(|e| {
                        format!(
                            "Policy {source}: invalid pattern for tool '{}' constraint '{}': {e}",
                            rule.tool, field
                        )
                    })?;
                }
            }
        }
        let allow_tools: HashSet<String> = doc
            .allow
            .tools
            .into_iter()
            .map(|t| t.trim().to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        let deny_tools: HashSet<String> = doc
            .deny
            .tools
            .into_iter()
            .map(|t| t.trim().to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        Ok(Self::Enforced {
            source,
            allow_tools,
            deny_tools,
            rules: doc.allow.rules,
        })
    }

    pub fn check_tool_call(&self, tool_name: &str, args: &Value) -> Result<(), String> {
        let Self::Enforced {
            allow_tools,
            deny_tools,
            rules,
            ..
        } = self
        else {
            return Ok(());
        };

        let norm = tool_name.trim().to_lowercase();
        if deny_tools.contains(&norm) {
            return Err(refusal_err(
                RefusalCode::PolicyDenied,
                format!("Tool \"{tool_name}\" is explicitly denied by {POLICY_FILE_ENV}"),
                "Update the policy file if this tool should be permitted",
            ));
        }

        // Internal dashboard UI lifecycle helpers stay allowed unless explicitly denied above.
        if matches!(
            norm.as_str(),
            "app_status" | "app_hud_control" | "app_reload_server"
        ) {
            return Ok(());
        }

        if allow_tools.contains(&norm) || allow_tools.contains("*") {
            return Ok(());
        }

        let matching_rules: Vec<&ToolRule> = rules
            .iter()
            .filter(|r| r.tool.trim().eq_ignore_ascii_case(&norm))
            .collect();

        if matching_rules.is_empty() {
            return Err(refusal_err(
                RefusalCode::PolicyDenied,
                format!("Tool \"{tool_name}\" is not permitted by {POLICY_FILE_ENV} (deny-by-default)"),
                "Add the tool to allow.tools or add a matching entry under allow.rules",
            ));
        }

        let mut last_reason = String::new();
        for rule in matching_rules {
            match check_constraints(&rule.constraints, args) {
                Ok(()) => return Ok(()),
                Err(reason) => last_reason = reason,
            }
        }

        Err(refusal_err(
            RefusalCode::PolicyDenied,
            format!("Tool \"{tool_name}\" arguments violated policy constraints: {last_reason}"),
            "Adjust tool arguments to stay within configured policy constraints",
        ))
    }
}

fn check_constraints(
    constraints: &HashMap<String, ArgConstraint>,
    args: &Value,
) -> Result<(), String> {
    let empty = serde_json::Map::new();
    let arg_map = args.as_object().unwrap_or(&empty);

    for (field, c) in constraints {
        let Some(val) = arg_map.get(field) else {
            // If an `allowed` whitelist is configured on a field and the field is absent,
            // reject only when it's a mandatory constrained field (e.g. `app`, `url`);
            // numeric bounds / max_length on optional absent args pass unless present.
            if c.allowed.is_some() || c.min_length.is_some() {
                return Err(format!("missing constrained argument '{field}'"));
            }
            continue;
        };

        if let Some(min_v) = c.min {
            let num = val
                .as_f64()
                .ok_or_else(|| format!("argument '{field}' must be a number >= {min_v}"))?;
            if num < min_v {
                return Err(format!("argument '{field}'={num} is below min {min_v}"));
            }
        }
        if let Some(max_v) = c.max {
            let num = val
                .as_f64()
                .ok_or_else(|| format!("argument '{field}' must be a number <= {max_v}"))?;
            if num > max_v {
                return Err(format!("argument '{field}'={num} exceeds max {max_v}"));
            }
        }
        if let Some(min_len) = c.min_length {
            let s = val
                .as_str()
                .ok_or_else(|| format!("argument '{field}' must be a string"))?;
            if s.chars().count() < min_len {
                return Err(format!(
                    "argument '{field}' length {} < min_length {min_len}",
                    s.chars().count()
                ));
            }
        }
        if let Some(max_len) = c.max_length {
            let s = val
                .as_str()
                .ok_or_else(|| format!("argument '{field}' must be a string"))?;
            if s.chars().count() > max_len {
                return Err(format!(
                    "argument '{field}' length {} > max_length {max_len}",
                    s.chars().count()
                ));
            }
        }
        if let Some(ref allowed) = c.allowed {
            let s = val
                .as_str()
                .ok_or_else(|| format!("argument '{field}' must be a string in allowlist"))?;
            let ok = allowed
                .iter()
                .any(|item| item.trim().eq_ignore_ascii_case(s.trim()));
            if !ok {
                return Err(format!("argument '{field}'=\"{s}\" not in allowed list {allowed:?}"));
            }
        }
        if let Some(ref pat) = c.pattern {
            let s = val
                .as_str()
                .ok_or_else(|| format!("argument '{field}' must be a string matching '{pat}'"))?;
            let compiled = compile_simple_pattern(pat)?;
            if !compiled.is_match(s) {
                return Err(format!("argument '{field}'=\"{s}\" did not match pattern \"{pat}\""));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Zero-dependency JSON + YAML subset parser for PolicyDocument
// ---------------------------------------------------------------------------

fn parse_policy_str(raw: &str, path: &Path) -> Result<PolicyDocument, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("Policy file {} is empty", path.display()));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    if ext == "json" || trimmed.starts_with('{') {
        return serde_json::from_str::<PolicyDocument>(trimmed)
            .map_err(|e| format!("Invalid JSON policy in {}: {e}", path.display()));
    }
    let val = parse_yaml_subset(trimmed)
        .map_err(|e| format!("Invalid YAML policy in {}: {e}", path.display()))?;
    serde_json::from_value::<PolicyDocument>(val)
        .map_err(|e| format!("Policy schema error in {}: {e}", path.display()))
}

fn strip_yaml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double && ch == '\\' {
            escaped = true;
            continue;
        }
        if !in_double && ch == '\'' {
            in_single = !in_single;
            continue;
        }
        if !in_single && ch == '"' {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double && ch == '#' {
            return &line[..idx];
        }
    }
    line
}

fn split_flow_items(s: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut depth = 0i32;

    for ch in s.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if in_double && ch == '\\' {
            cur.push(ch);
            escaped = true;
            continue;
        }
        if !in_double && ch == '\'' {
            in_single = !in_single;
            cur.push(ch);
            continue;
        }
        if !in_single && ch == '"' {
            in_double = !in_double;
            cur.push(ch);
            continue;
        }
        if !in_single && !in_double {
            match ch {
                '[' | '{' => {
                    depth += 1;
                    cur.push(ch);
                }
                ']' | '}' => {
                    depth -= 1;
                    cur.push(ch);
                }
                ',' if depth == 0 => {
                    let t = cur.trim();
                    if !t.is_empty() {
                        out.push(t.to_string());
                    }
                    cur.clear();
                }
                _ => cur.push(ch),
            }
        } else {
            cur.push(ch);
        }
    }
    if in_single || in_double || depth != 0 {
        return Err(format!("Unclosed quote or bracket in flow expression: {s}"));
    }
    let tail = cur.trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    Ok(out)
}

fn find_unquoted_colon(s: &str) -> Option<usize> {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut depth = 0i32;
    let bytes = s.as_bytes();
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double && ch == '\\' {
            escaped = true;
            continue;
        }
        if !in_double && ch == '\'' {
            in_single = !in_single;
            continue;
        }
        if !in_single && ch == '"' {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double {
            match ch {
                '[' | '{' => depth += 1,
                ']' | '}' => depth -= 1,
                ':' if depth == 0 => {
                    let next = bytes.get(idx + 1).copied();
                    if next.is_none() || matches!(next, Some(b' ' | b'\t')) {
                        return Some(idx);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

fn parse_yaml_scalar_or_flow(raw: &str) -> Result<Value, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(Value::Null);
    }
    if let Some(inner) = s.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
        let items = split_flow_items(inner)?;
        let mut arr = Vec::with_capacity(items.len());
        for item in items {
            arr.push(parse_yaml_scalar_or_flow(&item)?);
        }
        return Ok(Value::Array(arr));
    }
    if let Some(inner) = s.strip_prefix('{').and_then(|x| x.strip_suffix('}')) {
        let items = split_flow_items(inner)?;
        let mut map = serde_json::Map::new();
        for item in items {
            let colon = find_unquoted_colon(&item)
                .ok_or_else(|| format!("Expected 'key: value' inside inline map: {item}"))?;
            let k = unquote_yaml_str(item[..colon].trim())?;
            let v = parse_yaml_scalar_or_flow(&item[colon + 1..])?;
            map.insert(k, v);
        }
        return Ok(Value::Object(map));
    }
    if s.starts_with('"') {
        return serde_json::from_str::<String>(s)
            .map(Value::String)
            .map_err(|e| format!("Invalid double-quoted string {s}: {e}"));
    }
    if s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2 {
        let inner = &s[1..s.len() - 1];
        return Ok(Value::String(inner.replace("''", "'")));
    }
    if s == "true" {
        return Ok(Value::Bool(true));
    }
    if s == "false" {
        return Ok(Value::Bool(false));
    }
    if s == "null" || s == "~" {
        return Ok(Value::Null);
    }
    if let Ok(i) = s.parse::<i64>() {
        return Ok(Value::Number(i.into()));
    }
    if let Ok(f) = s.parse::<f64>() {
        if let Some(n) = serde_json::Number::from_f64(f) {
            return Ok(Value::Number(n));
        }
    }
    Ok(Value::String(s.to_string()))
}

fn unquote_yaml_str(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.starts_with('"') {
        serde_json::from_str::<String>(s).map_err(|e| format!("Invalid quoted key {s}: {e}"))
    } else if s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2 {
        Ok(s[1..s.len() - 1].replace("''", "'"))
    } else {
        Ok(s.to_string())
    }
}

struct YamlLine {
    lineno: usize,
    indent: usize,
    text: String,
}

fn parse_yaml_subset(input: &str) -> Result<Value, String> {
    let mut lines = Vec::new();
    for (idx, raw_line) in input.lines().enumerate() {
        if raw_line.contains('\t') {
            let trimmed_start = raw_line.trim_start_matches(' ');
            if trimmed_start.starts_with('\t') {
                return Err(format!("Line {}: tabs are not allowed for indentation", idx + 1));
            }
        }
        let no_comment = strip_yaml_comment(raw_line);
        let trimmed_end = no_comment.trim_end();
        if trimmed_end.trim().is_empty() {
            continue;
        }
        let indent = trimmed_end.len() - trimmed_end.trim_start_matches(' ').len();
        lines.push(YamlLine {
            lineno: idx + 1,
            indent,
            text: trimmed_end[indent..].to_string(),
        });
    }
    if lines.is_empty() {
        return Err("YAML document contains no entries".to_string());
    }
    let mut pos = 0usize;
    let val = parse_yaml_block(&lines, &mut pos, lines[0].indent)?;
    if pos < lines.len() {
        return Err(format!(
            "Line {}: unexpected trailing content \"{}\"",
            lines[pos].lineno, lines[pos].text
        ));
    }
    Ok(val)
}

fn parse_yaml_block(lines: &[YamlLine], pos: &mut usize, base_indent: usize) -> Result<Value, String> {
    if *pos >= lines.len() {
        return Ok(Value::Null);
    }
    if lines[*pos].text == "-" || lines[*pos].text.starts_with("- ") {
        parse_yaml_seq(lines, pos, base_indent)
    } else {
        parse_yaml_map(lines, pos, base_indent)
    }
}

fn parse_yaml_seq(lines: &[YamlLine], pos: &mut usize, base_indent: usize) -> Result<Value, String> {
    let mut arr = Vec::new();
    while *pos < lines.len() {
        let ln = &lines[*pos];
        if ln.indent < base_indent {
            break;
        }
        if ln.indent > base_indent {
            return Err(format!("Line {}: unexpected indentation in list", ln.lineno));
        }
        let rest = if ln.text == "-" {
            ""
        } else if let Some(r) = ln.text.strip_prefix("- ") {
            r.trim()
        } else {
            break;
        };
        *pos += 1;
        if rest.is_empty() {
            if *pos < lines.len() && lines[*pos].indent > base_indent {
                let child_indent = lines[*pos].indent;
                arr.push(parse_yaml_block(lines, pos, child_indent)?);
            } else {
                arr.push(Value::Null);
            }
        } else if let Some(colon) = find_unquoted_colon(rest) {
            // Inline start of a mapping item inside a sequence, e.g. `- tool: desktop_draw`
            let mut map = serde_json::Map::new();
            let k = unquote_yaml_str(rest[..colon].trim())?;
            let v_str = rest[colon + 1..].trim();
            let item_indent = base_indent + 2;
            let val = if v_str.is_empty() {
                if *pos < lines.len() && lines[*pos].indent > item_indent {
                    let ci = lines[*pos].indent;
                    parse_yaml_block(lines, pos, ci)?
                } else {
                    Value::Null
                }
            } else {
                parse_yaml_scalar_or_flow(v_str)?
            };
            map.insert(k, val);
            // Parse sibling keys indented deeper than the `-` marker.
            if *pos < lines.len() && lines[*pos].indent > base_indent {
                let sib_indent = lines[*pos].indent;
                if let Value::Object(extra) = parse_yaml_map(lines, pos, sib_indent)? {
                    for (ek, ev) in extra {
                        map.insert(ek, ev);
                    }
                }
            }
            arr.push(Value::Object(map));
        } else {
            arr.push(parse_yaml_scalar_or_flow(rest)?);
        }
    }
    Ok(Value::Array(arr))
}

fn parse_yaml_map(lines: &[YamlLine], pos: &mut usize, base_indent: usize) -> Result<Value, String> {
    let mut map = serde_json::Map::new();
    while *pos < lines.len() {
        let ln = &lines[*pos];
        if ln.indent < base_indent {
            break;
        }
        if ln.indent > base_indent {
            return Err(format!(
                "Line {}: unexpected indentation \"{}\"",
                ln.lineno, ln.text
            ));
        }
        if ln.text == "-" || ln.text.starts_with("- ") {
            break;
        }
        let colon = find_unquoted_colon(&ln.text).ok_or_else(|| {
            format!(
                "Line {}: expected 'key: value' syntax, got \"{}\"",
                ln.lineno, ln.text
            )
        })?;
        let key = unquote_yaml_str(ln.text[..colon].trim())?;
        let val_str = ln.text[colon + 1..].trim();
        *pos += 1;
        let val = if val_str.is_empty() {
            if *pos < lines.len() && lines[*pos].indent > base_indent {
                let child_indent = lines[*pos].indent;
                parse_yaml_block(lines, pos, child_indent)?
            } else {
                Value::Null
            }
        } else {
            parse_yaml_scalar_or_flow(val_str)?
        };
        map.insert(key, val);
    }
    Ok(Value::Object(map))
}

// ---------------------------------------------------------------------------
// Zero-dependency safe regex subset matcher (^, $, ., [...], \s, \d, \w, *, +, ?)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Atom {
    Any,
    Literal(char),
    Digit,
    Word,
    Space,
    Class { negated: bool, ranges: Vec<(char, char)> },
}

impl Atom {
    fn matches(&self, ch: char) -> bool {
        match self {
            Self::Any => ch != '\n',
            Self::Literal(c) => ch == *c,
            Self::Digit => ch.is_ascii_digit(),
            Self::Word => ch.is_ascii_alphanumeric() || ch == '_',
            Self::Space => ch.is_whitespace(),
            Self::Class { negated, ranges } => {
                let hit = ranges.iter().any(|&(a, b)| ch >= a && ch <= b);
                if *negated { !hit } else { hit }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Quant {
    One,
    ZeroOrOne,
    ZeroOrMore,
    OneOrMore,
}

#[derive(Debug, Clone)]
struct SimplePattern {
    anchored_start: bool,
    anchored_end: bool,
    tokens: Vec<(Atom, Quant)>,
}

fn compile_simple_pattern(raw: &str) -> Result<SimplePattern, String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0usize;
    let mut anchored_start = false;
    let mut anchored_end = false;
    let mut end = chars.len();

    if i < end && chars[i] == '^' {
        anchored_start = true;
        i += 1;
    }
    if end > i && chars[end - 1] == '$' {
        // Count preceding backslashes to ensure `$` is not escaped.
        let mut bs = 0usize;
        let mut k = end - 1;
        while k > i && chars[k - 1] == '\\' {
            bs += 1;
            k -= 1;
        }
        if bs % 2 == 0 {
            anchored_end = true;
            end -= 1;
        }
    }

    let mut tokens = Vec::new();
    while i < end {
        let ch = chars[i];
        let atom = match ch {
            '.' => {
                i += 1;
                Atom::Any
            }
            '(' | ')' | '|' | '{' | '}' => {
                return Err(format!(
                    "Unsupported regex construct '{ch}' in zero-dependency policy matcher"
                ));
            }
            '\\' => {
                i += 1;
                if i >= end {
                    return Err("Trailing backslash in pattern".to_string());
                }
                let esc = chars[i];
                i += 1;
                match esc {
                    'd' => Atom::Digit,
                    'w' => Atom::Word,
                    's' => Atom::Space,
                    other => Atom::Literal(other),
                }
            }
            '[' => {
                i += 1;
                let mut negated = false;
                if i < end && chars[i] == '^' {
                    negated = true;
                    i += 1;
                }
                let mut ranges = Vec::new();
                let mut closed = false;
                while i < end {
                    if chars[i] == ']' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    let c1 = if chars[i] == '\\' && i + 1 < end {
                        i += 1;
                        let e = chars[i];
                        i += 1;
                        match e {
                            's' => {
                                ranges.push((' ', ' '));
                                ranges.push(('\t', '\r'));
                                continue;
                            }
                            'd' => {
                                ranges.push(('0', '9'));
                                continue;
                            }
                            'w' => {
                                ranges.push(('0', '9'));
                                ranges.push(('A', 'Z'));
                                ranges.push(('a', 'z'));
                                ranges.push(('_', '_'));
                                continue;
                            }
                            other => other,
                        }
                    } else {
                        let c = chars[i];
                        i += 1;
                        c
                    };
                    if i + 1 < end && chars[i] == '-' && chars[i + 1] != ']' {
                        i += 1; // consume '-'
                        let c2 = if chars[i] == '\\' && i + 1 < end {
                            i += 1;
                            let e = chars[i];
                            i += 1;
                            e
                        } else {
                            let c = chars[i];
                            i += 1;
                            c
                        };
                        ranges.push((c1, c2));
                    } else {
                        ranges.push((c1, c1));
                    }
                }
                if !closed {
                    return Err("Unclosed character class '[' in pattern".to_string());
                }
                Atom::Class { negated, ranges }
            }
            other => {
                i += 1;
                Atom::Literal(other)
            }
        };

        let quant = if i < end {
            match chars[i] {
                '*' => {
                    i += 1;
                    Quant::ZeroOrMore
                }
                '+' => {
                    i += 1;
                    Quant::OneOrMore
                }
                '?' => {
                    i += 1;
                    Quant::ZeroOrOne
                }
                _ => Quant::One,
            }
        } else {
            Quant::One
        };
        tokens.push((atom, quant));
    }

    Ok(SimplePattern {
        anchored_start,
        anchored_end,
        tokens,
    })
}

impl SimplePattern {
    fn is_match(&self, text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        let mut budget = 10_000usize;
        if self.anchored_start {
            self.match_from(&chars, 0, 0, &mut budget)
        } else {
            for start in 0..=chars.len() {
                if self.match_from(&chars, 0, start, &mut budget) {
                    return true;
                }
                if budget == 0 {
                    break;
                }
            }
            false
        }
    }

    fn match_from(&self, chars: &[char], ti: usize, ci: usize, budget: &mut usize) -> bool {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;

        if ti == self.tokens.len() {
            return if self.anchored_end {
                ci == chars.len()
            } else {
                true
            };
        }

        let (ref atom, quant) = self.tokens[ti];
        match quant {
            Quant::One => {
                ci < chars.len()
                    && atom.matches(chars[ci])
                    && self.match_from(chars, ti + 1, ci + 1, budget)
            }
            Quant::ZeroOrOne => {
                (ci < chars.len()
                    && atom.matches(chars[ci])
                    && self.match_from(chars, ti + 1, ci + 1, budget))
                    || self.match_from(chars, ti + 1, ci, budget)
            }
            Quant::ZeroOrMore => {
                let mut k = ci;
                while k < chars.len() && atom.matches(chars[k]) {
                    k += 1;
                }
                loop {
                    if self.match_from(chars, ti + 1, k, budget) {
                        return true;
                    }
                    if k == ci || *budget == 0 {
                        return false;
                    }
                    k -= 1;
                }
            }
            Quant::OneOrMore => {
                let mut k = ci;
                while k < chars.len() && atom.matches(chars[k]) {
                    k += 1;
                }
                if k == ci {
                    return false;
                }
                loop {
                    if self.match_from(chars, ti + 1, k, budget) {
                        return true;
                    }
                    if k == ci + 1 || *budget == 0 {
                        return false;
                    }
                    k -= 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static POLICY_TEST_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn missing_policy_file_fails_closed() {
        let res = PolicyEngine::from_file(Path::new("/nonexistent/definitely-missing-policy.yaml"));
        assert!(res.is_err());
    }

    #[test]
    fn yaml_policy_enforces_allow_deny_and_constraints() {
        let yaml = r#"
# Example policy
allow:
  tools: [desktop_windows, desktop_inspect_ui]
  rules:
    - tool: desktop_open_app
      constraints:
        app:
          allowed: [Calculator, TextEdit]
    - tool: desktop_draw
      constraints:
        x: { min: 0, max: 1920 }
        y: { min: 0, max: 1080 }
    - tool: desktop_act
      constraints:
        value: { max_length: 20, pattern: "^[a-zA-Z0-9\\s._-]+$" }
deny:
  tools: [desktop_update, desktop_windows]
"#;
        let engine = PolicyEngine::from_str_for_test(yaml, "yaml").expect("valid yaml policy");

        // Deny overrides allow
        let err = engine.check_tool_call("desktop_windows", &json!({})).unwrap_err();
        assert!(err.contains("[REFUSAL:policy_denied]"));

        // Allowed tool passes
        assert!(engine.check_tool_call("desktop_inspect_ui", &json!({"app": "Finder"})).is_ok());

        // Unlisted tool denied by default
        let err_unlisted = engine.check_tool_call("desktop_browser", &json!({})).unwrap_err();
        assert!(err_unlisted.contains("[REFUSAL:policy_denied]"));

        // App allowlist rule
        assert!(engine
            .check_tool_call("desktop_open_app", &json!({"app": "Calculator"}))
            .is_ok());
        assert!(engine
            .check_tool_call("desktop_open_app", &json!({"app": "Terminal"}))
            .is_err());

        // Numeric range constraint
        assert!(engine
            .check_tool_call("desktop_draw", &json!({"x": 500, "y": 400}))
            .is_ok());
        assert!(engine
            .check_tool_call("desktop_draw", &json!({"x": 2500, "y": 400}))
            .is_err());

        // String pattern + max_length constraint
        assert!(engine
            .check_tool_call("desktop_act", &json!({"value": "hello_world 123"}))
            .is_ok());
        assert!(engine
            .check_tool_call("desktop_act", &json!({"value": "bad$char!"}))
            .is_err());
        assert!(engine
            .check_tool_call("desktop_act", &json!({"value": "this string is definitely way too long"}))
            .is_err());
    }

    #[test]
    fn json_policy_parses_and_rejects_unknown_fields() {
        let good = r#"{
            "allow": { "tools": ["desktop_permissions"] },
            "deny": { "tools": ["desktop_exec"] }
        }"#;
        let eng = PolicyEngine::from_str_for_test(good, "json").expect("valid json");
        assert!(eng.check_tool_call("desktop_permissions", &json!({})).is_ok());
        assert!(eng.check_tool_call("desktop_exec", &json!({})).is_err());

        let bad = r#"{ "allow": { "unknown_key": true } }"#;
        assert!(PolicyEngine::from_str_for_test(bad, "json").is_err());
    }

    #[test]
    fn internal_dashboard_tools_allowed_unless_explicitly_denied() {
        let yaml = "allow:\n  tools: [desktop_permissions]\n";
        let eng = PolicyEngine::from_str_for_test(yaml, "yaml").unwrap();
        assert!(eng.check_tool_call("app_status", &json!({})).is_ok());

        let yaml_deny = "allow:\n  tools: [desktop_permissions]\ndeny:\n  tools: [app_status]\n";
        let eng_deny = PolicyEngine::from_str_for_test(yaml_deny, "yaml").unwrap();
        assert!(eng_deny.check_tool_call("app_status", &json!({})).is_err());
    }

    #[test]
    fn batch_step_enforces_mapped_deny_and_app_rules() {
        let _serial = POLICY_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let yaml = r#"
allow:
  tools: [desktop_batch]
  rules:
    - tool: desktop_open_app
      constraints:
        app:
          allowed: [Calculator]
deny:
  tools: [desktop_browser]
"#;
        let eng = PolicyEngine::from_str_for_test(yaml, "yaml").unwrap();
        if let Ok(mut g) = policy_lock().write() {
            *g = eng;
        }
        // Denied mapped tool inside batch is blocked
        let denied = check_batch_step("browser", &json!({"action": "browser"}), None);
        assert!(denied.is_err());
        assert!(denied.unwrap_err().contains("[REFUSAL:policy_denied]"));

        // Constrained open_app allows Calculator and blocks Terminal
        assert!(check_batch_step("open_app", &json!({"app": "Calculator"}), None).is_ok());
        assert!(check_batch_step("open_app", &json!({"app": "Terminal"}), None).is_err());

        // Reset global policy back to unrestricted after test
        if let Ok(mut g) = policy_lock().write() {
            *g = PolicyEngine::Unrestricted;
        }
    }

    #[test]
    fn batch_drag_and_drag_to_enforce_policy_deny_and_rules() {
        let _serial = POLICY_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let yaml = r#"
allow:
  tools: [desktop_batch]
  rules:
    - tool: drag
      constraints:
        app:
          allowed: [VideoFusion-macOS]
    - tool: move_to
      constraints:
        app:
          allowed: [VideoFusion-macOS]
"#;
        let eng = PolicyEngine::from_str_for_test(yaml, "yaml").unwrap();
        if let Ok(mut g) = policy_lock().write() {
            *g = eng;
        }
        assert!(check_batch_step("drag", &json!({"app": "VideoFusion-macOS", "from": [10, 10], "to": [100, 10]}), None).is_ok());
        assert!(check_batch_step("drag_to", &json!({"app": "VideoFusion-macOS", "x": 100, "y": 10}), None).is_ok());
        assert!(check_batch_step("hover", &json!({"app": "VideoFusion-macOS", "x": 100, "y": 10}), None).is_ok());
        assert!(check_batch_step("drag", &json!({"app": "WeChat", "from": [10, 10], "to": [100, 10]}), None).is_err());
        assert!(check_batch_step("drag_to", &json!({"app": "WeChat", "x": 100, "y": 10}), None).is_err());
        assert!(check_batch_step("hover", &json!({"app": "WeChat", "x": 100, "y": 10}), None).is_err());

        if let Ok(mut g) = policy_lock().write() {
            *g = PolicyEngine::Unrestricted;
        }
    }
}
