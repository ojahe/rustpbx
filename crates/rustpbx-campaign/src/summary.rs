//! Post-call summary, intent tagging and quality scoring.
//!
//! Transcripts are collected from persisted RWI events (`transcript_final`,
//! finalized `transcript_segment`, realtime `transcript_final`). A configured
//! server-side LLM endpoint can refine the result; otherwise a deterministic
//! extractive/heuristic analyzer is used so the feature works offline.

use crate::{
    error::{ApiError, ApiResult},
    models::{CampaignCallSummary, QaRules, now_ms},
    repository as repo,
    state::CampaignState,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::warn;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptLine {
    pub side: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct SummaryResult {
    pub summary: String,
    pub intent: String,
    pub quality_score: i64,
    pub engine: &'static str,
}

/// Extract finalized transcript utterances from `(event_type, payload_json)`.
pub fn extract_transcript(events: &[(String, String)]) -> Vec<TranscriptLine> {
    let mut lines = Vec::new();
    for (event_type, payload_json) in events {
        let Ok(payload) = serde_json::from_str::<Value>(payload_json) else {
            continue;
        };
        let (text, side) = match event_type.as_str() {
            "transcript_final" => (
                payload
                    .get("text")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        payload
                            .get("data")
                            .and_then(|data| data.get("text"))
                            .and_then(Value::as_str)
                    })
                    .unwrap_or_default()
                    .to_string(),
                payload
                    .get("side")
                    .and_then(Value::as_str)
                    .unwrap_or("caller")
                    .to_string(),
            ),
            "transcript_segment" => {
                if payload.get("partial").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                (
                    payload
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    payload
                        .get("side")
                        .and_then(Value::as_str)
                        .unwrap_or("caller")
                        .to_string(),
                )
            }
            "realtime_event" => {
                let kind = payload.get("kind").and_then(Value::as_str).or_else(|| {
                    payload
                        .get("data")
                        .and_then(|data| data.get("kind"))
                        .and_then(Value::as_str)
                });
                if kind != Some("transcript_final") {
                    continue;
                }
                (
                    payload
                        .get("data")
                        .and_then(|data| data.get("text"))
                        .and_then(Value::as_str)
                        .or_else(|| payload.get("text").and_then(Value::as_str))
                        .unwrap_or_default()
                        .to_string(),
                    payload
                        .get("side")
                        .and_then(Value::as_str)
                        .unwrap_or("caller")
                        .to_string(),
                )
            }
            _ => continue,
        };
        let text = text.trim().to_string();
        if !text.is_empty() {
            lines.push(TranscriptLine { side, text });
        }
    }
    lines
}

fn is_email_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '%' | '+' | '-')
}

