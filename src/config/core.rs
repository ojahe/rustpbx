use super::*;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    #[serde(default = "default_config_http_addr")]
    pub http_addr: String,
    #[serde(default)]
    pub http_gzip: bool,
    /// Trust `X-Forwarded-For` / `X-Real-IP` / `X-Client-IP` / `CF-Connecting-IP`
    /// (and `X-Forwarded-Proto`) headers when deriving the client address and
    /// request scheme. Only enable this when RustPBX sits behind a reverse
    /// proxy that overwrites these headers; otherwise any caller could spoof
    /// its source IP (and e.g. pass the AMI IP allowlist with
    /// `X-Forwarded-For: 127.0.0.1`). Default: false.
    #[serde(default)]
    pub trust_forward_headers: bool,
    pub https_addr: Option<String>,
    pub ssl_certificate: Option<String>,
    pub ssl_private_key: Option<String>,
    pub log_level: Option<String>,
    pub log_file: Option<String>,
    /// Optional local stats log path. When set, one JSON line is appended to
    /// this file every `stats_interval` seconds with system + PBX summary
    /// metrics (load, registrations, message volume, media loss, DB/tokio
    /// pressure) for local analysis without Prometheus. Empty/unset disables.
    pub stats_log: Option<String>,
    /// Local stats log refresh interval in seconds. Default 5.
    #[serde(default = "default_stats_interval")]
    pub stats_interval: u64,
    /// Seconds between `rustpbx_cdr_daily` rollup runs (today + yesterday
    /// re-aggregated from raw CDRs). Only the console's day-bucket trunk
    /// report reads that table. Default 300; 0 disables the rollup.
    #[serde(default = "default_cdr_rollup_interval")]
    pub cdr_rollup_interval: u64,
    #[serde(default)]
    pub log_rotation: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub http_access_skip_paths: Vec<String>,
    /// Cross-origin origins allowed to call the HTTP API. Empty (default) sends
    /// no CORS headers at all (same-origin only). Use `["*"]` to allow any
    /// origin, or an explicit list such as `["https://app.example.com"]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub http_cors_allowed_origins: Vec<String>,
    /// Emit baseline security response headers on every response
    /// (`X-Content-Type-Options`, `X-Frame-Options`, `Referrer-Policy`,
    /// `Content-Security-Policy` frame-ancestors/base-uri/object-src, and HSTS
    /// on HTTPS requests). Default: true.
    #[serde(default = "crate::config::default_true")]
    pub http_security_headers: bool,
    pub proxy: ProxyConfig,

    pub external_ip: Option<String>,
    pub auto_external_ip: Option<String>,
    /// Public IP advertised in SIP Contact / dialog signaling. When unset,
    /// WAN destinations use `external_ip` (RTP). LAN destinations (see
    /// `local_networks`) always use `proxy.addr` when `contact_lan_use_bind`
    /// is true (default).
    pub sip_external_ip: Option<String>,
    /// Auto-detect `sip_external_ip` via HTTP (mutually exclusive with manual).
    pub auto_sip_external_ip: Option<String>,
    /// CIDR ranges treated as "local" for Contact host selection. Defaults to
    /// RFC1918 + loopback when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_networks: Vec<String>,
    /// When true (default), peers whose IP falls in `local_networks` receive a
    /// Contact host of `proxy.addr` instead of the public SIP/RTP IP.
    #[serde(default = "default_contact_lan_use_bind")]
    pub contact_lan_use_bind: bool,
    /// When true, SIP Contact always uses `proxy.addr` (never RTP/public IP).
    #[serde(default)]
    pub sip_contact_always_bind: bool,
    /// Named network profiles for trunk / route overrides (e.g. `wan`, `lan`,
    /// `overlay`). When `default_network_profile` is unset, the default profile
    /// is derived from the top-level global fields above.
    #[serde(default, rename = "network_profile", alias = "network_profiles")]
    pub network_profiles: Vec<NetworkProfile>,
    /// Optional default network profile id. When unset (or empty), the built-in
    /// `"default"` profile generated from top-level global config is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_network_profile: Option<String>,
    #[serde(default = "default_config_rtp_start_port")]
    pub rtp_start_port: Option<u16>,
    #[serde(default = "default_config_rtp_end_port")]
    pub rtp_end_port: Option<u16>,

    #[serde(default = "default_config_webrtc_start_port")]
    pub webrtc_port_start: Option<u16>,
    #[serde(default = "default_config_webrtc_end_port")]
    pub webrtc_port_end: Option<u16>,

    pub callrecord: Option<CallRecordConfig>,
    pub ice_servers: Option<Vec<IceServerConfig>>,
    /// Media server settings (comfort noise etc.).
    #[serde(default)]
    pub media: Option<MediaSection>,
    #[serde(default = "default_ami_config")]
    pub ami: Option<AmiConfig>,
    #[cfg(feature = "console")]
    pub console: Option<ConsoleConfig>,
    #[serde(default = "default_database_url")]
    pub database_url: String,
    #[serde(default)]
    pub database_pool: DatabasePoolConfig,
    #[serde(default)]
    pub recording: Option<RecordingPolicy>,
    #[serde(default)]
    pub demo_mode: bool,
    /// Explicit node identity (config-only; the former
    /// `RUSTPBX_INSTANCE_ID` environment override). When unset the identity
    /// falls back to the cluster peer self-match, then the system hostname.
    #[serde(default)]
    pub instance_id: Option<String>,
    #[serde(default)]
    pub storage: Option<StorageConfig>,
    #[serde(default)]
    pub sipflow: Option<SipFlowConfig>,
    #[serde(default)]
    pub licenses: Option<LicenseConfig>,
    /// SSO login broker (commerce builds only). Handlers are mounted only
    /// when `enabled = true` and the provider section validates.
    #[cfg(feature = "commerce")]
    #[serde(default)]
    pub sso: Option<SsoConfig>,
    /// Addon configuration sections (`[addons.<id>]`), passed through to
    /// the matching addon as raw TOML. Core never names addon-specific
    /// fields; each addon deserializes its own section in initialize().
    #[serde(default)]
    pub addons: HashMap<String, toml::Value>,
    /// Security hardening (auth-failure bans, alert webhook).
    #[serde(default)]
    pub security: Option<SecurityConfig>,
    #[serde(default)]
    pub mail: Option<MailConfig>,
    #[serde(default)]
    pub rwi: Option<RwiConfig>,
    #[serde(default)]
    pub rwi_webhook: Option<LocatorWebhookConfig>,
    #[serde(default)]
    pub cluster: Option<ClusterConfig>,
    #[serde(default)]
    pub outbound: Option<OutboundConfig>,
    /// Campaign sidecar control plane (`[campaign]`). Mounted only when enabled.
    #[serde(default)]
    pub campaign: Option<CampaignConfig>,
    /// Standalone PBX CDR → billing ledger settlement (`[billing]`). When
    /// `enabled = true` the PBX billing hook is mounted even if `[campaign]`
    /// is disabled; `database_url` falls back to `[campaign].database_url`.
    #[serde(default)]
    pub billing: Option<PbxBillingConfig>,
    /// Realtime (AI voice) endpoint presets — `[[realtime]]`. Referenced by
    /// name from the `realtime` call app; credentials never leave this
    /// section (see `RealtimePreset`).
    #[serde(default)]
    pub realtime: Option<Vec<RealtimePreset>>,
    /// Graceful shutdown (drain) tuning — see `GracefulShutdownConfig`.
    #[serde(default)]
    pub graceful_shutdown: Option<GracefulShutdownConfig>,
    /// Rolling process handover (container rolling release) — see
    /// [`RollingConfig`]. Disabled by default, including when the
    /// `[rolling]` section is absent. Opt in with `[rolling] enabled = true`.
    #[serde(default = "default_rolling_config")]
    pub rolling: Option<RollingConfig>,
    /// `[cipher]` section: at-rest encryption of persisted sensitive values
    /// (CDR columns / CDR JSON files / config secrets). Section absent →
    /// encryption off (everywhere passthrough). See `CipherConfig`.
    #[serde(default)]
    pub cipher: Option<CipherConfig>,
    /// Maximum size (in bytes) for audio files downloaded over HTTP from the
    /// console (queue prompts, voicemail prompts, ...). Defaults to 20 MB.
    #[serde(default = "default_max_audio_download_bytes")]
    pub max_audio_download_bytes: u64,
    /// `[ai]` section: server-side AI provider catalog (LLM/STT/TTS) backing
    /// per-tenant provider selection and the prompt TTS / transcription APIs.
    /// Provider API keys live only here, never in tenant rows or responses.
    #[serde(default)]
    pub ai: Option<AiConfig>,
    /// `[retention]` section: per-data-type retention day limits and the
    /// sweep interval. Absent section (or unset/zero day limit) keeps that
    /// data type forever. Per-tenant compliance policies
    /// (`rustpbx_compliance_policies`) take precedence for CDR retention and
    /// legal hold always wins over these defaults.
    #[serde(default)]
    pub retention: Option<RetentionConfig>,
}

