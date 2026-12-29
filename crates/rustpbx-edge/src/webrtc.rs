use crate::metrics::Metrics;
use anyhow::{anyhow, bail};
use std::{net::SocketAddr, sync::Arc};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};
use tracing::info;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const READ_CHUNK: usize = 8 * 1024;

#[derive(Debug, Clone)]
pub struct ParsedUpstream {
    pub authority: String,
    pub addr: (String, u16),
    pub base_path: String,
}

impl ParsedUpstream {
    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        let (scheme, rest) = raw
            .split_once("://")
            .unwrap_or_else(|| ("http", raw));
        if scheme != "http" {
            bail!("webrtc_upstream only supports http:// in this build");
        }
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, format!("/{}", path.trim_start_matches('/'))),
            None => (rest, "/".to_string()),
        };
        if authority.trim().is_empty() {
            bail!("webrtc_upstream is missing an authority");
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host, port.parse::<u16>()?),
            None => (authority, 80),
        };
        if host.is_empty() {
            bail!("webrtc_upstream is missing a host");
        }
        let base_path = path.trim_end_matches('/').to_string();
        Ok(Self {
            authority: authority.to_string(),
            addr: (host.to_string(), port),
            base_path: if base_path.is_empty() {
                "/".to_string()
            } else {
                base_path
            },
        })
    }

    fn upstream_path(&self, target: &str) -> String {
        let path = if target.starts_with("http://") || target.starts_with("https://") {
            target
                .split_once("://")
                .and_then(|(_, rest)| rest.split_once('/'))
                .map(|(_, path)| format!("/{path}"))
                .unwrap_or_else(|| "/".to_string())
        } else {
            target.to_string()
        };
        if self.base_path == "/" {
            path
        } else {
            format!("{}{}", self.base_path, path)
        }
    }
}

pub async fn read_request_head<S: AsyncRead + Unpin>(socket: &mut S) -> anyhow::Result<(Vec<u8>, usize)> {
    let mut head = Vec::with_capacity(READ_CHUNK);
    let mut chunk = [0u8; READ_CHUNK];
    loop {
        let read = socket.read(&mut chunk).await?;
        if read == 0 {
            bail!("client closed before sending HTTP headers");
        }
        head.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_header_end(&head) {
            return Ok((head, position + 4));
        }
        if head.len() > MAX_HEADER_BYTES {
            bail!("HTTP header is too large");
        }
    }
}

fn find_header_end(head: &[u8]) -> Option<usize> {
    head.windows(4).position(|window| window == b"\r\n\r\n")
}

pub fn request_target(head: &[u8], header_end: usize) -> anyhow::Result<String> {
    let text = std::str::from_utf8(&head[..header_end])?;
    let first_line = text.lines().next().ok_or_else(|| anyhow!("empty HTTP request"))?;
    let target = first_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| anyhow!("malformed HTTP request line"))?;
    Ok(target.to_string())
}

fn is_webrtc_target(target: &str) -> bool {
    let path = if target.starts_with("http://") || target.starts_with("https://") {
        target
            .split_once("://")
            .and_then(|(_, rest)| rest.split_once('/'))
            .map(|(_, path)| format!("/{path}"))
            .unwrap_or_default()
    } else {
        target.to_string()
    };
    path == "/webrtc" || path.starts_with("/webrtc/")
}

fn short_response(status: &str, message: &str) -> Vec<u8> {
    let body = message.as_bytes();
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{message}",
        body.len()
    )
    .into_bytes()
}

pub async fn handle_client<S>(
    mut client: S,
    peer: SocketAddr,
    upstream: Arc<ParsedUpstream>,
    metrics: Arc<Metrics>,
    head: Vec<u8>,
    header_end: usize,
) -> anyhow::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let target = request_target(&head, header_end)?;
    if !is_webrtc_target(&target) {
        client
            .write_all(&short_response("404 Not Found", "not found"))
            .await?;
        return Ok(());
    }

    Metrics::inc(&metrics.webrtc_requests);
    let header = std::str::from_utf8(&head[..header_end])?;
    let mut lines = header.lines();
    let first_line = lines
        .next()
        .ok_or_else(|| anyhow!("empty HTTP request"))?;
    let mut parts = first_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| anyhow!("missing HTTP method"))?;
    let version = parts
        .next()
        .ok_or_else(|| anyhow!("missing HTTP version"))?;

    let mut forwarded = format!("{} {} {}\r\n", method, upstream.upstream_path(&target), version);
    for line in lines {
        if line.is_empty() {
            break;
        }
        if line.to_ascii_lowercase().starts_with("host:") {
            continue;
        }
        forwarded.push_str(line);
        forwarded.push_str("\r\n");
    }
    forwarded.push_str(&format!("Host: {}\r\n", upstream.authority));
    forwarded.push_str(&format!("X-Forwarded-For: {}\r\n", peer.ip()));
    forwarded.push_str("\r\n");

    let mut payload = forwarded.into_bytes();
    payload.extend_from_slice(&head[header_end..]);

    let mut server = TcpStream::connect(&upstream.addr).await?;
    server.write_all(&payload).await?;
    info!(%peer, upstream = %upstream.authority, "edge WebRTC request forwarded");
    tokio::io::copy_bidirectional(&mut client, &mut server).await?;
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

    #[test]
    fn parses_upstream_without_scheme() {
        let upstream = ParsedUpstream::parse("127.0.0.1:18080").must();
        assert_eq!(upstream.authority, "127.0.0.1:18080");
        assert_eq!(upstream.addr, ("127.0.0.1".to_string(), 18080));
        assert_eq!(upstream.base_path, "/");
    }

    #[test]
    fn joins_upstream_base_path() {
        let upstream = ParsedUpstream::parse("http://127.0.0.1:18080/bridge/").must();
        assert_eq!(
            upstream.upstream_path("/webrtc/ws?token=x"),
            "/bridge/webrtc/ws?token=x"
        );
    }

    #[test]
    fn rejects_https_upstream() {
        assert!(ParsedUpstream::parse("https://127.0.0.1:18080").is_err());
    }

    #[test]
    fn allows_only_webrtc_paths() {
        assert!(is_webrtc_target("/webrtc"));
        assert!(is_webrtc_target("/webrtc/ws"));
        assert!(!is_webrtc_target("/metrics"));
    }
}
