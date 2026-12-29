use crate::{
    config::EdgeConfig,
    is_known_scanner,
    metrics::Metrics,
    sdp::{self, SdpRewrite},
    sip::{build_error_response, has_sdp, hide_topology_headers, parse, sdp_has_srtp},
    SlidingWindowLimiter,
};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
};
use tokio_rustls::TlsAcceptor;
use tracing::{info, warn};

type CallMap = Arc<Mutex<HashMap<String, SocketAddr>>>;
type Limiter = Arc<Mutex<SlidingWindowLimiter>>;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

fn decision(
    raw: &str,
    source_ip: &str,
    policy: &crate::EdgePolicy,
    limiter: &Limiter,
) -> Option<(u16, &'static str)> {
    let Some(message) = parse(raw) else {
        return None;
    };
    let user_agent = message.user_agent.as_deref().unwrap_or_default();
    if policy.scan_block_enabled && is_known_scanner(user_agent) {
        return Some((403, "Forbidden"));
    }
    if message.method.as_deref() == Some("REGISTER") {
        let mut limiter = limiter.lock().unwrap_or_else(|e| e.into_inner());
        if !limiter.allow(source_ip, now_ms()) {
            return Some((429, "Too Many Requests"));
        }
    }
    // Security policy: when SRTP is mandatory, an INVITE whose SDP offers only
    // plain RTP is rejected instead of silently downgraded.
    if policy.srtp_required
        && message.method.as_deref() == Some("INVITE")
        && has_sdp(raw)
        && !sdp_has_srtp(raw)
    {
        return Some((488, "Not Acceptable Here"));
    }
    None
}

fn record_decision_metric(metrics: &Metrics, code: u16) {
    match code {
        403 => Metrics::inc(&metrics.blocked_scanners),
        429 => Metrics::inc(&metrics.rate_limited),
        488 => Metrics::inc(&metrics.srtp_rejected),
        _ => {}
    }
}

fn forward_payload(raw: &str, config: &EdgeConfig, metrics: &Metrics) -> String {
    let mut payload = if config.policy.topology_hide {
        hide_topology_headers(raw, &config.public_host)
    } else {
        raw.to_string()
    };
    // Opt-in SDP address/port rewrite; disabled by default. Malformed or
    // unsupported SDP is forwarded unchanged (fail-open) and counted.
    let Some(sdp_config) = config.sdp_rewrite.as_ref().filter(|cfg| cfg.enabled) else {
        return payload;
    };
    match SdpRewrite::from_config(sdp_config) {
        Ok(Some(rules)) => match sdp::rewrite_sip_message(&payload, &rules) {
            Ok(Some(rewritten)) => {
                Metrics::inc(&metrics.sdp_rewritten);
                payload = rewritten;
            }
            Ok(None) => {}
            Err(error) => {
                Metrics::inc(&metrics.sdp_rewrite_failed);
                warn!(%error, "edge SDP rewrite skipped (fail-open)");
            }
        },
        Ok(None) => {}
        Err(error) => {
            Metrics::inc(&metrics.sdp_rewrite_failed);
            warn!(%error, "edge SDP rewrite config rejected (fail-open)");
        }
    }
    payload
}