/// Default sweep interval for the unified retention worker (seconds).
pub fn default_retention_sweep_interval_secs() -> u64 {
    3600
}

/// The `[billing]` section: standalone main-PBX CDR settlement into the
/// billing ledger (`billing_cdr.source = "pbx"`), independent of `[campaign]`.
///
/// The ledger lives in the campaign/billing database. When `database_url` is
/// omitted it falls back to `[campaign].database_url`; with neither configured
/// startup fails. Tenant attribution prefers the CDR metadata `tenant_id` and
/// falls back to `tenant_id` (default 1, the platform tenant).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PbxBillingConfig {
    /// Mount the PBX billing hook. Default false.
    pub enabled: bool,
    /// Billing ledger database URL; falls back to `[campaign].database_url`.
    pub database_url: Option<String>,
    /// Tenant owning PBX CDRs whose metadata carries no `tenant_id`. Must be
    /// positive; defaults to the platform tenant (1).
    pub tenant_id: i64,
    /// Optional signed webhook receiver for frozen PBX CDRs. When unset the
    /// campaign webhook settings (if any) are kept as-is.
    pub webhook_url: Option<String>,
    pub webhook_secret: Option<String>,
    /// Maximum webhook delivery attempts before dead-lettering. Default 8.
    pub webhook_max_attempts: u32,
}

