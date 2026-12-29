use super::*;

#[derive(Default)]
pub struct DialplanHints {
    /// Caller URI explicitly rewritten by the matched forward route
    /// (`from.user` / `from.host` rewrites). Transfer legs re-dial through
    /// the matched route and present this instead of the original caller.
    pub rewritten_caller: Option<rsipstack::sip::Uri>,
    pub enable_recording: Option<bool>,
    pub recording: Option<RecordingPolicy>,
    pub bypass_media: Option<bool>,
    pub max_duration: Option<std::time::Duration>,
    pub max_ring_time: Option<std::time::Duration>,
    /// Call-wide max ring/setup time across all sequential targets (failover
    /// attempts). Overrides `[proxy].max_ring_time` for the whole call and
    /// never triggers a retry when it expires. Separate from `max_ring_time`,
    /// which limits an individual target's attempt in a multi-target sequence.
    pub call_max_ring_time: Option<std::time::Duration>,
    pub enable_sipflow: Option<bool>,
    pub allow_codecs: Option<Vec<String>>,
    pub extensions: http::Extensions,
    pub disable_ice_servers: Option<bool>,
    /// Media mode override from trunk config
    pub media_mode: Option<MediaProxyMode>,
    /// Video policy from trunk config
    pub video_policy: Option<crate::proxy::routing::VideoPolicy>,
    /// Per-trunk override for the advertised external IP (SDP c=/o= and ICE).
    pub external_ip: Option<String>,
    /// Per-trunk override for the local bind IP.
    pub bind_ip: Option<String>,
    /// Per-trunk ICE-lite override (from `[proxy.trunks.<name>] ice_lite` or the
    /// console `metadata.sbc.ice_lite`). `Some(true)` forces `a=ice-lite` on
    /// this session's plain-RTP legs; `Some(false)` explicitly disables it.
    pub ice_lite: Option<bool>,
    /// Custom SDP attribute pass-through gate (from
    /// `[proxy.trunks.<name>] passthrough_custom_sdp_attrs` or the console
    /// `metadata.sbc.passthrough_custom_sdp_attrs`). `None`/`true` keeps
    /// vendor-specific `a=` lines flowing across the B2BUA rewrite in both
    /// directions; `false` strips them. Source and destination trunks merge
    /// with AND semantics (`Some(false)` always wins), so a single disabled
    /// trunk disables pass-through for the whole call.
    pub passthrough_custom_sdp_attrs: Option<bool>,
    /// Resolved network profile id stamped during routing (from trunk.profile).
    pub network_profile_id: Option<String>,
    /// Per-trunk ringback/early-media audio configuration
    pub ringback: Option<crate::proxy::routing::RingbackAudio>,
    /// Busy-wait (camp-on) policy from a forward route's `[busy_wait]` table.
    /// Applied by the call session when the callee rejects with 486 Busy.
    pub busy_wait: Option<crate::proxy::routing::RouteBusyWaitConfig>,
    /// Resolved diversion-header policy (per-trunk overrides over globals),
    /// stamped during routing. `None` when no trunk/route policy applies —
    /// the session then falls back to the global proxy config.
    pub diversion_policy: Option<crate::proxy::routing::DiversionPolicy>,
    /// Per-trunk override to advertise `Supported: 100rel` (RFC 3262 / PRACK)
    /// on outbound INVITEs. `None` inherits global `proxy.support_prack`.
    pub support_prack: Option<bool>,
    /// Concurrency slots acquired during routing policy enforcement. The
    /// session releases them on hangup to avoid leaking the concurrency budget.
    pub concurrency_holds: Vec<crate::call::policy::ConcurrencyHold>,
    /// All concurrent-call permits acquired during routing.
    /// Tenant, carrier, and trunk permits share this call-lifetime lease.
    pub concurrent_call_lease: crate::call::concurrent_call_limiter::ConcurrentCallLease,
}

