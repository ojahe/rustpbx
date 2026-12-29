//! Answer-machine detection (AMD) handling.
//!
//! AMD results arrive either as an explicit RWI event (`amd_result` /
//! `call_amd_result`), through the internal report endpoint, or are inferred
//! from a realtime transcript that matches a voicemail greeting. Machine
//! dispositions are terminal for the target (no AI-slot retry) and optionally
//! record a `voicemail_drop` event with the configured message.

use crate::{error::ApiResult, repository as repo, state::CampaignState};
use serde_json::{Value, json};

pub fn normalize_result(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "human" | "person" | "live" => Some("human"),
        "machine" | "voicemail" | "answering_machine" | "answering-machine" | "amd_machine" => {
            Some("machine")
        }
        "unknown" | "uncertain" => Some("unknown"),
        _ => None,
    }
}

/// Extract an explicit AMD result from an RWI event type/payload.
pub fn explicit_amd_result(event_type: &str, payload: &Value) -> Option<String> {
    let is_amd_event = matches!(
        event_type,
        "amd_result" | "call_amd_result" | "amd" | "call_amd"
    );
    let raw = if is_amd_event {
        payload
            .get("amd_result")
            .and_then(Value::as_str)
            .or_else(|| payload.get("result").and_then(Value::as_str))
            .or_else(|| {
                payload
                    .get("data")
                    .and_then(|data| data.get("result").or_else(|| data.get("amd_result")))
                    .and_then(Value::as_str)
            })
    } else {
        payload
            .get("amd_result")
            .and_then(Value::as_str)
            .or_else(|| {
                payload
                    .get("data")
                    .and_then(|data| data.get("amd_result"))
                    .and_then(Value::as_str)
            })
    };
    match raw {
        Some(value) => normalize_result(value).map(str::to_string),
        None if is_amd_event => Some("unknown".to_string()),
        None => None,
    }
}

/// Heuristic voicemail greeting detection for realtime transcripts.
pub fn is_voicemail_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let english = [
        "voicemail",
        "voice mail",
        "leave a message",
        "leave your message",
        "leave your name",
        "after the tone",
        "after the beep",
        "at the tone",
        "at the beep",
        "recorded message",
        "not available right now",
        "can't take your call",
        "cannot take your call",
        "press 1 to leave",
    ];
    let chinese = [
        "语音信箱",
        "留言",
        "滴声后",
        "嘀声后",
        "嘟声后",
        "请在提示音",
        "暂时无法接听您的电话",
    ];
    english.iter().any(|needle| lower.contains(needle))
        || chinese.iter().any(|needle| text.contains(needle))
}

/// Apply an AMD result to a call. Returns `None` when the call is unknown.
pub async fn apply_amd_result(
    state: &CampaignState,
    tenant_id: i64,
    call_id: &str,
    raw_result: &str,
) -> ApiResult<Option<Value>> {
    let Some(result) = normalize_result(raw_result) else {
        return Err(crate::error::ApiError::BadRequest(format!(
            "unsupported amd result: {raw_result}"
        )));
    };
    let Some((campaign_id, target_id)) =
        repo::update_call_amd(&state.pool, tenant_id, call_id, result).await?
    else {
        return Ok(None);
    };
    let mut voicemail_drop = false;
    if result == "machine" {
        let campaign = repo::get_campaign(&state.pool, tenant_id, &campaign_id).await?;
        if let Some(drop) = campaign
            .and_then(|campaign| campaign.voicemail_drop)
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
        {
            let seq = repo::next_event_seq(&state.pool, tenant_id, call_id).await?;
            let payload = json!({
                "text": drop,
                "amd_result": "machine",
            })
            .to_string();
            repo::insert_event(
                &state.pool,
                tenant_id,
                call_id,
                seq,
                "voicemail_drop",
                &payload,
            )
            .await?;
            voicemail_drop = true;
        }
    }
    Ok(Some(json!({
        "call_id": call_id,
        "amd_result": result,
        "campaign_id": campaign_id,
        "target_id": target_id,
        "voicemail_drop_recorded": voicemail_drop,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_amd_result_aliases() {
        assert_eq!(normalize_result("Human"), Some("human"));
        assert_eq!(normalize_result("answering_machine"), Some("machine"));
        assert_eq!(normalize_result("voicemail"), Some("machine"));
        assert_eq!(normalize_result("uncertain"), Some("unknown"));
        assert!(normalize_result("banana").is_none());
    }

    #[test]
    fn explicit_amd_event_is_extracted() {
        let payload = json!({ "call_id": "c1", "result": "machine" });
        assert_eq!(
            explicit_amd_result("amd_result", &payload).as_deref(),
            Some("machine")
        );
        assert!(explicit_amd_result("call_answered", &payload).is_none());
    }

    #[test]
    fn voicemail_greetings_are_detected() {
        assert!(is_voicemail_text(
            "Hi, you've reached John. Please leave a message after the beep."
        ));
        assert!(is_voicemail_text("您好，这里是某某公司，请在滴声后留言。"));
        assert!(!is_voicemail_text("您好，请问您是哪位？"));
    }
}