impl Default for PbxBillingConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            database_url: None,
            tenant_id: 1,
            webhook_url: None,
            webhook_secret: None,
            webhook_max_attempts: 8,
        }
    }
}

impl PbxBillingConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.tenant_id <= 0 {
            return Err("billing.tenant_id must be positive".to_string());
        }
        if self.webhook_max_attempts == 0 {
            return Err("billing.webhook_max_attempts must be greater than zero".to_string());
        }
        if let Some(url) = self
            .webhook_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err("billing.webhook_url must start with http:// or https://".to_string());
            }
        }
        if self
            .database_url
            .as_deref()
            .is_some_and(|url| url.trim().is_empty())
        {
            return Err("billing.database_url must not be empty".to_string());
        }
        Ok(())
    }
}

/// The `[retention]` section: unified per-data-type retention limits.
///
/// All day limits are optional; `None`/`0` keeps records of that type
/// forever. `sweep_interval_secs` controls how often the background sweep
/// runs (default 3600; `0` disables the worker).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct RetentionConfig {
    /// CDR retention for tenants without a compliance policy row. Tenants
    /// with a policy use the policy's `retention_days` (and legal hold).
    #[serde(default)]
    pub cdr_days: Option<u32>,
    /// Local call-recording media files (audio/video) under `[recording].path`.
    #[serde(default)]
    pub recording_days: Option<u32>,
    /// Transcript sidecar files (`*.transcript.json`).
    #[serde(default)]
    pub transcript_days: Option<u32>,
    /// Summary sidecar files (`*.summary.json`).
    #[serde(default)]
    pub summary_days: Option<u32>,
    /// Voicemail captures (`*voicemail*` audio files under the recording root).
    #[serde(default)]
    pub voicemail_days: Option<u32>,
    /// Sweep cadence in seconds (default 3600; `0` disables the worker).
    #[serde(default = "default_retention_sweep_interval_secs")]
    pub sweep_interval_secs: u64,
}

impl Default for RetentionConfig {
    fn default() -> Self {
        Self {
            cdr_days: None,
            recording_days: None,
            transcript_days: None,
            summary_days: None,
            voicemail_days: None,
            sweep_interval_secs: default_retention_sweep_interval_secs(),
        }
    }
}

