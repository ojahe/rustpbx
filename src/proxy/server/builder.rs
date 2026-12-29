use super::*;

pub struct SipServerBuilder {
    rtp_config: Option<RtpConfig>,
    sip_contact_config: Option<SipContactConfig>,
    network_profiles: Option<Vec<NetworkProfile>>,
    default_network_profile_id: Option<String>,
    config: Arc<ProxyConfig>,
    cancel_token: Option<CancellationToken>,
    http_client: Option<reqwest::Client>,
    user_backend: Option<Box<dyn UserBackend>>,
    auth_backend: Vec<Box<dyn AuthBackend>>,
    registration_response_hook: Option<Arc<dyn super::registrar::RegistrationResponseHook>>,
    call_router: Option<Box<dyn CallRouter>>,
    module_fns: HashMap<String, FnCreateProxyModule>,
    locator: Option<Box<dyn Locator>>,
    callrecord_sender: Option<Arc<arc_swap::ArcSwapOption<CallRecordSender>>>,
    callrecord_overflow: Option<Arc<dyn CallRecordOverflowHandler>>,
    message_inspectors: Vec<Box<dyn MessageInspector>>,
    dialplan_inspectors: Vec<Arc<crate::proxy::routing::inspector_stack::OrderedDialplanInspector>>,
    create_route_invites: Vec<FnCreateRouteInvite>,
    database: Option<DatabaseConnection>,
    data_context: Option<Arc<ProxyDataContext>>,
    ignore_out_of_dialog_request: bool,
    locator_events: Option<LocatorEventSender>,
    frequency_limiter: Option<Arc<dyn FrequencyLimiter>>,
    call_record_hooks: Vec<Box<dyn crate::callrecord::CallRecordHook>>,
    storage: Option<crate::storage::Storage>,
    realtime_presets: Option<Vec<crate::config::RealtimePreset>>,
    sipflow_config: Option<SipFlowConfig>,
    /// Shared sipflow config slot (takes precedence over `sipflow_config`);
    /// lets the app share one live config handle between the server, the
    /// upload hooks and the console.
    sipflow_config_slot: Option<crate::callrecord::sipflow_upload::SipFlowConfigSlot>,
    /// Credential-scope cipher for trunk auth values (DB columns + generated
    /// trunks doc). Threaded from the app state; `None` = passthrough.
    credential_cipher: Option<Arc<dyn rustpbx_crypto::FieldCipher>>,
    /// Shared recording policy slot; the upload hook observes reloads through
    /// the same handle the server stores to.
    recording_policy_slot: Option<crate::callrecord::recording_upload::RecordingPolicySlot>,
    /// Pre-built SipFlow backend (takes precedence over sipflow_config).
    sipflow_backend: Option<Arc<dyn SipFlowBackend>>,
    no_bind: bool,
    /// Addon registry for accessing call applications (voicemail, ivr, etc.)
    addon_registry: Option<Arc<crate::addons::registry::AddonRegistry>>,
    bans: Option<Arc<crate::security::BanStore>>,
    /// RWI gateway to wire into the server for call-app factory use.
    rwi_gateway: Option<crate::rwi::RwiGatewayRef>,
    ivr_trace: Option<Arc<crate::call::app::ivr::trace::IvrTraceCollector>>,
    /// AgentRegistry for agent management and presence state.
    agent_registry: Option<Arc<dyn crate::call::app::agent_registry::AgentRegistry>>,
    queue_location_enricher: Option<Arc<dyn crate::proxy::call::QueueLocationEnricher>>,
    quick_route_resolver: Option<Arc<dyn crate::proxy::call::QuickRouteResolver>>,
    skip_migrate: bool,
    /// Cluster peer SocketAddrs for inter-node sync (derived from Config.cluster).
    cluster_peers: Vec<SocketAddr>,
    /// Original `[cluster]` config (peers etc.) used to resolve the self peer
    /// address at build time for `home_proxy` stamping.
    cluster_config: Option<ClusterConfig>,
    /// Media policy for deciding when to anchor media.
    /// Trunk health check states (shared map populated by background loop).
    trunk_health: Option<crate::proxy::trunk_health::HealthStateMap>,
    /// Top-level `[mail]` config, snapshotted into each session's
    /// `ApplicationContext` for voicemail email delivery.
    mail_config: Option<crate::mail::MailConfig>,
    /// Session lifecycle hooks registered via [`SipServerBuilder::with_session_hook`].
    session_hooks: Vec<Arc<dyn crate::proxy::proxy_call::session_hooks::CallSessionHook>>,
    /// Rolling handover runtime (None unless `[rolling] enabled`). When
    /// present, UDP transports are created through the rolling pump
    /// (per-datagram forward hook) and listeners are retained in
    /// `SipServerInner::bound_transports` for the handover-time close.
    rolling: Option<Arc<crate::rolling::RollingRuntime>>,
}

impl SipServerBuilder {
    pub fn new(config: Arc<ProxyConfig>) -> Self {
        Self {
            config,
            rtp_config: None,
            sip_contact_config: None,
            network_profiles: None,
            default_network_profile_id: None,
            cancel_token: None,
            http_client: None,
            user_backend: None,
            auth_backend: Vec::new(),
            registration_response_hook: None,
            call_router: None,
            module_fns: HashMap::new(),
            locator: None,
            callrecord_sender: None,
            callrecord_overflow: None,
            message_inspectors: Vec::new(),
            dialplan_inspectors: Vec::new(),
            create_route_invites: Vec::new(),
            database: None,
            data_context: None,
            ignore_out_of_dialog_request: true,
            locator_events: None,
            frequency_limiter: None,
            call_record_hooks: Vec::new(),
            storage: None,
            realtime_presets: None,
            sipflow_config: None,
            sipflow_config_slot: None,
            credential_cipher: None,
            recording_policy_slot: None,
            sipflow_backend: None,
            no_bind: false,
            addon_registry: None,
            bans: None,
            rwi_gateway: None,
            ivr_trace: None,
            agent_registry: None,
            queue_location_enricher: None,
            quick_route_resolver: None,
            skip_migrate: false,
            cluster_peers: Vec::new(),
            cluster_config: None,
            trunk_health: None,
            mail_config: None,
            session_hooks: Vec::new(),
            rolling: None,
        }
    }

    pub fn with_rolling(
        mut self,
        rolling: Option<Arc<crate::rolling::RollingRuntime>>,
    ) -> Self {
        self.rolling = rolling;
        self
    }

    pub fn with_mail_config(mut self, mail: Option<crate::mail::MailConfig>) -> Self {
        self.mail_config = mail;
        self
    }

    pub fn with_cluster_peers(mut self, peers: Vec<SocketAddr>) -> Self {
        self.cluster_peers = peers;
        self
    }

    pub fn with_cluster_config(mut self, config: Option<ClusterConfig>) -> Self {
        self.cluster_config = config;
        self
    }

    pub fn with_realtime_presets(mut self, presets: Option<Vec<crate::config::RealtimePreset>>) -> Self {
        self.realtime_presets = presets;
        self
    }

    pub fn with_sipflow_config(mut self, config: Option<SipFlowConfig>) -> Self {
        self.sipflow_config = config;
        self
    }

    /// Share a live sipflow config slot (takes precedence over
    /// `with_sipflow_config`). Hot-reloads that store into this slot are
    /// observed by the upload hooks and the console.
    /// Attach the credential-scope cipher (from `CipherHandles.credential`).
    pub fn with_credential_cipher(
        mut self,
        cipher: Arc<dyn rustpbx_crypto::FieldCipher>,
    ) -> Self {
        self.credential_cipher = Some(cipher);
        self
    }

    pub fn with_sipflow_config_slot(
        mut self,
        slot: crate::callrecord::sipflow_upload::SipFlowConfigSlot,
    ) -> Self {
        self.sipflow_config_slot = Some(slot);
        self
    }

