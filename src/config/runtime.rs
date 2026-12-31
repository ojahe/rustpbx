use super::*;

impl ProxyConfig {
    /// Presence TTL sweep cadence, clamped to a safe range (a too-tight
    /// loop would spin the locator liveness queries; a too-loose one makes
    /// stale publications linger).
    pub fn clamped_presence_sweep_secs(&self) -> u32 {
        self.presence_sweep_secs.unwrap_or(60).clamp(3, 600)
    }

    /// Locator expiry sweep cadence, clamped (the sweep also feeds the
    /// offline reason pipeline — sub-second loops would flood it).
    pub fn clamped_locator_sweep_secs(&self) -> u32 {
        self.locator_sweep_secs.unwrap_or(15).clamp(5, 300)
    }

    /// Subscription expiry ceiling (seconds) for presence/MWI SUBSCRIBE,
    /// floored so a typo'd near-zero value cannot thrash clients with
    /// immediate refresh loops.
    pub fn clamped_max_subscription_expires(&self) -> u32 {
        self.max_subscription_expires.unwrap_or(3600).max(60)
    }

    /// Audio the queue app plays while the caller is **waiting** for an
    /// agent (queued / no agent available / between attempts).
    ///
    /// Priority: `queue_hold_music` > built-in
    /// [`DEFAULT_QUEUE_WAIT_AUDIO`](crate::call::DEFAULT_QUEUE_WAIT_AUDIO)
    /// (an original piano loop shipped with the PBX). The agent-ringback
    /// phase keeps its own sound (`DEFAULT_QUEUE_HOLD_AUDIO`, gated by
    /// `queue_agent_ringback_enabled`), so a caller can tell "I am queued"
    /// (waiting music) from "an agent's phone is ringing" (ringback).
    pub fn queue_wait_music(&self) -> Option<String> {
        Some(
            self.queue_hold_music
                .clone()
                .unwrap_or_else(|| crate::call::DEFAULT_QUEUE_WAIT_AUDIO.to_string()),
        )
    }

    pub fn session_timer_mode(&self) -> SessionTimerMode {
        if !self.session_timer {
            SessionTimerMode::Off
        } else if self.session_timer_always {
            SessionTimerMode::Always
        } else {
            SessionTimerMode::Supported
        }
    }

    /// The SIP realm for constructed URIs: first configured realm, else the
    /// proxy's advertised address.
    pub fn first_realm(&self) -> String {
        self.realms
            .as_ref()
            .and_then(|v| v.first().cloned())
            .unwrap_or_else(|| self.addr.clone())
    }

    pub fn normalize_realm(realm: &str) -> &str {
        let realm = if let Some(pos) = realm.find(':') {
            &realm[..pos]
        } else {
            realm
        };
        if realm.is_empty() || realm == "*" || realm == "127.0.0.1" || realm == "::1" {
            "localhost"
        } else {
            realm
        }
    }

    pub fn select_realm(&self, request_host: &str) -> String {
        let requested = request_host.trim();
        let normalized = ProxyConfig::normalize_realm(requested);
        if let Some(realms) = self.realms.as_ref() {
            if let Some(existing) = realms
                .iter()
                .find(|realm| realm.as_str() == requested || realm.as_str() == normalized)
            {
                return existing.clone();
            }
            if let Some(first) = realms.first()
                && !first.is_empty()
            {
                return first.clone();
            }
        }

        if requested.is_empty() {
            normalized.to_string()
        } else {
            requested.to_string()
        }
    }

    pub fn use_db_config(&self) -> bool {
        self.generated_db
    }

    pub fn generated_root_dir(&self) -> PathBuf {
        let trimmed = self.generated_dir.trim();
        if trimmed.is_empty() {
            return PathBuf::from("./config");
        }
        PathBuf::from(trimmed)
    }

    pub fn generated_trunks_dir(&self) -> PathBuf {
        self.generated_root_dir().join("trunks")
    }