impl std::fmt::Debug for DialplanHints {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DialplanHints")
            .field("enable_recording", &self.enable_recording)
            .field("recording", &self.recording)
            .field("bypass_media", &self.bypass_media)
            .field("max_duration", &self.max_duration)
            .field("max_ring_time", &self.max_ring_time)
            .field("call_max_ring_time", &self.call_max_ring_time)
            .field("enable_sipflow", &self.enable_sipflow)
            .field("disable_ice_servers", &self.disable_ice_servers)
            .field("media_mode", &self.media_mode)
            .field("video_policy", &self.video_policy)
            .field("external_ip", &self.external_ip)
            .field("bind_ip", &self.bind_ip)
            .field("ice_lite", &self.ice_lite)
            .field(
                "passthrough_custom_sdp_attrs",
                &self.passthrough_custom_sdp_attrs,
            )
            .field("busy_wait", &self.busy_wait)
            .field("diversion_policy", &self.diversion_policy)
            .field("support_prack", &self.support_prack)
            .finish()
    }
}

/// One routed destination: the INVITE to send (callee, rewritten caller,
/// destination, credential, headers), its dialplan hints, and when a failure
/// on it may advance to the next target.
pub struct RouteTarget {
    pub option: InviteOption,
    pub hints: Option<DialplanHints>,
    /// None never advances to the next target.
    pub retry_policy: Option<crate::proxy::routing::RetryPolicy>,
}

impl RouteTarget {
    pub fn new(option: InviteOption, hints: Option<DialplanHints>) -> Self {
        Self { option, hints, retry_policy: None }
    }
}

#[allow(clippy::large_enum_variant)]
pub enum RouteResult {
    /// Ordered targets. A single target dials exactly as before; later targets
    /// are tried only when the failed target's retry policy allows it.
    /// An empty list has no destination and must not fall back to direct dialing.
    Forward(Vec<RouteTarget>),
    Queue {
        option: InviteOption,
        queue: QueuePlan,
        hints: Option<DialplanHints>,
    },
    Application {
        option: InviteOption,
        app_name: String,
        app_params: Option<serde_json::Value>,
        auto_answer: bool,
        hints: Option<DialplanHints>,
    },
    NotHandled(InviteOption, Option<DialplanHints>),
    Abort(StatusCode, Option<String>),
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct AmiConfig {
    pub allows: Option<Vec<String>>,
}

/// `[graceful_shutdown]` — drain-then-exit behaviour shared by the AMI
/// `/shutdown` endpoint and SIGTERM/SIGINT (docker stop / systemctl stop).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GracefulShutdownConfig {
    /// Fallback max seconds to wait for active calls to finish before
    /// force exiting, when the caller did not give an explicit timeout
    /// (signal-triggered drains, AMI `/shutdown` without `timeout_secs`).
    #[serde(default = "default_graceful_shutdown_drain_timeout")]
    pub drain_timeout_secs: u64,
    /// Start the process already draining (maintenance hold: replies
    /// 503/500 to everything out-of-dialog, never takes traffic until a
    /// restart without the flag). Default `false`.
    #[serde(default)]
    pub enabled_at_startup: bool,
}

impl Default for GracefulShutdownConfig {
    fn default() -> Self {
        Self {
            drain_timeout_secs: default_graceful_shutdown_drain_timeout(),
            enabled_at_startup: false,
        }
    }
}

pub fn default_graceful_shutdown_drain_timeout() -> u64 {
    // Aligned with max_call_duration (3600s): a rolling-handover drain must
    // never force-kill a call that would have ended naturally. Ops note:
    // `docker stop -t` must exceed this value or SIGKILL defeats the drain.
    3600
}

impl GracefulShutdownConfig {
    /// Effective drain timeout: `None` (wait indefinitely) only when the
    /// user explicitly configured zero.
    pub fn effective_timeout(&self) -> Option<std::time::Duration> {
        (self.drain_timeout_secs > 0)
            .then(|| std::time::Duration::from_secs(self.drain_timeout_secs))
    }
}