impl RetentionConfig {
    /// Positive day limit, treating `Some(0)` as disabled (keep forever).
    pub fn effective_days(days: Option<u32>) -> Option<i64> {
        days.filter(|d| *d > 0).map(i64::from)
    }

    /// True when at least one data type has a positive day limit.
    pub fn any_enabled(&self) -> bool {
        [
            self.cdr_days,
            self.recording_days,
            self.transcript_days,
            self.summary_days,
            self.voicemail_days,
        ]
        .into_iter()
        .any(|d| d.is_some_and(|v| v > 0))
    }

    /// Validate the section: when any limit is configured the sweep interval
    /// must be positive (otherwise nothing would ever run).
    pub fn validate(&self) -> Result<(), String> {
        if self.any_enabled() && self.sweep_interval_secs == 0 {
            return Err(
                "[retention] sweep_interval_secs must be > 0 when any retention day limit is set"
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// The `[cipher]` section.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct CipherConfig {
    /// Remote encryption service (`[cipher.http]`). Absent → encryption
    /// globally off. Reload can enable or retarget it; disabling a running
    /// cipher via reload is refused (see `rustpbx_crypto::reload`).
    #[serde(default)]
    pub http: Option<rustpbx_crypto::http::CipherHttpConfig>,
    /// Display masking of sensitive CDR values on console read paths
    /// (`[cipher.masking]`). Independent of the storage cipher: it also
    /// masks plaintext deployments. See `MaskingConfig`.
    #[serde(default)]
    pub masking: Option<MaskingConfig>,
}

/// `[cipher.masking]` section: bulk/default console reads surface masked
/// numbers; the reveal-phone endpoint is the only plaintext exit.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct MaskingConfig {
    /// Mask sensitive CDR values on console read paths (list / CSV /
    /// detail / cdr-json download). Default false.
    #[serde(default)]
    pub enabled: bool,
    /// Per-operator reveal-phone rate limit (requests per minute).
    #[serde(default = "default_reveal_rate_limit_per_min")]
    pub reveal_rate_limit_per_min: u32,
}

pub fn default_reveal_rate_limit_per_min() -> u32 {
    30
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ClusterPeer {
    pub addr: String,
    pub sip_port: u16,
    pub ami_port: u16,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ClusterConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peers: Vec<ClusterPeer>,
    /// Session registry backend: "db" (cluster default), "memory",
    /// "redis"/"valkey" (shared Redis/Valkey via `session_registry_redis_url`),
    /// or "noop"/"disabled" to explicitly disable it even with cluster peers set.
    #[serde(default = "default_session_registry_backend")]
    pub session_registry_backend: String,
    /// Connection URL for the `"redis"`/`"valkey"` backend, e.g.
    /// `redis://127.0.0.1:6379/0` or `redis://:password@host:6379/0`.
    /// Plain RESP over TCP only (`rediss://` TLS URLs are rejected).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_registry_redis_url: Option<String>,
    /// Key prefix for the Redis/Valkey session registry backend.
    #[serde(default = "default_session_registry_redis_prefix")]
    pub session_registry_redis_prefix: String,
    /// TTL for session records.  A crashed node's sessions are reclaimed after
    /// this duration by the SWEA sweeper.  Default 3600s (1 hour).
    #[serde(default = "default_session_registry_ttl")]
    pub session_registry_ttl_secs: u64,
    /// Interval at which the per-node heartbeat refreshes owned sessions.
    /// Default 30s.
    #[serde(default = "default_session_registry_heartbeat")]
    pub session_registry_heartbeat_secs: u64,
    /// Hard ceiling for any session row regardless of heartbeat freshness:
    /// rows whose `started_at` is older than this are treated as ghosts and
    /// swept even while the node keeps heartbeating. Default 43200s (12h).
    #[serde(default = "default_session_max_age")]
    pub session_max_age_secs: u64,
    /// Interval in seconds at which each node publishes dialog snapshots of
    /// its active calls to the shared store (cross-node failover Stage A).
    /// 0 disables the publisher. Default 10s.
    #[serde(default = "default_dialog_snapshot_interval_secs")]
    pub dialog_snapshot_interval_secs: u64,
    /// TTL in seconds for published dialog snapshots; a crashed node's
    /// snapshots expire after this window. Default 90s.
    #[serde(default = "default_dialog_snapshot_ttl_secs")]
    pub dialog_snapshot_ttl_secs: u64,
    /// Enable the cross-node takeover watcher (failover Stage B/C): takes
    /// over calls of dead/draining nodes when media is relayed and writes a
    /// `node_lost` CDR otherwise. Default true (requires snapshot publishing
    /// to be enabled and cluster peers configured).
    #[serde(default = "default_dialog_takeover_enabled")]
    pub dialog_takeover_enabled: bool,
    /// Interval in seconds between takeover watcher passes. Default 10s.
    #[serde(default = "default_dialog_takeover_interval_secs")]
    pub dialog_takeover_interval_secs: u64,
    /// Bound in seconds for one takeover attempt (re-INVITE included).
    /// Default 30s.
    #[serde(default = "default_dialog_takeover_timeout_secs")]
    pub dialog_takeover_timeout_secs: u64,
}

impl Default for ClusterConfig {
    fn default() -> Self {
        Self {
            peers: Vec::new(),
            session_registry_backend: default_session_registry_backend(),
            session_registry_redis_url: None,
            session_registry_redis_prefix: default_session_registry_redis_prefix(),
            session_registry_ttl_secs: default_session_registry_ttl(),
            session_registry_heartbeat_secs: default_session_registry_heartbeat(),
            session_max_age_secs: default_session_max_age(),
            dialog_snapshot_interval_secs: default_dialog_snapshot_interval_secs(),
            dialog_snapshot_ttl_secs: default_dialog_snapshot_ttl_secs(),
            dialog_takeover_enabled: default_dialog_takeover_enabled(),
            dialog_takeover_interval_secs: default_dialog_takeover_interval_secs(),
            dialog_takeover_timeout_secs: default_dialog_takeover_timeout_secs(),
        }
    }
}

/// The `[cluster].peers` entry that IS this node, matched by exact
/// `addr:sip_port` against concrete (non-wildcard) listener addresses.
pub fn match_self_peer_by_listeners<'a>(
    peers: &'a [ClusterPeer],
    local_addr_strs: &[String],
) -> Option<&'a ClusterPeer> {
    peers.iter().find(|p| {
        let peer_sip_addr = format!("{}:{}", p.addr, p.sip_port);
        local_addr_strs.iter().any(|la| la == &peer_sip_addr)
    })
}

/// The `[cluster].peers` entry whose `addr` is one of the host's network
/// interface IPs. Used when listeners are wildcard-bound (`0.0.0.0`/`::`) and
/// report no concrete address, and at early startup before any listener
/// exists (node-identity resolution — see `utils::init_instance_identity`).
pub fn match_self_peer_by_interfaces<'a>(
    peers: &'a [ClusterPeer],
    interface_ips: &std::collections::HashSet<String>,
) -> Option<&'a ClusterPeer> {
    peers.iter().find(|p| interface_ips.contains(&p.addr))
}

