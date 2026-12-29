use super::*;

pub const DEFAULT_CALL_RECORD_CHANNEL_CAPACITY: usize = 2048;
pub const DEFAULT_CALL_RECORD_BATCH_SIZE: usize = 32;

pub fn default_call_record_channel_capacity() -> usize {
    DEFAULT_CALL_RECORD_CHANNEL_CAPACITY
}

pub fn default_call_record_batch_size() -> usize {
    DEFAULT_CALL_RECORD_BATCH_SIZE
}

#[derive(Debug, Deserialize, Clone, Serialize)]
pub struct CallRecordConfig {
    /// Bounded channel capacity used between call producers and the manager.
    #[serde(default = "default_call_record_channel_capacity")]
    pub channel_capacity: usize,
    /// Maximum number of records passed to hooks and the saver at once.
    #[serde(default = "default_call_record_batch_size")]
    pub batch_size: usize,
    /// Record the queueing-wait histogram `cdr_queue_latency_seconds`
    /// (record enqueued → manager dequeued). The save/push time itself is
    /// excluded; disabled by default.
    #[serde(default)]
    pub track_queue_latency: bool,
    /// Optional local directory where overflow CDRs are written when the
    /// primary CDR channel is full or closed.
    #[serde(default)]
    pub fallback_dir: Option<String>,
    #[serde(flatten)]
    pub storage: CallRecordStorageConfig,
}

#[derive(Debug, Deserialize, Clone, Serialize)]
#[serde(tag = "type")]
#[serde(rename_all = "snake_case")]
pub enum CallRecordStorageConfig {
    Local {
        #[serde(default = "default_call_record_local_root")]
        root: String,
    },
    S3 {
        vendor: S3Vendor,
        bucket: String,
        region: String,
        /// Omit (or leave empty) together with `secret_key` for anonymous /
        /// public access to S3-compatible stores that don't require keys.
        #[serde(default)]
        access_key: Option<String>,
        /// Omit (or leave empty) together with `access_key` for anonymous /
        /// public access.
        #[serde(default)]
        secret_key: Option<String>,
        #[serde(default)]
        endpoint: Option<String>,
        #[serde(default = "default_call_record_root")]
        root: String,
        /// Deprecated and unused. Recording media upload is configured by `[recording]`.
        with_media: Option<bool>,
        /// Deprecated with `with_media`; accepted for config compatibility.
        keep_media_copy: Option<bool>,
    },
    Http {
        url: String,
        headers: Option<HashMap<String, String>>,
        /// HTTP method (default `POST`).
        #[serde(default)]
        method: Option<String>,
        /// Multipart field carrying the payload as a binary file part.
        #[serde(default)]
        file_field: Option<String>,
        /// Multipart field carrying the CDR JSON as text. Defaults to
        /// `calllog.json` to preserve the historical wire format.
        #[serde(default)]
        body_field: Option<String>,
        /// File name sent in the multipart part (binary mode only).
        #[serde(default)]
        file_name: Option<String>,
        /// MIME type of the binary payload.
        #[serde(default)]
        content_type: Option<String>,
        /// Extra text form fields; values support `{key}` placeholders.
        #[serde(default)]
        fields: Option<HashMap<String, String>>,
        /// Dot-path into a JSON response holding the uploaded object URL.
        #[serde(default)]
        response_url_path: Option<String>,
        /// Business-level success rule evaluated against the JSON response.
        #[serde(default)]
        response_success: Option<crate::http_util::SuccessRule>,
        /// TCP connect timeout in milliseconds.
        #[serde(default)]
        connect_timeout_ms: Option<u64>,
        /// Total request timeout in milliseconds.
        #[serde(default)]
        request_timeout_ms: Option<u64>,
        /// Deprecated and unused. Recording media upload is configured by `[recording]`.
        with_media: Option<bool>,
        /// Deprecated with `with_media`; accepted for config compatibility.
        keep_media_copy: Option<bool>,
    },
    Database {
        /// Database URL for call records.
        database_url: Option<String>,
        /// Table name for call records (default: "rustpbx_call_records").
        #[serde(default = "default_call_record_table")]
        table_name: String,
        /// When true, don't CREATE TABLE or run migrations on the table.
        #[serde(default)]
        skip_create_table: bool,
        /// Daily rotation mode. For SQLite: daily files ({path}-YYYYMMDD.db).
        /// For other databases: daily tables ({table}_YYYYMMDD).
        #[serde(default)]
        rotate: RotationMode,
    },
}