/// `[rolling]` — rolling process handover for container deployments.
///
/// The successor (new release) container starts first and waits for the
/// public ports; `docker stop` on the predecessor triggers a handover
/// instead of a plain drain: the predecessor keeps serving its live calls
/// while the successor takes over every public listener, and in-dialog SIP
/// destined to the predecessor's calls is relayed over loopback HTTP until
/// the drain completes. Protocol lives in [`crate::rolling`].
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RollingConfig {
    #[serde(default = "default_rolling_enabled")]
    pub enabled: bool,
    /// Loopback-only listener the PREDECESSOR serves during the handover
    /// window (`/rolling/relay_ingress`, `/rolling/manifest`, plus the full
    /// management router for AMI forwards). Host-network deployments must
    /// pick a port that no other node uses. Default 18181.
    #[serde(default = "default_rolling_predecessor_port")]
    pub predecessor_port: u16,
    /// How long the successor keeps retrying the final port binds after the
    /// predecessor announces the handover. The idle wait BEFORE that
    /// ("new container up" → "docker stop old") is unbounded — the
    /// successor hello-pings while it waits. Default 60s.
    #[serde(default = "default_rolling_bind_wait_secs")]
    pub bind_wait_secs: u64,
    /// Push the predecessor's registration table to the successor at
    /// handover. Only meaningful for memory-locator deployments (DB-backed
    /// locators already share registrations). Default false.
    #[serde(default)]
    pub handoff_registrations: bool,
    /// Successor → predecessor hello heartbeat interval in seconds. The
    /// predecessor only accepts a handover when a heartbeat arrived within
    /// 3× this window. Default 2s.
    #[serde(default = "default_rolling_hello_interval_secs")]
    pub hello_interval_secs: u64,
    /// How long the PREDECESSOR keeps serving its handed-over calls during
    /// the drain window before hanging them up and finishing the handover.
    /// Hitting the cap hangs up the remaining live calls through their
    /// sessions so every CDR completes before exit — the in-flight record
    /// is never orphaned. Default 3600s (== the per-call max duration).
    #[serde(default = "default_rolling_drain_cap_secs")]
    pub drain_cap_secs: u64,
    /// Answer 5xx while draining — 503 to out-of-dialog requests other than
    /// REGISTER / INVITE / CANCEL, 500 to every OPTIONS — so a load balancer
    /// that probes this node takes it out of rotation. Default true.
    ///
    /// Turn it off when nothing probes this node that way. In a rolling
    /// handover the successor already owns the public listeners, so these
    /// replies reach only clients that still hold a connection on the
    /// draining process: they do no routing work and merely turn requests
    /// that succeed in steady state into errors for the rest of the window
    /// (rolling_guard, dev-1 2026-12-10: OPTIONS 200 → 500, MESSAGE 200 →
    /// 503, SUBSCRIBE 501 → 503).
    #[serde(default = "default_rolling_drain_reply_5xx")]
    pub drain_reply_5xx: bool,
}

/// Rolling handover is disabled by default. Opt in with `[rolling] enabled = true`.
pub fn default_rolling_enabled() -> bool {
    false
}

/// Absent `[rolling]` section uses the disabled default.
pub fn default_rolling_config() -> Option<RollingConfig> {
    Some(RollingConfig::default())
}

pub fn default_rolling_predecessor_port() -> u16 {
    18181
}

pub fn default_rolling_bind_wait_secs() -> u64 {
    60
}

pub fn default_rolling_drain_reply_5xx() -> bool {
    true
}

pub fn default_rolling_drain_cap_secs() -> u64 {
    3600
}

pub fn default_rolling_hello_interval_secs() -> u64 {
    2
}

