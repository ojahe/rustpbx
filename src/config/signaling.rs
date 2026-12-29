use super::*;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct HttpRouterConfig {
    pub url: String,
    pub headers: Option<HashMap<String, String>>,
    #[serde(default)]
    pub fallback_to_static: bool,
    pub timeout_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LocatorWebhookConfig {
    pub url: String,
    #[serde(default)]
    pub events: Vec<String>,
    pub headers: Option<HashMap<String, String>>,
    pub timeout_ms: Option<u64>,
    /// Retries for the webhook HTTP push after a failed attempt (transport
    /// error, 5xx or 429). 0 = single attempt (default). Exponential backoff
    /// between attempts (200 ms base, doubling).
    #[serde(default)]
    pub retries: Option<u32>,
    /// Track event queueing latency (gateway enqueued -> webhook handler
    /// dequeued) in the `rwi_event_queue_latency_seconds` histogram.
    /// Excludes the HTTP push itself. Disabled by default — opt in
    /// explicitly.
    #[serde(default)]
    pub track_queue_latency: Option<bool>,
    /// Require a matching ACK for durable RWI events and use their confirmed
    /// wire types: a confirmed delivery succeeds only on HTTP 2xx AND an
    /// event-specific receipt — the receiver's JSON response body echoes the
    /// envelope's `event_id` back as `{"event_ack": "<event_id>"}`. Enable
    /// only on receivers that implement the receipt; defaults to plain HTTP
    /// 2xx (legacy wire contract).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_event_ack: Option<bool>,
}

/// Global recovery for Step IVR when the external provider cannot continue.
///
/// Rules are evaluated in descending `priority` order using the same
/// [`MatchConditions`] semantics as dialplan routes (`from.user`, `to.user`,
/// `header.X-Foo`, …). The first full match wins; otherwise `default` is used.
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct IvrFallbackConfig {
    /// IVR name (resolved via `resolve_ivr_file`) when no rule matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<IvrFallbackRule>,
}

impl IvrFallbackConfig {
    /// True when at least one recovery target is configured.
    pub fn is_configured(&self) -> bool {
        self.default.as_ref().is_some_and(|s| !s.is_empty()) || !self.rules.is_empty()
    }
}

/// One match → target IVR entry for [`IvrFallbackConfig`].
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct IvrFallbackRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default, rename = "match")]
    pub match_conditions: MatchConditions,
    /// Built-in IVR name to jump to (`toivr:{target}`).
    pub target: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct JwtAuthConfig {
    #[serde(default)]
    pub enabled: bool,
    pub secret: String,
    #[serde(default = "default_jwt_user_id_claim")]
    pub user_id_claim: String,
    #[serde(default)]
    pub issuer: Option<String>,
    #[serde(default)]
    pub audience: Option<String>,
    #[serde(default = "default_jwt_sip_header")]
    pub sip_header_name: String,
    #[serde(default)]
    pub check_local_user: bool,
    #[serde(default = "default_jwt_ws_token_param")]
    pub ws_token_param: String,
    /// Enable dev-console JWT/PhoneAuth token mint endpoints
    /// (`POST /cc/dev/jwt-preview`, `POST /cc/dev/phone-token`).
    /// Defaults to false — production should keep this off.
    #[serde(default)]
    pub dev_mint_enabled: bool,
}

pub fn default_jwt_user_id_claim() -> String {
    "userId".to_string()
}
pub fn default_jwt_sip_header() -> String {
    "X-Auth-Token".to_string()
}
pub fn default_jwt_ws_token_param() -> String {
    "token".to_string()
}