impl CallRecordStorageConfig {
    /// Build the generic HTTP upload config for `type = "http"`. The CDR JSON
    /// is sent as a multipart text field (default `calllog.json`) to preserve
    /// the historical wire format.
    pub fn http_upload_config(&self) -> Option<crate::http_util::HttpUploadConfig> {
        let CallRecordStorageConfig::Http {
            url,
            headers,
            method,
            file_field,
            body_field,
            file_name,
            content_type,
            fields,
            response_url_path,
            response_success,
            connect_timeout_ms,
            request_timeout_ms,
            ..
        } = self
        else {
            return None;
        };
        let url = url.trim();
        if url.is_empty() {
            return None;
        }
        Some(crate::http_util::HttpUploadConfig {
            url: url.to_string(),
            method: method.clone(),
            headers: headers.clone(),
            file_field: file_field.clone(),
            body_field: body_field
                .clone()
                .or_else(|| Some("calllog.json".to_string())),
            file_name: file_name.clone(),
            content_type: content_type.clone(),
            fields: fields.clone(),
            response_url_path: response_url_path.clone(),
            response_success: response_success.clone(),
            connect_timeout_ms: *connect_timeout_ms,
            request_timeout_ms: *request_timeout_ms,
        })
    }
}

#[derive(Debug, Deserialize, Clone, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RotationMode {
    #[default]
    None,
    Daily,
}

pub fn default_call_record_table() -> String {
    "rustpbx_call_records".to_string()
}

pub fn default_call_record_root() -> String {
    "cdr".to_string()
}

pub fn default_call_record_local_root() -> String {
    "./config/cdr".to_string()
}

pub use rustpbx_sipflow::config::{
    SipFlowClusterNode, SipFlowConfig, SipFlowSubdirs, SipFlowUploadConfig,
};

#[derive(Debug, Deserialize, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
#[derive(PartialEq, Default)]
pub enum MediaProxyMode {
    /// All media goes through proxy
    All,
    /// Auto detect if media proxy is needed (webrtc to rtp)
    #[default]
    Auto,
    /// Only handle NAT (private IP addresses)
    Nat,
    /// Do not handle media proxy
    None,
    /// Bypass: rewrite SDP but let RTP flow directly between endpoints
    Bypass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionTimerMode {
    Off,
    Supported,
    Always,
}

impl SessionTimerMode {
    pub fn is_enabled(self) -> bool {
        !matches!(self, Self::Off)
    }