pub fn default_session_registry_backend() -> String {
    "db".to_string()
}

pub fn default_session_registry_redis_prefix() -> String {
    crate::call::runtime::DEFAULT_PREFIX.to_string()
}

pub fn default_session_registry_ttl() -> u64 {
    3600
}

pub fn default_session_registry_heartbeat() -> u64 {
    30
}

pub fn default_session_max_age() -> u64 {
    43200
}

pub fn default_dialog_snapshot_interval_secs() -> u64 {
    10
}

pub fn default_dialog_snapshot_ttl_secs() -> u64 {
    90
}

pub fn default_dialog_takeover_enabled() -> bool {
    true
}

pub fn default_dialog_takeover_interval_secs() -> u64 {
    crate::call::runtime::dialog_takeover::DEFAULT_TAKEOVER_INTERVAL_SECS
}

pub fn default_dialog_takeover_timeout_secs() -> u64 {
    crate::call::runtime::dialog_takeover::DEFAULT_TAKEOVER_TIMEOUT_SECS
}

pub fn default_max_audio_download_bytes() -> u64 {
    crate::utils::MAX_AUDIO_DOWNLOAD_BYTES
}

pub fn default_stats_interval() -> u64 {
    5
}

pub fn default_cdr_rollup_interval() -> u64 {
    300
}

