//! Per-call RTP quality telemetry backed by the `rustpbx-telemetry` crate.
//!
//! [`CallQualityHook`] is registered on the core `CallRecordManager` pipeline
//! (after the CDR has been saved). It maps the call record's `media_quality`
//! JSON onto a bounded [`CallQualityStore`], and [`render_prometheus`] is
//! appended to the `/metrics` scrape output by the observability addon.

use crate::callrecord::{CallRecord, CallRecordHook};
use parking_lot::Mutex;
use rustpbx_telemetry::{CallQualitySample, CallQualityStore, MetricLabels, RtpQuality};
use serde_json::Value;
use std::sync::OnceLock;

/// Upper bound of per-call quality series kept for Prometheus scrapes.
/// Oldest entries are evicted so a long-running node keeps a stable footprint.
pub const CALL_QUALITY_CAPACITY: usize = 2048;

fn quality_store() -> &'static Mutex<CallQualityStore> {
    static STORE: OnceLock<Mutex<CallQualityStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(CallQualityStore::new(CALL_QUALITY_CAPACITY)))
}

pub fn record_call_quality(labels: MetricLabels, quality: RtpQuality) {
    quality_store().lock().record(labels, quality);
}

/// Prometheus text for every retained per-call quality sample (empty when no
/// call with media quality has completed yet).
pub fn render_prometheus() -> String {
    quality_store().lock().render_prometheus()
}

pub fn call_quality_snapshot() -> Vec<CallQualitySample> {
    quality_store().lock().samples().cloned().collect()
}

/// Build an OTLP/HTTP JSON metrics payload for the retained per-call quality
/// samples, or `None` when no call with media quality has been recorded yet.
pub fn otlp_metrics_json(start_unix_nanos: u128, now_unix_nanos: u128) -> Option<String> {
    let samples = call_quality_snapshot();
    if samples.is_empty() {
        return None;
    }
    Some(rustpbx_telemetry::render_otlp_metrics_json(
        &samples,
        start_unix_nanos,
        now_unix_nanos,
        "rustpbx",
    ))
}

#[cfg(test)]
fn reset_call_quality() {
    *quality_store().lock() = CallQualityStore::new(CALL_QUALITY_CAPACITY);
}

fn json_number(leg: &Value, camel: &str, snake: &str) -> Option<f64> {
    leg.get(camel)
        .or_else(|| leg.get(snake))
        .and_then(Value::as_f64)
}

/// Extract the trunk-facing leg's RTP quality from a CDR `media_quality`
/// array (`[{"side":"A","ingressPackets":..,"egressPackets":..,...}]`).
///
/// The trunk-facing leg is A (caller) for inbound calls and B (callee) for
/// outbound calls, matching [`crate::callrecord::extract_trunk_media_quality`].
/// Both the current camelCase field names (`egressPackets`, `jitterUs`,
/// `lossPct`) and the historical snake_case names are accepted.
pub fn parse_trunk_rtp_quality(
    media_quality: Option<&Value>,
    direction: &str,
) -> Option<RtpQuality> {
    let legs = media_quality?.as_array()?;
    let preferred = if direction.eq_ignore_ascii_case("outbound") {
        "B"
    } else {
        "A"
    };
    let pick = |want: &str| {
        legs.iter()
            .find(|leg| leg.get("side").and_then(Value::as_str) == Some(want))
    };
    let leg = pick(preferred).or_else(|| pick(if preferred == "B" { "A" } else { "B" }))?;

    let sent = json_number(leg, "egressPackets", "egress_packets").unwrap_or(0.0);
    let received = json_number(leg, "ingressPackets", "ingress_packets").unwrap_or(0.0);
    let jitter_ms = json_number(leg, "jitterUs", "jitter_us")
        .map(|us| us / 1000.0)
        .unwrap_or(0.0);
    let loss_percent = json_number(leg, "lossPct", "loss_pct").unwrap_or(0.0);
    Some(RtpQuality {
        packets_sent: sent.max(0.0) as u64,
        packets_received: received.max(0.0) as u64,
        jitter_ms: jitter_ms.max(0.0),
        loss_percent: loss_percent.clamp(0.0, 100.0),
    })
}