/// SSO login broker — brokers an enterprise SSO login into a native-app
/// deep link. Handlers only mount when `enabled = true` (commerce builds).
#[cfg(feature = "commerce")]
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SsoConfig {
    #[serde(default)]
    pub enabled: bool,
    /// URL prefix for the SSO endpoints (`/authorize`, `/callback`, `/token`).
    #[serde(default = "default_sso_base_path")]
    pub base_path: String,
    /// Active upstream provider kind. Phase 1 supports `"jwt"`
    /// (third-party HS256 JWT handoff).
    #[serde(default = "default_sso_provider")]
    pub provider: String,
    /// Full deep-link URL handed back to the native app after login,
    /// e.g. `myapp://callback` or `corp://auth/sso`. The one-time code and
    /// client state are appended as query parameters.
    #[serde(default)]
    pub redirect_url: Option<String>,
    /// JIT-create a local console user on first SSO login (no roles).
    #[serde(default)]
    pub auto_provision: bool,
    /// Authorization-code lifetime. Default 60s.
    #[serde(default = "default_sso_code_ttl")]
    pub code_ttl_secs: u64,
    /// authorize → upstream-login → callback flow lifetime. Default 600s.
    #[serde(default = "default_sso_flow_ttl")]
    pub flow_ttl_secs: u64,
    /// Provider-specific settings; required when provider is "jwt".
    #[serde(default)]
    pub jwt: Option<SsoJwtConfig>,
}

#[cfg(feature = "commerce")]
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SsoJwtConfig {
    pub secret: String,
    /// `passthrough` (default) returns the upstream JWT verbatim as
    /// access_token; `minted` issues a rustpbx-signed JWT instead.
    #[serde(default = "default_sso_token_mode")]
    pub token_mode: String,
    /// Claim carrying the enterprise user id (userId / mis_id / sub ...).
    #[serde(default = "default_jwt_user_id_claim")]
    pub user_id_claim: String,
    #[serde(default)]
    pub issuer: Option<String>,
    #[serde(default)]
    pub audience: Option<String>,
    /// Enterprise login page; PBX appends `state=<..>` and the upstream must
    /// 302 back to `{base}/callback?token=<jwt>&state=<same value>`.
    pub upstream_login_url: String,
    /// access_token TTL for minted mode. Default 3600s.
    #[serde(default = "default_sso_token_ttl")]
    pub token_ttl_secs: u64,
    /// refresh_token TTL for minted mode; 0 disables the refresh grant.
    /// Default 86400s. Ignored in passthrough mode.
    #[serde(default = "default_sso_refresh_ttl")]
    pub refresh_token_ttl_secs: u64,
}