    pub fn generated_routes_dir(&self) -> PathBuf {
        self.generated_root_dir().join("routes")
    }

    pub fn generated_queue_dir(&self) -> PathBuf {
        if let Some(dir) = self
            .queue_dir
            .as_ref()
            .map(|path| path.trim())
            .filter(|path| !path.is_empty())
        {
            PathBuf::from(dir)
        } else {
            self.generated_root_dir().join("queue")
        }
    }

    pub fn generated_ivr_dir(&self) -> PathBuf {
        if let Some(dir) = self
            .ivr_dir
            .as_ref()
            .map(|path| path.trim())
            .filter(|path| !path.is_empty())
        {
            PathBuf::from(dir)
        } else {
            self.generated_root_dir().join("ivr")
        }
    }

    pub fn generated_acl_dir(&self) -> PathBuf {
        self.generated_root_dir().join("acl")
    }

    pub fn generated_cc_dir(&self) -> PathBuf {
        self.generated_root_dir().join("cc")
    }

    pub fn all_udp_ports(&self) -> Vec<u16> {
        let mut ports = self.udp_port.into_iter().collect::<Vec<_>>();
        if let Some(extra) = &self.udp_ports {
            for p in extra {
                if !ports.contains(p) {
                    ports.push(*p);
                }
            }
        }
        ports
    }

    pub fn ensure_recording_defaults(&mut self) -> bool {
        let mut fallback = false;

        if let Some(policy) = self.recording.as_mut() {
            fallback |= policy.ensure_defaults();
        }

        for trunk in self.trunks.values_mut() {
            if let Some(policy) = trunk.recording.as_mut() {
                fallback |= policy.ensure_defaults();
            }
        }
        fallback
    }
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            presence_sweep_secs: None,
            locator_sweep_secs: None,
            ivr_exec_webhook_allow_private_hosts: false,
            acl_rules: Some(vec!["allow all".to_string(), "deny all".to_string()]),
            ua_white_list: Some(vec![]),
            ua_black_list: Some(vec![]),
            ua_block_scanners: default_ua_block_scanners(),
            addr: "0.0.0.0".to_string(),
            session_id_length: default_session_id_length(),
            session_id_header_mode: Default::default(),
            session_id_device_custom_root: false,
            session_id_live_reentry_adopt: true,
            session_id_inherit_callid: default_session_id_inherit_callid(),
            session_id_default_header: None,
            modules: Some(vec![
                "acl".to_string(),
                "auth".to_string(),
                "registrar".to_string(),
                "call".to_string(),
                "presence".to_string(),
            ]),
            useragent: default_useragent(),
            callid_suffix: default_callid_suffix(),
            t1_timer: None,
            t1x64_timer: None,
            ssl_private_key: None,
            ssl_certificate: None,
            tls_ca_certificates: None,
            stream_idle_timeout: None,
            udp_port: Some(5060),
            udp_ports: None,
            tcp_port: None,
            tls_port: None,
            ws_port: None,
            max_concurrency: None,
            registrar_expires: Some(30),
            max_registrar_expires: Some(50),
            max_subscription_expires: Some(3600),
            ensure_user: Some(true),
            enable_latching: true,
            latching_probation_max_packets: default_latching_probation_max_packets(),
            user_backends: default_user_backends(),
            locator: LocatorConfig::default(),
            locator_webhook: None,
            media_proxy: MediaProxyMode::default(),
            audio_profile: None,
            audio_codecs: None,
            frequency_limiter: None,
            realms: Some(vec![]),
            ws_handler: None,
            ami_path: None,
            rwi_path: None,
            ice_servers_path: None,
            http_router: None,
            routes_files: Vec::new(),
            acl_files: Vec::new(),
            routes: None,
            session_timer: true,
            session_timer_always: false,
            session_expires: Some(600),
            support_prack: false,
            rtp_timeout: default_rtp_timeout(),
            session_cmd_channel_capacity: default_session_cmd_channel_capacity(),
            session_state_channel_capacity: default_session_state_channel_capacity(),
            queues: HashMap::new(),
            queues_files: Vec::new(),
            trunks: HashMap::new(),
            trunks_files: Vec::new(),
            queue_dir: None,
            ivr_dir: None,
            ivr_files: Vec::new(),
            ivr_endpoints: HashMap::new(),
            ivr_fallback: None,
            recording: None,
            quality: None,
            generated_dir: default_generated_config_dir(),
            generated_db: false,
            nat_fix: true,
            trust_registered_invite: false,
            addons: None,
            passthrough_failure: true,
            video_codecs: default_video_codecs(),
            dialog_auth_cache: default_dialog_auth_cache(),
            blind_transfer_use_refer: false,
            inbound_refer_in_session: true,
            diversion_headers: false,
            history_info: false,
            refer_replaces_relay: true,
            conference_factory_uri: None,
            conference_empty_timeout_secs: default_conference_empty_timeout_secs(),
            route_originated_calls: false,
            parallel_fork: default_parallel_fork(),
            ring_groups: std::collections::HashMap::new(),
            max_ring_time: None,
            dos_enabled: false,
            dos_max_cps_per_ip: default_dos_max_cps(),
            dos_max_concurrent_per_ip: default_dos_max_concurrent(),
            dos_scan_probe_threshold: default_dos_scan_threshold(),
            dos_scan_block_duration_secs: default_dos_scan_block_secs(),
            trusted_proxies: Vec::new(),
            uri_max_length: default_uri_max_length(),
            uri_reject_malformed: false,
            emergency: None,
            contact_username: None,
            rtc_cname: None,
            jwt_auth: None,
            hold_music: None,
            queue_hold_music: None,
            queue_transfer_prompt_enabled: true,
            queue_comfort_prompt_enabled: true,
            queue_busy_prompt_enabled: true,
            queue_agent_ringback_enabled: false,
            queue_no_answer_prompt_enabled: true,
            voicemail_greeting: None,
            stir_shaken: None,
            siprec: None,
            sip_worker_threads: default_sip_worker_threads(),
            media_worker_threads: default_media_worker_threads(),
            rwi_webhook_worker_threads: default_rwi_webhook_worker_threads(),
            rwi_webhook_channel_size: default_rwi_webhook_channel_size(),
        }
    }
}

