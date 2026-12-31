use crate::{
    config::EdgeConfig,
    webrtc::{self, ParsedUpstream, read_request_head, request_target},
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tracing::warn;

#[derive(Debug, Default)]
pub struct Metrics {
    pub sip_requests: AtomicU64,
    pub sip_responses: AtomicU64,
    pub blocked_scanners: AtomicU64,
    pub rate_limited: AtomicU64,
    pub srtp_rejected: AtomicU64,
    pub forwarded: AtomicU64,
    pub rtp_packets: AtomicU64,
    pub rtp_bytes: AtomicU64,
    pub webrtc_requests: AtomicU64,
    pub health_checks: AtomicU64,
    pub sdp_rewritten: AtomicU64,
    pub sdp_rewrite_failed: AtomicU64,
}

impl Metrics {
    pub fn inc(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub fn add(counter: &AtomicU64, amount: u64) {
        counter.fetch_add(amount, Ordering::Relaxed);
    }

    pub fn render(&self) -> String {
        let get = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        format!(
            "# HELP edge_sip_requests_total SIP requests seen by the edge.\n\
             # TYPE edge_sip_requests_total counter\n\
             edge_sip_requests_total {}\n\
             # HELP edge_sip_responses_total SIP responses forwarded to clients.\n\
             # TYPE edge_sip_responses_total counter\n\
             edge_sip_responses_total {}\n\
             # HELP edge_blocked_scanners_total Requests dropped by scanner detection.\n\
             # TYPE edge_blocked_scanners_total counter\n\
             edge_blocked_scanners_total {}\n\
             # HELP edge_rate_limited_total Requests dropped by the register limiter.\n\
             # TYPE edge_rate_limited_total counter\n\
             edge_rate_limited_total {}\n\
             # HELP edge_srtp_rejected_total INVITEs rejected for lacking SRTP.\n\
             # TYPE edge_srtp_rejected_total counter\n\
             edge_srtp_rejected_total {}\n\
             # HELP edge_forwarded_total Requests forwarded upstream.\n\
             # TYPE edge_forwarded_total counter\n\
             edge_forwarded_total {}\n\
             # HELP edge_rtp_packets_total Opaque RTP/SRTP packets relayed.\n\
             # TYPE edge_rtp_packets_total counter\n\
             edge_rtp_packets_total {}\n\
             # HELP edge_rtp_bytes_total RTP/SRTP bytes relayed.\n\
             # TYPE edge_rtp_bytes_total counter\n\
             edge_rtp_bytes_total {}\n\
             # HELP edge_webrtc_requests_total WebRTC signalling requests proxied.\n\
             # TYPE edge_webrtc_requests_total counter\n\
             edge_webrtc_requests_total {}\n\
             # HELP edge_health_checks_total Health check requests served.\n\
             # TYPE edge_health_checks_total counter\n\
             edge_health_checks_total {}\n\
             # HELP edge_sdp_rewritten_total SDP messages rewritten by the edge.\n\
             # TYPE edge_sdp_rewritten_total counter\n\
             edge_sdp_rewritten_total {}\n\
             # HELP edge_sdp_rewrite_failed_total SDP messages passed through unchanged after a rewrite failure.\n\
             # TYPE edge_sdp_rewrite_failed_total counter\n\
             edge_sdp_rewrite_failed_total {}\n",
            get(&self.sip_requests),
            get(&self.sip_responses),
            get(&self.blocked_scanners),
            get(&self.rate_limited),
            get(&self.srtp_rejected),
            get(&self.forwarded),
            get(&self.rtp_packets),
            get(&self.rtp_bytes),
            get(&self.webrtc_requests),
            get(&self.health_checks),
            get(&self.sdp_rewritten),
            get(&self.sdp_rewrite_failed),
        )
    }
}

pub async fn serve(
    listen: String,
    metrics: Arc<Metrics>,
    config: Arc<EdgeConfig>,
) -> anyhow::Result<()> {
    let listener = TcpListener::bind(&listen).await?;
    serve_listener(listener, metrics, config).await
}

/// Plain HTTP (or already-terminated) listener loop. Exposed for tests and for
/// embedding the edge routes behind another TLS terminator.
pub async fn serve_listener(
    listener: TcpListener,
    metrics: Arc<Metrics>,
    config: Arc<EdgeConfig>,
) -> anyhow::Result<()> {
    let upstream = config
        .webrtc_upstream
        .as_deref()
        .map(ParsedUpstream::parse)
        .transpose()?
        .map(Arc::new);
    loop {
        let (socket, peer) = listener.accept().await?;
        let metrics = metrics.clone();
        let upstream = upstream.clone();
        let config = config.clone();
        tokio::spawn(async move {
            if let Err(error) = handle_client(socket, peer, metrics, upstream, config).await {
                warn!(%error, %peer, "edge HTTP session ended");
            }
        });
    }
}

pub async fn serve_tls(
    listen: String,
    acceptor: TlsAcceptor,
    metrics: Arc<Metrics>,
    config: Arc<EdgeConfig>,
) -> anyhow::Result<()> {
    let listener = TcpListener::bind(&listen).await?;
    serve_tls_listener(listener, acceptor, metrics, config).await
}

pub async fn serve_tls_listener(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    metrics: Arc<Metrics>,
    config: Arc<EdgeConfig>,
) -> anyhow::Result<()> {
    let upstream = config
        .webrtc_upstream
        .as_deref()
        .map(ParsedUpstream::parse)
        .transpose()?
        .map(Arc::new);
    loop {
        let (socket, peer) = listener.accept().await?;
        let metrics = metrics.clone();
        let upstream = upstream.clone();
        let config = config.clone();
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            match acceptor.accept(socket).await {
                Ok(stream) => {
                    if let Err(error) =
                        handle_client(stream, peer, metrics, upstream, config).await
                    {
                        warn!(%error, %peer, "edge HTTPS session ended");
                    }
                }
                Err(error) => warn!(%error, %peer, "edge TLS handshake failed"),
            }
        });
    }
}