pub async fn serve_udp(
    config: Arc<EdgeConfig>,
    metrics: Arc<Metrics>,
    limiter: Limiter,
) -> anyhow::Result<()> {
    let listen: SocketAddr = config.sip_listen.parse()?;
    let upstream: SocketAddr = config.sip_upstream.parse()?;
    let socket = UdpSocket::bind(listen).await?;
    let call_map: CallMap = Arc::new(Mutex::new(HashMap::new()));
    info!(%listen, %upstream, "edge SIP UDP proxy listening");

    let mut buffer = vec![0u8; 65_535];
    loop {
        let (length, peer) = socket.recv_from(&mut buffer).await?;
        let raw = String::from_utf8_lossy(&buffer[..length]).to_string();
        let Some(message) = parse(&raw) else {
            continue;
        };

        if message.is_response {
            Metrics::inc(&metrics.sip_responses);
            if let Some(call_id) = &message.call_id {
                let client = call_map
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(call_id)
                    .copied();
                if let Some(client) = client {
                    socket.send_to(&buffer[..length], client).await?;
                }
            }
            continue;
        }

        Metrics::inc(&metrics.sip_requests);
        if let Some((code, reason)) = decision(&raw, &peer.ip().to_string(), &config.policy, &limiter)
        {
            record_decision_metric(&metrics, code);
            let response = build_error_response(&raw, code, reason);
            socket.send_to(response.as_bytes(), peer).await?;
            continue;
        }

        if let Some(call_id) = &message.call_id {
            call_map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(call_id.clone(), peer);
        }
        let forwarded = forward_payload(&raw, &config, &metrics);
        socket.send_to(forwarded.as_bytes(), upstream).await?;
        Metrics::inc(&metrics.forwarded);
    }
}

pub async fn serve_tcp(
    config: Arc<EdgeConfig>,
    metrics: Arc<Metrics>,
    limiter: Limiter,
) -> anyhow::Result<()> {
    let listen: SocketAddr = config
        .tcp_listen
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("tcp_listen missing"))?
        .parse()?;
    let upstream: SocketAddr = config
        .tcp_upstream
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("tcp_upstream missing"))?
        .parse()?;
    let listener = TcpListener::bind(listen).await?;
    info!(%listen, %upstream, "edge SIP TCP proxy listening");

    loop {
        let (client, peer) = listener.accept().await?;
        let config = config.clone();
        let metrics = metrics.clone();
        let limiter = limiter.clone();
        tokio::spawn(async move {
            if let Err(error) = handle_tcp(client, peer.ip().to_string(), upstream, config, metrics, limiter).await
            {
                warn!(%error, "edge TCP session ended");
            }
        });
    }
}

pub async fn serve_tls(
    config: Arc<EdgeConfig>,
    metrics: Arc<Metrics>,
    limiter: Limiter,
    acceptor: TlsAcceptor,
) -> anyhow::Result<()> {
    let listen: SocketAddr = config
        .tls_listen
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("tls_listen missing"))?
        .parse()?;
    let upstream: SocketAddr = config
        .tls_upstream
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("tls_upstream missing"))?
        .parse()?;
    let listener = TcpListener::bind(listen).await?;
    info!(%listen, %upstream, "edge SIP TLS proxy listening");

    loop {
        let (client, peer) = listener.accept().await?;
        let config = config.clone();
        let metrics = metrics.clone();
        let limiter = limiter.clone();
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            match acceptor.accept(client).await {
                Ok(stream) => {
                    if let Err(error) = handle_stream(
                        stream,
                        peer.ip().to_string(),
                        upstream,
                        config,
                        metrics,
                        limiter,
                    )
                    .await
                    {
                        warn!(%error, "edge SIP TLS session ended");
                    }
                }
                Err(error) => warn!(%error, "edge SIP TLS handshake failed"),
            }
        });
    }
}

async fn handle_tcp(
    client: TcpStream,
    source_ip: String,
    upstream: SocketAddr,
    config: Arc<EdgeConfig>,
    metrics: Arc<Metrics>,
    limiter: Limiter,
) -> anyhow::Result<()> {
    handle_stream(client, source_ip, upstream, config, metrics, limiter).await
}