#[cfg(feature = "commerce")]
pub fn default_sso_base_path() -> String {
    "/sso".to_string()
}
#[cfg(feature = "commerce")]
pub fn default_sso_provider() -> String {
    "jwt".to_string()
}
#[cfg(feature = "commerce")]
pub fn default_sso_code_ttl() -> u64 {
    60
}
#[cfg(feature = "commerce")]
pub fn default_sso_flow_ttl() -> u64 {
    600
}
#[cfg(feature = "commerce")]
pub fn default_sso_token_mode() -> String {
    "passthrough".to_string()
}
#[cfg(feature = "commerce")]
pub fn default_sso_token_ttl() -> u64 {
    3600
}
#[cfg(feature = "commerce")]
pub fn default_sso_refresh_ttl() -> u64 {
    86400
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct IvrEndpointConfig {
    pub url: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProxyConfig {
    pub modules: Option<Vec<String>>,
    pub addr: String,
    #[serde(default = "default_useragent")]
    pub useragent: Option<String>,
    #[serde(default = "default_callid_suffix")]
    pub callid_suffix: Option<String>,
    /// Length (hex chars) of freshly generated global session ids.
    /// 8..=32; the default 32 mirrors the legacy UUID v4 simple form.
    #[serde(default = "default_session_id_length")]
    pub session_id_length: usize,
    /// Wire format of the outgoing SIP `Session-ID` header: `native` stamps
    /// the internal id verbatim; `rfc7989` zero-pads it to 32 hex chars.
    #[serde(default)]
    pub session_id_header_mode: crate::call::session_id::SessionIdHeaderMode,
    /// Reuse id-shaped incoming SIP Call-IDs as the session id. When false,
    /// only `Session-ID` headers inherit and every originate gets a fresh id.
    #[serde(default = "default_session_id_inherit_callid")]
    pub session_id_inherit_callid: bool,
    /// Default custom inbound correlation header for the global session id.
    /// Trunk-sourced INVITEs consult it when the trunk itself has no
    /// `session_id_header` override. TRUNK-ONLY: registered clients and
    /// anonymous peers cannot merge calls by planting it. Values are any
    /// safe caller-chosen string: non-empty, at most 120 chars, characters
    /// from `A-Za-z0-9._@-` (safe as a Call-ID part, filename component, and
    /// DB value); unsafe or empty values are skipped with a warning. Non-hex
    /// values correlate through the internal channels (events / CDR /
    /// CallMeta) and skip the RFC wire channels (`Session-ID` header / UUI).
    #[serde(default)]
    pub session_id_default_header: Option<String>,
    /// Opt in to CUSTOM (non-hex) session-id ROOT linkage declared by LAN
    /// devices on CC UUI: a non-peer, non-trunk INVITE whose UUI carries
    /// `purpose=call-center`, a known `leg=` intent, and a
    /// `normalize_custom`-shaped data part gets that data part adopted as
    /// the logical-call root (`meta.root_session_id`). Default false — the
    /// data part must stay UUID-shaped, because custom business correlation
    /// strings are guessable and a planted root merges the call's events /
    /// CDR / trunk correlation header into another logical call. Opt in only
    /// for first-party device fleets that forward business correlation ids
    /// (e.g. restsend-call consult legs).
    #[serde(default)]
    pub session_id_device_custom_root: bool,
    /// Keep an occupied trusted trunk root as the logical session ID on
    /// re-entry (the G↔R multi-hop chain re-enters while the previous leg
    /// is still up — the overlap is structural, not a teardown race). The
    /// re-entering leg gets an INDEPENDENT call id for control, its CDR
    /// episode and recording upload; the first leg keeps owning the root
    /// call id (claimed atomically node- and cluster-wide). Default true.
    /// False derives an independent ID without root linkage (warn-logged).
    #[serde(default = "default_session_id_live_reentry_adopt")]
    pub session_id_live_reentry_adopt: bool,
    pub t1_timer: Option<u64>,
    pub t1x64_timer: Option<u64>,
    pub ssl_private_key: Option<String>,
    pub ssl_certificate: Option<String>,
    pub tls_ca_certificates: Option<String>,
    /// Idle timeout in seconds for stream (TCP/TLS/WS) connections: a
    /// connection with no inbound traffic for this long is closed and retired
    /// from the connection table, reclaiming half-open sockets whose peer
    /// vanished without a FIN. `0` disables. Defaults to 300 when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_idle_timeout: Option<u64>,
    pub udp_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udp_ports: Option<Vec<u16>>,
    pub tcp_port: Option<u16>,
    pub tls_port: Option<u16>,
    pub ws_port: Option<u16>,
    pub acl_rules: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acl_files: Vec<String>,
    pub ua_white_list: Option<Vec<String>>,
    pub ua_black_list: Option<Vec<String>>,
    /// Reject requests whose User-Agent matches a well-known scanner/hacking
    /// tool (sipvicious, friendly-scanner, sipcli, ...) via case-insensitive
    /// substring match. Enabled by default; a non-empty `ua_white_list` match
    /// takes precedence and lets the request through.
    #[serde(default = "default_ua_block_scanners")]
    pub ua_block_scanners: bool,
    pub max_concurrency: Option<usize>,
    pub registrar_expires: Option<u32>,
    pub max_registrar_expires: Option<u32>,
    /// Upper bound (seconds) granted on SIP event-package subscriptions
    /// (presence / MWI SUBSCRIBE). The granted value is echoed in the 200 OK
    /// `Expires` header and the NOTIFY `Subscription-State` so clients that
    /// only read the 200 OK schedule refreshes correctly. Default 3600.
    #[serde(default)]
    pub max_subscription_expires: Option<u32>,
    /// Presence-state TTL sweep cadence (seconds): the background task that
    /// flips PUBLISHed states whose `Expires` lapsed back to Offline
    /// (subject to the registration-liveness guard). Default 60s; tests
    /// shrink it to bound waits. Clamped to 3..=600.
    #[serde(default)]
    pub presence_sweep_secs: Option<u32>,
    /// Locator REGISTER-expiry sweep cadence (seconds): reclaims bindings
    /// whose REGISTER lapsed without a goodbye and emits
    /// `LocatorEvent::Offline(expired)`. Default 15s. Clamped to 5..=300.
    #[serde(default)]
    pub locator_sweep_secs: Option<u32>,
    pub ensure_user: Option<bool>,
    #[serde(default = "default_user_backends")]
    pub user_backends: Vec<UserBackendConfig>,
    #[serde(default)]
    pub locator: LocatorConfig,
    pub locator_webhook: Option<LocatorWebhookConfig>,
    #[serde(default)]
    pub media_proxy: MediaProxyMode,
    /// Global failure-tone profile (`[proxy.audio_profile]`): the base
    /// `RingbackAudio` applied to every call. Per-trunk `ringback` overrides
    /// individual fields. When unset, built-in defaults are used. An explicitly
    /// declared but empty table disables the built-in failure audio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_profile: Option<crate::proxy::routing::RingbackAudio>,
    pub audio_codecs: Option<Vec<String>>,
    #[serde(default)]
    pub frequency_limiter: Option<String>,
    #[serde(default)]
    pub realms: Option<Vec<String>>,
    #[serde(default = "default_sip_worker_threads")]
    pub sip_worker_threads: usize,
    #[serde(default = "default_media_worker_threads")]
    pub media_worker_threads: usize,
    /// Dedicated tokio worker threads for the RWI HTTP webhook push consumer.
    /// Isolates the webhook's outbound HTTP (and any backpressure from a slow
    /// router) from the SIP runtime shared by signalling, the HTTP route path
    /// and the CDR saver.
    #[serde(default = "default_rwi_webhook_worker_threads")]
    pub rwi_webhook_worker_threads: usize,
    /// RWI webhook event queue length: capacity of the broadcast channel
    /// between the gateway and the webhook handler. When more than this many
    /// events are queued, slow consumers skip ahead (Lagged) and the missed
    /// events are counted as dropped.
    #[serde(default = "default_rwi_webhook_channel_size")]
    pub rwi_webhook_channel_size: usize,
    pub ws_handler: Option<String>,
    pub ami_path: Option<String>,
    pub rwi_path: Option<String>,
    pub ice_servers_path: Option<String>,
    pub http_router: Option<HttpRouterConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routes: Option<Vec<RouteRule>>,
    #[serde(default)]
    pub session_timer: bool,
    #[serde(default)]
    pub session_timer_always: bool,
    #[serde(default)]
    pub session_expires: Option<u64>,
    /// Advertise `Supported: 100rel` (RFC 3262 / PRACK) on outbound INVITEs by
    /// default. Disabled by default; per-trunk `support_prack` overrides this.
    #[serde(default)]
    pub support_prack: bool,
    #[serde(default = "default_rtp_timeout")]
    pub rtp_timeout: Option<u64>,
    #[serde(default = "default_session_cmd_channel_capacity")]
    pub session_cmd_channel_capacity: usize,
    #[serde(default = "default_session_state_channel_capacity")]
    pub session_state_channel_capacity: usize,
    #[serde(default)]
    pub queues: HashMap<String, RouteQueueConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queues_files: Vec<String>,
    #[serde(default = "default_enable_latching")]
    pub enable_latching: bool,
    #[serde(default = "default_latching_probation_max_packets")]
    pub latching_probation_max_packets: Option<u8>,
    #[serde(default)]
    pub trunks: HashMap<String, TrunkConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trunks_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ivr_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ivr_files: Vec<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub ivr_endpoints: HashMap<String, IvrEndpointConfig>,
    /// Global Step-IVR recovery: when `/step` or `/fail` cannot continue the
    /// current provider session, match `from`/`to`/`headers` rules and jump to
    /// a built-in IVR; if no rule matches, use `default`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ivr_fallback: Option<IvrFallbackConfig>,
    /// Allow `ivr.exec` result webhooks to target private/loopback hosts.
    /// The webhook URL arrives via SIP INFO payload parameters (any in-call
    /// client can supply it), so the default keeps the SSRF guard: only
    /// public hosts are POSTed. Set `true` for trusted deployments and test
    /// harnesses whose receivers live on loopback/private addresses.
    #[serde(default)]
    pub ivr_exec_webhook_allow_private_hosts: bool,
    #[serde(default)]
    pub recording: Option<RecordingPolicy>,
    /// External realtime inspection service; offline transcript addon is independent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<crate::call::quality::QualityConfig>,
    #[serde(default = "default_generated_config_dir")]
    pub generated_dir: String,
    #[serde(default)]
    pub generated_db: bool,
    #[serde(default = "default_nat_fix")]
    pub nat_fix: bool,
    /// Trust out-of-dialog INVITEs whose From user has an ACTIVE REGISTRATION
    /// from the same source IP as the request. Browser SIP stacks (JsSIP and
    /// friends) answer REGISTER challenges with digest but fail the initial
    /// INVITE outright on 401/407 (AUTHENTICATION_ERROR, no retry), so a
    /// deployment serving browser phones must either exempt registered
    /// sources or the first call from every page load dies. Security note:
    /// the source-IP match means a caller must both claim the identity AND
    /// sit at the IP the registration came from. Default false.
    #[serde(default)]
    pub trust_registered_invite: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addons: Option<Vec<String>>,
    #[serde(default = "default_passthrough_failure")]
    pub passthrough_failure: bool,
    /// Video codecs allowed for pass-through relay. H264, VP8, H265 and VP9
    /// are accepted; H264 and VP8 are enabled when this setting is omitted.
    /// Recording only muxes H264 — non-H264 video relays but is not recorded.
    #[serde(
        default = "default_video_codecs",
        deserialize_with = "deserialize_video_codecs"
    )]
    pub video_codecs: Vec<String>,
    #[serde(default = "default_dialog_auth_cache")]
    pub dialog_auth_cache: Option<AuthCacheConfig>,
    #[serde(default)]
    pub blind_transfer_use_refer: bool,
    /// Execute inbound blind REFERs (no Replaces) inside the original session
    /// by swapping the B leg (`CallCommand::Transfer` → blind-transfer B2BUA)
    /// instead of originating a new session. One logical call therefore stays
    /// one session/CDR: root session-id inheritance, transfer-source
    /// recording, return-app fallbacks and the cluster session registry all
    /// keep working, and the transferor leg hangs up only after the new leg
    /// answers (restored untouched on failure).
    /// Attended (Replaces) REFERs to app targets (IVR/queue) run the
    /// in-session hand-off; failures roll back atomically. Default: enabled.
    #[serde(default = "default_true")]
    pub inbound_refer_in_session: bool,
    /// Generate the RFC 5806 `Diversion` header on forwarded calls (unconditional
    /// user forwarding and call-forward-on-busy / no-answer), re-rendering any
    /// diversion chain inherited from the inbound INVITE. Off by default —
    /// interconnect peers only expect it when they support call forwarding
    /// notification. Per-trunk `diversion_headers` overrides this.
    #[serde(default)]
    pub diversion_headers: bool,
    /// Generate the RFC 7044 `History-Info` header on forwarded calls (and
    /// advertise `Supported: histinfo`). Off by default. Per-trunk
    /// `history_info` overrides this.
    #[serde(default)]
    pub history_info: bool,
    /// Attended-transfer execution path: when enabled (default), the
    /// transferor's REFER(Replaces) is RELAYED to the transferee UA, which
    /// executes the standard transferee role — INVITE(Replaces) toward the
    /// target — and the replacement attaches in-session as a normal bridge
    /// (no conference room). When disabled (or the transferee's trunk
    /// disables `refer_replaces`, or the relay fails), the transfer falls
    /// back to the server-side transfer room.
    #[serde(default = "default_true")]
    pub refer_replaces_relay: bool,
    /// SIP conference factory URI. Disabled when unset.
    #[serde(default)]
    pub conference_factory_uri: Option<String>,
    /// Seconds an empty conference room may linger before a watchdog
    /// destroys it ("nobody joined / everyone left" safety net — also covers
    /// rooms whose media bridges all failed right after dial-in). `0`
    /// disables the watchdog. Default: 60.
    #[serde(default = "default_conference_empty_timeout_secs")]
    pub conference_empty_timeout_secs: u64,
    /// When enabled, app/transfer/RWI-originated calls whose target is not a
    /// registered internal contact are routed through the route table
    /// (match/rewrite/trunk selection) just like inbound calls. Default off —
    /// legacy direct-dial behavior is preserved unless explicitly enabled.
    /// For blind transfers this also enables the queue/application hand-off:
    /// a bare number whose route resolves to a queue or application (IVR,
    /// ...) starts that flow in-session — both for CTI/API transfers
    /// (`CallCommand::Transfer`) and phone-initiated REFERs.
    #[serde(default)]
    pub route_originated_calls: bool,

    /// When enabled, direct extension-to-extension (P2P) calls to a callee
    /// with multiple registered devices ring ALL of them in parallel (first to
    /// answer wins; the remaining forks are cancelled). When disabled, only the
    /// most recently registered device is rung. Default: enabled.
    #[serde(default = "default_parallel_fork")]
    pub parallel_fork: bool,

    /// Static ring groups: dialed group number → member extensions. Calling a
    /// group number rings every member's registered devices in parallel;
    /// members currently in DND are skipped. Empty by default.
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub ring_groups: std::collections::HashMap<String, Vec<String>>,

    /// Global default max ring/setup time (seconds) before a no-answer call is
    /// rejected with 408. `0` or unset disables the ring timeout entirely — the
    /// call rings until answered or the caller cancels. Per-trunk and per-route
    /// `max_ring_time` override this value. Hot-reloadable (new calls only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ring_time: Option<u64>,

    #[serde(default)]
    pub dos_enabled: bool,
    #[serde(default = "default_dos_max_cps")]
    pub dos_max_cps_per_ip: u32,
    #[serde(default = "default_dos_max_concurrent")]
    pub dos_max_concurrent_per_ip: u32,
    #[serde(default = "default_dos_scan_threshold")]
    pub dos_scan_probe_threshold: u32,
    #[serde(default = "default_dos_scan_block_secs")]
    pub dos_scan_block_duration_secs: u64,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trusted_proxies: Vec<String>,

    #[serde(default = "default_uri_max_length")]
    pub uri_max_length: usize,
    #[serde(default)]
    pub uri_reject_malformed: bool,
    #[serde(default)]
    pub emergency: Option<EmergencyConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtc_cname: Option<String>,
    #[serde(default)]
    pub jwt_auth: Option<JwtAuthConfig>,
    #[serde(default)]
    pub hold_music: Option<String>,
    /// PBX-wide queue wait music (`[proxy] queue_hold_music`). Fills the
    /// queue wait audio when the queue itself has no
    /// `[proxy.queues.<name>.hold].audio_file`; per-queue config wins.
    ///
    /// When unset, the queue wait audio falls back to the built-in guzheng
    /// loop `sounds/queue-waiting-8k.wav` (see
    /// [`ProxyConfig::queue_wait_music`]) — a queued caller should hear
    /// waiting music, **not** the agent ringback. The ringback
    /// (`sounds/phone-calling.wav`) is reserved for the phase where an agent
    /// leg is actually ringing (`queue_agent_ringback_enabled`), so
    /// "waiting in queue" and "an agent is ringing" are two distinct
    /// sounds.
    #[serde(default)]
    pub queue_hold_music: Option<String>,
    /// Allow pre-connect queue transfer prompts, including queue and escalation overrides.
    #[serde(default = "default_true")]
    pub queue_transfer_prompt_enabled: bool,
    /// Allow comfort announcements while waiting; failure prompts are unaffected.
    #[serde(default = "default_true")]
    pub queue_comfort_prompt_enabled: bool,
    /// Allow busy failure announcements before executing the queue fallback.
    #[serde(default = "default_true")]
    pub queue_busy_prompt_enabled: bool,
    /// Play the built-in local ringback after an agent leg returns 180 Ringing.
    #[serde(default)]
    pub queue_agent_ringback_enabled: bool,
    /// Allow no-answer announcements before executing the queue fallback.
    #[serde(default = "default_true")]
    pub queue_no_answer_prompt_enabled: bool,
    /// PBX-wide voicemail greeting (`[proxy] voicemail_greeting`). Used when
    /// the dialplan app params carry no `greeting_path` of their own;
    /// overrides the built-in `sounds/voicemail/greeting.wav`.
    #[serde(default)]
    pub voicemail_greeting: Option<String>,
    /// STIR/SHAKEN PASSporT signing (outbound `Identity`) and verification
    /// (inbound `Identity`) configuration (`[proxy.stir_shaken]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stir_shaken: Option<crate::call::stir_shaken::StirShakenConfig>,
    /// SIPREC recording metadata / SRS configuration (`[proxy.siprec]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub siprec: Option<crate::call::siprec::SiprecConfig>,
}

