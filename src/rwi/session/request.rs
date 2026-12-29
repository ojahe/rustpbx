use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OriginateRequest {
    #[serde(default)]
    pub call_id: String,
    /// Explicit global session id override. Any safe caller-chosen string:
    /// non-empty, at most 120 characters, drawn from `A-Za-z0-9._@-`; it is
    /// adopted verbatim (no hex/UUID shape requirement). Takes precedence
    /// over the Call-ID derivation; an invalid value fails the originate
    /// instead of silently generating a fresh id. Id-shaped (hex) values
    /// propagate downstream via the `Session-ID` header and the CC UUI data;
    /// non-hex values correlate through events / CDR only.
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub destination: String,
    pub caller_id: Option<String>,
    pub timeout_secs: Option<u32>,
    #[serde(default)]
    pub extra_headers: HashMap<String, String>,
    /// Originating agent identity (agent id or SIP extension). When set AND the
    /// route table is consulted (see `route_originated_calls`), the routing
    /// cookie carries this identity so per-agent outbound policies
    /// (`CcAgentPolicyRouteInvite`) can inspect and enforce on the B-leg.
    /// Ignored when an explicit `trunk` is named (direct-to-trunk skips the
    /// route table entirely). The CTI REST originate always sets this.
    #[serde(default)]
    pub agent: Option<String>,
    /// Optional explicit carrier-trunk override. When set, the originate is routed
    /// out the named trunk directly: the trunk's next-hop destination, transport,
    /// digest credential and host rewrite are applied
    /// onto the outbound INVITE (so it goes straight to the carrier). When absent,
    /// no route table is consulted and the legacy direct-to-callee behavior is
    /// preserved (a registered/reachable SIP URI). The API caller selects the trunk
    /// by name; the named trunk's config is applied here. See originate_call /
    /// apply_explicit_originate_trunk for the security/admission caveats.
    #[serde(default)]
    pub trunk: Option<String>,
    /// Per-request override for routing the originate through the route table
    /// (match/rewrite/trunk selection). Takes precedence over the session-level
    /// dialplan flag and the global `ProxyConfig.route_originated_calls` default.
    /// An explicit `trunk` wins over this field. `None` falls back to the global
    /// default.
    #[serde(default)]
    pub route_originated_calls: Option<bool>,
    /// Recording control: when present, recording starts automatically when
    /// the first remote SDP establishes media (a provisional response such as
    /// 183, or the final answer). Uses the same parameters as `record.start`;
    /// `call_id` inside is ignored. `storage.path` may be empty to use the
    /// default recorder file location (`[recording].path/<call_id>.wav`).
    #[serde(default)]
    pub record: Option<RecordStartRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MediaSource {
    #[serde(default, alias = "type")]
    pub source_type: String,
    pub uri: Option<String>,
    pub looped: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaPlayRequest {
    #[serde(default)]
    pub call_id: String,
    #[serde(default)]
    pub source: MediaSource,
    #[serde(default)]
    pub interrupt_on_dtmf: bool,
    /// Target leg (None = all legs)
    #[serde(default)]
    pub leg_id: Option<String>,
    #[serde(default, alias = "loop")]
    pub loop_playback: bool,
}

/// Request to collect DTMF digits from a call leg.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DtmfCollectRequest {
    #[serde(default)]
    pub call_id: String,
    /// Target leg (None = caller)
    #[serde(default)]
    pub leg_id: Option<String>,
    /// Minimum digits before a timeout counts as a successful collection
    #[serde(default = "default_min_digits")]
    pub min_digits: u32,
    /// Maximum digits to collect before stopping
    #[serde(default = "default_max_digits")]
    pub max_digits: u32,
    /// Inter-digit / overall timeout in milliseconds
    #[serde(default = "default_dtmf_timeout_ms")]
    pub timeout_ms: u64,
    /// Optional terminator digit (not included in result)
    pub terminator: Option<char>,
}

fn default_min_digits() -> u32 {
    1
}
fn default_max_digits() -> u32 {
    16
}
fn default_dtmf_timeout_ms() -> u64 {
    10_000
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RecordStartRequest {
    #[serde(default)]
    pub call_id: String,
    #[serde(default = "default_mode")]
    pub mode: String,
    pub beep: Option<bool>,
    pub max_duration_secs: Option<u32>,
    #[serde(default)]
    pub storage: RecordStorage,
    /// Segment kind for mid-call slices (`ivr`, `consult`, `full`, …).
    #[serde(default, alias = "segment_type")]
    pub segment_type: Option<String>,
    /// Optional segment id; generated when empty and path is empty.
    #[serde(default, alias = "segment_id")]
    pub id: Option<String>,
    /// Optional file-name label for auto-generated segment paths
    /// (`{session_id}_{seq}_{label}.wav`). Resolved from call context
    /// (agent id / ivr name) when omitted.
    #[serde(default)]
    pub label: Option<String>,
}

impl RecordStartRequest {
    pub fn channels(&self) -> Result<u16, String> {
        match self.mode.trim().to_ascii_lowercase().as_str() {
            "mixed" => Ok(1),
            "separate_legs" => Ok(2),
            mode => Err(format!("unsupported recording mode: {mode}")),
        }
    }
}

fn default_mode() -> String {
    "mixed".to_string()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RecordStorage {
    #[serde(default)]
    pub path: String,
}

impl Default for RecordStorage {
    fn default() -> Self {
        Self {
            path: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueEnqueueRequest {
    #[serde(default)]
    pub call_id: String,
    #[serde(default)]
    pub queue_id: String,
    pub priority: Option<u32>,
    /// Optional skill groups for the re-`queue_joined` event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_groups: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ConferenceCreateRequest {
    #[serde(default, alias = "conference_id")]
    pub conf_id: String,
    pub max_members: Option<u32>,
    pub host_call_id: Option<String>,
    pub max_duration_secs: Option<u64>,
}