async fn handle_stream<S>(
    mut client: S,
    source_ip: String,
    upstream: SocketAddr,
    config: Arc<EdgeConfig>,
    metrics: Arc<Metrics>,
    limiter: Limiter,
) -> anyhow::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut first = vec![0u8; 65_535];
    let length = client.read(&mut first).await?;
    let raw = String::from_utf8_lossy(&first[..length]).to_string();
    Metrics::inc(&metrics.sip_requests);

    if let Some((code, reason)) = decision(&raw, &source_ip, &config.policy, &limiter) {
        record_decision_metric(&metrics, code);
        let response = build_error_response(&raw, code, reason);
        client.write_all(response.as_bytes()).await?;
        return Ok(());
    }

    let forwarded = forward_payload(&raw, &config, &metrics);
    let mut upstream = TcpStream::connect(upstream).await?;
    upstream.write_all(forwarded.as_bytes()).await?;
    Metrics::inc(&metrics.forwarded);
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const INVITE_PLAIN: &str = "INVITE sip:bob@sip.example.com SIP/2.0\r\n\
Via: SIP/2.0/UDP 10.0.0.8:5060;branch=z9hG4bK1\r\n\
From: <sip:alice@10.0.0.8>;tag=1\r\n\
To: <sip:bob@sip.example.com>\r\n\
Call-ID: inv-1\r\n\
CSeq: 1 INVITE\r\n\
Content-Type: application/sdp\r\n\
Content-Length: 31\r\n\r\n\
v=0\r\nm=audio 4000 RTP/AVP 0 8\r\n";

    const INVITE_SRTP: &str = "INVITE sip:bob@sip.example.com SIP/2.0\r\n\
Via: SIP/2.0/UDP 10.0.0.8:5060;branch=z9hG4bK2\r\n\
From: <sip:alice@10.0.0.8>;tag=1\r\n\
To: <sip:bob@sip.example.com>\r\n\
Call-ID: inv-2\r\n\
CSeq: 1 INVITE\r\n\
Content-Type: application/sdp\r\n\
Content-Length: 70\r\n\r\n\
v=0\r\nm=audio 4000 RTP/SAVP 0\r\na=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:x\r\n";

    #[test]
    fn srtp_policy_rejects_plain_rtp_invite() {
        let policy = crate::EdgePolicy::default();
        assert!(policy.srtp_required);
        let limiter: Limiter = Arc::new(Mutex::new(SlidingWindowLimiter::new(10, 60)));
        assert_eq!(
            decision(INVITE_PLAIN, "10.0.0.9", &policy, &limiter),
            Some((488, "Not Acceptable Here"))
        );
        assert_eq!(decision(INVITE_SRTP, "10.0.0.9", &policy, &limiter), None);
    }

    #[test]
    fn sdp_rewrite_switch_controls_forward_payload_and_counts_metrics() {
        let mut config = EdgeConfig::default();
        config.policy.topology_hide = false;
        let metrics = Metrics::default();
        // Disabled by default: forwarded bytes are unchanged.
        assert_eq!(forward_payload(INVITE_PLAIN, &config, &metrics), INVITE_PLAIN);
        assert_eq!(metrics.sdp_rewritten.load(std::sync::atomic::Ordering::Relaxed), 0);

        config.sdp_rewrite = Some(crate::SdpRewriteConfig {
            enabled: true,
            external_ip: Some("203.0.113.10".to_string()),
            port_map: Some(crate::SdpPortMap {
                internal_start: 4000,
                internal_end: 4099,
                external_start: 5000,
            }),
            rewrite_candidates: true,
        });
        let rewritten = forward_payload(INVITE_PLAIN, &config, &metrics);
        assert!(rewritten.contains("m=audio 5000 RTP/AVP 0 8\r\n"));
        assert_eq!(metrics.sdp_rewritten.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(metrics.sdp_rewrite_failed.load(std::sync::atomic::Ordering::Relaxed), 0);

        // Malformed SDP: fail-open, original payload kept, failure counted.
        let malformed = INVITE_PLAIN.replace("Content-Length: 31", "Content-Length: 0");
        let passthrough = forward_payload(&malformed, &config, &metrics);
        assert!(passthrough.contains("m=audio 4000 RTP/AVP 0 8\r\n"));
        assert_eq!(metrics.sdp_rewrite_failed.load(std::sync::atomic::Ordering::Relaxed), 1);
    }
}
