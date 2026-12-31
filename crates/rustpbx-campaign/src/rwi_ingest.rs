//! Optional RWI WebSocket event ingest (plan Step 6).
//!
//! Outbound SSE only carries call-progress events; AI/realtime events arrive
//! on RWI. When `rwi_event_ingest` is enabled this module keeps one WS client
//! connected to RustPBX, subscribes every campaign call as it is originated,
//! and mirrors received events into `campaign_call_event`.
//!
//! Connection failures are logged and retried; they never abort dialing.

use crate::{repository, state::CampaignState};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};
use tokio::sync::mpsc;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest, http::HeaderValue},
};
use tracing::{info, warn};
use uuid::Uuid;

const RWI_PROTOCOL: &str = "rwi-v1";
const RECONNECT_DELAY: Duration = Duration::from_secs(5);

/// Build the WS URL with the configured token as a query parameter.
fn build_ws_url(base: &str, token: &str) -> String {
    let separator = if base.contains('?') { '&' } else { '?' };
    format!("{base}{separator}token={}", url_encode(token))
}

fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Command that subscribes the session to the given wire call ids.
fn subscribe_command(call_ids: &[String]) -> Value {
    json!({
        "action_id": format!("campaign-ingest-{}", Uuid::new_v4()),
        "action": "session.subscribe",
        "params": {
            "contexts": call_ids,
            "events": []
        }
    })
}

/// Extract `(event_type, wire_call_id, full_payload)` from one RWI text frame.
/// Command responses and frames without a call id are ignored.
fn parse_rwi_event(text: &str) -> Option<(String, String, Value)> {
    let value: Value = serde_json::from_str(text).ok()?;
    let event_type = value.get("event_type")?.as_str()?.to_string();
    if matches!(
        event_type.as_str(),
        "command_success" | "command_failed" | "command_result" | "error"
    ) {
        return None;
    }
    let call_id = value
        .get("call_id")
        .and_then(Value::as_str)
        .or_else(|| value.get("session_id").and_then(Value::as_str))
        .or_else(|| {
            value
                .get("root")
                .and_then(|root| root.get("call_id"))
                .and_then(Value::as_str)
        })?
        .to_string();
    Some((event_type, call_id, value))
}

/// Run until the process exits. Reconnects with a fixed delay after any
/// disconnect; a new subscription is replayed after reconnect.
pub async fn run(state: CampaignState, mut subscriptions_rx: mpsc::UnboundedReceiver<String>) {
    let mut subscriptions: HashSet<String> = HashSet::new();
    loop {
        if let Err(error) =
            connect_and_serve(&state, &mut subscriptions_rx, &mut subscriptions).await
        {
            warn!(%error, "campaign RWI ingest disconnected; retrying");
        }
        tokio::time::sleep(RECONNECT_DELAY).await;
    }
}