fn text_response(status: &str, content_type: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

async fn handle_client<S>(
    mut socket: S,
    peer: std::net::SocketAddr,
    metrics: Arc<Metrics>,
    upstream: Option<Arc<ParsedUpstream>>,
    config: Arc<EdgeConfig>,
) -> anyhow::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (head, header_end) = read_request_head(&mut socket).await?;
    let target = request_target(&head, header_end)?;
    if target == "/healthz" || target.starts_with("/healthz?") {
        Metrics::inc(&metrics.health_checks);
        socket
            .write_all(&text_response(
                "200 OK",
                "text/plain; charset=utf-8",
                "ok\n",
            ))
            .await?;
        let _ = socket.shutdown().await;
        return Ok(());
    }
    let prometheus_path = config.policy.prometheus_path.as_str();
    if target == prometheus_path || target.starts_with(&format!("{prometheus_path}?")) {
        let body = metrics.render();
        socket
            .write_all(&text_response(
                "200 OK",
                "text/plain; version=0.0.4",
                &body,
            ))
            .await?;
        let _ = socket.shutdown().await;
        return Ok(());
    }
    if config.policy.webrtc_public_entry
        && (target == "/webrtc" || target.starts_with("/webrtc/"))
    {
        let Some(upstream) = upstream else {
            socket
                .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await?;
            let _ = socket.shutdown().await;
            return Ok(());
        };
        return webrtc::handle_client(socket, peer, upstream, metrics, head, header_end).await;
    }
    socket
        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await?;
    let _ = socket.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    trait Must<T> {
        fn must(self) -> T;
    }

    impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
        fn must(self) -> T {
            match self {
                Ok(value) => value,
                Err(error) => panic!("unexpected error: {error:?}"),
            }
        }
    }

    impl<T> Must<T> for Option<T> {
        fn must(self) -> T {
            match self {
                Some(value) => value,
                None => panic!("unexpected None"),
            }
        }
    }
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, ServerName};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    #[test]
    fn render_contains_all_counters() {
        let metrics = Metrics::default();
        Metrics::inc(&metrics.sip_requests);
        let text = metrics.render();
        assert!(text.contains("edge_sip_requests_total 1"));
        assert!(text.contains("edge_rtp_bytes_total 0"));
        assert!(text.contains("edge_webrtc_requests_total 0"));
        assert!(text.contains("edge_health_checks_total 0"));
        assert!(text.contains("edge_sdp_rewritten_total 0"));
        assert!(text.contains("edge_sdp_rewrite_failed_total 0"));
    }

    #[tokio::test]
    async fn healthz_and_metrics_are_served_over_plain_http() {
        let listener = TcpListener::bind("127.0.0.1:0").await.must();
        let addr = listener.local_addr().must();
        let metrics = Arc::new(Metrics::default());
        let config = Arc::new(EdgeConfig::default());
        let server = tokio::spawn(serve_listener(listener, metrics.clone(), config));

        let mut stream = TcpStream::connect(addr).await.must();
        stream
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .must();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.must();
        let text = String::from_utf8_lossy(&response);
        assert!(text.starts_with("HTTP/1.1 200 OK"), "{text}");
        assert!(text.ends_with("ok\n"), "{text}");
        assert_eq!(metrics.health_checks.load(Ordering::Relaxed), 1);

        let mut stream = TcpStream::connect(addr).await.must();
        stream
            .write_all(b"GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .must();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.must();
        let text = String::from_utf8_lossy(&response);
        assert!(text.contains("edge_health_checks_total 1"), "{text}");

        server.abort();
    }

    #[tokio::test]
    async fn healthz_is_served_over_tls() {
        let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).must();
        let cert_pem = generated.cert.pem();
        let key_pem = generated.signing_key.serialize_pem();
        let server_config =
            crate::tls::server_config_from_pem(cert_pem.as_bytes(), key_pem.as_bytes()).must();
        let acceptor = TlsAcceptor::from(server_config);

        let listener = TcpListener::bind("127.0.0.1:0").await.must();
        let addr = listener.local_addr().must();
        let server = tokio::spawn(serve_tls_listener(
            listener,
            acceptor,
            Arc::new(Metrics::default()),
            Arc::new(EdgeConfig::default()),
        ));

        let mut roots = rustls::RootCertStore::empty();
        for cert in CertificateDer::pem_slice_iter(cert_pem.as_bytes()) {
            roots.add(cert.must()).must();
        }
        #[allow(deprecated)] // ring is the pinned provider for this build
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let client_config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .must()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(client_config));
        let tcp = TcpStream::connect(addr).await.must();
        let mut stream = connector
            .connect(ServerName::try_from("localhost").must(), tcp)
            .await
            .must();
        stream
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .must();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.must();
        let text = String::from_utf8_lossy(&response);
        assert!(text.starts_with("HTTP/1.1 200 OK"), "{text}");
        assert!(text.ends_with("ok\n"), "{text}");

        server.abort();
    }
}