/// Emergency number routing configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct EmergencyConfig {
    pub enabled: bool,
    #[serde(default = "default_emergency_numbers")]
    pub numbers: Vec<String>,
    pub emergency_trunk: String,
}

pub fn default_emergency_numbers() -> Vec<String> {
    vec![
        "110".to_string(),
        "119".to_string(),
        "120".to_string(),
        "122".to_string(),
        "911".to_string(),
        "999".to_string(),
    ]
}

pub fn default_dos_max_cps() -> u32 {
    100
}
pub fn default_dos_max_concurrent() -> u32 {
    500
}
pub fn default_dos_scan_threshold() -> u32 {
    50
}
pub fn default_dos_scan_block_secs() -> u64 {
    600
}
pub fn default_uri_max_length() -> usize {
    256
}
pub fn default_parallel_fork() -> bool {
    true
}
pub fn default_conference_empty_timeout_secs() -> u64 {
    60
}
pub fn default_true() -> bool {
    true
}
pub fn default_session_cmd_channel_capacity() -> usize {
    256
}
pub fn default_session_state_channel_capacity() -> usize {
    256
}

pub fn available_parallelism() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
}

pub fn default_sip_worker_threads() -> usize {
    let n = available_parallelism();
    // Half the cores, capped at 12. The old fixed 4 starved under load: with
    // recording enabled the SIP runtime accumulated a 90k-task backlog at
    // >3.3k concurrent calls while all 4 workers sat idle in futex waits
    // (lock/queue convoy), surfacing as 408 INVITE timeouts and multi-second
    // DB-pool queueing. SIP and media runtimes never peak simultaneously, so
    // oversubscribing both against the core count is safe.
    (n / 2).clamp(2, 12)
}

