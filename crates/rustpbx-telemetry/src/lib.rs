#![forbid(unsafe_code)]
//! Dependency-free telemetry metrics core.
//!
//! Two complementary pieces live here:
//!
//! * [`Metrics`] — a small Prometheus-text renderer for counters, gauges and
//!   per-call RTP observations. OTLP exporters can consume
//!   [`Metrics::render_prometheus`] or map the same keys into OpenTelemetry
//!   instruments.
//! * [`CallQualityStore`] — a bounded per-call RTP quality store keyed by
//!   `call_id` / `tenant_id` / `trunk`. The RustPBX main crate feeds it from
//!   the call-record pipeline and appends [`CallQualityStore::render_prometheus`]
//!   to the `/metrics` scrape output, so long-running processes do not grow an
//!   unbounded per-call map.

use std::collections::{BTreeMap, VecDeque};

pub const CALL_RTP_PACKETS_SENT: &str = "rustpbx_call_rtp_packets_sent";
pub const CALL_RTP_PACKETS_RECEIVED: &str = "rustpbx_call_rtp_packets_received";
pub const CALL_RTP_JITTER_MS: &str = "rustpbx_call_rtp_jitter_ms";
pub const CALL_RTP_LOSS_PERCENT: &str = "rustpbx_call_rtp_loss_percent";
pub const CALL_MOS: &str = "rustpbx_call_mos";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MetricLabels {
    pub call_id: String,
    pub tenant_id: i64,
    pub trunk: String,
}

impl MetricLabels {
    pub fn new(call_id: impl Into<String>, tenant_id: i64, trunk: impl Into<String>) -> Self {
        Self {
            call_id: call_id.into(),
            tenant_id,
            trunk: trunk.into(),
        }
    }

