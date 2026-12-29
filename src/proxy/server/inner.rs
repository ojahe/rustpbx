use super::*;

pub struct SipServerInner {
    pub cancel_token: CancellationToken,
    pub http_client: reqwest::Client,
    pub rtp_config: ArcSwap<RtpConfig>,
    pub sip_contact_config: ArcSwap<SipContactConfig>,
    /// Named `[[network_profile]]` overrides (for trunks and HTTP routes).
    pub network_profiles: ArcSwap<Vec<NetworkProfile>>,
    /// Pre-resolved default network profile: either the named profile selected
    /// by `default_network_profile`, or generated from top-level global config.
    pub default_network_profile: ArcSwap<NetworkProfile>,
    pub media_proxy: ArcSwap<MediaProxyMode>,
    pub proxy_config: ArcSwap<ProxyConfig>,
    pub data_context: Arc<ProxyDataContext>,
    /// Shared routing state (round-robin counters + policy guard) used by the
    /// inbound route path and by app/transfer/RWI-originated legs that opt into
    /// routing via `route_outbound_leg`. `CallModule::new` replaces the initial
    /// value with the one it constructs (which carries the policy guard).
    pub routing_state: Arc<parking_lot::RwLock<Arc<crate::call::RoutingState>>>,
    pub database: Option<DatabaseConnection>,
    pub user_backend: Box<dyn UserBackend>,
    pub auth_backend: Vec<Box<dyn AuthBackend>>,
    pub registration_response_hook: Option<Arc<dyn super::registrar::RegistrationResponseHook>>,
    pub call_router: Option<Box<dyn CallRouter>>,
    pub dialplan_inspectors: Arc<
        parking_lot::RwLock<
            Vec<Arc<crate::proxy::routing::inspector_stack::OrderedDialplanInspector>>,
        >,
    >,
    pub locator: Arc<Box<dyn Locator>>,
    pub callrecord_sender: Arc<arc_swap::ArcSwapOption<CallRecordSender>>,
    pub callrecord_overflow: Option<Arc<dyn CallRecordOverflowHandler>>,
    pub endpoint: Endpoint,
    /// Startup-only snapshot of this node's listener addresses (host
    /// pre-formatted, port as `u16`), captured after every transport is bound
    /// but before any remote connection can exist. `Endpoint::get_addrs()`
    /// also mixes in every tracked remote connection — including the
    /// ever-growing WS/UDP peer cache — so hot-path checks such as
    /// `is_same_realm` must compare against this snapshot instead; otherwise
    /// each call clones and stringifies thousands of remote addresses.
    pub local_listen_addrs: Vec<(String, Option<u16>)>,
    pub dialog_layer: Arc<DialogLayer>,
    pub create_route_invites: Vec<FnCreateRouteInvite>,
    pub ignore_out_of_dialog_request: bool,
    pub locator_events: Option<LocatorEventSender>,
    pub locator_event_lock: LocatorEventLock,
    /// Top-level realtime presets, snapshotted when each call session is created.
    pub realtime_presets: ArcSwap<Option<Vec<crate::config::RealtimePreset>>>,
    pub sipflow_config: Arc<arc_swap::ArcSwap<Option<SipFlowConfig>>>,
    pub recording_policy: Arc<arc_swap::ArcSwap<Option<RecordingPolicy>>>,
    pub sip_flow: Option<SipFlow>,
    pub active_call_registry: Arc<ActiveProxyCallRegistry>,
    /// Relayed REFER (REFER-Replaces chain) replacements still awaited:
    /// keyed by the REPLACED dialog's bare Call-ID, armed when the REFER is
    /// relayed to the transferee UA and consumed when the replacement
    /// INVITE(Replaces) arrives. A final 2xx NOTIFY whose entry is still
    /// present means the UA reported success WITHOUT the replacement ever
    /// materializing here (observed: sipbot accepts the REFER and NOTIFYs
    /// 200 vacuously) — the transfer must fall back to the transfer room
    /// instead of tearing down both original dialogs and killing the media.
    pub(crate) relayed_refer_replacements:
        parking_lot::Mutex<HashMap<String, std::time::Instant>>,
    pub frequency_limiter: Option<Arc<dyn FrequencyLimiter>>,
    pub call_record_hooks: Arc<Vec<Box<dyn crate::callrecord::CallRecordHook>>>,
    pub runnings_tx: Arc<AtomicUsize>,
    pub storage: Option<crate::storage::Storage>,
    /// Top-level `[mail]` config (voicemail email delivery, alerts).
    pub mail: Option<crate::mail::MailConfig>,
    pub presence_manager: Arc<PresenceManager>,
    pub addon_registry: Option<Arc<crate::addons::registry::AddonRegistry>>,
    pub bans: Option<Arc<crate::security::BanStore>>,
    pub rwi_gateway: Option<crate::rwi::RwiGatewayRef>,
    /// IVR step trace collector (set by IVR Editor addon, accessed by StepIvrApp).
    pub ivr_trace: Option<Arc<crate::call::app::ivr::trace::IvrTraceCollector>>,
    pub tls_listener: Option<rsipstack::transport::TlsListenerConnection>,
    /// Every transport connection bound at startup (UDP sockets, TCP/TLS/WS
    /// listeners). The rolling handover closes them (cancel token + remove
    /// from the transport layer) without touching the media runtime.
    /// Empty outside rolling builds.
    pub bound_transports: std::sync::Mutex<Vec<SipConnection>>,
    pub conference_manager: Arc<crate::call::runtime::ConferenceManager>,
    pub conference_server: Arc<crate::call::runtime::ConferenceServer>,
    pub agent_registry: Option<Arc<dyn crate::call::app::agent_registry::AgentRegistry>>,
    /// Optional hook for enriching resolved agent locations before dialing (e.g. injecting
    /// CC / CRM headers for screen-pop).  Registered by the cc addon via proxy_server_hook.
    pub queue_location_enricher: Option<Arc<dyn crate::proxy::call::QueueLocationEnricher>>,
    /// CC quick-route feature-code resolver (`*81<sg-id>` / `*82<ivr-name>` /
    /// `*83<room-id>` → internal transfer targets). Consulted by the
    /// inbound-REFER hand-off.
    pub quick_route_resolver:
        Option<Arc<dyn crate::proxy::call::QuickRouteResolver>>,
    /// Subscribers for REFER NOTIFY events from SipSession.
    pub transfer_notify_subscribers:
        Arc<tokio::sync::Mutex<Vec<crate::call::domain::ReferNotifyTx>>>,
    /// Cluster event hub for local event dispatch to addon handlers.
    pub cluster_event_hub: Option<Arc<ClusterEventHub>>,
    /// SIP peer IPs for cluster auth bypass.
    pub cluster_peer_ips: Vec<IpAddr>,
    /// Full `[cluster].peers` entries (addr/sip_port/ami_port) for AMI forwards.
    pub cluster_peers: Vec<crate::config::ClusterPeer>,
    /// Cluster self address resolved from `[cluster].peers` at startup by matching
    /// the local endpoint listener against peer `addr:sip_port` entries. Used as
    /// the `home_proxy` stamped on registrations so cluster peers route INVITEs to
    /// this node's cluster-internal (reachable) address rather than a NAT/external
    /// address. `None` in single-node mode (no `[cluster]` peers), falling back to
    /// `default_contact_uri()`.
    pub cluster_self_addr: Option<SipAddr>,
    /// Cluster-wide session location registry (which node owns which call).
    /// Backend selected by `[cluster].session_registry_backend`; no-op when
    /// cluster is not configured.
    pub session_registry: crate::call::runtime::SessionRegistryRef,
    /// Keeps the owning node's sessions alive (single batch update per tick).
    /// Mutex-wrapped so the rolling handover can stop the heartbeat without
    /// owning the server struct (`RollingRuntime::begin_handover`).
    pub session_registry_heartbeat:
        std::sync::Mutex<Option<crate::call::runtime::NodeHeartbeat>>,
    /// Shared store for cluster dialog snapshots (cross-node failover
    /// Stage A). No-op when cluster is unconfigured or snapshots disabled.
    pub dialog_snapshot_store: Arc<dyn crate::call::runtime::DialogSnapshotStore>,
    /// Observability counters for snapshot publishing / takeover bookkeeping.
    pub dialog_snapshot_metrics: Arc<crate::call::runtime::DialogSnapshotMetrics>,
    /// Background publisher writing local call snapshots and pruning stale
    /// rows; stopped when the server inner drops.
    pub dialog_snapshot_publisher:
        std::sync::Mutex<Option<crate::call::runtime::DialogSnapshotPublisher>>,
    /// Cross-node takeover watcher (failover Stage B/C): restores calls of
    /// dead/draining nodes, or finalizes them `node_lost`; stopped when the
    /// server inner drops.
    pub dialog_takeover_watcher:
        std::sync::Mutex<Option<crate::call::runtime::DialogTakeoverWatcher>>,
    /// Trunk health check states (populated by trunk_health background loop).
    pub trunk_health: Option<crate::proxy::trunk_health::HealthStateMap>,
    /// Session lifecycle hooks (connected, held, unheld, ended).
    pub session_hooks: Arc<Vec<Arc<dyn crate::proxy::proxy_call::session_hooks::CallSessionHook>>>,
    /// Resolved contact username (from config or random hex).
    pub contact_username: String,
    /// Resolved CNAME for SDP ssrc attributes (from config or random hex).
    pub rtc_cname: String,
    /// Live emergency routing config, shared with `EmergencyInspector` so a
    /// hot-reload updates the numbers/trunk without restarting.
    pub emergency_config: ArcSwap<Option<crate::config::EmergencyConfig>>,
    /// Last applied `[rwi_webhook]` snapshot; `reload_proxy_config` compares
    /// against it to decide whether the webhook handler must be restarted.
    pub rwi_webhook_config: ArcSwap<Option<crate::config::LocatorWebhookConfig>>,
}