    pub fn is_always(self) -> bool {
        matches!(self, Self::Always)
    }
}

pub fn default_contact_lan_use_bind() -> bool {
    true
}

/// RFC1918, loopback, and link-local ranges used when `local_networks` is unset.
pub fn default_local_networks() -> Vec<IpNet> {
    [
        "10.0.0.0/8",
        "172.16.0.0/12",
        "192.168.0.0/16",
        "127.0.0.0/8",
        "169.254.0.0/16",
        "::1/128",
        "fe80::/10",
    ]
    .iter()
    .filter_map(|s| s.parse().ok())
    .collect()
}

pub fn parse_local_networks(raw: &[String]) -> Vec<IpNet> {
    if raw.is_empty() {
        return default_local_networks();
    }
    raw.iter().filter_map(|s| s.trim().parse().ok()).collect()
}

/// Reserved ID of the built-in default network profile generated from top-level
/// global config. Extensions and unpinned trunks always use this profile.
pub const DEFAULT_NETWORK_PROFILE_ID: &str = "default";

#[derive(Clone, Debug)]
pub struct SipContactConfig {
    pub sip_external_ip: Option<String>,
    pub auto_sip_external_ip: Option<String>,
    /// RTP / interface bind IP from the network profile (NOT a separate SIP
    /// listener bind address — RustPBX binds a single SIP listener on
    /// `[proxy].addr`). Used only as the Contact host fallback when
    /// `[proxy].addr` is `0.0.0.0` or `sip_contact_always_bind` is true.
    pub rtp_bind_ip: Option<String>,
    pub local_networks: Vec<IpNet>,
    pub contact_lan_use_bind: bool,
    pub sip_contact_always_bind: bool,
}

impl Default for SipContactConfig {
    fn default() -> Self {
        Self {
            sip_external_ip: None,
            auto_sip_external_ip: None,
            rtp_bind_ip: None,
            local_networks: default_local_networks(),
            contact_lan_use_bind: true,
            sip_contact_always_bind: false,
        }
    }
}

/// Network egress profile (FreeSWITCH-style). Groups RTP/SDP and SIP Contact
/// settings for a logical network path (public WAN, overlay VPN, etc.).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct NetworkProfile {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub external_ip: Option<String>,
    pub auto_external_ip: Option<String>,
    pub sip_external_ip: Option<String>,
    pub auto_sip_external_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_networks: Vec<String>,
    #[serde(default)]
    pub contact_lan_use_bind: bool,
    #[serde(default)]
    pub sip_contact_always_bind: bool,
    /// RTP socket bind IP for legs using this profile.
    pub bind_ip: Option<String>,
    pub rtp_start_port: Option<u16>,
    pub rtp_end_port: Option<u16>,
}

impl NetworkProfile {
    pub fn sip_contact_config(&self) -> SipContactConfig {
        SipContactConfig {
            sip_external_ip: self.sip_external_ip.clone(),
            auto_sip_external_ip: self.auto_sip_external_ip.clone(),
            rtp_bind_ip: self.bind_ip.clone(),
            local_networks: parse_local_networks(&self.local_networks),
            contact_lan_use_bind: self.contact_lan_use_bind,
            sip_contact_always_bind: self.sip_contact_always_bind,
        }
    }

    pub fn effective_bind_ip<'a>(
        &'a self,
        proxy_bind: &'a str,
        rtp_bind: Option<&'a str>,
    ) -> &'a str {
        self.bind_ip
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| rtp_bind.filter(|s| !s.is_empty()))
            .unwrap_or(proxy_bind)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Default)]
