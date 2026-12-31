//! Realtime AI handoff (transfer-to-human) helpers.
//!
//! The realtime bridge itself is a transport: it surfaces `function_call`
//! events. When the model calls a handoff function
//! (`handoff` / `transfer_to_human` / …), the session-side consumer turns it
//! into a blind transfer of the caller leg **and** emits a `handoff`
//! `realtime_event` carrying a human-readable summary plus the recent
//! transcript so downstream consumers (queues, agent screens, campaign
//! reports) receive the context with the transfer.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Function names treated as a transfer-to-human request.
pub const HANDOFF_FUNCTION_NAMES: &[&str] = &[
    "handoff",
    "handoff_to_human",
    "transfer_to_human",
    "transfer_call",
    "transfer_to_agent",
];

/// Maximum number of trailing transcript lines folded into an auto summary.
const SUMMARY_MAX_LINES: usize = 6;
/// Hard cap on generated summary characters.
const SUMMARY_MAX_CHARS: usize = 2000;
/// Fallback summary when neither the model nor the transcript provides text.
pub const DEFAULT_HANDOFF_SUMMARY: &str = "Caller requested transfer to a human agent.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffDecision {
    /// Transfer target understood by `TransferEndpoint::parse` (e.g.
    /// `queue:support`, `sip:1001@pbx.local`, `ivr:sales`).
    pub target: String,
    /// Human-readable summary to carry with the transfer.
    pub summary: String,
    /// Optional structured reason supplied by the model.
    pub reason: Option<String>,
}

/// True when `name` is a recognized handoff function name (case/whitespace
/// insensitive, also accepts `namespace.handoff`-style prefixed names).
pub fn is_handoff_function(name: &str) -> bool {
    let normalized = name.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    let tail = normalized.rsplit(['.', ':']).next().unwrap_or(&normalized);
    HANDOFF_FUNCTION_NAMES
        .iter()
        .any(|candidate| normalized == *candidate || tail == *candidate)
}

