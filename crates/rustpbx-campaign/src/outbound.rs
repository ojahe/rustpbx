use crate::error::{ApiError, ApiResult};
use futures::StreamExt;
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
}

/// Call the existing `/ami/v1/outbound/dial` endpoint and hand each SSE event
/// to `on_event` as soon as it arrives. The stream is a pure RWI event
/// passthrough; no event translation is performed here.
///
/// Streaming (instead of collecting first) means events are persisted while
/// the call is still in progress, so a long call is observable in real time
/// and a cancelled/aborted dial keeps the events it already produced.
pub async fn dial<F, Fut>(
    client: &reqwest::Client,
    url: &str,
    payload: &Value,
    mut on_event: F,
) -> ApiResult<()>
where
    F: FnMut(SseEvent) -> Fut,
    Fut: std::future::Future<Output = ApiResult<()>>,
{
    let response = client
        .post(url)
        .json(payload)
        .send()
        .await
        .map_err(|e| ApiError::Internal(format!("outbound dial request failed: {e}")))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(ApiError::Internal(format!(
            "outbound dial returned HTTP {status}: {body}"
        )));
    }

    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    let mut event_name = String::new();
    let mut data_lines: Vec<String> = Vec::new();

    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|e| ApiError::Internal(format!("outbound SSE read failed: {e}")))?;
        buffer.push_str(&String::from_utf8_lossy(&chunk));

        while let Some(pos) = buffer.find('\n') {
            let raw_line: String = buffer.drain(..=pos).collect();
            let line = raw_line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if let Some(event) = take_event(&mut event_name, &mut data_lines) {
                    on_event(event).await?;
                }
                continue;
            }
            if let Some(value) = line.strip_prefix("event:") {
                event_name = value.trim().to_string();
            } else if let Some(value) = line.strip_prefix("data:") {
                data_lines.push(value.strip_prefix(' ').unwrap_or(value).to_string());
            }
        }
    }
    if let Some(event) = take_event(&mut event_name, &mut data_lines) {
        on_event(event).await?;
    }
    Ok(())
}

fn take_event(event_name: &mut String, data_lines: &mut Vec<String>) -> Option<SseEvent> {
    if event_name.is_empty() && data_lines.is_empty() {
        return None;
    }
    Some(SseEvent {
        event: std::mem::take(event_name),
        data: std::mem::take(data_lines).join("\n"),
    })
}