async fn connect_and_serve(
    state: &CampaignState,
    subscriptions_rx: &mut mpsc::UnboundedReceiver<String>,
    subscriptions: &mut HashSet<String>,
) -> anyhow::Result<()> {
    let url = build_ws_url(&state.config.rwi_ws_url, &state.config.rwi_token);
    let mut request = url.into_client_request()?;
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_static(RWI_PROTOCOL),
    );

    let (socket, _) = connect_async(request).await?;
    info!(url = %state.config.rwi_ws_url, "campaign RWI ingest connected");
    let (mut write, mut read) = socket.split();

    // Replay every call learned before this connection (including reconnects).
    if !subscriptions.is_empty() {
        let call_ids: Vec<String> = subscriptions.iter().cloned().collect();
        let command = subscribe_command(&call_ids).to_string();
        write.send(Message::Text(command.into())).await?;
    }

    loop {
        tokio::select! {
            Some(wire_call_id) = subscriptions_rx.recv() => {
                if !subscriptions.insert(wire_call_id.clone()) {
                    continue;
                }
                let command = subscribe_command(std::slice::from_ref(&wire_call_id)).to_string();
                write.send(Message::Text(command.into())).await?;
            }
            message = read.next() => {
                match message {
                    Some(Ok(Message::Text(text))) => {
                        persist_event(state, &text).await;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(error)) => return Err(anyhow::anyhow!(error.to_string())),
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

async fn persist_event(state: &CampaignState, text: &str) {
    let Some((event_type, wire_call_id, mut payload)) = parse_rwi_event(text) else {
        return;
    };
    let lookup = match repository::find_call_by_wire_id(&state.pool, &wire_call_id).await {
        Ok(Some(found)) => found,
        Ok(None) => return,
        Err(error) => {
            warn!(%error, %wire_call_id, "failed to resolve RWI event call");
            return;
        }
    };
    let (tenant_id, call_id) = lookup;
    let seq = match repository::next_event_seq(&state.pool, tenant_id, &call_id).await {
        Ok(seq) => seq,
        Err(error) => {
            warn!(%error, %wire_call_id, "failed to allocate RWI event sequence");
            return;
        }
    };

    let object = payload.as_object_mut();
    if let Some(object) = object {
        object.insert("source".to_string(), json!("rwi"));
        object.insert("wire_call_id".to_string(), json!(wire_call_id));
    } else {
        payload = json!({ "source": "rwi", "wire_call_id": wire_call_id, "data": payload });
    }

    if let Err(error) = repository::insert_event(
        &state.pool,
        tenant_id,
        &call_id,
        seq,
        &event_type,
        &payload.to_string(),
    )
    .await
    {
        warn!(%error, %wire_call_id, %event_type, "failed to persist RWI event");
    }

    if let Some((url, duration_secs, file_size)) = recording_reference(&event_type, &payload)
        && let Ok(Some(campaign_id)) =
            repository::call_campaign_id(&state.pool, tenant_id, &call_id).await
        && let Err(error) = repository::insert_campaign_recording(
            &state.pool,
            tenant_id,
            &campaign_id,
            &call_id,
            &url,
            duration_secs,
            file_size,
        )
        .await
    {
        warn!(%error, %wire_call_id, %event_type, "failed to record campaign recording reference");
    }

    if let Some(result) = crate::amd::explicit_amd_result(&event_type, &payload)
        && let Err(error) = crate::amd::apply_amd_result(state, tenant_id, &call_id, &result).await
    {
        warn!(%error, %wire_call_id, "failed to apply AMD result from RWI event");
    }
    let realtime_kind = if event_type == "realtime_event" {
        payload
            .get("kind")
            .and_then(Value::as_str)
            .map(str::to_string)
    } else {
        None
    };
    if realtime_kind.as_deref() == Some("transcript_final") {
        let text = payload
            .get("data")
            .and_then(|data| data.get("text"))
            .and_then(Value::as_str)
            .or_else(|| payload.get("text").and_then(Value::as_str));
        if let Some(text) = text
            && crate::amd::is_voicemail_text(text)
            && let Err(error) =
                crate::amd::apply_amd_result(state, tenant_id, &call_id, "machine").await
        {
            warn!(%error, %wire_call_id, "failed to apply transcript-based AMD result");
        }
    }
    if event_type == "call_hangup" || realtime_kind.as_deref() == Some("disconnected") {
        let summary_state = state.clone();
        let summary_call_id = call_id.clone();
        tokio::spawn(async move {
            if let Err(error) =
                crate::summary::generate_and_store(&summary_state, tenant_id, &summary_call_id)
                    .await
            {
                warn!(%error, %summary_call_id, "failed to generate call summary from RWI");
            }
        });
    }
}

/// Extract a recording reference from RWI `record_end` / `record_stopped`
/// payloads: `(url, duration_secs, file_size)`.
fn recording_reference(
    event_type: &str,
    payload: &Value,
) -> Option<(String, Option<i64>, Option<i64>)> {
    if !matches!(event_type, "record_end" | "record_stopped") {
        return None;
    }
    let text_field = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    let url = if event_type == "record_stopped" {
        text_field("download_url")
            .or_else(|| text_field("filename"))
            .or_else(|| text_field("url"))
    } else {
        text_field("url")
            .or_else(|| text_field("download_url"))
            .or_else(|| text_field("filename"))
    }?;
    let duration_secs = payload
        .get("duration_secs")
        .and_then(Value::as_i64)
        .filter(|value| *value >= 0);
    let file_size = payload
        .get("file_size")
        .and_then(Value::as_i64)
        .filter(|value| *value >= 0);
    Some((url.to_string(), duration_secs, file_size))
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
    fn ws_url_appends_token_once() {
        assert_eq!(
            build_ws_url("ws://127.0.0.1:18080/rwi/v1", "tok en"),
            "ws://127.0.0.1:18080/rwi/v1?token=tok%20en"
        );
        assert_eq!(
            build_ws_url("ws://127.0.0.1/rwi/v1?x=1", "abc"),
            "ws://127.0.0.1/rwi/v1?x=1&token=abc"
        );
    }

    #[test]
    fn subscribe_command_uses_rwi_action() {
        let command = subscribe_command(&["campaign-call-1".to_string()]);
        assert_eq!(command["action"], "session.subscribe");
        assert_eq!(command["params"]["contexts"][0], "campaign-call-1");
        assert!(
            command["action_id"]
                .as_str()
                .must()
                .starts_with("campaign-ingest-")
        );
    }

    #[test]
    fn parses_flat_rwi_event() {
        let (event_type, call_id, payload) = parse_rwi_event(
            r#"{"event_type":"call_answered","call_id":"campaign-call-1","direction":"inbound"}"#,
        )
        .must();
        assert_eq!(event_type, "call_answered");
        assert_eq!(call_id, "campaign-call-1");
        assert_eq!(payload["direction"], "inbound");
    }

    #[test]
    fn ignores_command_responses() {
        assert!(parse_rwi_event(r#"{"event_type":"command_success","action_id":"x"}"#).is_none());
        assert!(parse_rwi_event(r#"{"event_type":"call_hangup"}"#).is_none());
    }

    #[test]
    fn extracts_recording_references_from_rwi_events() {
        let (url, duration, size) = recording_reference(
            "record_end",
            &json!({"url": "https://cdn.example/r1.wav", "duration_secs": 42, "file_size": 2048}),
        )
        .must();
        assert_eq!(url, "https://cdn.example/r1.wav");
        assert_eq!(duration, Some(42));
        assert_eq!(size, Some(2048));

        let (url, _, _) = recording_reference(
            "record_stopped",
            &json!({"filename": "local.wav", "download_url": "https://cdn.example/r2.wav"}),
        )
        .must();
        assert_eq!(url, "https://cdn.example/r2.wav");

        assert!(recording_reference("call_answered", &json!({"url": "x"})).is_none());
        assert!(recording_reference("record_end", &json!({"url": "  "})).is_none());
    }
}