impl Default for RollingConfig {
    fn default() -> Self {
        Self {
            enabled: default_rolling_enabled(),
            predecessor_port: default_rolling_predecessor_port(),
            bind_wait_secs: default_rolling_bind_wait_secs(),
            handoff_registrations: false,
            hello_interval_secs: default_rolling_hello_interval_secs(),
            drain_cap_secs: default_rolling_drain_cap_secs(),
            drain_reply_5xx: default_rolling_drain_reply_5xx(),
        }
    }
}

impl RollingConfig {
    /// A successor heartbeat older than this is treated as absent.
    pub fn hello_fresh_window(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.hello_interval_secs * 3)
    }

    /// How long the successor keeps trusting the predecessor's manifest
    /// (call-id set) after the last refresh.
    pub fn manifest_fresh_window(&self) -> std::time::Duration {
        std::time::Duration::from_secs(10)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OutboundConfig {
    #[serde(default = "default_outbound_enabled")]
    pub enabled: bool,
    #[serde(default = "default_outbound_max_concurrent")]
    pub max_concurrent: usize,
    #[serde(default = "default_outbound_ring_timeout")]
    pub default_ring_timeout: u64,
    #[serde(default = "default_outbound_answer_timeout")]
    pub default_answer_timeout: u64,
    #[serde(default = "default_outbound_webhook_timeout")]
    pub default_webhook_timeout: u64,
}

impl Default for OutboundConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_concurrent: 100,
            default_ring_timeout: 30,
            default_answer_timeout: 60,
            default_webhook_timeout: 5,
        }
    }
}

pub fn default_outbound_enabled() -> bool {
    true
}
pub fn default_outbound_max_concurrent() -> usize {
    100
}
pub fn default_outbound_ring_timeout() -> u64 {
    30
}
pub fn default_outbound_answer_timeout() -> u64 {
    60
}
pub fn default_outbound_webhook_timeout() -> u64 {
    5
}

/// One configured realtime (AI voice) endpoint — `[[realtime]]`.
///
/// Presets let dialplans / app params reference an endpoint by `name`
/// without ever carrying the credential: the `api_key` lives here (or in
/// the `OPENAI_API_KEY` / `REALTIME_API_KEY` env fallback) and travels only
/// in the WebSocket upgrade headers, never in URLs, logs or CDRs.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct RealtimePreset {
    /// Preset name referenced by app params (`{"preset": "support-bot"}`).
    pub name: String,
    /// WebSocket endpoint (`ws://` / `wss://`).
    pub url: String,
    /// Wire protocol: `openai` (default) or `pcm` (raw PCM16 + DTMF JSON,
    /// same format as `voip_bridge:`).
    #[serde(default)]
    pub protocol: Option<String>,
    /// Credential for the upgrade `Authorization` header. Config/env only —
    /// never settable from app params.
    #[serde(default)]
    pub api_key: Option<String>,
    /// Provider model id (OpenAI: `?model=` query).
    #[serde(default)]
    pub model: Option<String>,
    /// Provider voice id (OpenAI `session.update`).
    #[serde(default)]
    pub voice: Option<String>,
    /// System prompt (OpenAI `session.update` instructions).
    #[serde(default)]
    pub instructions: Option<String>,
    /// WebSocket-side PCM sample rate in Hz (openai default 24000, pcm 8000).
    #[serde(default)]
    pub sample_rate: Option<u32>,
    /// WebSocket connect timeout in milliseconds.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Hang the call up when the realtime WebSocket closes (default true).
    #[serde(default)]
    pub hangup_on_disconnect: Option<bool>,
}

impl AmiConfig {
    pub fn is_allowed(&self, addr: &str) -> bool {
        if let Some(allows) = &self.allows {
            let ip = addr.parse::<IpAddr>().ok();

            allows.iter().any(|allow| {
                let allow = allow.trim();

                allow == addr
                    || allow == "*"
                    || ip.is_some_and(|ip| {
                        allow
                            .parse::<IpNet>()
                            .is_ok_and(|network| network.contains(&ip))
                    })
            })
        } else {
            addr == "127.0.0.1" || addr == "::1" || addr == "localhost"
        }
    }
}