    /// Share a live recording policy slot with the upload hook.
    pub fn with_recording_policy_slot(
        mut self,
        slot: crate::callrecord::recording_upload::RecordingPolicySlot,
    ) -> Self {
        self.recording_policy_slot = Some(slot);
        self
    }

    /// Use a pre-built SipFlow backend (takes precedence over `with_sipflow_config`).
    /// This allows sharing a single backend instance with other components, e.g.
    /// `SipFlowUploadHook`, avoiding duplicate writers to the same spool directory.
    pub fn with_sipflow_backend(mut self, backend: Option<Arc<dyn SipFlowBackend>>) -> Self {
        self.sipflow_backend = backend;
        self
    }

    pub fn with_no_bind(mut self, no_bind: bool) -> Self {
        self.no_bind = no_bind;
        self
    }

    pub fn with_user_backend(mut self, user_backend: Box<dyn UserBackend>) -> Self {
        self.user_backend = Some(user_backend);
        self
    }

    pub fn with_auth_backend(mut self, auth_backend: Box<dyn AuthBackend>) -> Self {
        self.auth_backend.push(auth_backend);
        self
    }

    pub fn with_registration_response_hook(
        mut self,
        hook: Arc<dyn super::registrar::RegistrationResponseHook>,
    ) -> Self {
        self.registration_response_hook = Some(hook);
        self
    }

    pub fn with_dialplan_inspector_entry(
        mut self,
        entry: crate::proxy::routing::inspector_stack::OrderedDialplanInspector,
    ) -> Self {
        self.dialplan_inspectors.push(Arc::new(entry));
        self
    }

