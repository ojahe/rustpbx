#[cfg(test)]
use super::*;

#[cfg(test)]
mod contact_uri_tests {
        trait Must<T> {
        fn must(self) -> T;
    }

    impl<T> Must<T> for Option<T> {
        fn must(self) -> T {
            match self {
                Some(value) => value,
                None => panic!("unexpected None"),
            }
        }
    }

    impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
        fn must(self) -> T {
            match self {
                Ok(value) => value,
                Err(error) => panic!("unexpected error: {error:?}"),
            }
        }
    }

    use super::*;
    use crate::config::{ClusterPeer, SipContactConfig};
    use rsipstack::sip::HostWithPort;

    #[tokio::test]
    async fn transaction_log_correlation_preserves_complete_sip_call_id() {
        use crate::proxy::tests::common::{create_test_request, create_test_server, create_transaction};

        let (logs, _log_guard, _interest) = crate::log_capture::LogCapture::start();
        let (inner, config) = create_test_server().await;
        let proxy = SipServer {
            modules: Arc::new(vec![Box::new(crate::proxy::call::CallModule::new(config, inner.clone()))]),
            inner,
        };
        let mut request = create_test_request(rsipstack::sip::Method::Options, "alice", None, "example.test", None);
        request.headers.unique_push(rsipstack::sip::Header::To(
            rsipstack::sip::headers::To::new("<sip:alice@example.test>;tag=remote-tag")));
        let call_id = request.call_id_header().must().value().to_string();
        let (tx, _endpoint) = create_transaction(request).await;
        let (sender, incoming) = tokio::sync::mpsc::unbounded_channel();
        sender.send(tx).must();
        drop(sender);
        proxy.handle_incoming(incoming).await.must();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !logs.text().contains("transaction processed in") {
                tokio::task::yield_now().await;
            }
        }).await.must();
        let text = logs.text();
        for message in ["call transaction begin", "transaction processed in"] {
            let line = text.lines().find(|line| line.contains(message)).must();
            let actual = line.split_whitespace()
                .find_map(|field| field.strip_prefix("call_id=")).must();
            assert_eq!(actual.trim_matches('"'), call_id, "{line}");
        }
        let found = logs.search(&call_id).await;
        assert!(found.iter().any(|line| line.contains("call transaction begin")));
        assert!(found.iter().any(|line| line.contains("transaction processed in")));
        proxy.stop();
    }

    #[tokio::test]
    async fn incoming_udp_contact_uses_packet_source_and_local_network_policy() -> anyhow::Result<()> {
        use crate::proxy::tests::common::{create_test_request, create_test_server_with_config};
        use rsipstack::transaction::key::{TransactionKey, TransactionRole};
        use rsipstack::transport::{TransportEvent, udp::UdpInner};

        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let local = socket.local_addr()?;
        let external = SocketAddr::new("203.0.113.10".parse()?, local.port());
        let connection = UdpConnection::attach(
            UdpInner { conn: std::sync::Arc::new(socket), addr: local.into() }, Some(external), None,
        ).await;
        let peer = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        // The SIP headers claim a public host; only the packet source is LAN.
        let request = create_test_request(rsipstack::sip::Method::Invite, "alice", None, "198.51.100.20", None);
        peer.send_to(request.to_string().as_bytes(), local).await?;
        let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
        let event = tokio::select! {
            result = connection.serve_loop(sender) => panic!("UDP receive loop stopped: {result:?}"),
            event = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv()) => event?.must(),
        };
        let TransportEvent::Incoming(rsipstack::sip::SipMessage::Request(request), connection, _) = event else {
            panic!("expected incoming UDP INVITE");
        };
        assert_eq!(connection.get_addr().addr.to_string(), external.to_string());
        let (server, _) = create_test_server_with_config(ProxyConfig {
            addr: "0.0.0.0".into(),
            udp_port: Some(local.port()),
            ..Default::default()
        }).await;
        let key = TransactionKey::from_request(&request, TransactionRole::Server)?;
        let tx = Transaction::new_server(key, request, server.endpoint.inner.clone(), Some(connection));
        for (always_bind, lan_enabled, expected) in [
            (false, true, "127.0.0.1"),
            (false, false, "203.0.113.10"),
            (true, false, "127.0.0.1"),
        ] {
            server.sip_contact_config.store(Arc::new(SipContactConfig {
                sip_external_ip: Some("203.0.113.10".into()),
                contact_lan_use_bind: lan_enabled,
                sip_contact_always_bind: always_bind,
                ..Default::default()
            }));
            let contact = server.contact_uri_for_transaction(&tx).must();
            assert_eq!(contact.host_with_port.host.to_string(), expected);
            assert_eq!(contact.host_with_port.port, Some(local.port().into()));
        }
        Ok(())
    }

    #[tokio::test]
    async fn outgoing_contact_uses_our_listener_port() -> anyhow::Result<()> {
        use crate::proxy::tests::common::create_test_server_with_config;
        let (server, _) = create_test_server_with_config(ProxyConfig {
            addr: "0.0.0.0".into(),
            udp_port: Some(15070),
            ..Default::default()
        }).await;
        server.sip_contact_config.store(Arc::new(SipContactConfig {
            sip_external_ip: Some("203.0.113.10".into()),
            ..Default::default()
        }));
        for transport in [Transport::Ws, Transport::Wss] {
            let target = crate::call::Location {
                aor: "sip:browser@client.invalid;transport=ws".try_into()?,
                destination: Some(sip_addr("127.0.0.1:25070", Some(transport))),
                ..Default::default()
            };
            let contact = server.contact_uri_for_location(&target).must();
            assert_eq!(contact.host_with_port.to_string(), "127.0.0.1:15070");
        }
        server.proxy_config.store(Arc::new(ProxyConfig {
            addr: "0.0.0.0".into(),
            udp_port: Some(15070),
            tcp_port: Some(15071),
            tls_port: Some(15072),
            ws_port: Some(15073),
            ..Default::default()
        }));
        for (transport, port) in [
            (Transport::Udp, 15070),
            (Transport::Tcp, 15071),
            (Transport::Tls, 15072),
            (Transport::Ws, 15073),
            (Transport::Wss, 15073),
        ] {
            let target = crate::call::Location {
                aor: "sip:callee@127.0.0.1:25070".try_into()?,
                destination: Some(sip_addr("127.0.0.1:25070", Some(transport))),
                ..Default::default()
            };
            let contact = server.contact_uri_for_location(&target).must();
            assert_eq!(contact.host_with_port.to_string(), format!("127.0.0.1:{port}"));
        }
        Ok(())
    }

    fn sip_addr(value: &str, transport: Option<Transport>) -> SipAddr {
        SipAddr {
            r#type: transport,
            addr: HostWithPort::try_from(value).must(),
        }
    }

    #[test]
    fn contact_uri_uses_tls_listener_address_and_transport() {
        let addr = sip_addr("[2001:db8::20]:5061", Some(Transport::Tls));

        let uri = build_contact_uri("rustpbx", &addr, Some(Transport::Udp));

        assert_eq!(
            uri.to_string(),
            "sips:rustpbx@[2001:db8::20]:5061;transport=TLS"
        );
    }

    #[test]
    fn contact_uri_falls_back_to_connection_transport() {
        let addr = sip_addr("[2001:db8::20]:5061", None);

        let uri = build_contact_uri("rustpbx", &addr, Some(Transport::Tls));

        assert_eq!(
            uri.to_string(),
            "sips:rustpbx@[2001:db8::20]:5061;transport=TLS"
        );
    }

    #[test]
    fn contact_uri_from_listener_not_ephemeral_port() {
        let proxy = ProxyConfig {
            addr: "192.168.10.252".to_string(),
            udp_port: Some(5060),
            tls_port: Some(5061),
            ..ProxyConfig::default()
        };
        let contact = SipContactConfig {
            sip_external_ip: Some("203.0.113.10".to_string()),
            contact_lan_use_bind: true,
            ..Default::default()
        };
        let addr = crate::proxy::sip_contact::build_contact_sip_addr(
            &proxy,
            &contact,
            Some("203.0.113.10"),
            Transport::Tls,
            Some("127.0.0.1".parse().must()),
        )
        .must();
        assert_eq!(addr.addr.to_string(), "192.168.10.252:5061");
        assert_eq!(addr.r#type, Some(Transport::Tls));
    }

    #[test]
    fn udp_contact_uri_does_not_add_transport_parameter() {
        let addr = sip_addr("192.0.2.20:5060", Some(Transport::Udp));

        let uri = build_contact_uri("rustpbx", &addr, None);

        assert_eq!(uri.to_string(), "sip:rustpbx@192.0.2.20:5060");
    }

    #[test]
    fn realm_listen_matches_exact_listener_host_and_port() {
        let listens = vec![
            ("192.168.1.10".to_string(), Some(15060u16)),
            ("pbx.example.com".to_string(), Some(5060u16)),
        ];
        assert!(SipServerInner::realm_matches_listen_addrs(
            "pbx.example.com",
            Some(5060),
            &listens,
            false
        ));
        assert!(SipServerInner::realm_matches_listen_addrs(
            "192.168.1.10",
            Some(15060),
            &listens,
            false
        ));
    }

    #[test]
    fn realm_listen_matches_listener_host_without_port_in_realm() {
        let listens = vec![("192.168.1.10".to_string(), Some(15060u16))];
        // Callee realm with no ":port" → port None → any bound port matches.
        assert!(SipServerInner::realm_matches_listen_addrs(
            "192.168.1.10",
            None,
            &listens,
            false
        ));
    }

    #[test]
    fn realm_listen_rejects_wrong_port_on_matching_host() {
        let listens = vec![("192.168.1.10".to_string(), Some(15060u16))];
        assert!(!SipServerInner::realm_matches_listen_addrs(
            "192.168.1.10",
            Some(9999),
            &listens,
            false
        ));
        assert!(!SipServerInner::realm_matches_listen_addrs(
            "192.168.1.10",
            Some(5060),
            &listens,
            false
        ));
    }

    #[test]
    fn realm_listen_wildcard_bind_matches_only_when_realms_empty() {
        let listens = vec![("0.0.0.0".to_string(), Some(15060u16))];
        // realms empty → wildcard bind answers any host on its bound port.
        assert!(SipServerInner::realm_matches_listen_addrs(
            "any.provider.net",
            Some(15060),
            &listens,
            true
        ));
        // realms configured → wildcard bind must NOT claim foreign hosts.
        assert!(!SipServerInner::realm_matches_listen_addrs(
            "any.provider.net",
            Some(15060),
            &listens,
            false
        ));
        // Still port-sensitive on the wildcard bind.
        assert!(!SipServerInner::realm_matches_listen_addrs(
            "8.8.8.8",
            Some(5060),
            &listens,
            true
        ));
    }

    #[test]
    fn realm_listen_wildcard_ipv6_bind_matches_when_realms_empty() {
        let listens = vec![("::".to_string(), Some(5060u16))];
        assert!(SipServerInner::realm_matches_listen_addrs(
            "203.0.113.9",
            Some(5060),
            &listens,
            true
        ));
        assert!(!SipServerInner::realm_matches_listen_addrs(
            "203.0.113.9",
            Some(5060),
            &listens,
            false
        ));
    }

    /// Regression anchor for the transport-connection leak fix: remote peer
    /// addresses (trunk gateways / NAT'd UAs / disconnected WS clients
    /// accumulated in the transport connection cache) must never satisfy a
    /// same-realm check. The old `endpoint.get_addrs()` path consulted them,
    /// so a callee realm that happened to equal a cached remote `ip:port`
    /// was routed internally and blackholed.
    #[test]
    fn realm_listen_ignores_remote_connection_addresses() {
        let listens = vec![("10.0.0.5".to_string(), Some(5060u16))];
        // A remote trunk peer cached in the connection table.
        assert!(!SipServerInner::realm_matches_listen_addrs(
            "1.2.3.4",
            Some(5080),
            &listens,
            false
        ));
        // Remote host that even shares our listen port.
        assert!(!SipServerInner::realm_matches_listen_addrs(
            "1.2.3.4",
            Some(5060),
            &listens,
            false
        ));
    }

    #[test]
    fn realm_listen_empty_snapshot_never_matches() {
        // Defensive: a server with no captured listeners must not claim
        // same-realm via this path (call falls through to user_backend).
        let listens: Vec<(String, Option<u16>)> = vec![];
        assert!(!SipServerInner::realm_matches_listen_addrs(
            "192.168.1.10",
            Some(5060),
            &listens,
            true
        ));
    }

    #[test]
    fn resolve_cluster_self_addr_matches_peer_sip_port_against_local_listener() {
        let peers = vec![
            ClusterPeer {
                addr: "172.25.224.232".to_string(),
                sip_port: 15060,
                ami_port: 13080,
            },
            ClusterPeer {
                addr: "172.25.225.2".to_string(),
                sip_port: 15060,
                ami_port: 13080,
            },
        ];
        // This node is the first peer (Node B); its listener matches peer[0].
        let local_addrs = vec![
            "172.25.224.232:15060".to_string(),
            "192.0.2.247:15060".to_string(),
        ];

        let result = resolve_cluster_self_addr(&peers, &local_addrs).must();

        assert_eq!(result.addr.to_string(), "172.25.224.232:15060");
        assert!(result.r#type.is_none());
    }

    #[test]
    fn resolve_cluster_self_addr_returns_none_when_no_peer_matches() {
        let peers = vec![ClusterPeer {
            addr: "10.0.0.1".to_string(),
            sip_port: 5060,
            ami_port: 5038,
        }];
        let local_addrs = vec!["172.25.224.232:15060".to_string()];

        assert!(resolve_cluster_self_addr(&peers, &local_addrs).is_none());
    }

    #[test]
    fn resolve_cluster_self_addr_returns_none_for_empty_peer_list() {
        let local_addrs = vec!["127.0.0.1:15060".to_string()];

        assert!(resolve_cluster_self_addr(&[], &local_addrs).is_none());
    }

    #[test]
    fn resolve_cluster_self_addr_matches_interface_ip_when_listener_is_wildcard() {
        let peers = vec![
            ClusterPeer {
                addr: "172.25.224.232".to_string(),
                sip_port: 15060,
                ami_port: 13080,
            },
            ClusterPeer {
                addr: "172.25.225.2".to_string(),
                sip_port: 15060,
                ami_port: 13080,
            },
        ];
        // Wildcard bind: the endpoint only reports 0.0.0.0, so the listener
        // alone can never match a peers entry. The host interface IP breaks
        // the tie.
        let local_addrs = vec!["0.0.0.0:15060".to_string()];
        let interfaces: std::collections::HashSet<String> =
            ["172.25.225.2".to_string()].into_iter().collect();

        let result =
            resolve_cluster_self_addr_with_interfaces(&peers, &local_addrs, &interfaces).must();

        assert_eq!(result.addr.to_string(), "172.25.225.2:15060");
    }

    #[test]
    fn resolve_cluster_self_addr_wildcard_still_none_when_peer_not_on_any_interface() {
        let peers = vec![ClusterPeer {
            addr: "10.9.9.9".to_string(),
            sip_port: 15060,
            ami_port: 13080,
        }];
        let local_addrs = vec!["0.0.0.0:15060".to_string()];
        let interfaces: std::collections::HashSet<String> =
            ["172.25.225.2".to_string()].into_iter().collect();

        assert!(
            resolve_cluster_self_addr_with_interfaces(&peers, &local_addrs, &interfaces).is_none()
        );
    }

    #[test]
    fn resolve_cluster_self_addr_concrete_bind_does_not_consult_interfaces() {
        // A concrete listener that matches no peer must stay None even when
        // the interface list would have matched — non-wildcard deployments
        // keep the strict listener semantics.
        let peers = vec![ClusterPeer {
            addr: "172.25.224.232".to_string(),
            sip_port: 15060,
            ami_port: 13080,
        }];
        let local_addrs = vec!["192.168.1.10:15060".to_string()];
        let interfaces: std::collections::HashSet<String> =
            ["172.25.224.232".to_string()].into_iter().collect();

        assert!(
            resolve_cluster_self_addr_with_interfaces(&peers, &local_addrs, &interfaces).is_none()
        );
    }

    #[tokio::test]
    async fn reload_proxy_config_swaps_live_snapshot_and_syncs_data_context() {
        use crate::proxy::tests::common::create_test_server;
        use std::io::Write;

        let (server, _) = create_test_server().await;

        let dir = tempfile::tempdir().must();
        let path = dir.path().join("rustpbx.toml");
        let mut file = std::fs::File::create(&path).must();
        let toml = r#"
[proxy]
addr = "0.0.0.0"
rtp_timeout = 42
registrar_expires = 120
dos_enabled = true
session_timer = true
max_ring_time = 45
"#;
        file.write_all(toml.as_bytes()).must();
        drop(file);

        let msg = server
            .reload_proxy_config(path.to_str().must())
            .await
            .must();

        assert!(
            msg.contains("rtp_timeout"),
            "message should mention rtp_timeout, got: {msg}"
        );
        assert_eq!(server.proxy_config.load().rtp_timeout, Some(42));
        assert_eq!(server.proxy_config.load().registrar_expires, Some(120));
        assert!(server.proxy_config.load().dos_enabled);
        assert!(server.proxy_config.load().session_timer);
        assert_eq!(server.proxy_config.load().max_ring_time, Some(45));
        assert!(
            msg.contains("max_ring_time"),
            "message should mention max_ring_time, got: {msg}"
        );
        // data_context must see the same live config.
        assert_eq!(server.data_context.config().rtp_timeout, Some(42));
    }

    #[tokio::test]
    async fn reload_proxy_config_reports_no_changes_when_identical() {
        use crate::proxy::tests::common::create_test_server;
        use std::io::Write;

        let (server, config) = create_test_server().await;

        let dir = tempfile::tempdir().must();
        let path = dir.path().join("rustpbx.toml");
        let mut file = std::fs::File::create(&path).must();
        let toml = format!(
            "\n[proxy]\naddr = \"0.0.0.0\"\nrtp_timeout = {}\n",
            config.rtp_timeout.unwrap_or(15)
        );
        file.write_all(toml.as_bytes()).must();
        drop(file);

        // First reload applies, second is a no-change.
        server
            .reload_proxy_config(path.to_str().must())
            .await
            .must();
        let msg = server
            .reload_proxy_config(path.to_str().must())
            .await
            .must();
        assert!(
            msg.contains("no changes detected"),
            "expected no-op message, got: {msg}"
        );
    }

    /// The live sipflow slot is shared with the app-level upload hooks and
    /// console: `reload_sipflow` storing the new `[sipflow.upload]` must be
    /// visible through it, so HTTP uploaders take effect without a restart.
    #[tokio::test]
    async fn reload_sipflow_propagates_upload_config_to_shared_slot() {
        use crate::proxy::tests::common::create_test_server;
        use std::io::Write;

        let (server, _) = create_test_server().await;
        assert!(server.sipflow_config.load().as_ref().is_none());

        let dir = tempfile::tempdir().must();
        let path = dir.path().join("rustpbx.toml");
        let mut file = std::fs::File::create(&path).must();
        let toml = r#"
[proxy]
addr = "0.0.0.0"

[sipflow]
type = "local"
root = "./config/sipflow"

[sipflow.upload]
type = "http"
url = "https://archive.example.com/upload"
signaling = true
media = false
"#;
        file.write_all(toml.as_bytes()).must();
        drop(file);

        server
            .reload_sipflow(path.to_str().must())
            .await
            .must();

        let cfg = server.sipflow_config.load();
        let upload = match cfg.as_ref() {
            Some(crate::config::SipFlowConfig::Local { upload, .. }) => upload.clone(),
            other => panic!("expected local sipflow config, got {other:?}"),
        };
        let Some(crate::config::SipFlowUploadConfig::Http { url, signaling, .. }) = upload else {
            panic!("expected http upload config after reload");
        };
        assert_eq!(url, "https://archive.example.com/upload");
        assert_eq!(signaling, Some(true));
    }
}