impl Drop for SipServerInner {
    fn drop(&mut self) {
        self.cancel_token.cancel();
        info!("SipServerInner dropped");
    }
}

impl SipServerInner {
    /// Re-read `routing_stack.toml` and refresh inspector priority/enabled/eval_mode.
    pub fn reapply_routing_stack_inspectors(&self, config: &crate::config::Config) {
        let file = crate::proxy::routing::stack::load_routing_stack_file(config);
        let mut entries = self.dialplan_inspectors.write();
        for entry in entries.iter_mut() {
            if let Some(entry) = Arc::get_mut(entry) {
                crate::proxy::routing::stack::apply_overrides_to_inspector_meta(
                    &entry.id,
                    &mut entry.enabled,
                    &mut entry.priority,
                    &mut entry.eval_mode,
                    &file,
                );
            }
        }
        crate::proxy::routing::inspector_stack::sort_inspector_entries(entries.as_mut_slice());
    }

    pub fn default_contact_uri(&self) -> Option<rsipstack::sip::Uri> {
        self.contact_uri_for_transport(Transport::Udp, None)
    }

    /// Build a Contact URI using configured listener ports and platform network policy.
    pub fn contact_uri_for_transport(
        &self,
        transport: Transport,
        destination: Option<IpAddr>,
    ) -> Option<rsipstack::sip::Uri> {
        self.contact_uri_for_transport_with_sip_contact(transport, destination, None)
    }