    /// Apply `routing_stack.toml` overrides and sort the inspector chain.
    pub fn finalize_dialplan_inspectors(mut self, config: &crate::config::Config) -> Self {
        let file = crate::proxy::routing::stack::load_routing_stack_file(config);
        for entry in &mut self.dialplan_inspectors {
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
        crate::proxy::routing::inspector_stack::sort_inspector_entries(
            &mut self.dialplan_inspectors,
        );
        self
    }

    pub fn with_locator(mut self, locator: Box<dyn Locator>) -> Self {
        self.locator = Some(locator);
        self
    }

    pub fn with_cancel_token(mut self, cancel_token: CancellationToken) -> Self {
        self.cancel_token = Some(cancel_token);
        self
    }

    pub fn with_http_client(mut self, http_client: reqwest::Client) -> Self {
        self.http_client = Some(http_client);
        self
    }

    pub fn with_create_route_invite(mut self, f: FnCreateRouteInvite) -> Self {
        self.create_route_invites.push(f);
        self
    }

    pub fn register_module(mut self, name: &str, module_fn: FnCreateProxyModule) -> Self {
        self.module_fns.insert(name.to_lowercase(), module_fn);
        self
    }

    pub fn with_callrecord_sender(mut self, callrecord_sender: Option<CallRecordSender>) -> Self {
        self.callrecord_sender = Some(Arc::new(arc_swap::ArcSwapOption::new(
            callrecord_sender.map(Arc::new),
        )));
        self
    }

    pub fn with_callrecord_sender_slot(
        mut self,
        callrecord_sender: Arc<arc_swap::ArcSwapOption<CallRecordSender>>,
    ) -> Self {
        self.callrecord_sender = Some(callrecord_sender);
        self
    }

    pub fn with_callrecord_overflow(
        mut self,
        callrecord_overflow: Option<Arc<dyn CallRecordOverflowHandler>>,
    ) -> Self {
        self.callrecord_overflow = callrecord_overflow;
        self
    }

    pub fn with_message_inspector(mut self, inspector: Box<dyn MessageInspector>) -> Self {
        self.message_inspectors.push(inspector);
        self
    }

    pub fn with_rtp_config(mut self, config: RtpConfig) -> Self {
        self.rtp_config = Some(config);
        self
    }

    pub fn with_sip_contact_config(mut self, config: SipContactConfig) -> Self {
        self.sip_contact_config = Some(config);
        self
    }

    pub fn with_network_profiles(
        mut self,
        profiles: Vec<NetworkProfile>,
        default_id: Option<String>,
    ) -> Self {
        self.network_profiles = Some(profiles);
        self.default_network_profile_id = default_id;
        self
    }

    pub fn with_database_connection(mut self, db: DatabaseConnection) -> Self {
        self.database = Some(db);
        self
    }

    pub fn with_call_record_hooks(
        mut self,
        hooks: Vec<Box<dyn crate::callrecord::CallRecordHook>>,
    ) -> Self {
        self.call_record_hooks = hooks;
        self
    }

    pub fn with_storage(mut self, storage: crate::storage::Storage) -> Self {
        self.storage = Some(storage);
        self
    }

    pub fn with_addon_registry(
        mut self,
        registry: Option<Arc<crate::addons::registry::AddonRegistry>>,
    ) -> Self {
        self.addon_registry = registry;
        self
    }

    pub fn with_bans(mut self, bans: Option<Arc<crate::security::BanStore>>) -> Self {
        self.bans = bans;
        self
    }

    pub fn with_rwi_gateway(mut self, gateway: crate::rwi::RwiGatewayRef) -> Self {
        self.rwi_gateway = Some(gateway);
        self
    }

    pub fn with_agent_registry(
        mut self,
        registry: Arc<dyn crate::call::app::agent_registry::AgentRegistry>,
    ) -> Self {
        self.agent_registry = Some(registry);
        self
    }

    pub fn with_queue_location_enricher(
        mut self,
        enricher: Arc<dyn crate::proxy::call::QueueLocationEnricher>,
    ) -> Self {
        self.queue_location_enricher = Some(enricher);
        self
    }

    pub fn with_quick_route_resolver(
        mut self,
        resolver: Arc<dyn crate::proxy::call::QuickRouteResolver>,
    ) -> Self {
        self.quick_route_resolver = Some(resolver);
        self
    }

    /// Register a session lifecycle hook. Multiple hooks can be added; they are
    /// called in registration order.
    pub fn with_session_hook(
        mut self,
        hook: Arc<dyn crate::proxy::proxy_call::session_hooks::CallSessionHook>,
    ) -> Self {
        self.session_hooks.push(hook);
        self
    }

    pub fn with_skip_migrate(mut self, skip: bool) -> Self {
        self.skip_migrate = skip;
        self
    }

    pub async fn build(mut self) -> Result<SipServer> {
        let http_client = match self.http_client.take() {
            Some(client) => client,
            None => crate::http_util::build_keepalive_client(None, None)?,
        };
        let user_backend = if let Some(backend) = self.user_backend {
            backend
        } else {
            match build_user_backend(self.config.as_ref(), self.credential_cipher.clone()).await {
                Ok(backend) => backend,
                Err(e) => {
                    warn!(
                        "failed to create user backend: {} {:?}",
                        e, &self.config.user_backends
                    );
                    return Err(e);
                }
            }
        };

        // Build JWT auth backend if configured
        let mut auth_backend = self.auth_backend;
        if let Some(ref jwt_cfg) = self.config.jwt_auth {
            if jwt_cfg.enabled {
                let validator = JwtValidator::new(jwt_cfg);
                let local_ub = if jwt_cfg.check_local_user {
                    match build_user_backend(self.config.as_ref(), self.credential_cipher.clone()).await {
                        Ok(ub) => Some(ub),
                        Err(e) => {
                            warn!("failed to create user backend for JWT auth: {}", e);
                            None
                        }
                    }
                } else {
                    None
                };
                let jwt_backend =
                    JwtAuthBackend::new(validator, local_ub, jwt_cfg.sip_header_name.clone());
                info!(
                    header = %jwt_cfg.sip_header_name,
                    check_local = jwt_cfg.check_local_user,
                    "JWT auth backend enabled"
                );
                auth_backend.push(Box::new(jwt_backend));
            }
        }

        // Build HTTP token auth backend from user_backends config
        for backend_cfg in &self.config.user_backends {
            if let crate::config::UserBackendConfig::Http {
                url,
                method,
                username_field,
                realm_field,
                request_uri_field,
                headers,
                sip_headers,
                token_header: Some(token_hdr),
                http_timeout_ms,
                http_retry_count,
                http_retry_delay_ms,
                token_cache_ttl_secs,
                token_cache_size,
            } = backend_cfg
            {
                let http_backend = crate::proxy::user_http::HttpUserBackend::new(
                    url,
                    method,
                    username_field,
                    realm_field,
                    request_uri_field,
                    headers,
                    sip_headers,
                    &Some(token_hdr.clone()),
                    http_timeout_ms,
                    http_retry_count,
                    http_retry_delay_ms,
                );
                let cache_ttl = Duration::from_secs(token_cache_ttl_secs.unwrap_or(0));
                let cache_size = token_cache_size.unwrap_or(10000);
                let token_backend = crate::auth::http_token_auth_backend::HttpTokenAuthBackend::new(
                    http_backend,
                    token_hdr.clone(),
                    cache_ttl,
                    cache_size,
                );
                info!(
                    header = %token_hdr,
                    cache_ttl_secs = token_cache_ttl_secs.unwrap_or(0),
                    "HTTP token auth backend enabled"
                );
                auth_backend.push(Box::new(token_backend));
            }
        }

        let locator = if let Some(locator) = self.locator {
            locator
        } else {
            match create_locator_with_migrate(&self.config.locator, !self.skip_migrate).await {
                Ok(locator) => locator,
                Err(e) => {
                    warn!("failed to create locator: {} {:?}", e, self.config.locator);
                    return Err(e);
                }
            }
        };
        let locator = Arc::new(locator);
        let mut rtp_config = self.rtp_config.unwrap_or_default();
        let mut sip_contact_config = self.sip_contact_config.unwrap_or_default();
        let network_profiles = self.network_profiles.unwrap_or_default();
        let default_network_profile_id = self.default_network_profile_id;
        let cancel_token = self.cancel_token.unwrap_or_default();
        let config = self.config.clone();
        #[cfg(unix)]
        log_rlimit_nofile().await;
        let transport_layer = TransportLayer::new(cancel_token.clone());
        match config.stream_idle_timeout {
            Some(secs) => {
                transport_layer.set_stream_idle_timeout(std::time::Duration::from_secs(secs));
                info!(
                    secs,
                    "configured stream (TCP/TLS/WS) idle timeout (0 = disabled)"
                );
            }
            None => info!(
                default_secs = rsipstack::transport::transport_layer::DEFAULT_STREAM_IDLE_TIMEOUT_MS / 1000,
                "stream idle timeout not configured, using default"
            ),
        }
        if let Some(ca_path) = config.tls_ca_certificates.as_deref()
            && !ca_path.trim().is_empty()
        {
            let ca_path = ca_path.trim();
            let ca_certs = tokio::fs::read(ca_path).await.map_err(|e| {
                anyhow!(
                    "failed to read outbound SIP/TLS CA certificates {}: {}",
                    ca_path,
                    e
                )
            })?;
            transport_layer.set_tls_config(TlsConfig {
                ca_certs: Some(ca_certs),
                ..Default::default()
            });
            info!(
                path = ca_path,
                "configured outbound SIP/TLS CA certificates"
            );
        }
        // Clone of TLS listener for hot-reload support (initialized inside if !self.no_bind block)
        let mut tls_listener_clone: Option<rsipstack::transport::TlsListenerConnection> = None;
        // Rolling builds retain every transport for the handover-time close.
        let mut bound_transports: Vec<SipConnection> = Vec::new();

        let mut local_addrs: HashSet<SocketAddr> = HashSet::new();

        if !self.no_bind {
            let local_addr = config
                .addr
                .parse::<IpAddr>()
                .map_err(|e| anyhow!("failed to parse local ip address: {}", e))?;

            // Auto-detect external IP if not manually configured
            if rtp_config.external_ip.is_none() {
                if let Some(ref url) = rtp_config.auto_external_ip {
                    match auto_external_ip::detect_external_ip(url).await {
                        Ok(ip) => {
                            warn!(
                                "auto_external_ip: detected {} from '{}'",
                                ip,
                                if url.is_empty() {
                                    auto_external_ip::DEFAULT_AUTO_EXTERNAL_IP_URL
                                } else {
                                    url
                                }
                            );
                            rtp_config.external_ip = Some(ip.to_string());
                        }
                        Err(e) => {
                            warn!("auto_external_ip: detection failed: {}", e);
                        }
                    }
                }
            }

            if sip_contact_config.sip_external_ip.is_none() {
                if let Some(ref url) = sip_contact_config.auto_sip_external_ip {
                    match auto_external_ip::detect_external_ip(url).await {
                        Ok(ip) => {
                            warn!(
                                "auto_sip_external_ip: detected {} from '{}'",
                                ip,
                                if url.is_empty() {
                                    auto_external_ip::DEFAULT_AUTO_EXTERNAL_IP_URL
                                } else {
                                    url
                                }
                            );
                            sip_contact_config.sip_external_ip = Some(ip.to_string());
                        }
                        Err(e) => {
                            warn!("auto_sip_external_ip: detection failed: {}", e);
                        }
                    }
                }
            }

            let external_ip = match rtp_config.external_ip {
                Some(ref s) => Some(
                    s.parse::<IpAddr>()
                        .map_err(|e| anyhow!("failed to parse external ip address {}: {}", s, e))?,
                ),
                None => None,
            };

            if local_addr.is_unspecified()
                && rtp_config.external_ip.is_none()
                && sip_contact_config.sip_external_ip.is_none()
                && sip_contact_config.auto_sip_external_ip.is_none()
            {
                warn!(
                    bind = %config.addr,
                    "SIP bind addr is a wildcard with no external_ip/sip_external_ip configured; \
                     Contact headers will fall back to a detected local interface IP. \
                     Set sip_external_ip (or external_ip) so peers can route in-dialog \
                     requests (BYE, re-INVITE) back to this server"
                );
            }

            if config.all_udp_ports().is_empty()
                && config.tcp_port.is_none()
                && config.tls_port.is_none()
                && config.ws_port.is_none()
            {
                return Err(anyhow::anyhow!(
                    "No port specified, please specify at least one port: udp, tcp, tls, ws"
                ));
            }

            for udp_port in config.all_udp_ports() {
                let local_addr = SocketAddr::new(local_addr, udp_port);
                let external_addr = external_ip
                    .as_ref()
                    .map(|ip| SocketAddr::new(*ip, udp_port));
                let udp_conn = if let Some(rolling) = &self.rolling {
                    // Rolling: a REAL UdpConnection (unreliable semantics,
                    // per-datagram peer address) whose socket the runtime also
                    // keeps for relay_egress. Pre-transaction relay decisions
                    // live in the endpoint's transport inspector.
                    crate::rolling::create_udp_transport(
                        local_addr,
                        external_addr,
                        rolling.udp_close_token(),
                        rolling,
                    )
                    .await?
                } else {
                    // Bind ourselves and attach: the decorator normalizes
                    // scheme-less Request-URIs on the recv path (0.5.1's
                    // rsipstack 0.7 parsed them leniently; rsipstack 0.8
                    // drops them, starving legacy soft clients).
                    let std_socket = rsipstack::platform::net::socket_for(
                        local_addr,
                        socket2::Type::DGRAM,
                        socket2::Protocol::UDP,
                    )
                    .map_err(|e| {
                        anyhow!("Failed to create UDP socket {}: {}", local_addr, e)
                    })?;
                    std_socket
                        .set_nonblocking(true)
                        .map_err(|e| anyhow!("UDP socket {}: {}", local_addr, e))?;
                    std_socket
                        .bind(&local_addr.into())
                        .map_err(|e| anyhow!("Failed to bind UDP {}: {}", local_addr, e))?;
                    let tokio_socket =
                        tokio::net::UdpSocket::from_std(std_socket.into())?;
                    let conn: std::sync::Arc<
                        dyn rsipstack::platform::net::UdpSocket,
                    > = std::sync::Arc::new(
                        crate::proxy::scheme_lenient_udp::SchemeLenientUdpSocket::new(
                            std::sync::Arc::new(tokio_socket),
                        ),
                    );
                    let inner = rsipstack::transport::udp::UdpInner {
                        conn,
                        addr: rsipstack::transport::SipAddr {
                            r#type: Some(Transport::Udp),
                            addr: rsipstack::transport::SipConnection::resolve_bind_address(
                                local_addr,
                            )
                            .into(),
                        },
                    };
                    let udp_conn = UdpConnection::attach(
                        inner,
                        external_addr,
                        Some(cancel_token.child_token()),
                    )
                    .await;
                    let conn: SipConnection = udp_conn.into();
                    info!("start proxy, udp port: {}", udp_port);
                    conn
                };
                if self.rolling.is_some() {
                    bound_transports.push(udp_conn.clone());
                }
                transport_layer.add_transport(udp_conn.clone());
                local_addrs.insert(local_addr);
            }

            if let Some(tcp_port) = config.tcp_port {
                let local_addr = SocketAddr::new(local_addr, tcp_port);
                let external_addr = external_ip
                    .as_ref()
                    .map(|ip| SocketAddr::new(*ip, tcp_port));
                let tcp_conn = TcpListenerConnection::new(local_addr.into(), external_addr)
                    .await
                    .map_err(|e| anyhow!("Failed to create TCP connection: {}", e))?;
                info!("start proxy, tcp port: {}", tcp_conn.get_addr());
                let conn: SipConnection = tcp_conn.into();
                if self.rolling.is_some() {
                    bound_transports.push(conn.clone());
                }
                transport_layer.add_transport(conn);
                local_addrs.insert(local_addr);
            }

            if let Some(tls_port) = config.tls_port {
                let local_addr = SocketAddr::new(local_addr, tls_port);
                let external_addr = external_ip
                    .as_ref()
                    .map(|ip| SocketAddr::new(*ip, tls_port));

                let cert_path = config
                    .ssl_certificate
                    .as_ref()
                    .ok_or_else(|| anyhow!("ssl_certificate is required for tls transport"))?;

                let key_path = config
                    .ssl_private_key
                    .as_ref()
                    .ok_or_else(|| anyhow!("ssl_private_key is required for tls transport"))?;

                let mut well_done = true;
                if !std::path::Path::new(cert_path).exists() {
                    well_done = false;
                    warn!("ssl_certificate file does not exist: {}", cert_path);
                }

                if !std::path::Path::new(key_path).exists() {
                    well_done = false;
                    warn!("ssl_private_key file does not exist: {}", key_path);
                }

                if well_done {
                    match async {
                        let cert = tokio::fs::read(cert_path)
                            .await
                            .map_err(|e| anyhow!("failed to read cert: {}", e))?;
                        let key = tokio::fs::read(key_path)
                            .await
                            .map_err(|e| anyhow!("failed to read key: {}", e))?;
                        Ok::<_, anyhow::Error>((cert, key))
                    }
                    .await
                    {
                        Ok((cert_data, key_data)) => {
                            let tls_config = TlsConfig {
                                cert: Some(cert_data),
                                key: Some(key_data),
                                client_cert: None,
                                client_key: None,
                                ca_certs: None,
                                sni_hostname: None,
                            };
                            match TlsListenerConnection::new(
                                local_addr.into(),
                                external_addr,
                                tls_config,
                            )
                            .await
                            {
                                Ok(conn) => {
                                    info!(
                                        "start proxy, tls port: {} cert: {}, key: {}",
                                        conn.get_addr(),
                                        cert_path,
                                        key_path
                                    );
                                    // Clone for hot-reload support
                                    tls_listener_clone = Some(conn.clone());
                                    let sip_conn: SipConnection = conn.into();
                                    if self.rolling.is_some() {
                                        bound_transports.push(sip_conn.clone());
                                    }
                                    transport_layer.add_transport(sip_conn);
                                    local_addrs.insert(local_addr);
                                }
                                Err(e) => {
                                    warn!("failed to create TLS connection: {}", e);
                                }
                            };
                        }
                        Err(e) => {
                            warn!("failed to read TLS files: {}", e);
                        }
                    }
                } else {
                    warn!("skip starting TLS transport due to missing certificate or key");
                }
            }

            if let Some(ws_port) = config.ws_port {
                let local_addr = SocketAddr::new(local_addr, ws_port);
                let external_addr = external_ip.as_ref().map(|ip| SocketAddr::new(*ip, ws_port));
                let ws_conn =
                    WebSocketListenerConnection::new(local_addr.into(), external_addr, false)
                        .await
                        .map_err(|e| anyhow!("Failed to create WS connection: {}", e))?;
                // Give the listener its own cancel token: the rolling handover
                // cancels stream listeners via SipConnection::cancel_token()
                // so the ws_port socket is released at handover (before this,
                // the WS listener socket stayed held until process exit and
                // the successor could not bind during the handover window).
                ws_conn
                    .inner
                    .cancel_token
                    .set(tokio_util::sync::CancellationToken::new())
                    .ok();
                info!("start proxy, ws port: {}", ws_conn.get_addr());
                let conn: SipConnection = ws_conn.into();
                if self.rolling.is_some() {
                    bound_transports.push(conn.clone());
                }
                transport_layer.add_transport(conn);
                local_addrs.insert(local_addr);
            }
        }

        let mut endpoint_builder = EndpointBuilder::new();
        if let Some(ref user_agent) = config.useragent {
            endpoint_builder.with_user_agent(user_agent.as_str());
        }

        let mut endpoint_option = EndpointOption {
            callid_suffix: config.callid_suffix.clone(),
            // RFC 7044: advertise `Supported: histinfo` when History-Info
            // rendering is enabled so peers include their hi-entries.
            history_info_enabled: config.history_info,
            ..Default::default()
        };

        // Seed the global session-id generator from config. Invalid lengths
        // are clamped into the legal band (defaults keep the legacy 32-hex
        // behaviour when the keys are absent).
        let session_id_length = crate::call::session_id::init_settings(
            config.session_id_length,
            config.session_id_header_mode,
            config.session_id_inherit_callid,
            config.session_id_default_header.clone(),
        );
        if session_id_length != config.session_id_length {
            warn!(
                configured = config.session_id_length,
                effective = session_id_length,
                "proxy.session_id_length out of range, clamped"
            );
        } else if session_id_length != crate::call::session_id::LENGTH_MAX {
            info!(
                length = session_id_length,
                mode = ?config.session_id_header_mode,
                inherit_callid = config.session_id_inherit_callid,
                "session id generator configured"
            );
        }

        if let Some(t1_timer) = config.t1_timer {
            endpoint_option.t1 = Duration::from_millis(t1_timer);
        }

        if let Some(t1x64_timer) = config.t1x64_timer {
            endpoint_option.t1x64 = Duration::from_millis(t1x64_timer);
        }

        let endpoint_local_addrs = transport_layer.get_addrs();
        // Snapshot the configured bind form for the listener-address
        // snapshot below (`config` itself is moved into a spawn task).
        let config_bind_addr = config.addr.clone();
        let config_listen_ports = [
            config.udp_port,
            config.tcp_port,
            config.tls_port,
            config.ws_port,
        ];
        let mut endpoint_builder = endpoint_builder
            .with_cancel_token(cancel_token.clone())
            .with_option(endpoint_option)
            .with_transport_layer(transport_layer);

        let database = self.database.clone();

        let data_context = if let Some(ref context) = self.data_context {
            context.clone()
        } else {
            let dc = Arc::new(
                ProxyDataContext::new(
                    self.config.clone(),
                    database.clone(),
                    self.credential_cipher.clone(),
                )
                    .await
                    .map_err(|err| anyhow!("failed to initialize proxy data context: {err}"))?,
            );
            self.data_context = Some(dc.clone());
            dc
        };

        let advertised_methods = Arc::new(OnceLock::new());
        let mut inspectors: Vec<Box<dyn MessageInspector>> = self.message_inspectors;
        // Always installed: trunks may enable `nat_fix` even when the global
        // switch is off. The data context keeps its trunk list current.
        inspectors.insert(0, Box::new(data_context.nat_inspector().clone()));
        inspectors.push(Box::new(
            super::capability_headers::CapabilityHeadersInspector::new(advertised_methods.clone()),
        ));

        let mut sip_flow = None;
        let sipflow_backend = if let Some(backend) = self.sipflow_backend.take() {
            Some(backend)
        } else if let Some(cfg) = self.sipflow_config.as_ref() {
            create_backend(cfg, cancel_token.clone()).await.ok()
        } else {
            None
        };
        if let Some(backend) = sipflow_backend {
            info!("Sipflow backend initialized");
            let local_addr_strs: Vec<String> = endpoint_local_addrs
                .iter()
                .map(|a| a.addr.to_string())
                .collect();
            let sflow = SipFlowBuilder::new()
                .with_backend(backend)
                .with_local_addrs(local_addr_strs)
                .build();
            sip_flow = Some(sflow.clone());
            inspectors.push(Box::new(sflow));
        }

        endpoint_builder =
            endpoint_builder.with_inspector(
                Box::new(CompositeMessageInspector { inspectors }) as Box<dyn MessageInspector>
            );

        let locator_events = self.locator_events.unwrap_or_else(|| {
            // All locator-event consumers (webhook, presence, cluster hub,
            // addon bridges) share this channel; a lagging consumer silently
            // drops events — including Offline. Size it for registration
            // bursts instead of a handful of slots.
            let (tx, _) = tokio::sync::broadcast::channel(1024);
            tx
        });
        let locator_event_lock = Arc::new(tokio::sync::Mutex::new(()));
        // Attached to the endpoint right after it is built; until then every
        // liveness query answers "unknown" and callers keep the time-grace
        // behavior.
        let mut stream_liveness = crate::proxy::locator::StreamBindingLiveness::detached();
        // Let the backend report bindings it removes on its own (e.g. expired
        // rows pruned during `lookup`) as LocatorEvent::Offline.
        locator.set_event_sender(Some(locator_events.clone()));
        locator.set_event_lock(Some(locator_event_lock.clone()));

        let locator_local_addrs = endpoint_local_addrs.clone();
        let cluster_enabled = !self.cluster_peers.is_empty();

        // Resolve this node's cluster-internal address from `[cluster].peers` by
        // matching a peer `addr:sip_port` entry against the local endpoint
        // listeners. The matching peer entry IS this node; its address is what
        // other peers use to reach us, so it is stamped as `home_proxy` on
        // registrations instead of a possibly-NATed/external endpoint address.
        // Resolved BEFORE the target locator exists: the locator's local-home
        // decision must compare against this same deterministic identity —
        // with a wildcard listener (docker / multi-homed host) the bare
        // listener-address comparison misreads the node's OWN registrations as
        // remote and loops in-dialog requests back to the node's own listener
        // ("dialog not found" on its own call layer — 2026-11-06 PRD
        // consult_state relay regression).
        let cluster_self_addr = self.cluster_config.as_ref().and_then(|cc| {
            if cc.peers.is_empty() {
                return None;
            }
            let mut local_addr_strs: Vec<String> = locator_local_addrs
                .iter()
                .map(|a| a.addr.to_string())
                .collect();
            local_addr_strs.extend(local_addrs.iter().map(|a| a.to_string()));
            match resolve_cluster_self_addr(&cc.peers, &local_addr_strs) {
                Some(addr) => {
                    info!(%addr, "resolved cluster self peer address for home_proxy stamping");
                    Some(addr)
                }
                None => {
                    warn!(
                        "cluster peers configured but none matched local endpoint addresses \
                         (endpoint_addrs={local_addr_strs:?}); home_proxy will fall back \
                         to default_contact_uri()"
                    );
                    None
                }
            }
        });

        let transport_inspector = TransportInspectorLocator::new(
            locator.clone(),
            locator_events.clone(),
            locator_event_lock.clone(),
            stream_liveness.clone(),
        );
        // Rolling: the successor must relay in-dialog datagrams belonging to
        // the predecessor's live calls BEFORE a local transaction exists.
        let transport_inspector = if self.rolling.is_some() {
            crate::rolling::RollingIngressInspector::new(transport_inspector, self.rolling.clone())
        } else {
            transport_inspector
        };

        endpoint_builder = endpoint_builder
            .with_target_locator(DialogTargetLocator::new(
                locator.clone(),
                locator_local_addrs,
                cluster_enabled,
                cluster_self_addr.clone(),
            ))
            .with_transport_inspector(transport_inspector);

        let endpoint = endpoint_builder.build();
        // The endpoint now owns the connection table the liveness oracle
        // reads; from here on transport-close handling and the registrar's
        // remaining-binding judgment can tell a dead connection from a
        // freshly renewed one without the time-grace guesswork.
        stream_liveness.attach(endpoint.inner.clone());

        let mut call_router = self.call_router;
        if call_router.is_none()
            && let Some(http_router_config) = &self.config.http_router
        {
            call_router = Some(Box::new(crate::proxy::routing::http::HttpCallRouter::new(
                http_router_config.clone(),
                ArcSwap::new(Arc::new(rtp_config.clone())),
                ArcSwap::new(Arc::new(self.config.media_proxy)),
                self.config.enable_latching,
                self.config.latching_probation_max_packets,
                data_context.clone(),
            )));
        }
        let dialog_layer = Arc::new(DialogLayer::new(endpoint.inner.clone()));

        // Resolve the active default profile AFTER probing auto_external_ip
        // and auto_sip_external_ip so the global-derived default carries
        // the detected public addresses automatically.
        let default_network_profile = resolve_default_network_profile(
            &network_profiles,
            default_network_profile_id.as_deref(),
            &rtp_config,
            &sip_contact_config,
        );
        // Wire up the SIP endpoint for trunk registration BEFORE reconciling,
        // so trunks with register_enabled=true are registered on startup.
        data_context.trunk_registrar().set_network_profiles(
            network_profiles.clone(), default_network_profile.clone(), config.as_ref().clone(),
        );
        data_context
            .trunk_registrar()
            .set_endpoint(endpoint.inner.clone());
        // Cross-node trunk registration ownership: at most one node registers
        // each trunk. Backend follows the cluster session registry selection
        // (Redis/Valkey, shared database, or in-process memory for single-node).
        {
            let registrar_node_id = cluster_self_addr
                .as_ref()
                .map(|addr| addr.to_string())
                .unwrap_or_else(|| "local".to_string());
            data_context.trunk_registrar().set_node_id(registrar_node_id);
            let lease_store: Option<Arc<dyn crate::proxy::trunk_lease::TrunkLeaseStore>> =
                match self.cluster_config.as_ref() {
                    Some(cfg) if !cfg.peers.is_empty() => {
                        match cfg.session_registry_backend.as_str() {
                            "memory" => Some(Arc::new(
                                crate::proxy::trunk_lease::MemoryTrunkLeaseStore::new(),
                            )),
                            "redis" | "valkey" => cfg
                                .session_registry_redis_url
                                .as_deref()
                                .map(str::trim)
                                .filter(|url| !url.is_empty())
                                .and_then(|url| {
                                    match crate::proxy::trunk_lease::RedisTrunkLeaseStore::new(
                                        url, "rustpbx:",
                                    ) {
                                        Ok(store) => {
                                            info!(
                                                prefix = "rustpbx:",
                                                "trunk registration lease backed by Redis/Valkey"
                                            );
                                            Some(Arc::new(store)
                                                as Arc<dyn crate::proxy::trunk_lease::TrunkLeaseStore>)
                                        }
                                        Err(e) => {
                                            warn!(
                                                error = %e,
                                                "invalid Redis configuration for trunk registration \
                                                 leases; leases disabled (nodes may race)"
                                            );
                                            None
                                        }
                                    }
                                }),
                            "noop" | "disabled" => None,
                            _ => database.as_ref().map(|db| {
                                info!("trunk registration lease backed by shared database");
                                Arc::new(crate::proxy::trunk_lease::DbTrunkLeaseStore::new(
                                    db.clone(),
                                )) as Arc<dyn crate::proxy::trunk_lease::TrunkLeaseStore>
                            }),
                        }
                    }
                    _ => None,
                };
            if let Some(store) = lease_store {
                data_context.trunk_registrar().set_lease_store(store);
            }
        }
        {
            let trunks = data_context.trunks_snapshot();
            data_context.trunk_registrar().reconcile(&trunks).await;
        }
        // Periodic drift watcher: restart registrations whose task died or
        // whose config changed without a reconciling reload, and refresh the
        // drift snapshot exposed by the AMI status endpoint.
        data_context
            .trunk_registrar()
            .clone()
            .spawn_drift_watch(
                {
                    let dc = data_context.clone();
                    move || dc.trunks_snapshot()
                },
                std::time::Duration::from_secs(30),
                cancel_token.clone(),
            );

        let active_call_registry = Arc::new(ActiveProxyCallRegistry::new());
        let presence_manager = Arc::new(
            PresenceManager::new(database.clone())
                .with_registration_guard(locator.clone(), locator_event_lock.clone()),
        );
        presence_manager.load_from_db().await.ok();

        // Create cluster event hub for local event dispatch.
        // Always provision the hub so local locator + presence events are
        // dispatched to addon handlers (e.g. the CC registrar bridge) even on a
        // single node — AMI cluster sync is a no-op without peers.
        let cluster_peer_ips: Vec<IpAddr> = self.cluster_peers.iter().map(|p| p.ip()).collect();
        let cluster_event_hub: Arc<ClusterEventHub> = Arc::new(ClusterEventHub::new(
            locator_events.clone(),
            presence_manager.clone(),
            cancel_token.child_token(),
        ));
        cluster_event_hub.set_dialog_layer(dialog_layer.clone());
        // Start the local event-dispatch loop.
        cluster_event_hub.clone().start().await;
        let cluster_event_hub: Option<Arc<ClusterEventHub>> = Some(cluster_event_hub);

        // Background sweeper for expired SIP REGISTER bindings.
        //
        // Why we need this:
        //   Transport-layer cleanup (TransportInspectorLocator::handle on
        //   TransportEvent::Closed) only fires when the TCP/WS connection is
        //   politely closed. When a client vanishes without sending a SIP
        //   REGISTER expires=0 AND without emitting a WebSocket Close frame
        //   (e.g. browser tab closed, network loss, laptop sleep), the only
        //   signal we have is the REGISTER expiry itself. `MemoryLocator`'s
        //   opportunistic GC only runs during `lookup`/`register`, so a
        //   binding that nobody looks up would linger forever, leaving the
        //   CC agent stuck in `idle`. This task periodically sweeps expired
        //   bindings and broadcasts `LocatorEvent::Offline` so the registrar
        //   bridge can move the agent back to `offline`.
        {
            let locator_for_sweep = locator.clone();
            let locator_events_for_sweep = locator_events.clone();
            let locator_event_lock_for_sweep = locator_event_lock.clone();
            let sweep_token = cancel_token.child_token();
            tokio::spawn(async move {
                // Run at a cadence below the shortest typical registrar
                // expiry (the server caps Contact expiry at ~50s, see
                // registrar.rs `max_registrar_expires`); config-driven
                // (default 15s) so e2e can shrink expiry-related waits.
                let sweep_interval = std::time::Duration::from_secs(
                    config.clamped_locator_sweep_secs() as u64,
                );
                let mut ticker = tokio::time::interval(sweep_interval);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                // Skip the immediate first tick — there is nothing to sweep
                // right after boot and we don't want to log a noisy "swept 0"
                // line during startup.
                ticker.tick().await;
                loop {
                    tokio::select! {
                        biased;
                        _ = sweep_token.cancelled() => break,
                        _ = ticker.tick() => {
                            let _event_guard = locator_event_lock_for_sweep.lock().await;
                            match sweep_offline_locations(locator_for_sweep.as_ref().as_ref()).await {
                                Ok(removed) if !removed.is_empty() => {
                                    info!(
                                        count = removed.len(),
                                        "locator swept expired registrations"
                                    );
                                    let _ = locator_events_for_sweep.send(
                                        LocatorEvent::Offline(
                                            removed,
                                            crate::proxy::locator::LocatorOfflineReason::Expired,
                                        ),
                                    );
                                }
                                Ok(_) => {}
                                Err(e) => warn!(error = %e, "locator sweep failed"),
                            }
                        }
                    }
                }
            });
        }

        // Create conference manager with in-server audio mixing. The empty-
        // room watchdog grace is configurable (`conference_empty_timeout_secs`
        // in the proxy config); 0 disables it.
        let conference_manager = Arc::new(
            crate::call::runtime::ConferenceManager::new()
                .with_empty_room_grace_secs(self.config.conference_empty_timeout_secs),
        );
        let conference_server = Arc::new(crate::call::runtime::ConferenceServer::new(
            conference_manager.clone(),
        ));

        // Build the cluster-wide session registry.  Backend selection:
        //   "db"     (cluster default) — shared PostgreSQL/MySQL
        //   "memory"                  — in-process, single-node/small deploys
        //   "noop"/"disabled"         — explicitly disable even with peers set
        //   no peers                  — no-op (single-node)
        let (session_registry, session_registry_heartbeat): (
            crate::call::runtime::SessionRegistryRef,
            std::sync::Mutex<Option<crate::call::runtime::NodeHeartbeat>>,
        ) = {
            use crate::call::runtime::{
                DbSessionRegistry, MemorySessionRegistry, NoopSessionRegistry,
                RedisSessionRegistry,
            };
            let node_id = cluster_self_addr
                .as_ref()
                .map(|a| a.to_string())
                .unwrap_or_else(|| "local".to_string());
            match self.cluster_config.as_ref() {
                Some(cfg) if !cfg.peers.is_empty() => {
                    let ttl = Duration::from_secs(cfg.session_registry_ttl_secs);
                    let max_age = Duration::from_secs(cfg.session_max_age_secs);
                    let heartbeat = Duration::from_secs(cfg.session_registry_heartbeat_secs);
                    let registry: crate::call::runtime::SessionRegistryRef =
                        match cfg.session_registry_backend.as_str() {
                            "memory" => MemorySessionRegistry::new(node_id.clone(), ttl, max_age),
                            "redis" | "valkey" => {
                                let url = cfg
                                    .session_registry_redis_url
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|url| !url.is_empty());
                                match url {
                                    Some(url) => match RedisSessionRegistry::new(
                                        url,
                                        cfg.session_registry_redis_prefix.clone(),
                                        ttl,
                                        max_age,
                                    ) {
                                        Ok(registry) => {
                                            info!(
                                                backend = %cfg.session_registry_backend,
                                                prefix = %cfg.session_registry_redis_prefix,
                                                "cluster session registry backed by Redis/Valkey"
                                            );
                                            registry
                                        }
                                        Err(e) => {
                                            warn!(
                                                backend = %cfg.session_registry_backend,
                                                error = %e,
                                                "invalid cluster session registry redis configuration; \
                                                 falling back to noop"
                                            );
                                            Arc::new(NoopSessionRegistry)
                                        }
                                    },
                                    None => {
                                        warn!(
                                            backend = %cfg.session_registry_backend,
                                            "cluster session registry redis backend requested but \
                                             session_registry_redis_url is empty; falling back to noop"
                                        );
                                        Arc::new(NoopSessionRegistry)
                                    }
                                }
                            }
                            "noop" | "disabled" => {
                                info!(
                                    backend = %cfg.session_registry_backend,
                                    "session registry disabled despite cluster peers"
                                );
                                Arc::new(NoopSessionRegistry)
                            }
                            _ => {
                                // "db" (default) requires the shared database.
                                if let Some(db) = database.clone() {
                                    DbSessionRegistry::new(db, ttl, max_age)
                                } else {
                                    warn!(
                                        "cluster session registry backend \"db\" requested but no \
                                         database configured; falling back to noop"
                                    );
                                    Arc::new(NoopSessionRegistry)
                                }
                            }
                        };
                    // Keep locally-owned sessions alive with a single batch
                    // update per tick — scoped to sessions this node still
                    // holds live, so rows whose session is gone stop being
                    // refreshed and are reclaimed by the sweeper (ghost
                    // protection).  Harmless for a noop registry (no-op).
                    let live_ids_registry = active_call_registry.clone();
                    let live_call_ids: crate::call::runtime::LiveCallIdsFn =
                        Arc::new(move || live_ids_registry.live_call_ids());
                    let heartbeat_task = crate::call::runtime::NodeHeartbeat::spawn(
                        registry.clone(),
                        node_id,
                        heartbeat,
                        live_call_ids,
                    );
                    (registry, std::sync::Mutex::new(Some(heartbeat_task)))
                }
                _ => (
                    Arc::new(NoopSessionRegistry),
                    std::sync::Mutex::new(None),
                ),
            }
        };

        // Cluster dialog snapshots (cross-node failover Stage A).  The store
        // backend follows the session registry backend so Redis/Valkey
        // clusters keep snapshots in Redis and DB clusters keep them in the
        // shared database.  Publishing is a background task that reads the
        // cached session snapshots; the call path is never blocked.
        let dialog_snapshot_metrics =
            Arc::new(crate::call::runtime::DialogSnapshotMetrics::new());
        let mut takeover_node_id: Option<String> = None;
        let mut takeover_timing: Option<(u64, u64)> = None;
        let (dialog_snapshot_store, dialog_snapshot_publisher): (
            Arc<dyn crate::call::runtime::DialogSnapshotStore>,
            std::sync::Mutex<Option<crate::call::runtime::DialogSnapshotPublisher>>,
        ) = {
            use crate::call::runtime::{
                DbDialogSnapshotStore, DialogSnapshotPublisher, MemoryDialogSnapshotStore,
                NoopDialogSnapshotStore, RedisDialogSnapshotStore,
            };
            match self.cluster_config.as_ref() {
                Some(cfg)
                    if !cfg.peers.is_empty() && cfg.dialog_snapshot_interval_secs > 0 =>
                {
                    let snapshot_node_id = cluster_self_addr
                        .as_ref()
                        .map(|a| a.to_string())
                        .unwrap_or_else(|| "local".to_string());
                    if cfg.dialog_takeover_enabled {
                        takeover_node_id = Some(snapshot_node_id.clone());
                        takeover_timing = Some((
                            cfg.dialog_takeover_interval_secs.max(1),
                            cfg.dialog_takeover_timeout_secs.max(1),
                        ));
                    }
                    let store: Arc<dyn crate::call::runtime::DialogSnapshotStore> =
                        match cfg.session_registry_backend.as_str() {
                            "memory" => Arc::new(MemoryDialogSnapshotStore::new()),
                            "redis" | "valkey" => {
                                let url = cfg
                                    .session_registry_redis_url
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|url| !url.is_empty());
                                match url {
                                    Some(url) => {
                                        let prefix = format!(
                                            "{}dialog_snapshot:",
                                            cfg.session_registry_redis_prefix
                                        );
                                        match RedisDialogSnapshotStore::new(url, &prefix) {
                                            Ok(store) => {
                                                info!(
                                                    backend = %cfg.session_registry_backend,
                                                    prefix = %store.key_prefix(),
                                                    "cluster dialog snapshots backed by Redis/Valkey"
                                                );
                                                Arc::new(store)
                                            }
                                            Err(e) => {
                                                warn!(
                                                    backend = %cfg.session_registry_backend,
                                                    error = %e,
                                                    "invalid dialog snapshot redis configuration;                                                      dialog snapshot publishing disabled"
                                                );
                                                Arc::new(NoopDialogSnapshotStore)
                                            }
                                        }
                                    }
                                    None => {
                                        warn!(
                                            backend = %cfg.session_registry_backend,
                                            "dialog snapshot redis backend requested but                                              session_registry_redis_url is empty; publishing disabled"
                                        );
                                        Arc::new(NoopDialogSnapshotStore)
                                    }
                                }
                            }
                            "noop" | "disabled" => Arc::new(NoopDialogSnapshotStore),
                            _ => match database.clone() {
                                Some(db) => Arc::new(DbDialogSnapshotStore::new(db)),
                                None => {
                                    warn!(
                                        "cluster dialog snapshots requested but no database                                          configured; publishing disabled"
                                    );
                                    Arc::new(NoopDialogSnapshotStore)
                                }
                            },
                        };
                    let ttl_ms = cfg
                        .dialog_snapshot_ttl_secs
                        .max(1)
                        .saturating_mul(1000);
                    let interval = Duration::from_secs(cfg.dialog_snapshot_interval_secs.max(1));
                    let publisher = DialogSnapshotPublisher::spawn(
                        store.clone(),
                        snapshot_node_id,
                        interval,
                        ttl_ms,
                        active_call_registry.clone(),
                        dialog_snapshot_metrics.clone(),
                    );
                    (store, std::sync::Mutex::new(Some(publisher)))
                }
                _ => (
                    Arc::new(NoopDialogSnapshotStore),
                    std::sync::Mutex::new(None),
                ),
            }
        };