/// Core call-record hook: publishes per-call RTP quality metrics.
pub struct CallQualityHook;

#[async_trait::async_trait]
impl CallRecordHook for CallQualityHook {
    async fn on_record_completed(&self, records: &mut [CallRecord]) -> anyhow::Result<()> {
        for record in records.iter() {
            let metadata = record.details.metadata.as_ref();
            let Some(quality) = parse_trunk_rtp_quality(
                metadata.and_then(|m| m.get("media_quality")),
                &record.details.direction,
            ) else {
                continue;
            };
            let tenant_id = metadata
                .and_then(|m| m.get("tenant_id"))
                .and_then(Value::as_i64)
                .filter(|id| *id > 0)
                .unwrap_or(rustpbx_tenant::PLATFORM_TENANT_ID);
            let trunk = metadata
                .and_then(|m| m.get("outbound_trunk_name"))
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .or_else(|| record.details.sip_gateway.clone())
                .or_else(|| {
                    record
                        .details
                        .outbound_sip_trunk_id
                        .map(|id| format!("trunk:{id}"))
                })
                .or_else(|| {
                    record
                        .details
                        .sip_trunk_id
                        .map(|id| format!("trunk:{id}"))
                })
                .unwrap_or_else(|| "default".to_string());
            record_call_quality(
                MetricLabels::new(record.call_id.clone(), tenant_id, trunk),
                quality,
            );
        }
        Ok(())
    }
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
    use crate::callrecord::{CallDetails, CallRecord};
    use chrono::Utc;
    use serde_json::json;
    use std::collections::HashMap;

    #[test]
    fn parses_camel_case_trunk_leg_by_direction() {
        let quality = json!([
            {
                "side": "A",
                "ingressPackets": 500,
                "egressPackets": 510,
                "jitterUs": 1200,
                "lossPct": 0.5
            },
            {
                "side": "B",
                "ingressPackets": 480,
                "egressPackets": 490,
                "jitterUs": 25000,
                "lossPct": 2.5
            }
        ]);
        let inbound = parse_trunk_rtp_quality(Some(&quality), "inbound").must();
        assert_eq!(inbound.packets_received, 500);
        assert_eq!(inbound.packets_sent, 510);
        assert!((inbound.jitter_ms - 1.2).abs() < 1e-9);
        assert!((inbound.loss_percent - 0.5).abs() < 1e-9);

        let outbound = parse_trunk_rtp_quality(Some(&quality), "outbound").must();
        assert_eq!(outbound.packets_received, 480);
        assert_eq!(outbound.packets_sent, 490);
        assert!((outbound.jitter_ms - 25.0).abs() < 1e-9);
        assert!((outbound.loss_percent - 2.5).abs() < 1e-9);
    }

    #[test]
    fn parses_snake_case_and_falls_back_to_other_leg() {
        let quality = json!([{
            "side": "A",
            "ingress_packets": 100,
            "egress_packets": 120,
            "jitter_us": 4000.0,
            "loss_pct": 1.25
        }]);
        let outbound = parse_trunk_rtp_quality(Some(&quality), "outbound").must();
        assert_eq!(outbound.packets_received, 100);
        assert_eq!(outbound.packets_sent, 120);
        assert!((outbound.jitter_ms - 4.0).abs() < 1e-9);
        assert!((outbound.loss_percent - 1.25).abs() < 1e-9);
        assert!(parse_trunk_rtp_quality(None, "inbound").is_none());
        assert!(parse_trunk_rtp_quality(Some(&json!([])), "inbound").is_none());
    }