pub struct RtpConfig {
    pub external_ip: Option<String>,
    pub auto_external_ip: Option<String>,
    pub bind_ip: Option<String>,
    pub start_port: Option<u16>,
    pub end_port: Option<u16>,
    pub webrtc_start_port: Option<u16>,
    pub webrtc_end_port: Option<u16>,
    pub ice_servers: Option<Vec<IceServer>>,
    /// Emit comfort noise instead of digital silence when a leg's egress has
    /// no source (defaults to true).
    #[serde(default = "default_comfort_noise")]
    pub comfort_noise: bool,
    /// Comfort-noise level in dBFS (default -35.0).
    #[serde(default = "default_comfort_noise_level_db")]
    pub comfort_noise_level_db: f32,
    /// Answer/offer SDP on plain-RTP legs advertises `a=ice-lite` (RFC 8445
    /// section 2.4). The PBX runs as a Controlled ICE-lite agent: it starts
    /// no connectivity checks and lets the remote full-ICE peer drive them.
    /// Required by strict full-ICE endpoints that never fall back to plain
    /// RTP (e.g. Microsoft Teams Direct Routing). Harmless for SIP endpoints
    /// without ICE support — they ignore the ICE attributes and keep using
    /// symmetric RTP. WebRTC legs always run full ICE regardless of this
    /// flag. Per-trunk (`[proxy.trunks.<name>] ice_lite`) and per-extension
    /// (`;+sip.ice` registration detection) override this global default.
    #[serde(default)]
    pub ice_lite: bool,
    /// Max seconds to wait for a WebRTC leg's ICE+DTLS before degrading the
    /// fast-path relay to transcoding. Unset = 5s. Raise it for clients on
    /// slow networks that need longer to bring media up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_ready_timeout_secs: Option<u64>,
    /// Zero-inbound-RTP stall window on a connected bridge leg before the
    /// call is flagged `proxy.media_stalled` (CDR trace + RWI `call_error`).
    /// Unset = 15s; `0` disables stall detection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_detect_secs: Option<u64>,
    /// Emit a `media_health` call-trace snapshot every N seconds while a
    /// bridge is active (bounded per call). Unset = 30s; `0` disables
    /// periodic snapshots (stall events are still emitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_trace_interval_secs: Option<u64>,
    /// Sliding media diagnostics; disabled periodic logs preserve quiet defaults.
    #[serde(default)]
    pub quality_stats: crate::media::quality_stats::QualityStatsConfig,
    #[serde(default)]
    pub volume_stats: crate::media::volume_stats::VolumeStatsConfig,
    /// In-band audio DTMF detection policy (`auto` | `on` | `off`, default
    /// `off`): `auto` runs the Goertzel detector on every leg that
    /// negotiated NO `telephone-event` (old phones / PSTN), so IVR /
    /// voicemail flows still receive key presses. Detected digits are tagged
    /// `source=inband` on the RWI `dtmf` event.
    #[serde(default)]
    pub inband_dtmf: crate::media::inband_dtmf::InbandDtmfMode,
}

pub fn default_comfort_noise() -> bool {
    true
}

pub fn default_comfort_noise_level_db() -> f32 {
    -35.0
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct MediaSection {
    /// Emit comfort noise instead of digital silence when a leg's egress has
    /// no source. Defaults to true.
    #[serde(default = "default_comfort_noise")]
    pub comfort_noise: bool,
    /// Comfort-noise level in dBFS (default -35.0).
    #[serde(default = "default_comfort_noise_level_db")]
    pub comfort_noise_level_db: f32,
    /// Advertise `a=ice-lite` on plain-RTP legs (see `RtpConfig::ice_lite`).
    /// Defaults to false.
    #[serde(default)]
    pub ice_lite: bool,
    /// Max seconds to wait for a WebRTC leg's ICE+DTLS before degrading the
    /// fast-path relay to transcoding (see
    /// `LegConfig::relay_ready_timeout`). Unset = 5s default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_ready_timeout_secs: Option<u64>,
    /// Zero-inbound-RTP window on a connected bridge leg before the call is
    /// flagged `proxy.media_stalled` (CDR trace + RWI `call_error`). Unset =
    /// 15s default. `0` disables stall detection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_detect_secs: Option<u64>,
    /// Emit a `media_health` call-trace snapshot every N seconds while a
    /// bridge is active (bounded per call). Unset = 30s; `0` disables
    /// periodic snapshots (stall events are still emitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_trace_interval_secs: Option<u64>,
    /// Sliding media diagnostics; disabled periodic logs preserve quiet defaults.
    #[serde(default)]
    pub quality_stats: crate::media::quality_stats::QualityStatsConfig,
    #[serde(default)]
    pub volume_stats: crate::media::volume_stats::VolumeStatsConfig,
    /// In-band audio DTMF detection policy override (see
    /// `RtpConfig::inband_dtmf`). Defaults to `off`.
    #[serde(default)]
    pub inband_dtmf: crate::media::inband_dtmf::InbandDtmfMode,
}