impl Default for UserBackendConfig {
    fn default() -> Self {
        Self::Memory { users: None }
    }
}

impl Default for CallRecordConfig {
    fn default() -> Self {
        Self {
            channel_capacity: default_call_record_channel_capacity(),
            batch_size: default_call_record_batch_size(),
            track_queue_latency: false,
            fallback_dir: None,
            storage: CallRecordStorageConfig::Local {
                #[cfg(target_os = "windows")]
                root: "./config/cdr".to_string(),
                #[cfg(not(target_os = "windows"))]
                root: "./config/cdr".to_string(),
            },
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            http_addr: default_config_http_addr(),
            http_gzip: false,
            trust_forward_headers: false,
            https_addr: None,
            ssl_certificate: None,
            ssl_private_key: None,
            log_level: None,
            log_file: None,
            stats_log: None,
            stats_interval: default_stats_interval(),
            cdr_rollup_interval: default_cdr_rollup_interval(),
            log_rotation: String::new(),
            http_access_skip_paths: Vec::new(),
            http_cors_allowed_origins: Vec::new(),
            http_security_headers: true,
            proxy: ProxyConfig::default(),
            callrecord: None,
            ice_servers: None,
            media: None,
            ami: Some(AmiConfig::default()),
            graceful_shutdown: None,
            rolling: Some(RollingConfig::default()),
            external_ip: None,
            auto_external_ip: None,
            sip_external_ip: None,
            auto_sip_external_ip: None,
            local_networks: Vec::new(),
            contact_lan_use_bind: default_contact_lan_use_bind(),
            sip_contact_always_bind: false,
            network_profiles: Vec::new(),
            default_network_profile: None,
            rtp_start_port: default_config_rtp_start_port(),
            rtp_end_port: default_config_rtp_end_port(),
            webrtc_port_start: default_config_webrtc_start_port(),
            webrtc_port_end: default_config_webrtc_end_port(),
            #[cfg(feature = "console")]
            console: None,
            rwi: None,
            database_url: default_database_url(),
            database_pool: DatabasePoolConfig::default(),
            recording: None,
            demo_mode: false,
            instance_id: None,
            storage: None,
            sipflow: None,
            licenses: None,
            #[cfg(feature = "commerce")]
            sso: None,
            addons: HashMap::new(),
            security: None,
            mail: None,
            rwi_webhook: None,
            cluster: None,
            outbound: None,
            campaign: None,
            billing: None,
            ai: None,
            realtime: None,
            cipher: None,
            max_audio_download_bytes: default_max_audio_download_bytes(),
            retention: None,
        }
    }
}