pub fn default_allow_tenant_registration() -> bool {
    true
}

pub fn default_locale() -> String {
    "en".to_string()
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct LocaleInfo {
    pub name: String,
    pub native_name: String,
}

pub fn default_locales() -> std::collections::HashMap<String, LocaleInfo> {
    let mut m = std::collections::HashMap::new();
    m.insert(
        "en".to_string(),
        LocaleInfo {
            name: "English".to_string(),
            native_name: "English".to_string(),
        },
    );
    m.insert(
        "zh".to_string(),
        LocaleInfo {
            name: "Chinese".to_string(),
            native_name: "中文".to_string(),
        },
    );
    m.insert(
        "de".to_string(),
        LocaleInfo {
            name: "German".to_string(),
            native_name: "Deutsch".to_string(),
        },
    );
    m
}

pub const GLOBAL_KEY_NAME: &str = "global";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LicenseConfig {
    #[serde(default)]
    pub addons: HashMap<String, String>,
    #[serde(default)]
    pub keys: HashMap<String, String>,
    #[serde(default)]
    pub enforce: bool,
    #[serde(default)]
    pub public_key: Option<String>,
    #[serde(default = "default_true")]
    pub allow_global: bool,
    /// Authorized email for license keys restricted to a specific address.
    /// Sent along with the key during online verification.
    #[serde(default)]
    pub email: Option<String>,
}

impl Default for LicenseConfig {
    fn default() -> Self {
        Self {
            addons: HashMap::new(),
            keys: HashMap::new(),
            enforce: false,
            public_key: None,
            allow_global: true,
            email: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SecurityConfig {
    #[serde(default)]
    pub bans: BanConfig,
    #[serde(default)]
    pub alerts: AlertsConfig,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BanConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_ban_max_failures")]
    pub max_failures: u32,
    #[serde(default = "default_ban_window_secs")]
    pub window_secs: u64,
    #[serde(default = "default_ban_durations")]
    pub ban_durations_secs: Vec<u64>,
    #[serde(default)]
    pub protected_cidrs: Vec<String>,
}

impl Default for BanConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_failures: default_ban_max_failures(),
            window_secs: default_ban_window_secs(),
            ban_durations_secs: default_ban_durations(),
            protected_cidrs: Vec::new(),
        }
    }
}

pub fn default_ban_max_failures() -> u32 {
    5
}

pub fn default_ban_window_secs() -> u64 {
    600
}

pub fn default_ban_durations() -> Vec<u64> {
    vec![3600, 86400, 604800]
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct AlertsConfig {
    #[serde(default)]
    pub webhook_url: Option<String>,
}

impl LicenseConfig {
    pub fn get_license_for_addon(&self, addon_id: &str) -> Option<(String, String)> {
        self.addons.get(addon_id).and_then(|key_name| {
            self.keys
                .get(key_name)
                .map(|key_value| (key_name.clone(), key_value.clone()))
        })
    }

}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ConsoleConfig {
    #[serde(default = "default_console_session_secret")]
    pub session_secret: String,
    #[serde(default = "default_console_base_path")]
    pub base_path: String,
    /// API prefix for REST endpoints (default: "/api")
    /// All REST API endpoints will be prefixed with this path
    #[serde(default = "default_console_api_prefix")]
    pub api_prefix: String,
    #[serde(default)]
    pub allow_registration: bool,
    /// Allow public self-service tenant signup at `/console/register-tenant`.
    /// Requests are queued for platform-administrator review before a tenant
    /// and its first administrator account are created.
    #[serde(default = "default_allow_tenant_registration")]
    pub allow_tenant_registration: bool,
    #[serde(default)]
    pub require_mfa: bool,
    #[serde(default)]
    pub secure_cookie: bool,
    pub alpine_js: Option<String>,
    pub tailwind_js: Option<String>,
    pub chart_js: Option<String>,
    pub jssip_js: Option<String>,
    /// Default locale code, e.g. "en" or "zh"
    #[serde(default = "default_locale")]
    pub locale_default: String,
    /// Supported locales map: code -> LocaleInfo
    #[serde(default = "default_locales")]
    pub locales: std::collections::HashMap<String, LocaleInfo>,
    /// Static files HTTP path prefix (default: "/static")
    pub static_path: Option<String>,
    /// Static API tokens for authenticating to /api endpoints.
    /// Each token has an optional list of scopes (e.g. ["call.control", "recording"]).
    #[serde(default)]
    pub api_tokens: Vec<ApiTokenConfig>,
    /// Database-backed control-plane bootstrap tokens. Each entry is hashed
    /// and seeded into `control_api_token` on startup; existing rows are never
    /// overwritten (a revoked token stays revoked). Replace the placeholder
    /// values before exposing the service in production.
    #[serde(default)]
    pub control_bootstrap_tokens: Vec<ControlBootstrapTokenConfig>,
    /// DEVELOPMENT ONLY. When true, the forgot-password flow renders the
    /// generated reset link on the page (and at debug log level) instead of
    /// leaving delivery to an out-of-band channel such as e-mail. Never enable
    /// on a production instance: anyone who can reach the page could reset any
    /// account whose e-mail address they know.
    #[serde(default)]
    pub expose_reset_link_dev: bool,
    /// Source-address ACL for the console, notably who may reach the
    /// unauthenticated bootstrap that creates the first (superuser) account.
    #[serde(default)]
    pub acl: ConsoleAclConfig,
    /// OIDC identity providers for console login (`[[console.oidc_providers]]`).
    #[serde(default)]
    pub oidc_providers: Vec<OidcProviderConfig>,
    /// SAML 2.0 identity providers for console login
    /// (`[[console.saml_providers]]`).
    #[serde(default)]
    pub saml_providers: Vec<SamlProviderConfig>,
    /// Optional startup bootstrap: ensure a console super user with this
    /// username exists (created only when no matching account exists; an
    /// existing account is never overwritten). Intended for local/lab
    /// configs in the repository `config.toml`; remove the field or use an
    /// `env:`/`file:` reference in production.
    #[serde(default)]
    pub bootstrap_admin_username: Option<String>,
    /// Password for `bootstrap_admin_username` (required when the username
    /// is set). Supports `env:`/`file:` secret references. Only used when
    /// the account is first created.
    #[serde(default)]
    pub bootstrap_admin_password: Option<String>,
    /// Optional email for `bootstrap_admin_username`; defaults to
    /// `<username>@localhost`.
    #[serde(default)]
    pub bootstrap_admin_email: Option<String>,
}

/// Source-address ACL for the console registration endpoints
/// (`[console.acl]`).
///
/// The FIRST console account is created on the unauthenticated `/register`
/// page and automatically becomes the superuser, so by default only loopback
/// sources may bootstrap. `[console.acl] bootstrap` replaces that default
/// with an explicit allow-list (it does not implicitly keep loopback).
#[derive(Debug, Deserialize, Serialize, Clone, Default)]
pub struct ConsoleAclConfig {
    /// Sources allowed to create the first (superuser) account. Supports
    /// exact IPs, CIDR ranges, and "*" (any). Unset = loopback only.
    #[serde(default)]
    pub bootstrap: Option<Vec<String>>,
    /// Optional restriction for the whole `/register` endpoint (bootstrap
    /// and later self-registration alike). Unset = no extra restriction;
    /// the registration policy still governs whether signup is open.
    #[serde(default)]
    pub registration: Option<Vec<String>>,
}

impl ConsoleAclConfig {
    /// Entry match semantics mirror `AmiConfig::is_allowed`: exact address,
    /// CIDR range, or the "*" wildcard.
    fn entry_allows(entry: &str, ip: IpAddr) -> bool {
        let entry = entry.trim();
        entry == "*"
            || entry
                .parse::<IpAddr>()
                .is_ok_and(|allowed| allowed == ip)
            || entry
                .parse::<IpNet>()
                .is_ok_and(|network| network.contains(&ip))
    }

    /// May requests from `ip` create the first (superuser) account? An unset
    /// list means the conservative default: loopback only.
    pub fn bootstrap_allows(&self, ip: IpAddr) -> bool {
        match &self.bootstrap {
            None => ip.is_loopback(),
            Some(entries) => entries.iter().any(|entry| Self::entry_allows(entry, ip)),
        }
    }

    /// May requests from `ip` reach `/register` at all? An unset list adds no
    /// address restriction (the registration policy still governs whether
    /// signup is open); a configured list must match.
    pub fn registration_allows(&self, ip: IpAddr) -> bool {
        match &self.registration {
            None => true,
            Some(entries) => entries.iter().any(|entry| Self::entry_allows(entry, ip)),
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ApiTokenConfig {
    pub token: String,
    #[serde(default)]
    pub scopes: Vec<String>,
}

/// Bootstrap token for the database-backed control plane
/// (`[[console.control_bootstrap_tokens]]`).
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct ControlBootstrapTokenConfig {
    pub token: String,
    pub tenant_id: i64,
    pub name: String,
    pub scopes: Vec<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
    /// Optional display name used when creating a non-platform bootstrap
    /// tenant row on first start. Existing tenant rows are never overwritten.
    #[serde(default)]
    pub tenant_name: Option<String>,
}

impl Default for ConsoleConfig {
    fn default() -> Self {
        Self {
            session_secret: default_console_session_secret(),
            base_path: default_console_base_path(),
            api_prefix: default_console_api_prefix(),
            allow_registration: false,
            allow_tenant_registration: true,
            require_mfa: false,
            secure_cookie: false,
            alpine_js: None,
            tailwind_js: None,
            chart_js: None,
            jssip_js: None,
            locale_default: default_locale(),
            locales: default_locales(),
            static_path: None,
            api_tokens: Vec::new(),
            control_bootstrap_tokens: Vec::new(),
            expose_reset_link_dev: false,
            acl: ConsoleAclConfig::default(),
            oidc_providers: Vec::new(),
            saml_providers: Vec::new(),
            bootstrap_admin_username: None,
            bootstrap_admin_password: None,
            bootstrap_admin_email: None,
        }
    }
}

#[derive(Debug, Deserialize, Clone, Serialize)]
#[serde(tag = "type")]
#[serde(rename_all = "snake_case")]
pub enum UserBackendConfig {
    Memory {
        users: Option<Vec<SipUser>>,
    },
    Http {
        url: String,
        method: Option<String>,
        username_field: Option<String>,
        realm_field: Option<String>,
        request_uri_field: Option<String>,
        headers: Option<HashMap<String, String>>,
        sip_headers: Option<Vec<String>>,
        /// If set, enables one-shot token auth: when the SIP request carries
        /// this header, the token is forwarded to the HTTP service for
        /// immediate validation (skipping the 401/407 Digest challenge).
        token_header: Option<String>,
        /// HTTP request timeout in milliseconds (applies to both token auth
        /// and Digest password lookup). Default: 5000.
        http_timeout_ms: Option<u64>,
        /// Number of retries on HTTP failure. Default: 1.
        http_retry_count: Option<u32>,
        /// Delay between retries in milliseconds. Default: 500.
        http_retry_delay_ms: Option<u64>,
        /// Token cache TTL in seconds. 0 = disabled. Default: 0.
        token_cache_ttl_secs: Option<u64>,
        /// Maximum token cache entries (LRU eviction). Default: 10000.
        token_cache_size: Option<usize>,
    },
    Plain {
        path: String,
    },
    Database {
        url: Option<String>,
        table_name: Option<String>,
        id_column: Option<String>,
        username_column: Option<String>,
        password_column: Option<String>,
        enabled_column: Option<String>,
        realm_column: Option<String>,
    },
    Extension {
        #[serde(default)]
        database_url: Option<String>,
        #[serde(default)]
        ttl: Option<u64>,
    },
}

#[derive(Debug, Deserialize, Clone, Serialize)]
#[serde(tag = "type")]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum LocatorConfig {
    #[default]
    Memory,
    Http {
        url: String,
        method: Option<String>,
        username_field: Option<String>,
        expires_field: Option<String>,
        realm_field: Option<String>,
        headers: Option<HashMap<String, String>>,
    },
    Database {
        url: String,
    },
    Redis {
        url: String,
        #[serde(default)]
        prefix: Option<String>,
        /// Optional floor (seconds) for the Redis key-level safety TTL. The
        /// effective key TTL is derived from the latest binding expiry plus a
        /// 120s margin and is never shorter than this value.
        #[serde(default)]
        ttl_secs: Option<u64>,
    },
}

pub use crate::storage::S3Vendor;