    pub fn contact_uri_for_transport_with_sip_contact(
        &self,
        transport: Transport,
        destination: Option<IpAddr>,
        sip_contact: Option<&SipContactConfig>,
    ) -> Option<rsipstack::sip::Uri> {
        self.contact_uri_for_transport_with_network(transport, destination, sip_contact, None)
    }

    pub fn contact_uri_for_transport_with_network(
        &self,
        transport: Transport,
        destination: Option<IpAddr>,
        sip_contact: Option<&SipContactConfig>,
        rtp_external_ip: Option<&str>,
    ) -> Option<rsipstack::sip::Uri> {
        let proxy = self.proxy_config.load();
        let global_contact = self.sip_contact_config.load();
        let mut contact = sip_contact
            .cloned()
            .unwrap_or_else(|| global_contact.as_ref().clone());
        // An RTP-only profile (no sip_external_ip) must not clobber an
        // explicitly configured global sip_external_ip with its RTP address.
        if contact
            .sip_external_ip
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            contact.sip_external_ip = global_contact.sip_external_ip.clone();
        }
        let rtp = self.rtp_config.load();
        let effective_rtp_ext = rtp_external_ip.or(rtp.external_ip.as_deref());
        let sip_addr = super::sip_contact::build_contact_sip_addr(
            &proxy,
            &contact,
            effective_rtp_ext,
            transport,
            destination,
        )?;
        Some(build_contact_uri(
            &self.contact_username,
            &sip_addr,
            Some(transport),
        ))
    }

    /// Build a Contact URI for a response to an inbound SIP transaction.
    ///
    /// The incoming peer address selects LAN/WAN Contact advertisement.
    pub fn contact_uri_for_transaction(&self, tx: &Transaction) -> Option<rsipstack::sip::Uri> {
        self.contact_uri_for_transaction_with_network(tx, None, None)
    }

    /// Build a Contact URI for a response to an inbound SIP transaction using
    /// the caller leg's resolved SIP Contact policy and RTP external IP (falling
    /// back to server defaults when unset).
    pub fn contact_uri_for_transaction_with_network(
        &self,
        tx: &Transaction,
        sip_contact: Option<&SipContactConfig>,
        rtp_external_ip: Option<&str>,
    ) -> Option<rsipstack::sip::Uri> {
        let connection = tx.connection.as_ref()?;

        // The HTTP WebSocket adapter stores the remote client's address.
        // Use the default listener Contact for this adapter.
        if matches!(connection, SipConnection::Channel(_)) {
            return None;
        }

        let transport = connection.transport();
        let peer_ip = connection.get_remote_addr()
            .and_then(|addr| super::sip_contact::ip_from_sip_host(&addr.addr.host.to_string()));
        self.contact_uri_for_transport_with_network(
            transport,
            peer_ip,
            sip_contact,
            rtp_external_ip,
        )
    }

    /// Contact URI for an outbound leg toward `target`.
    pub fn contact_uri_for_location(
        &self,
        target: &crate::call::Location,
    ) -> Option<rsipstack::sip::Uri> {
        self.contact_uri_for_location_with_network(target, None, None)
    }

    pub fn contact_uri_for_location_with_sip_contact(
        &self,
        target: &crate::call::Location,
        sip_contact: Option<&SipContactConfig>,
    ) -> Option<rsipstack::sip::Uri> {
        self.contact_uri_for_location_with_network(target, sip_contact, None)
    }

    pub fn contact_uri_for_location_with_network(
        &self,
        target: &crate::call::Location,
        sip_contact: Option<&SipContactConfig>,
        rtp_external_ip: Option<&str>,
    ) -> Option<rsipstack::sip::Uri> {
        self.contact_uri_for_location_with_network_for_hop(
            target,
            false,
            sip_contact,
            rtp_external_ip,
        )
    }

    pub fn contact_uri_for_location_with_network_for_hop(
        &self,
        target: &crate::call::Location,
        route_via_home_proxy: bool,
        sip_contact: Option<&SipContactConfig>,
        rtp_external_ip: Option<&str>,
    ) -> Option<rsipstack::sip::Uri> {
        let transport = if route_via_home_proxy {
            target
                .home_proxy
                .as_ref()
                .and_then(|hp| hp.r#type)
                .or_else(|| target.destination.as_ref().and_then(|d| d.r#type))
        } else {
            target.destination.as_ref().and_then(|d| d.r#type)
        }
        .unwrap_or(Transport::Udp);
        // The HTTP WebSocket adapter uses the default UDP listener Contact.
        // This does not change the destination or the WebSocket connection.
        let transport = if matches!(transport, Transport::Ws | Transport::Wss)
            && self.proxy_config.load().ws_port.is_none()
        {
            Transport::Udp
        } else {
            transport
        };
        let destination =
            super::sip_contact::destination_ip_from_location(target, route_via_home_proxy);
        self.contact_uri_for_transport_with_network(
            transport,
            destination,
            sip_contact,
            rtp_external_ip,
        )
    }

    pub fn callrecord_sender(&self) -> Option<CallRecordSender> {
        self.callrecord_sender.load().as_deref().cloned()
    }

    pub fn network_profile(&self, id: &str) -> Option<NetworkProfile> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.network_profiles
            .load()
            .iter()
            .find(|p| p.id == trimmed)
            .cloned()
    }

    pub fn default_network_profile(&self) -> NetworkProfile {
        self.default_network_profile.load().as_ref().clone()
    }

    /// Resolve a `NetworkProfile` by optional `profile_id` (falling back to
    /// `default_network_profile()`), then apply any explicit `external_ip` /
    /// `bind_ip` overrides directly onto the profile.
    pub fn resolve_network_profile(
        &self,
        profile_id: Option<&str>,
        external_ip: Option<&str>,
        bind_ip: Option<&str>,
    ) -> NetworkProfile {
        let mut profile = profile_id
            .and_then(|id| self.network_profile(id))
            .unwrap_or_else(|| self.default_network_profile());
        if let Some(ip) = external_ip {
            profile.external_ip = Some(ip.to_string());
        }
        if let Some(ip) = bind_ip {
            profile.bind_ip = Some(ip.to_string());
        }
        profile
    }

    /// Resolve the `NetworkProfile` for a named trunk (trunk's `profile` or
    /// `default_network_profile()`, plus any trunk `external_ip`/`bind_ip`
    /// overrides).
    pub fn network_profile_for_trunk(&self, trunk_name: &str) -> NetworkProfile {
        match self.data_context.get_trunk(trunk_name) {
            Some(trunk) => self.resolve_network_profile(
                trunk.profile.as_deref(),
                trunk.external_ip.as_deref(),
                trunk.bind_ip.as_deref(),
            ),
            None => self.default_network_profile(),
        }
    }

    /// Resolve RTP/SDP network settings (`MediaNetworkConfig`) directly from a
    /// `NetworkProfile` without constructing a full `MediaConfig`.
    pub fn media_network_for_profile(
        &self,
        profile: &NetworkProfile,
    ) -> crate::call::MediaNetworkConfig {
        let proxy_bind = self.proxy_config.load().addr.clone();
        let rtp_cfg = self.rtp_config.load();
        let external_ip = profile.external_ip.clone().or_else(|| {
            profile
                .auto_external_ip
                .is_some()
                .then(|| rtp_cfg.external_ip.clone())
                .flatten()
        });
        let bind_ip = Some(
            profile
                .effective_bind_ip(&proxy_bind, rtp_cfg.bind_ip.as_deref())
                .to_string(),
        );
        crate::call::MediaNetworkConfig {
            external_ip,
            bind_ip,
            rtp_start_port: profile.rtp_start_port.or(rtp_cfg.start_port),
            rtp_end_port: profile.rtp_end_port.or(rtp_cfg.end_port),
        }
    }

    pub fn apply_network_profile_to_media(
        &self,
        profile: &NetworkProfile,
        media: &mut crate::call::MediaConfig,
    ) {
        let net = self.media_network_for_profile(profile);
        media.external_ip = net.external_ip;
        media.bind_ip = net.bind_ip;
        if let Some(start) = profile.rtp_start_port {
            media.rtp_start_port = Some(start);
        }
        if let Some(end) = profile.rtp_end_port {
            media.rtp_end_port = Some(end);
        }
        media.sip_contact = Some(profile.sip_contact_config());
    }

    pub fn default_media_config(&self) -> MediaConfig {
        let rtp = self.rtp_config.load();
        let media_proxy = **self.media_proxy.load();
        let proxy_config = self.proxy_config.load();
        let mut media = MediaConfig::new()
            .with_proxy_mode(media_proxy)
            .with_external_ip(rtp.external_ip.clone())
            .with_bind_ip(rtp.bind_ip.clone())
            .with_rtp_start_port(rtp.start_port)
            .with_rtp_end_port(rtp.end_port)
            .with_webrtc_start_port(rtp.webrtc_start_port)
            .with_webrtc_end_port(rtp.webrtc_end_port)
            .with_ice_servers(rtp.ice_servers.clone())
            .with_enable_latching(proxy_config.enable_latching)
            .with_probation_max_packets(proxy_config.latching_probation_max_packets)
            .with_comfort_noise(rtp.comfort_noise, rtp.comfort_noise_level_db)
            .with_ice_lite(rtp.ice_lite)
            .with_relay_ready_timeout_secs(rtp.relay_ready_timeout_secs)
            .with_stall_detect_secs(rtp.stall_detect_secs)
            .with_media_trace_interval_secs(rtp.media_trace_interval_secs)
            .with_quality_stats(rtp.quality_stats.clone())
            .with_volume_stats(rtp.volume_stats.clone())
            .with_inband_dtmf(rtp.inband_dtmf);
        let profile = self.default_network_profile();
        self.apply_network_profile_to_media(&profile, &mut media);
        media
    }

    /// Hot-reload the full `[proxy]` section plus related platform settings
    /// from the on-disk configuration. The live `ProxyConfig` snapshot is
    /// swapped atomically so all per-request / per-call reads (`rtp_timeout`,
    /// dos settings, session timers, realms, codecs, latching, etc.) observe
    /// the new values on the next request/call. Existing in-flight calls keep
    /// the config they were created with. `data_context` is re-synced so trunk,
    /// route and ACL reloads also see the updated config.
    pub async fn reload_proxy_config(&self, config_path: &str) -> Result<String> {
        let config = crate::config::Config::load_async(config_path)
            .await
            .map_err(|e| anyhow!("Failed to load config: {e}"))?;

        let mut new_proxy = config.proxy.clone();
        if new_proxy.recording.is_none() {
            new_proxy.recording = config.recording.clone();
        }
        new_proxy.ensure_recording_defaults();

        let old_proxy = self.proxy_config.load();
        let new_arc = Arc::new(new_proxy.clone());

        // Atomically swap the live proxy config.
        self.proxy_config.store(new_arc.clone());

        // Keep data_context in sync so trunk/route/ACL reloads reuse the
        // updated config (generated dirs, use_db_config, etc.).
        self.data_context.update_config(new_arc.clone());

        // Propagate the platform-level ArcSwap fields that are also derived
        // from the top-level config sections.
        let mut new_rtp = config.rtp_config();
        if new_rtp.external_ip.is_none() {
            if let Some(ref url) = new_rtp.auto_external_ip {
                if let Ok(ip) = crate::auto_external_ip::detect_external_ip(url).await {
                    tracing::info!(ip = %ip, url = %url, "auto_external_ip detected on proxy reload");
                    new_rtp.external_ip = Some(ip.to_string());
                }
            }
        }
        let mut new_sip_contact = config.sip_contact_config();
        if new_sip_contact.sip_external_ip.is_none() {
            if let Some(ref url) = new_sip_contact.auto_sip_external_ip {
                if let Ok(ip) = crate::auto_external_ip::detect_external_ip(url).await {
                    tracing::info!(ip = %ip, url = %url, "auto_sip_external_ip detected on proxy reload");
                    new_sip_contact.sip_external_ip = Some(ip.to_string());
                }
            }
        }
        let new_profiles = config.network_profiles.clone();
        let new_default_profile = resolve_default_network_profile(
            &new_profiles,
            config.default_network_profile.as_deref(),
            &new_rtp,
            &new_sip_contact,
        );
        self.rtp_config.store(Arc::new(new_rtp));
        self.sip_contact_config.store(Arc::new(new_sip_contact));
        self.network_profiles.store(Arc::new(new_profiles.clone()));
        self.default_network_profile
            .store(Arc::new(new_default_profile.clone()));
        self.data_context.trunk_registrar().set_network_profiles(
            new_profiles, new_default_profile, config.proxy.clone(),
        );
        self.data_context.trunk_registrar().reconcile(&self.data_context.trunks_snapshot()).await;
        self.media_proxy.store(Arc::new(config.proxy.media_proxy));
        self.recording_policy
            .store(Arc::new(new_proxy.recording.clone()));
        self.emergency_config
            .store(Arc::new(new_proxy.emergency.clone()));

        // Push the new emergency config into the shared inspector so existing
        // inspections observe the updated numbers/trunk immediately.
        for entry in self.dialplan_inspectors.read().iter() {
            if let Some(emg) = entry.inspector.as_any()
                && let Some(inspector) =
                    emg.downcast_ref::<crate::proxy::emergency::EmergencyInspector>()
            {
                inspector.reload_from(&new_proxy);
            }
        }

        let mut parts: Vec<String> = Vec::new();
        if self.realtime_presets.load().as_ref() != &config.realtime {
            self.realtime_presets.store(Arc::new(config.realtime.clone()));
            parts.push("realtime".to_string());
        }
        let old = &old_proxy;
        if old.rtp_timeout != new_proxy.rtp_timeout {
            parts.push("rtp_timeout".to_string());
        }
        if old.realms != new_proxy.realms {
            parts.push("realms".to_string());
        }
        if old.registrar_expires != new_proxy.registrar_expires
            || old.max_registrar_expires != new_proxy.max_registrar_expires
        {
            parts.push("registrar_expires".to_string());
        }
        if old.dos_enabled != new_proxy.dos_enabled
            || old.dos_max_cps_per_ip != new_proxy.dos_max_cps_per_ip
            || old.dos_max_concurrent_per_ip != new_proxy.dos_max_concurrent_per_ip
            || old.dos_scan_probe_threshold != new_proxy.dos_scan_probe_threshold
            || old.dos_scan_block_duration_secs != new_proxy.dos_scan_block_duration_secs
        {
            parts.push("dos".to_string());
        }
        if old.session_timer != new_proxy.session_timer
            || old.session_timer_always != new_proxy.session_timer_always
            || old.session_expires != new_proxy.session_expires
        {
            parts.push("session_timer".to_string());
        }
        if old.audio_codecs != new_proxy.audio_codecs
            || old.video_codecs != new_proxy.video_codecs
            || format!("{:?}", old.audio_profile) != format!("{:?}", new_proxy.audio_profile)
        {
            parts.push("audio/video codecs".to_string());
        }
        if old.enable_latching != new_proxy.enable_latching
            || old.latching_probation_max_packets != new_proxy.latching_probation_max_packets
        {
            parts.push("latching".to_string());
        }
        if old.max_concurrency != new_proxy.max_concurrency {
            parts.push("max_concurrency".to_string());
        }
        if old.hold_music != new_proxy.hold_music {
            parts.push("hold_music".to_string());
        }
        if old.queue_hold_music != new_proxy.queue_hold_music {
            parts.push("queue_hold_music".to_string());
        }
        if old.queue_transfer_prompt_enabled != new_proxy.queue_transfer_prompt_enabled {
            parts.push("queue_transfer_prompt_enabled".to_string());
        }
        if old.queue_comfort_prompt_enabled != new_proxy.queue_comfort_prompt_enabled {
            parts.push("queue_comfort_prompt_enabled".to_string());
        }
        if old.queue_busy_prompt_enabled != new_proxy.queue_busy_prompt_enabled {
            parts.push("queue_busy_prompt_enabled".to_string());
        }
        if old.queue_agent_ringback_enabled != new_proxy.queue_agent_ringback_enabled {
            parts.push("queue_agent_ringback_enabled".to_string());
        }
        if old.queue_no_answer_prompt_enabled != new_proxy.queue_no_answer_prompt_enabled {
            parts.push("queue_no_answer_prompt_enabled".to_string());
        }
        if old.voicemail_greeting != new_proxy.voicemail_greeting {
            parts.push("voicemail_greeting".to_string());
        }
        if old.parallel_fork != new_proxy.parallel_fork
            || old.passthrough_failure != new_proxy.passthrough_failure
        {
            parts.push("routing".to_string());
        }
        if old.max_ring_time != new_proxy.max_ring_time {
            parts.push("max_ring_time".to_string());
        }
        if old.quality != new_proxy.quality {
            parts.push("quality".to_string());
        }
        if format!("{:?}", old.locator_webhook) != format!("{:?}", new_proxy.locator_webhook) {
            parts.push("locator_webhook".to_string());
        }
        if format!("{:?}", old.jwt_auth) != format!("{:?}", new_proxy.jwt_auth) {
            parts.push("jwt_auth".to_string());
        }
        if format!("{:?}", old.user_backends) != format!("{:?}", new_proxy.user_backends) {
            parts.push("user_backends".to_string());
        }
        if format!("{:?}", old.http_router) != format!("{:?}", new_proxy.http_router) {
            parts.push("http_router".to_string());
        }
        if old.ua_white_list != new_proxy.ua_white_list
            || old.ua_black_list != new_proxy.ua_black_list
            || old.ua_block_scanners != new_proxy.ua_block_scanners
            || old.trusted_proxies != new_proxy.trusted_proxies
            || old.uri_max_length != new_proxy.uri_max_length
            || old.uri_reject_malformed != new_proxy.uri_reject_malformed
        {
            parts.push("acl/uri".to_string());
        }
        if format!("{:?}", old.emergency) != format!("{:?}", new_proxy.emergency) {
            parts.push("emergency".to_string());
        }
        if old.blind_transfer_use_refer != new_proxy.blind_transfer_use_refer {
            parts.push("transfer".to_string());
        }
        if old.session_cmd_channel_capacity != new_proxy.session_cmd_channel_capacity
            || old.session_state_channel_capacity != new_proxy.session_state_channel_capacity
        {
            parts.push("session channel capacity".to_string());
        }

        // Restart the RWI webhook handler when `[rwi_webhook]` changed so the
        // new url/headers/event filter take effect without a process restart.
        // The previous handler drains buffered events and exits once its
        // sender is replaced. When the gateway itself doesn't exist yet (no
        // `[rwi]` and previously no `[rwi_webhook]`), a restart is required to
        // create it.
        if format!("{:?}", self.rwi_webhook_config.load().as_ref())
            != format!("{:?}", config.rwi_webhook.as_ref())
        {
            match self.rwi_gateway.as_ref() {
                Some(gateway) => {
                    crate::rwi::webhook::restart_rwi_webhook_handler(
                        gateway,
                        config.rwi_webhook.clone(),
                    );
                    parts.push("rwi_webhook".to_string());
                }
                None if config.rwi_webhook.is_some() => {
                    parts.push("rwi_webhook (restart required)".to_string());
                }
                _ => {}
            }
            self.rwi_webhook_config
                .store(Arc::new(config.rwi_webhook.clone()));
        }

        if parts.is_empty() {
            Ok("Proxy config reloaded (no changes detected)".to_string())
        } else {
            tracing::info!(changed = %parts.join(", "), "Proxy config hot-reloaded");
            Ok(format!("Proxy config applied: {}", parts.join(", ")))
        }
    }

    /// Hot-reload recording policy from the on-disk configuration. New calls
    /// will use the updated policy immediately; existing calls are unaffected.
    pub async fn reload_recording_settings(&self, config_path: &str) -> Result<String> {
        let config = crate::config::Config::load_async(config_path)
            .await
            .map_err(|e| anyhow!("Failed to load config: {e}"))?;

        let new_policy = config.proxy.recording.or(config.recording);

        self.recording_policy.store(Arc::new(new_policy.clone()));

        if let Some(ref policy) = new_policy {
            if policy.enabled.unwrap_or(false) {
                Ok(format!(
                    "Recording policy applied (enabled, type={})",
                    policy
                        .recording_type
                        .as_ref()
                        .map(|t| format!("{t:?}"))
                        .unwrap_or_else(|| "default".to_string())
                ))
            } else {
                Ok("Recording policy applied (disabled)".to_string())
            }
        } else {
            Ok("Recording policy cleared".to_string())
        }
    }
    pub async fn reload_sipflow(&self, config_path: &str) -> Result<String> {
        let config = crate::config::Config::load_async(config_path)
            .await
            .map_err(|e| anyhow!("Failed to load config: {e}"))?;

        let old_mode = self
            .sipflow_config
            .load()
            .as_ref()
            .as_ref()
            .map(|c| match c {
                crate::config::SipFlowConfig::Local { .. } => "local",
                crate::config::SipFlowConfig::Remote { .. } => "remote",
            })
            .unwrap_or("none");

        if let Some(ref new_cfg) = config.sipflow {
            let new_backend =
                crate::sipflow::backend::create_backend(new_cfg, self.cancel_token.clone())
                    .await
                    .map_err(|e| anyhow!("Failed to create SipFlow backend: {e}"))?;
            let new_mode = match new_cfg {
                crate::config::SipFlowConfig::Local { .. } => "local",
                crate::config::SipFlowConfig::Remote { .. } => "remote",
            };

            if let Some(ref sf) = self.sip_flow {
                sf.swap_backend(new_backend);
            }
            self.sipflow_config.store(Arc::new(Some(new_cfg.clone())));

            tracing::info!(old_mode, new_mode, "SipFlow backend hot-reloaded");
            Ok(format!(
                "SipFlow backend hot-reloaded: {old_mode} → {new_mode}"
            ))
        } else {
            if let Some(ref sf) = self.sip_flow {
                sf.clear_backend();
            }
            self.sipflow_config.store(Arc::new(None));

            tracing::info!(old_mode, "SipFlow backend removed (disabled)");
            Ok(format!("SipFlow disabled (was {old_mode})"))
        }
    }

    pub async fn is_same_realm(&self, callee_realm: &str) -> bool {
        let (host, port) = if let Some(pos) = callee_realm.find(':') {
            (
                &callee_realm[..pos],
                callee_realm[pos + 1..].parse::<u16>().ok(),
            )
        } else {
            (callee_realm, None)
        };

        let proxy_config = self.proxy_config.load();
        let is_my_port = |p: u16| {
            proxy_config.udp_port == Some(p)
                || proxy_config.tcp_port == Some(p)
                || proxy_config.tls_port == Some(p)
                || proxy_config.ws_port == Some(p)
        };

        match host {
            "localhost" | "127.0.0.1" | "::1" => port.map(is_my_port).unwrap_or(true),
            _ => {
                if let Some(external_ip) = self.rtp_config.load().external_ip.as_ref()
                    && external_ip == host
                {
                    return port.map(is_my_port).unwrap_or(true);
                }
                if let Some(realms) = proxy_config.realms.as_ref() {
                    for item in realms {
                        if item == callee_realm {
                            return true;
                        }
                        if item == host {
                            return port.map(is_my_port).unwrap_or(true);
                        }
                    }
                }
                let realms_empty = proxy_config.realms.as_ref().map_or(true, |v| v.is_empty());
                if Self::realm_matches_listen_addrs(
                    host,
                    port,
                    &self.local_listen_addrs,
                    realms_empty,
                ) {
                    return true;
                }
                self.user_backend.is_same_realm(callee_realm).await
            }
        }
    }

    /// Compare a callee `host:port` realm against the startup listener
    /// snapshot (`local_listen_addrs`). Pure function of its inputs so the
    /// matching rules stay unit-testable; mirrors the previous
    /// `Endpoint::get_addrs()` comparison exactly, minus the remote
    /// connection addresses that must never be consulted: remote peers
    /// (trunk gateways, NAT'd UAs) leaking into this check used to make
    /// external realms look "same realm" and blackhole their calls.
    pub(crate) fn realm_matches_listen_addrs(
        host: &str,
        port: Option<u16>,
        listen_addrs: &[(String, Option<u16>)],
        realms_empty: bool,
    ) -> bool {
        listen_addrs.iter().any(|(addr_host, addr_port)| {
            if addr_host == host {
                port.map(|p| *addr_port == Some(p)).unwrap_or(true)
            } else if realms_empty && (addr_host == "0.0.0.0" || addr_host == "::") {
                port.map(|p| *addr_port == Some(p)).unwrap_or(true)
            } else {
                false
            }
        })
    }

    /// Resolve the original-header passthrough rule for a callee destination.
    ///
    /// Internal destinations (same realm / registered AOR / home-proxy) always
    /// passthrough every custom header. External destinations use the
    /// destination trunk's `header_passthrough` config when it has one
    /// (`all` / `whitelist` / `blacklist` / `x_only`); a trunk without the
    /// config forwards no custom headers (legacy behaviour).
    ///
    /// `routed_trunk` is the name of the trunk the route table selected
    /// (`OutboundTrunkContext.name`): its rule applies directly. Legs that
    /// reach a trunk without a route (app/queue/transfer) fall back to
    /// matching `callee_uri` host:port against the trunk list.
    pub async fn header_passthrough_for(
        &self,
        target: &crate::call::Location,
        callee_is_same_realm: bool,
        callee_uri: &rsipstack::sip::Uri,
        routed_trunk: Option<&str>,
    ) -> Option<crate::proxy::routing::HeaderPassthrough> {
        use crate::proxy::routing::{HeaderPassthrough, find_trunk_by_dest};

        let trunks = self.data_context.trunks_snapshot();
        if let Some(name) = routed_trunk {
            return trunks.get(name).and_then(|trunk| trunk.header_passthrough.clone());
        }

        let internal =
            callee_is_same_realm || target.registered_aor.is_some() || target.home_proxy.is_some();
        if internal {
            return Some(HeaderPassthrough::all());
        }

        let host = callee_uri.host().to_string();
        let port = callee_uri.host_with_port.port.map(|p| p.0).unwrap_or(5060);
        find_trunk_by_dest(&trunks, &host, port).and_then(|trunk| trunk.header_passthrough.clone())
    }
}