/// Mask phone-like digit runs, email addresses and long numeric identifiers
/// (for example national ID or bank card numbers) while keeping surrounding
/// punctuation and text intact.
pub fn redact_pii(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_alphanumeric() && (i == 0 || !is_email_char(chars[i - 1])) {
            let mut j = i;
            while j < chars.len() && is_email_char(chars[j]) {
                j += 1;
            }
            let token: String = chars[i..j].iter().collect();
            if let Some(at) = token.find('@') {
                let domain = &token[at + 1..];
                if !domain.is_empty()
                    && domain.contains('.')
                    && !domain.starts_with('.')
                    && !domain.ends_with('.')
                {
                    out.push_str("[email]");
                    i = j;
                    continue;
                }
            }
        }
        if c.is_ascii_digit() || c == '+' {
            let mut j = i;
            let mut last_digit = i;
            let mut digits = 0usize;
            let mut hyphens = 0usize;
            while j < chars.len() {
                let ch = chars[j];
                if ch.is_ascii_digit() {
                    digits += 1;
                    last_digit = j;
                    j += 1;
                } else if ch == '+' && j == i {
                    j += 1;
                } else if matches!(ch, '-' | ' ' | '(' | ')') {
                    if ch == '-' {
                        hyphens += 1;
                    }
                    j += 1;
                } else {
                    break;
                }
            }
            let end = last_digit + 1;
            let token: String = chars[i..end].iter().collect();
            let looks_like_date = hyphens == 2
                && digits <= 8
                && token.chars().all(|ch| ch.is_ascii_digit() || ch == '-')
                && token
                    .split('-')
                    .all(|part| !part.is_empty() && part.chars().all(|ch| ch.is_ascii_digit()));
            if digits >= 7 && !looks_like_date {
                out.push_str("[phone]");
                i = end;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

fn apply_redaction(lines: &mut [TranscriptLine], enabled: bool) {
    if !enabled {
        return;
    }
    for line in lines {
        line.text = redact_pii(&line.text);
    }
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(max_chars).collect();
    clipped.push('…');
    clipped
}

fn side_label(side: &str) -> &str {
    match side {
        "caller" => "客户",
        "callee" | "agent" | "assistant" => "坐席",
        other => other,
    }
}

pub fn classify_intent(lower_text: &str) -> &'static str {
    const RULES: &[(&str, &[&str])] = &[
        (
            "rejected",
            &[
                "不需要",
                "没兴趣",
                "不感兴趣",
                "不要",
                "拒绝",
                "取消",
                "别打",
                "not interested",
                "don't call",
                "do not call",
                "stop calling",
                "no thanks",
            ],
        ),
        (
            "transfer_agent",
            &[
                "转人工",
                "人工",
                "客服",
                "找负责人",
                "经理",
                "human",
                "agent",
                "representative",
                "operator",
                "speak to someone",
            ],
        ),
        (
            "pricing",
            &[
                "价格",
                "多少钱",
                "报价",
                "费用",
                "优惠",
                "收费",
                "price",
                "quote",
                "pricing",
                "cost",
                "how much",
                "discount",
                "fee",
            ],
        ),
        (
            "scheduling",
            &[
                "预约",
                "安排",
                "会议",
                "回电",
                "明天",
                "后天",
                "下午",
                "上午",
                "时间",
                "meeting",
                "schedule",
                "callback",
                "call back",
                "tomorrow",
                "appointment",
            ],
        ),
        (
            "support",
            &[
                "投诉",
                "故障",
                "问题",
                "退款",
                "售后",
                "维修",
                "complaint",
                "issue",
                "refund",
                "support",
                "problem",
                "broken",
                "bug",
            ],
        ),
        (
            "interested",
            &[
                "感兴趣",
                "可以",
                "好的",
                "了解",
                "需要",
                "行",
                "interested",
                "sounds good",
                "yes",
                "okay",
                "ok",
                "tell me more",
            ],
        ),
    ];
    for (intent, keywords) in RULES {
        if keywords.iter().any(|keyword| lower_text.contains(keyword)) {
            return intent;
        }
    }
    "other"
}

/// Deterministic offline analyzer over transcript lines.
pub fn summarize_transcript(lines: &[TranscriptLine]) -> SummaryResult {
    if lines.is_empty() {
        return SummaryResult {
            summary: "无转写内容".to_string(),
            intent: "unknown".to_string(),
            quality_score: 0,
            engine: "heuristic",
        };
    }
    let full_text = lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    let intent = classify_intent(&full_text);

    let mut score = 40i64;
    if lines.len() >= 2 {
        score += 10;
    }
    let customer_lines = lines
        .iter()
        .filter(|line| matches!(line.side.as_str(), "caller" | "callee"))
        .count();
    if customer_lines >= 1 {
        score += 10;
    }
    if customer_lines >= 2 {
        score += 10;
    }
    if !matches!(intent, "other" | "unknown") {
        score += 10;
    }
    if [
        "谢谢", "感谢", "再见", "好的", "可以", "thank", "goodbye", "bye",
    ]
    .iter()
    .any(|word| full_text.contains(word))
    {
        score += 10;
    }
    if intent == "rejected" {
        score -= 20;
    }
    let quality_score = score.clamp(0, 100);

    let mut snippets = Vec::new();
    for line in lines.iter().take(3) {
        let clipped = clip_chars(line.text.trim(), 60);
        if !clipped.is_empty() {
            snippets.push(format!("{}: {}", side_label(&line.side), clipped));
        }
    }
    let summary = format!("共{}句对话：{}", lines.len(), snippets.join("；"));
    SummaryResult {
        summary,
        intent: intent.to_string(),
        quality_score,
        engine: "heuristic",
    }
}

async fn llm_summarize(state: &CampaignState, transcript_text: &str) -> Option<SummaryResult> {
    let url = state.config.summary_llm_url.as_deref()?.trim();
    if url.is_empty() || transcript_text.trim().is_empty() {
        return None;
    }
    let model = state
        .config
        .summary_llm_model
        .as_deref()
        .unwrap_or("gpt-4o-mini");
    let body = json!({
        "model": model,
        "messages": [
            {
                "role": "system",
                "content": "你是呼叫中心质检助手。只输出 JSON：{\"summary\":\"中文摘要\",\"intent\":\"pricing|scheduling|transfer_agent|rejected|support|interested|other\",\"quality_score\":0到100的整数}"
            },
            { "role": "user", "content": transcript_text }
        ],
        "response_format": { "type": "json_object" }
    });
    let mut request = state
        .http_client
        .post(url)
        .timeout(std::time::Duration::from_secs(15))
        .json(&body);
    if let Some(key) = state
        .config
        .summary_llm_api_key
        .as_deref()
        .filter(|key| !key.is_empty())
    {
        request = request.bearer_auth(key);
    }
    let response = request.send().await.ok()?.error_for_status().ok()?;
    let value: Value = response.json().await.ok()?;
    let content = value
        .get("choices")
        .and_then(|choices| choices.get(0))
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)?;
    // Tolerate fenced JSON responses.
    let cleaned = content
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let parsed: Value = serde_json::from_str(cleaned).ok()?;
    let summary = parsed.get("summary")?.as_str()?.trim().to_string();
    let intent = parsed
        .get("intent")
        .and_then(Value::as_str)
        .unwrap_or("other")
        .to_string();
    let quality_score = parsed
        .get("quality_score")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .clamp(0, 100);
    Some(SummaryResult {
        summary,
        intent,
        quality_score,
        engine: "llm",
    })
}

/// Apply configurable QA rules to a summary result: adjust the quality score
/// for missing required / present forbidden phrases, clamp to
/// `[min_score, max_score]`, and return human-readable QA flags. Rules with
/// default values and no phrases leave the result unchanged.
pub fn apply_qa_rules(
    result: &mut SummaryResult,
    lines: &[TranscriptLine],
    rules: &QaRules,
) -> Vec<String> {
    let mut flags = Vec::new();
    let full_text = lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    for phrase in &rules.required_phrases {
        let needle = phrase.trim().to_lowercase();
        if needle.is_empty() {
            continue;
        }
        if !full_text.contains(&needle) {
            result.quality_score -= rules.missing_required_penalty;
            flags.push(format!("missing_required_phrase:{phrase}"));
        }
    }
    for phrase in &rules.forbidden_phrases {
        let needle = phrase.trim().to_lowercase();
        if needle.is_empty() {
            continue;
        }
        if full_text.contains(&needle) {
            result.quality_score -= rules.forbidden_penalty;
            flags.push(format!("forbidden_phrase:{phrase}"));
        }
    }
    result.quality_score = result
        .quality_score
        .clamp(rules.min_score.clamp(0, 100), rules.max_score.clamp(0, 100));
    flags
}

/// Build the summary for a call from its persisted transcript events and
/// upsert it into `campaign_call_summary`. Returns `None` if the call is not
/// found in the tenant.
pub async fn generate_and_store(
    state: &CampaignState,
    tenant_id: i64,
    call_id: &str,
) -> ApiResult<Option<CampaignCallSummary>> {
    let Some(campaign_id) = repo::call_campaign_id(&state.pool, tenant_id, call_id).await? else {
        return Ok(None);
    };
    let events = repo::list_call_events_for_call(&state.pool, tenant_id, call_id).await?;
    let mut lines = extract_transcript(&events);
    apply_redaction(&mut lines, state.config.redact_pii);
    let transcript_text = lines
        .iter()
        .map(|line| format!("[{}] {}", side_label(&line.side), line.text))
        .collect::<Vec<_>>()
        .join("\n");
    let transcript_json = serde_json::to_string(&lines).unwrap_or_else(|_| "[]".to_string());
    let mut result = summarize_transcript(&lines);
    if state
        .config
        .summary_llm_url
        .as_deref()
        .is_some_and(|url| !url.trim().is_empty())
    {
        match llm_summarize(state, &transcript_text).await {
            Some(llm) => result = llm,
            None => warn!(%call_id, "summary LLM unavailable; using heuristic fallback"),
        }
    }
    let qa_rules = repo::get_campaign(&state.pool, tenant_id, &campaign_id)
        .await?
        .map(|campaign| QaRules::from_json(&campaign.qa_rules_json))
        .unwrap_or_default();
    let qa_flags = apply_qa_rules(&mut result, &lines, &qa_rules);
    let qa_flags_json = serde_json::to_string(&qa_flags).unwrap_or_else(|_| "[]".to_string());
    let now = now_ms();
    let record = CampaignCallSummary {
        tenant_id,
        campaign_call_id: call_id.to_string(),
        campaign_id,
        transcript_json,
        transcript_text,
        summary: result.summary,
        intent: result.intent,
        quality_score: result.quality_score,
        engine: result.engine.to_string(),
        qa_flags_json,
        created_at: now,
        updated_at: now,
    };
    repo::upsert_call_summary(&state.pool, &record).await?;
    repo::get_call_summary(&state.pool, tenant_id, call_id).await
}

/// Regenerate a summary only if one is missing (used after call completion).
pub async fn ensure_generated(
    state: &CampaignState,
    tenant_id: i64,
    call_id: &str,
) -> ApiResult<Option<CampaignCallSummary>> {
    if let Some(existing) = repo::get_call_summary(&state.pool, tenant_id, call_id).await? {
        return Ok(Some(existing));
    }
    generate_and_store(state, tenant_id, call_id).await
}

pub fn validate_summary_request() -> ApiResult<()> {
    Ok(())
}

pub fn summary_not_found() -> ApiError {
    ApiError::NotFound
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

    #[test]
    fn extracts_realtime_and_transcript_final_events() {
        let events = vec![
            (
                "realtime_event".to_string(),
                json!({"kind":"transcript_final","data":{"text":"您好，请问需要什么"}}).to_string(),
            ),
            (
                "transcript_final".to_string(),
                json!({"side":"caller","text":"我想了解一下价格"}).to_string(),
            ),
            (
                "realtime_event".to_string(),
                json!({"kind":"transcript_delta","data":{"text":"part"}}).to_string(),
            ),
            (
                "transcript_segment".to_string(),
                json!({"side":"caller","text":"partial","partial":true}).to_string(),
            ),
        ];
        let lines = extract_transcript(&events);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].text, "我想了解一下价格");
    }

    #[test]
    fn heuristic_summary_tags_intent_and_scores() {
        let lines = vec![
            TranscriptLine {
                side: "callee".into(),
                text: "您好，这里是示例科技。".into(),
            },
            TranscriptLine {
                side: "caller".into(),
                text: "我想问一下价格是多少？".into(),
            },
        ];
        let result = summarize_transcript(&lines);
        assert_eq!(result.intent, "pricing");
        assert!(result.quality_score >= 60);
        assert!(result.summary.contains("价格"));
        assert!(result.engine == "heuristic");
    }

    #[test]
    fn empty_transcript_is_unknown_score_zero() {
        let result = summarize_transcript(&[]);
        assert_eq!(result.intent, "unknown");
        assert_eq!(result.quality_score, 0);
    }

    #[test]
    fn qa_rules_adjust_score_and_emit_flags() {
        let lines = vec![
            TranscriptLine {
                side: "agent".into(),
                text: "您好，这里是示例科技。".into(),
            },
            TranscriptLine {
                side: "caller".into(),
                text: "保证收益，绝对稳赚。".into(),
            },
        ];
        let mut result = summarize_transcript(&lines);
        let baseline = result.quality_score;
        let rules = QaRules {
            required_phrases: vec!["示例科技".into(), "成交".into()],
            forbidden_phrases: vec!["保证收益".into()],
            forbidden_penalty: 20,
            missing_required_penalty: 15,
            min_score: 10,
            max_score: 95,
        };
        let flags = apply_qa_rules(&mut result, &lines, &rules);
        assert!(flags.contains(&"missing_required_phrase:成交".to_string()));
        assert!(flags.contains(&"forbidden_phrase:保证收益".to_string()));
        assert!(!flags.iter().any(|flag| flag.contains("示例科技")));
        assert_eq!(result.quality_score, (baseline - 15 - 20).clamp(10, 95));

        // Default rules leave the score untouched.
        let mut untouched = summarize_transcript(&lines);
        let before = untouched.quality_score;
        assert!(apply_qa_rules(&mut untouched, &lines, &QaRules::default()).is_empty());
        assert_eq!(untouched.quality_score, before);
    }

    #[test]
    fn qa_rules_validate_bounds_and_phrases() {
        let ok = QaRules {
            required_phrases: vec![" 你好 ".into(), "".into()],
            ..Default::default()
        };
        assert!(ok.normalize_and_validate().is_err());
        let normalized = QaRules {
            required_phrases: vec![" 你好 ".into(), "你好".into()],
            forbidden_phrases: vec!["违规".into()],
            ..Default::default()
        }
        .normalize_and_validate()
        .must();
        assert_eq!(normalized.required_phrases, vec!["你好".to_string()]);
        assert!(
            QaRules {
                min_score: 80,
                max_score: 20,
                ..Default::default()
            }
            .normalize_and_validate()
            .is_err()
        );
        assert!(
            QaRules {
                forbidden_penalty: 101,
                ..Default::default()
            }
            .normalize_and_validate()
            .is_err()
        );
    }

    #[test]
    fn redacts_phone_email_and_long_identifiers() {
        let text = "请联系 13800138000 或 alice@example.com，身份证 110101199001011234，日期 2026-12-16";
        let redacted = redact_pii(text);
        assert!(!redacted.contains("13800138000"), "{redacted}");
        assert!(!redacted.contains("alice@example.com"), "{redacted}");
        assert!(!redacted.contains("110101199001011234"), "{redacted}");
        assert!(redacted.contains("[phone]"), "{redacted}");
        assert!(redacted.contains("[email]"), "{redacted}");
        assert!(redacted.contains("2026-12-16"), "{redacted}");
    }
}