pub fn default_media_worker_threads() -> usize {
    let n = available_parallelism();
    let sip = default_sip_worker_threads();
    if n > sip { n - sip } else { 1 }
}

pub fn default_rwi_webhook_worker_threads() -> usize {
    2
}

pub fn default_rwi_webhook_channel_size() -> usize {
    crate::rwi::webhook::WEBHOOK_CHANNEL_SIZE
}

pub fn default_auth_cache_size() -> usize {
    10000
}

pub fn default_auth_cache_ttl_seconds() -> u64 {
    3600 // 1 hour
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AuthCacheConfig {
    /// Whether to enable in-dialog authentication caching. Default: true.
    #[serde(default = "default_auth_cache_enabled")]
    pub enabled: bool,
    /// Maximum number of cached authenticated dialogs (LRU cache size). Default: 10000.
    #[serde(default = "default_auth_cache_size")]
    pub cache_size: usize,
    /// TTL (time-to-live) in seconds for cached entries. Default: 3600.
    #[serde(default = "default_auth_cache_ttl_seconds")]
    pub ttl_seconds: u64,
}

pub fn default_auth_cache_enabled() -> bool {
    true
}

pub fn default_dialog_auth_cache() -> Option<AuthCacheConfig> {
    Some(AuthCacheConfig::default())
}

impl Default for AuthCacheConfig {
    fn default() -> Self {
        Self {
            enabled: default_auth_cache_enabled(),
            cache_size: default_auth_cache_size(),
            ttl_seconds: default_auth_cache_ttl_seconds(),
        }
    }
}

pub fn default_passthrough_failure() -> bool {
    true
}

pub fn default_video_codecs() -> Vec<String> {
    vec!["H264".to_string(), "VP8".to_string()]
}

pub fn deserialize_video_codecs<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let codecs = Vec::<String>::deserialize(deserializer)?;
    if let Some(codec) = codecs.iter().find(|codec| {
        !codec.eq_ignore_ascii_case("H264")
            && !codec.eq_ignore_ascii_case("VP8")
            && !codec.eq_ignore_ascii_case("H265")
            && !codec.eq_ignore_ascii_case("VP9")
    }) {
        return Err(serde::de::Error::custom(format!(
            "unsupported video codec `{codec}`; supported codecs are H264, VP8, H265 and VP9"
        )));
    }
    Ok(codecs)
}

