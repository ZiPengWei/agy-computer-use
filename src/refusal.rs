use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum RefusalCode {
    BackgroundUnavailable,
    BackgroundOccluded,
    BackgroundUipiBlocked,
    SnapshotStale,
    CaptureStale,
    PolicyDenied,
    CdpNotBound,
    TargetNotFound,
    FocusLost,
    UserIntervention,
    ConfirmationRequired,
    ProcessRecycled,
}

impl RefusalCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BackgroundUnavailable => "background_unavailable",
            Self::BackgroundOccluded => "background_occluded",
            Self::BackgroundUipiBlocked => "background_uipi_blocked",
            Self::SnapshotStale => "snapshot_stale",
            Self::CaptureStale => "capture_stale",
            Self::PolicyDenied => "policy_denied",
            Self::CdpNotBound => "cdp_not_bound",
            Self::TargetNotFound => "target_not_found",
            Self::FocusLost => "focus_lost",
            Self::UserIntervention => "user_intervention",
            Self::ConfirmationRequired => "confirmation_required",
            Self::ProcessRecycled => "process_recycled",
        }
    }

    pub fn is_retryable(self) -> bool {
        matches!(
            self,
            Self::SnapshotStale
                | Self::CaptureStale
                | Self::BackgroundOccluded
                | Self::TargetNotFound
                | Self::FocusLost
                | Self::ProcessRecycled
        )
    }

    pub fn from_code_str(code: &str) -> Option<Self> {
        match code {
            "background_unavailable" => Some(Self::BackgroundUnavailable),
            "background_occluded" => Some(Self::BackgroundOccluded),
            "background_uipi_blocked" => Some(Self::BackgroundUipiBlocked),
            "snapshot_stale" => Some(Self::SnapshotStale),
            "capture_stale" => Some(Self::CaptureStale),
            "policy_denied" => Some(Self::PolicyDenied),
            "cdp_not_bound" => Some(Self::CdpNotBound),
            "target_not_found" => Some(Self::TargetNotFound),
            "focus_lost" => Some(Self::FocusLost),
            "user_intervention" => Some(Self::UserIntervention),
            "confirmation_required" => Some(Self::ConfirmationRequired),
            "process_recycled" => Some(Self::ProcessRecycled),
            _ => None,
        }
    }
}

/// Format a deterministic machine- and human-readable refusal error string.
pub fn refusal_err(
    code: RefusalCode,
    message: impl Into<String>,
    hint: impl Into<String>,
) -> String {
    let msg = message.into();
    let h = hint.into();
    if h.trim().is_empty() {
        format!("[REFUSAL:{}] {msg}", code.as_str())
    } else {
        format!("[REFUSAL:{}] {msg} (hint: {h})", code.as_str())
    }
}

/// Parse a formatted `[REFUSAL:<code>] ... (hint: ...)` string into structured JSON
/// suitable for MCP `structuredContent` when `isError` is true.
pub fn parse_refusal_json(err: &str) -> Option<Value> {
    let rest = err.trim().strip_prefix("[REFUSAL:")?;
    let end_bracket = rest.find(']')?;
    let code_str = &rest[..end_bracket];
    let code = RefusalCode::from_code_str(code_str)?;
    let body = rest[end_bracket + 1..].trim();
    let (message, hint) = if let Some(idx) = body.rfind(" (hint: ") {
        let m = body[..idx].trim();
        let h_raw = &body[idx + " (hint: ".len()..];
        let h = h_raw.strip_suffix(')').unwrap_or(h_raw).trim();
        (m, h)
    } else {
        (body, "")
    };
    Some(json!({
        "ok": false,
        "error": {
            "code": code.as_str(),
            "message": message,
            "hint": hint,
            "retryable": code.is_retryable()
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusal_roundtrip_parses_code_message_and_hint() {
        let s = refusal_err(
            RefusalCode::SnapshotStale,
            "Window resized from 800x600 to 1024x768",
            "Call desktop_inspect_ui again to refresh snapshot_id",
        );
        assert!(s.starts_with("[REFUSAL:snapshot_stale] "));
        let parsed = parse_refusal_json(&s).expect("must parse refusal");
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["error"]["code"], "snapshot_stale");
        assert_eq!(
            parsed["error"]["message"],
            "Window resized from 800x600 to 1024x768"
        );
        assert_eq!(
            parsed["error"]["hint"],
            "Call desktop_inspect_ui again to refresh snapshot_id"
        );
        assert_eq!(parsed["error"]["retryable"], true);
    }

    #[test]
    fn non_refusal_error_returns_none() {
        assert!(parse_refusal_json("plain error without code").is_none());
        assert!(parse_refusal_json("[REFUSAL:unknown_code] foo").is_none());
    }

    #[test]
    fn uipi_and_policy_refusals_are_non_retryable() {
        let s = refusal_err(RefusalCode::PolicyDenied, "Tool denied by policy", "Check policy file");
        let parsed = parse_refusal_json(&s).unwrap();
        assert_eq!(parsed["error"]["retryable"], false);

        let u = refusal_err(RefusalCode::BackgroundUipiBlocked, "Target is elevated", "");
        let parsed_u = parse_refusal_json(&u).unwrap();
        assert_eq!(parsed_u["error"]["code"], "background_uipi_blocked");
        assert_eq!(parsed_u["error"]["hint"], "");
        assert_eq!(parsed_u["error"]["retryable"], false);
    }

    #[test]
    fn focus_lost_and_user_intervention_roundtrip() {
        let f = refusal_err(
            RefusalCode::FocusLost,
            "Target window lost foreground focus",
            "Re-activate or use background mode",
        );
        let pf = parse_refusal_json(&f).expect("focus_lost must parse");
        assert_eq!(pf["error"]["code"], "focus_lost");
        assert_eq!(pf["error"]["retryable"], true);

        let u = refusal_err(
            RefusalCode::UserIntervention,
            "User moved physical mouse",
            "Yielding control to user",
        );
        let pu = parse_refusal_json(&u).expect("user_intervention must parse");
        assert_eq!(pu["error"]["code"], "user_intervention");
        assert_eq!(pu["error"]["retryable"], false);

        let c = refusal_err(
            RefusalCode::ConfirmationRequired,
            "Pay button requires confirmation",
            "Ask user then pass confirm=true",
        );
        let pc = parse_refusal_json(&c).expect("confirmation_required must parse");
        assert_eq!(pc["error"]["code"], "confirmation_required");
        assert_eq!(pc["error"]["retryable"], false);

        let p = refusal_err(
            RefusalCode::ProcessRecycled,
            "PID reused",
            "Re-inspect target",
        );
        let pp = parse_refusal_json(&p).expect("process_recycled must parse");
        assert_eq!(pp["error"]["code"], "process_recycled");
        assert_eq!(pp["error"]["retryable"], true);
    }
}
