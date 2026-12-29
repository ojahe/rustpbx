use super::*;

#[derive(Clone)]
pub struct SipServer {
    pub inner: SipServerRef,
    pub(crate) modules: Arc<Vec<Box<dyn ProxyModule>>>,
}
impl SipServer {
    /// Get a clone of the TLS listener for hot-reload support
    pub fn get_tls_listener(&self) -> Option<rsipstack::transport::TlsListenerConnection> {
        self.inner.tls_listener.clone()
    }

    pub async fn serve(&self) -> Result<()> {
        let incoming = self.inner.endpoint.incoming_transactions()?;
        let cancel_token = self.inner.cancel_token.clone();

        if let Some(webhook_config) = &self.inner.proxy_config.load().locator_webhook
            && let Some(events) = &self.inner.locator_events
        {
            let rx = events.subscribe();
            crate::utils::spawn(super::locator_webhook::handle_locator_webhook(
                webhook_config.clone(),
                rx,
            ));
        }

        // Spawn registry cleanup task
        let registry = self.inner.active_call_registry.clone();
        let cleanup_cancel = cancel_token.clone();
        crate::utils::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

            loop {
                tokio::select! {
                    _ = cleanup_cancel.cancelled() => break,
                    _ = interval.tick() => {
                        let removed = registry.cleanup_stale(std::time::Duration::from_secs(3600));
                        if removed > 0 {
                            tracing::warn!("Cleaned up {} stale registry entries", removed);
                        }
                    }
                }
            }
        });

        // Spawn Prometheus gauge sampling task. In-memory gauges (dialogs,
        // transaction endpoint stats) are refreshed every 5s; locator-backed
        // values (registrations, webrtc locations) every 15s since they may
        // hit the DB.
        let registry_for_metrics = self.inner.active_call_registry.clone();
        let locator_for_metrics = self.inner.locator.clone();
        let endpoint_inner_for_metrics = self.inner.endpoint.inner.clone();
        let runnings_for_metrics = self.inner.runnings_tx.clone();
        let metrics_cancel = cancel_token.clone();
        crate::utils::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut tick_count: u64 = 0;
            loop {
                tokio::select! {
                    _ = metrics_cancel.cancelled() => break,
                    _ = interval.tick() => {
                        tick_count += 1;
                        let count = registry_for_metrics.count();
                        crate::metrics::sip::set_active_dialogs(count);
                        crate::metrics::sip::set_draining(crate::shutdown::is_draining());
                        let heartbeat = registry_for_metrics.heartbeat_stats(120);
                        crate::metrics::session::set_heartbeat_tracked(heartbeat.tracked);
                        crate::metrics::session::set_heartbeat_max_age(heartbeat.max_age_secs);
                        crate::metrics::session::set_heartbeat_stale(heartbeat.stale);
                        let stats = endpoint_inner_for_metrics.get_stats();
                        crate::metrics::transaction::set_endpoint_running(stats.running_transactions);
                        crate::metrics::transaction::set_endpoint_finished(stats.finished_transactions);
                        crate::metrics::transaction::set_endpoint_waiting_ack(stats.waiting_ack);
                        crate::metrics::transaction::set_running(
                            runnings_for_metrics.load(Ordering::Relaxed),
                        );
                        if tick_count % 3 == 0
                            && let Ok(stats) = locator_for_metrics.online_stats().await
                        {
                            crate::metrics::sip::set_active_registrations(stats.online_locations);
                            crate::metrics::sip::set_webrtc_locations(stats.webrtc_locations);
                        }
                    }
                }
            }
        });

        tokio::select! {
            _ = cancel_token.cancelled() => {
                info!("cancelled");
            }
            _ = self.inner.endpoint.serve() => {
                info!("endpoint finished");
            }
            _ = self.handle_incoming(incoming) => {
                info!("incoming transactions stopped");
            }
        };

        for module in self.modules.iter() {
            match module.on_stop().await {
                Ok(_) => {}
                Err(e) => {
                    warn!("failed to stop module {}: {}", module.name(), e);
                }
            }
        }
        info!("stopped");
        Ok(())
    }
    pub fn stop(&self) {
        self.inner.cancel_token.cancel();
    }

    pub fn get_inner(&self) -> SipServerRef {
        self.inner.clone()
    }

    pub(crate) async fn handle_incoming(&self, mut incoming: TransactionReceiver) -> Result<()> {
        while let Some(mut tx) = incoming.recv().await {
            crate::metrics::transaction::received();
            crate::sip_telemetry::SipTelemetry::tx_received();
            let modules = self.modules.clone();

            let token = tx
                .connection
                .as_ref()
                .and_then(|c| c.cancel_token())
                .unwrap_or_else(|| self.inner.cancel_token.clone())
                .child_token();

            let runnings_tx = self.inner.runnings_tx.clone();
            // Set when the per-connection token was cancelled mid-processing
            // (client connection torn down, e.g. drain-time eviction). The
            // 501 "not implemented" fallback below is meaningless on a dead
            // connection and — when the socket is only half-closed — actively
            // misleading: a UA that receives 501 for a REGISTER concludes the
            // registrar does not support REGISTER and may stop re-registering.
            let mut cancelled = false;

            let remote_addr = tx
                .connection
                .as_ref()
                .and_then(|conn| conn.get_remote_addr());
            let source_ip = remote_addr.and_then(crate::proxy::routing::source_addr_ip);
            let source_transport = remote_addr.and_then(|addr| addr.r#type);
            // Log-friendly "ip:port" / transport strings: Display formatting
            // keeps the noisy `Some(...)` Debug wrappers out of the logs.
            let source_addr = remote_addr
                .map(|addr| addr.addr.to_string())
                .unwrap_or_default();
            let source_transport_str = source_transport
                .map(|transport| transport.to_string())
                .unwrap_or_default();

            if let Some(max_concurrency) = self.inner.proxy_config.load().max_concurrency
                && runnings_tx.load(Ordering::Relaxed) >= max_concurrency
            {
                warn!(
                    key = %tx.key,
                    runnings = runnings_tx.load(Ordering::Relaxed),
                    "max concurrency reached, not process this transaction"
                );
                crate::metrics::transaction::rejected("max_concurrency");
                tx.reply(rsipstack::sip::StatusCode::ServiceUnavailable)
                    .await
                    .ok();
                continue;
            }
            // Graceful shutdown (drain): while draining, reject out-of-dialog
            // requests so the node does not take on unbounded new work.
            // In-dialog requests (To-tag present, e.g. BYE / re-INVITE /
            // ACK) keep flowing so active calls can finish cleanly. Health
            // probes answer 500 to signal the draining state to the load
            // balancer.
            //
            // Exempted in ALL modes:
            // - REGISTER: a registration refresh is not a new call, and
            //   refusing it during a rolling handover strands every
            //   WebSocket agent — their periodic re-registers land on the
            //   draining generation (flow affinity), get 503'd, and the
            //   agent is offline until the successor takes over and they
            //   reconnect (dev-1 2026-12-09 10:49:58: REGISTER 503'd
            //   mid-window on the xwork UA).
            // - INVITE and its CANCEL (2026-12-10 lc2enl4en): a NEW call
            //   placed by an agent whose WebSocket still belongs to the
            //   draining generation used to be rejected 503 — the
            //   idle-connection eviction reconnects idle agents onto the
            //   successor, but a connection WITH a live call is kept, and a
            //   second call placed on that kept connection was unreachable
            //   from the successor. Accepting the INVITE lets the draining
            //   generation serve it normally; the drain cap
            //   (rolling.rs drain_cap_secs) still bounds its lifetime, so
            //   the handover completes even with continuing call volume.
            //   CANCEL rides along: a CANCEL's To header carries no tag
            //   (the cancelled INVITE has no final response yet), so
            //   rejecting CANCEL here would make the hangup button dead
            //   during the drain window while the INVITE kept ringing.
            // The decision itself lives in `shutdown::drain_reject_code`
            // (unit-tested there): draining + out-of-dialog + not exempt +
            // the deployment kept `[rolling] drain_reply_5xx` on.
            if let Some(code) = crate::shutdown::drain_reject_code(
                &tx.original.method,
                tx.original
                    .to_header()
                    .and_then(|to| to.tag())
                    .ok()
                    .flatten()
                    .as_deref(),
            ) {
                crate::metrics::transaction::rejected("shutting_down");
                warn!(
                    key = %tx.key,
                    method = %tx.original.method,
                    "draining: rejecting out-of-dialog request"
                );
                tx.reply(code).await.ok();
                continue;
            }
            // Configured conference discovery is a service request, not an
            // unsolicited out-of-dialog probe. It still passes through modules.
            let conference_options = if tx.original.method == rsipstack::sip::Method::Options {
                let uri = tx.original.uri.to_string();
                self.inner.proxy_config.load().conference_factory_uri.as_deref() == Some(uri.as_str())
                    || self.inner.conference_server.list_conferences_detail().await.iter()
                        .any(|room| room.focus_uri.as_deref() == Some(uri.as_str()))
            } else { false };
            // Spam protection for out-of-dialog requests
            if self.inner.ignore_out_of_dialog_request && !conference_options
                && matches!(
                    tx.original.method,
                    rsipstack::sip::Method::Options
                        | rsipstack::sip::method::Method::Info
                        | rsipstack::sip::method::Method::Refer
                        | rsipstack::sip::method::Method::Update
                )
            {
                let to_tag = tx
                    .original
                    .to_header()
                    .and_then(|to| to.tag())
                    .ok()
                    .flatten();
                if to_tag.is_none() {
                    let via_ip = crate::proxy::routing::extract_via_ip(&tx.original);
                    let via_ip_str = via_ip
                        .map(|ip| ip.to_string())
                        .unwrap_or_else(|| "unknown".to_string());
                    if tx.original.method == rsipstack::sip::Method::Options {
                        let from_websocket = matches!(
                            source_transport,
                            Some(Transport::Ws | Transport::Wss)
                        );
                        let from_trusted_proxy = source_ip.is_some_and(|ip| {
                            self.inner
                                .proxy_config
                                .load()
                                .trusted_proxies
                                .iter()
                                .filter_map(|proxy| {
                                    crate::proxy::routing::parse_trusted_proxy(proxy)
                                })
                                .any(|network| network.contains(&ip))
                        });
                        let source_port = remote_addr
                            .and_then(|addr| addr.addr.port.map(|p| p.0));
                        let is_trunk = if let Some(ref ip) = via_ip {
                            let inbound_trunks = self.inner.data_context.acl_inbound_trunks.load();
                            let source_network = ipnet::IpNet::from(*ip);
                            inbound_trunks.cover_values(&source_network).any(|candidates| {
                                candidates
                                    .iter()
                                    .any(|c| c.port.is_none() || c.port == source_port)
                            })
                        } else {
                            false
                        };
                        if from_websocket || is_trunk || from_trusted_proxy {
                            info!(key = %tx.key, via_ip = %via_ip_str, source = %source_addr, transport = %source_transport_str, "responding 200 OK to connectivity OPTIONS");
                            tx.reply(rsipstack::sip::StatusCode::OK).await.ok();
                            continue;
                        }
                        if matches!(
                            tx.connection.as_ref(),
                            Some(
                                SipConnection::Channel(_)
                                    | SipConnection::WebSocket(_)
                            )
                        ) {
                            info!(key = %tx.key, via_ip = %via_ip_str, "responding 200 OK OPTIONS (websocket keepalive)");
                            tx.reply(rsipstack::sip::StatusCode::OK).await.ok();
                            continue;
                        }
                    }
                    debug!(key = %tx.key, via_ip = %via_ip_str, "ignoring out-of-dialog {} request", tx.original.method);
                    continue;
                }
            }
            crate::utils::spawn(async move {
                runnings_tx.fetch_add(1, Ordering::Relaxed);
                let start_time = Instant::now();
                let call_id = tx.original.call_id_header().ok().map(|header| header.value().to_string());
                let cookie = TransactionCookie::from(&tx.key);
                let guard = token.clone().drop_guard();
                select! {
                    r = Self::process_transaction(token.clone(), modules, cookie.clone(),  &mut tx) => {
                        let final_status = tx
                            .last_response
                            .as_ref()
                            .map(|r| r.status_code().code().to_string())
                            .unwrap_or_default();
                        match r {
                            Ok(_) => {
                                debug!(call_id = call_id.as_deref(), key = %tx.key, source = %source_addr, final_status = %final_status, "transaction processed in {:?}", start_time.elapsed());
                            },
                            Err(e) => {
                                warn!(call_id = call_id.as_deref(), key = %tx.key, source = %source_addr, final_status = %final_status, "failed to process transaction: {} in {:?}", e, start_time.elapsed());
                            }
                        }
                    }
                    _ = token.cancelled() => {
                        cancelled = true;
                        info!(call_id = call_id.as_deref(), key = %tx.key, "transaction cancelled");
                    }
                };
                crate::metrics::transaction::latency_seconds(start_time.elapsed().as_secs_f64());
                crate::sip_telemetry::SipTelemetry::record_tx_latency(start_time.elapsed());
                runnings_tx.fetch_sub(1, Ordering::Relaxed);
                let is_mid_dialog = tx
                    .original
                    .to_header()
                    .ok()
                    .and_then(|h| h.tag().ok().flatten())
                    .is_some();

                if cancelled {
                    // The connection died mid-transaction: any reply is
                    // undeliverable or misleading (501 on a REGISTER makes
                    // UAs believe the method is unsupported). The client's
                    // own retransmit/reconnect logic recovers.
                    debug!(call_id = call_id.as_deref(), key = %tx.key, "transaction cancelled — skipping 501 fallback reply");
                } else if !matches!(
                    tx.original.method,
                    rsipstack::sip::Method::Bye
                        | rsipstack::sip::Method::Cancel
                        | rsipstack::sip::Method::Ack
                ) && !is_mid_dialog
                    && tx.last_response.is_none()
                    && !cookie.is_spam()
                {
                    tx.reply(rsipstack::sip::StatusCode::NotImplemented)
                        .await
                        .ok();
                }
                let _ = guard;
                Ok::<(), anyhow::Error>(())
            });
        }
        Ok(())
    }

    async fn process_transaction(
        token: CancellationToken,
        modules: Arc<Vec<Box<dyn ProxyModule>>>,
        cookie: TransactionCookie,
        tx: &mut Transaction,
    ) -> Result<()> {
        let call_id = tx.original.call_id_header().ok().map(|header| header.value().to_string());
        for module in modules.iter() {
            match module
                .on_transaction_begin(token.clone(), tx, cookie.clone())
                .await
            {
                Ok(action) => match action {
                    ProxyAction::Continue => {}
                    ProxyAction::Abort => break,
                },
                Err(e) => {
                    warn!(
                        call_id = call_id.as_deref(),
                        key = %tx.key,
                        module = module.name(),
                        "failed to handle transaction: {}",
                        e
                    );
                    if tx.last_response.is_none() {
                        tx.reply(rsipstack::sip::StatusCode::ServerInternalError)
                            .await
                            .ok();
                    }
                    return Ok(());
                }
            }
        }

        for module in modules.iter() {
            match module.on_transaction_end(tx).await {
                Ok(_) => {}
                Err(e) => {
                    warn!(call_id = call_id.as_deref(), key = %tx.key, "failed to handle transaction: {}", e);
                }
            }
        }
        Ok(())
    }
}