impl Config {
    /// Drain timeout used by signal-triggered graceful shutdowns and by
    /// AMI `/shutdown` calls that omit `timeout_secs`. Section absent →
    /// default 300s; `drain_timeout_secs = 0` → `None` (wait forever).
    pub fn graceful_shutdown_timeout(&self) -> Option<std::time::Duration> {
        match &self.graceful_shutdown {
            Some(c) => c.effective_timeout(),
            None => Some(std::time::Duration::from_secs(300)),
        }
    }

    /// Whether the process should boot already draining (maintenance
    /// hold). See `GracefulShutdownConfig::enabled_at_startup`.
    pub fn start_draining_at_startup(&self) -> bool {
        self.graceful_shutdown
            .as_ref()
            .is_some_and(|c| c.enabled_at_startup)
    }

    pub fn load(path: &str) -> Result<Self, Error> {
        let contents =
            std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("{}: {}", e, path))?;
        let doc: toml::Value = toml::from_str(&contents)?;
        if doc.get("cipher").and_then(|c| c.get("http")).is_some() {
            // The sync loader runs before any async runtime exists (one-shot
            // CLI commands), so the remote cipher cannot serve it. Values
            // stay as envelopes; the async boot path decrypts them.
            tracing::warn!(
                "sync Config::load cannot decrypt [cipher.http] values; \
                 use the async boot path for the server process"
            );
        }
        let mut config: Self = doc.try_into()?;
        if std::env::var("RUSTPBX_DEMO_MODE")
            .map(|v| v == "true" || v == "1")
            .unwrap_or(false)
        {
            config.demo_mode = true;
        }
        config.ensure_recording_defaults();
        crate::config::resolve_config_secrets(&mut config)
            .map_err(|err| anyhow::anyhow!("invalid secret reference: {err}"))?;
        config.validate_proxy_security_sections()?;
        Ok(config)
    }

    pub async fn load_async(path: &str) -> Result<Self, Error> {
        let contents = tokio::fs::read_to_string(path)
            .await
            .map_err(|e| anyhow::anyhow!("{}: {}", e, path))?;
        Self::from_document_async(&contents).await
    }

    /// Parse + deserialize a config document, decrypting `[cipher.http]`
    /// protected values through the config-scoped cipher first. The key
    /// material lives on the remote service, so there is no bootstrap
    /// problem: the section itself stays plaintext.
    pub async fn from_document_async(contents: &str) -> Result<Self, Error> {
        let mut doc: toml::Value = toml::from_str(contents)?;
        let section: Option<CipherConfig> = doc
            .get("cipher")
            .cloned()
            .and_then(|value| value.try_into().ok());
        let handles = rustpbx_crypto::build_from_config(section.as_ref().and_then(|c| c.http.as_ref()))
            .map_err(|e| anyhow::anyhow!("cipher init failed: {e}"))?;
        if section.as_ref().and_then(|c| c.http.as_ref()).is_some() {
            rustpbx_crypto::walk::decode_toml_values(
                handles.config.as_ref(),
                rustpbx_crypto::CipherScope::Config,
                &mut doc,
            )
            .await
            .map_err(|e| anyhow::anyhow!("cipher decrypt of config failed: {e}"))?;
        }
        let mut config: Self = doc.try_into()?;
        if std::env::var("RUSTPBX_DEMO_MODE")
            .map(|v| v == "true" || v == "1")
            .unwrap_or(false)
        {
            config.demo_mode = true;
        }
        config.ensure_recording_defaults();
        crate::config::resolve_config_secrets(&mut config)
            .map_err(|err| anyhow::anyhow!("invalid secret reference: {err}"))?;
        config.validate_proxy_security_sections()?;
        Ok(config)
    }

    /// Validate the optional `[proxy.stir_shaken]`, `[proxy.siprec]` and
    /// `[billing]` sections at boot so misconfigured keys / servers fail fast.
    pub(crate) fn validate_proxy_security_sections(&self) -> Result<(), Error> {
        if let Some(cfg) = self.proxy.stir_shaken.as_ref() {
            cfg.validate()
                .map_err(|err| anyhow::anyhow!("invalid [proxy.stir_shaken]: {err}"))?;
        }
        if let Some(cfg) = self.proxy.siprec.as_ref() {
            cfg.validate()
                .map_err(|err| anyhow::anyhow!("invalid [proxy.siprec]: {err}"))?;
        }
        if let Some(cfg) = self.billing.as_ref().filter(|cfg| cfg.enabled) {
            cfg.validate()
                .map_err(|err| anyhow::anyhow!("invalid [billing]: {err}"))?;
        }
        Ok(())
    }

    pub fn rtp_config(&self) -> RtpConfig {
        let media = self.media.as_ref();
        RtpConfig {
            external_ip: self.external_ip.clone(),
            auto_external_ip: self.auto_external_ip.clone(),
            bind_ip: Some(self.proxy.addr.clone()),
            start_port: self.rtp_start_port,
            end_port: self.rtp_end_port,
            webrtc_start_port: self.webrtc_port_start,
            webrtc_end_port: self.webrtc_port_end,
            // Shared-secret entries are issued on demand for browsers. Avoid
            // caching expiring credentials in the PBX's long-lived RTP config.
            ice_servers: self.ice_servers.as_ref().map(|servers| {
                servers
                    .iter()
                    .filter(|entry| entry.secrete.is_none())
                    .map(|entry| entry.server.clone())
                    .collect()
            }),
            comfort_noise: media
                .map(|m| m.comfort_noise)
                .unwrap_or_else(default_comfort_noise),
            comfort_noise_level_db: media
                .map(|m| m.comfort_noise_level_db)
                .unwrap_or_else(default_comfort_noise_level_db),
            ice_lite: media.map(|m| m.ice_lite).unwrap_or(false),
            relay_ready_timeout_secs: media.and_then(|m| m.relay_ready_timeout_secs),
            stall_detect_secs: media.and_then(|m| m.stall_detect_secs),
            media_trace_interval_secs: media.and_then(|m| m.media_trace_interval_secs),
            quality_stats: media.map(|m| m.quality_stats.clone()).unwrap_or_default(),
            volume_stats: media.map(|m| m.volume_stats.clone()).unwrap_or_default(),
            // The media section may override the platform default; absent →
            // `off` (serde default of `InbandDtmfMode`).
            inband_dtmf: media
                .map(|m| m.inband_dtmf)
                .unwrap_or_default(),
        }
    }

    /// Resolve browser ICE configuration at the current Unix time (seconds).
    /// Static entries are preserved; shared-secret TURN credentials are minted
    /// per request and are not cached in the server-side RTP configuration.
    pub fn browser_ice_servers(&self, now: u64) -> Result<Vec<IceServer>> {
        mint_ice_servers(self.ice_servers.as_deref().unwrap_or(&[]), now)
    }

    pub fn sip_contact_config(&self) -> SipContactConfig {
        SipContactConfig {
            sip_external_ip: self.sip_external_ip.clone(),
            auto_sip_external_ip: self.auto_sip_external_ip.clone(),
            rtp_bind_ip: None,
            local_networks: parse_local_networks(&self.local_networks),
            contact_lan_use_bind: self.contact_lan_use_bind,
            sip_contact_always_bind: self.sip_contact_always_bind,
        }
    }

    /// Build the default network profile from top-level global RTP / SIP
    /// Contact settings. Used when `default_network_profile` is unset (or does
    /// not match any named `[[network_profile]]`).
    pub fn default_network_profile(&self) -> NetworkProfile {
        NetworkProfile {
            id: DEFAULT_NETWORK_PROFILE_ID.to_string(),
            label: Some("Default".to_string()),
            description: Some("Derived from top-level RTP/SIP Contact settings".to_string()),
            external_ip: self.external_ip.clone(),
            auto_external_ip: self.auto_external_ip.clone(),
            sip_external_ip: self.sip_external_ip.clone(),
            auto_sip_external_ip: self.auto_sip_external_ip.clone(),
            local_networks: self.local_networks.clone(),
            contact_lan_use_bind: self.contact_lan_use_bind,
            sip_contact_always_bind: self.sip_contact_always_bind,
            bind_ip: None,
            rtp_start_port: self.rtp_start_port,
            rtp_end_port: self.rtp_end_port,
        }
    }

    /// Resolve the active default network profile: if `default_network_profile`
    /// names a configured `[[network_profile]]`, return it; otherwise build
    /// the default profile from top-level global config.
    pub fn resolved_default_network_profile(&self) -> NetworkProfile {
        self.default_network_profile
            .as_deref()
            .and_then(|id| self.network_profile(id))
            .unwrap_or_else(|| self.default_network_profile())
    }

    pub fn default_network_profile_id(&self) -> String {
        self.default_network_profile
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .unwrap_or(DEFAULT_NETWORK_PROFILE_ID)
            .to_string()
    }

    /// Look up a user-configured named `[[network_profile]]` by id.
    pub fn network_profile(&self, id: &str) -> Option<NetworkProfile> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.network_profiles
            .iter()
            .find(|p| p.id == trimmed)
            .cloned()
    }

    pub fn recorder_path(&self) -> String {
        self.recording
            .as_ref()
            .map(|policy| policy.recorder_path())
            .unwrap_or_else(default_config_recorder_path)
    }

    pub fn ensure_recording_defaults(&mut self) -> bool {
        let mut fallback = false;

        if let Some(policy) = self.recording.as_mut() {
            fallback |= policy.ensure_defaults();
        }

        fallback |= self.proxy.ensure_recording_defaults();

        fallback
    }

    pub fn config_dir(&self) -> std::path::PathBuf {
        self.proxy.generated_root_dir()
    }

    /// Returns the configured static files HTTP path prefix.
    /// Defaults to "/static" when not configured.
    #[cfg(feature = "console")]
    pub fn static_path(&self) -> String {
        self.console
            .as_ref()
            .and_then(|c| c.static_path.clone())
            .unwrap_or_else(|| "/static".to_string())
    }

    /// Returns the configured static files HTTP path prefix.
    /// Defaults to "/static" when the console feature is not compiled.
    #[cfg(not(feature = "console"))]
    pub fn static_path(&self) -> String {
        "/static".to_string()
    }
}

// ===================================================================
// Tests
// ===================================================================