        // Create trunk health state map BEFORE inner so inner.trunk_health is populated
        // (the health loop itself is spawned after inner since it needs endpoint/cancel_token).
        let trunk_health_states: crate::proxy::trunk_health::HealthStateMap =
            Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new()));
        self.trunk_health = Some(trunk_health_states.clone());

        let inner = Arc::new(SipServerInner {
            http_client,
            rtp_config: ArcSwap::new(Arc::new(rtp_config)),
            sip_contact_config: ArcSwap::new(Arc::new(sip_contact_config)),
            network_profiles: ArcSwap::new(Arc::new(network_profiles)),
            default_network_profile: ArcSwap::new(Arc::new(default_network_profile)),
            media_proxy: ArcSwap::new(Arc::new(self.config.media_proxy)),
            proxy_config: ArcSwap::from_pointee(self.config.as_ref().clone()),
            cancel_token,
            data_context,
            routing_state: Arc::new(parking_lot::RwLock::new(Arc::new(
                crate::call::RoutingState::new(),
            ))),
            database: database.clone(),
            user_backend,
            auth_backend,
            registration_response_hook: self.registration_response_hook,
            call_router,
            locator: locator.clone(),
            callrecord_sender: self
                .callrecord_sender
                .unwrap_or_else(|| Arc::new(arc_swap::ArcSwapOption::empty())),
            callrecord_overflow: self.callrecord_overflow,
            endpoint,
            local_listen_addrs: {
                let mut addrs: Vec<(String, Option<u16>)> = endpoint_local_addrs
                    .iter()
                    .map(|a| (a.addr.host.to_string(), a.addr.port.map(|p| p.value())))
                    .collect();
                // rsipstack resolves an unspecified bind to the first
                // enumerated non-127.x interface address, which on
                // multi-address hosts can be an unrelated address (e.g. a
                // dummy address parked on `lo` for VM slirp access). The
                // listener snapshot must preserve the configured bind form
                // so realm matching keeps its `0.0.0.0` wildcard contract.
                if config_bind_addr == "0.0.0.0" || config_bind_addr == "::" {
                    for port in config_listen_ports.into_iter().flatten() {
                        if !addrs
                            .iter()
                            .any(|(h, p)| *p == Some(port) && h == config_bind_addr.as_str())
                        {
                            addrs.push((config_bind_addr.clone(), Some(port)));
                        }
                    }
                }
                addrs
            },
            dialog_layer,
            dialplan_inspectors: Arc::new(parking_lot::RwLock::new(self.dialplan_inspectors)),
            create_route_invites: self.create_route_invites,
            ignore_out_of_dialog_request: self.ignore_out_of_dialog_request,
            locator_events: Some(locator_events),
            locator_event_lock,
            realtime_presets: ArcSwap::from_pointee(self.realtime_presets),
            sipflow_config: self.sipflow_config_slot.unwrap_or_else(|| {
                Arc::new(ArcSwap::new(Arc::new(self.sipflow_config.clone())))
            }),
            recording_policy: self.recording_policy_slot.unwrap_or_else(|| {
                Arc::new(ArcSwap::new(Arc::new(self.config.recording.clone())))
            }),
            sip_flow,
            active_call_registry,
            relayed_refer_replacements: parking_lot::Mutex::new(HashMap::new()),
            frequency_limiter: self.frequency_limiter,
            call_record_hooks: Arc::new(self.call_record_hooks),
            runnings_tx: Arc::new(AtomicUsize::new(0)),
            storage: self.storage,
            mail: self.mail_config.clone(),
            presence_manager,
            addon_registry: self.addon_registry,
            bans: self.bans,
            rwi_gateway: self.rwi_gateway,
            ivr_trace: self.ivr_trace,
            tls_listener: tls_listener_clone,
            bound_transports: std::sync::Mutex::new(bound_transports),
            conference_manager,
            conference_server,
            agent_registry: self.agent_registry,
            queue_location_enricher: self.queue_location_enricher,
            quick_route_resolver: self.quick_route_resolver,
            transfer_notify_subscribers: Arc::new(tokio::sync::Mutex::new(Vec::new())),
            cluster_event_hub,
            cluster_peer_ips,
            cluster_peers: self
                .cluster_config
                .as_ref()
                .map(|c| c.peers.clone())
                .unwrap_or_default(),
            cluster_self_addr,
            session_registry,
            session_registry_heartbeat,
            dialog_snapshot_store,
            dialog_snapshot_metrics,
            dialog_snapshot_publisher,
            dialog_takeover_watcher: std::sync::Mutex::new(None),
            trunk_health: self.trunk_health.clone(),
            session_hooks: Arc::new(self.session_hooks),
            contact_username: self
                .config
                .contact_username
                .clone()
                .unwrap_or_else(random_hex),
            rtc_cname: self.config.rtc_cname.clone().unwrap_or_else(random_hex),
            emergency_config: ArcSwap::from_pointee(self.config.emergency.clone()),
            rwi_webhook_config: ArcSwap::from_pointee(None),
        });

        let inner_weak = Arc::downgrade(&inner);
        // Cross-node takeover watcher (failover Stage B/C).  Uses a Weak
        // reference to `inner` so the watcher stored on `inner` does not form
        // an Arc cycle.
        if let (Some(node_id), Some((interval_secs, timeout_secs))) =
            (takeover_node_id, takeover_timing)
        {
            let executor = Arc::new(crate::call::runtime::ReinviteTakeoverExecutor::new(
                Arc::downgrade(&inner),
                node_id.clone(),
            ));
            let sink = Arc::new(crate::call::runtime::ServerNodeLostSink::new(Arc::downgrade(
                &inner,
            )));
            let watcher = crate::call::runtime::DialogTakeoverWatcher::spawn(
                inner.dialog_snapshot_store.clone(),
                inner.session_registry.clone(),
                inner.active_call_registry.clone(),
                node_id,
                Duration::from_secs(interval_secs),
                timeout_secs.saturating_mul(1000),
                executor,
                sink,
                inner.dialog_snapshot_metrics.clone(),
            );
            if let Ok(mut guard) = inner.dialog_takeover_watcher.lock() {
                *guard = Some(watcher);
            }
        }
        inner.locator.set_realm_checker(Arc::new(move |realm| {
            let inner = inner_weak.clone();
            let realm = realm.to_string();
            Box::pin(async move {
                if let Some(inner) = inner.upgrade() {
                    inner.is_same_realm(&realm).await
                } else {
                    false
                }
            })
        }));

        let mut allow_methods = Vec::new();
        let mut modules = Vec::new();

        if let Some(load_modules) = self.config.modules.as_ref() {
            let start_time = Instant::now();
            for name in load_modules.iter() {
                if let Some(module_fn) = self.module_fns.get(name) {
                    let module_start_time = Instant::now();
                    let mut module = match module_fn(inner.clone(), self.config.clone()) {
                        Ok(module) => module,
                        Err(e) => {
                            warn!("failed to create module {}: {}", name, e);
                            continue;
                        }
                    };
                    match module.on_start().await {
                        Ok(_) => {}
                        Err(e) => {
                            warn!("failed to start module {}: {}", name, e);
                            continue;
                        }
                    }
                    allow_methods.extend(module.allow_methods());
                    modules.push(module);

                    debug!(
                        "module {} loaded in {:?}",
                        name,
                        module_start_time.elapsed()
                    );
                } else {
                    warn!("module {} not found", name);
                }
            }
            // remove duplicate methods
            let mut i = 0;
            while i < allow_methods.len() {
                let mut j = i + 1;
                while j < allow_methods.len() {
                    if allow_methods[i] == allow_methods[j] {
                        allow_methods.remove(j);
                    } else {
                        j += 1;
                    }
                }
                i += 1;
            }

            info!(
                "modules loaded in {:?} modules: {:?} allows: {}",
                start_time.elapsed(),
                modules.iter().map(|m| m.name()).collect::<Vec<_>>(),
                allow_methods
                    .iter()
                    .map(|m| m.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            );
        }
        // ── Trunk health check ──────────────────────────────────────
        if let Some(ref dc) = self.data_context {
            let local_sip = format!(
                "{}:{}",
                self.config.addr,
                self.config.udp_port.unwrap_or(5060),
            );
            let ep = inner.endpoint.inner.clone();
            let dc = dc.clone();
            crate::proxy::trunk_health::spawn_health_loop(
                move || dc.trunks_snapshot(),
                trunk_health_states,
                ep,
                local_sip,
                30u64,
                inner.cancel_token.clone(),
            );
        }

        advertised_methods
            .set(allow_methods.clone())
            .map_err(|_| anyhow!("advertised SIP methods already initialized"))?;
        inner.endpoint.inner.allows.lock().replace(allow_methods);
        Ok(SipServer {
            inner,
            modules: Arc::new(modules),
        })
    }
}