/// Build the handoff summary: prefer the model-provided `summary` field, else
/// fold the most recent finalized transcript lines. Always non-empty.
pub fn build_handoff_summary(transcript: &[String], explicit: Option<&str>) -> String {
    if let Some(text) = explicit.map(str::trim).filter(|t| !t.is_empty()) {
        return truncate_chars(text, SUMMARY_MAX_CHARS);
    }
    let joined: Vec<&str> = transcript
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .rev()
        .take(SUMMARY_MAX_LINES)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if joined.is_empty() {
        return DEFAULT_HANDOFF_SUMMARY.to_string();
    }
    truncate_chars(&joined.join(" / "), SUMMARY_MAX_CHARS)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// Parse a realtime `function_call` payload into a handoff decision.
///
/// `arguments` may be either a JSON object or the raw JSON string the provider
/// sent. Recognized target fields: `target` (verbatim), `destination`,
/// `transfer_to`, `to`, or `queue` (normalized to `queue:{value}` when it has
/// no `prefix:` form). Returns `None` for non-handoff functions or missing /
/// blank targets.
pub fn parse_handoff_call(
    name: &str,
    arguments: &Value,
    transcript: &[String],
) -> Option<HandoffDecision> {
    if !is_handoff_function(name) {
        return None;
    }
    let owned;
    let args: &Value = match arguments {
        Value::String(raw) => {
            owned = serde_json::from_str::<Value>(raw).ok()?;
            &owned
        }
        other => other,
    };
    let obj = args.as_object()?;
    let text_field = |key: &str| {
        obj.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    let target = if let Some(queue) = text_field("queue") {
        if queue.contains(':') {
            queue.to_string()
        } else {
            format!("queue:{queue}")
        }
    } else {
        ["target", "destination", "transfer_to", "to"]
            .into_iter()
            .find_map(text_field)
            .map(str::to_string)?
    };
    let reason = text_field("reason").map(str::to_string);
    let summary = build_handoff_summary(transcript, text_field("summary"));
    Some(HandoffDecision {
        target,
        summary,
        reason,
    })
}

/// Payload for the RWI `realtime_event` of kind `handoff`.
pub fn handoff_event_data(
    decision: &HandoffDecision,
    transcript: &[String],
    call_id: Option<&str>,
) -> Value {
    let mut data = serde_json::json!({
        "target": decision.target,
        "summary": decision.summary,
        "transcript": transcript,
    });
    if let Some(reason) = &decision.reason {
        data["reason"] = Value::String(reason.clone());
    }
    if let Some(call_id) = call_id {
        data["function_call_id"] = Value::String(call_id.to_string());
    }
    data
}

#[cfg(test)]
mod tests {
        trait Must<T> {
        fn must(self) -> T;
    }

    impl<T> Must<T> for Option<T> {
        fn must(self) -> T {
            match self {
                Some(value) => value,
                None => panic!("unexpected None"),
            }
        }
    }

    impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
        fn must(self) -> T {
            match self {
                Ok(value) => value,
                Err(error) => panic!("unexpected error: {error:?}"),
            }
        }
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn recognizes_handoff_function_names() {
        assert!(is_handoff_function("handoff"));
        assert!(is_handoff_function(" Transfer_To_Human "));
        assert!(is_handoff_function("tools.transfer_to_human"));
        assert!(is_handoff_function("support:handoff"));
        assert!(!is_handoff_function("lookup_customer"));
        assert!(!is_handoff_function(""));
    }

    #[test]
    fn parses_target_summary_and_reason_from_object_and_string_arguments() {
        let transcript = vec![
            "I need help with my order".to_string(),
            "The order number is 12345".to_string(),
        ];
        let object = json!({
            "target": "queue:support",
            "summary": "Customer wants a refund for order 12345",
            "reason": "refund",
        });
        let decision = parse_handoff_call("handoff", &object, &transcript).must();
        assert_eq!(decision.target, "queue:support");
        assert_eq!(decision.summary, "Customer wants a refund for order 12345");
        assert_eq!(decision.reason.as_deref(), Some("refund"));

        let raw = json!({ "queue": "billing" }).to_string();
        let decision = parse_handoff_call("transfer_to_human", &Value::String(raw), &transcript)
            .must();
        assert_eq!(decision.target, "queue:billing");
        assert_eq!(
            decision.summary,
            "I need help with my order / The order number is 12345"
        );
        assert_eq!(decision.reason, None);
    }

    #[test]
    fn rejects_non_handoff_and_missing_targets() {
        let transcript = vec!["hello".to_string()];
        assert!(parse_handoff_call("lookup_customer", &json!({"target": "x"}), &transcript).is_none());
        assert!(parse_handoff_call("handoff", &json!({}), &transcript).is_none());
        assert!(
            parse_handoff_call("handoff", &json!({"target": "   "}), &transcript).is_none()
        );
        assert!(parse_handoff_call("handoff", &Value::String("not json".into()), &transcript).is_none());
    }

    #[test]
    fn summary_falls_back_to_default_and_truncates() {
        assert_eq!(build_handoff_summary(&[], None), DEFAULT_HANDOFF_SUMMARY);
        assert_eq!(build_handoff_summary(&["  ".into()], Some("  ")), DEFAULT_HANDOFF_SUMMARY);
        let long = "x".repeat(SUMMARY_MAX_CHARS + 10);
        let summary = build_handoff_summary(&[], Some(&long));
        assert_eq!(summary.chars().count(), SUMMARY_MAX_CHARS + 1);
        assert!(summary.ends_with('…'));
    }

    #[test]
    fn event_data_carries_transfer_context() {
        let decision = HandoffDecision {
            target: "queue:support".into(),
            summary: "Refund".into(),
            reason: Some("billing".into()),
        };
        let data = handoff_event_data(&decision, &["hi".into()], Some("call_1"));
        assert_eq!(data["target"], "queue:support");
        assert_eq!(data["summary"], "Refund");
        assert_eq!(data["reason"], "billing");
        assert_eq!(data["function_call_id"], "call_1");
        assert_eq!(data["transcript"], json!(["hi"]));
    }
}