    fn record_with_quality(call_id: &str, direction: &str) -> CallRecord {
        let now = Utc::now();
        let metadata = HashMap::from([
            (
                "media_quality".to_string(),
                json!([{
                    "side": if direction == "outbound" { "B" } else { "A" },
                    "ingressPackets": 980,
                    "egressPackets": 1000,
                    "jitterUs": 10000,
                    "lossPct": 1.0
                }]),
            ),
            ("tenant_id".to_string(), json!(9)),
            ("outbound_trunk_name".to_string(), json!("carrier-a")),
        ]);
        CallRecord {
            call_id: call_id.to_string(),
            start_time: now - chrono::Duration::seconds(60),
            end_time: now,
            answer_time: Some(now - chrono::Duration::seconds(30)),
            caller: "sip:1001@example.com".to_string(),
            callee: "sip:1002@example.com".to_string(),
            status_code: 200,
            details: CallDetails {
                direction: direction.to_string(),
                metadata: Some(metadata),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn hook_records_quality_and_prometheus_output() {
        reset_call_quality();
        let mut records = vec![record_with_quality("telemetry-hook-call-1", "outbound")];
        CallQualityHook
            .on_record_completed(&mut records)
            .await
            .must();

        let snapshot = call_quality_snapshot();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].labels.call_id, "telemetry-hook-call-1");
        assert_eq!(snapshot[0].labels.tenant_id, 9);
        assert_eq!(snapshot[0].labels.trunk, "carrier-a");
        assert_eq!(snapshot[0].quality.packets_received, 980);
        assert_eq!(snapshot[0].quality.packets_sent, 1000);
        assert!((snapshot[0].quality.jitter_ms - 10.0).abs() < 1e-9);
        assert!((snapshot[0].quality.loss_percent - 1.0).abs() < 1e-9);

        let text = render_prometheus();
        assert!(text.contains(
            "rustpbx_call_rtp_packets_sent{call_id=\"telemetry-hook-call-1\",tenant_id=\"9\",trunk=\"carrier-a\"} 1000"
        ));
        assert!(text.contains("rustpbx_call_mos{call_id=\"telemetry-hook-call-1\""));
        // 4.5 - 0.15*1.0 - 0.01*10 = 4.25
        assert!(text.contains("} 4.25"));
    }

    #[tokio::test]
    async fn hook_skips_records_without_media_quality_and_defaults_platform_tenant() {
        reset_call_quality();
        let mut no_quality = vec![record_with_quality("telemetry-hook-call-2", "inbound")];
        no_quality[0].details.metadata = None;
        CallQualityHook
            .on_record_completed(&mut no_quality)
            .await
            .must();
        assert!(call_quality_snapshot().is_empty());

        let mut records = vec![record_with_quality("telemetry-hook-call-3", "inbound")];
        let metadata = records[0].details.metadata.as_mut().must();
        metadata.remove("tenant_id");
        metadata.remove("outbound_trunk_name");
        records[0].details.sip_gateway = Some("edge-gw".to_string());
        CallQualityHook
            .on_record_completed(&mut records)
            .await
            .must();
        let snapshot = call_quality_snapshot();
        assert_eq!(snapshot[0].labels.tenant_id, rustpbx_tenant::PLATFORM_TENANT_ID);
        assert_eq!(snapshot[0].labels.trunk, "edge-gw");
    }

    #[tokio::test]
    async fn otlp_metrics_json_exports_recorded_samples() {
        reset_call_quality();
        let mut records = vec![record_with_quality("otlp-call-1", "outbound")];
        CallQualityHook
            .on_record_completed(&mut records)
            .await
            .must();
        let body = otlp_metrics_json(1_000, 2_000).must();
        let parsed: serde_json::Value = serde_json::from_str(&body).must();
        assert_eq!(
            parsed["resourceMetrics"][0]["resource"]["attributes"][0]["value"]["stringValue"],
            "rustpbx"
        );
        let metrics = parsed["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
            .as_array()
            .must();
        assert_eq!(metrics.len(), 5);
        let point = &metrics[0]["gauge"]["dataPoints"][0];
        assert_eq!(point["attributes"][0]["value"]["stringValue"], "otlp-call-1");
        assert_eq!(point["attributes"][1]["value"]["intValue"], "9");
        assert_eq!(point["attributes"][2]["value"]["stringValue"], "carrier-a");
        assert_eq!(point["asInt"], "1000");
        assert_eq!(point["timeUnixNano"], "2000");
        assert_eq!(metrics[0]["name"], "rustpbx_call_rtp_packets_sent");

        reset_call_quality();
        assert!(otlp_metrics_json(1_000, 2_000).is_none());
    }
}