    fn render(&self) -> String {
        format!(
            "call_id=\"{}\",tenant_id=\"{}\",trunk=\"{}\"",
            escape(&self.call_id),
            self.tenant_id,
            escape(&self.trunk)
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RtpQuality {
    pub packets_sent: u64,
    pub packets_received: u64,
    pub jitter_ms: f64,
    pub loss_percent: f64,
}

impl RtpQuality {
    /// Simplified MOS estimate in `[1.0, 4.5]` from RTP loss and jitter.
    ///
    /// This is an operational quality score, not a full ITU-T G.107 E-model
    /// (which also needs one-way delay and codec factors): it starts from the
    /// 4.5 practical ceiling and penalizes packet loss (0.15 MOS per percent)
    /// and jitter (0.01 MOS per millisecond), clamping to the 1.0 floor.
    pub fn estimated_mos(&self) -> f64 {
        let loss = self.loss_percent.clamp(0.0, 100.0);
        let jitter = self.jitter_ms.max(0.0);
        (4.5 - 0.15 * loss - 0.01 * jitter).clamp(1.0, 4.5)
    }
}

#[derive(Debug, Default)]
pub struct Metrics {
    counters: BTreeMap<(String, MetricLabels), u64>,
    gauges: BTreeMap<(String, MetricLabels), f64>,
    rtp: BTreeMap<(String, i64, String), (MetricLabels, RtpQuality)>,
}

impl Metrics {
    pub fn inc_counter(&mut self, name: &str, labels: MetricLabels, delta: u64) {
        let entry = self
            .counters
            .entry((name.to_string(), labels))
            .or_insert(0);
        *entry = entry.saturating_add(delta);
    }

    pub fn set_gauge(&mut self, name: &str, labels: MetricLabels, value: f64) {
        self.gauges.insert((name.to_string(), labels), value);
    }

    pub fn observe_rtp(&mut self, labels: MetricLabels, quality: RtpQuality) {
        let key = (
            labels.call_id.clone(),
            labels.tenant_id,
            labels.trunk.clone(),
        );
        self.rtp.insert(key, (labels, quality));
    }

    pub fn render_prometheus(&self) -> String {
        let mut out = String::new();
        for ((name, labels), value) in &self.counters {
            out.push_str(&format!("{}{{{}}} {}\n", name, labels.render(), value));
        }
        for ((name, labels), value) in &self.gauges {
            out.push_str(&format!("{}{{{}}} {}\n", name, labels.render(), value));
        }
        for ((_, _, _), (labels, quality)) in &self.rtp {
            out.push_str(&render_rtp_series("", labels, quality));
        }
        out
    }
}

/// Bounded per-call RTP quality store. Existing entries are replaced when the
/// same `(call_id, tenant_id, trunk)` is recorded again; once at capacity the
/// oldest entry is evicted (FIFO) so a long-running node keeps a stable memory
/// footprint.
#[derive(Debug)]
pub struct CallQualityStore {
    capacity: usize,
    samples: VecDeque<CallQualitySample>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CallQualitySample {
    pub labels: MetricLabels,
    pub quality: RtpQuality,
}

impl Default for CallQualityStore {
    fn default() -> Self {
        Self::new(2048)
    }
}

impl CallQualityStore {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            samples: VecDeque::new(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn record(&mut self, labels: MetricLabels, quality: RtpQuality) {
        if let Some(existing) = self.samples.iter_mut().find(|sample| {
            sample.labels.call_id == labels.call_id
                && sample.labels.tenant_id == labels.tenant_id
                && sample.labels.trunk == labels.trunk
        }) {
            existing.quality = quality;
            return;
        }
        while self.samples.len() >= self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(CallQualitySample { labels, quality });
    }

    pub fn samples(&self) -> impl Iterator<Item = &CallQualitySample> {
        self.samples.iter()
    }

    pub fn get(&self, labels: &MetricLabels) -> Option<&RtpQuality> {
        self.samples
            .iter()
            .find(|sample| {
                sample.labels.call_id == labels.call_id
                    && sample.labels.tenant_id == labels.tenant_id
                    && sample.labels.trunk == labels.trunk
            })
            .map(|sample| &sample.quality)
    }

    pub fn render_prometheus(&self) -> String {
        let mut out = String::new();
        for sample in &self.samples {
            out.push_str(&render_rtp_series("rustpbx_call_", &sample.labels, &sample.quality));
        }
        out
    }
}

fn render_rtp_series(prefix: &str, labels: &MetricLabels, quality: &RtpQuality) -> String {
    let base = labels.render();
    let mut out = String::new();
    out.push_str(&format!(
        "{prefix}rtp_packets_sent{{{base}}} {}\n",
        quality.packets_sent
    ));
    out.push_str(&format!(
        "{prefix}rtp_packets_received{{{base}}} {}\n",
        quality.packets_received
    ));
    out.push_str(&format!(
        "{prefix}rtp_jitter_ms{{{base}}} {}\n",
        quality.jitter_ms
    ));
    out.push_str(&format!(
        "{prefix}rtp_loss_percent{{{base}}} {}\n",
        quality.loss_percent
    ));
    out.push_str(&format!(
        "{prefix}mos{{{base}}} {}\n",
        quality.estimated_mos()
    ));
    out
}

/// OTLP scope name emitted in exported metrics payloads.
pub const OTLP_SCOPE_NAME: &str = "rustpbx.telemetry";

fn escape_json(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out
}

fn sanitize_double(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

#[derive(Clone, Copy)]
enum OtlpMetricKind {
    PacketsSent,
    PacketsReceived,
    JitterMs,
    LossPercent,
    Mos,
}

impl OtlpMetricKind {
    const ALL: [Self; 5] = [
        Self::PacketsSent,
        Self::PacketsReceived,
        Self::JitterMs,
        Self::LossPercent,
        Self::Mos,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::PacketsSent => CALL_RTP_PACKETS_SENT,
            Self::PacketsReceived => CALL_RTP_PACKETS_RECEIVED,
            Self::JitterMs => CALL_RTP_JITTER_MS,
            Self::LossPercent => CALL_RTP_LOSS_PERCENT,
            Self::Mos => CALL_MOS,
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::PacketsSent => "RTP packets sent for the call",
            Self::PacketsReceived => "RTP packets received for the call",
            Self::JitterMs => "RTP jitter in milliseconds for the call",
            Self::LossPercent => "RTP packet loss percentage for the call",
            Self::Mos => "Simplified MOS estimate for the call",
        }
    }

    fn render_value(self, quality: &RtpQuality) -> String {
        match self {
            Self::PacketsSent => format!("\"asInt\":\"{}\"", quality.packets_sent),
            Self::PacketsReceived => format!("\"asInt\":\"{}\"", quality.packets_received),
            Self::JitterMs => format!("\"asDouble\":{}", sanitize_double(quality.jitter_ms)),
            Self::LossPercent => format!(
                "\"asDouble\":{}",
                sanitize_double(quality.loss_percent)
            ),
            Self::Mos => format!("\"asDouble\":{}", sanitize_double(quality.estimated_mos())),
        }
    }
}

/// Render retained call-quality samples as an OTLP/HTTP JSON
/// `ExportMetricsServiceRequest` payload (gauges with `call.id`, `tenant.id`
/// and `trunk` data-point attributes). 64-bit integer fields are encoded as
/// JSON strings as required by the OTLP JSON mapping. Dependency-free so the
/// telemetry crate stays usable from any exporter loop.
pub fn render_otlp_metrics_json(
    samples: &[CallQualitySample],
    start_unix_nanos: u128,
    now_unix_nanos: u128,
    service_name: &str,
) -> String {
    let start = start_unix_nanos.min(now_unix_nanos);
    let mut out = String::new();
    out.push_str("{\"resourceMetrics\":[{\"resource\":{\"attributes\":[");
    out.push_str("{\"key\":\"service.name\",\"value\":{\"stringValue\":\"");
    out.push_str(&escape_json(service_name));
    out.push_str("\"}},{\"key\":\"service.version\",\"value\":{\"stringValue\":\"");
    out.push_str(env!("CARGO_PKG_VERSION"));
    out.push_str("\"}}]},\"scopeMetrics\":[{\"scope\":{\"name\":\"");
    out.push_str(OTLP_SCOPE_NAME);
    out.push_str("\",\"version\":\"");
    out.push_str(env!("CARGO_PKG_VERSION"));
    out.push_str("\"},\"metrics\":[");
    for (index, kind) in OtlpMetricKind::ALL.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str("{\"name\":\"");
        out.push_str(kind.name());
        out.push_str("\",\"description\":\"");
        out.push_str(kind.description());
        out.push_str("\",\"unit\":\"1\",\"gauge\":{\"dataPoints\":[");
        for (sample_index, sample) in samples.iter().enumerate() {
            if sample_index > 0 {
                out.push(',');
            }
            out.push_str("{\"attributes\":[{\"key\":\"call.id\",\"value\":{\"stringValue\":\"");
            out.push_str(&escape_json(&sample.labels.call_id));
            out.push_str("\"}},{\"key\":\"tenant.id\",\"value\":{\"intValue\":\"");
            out.push_str(&sample.labels.tenant_id.to_string());
            out.push_str("\"}},{\"key\":\"trunk\",\"value\":{\"stringValue\":\"");
            out.push_str(&escape_json(&sample.labels.trunk));
            out.push_str("\"}}],\"startTimeUnixNano\":\"");
            out.push_str(&start.to_string());
            out.push_str("\",\"timeUnixNano\":\"");
            out.push_str(&now_unix_nanos.to_string());
            out.push_str("\",");
            out.push_str(&kind.render_value(&sample.quality));
            out.push('}');
        }
        out.push_str("]}}");
    }
    out.push_str("]}]}]}");
    out
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    trait Must<T> {
        fn must(self) -> T;
    }

    impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
        fn must(self) -> T {
            match self {
                Ok(value) => value,
                Err(error) => panic!("unexpected error: {error:?}"),
            }
        }
    }

    impl<T> Must<T> for Option<T> {
        fn must(self) -> T {
            match self {
                Some(value) => value,
                None => panic!("unexpected None"),
            }
        }
    }

    #[test]
    fn renders_counters_and_rtp_by_call_tenant_trunk() {
        let labels = MetricLabels::new("call-1", 2, "trunk-a");
        let mut metrics = Metrics::default();
        metrics.inc_counter("calls_total", labels.clone(), 1);
        metrics.inc_counter("calls_total", labels.clone(), 2);
        let other = MetricLabels::new("call-2", 3, "trunk-b");
        metrics.inc_counter("calls_total", other.clone(), 1);
        metrics.observe_rtp(
            labels,
            RtpQuality {
                packets_sent: 250,
                packets_received: 250,
                jitter_ms: 1.5,
                loss_percent: 0.0,
            },
        );
        let text = metrics.render_prometheus();
        assert!(text.contains("calls_total{call_id=\"call-1\",tenant_id=\"2\",trunk=\"trunk-a\"} 3"));
        assert!(text.contains("calls_total{call_id=\"call-2\",tenant_id=\"3\",trunk=\"trunk-b\"} 1"));
        assert!(text.contains("rtp_packets_received"));
        assert!(text.contains("250"));
    }

    #[test]
    fn call_quality_store_renders_labels_mos_and_is_bounded() {
        let mut store = CallQualityStore::new(2);
        let labels = MetricLabels::new("call-a", 7, "trunk-x");
        store.record(
            labels.clone(),
            RtpQuality {
                packets_sent: 1000,
                packets_received: 980,
                jitter_ms: 12.0,
                loss_percent: 2.0,
            },
        );
        // Same key replaces, does not grow the store.
        store.record(
            labels.clone(),
            RtpQuality {
                packets_sent: 1000,
                packets_received: 990,
                jitter_ms: 10.0,
                loss_percent: 1.0,
            },
        );
        assert_eq!(store.len(), 1);
        store.record(MetricLabels::new("call-b", 7, "trunk-y"), RtpQuality::default());
        store.record(MetricLabels::new("call-c", 8, "trunk-z"), RtpQuality::default());
        assert_eq!(store.len(), 2);
        assert!(store.get(&labels).is_none(), "oldest entry evicted");
        assert!(store
            .get(&MetricLabels::new("call-b", 7, "trunk-y"))
            .is_some());

        let mut store = CallQualityStore::new(4);
        store.record(labels, RtpQuality {
            packets_sent: 1000,
            packets_received: 990,
            jitter_ms: 10.0,
            loss_percent: 1.0,
        });
        let text = store.render_prometheus();
        assert!(text.contains(
            "rustpbx_call_rtp_packets_sent{call_id=\"call-a\",tenant_id=\"7\",trunk=\"trunk-x\"} 1000"
        ));
        assert!(text.contains(
            "rustpbx_call_rtp_packets_received{call_id=\"call-a\",tenant_id=\"7\",trunk=\"trunk-x\"} 990"
        ));
        assert!(text.contains(
            "rustpbx_call_rtp_jitter_ms{call_id=\"call-a\",tenant_id=\"7\",trunk=\"trunk-x\"} 10"
        ));
        assert!(text.contains(
            "rustpbx_call_rtp_loss_percent{call_id=\"call-a\",tenant_id=\"7\",trunk=\"trunk-x\"} 1"
        ));
        assert!(text.contains(
            "rustpbx_call_mos{call_id=\"call-a\",tenant_id=\"7\",trunk=\"trunk-x\"} 4.25"
        ));
    }

    #[test]
    fn renders_otlp_json_gauges_with_escaped_labels_and_int64_strings() {
        let labels = MetricLabels::new("call \"quoted\"", 7, "trunk\\a\nb");
        let sample = CallQualitySample {
            labels,
            quality: RtpQuality {
                packets_sent: 1000,
                packets_received: 990,
                jitter_ms: 10.0,
                loss_percent: 1.0,
            },
        };
        let body = render_otlp_metrics_json(&[sample], 1_000, 2_000, "rustpbx");
        let parsed: serde_json::Value = serde_json::from_str(&body).must();
        let resource = &parsed["resourceMetrics"][0];
        assert_eq!(
            resource["resource"]["attributes"][0]["key"],
            "service.name"
        );
        assert_eq!(
            resource["resource"]["attributes"][0]["value"]["stringValue"],
            "rustpbx"
        );
        let scope = &resource["scopeMetrics"][0];
        assert_eq!(scope["scope"]["name"], OTLP_SCOPE_NAME);
        let metrics = scope["metrics"].as_array().must();
        assert_eq!(metrics.len(), 5);
        assert_eq!(metrics[0]["name"], CALL_RTP_PACKETS_SENT);
        assert_eq!(metrics[4]["name"], CALL_MOS);
        let point = &metrics[0]["gauge"]["dataPoints"][0];
        assert_eq!(point["attributes"][0]["value"]["stringValue"], "call \"quoted\"");
        assert_eq!(point["attributes"][1]["value"]["intValue"], "7");
        assert_eq!(
            point["attributes"][2]["value"]["stringValue"],
            "trunk\\a\nb"
        );
        assert_eq!(point["startTimeUnixNano"], "1000");
        assert_eq!(point["timeUnixNano"], "2000");
        assert_eq!(point["asInt"], "1000");
        let mos = &metrics[4]["gauge"]["dataPoints"][0];
        assert_eq!(mos["asInt"], serde_json::Value::Null);
        let mos_value = mos["asDouble"].as_f64().must();
        assert!((mos_value - 4.25).abs() < 1e-9, "unexpected mos: {mos_value}");

        // Empty stores still produce a structurally valid payload.
        let empty = render_otlp_metrics_json(&[], 5, 3, "svc");
        let parsed_empty: serde_json::Value = serde_json::from_str(&empty).must();
        let metrics = parsed_empty["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
            .as_array()
            .must();
        assert_eq!(metrics.len(), 5);
        assert!(metrics[0]["gauge"]["dataPoints"].as_array().must().is_empty());
        // start is clamped to now when the clock moves backwards.
        let clamped = render_otlp_metrics_json(
            &[CallQualitySample {
                labels: MetricLabels::new("c", 1, "t"),
                quality: RtpQuality::default(),
            }],
            5,
            3,
            "svc",
        );
        let parsed_clamped: serde_json::Value = serde_json::from_str(&clamped).must();
        let point = &parsed_clamped["resourceMetrics"][0]["scopeMetrics"][0]["metrics"][0]
            ["gauge"]["dataPoints"][0];
        assert_eq!(point["startTimeUnixNano"], "3");
        assert_eq!(point["timeUnixNano"], "3");
    }

    #[test]
    fn mos_penalizes_loss_and_jitter_and_clamps() {
        let perfect = RtpQuality::default();
        assert!((perfect.estimated_mos() - 4.5).abs() < 1e-9);
        let lossy = RtpQuality {
            loss_percent: 10.0,
            jitter_ms: 0.0,
            ..Default::default()
        };
        assert!((lossy.estimated_mos() - 3.0).abs() < 1e-9);
        let awful = RtpQuality {
            loss_percent: 100.0,
            jitter_ms: 500.0,
            ..Default::default()
        };
        assert_eq!(awful.estimated_mos(), 1.0);
    }
}
