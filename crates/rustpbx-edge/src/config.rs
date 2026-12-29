use crate::EdgePolicy;
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct RtpRelayConfig {
    /// Local UDP address that public clients send RTP/SRTP to.
    pub listen: String,
    /// Upstream PBX RTP address. SRTP payloads are relayed opaquely.
    pub target: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TlsConfig {
    /// PEM certificate chain path (leaf first).
    pub cert_path: String,
    /// PEM private key path (PKCS#8, PKCS#1 or SEC1).
    pub key_path: String,
}

fn default_true() -> bool {
    true
}

/// Linear 1:1 RTP port remapping (`internal_start..=internal_end` maps to
/// `external_start + (port - internal_start)`; ports outside the range are
/// left untouched).
#[derive(Debug, Clone, Deserialize)]
pub struct SdpPortMap {
    pub internal_start: u16,
    pub internal_end: u16,
    pub external_start: u16,
}

/// Opt-in SDP address/port rewriting (disabled by default, fail-open).
#[derive(Debug, Clone, Deserialize)]
pub struct SdpRewriteConfig {
    /// Master switch; when false every SDP body is forwarded verbatim.
    #[serde(default)]
    pub enabled: bool,
    /// Address advertised in `o=`, `c=`, `a=rtcp:` and `a=candidate:` lines.
    #[serde(default)]
    pub external_ip: Option<String>,
    /// Optional RTP port remapping applied to `m=`, `a=rtcp:` and candidate ports.
    #[serde(default)]
    pub port_map: Option<SdpPortMap>,
    /// Rewrite `a=candidate:` address/port lines (default true).
    #[serde(default = "default_true")]
    pub rewrite_candidates: bool,
}

impl Default for SdpRewriteConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            external_ip: None,
            port_map: None,
            rewrite_candidates: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct EdgeConfig {
    /// Public SIP UDP listener.
    pub sip_listen: String,
    /// Upstream RustPBX SIP address.
    pub sip_upstream: String,
    /// Hostname advertised in rewritten Contact/Via headers.
    pub public_host: String,
    /// Optional SIP TCP listener; requires `tcp_upstream`.
    pub tcp_listen: Option<String>,
    pub tcp_upstream: Option<String>,
    /// Optional SIP TLS listener; requires `tls_upstream` and `[tls]`.
    pub tls_listen: Option<String>,
    pub tls_upstream: Option<String>,
    /// Plain HTTP listener for /healthz, /metrics and /webrtc/* reverse proxy.
    pub http_listen: String,
    /// Optional HTTPS listener (same routes as `http_listen`); requires `[tls]`.
    pub https_listen: Option<String>,
    /// TLS certificate/key pair used by `tls_listen` and/or `https_listen`.
    pub tls: Option<TlsConfig>,
    /// When set, /webrtc/* requests are forwarded to this base URL.
    pub webrtc_upstream: Option<String>,
    #[serde(default)]
    pub rtp_relays: Vec<RtpRelayConfig>,
    #[serde(default)]
    pub policy: EdgePolicy,
    /// Optional opt-in SDP address/port rewriting (off by default).
    #[serde(default)]
    pub sdp_rewrite: Option<SdpRewriteConfig>,
}

impl Default for EdgeConfig {
    fn default() -> Self {
        Self {
            sip_listen: "0.0.0.0:15060".to_string(),
            sip_upstream: "127.0.0.1:5060".to_string(),
            public_host: "sip.example.com".to_string(),
            tcp_listen: None,
            tcp_upstream: None,
            tls_listen: None,
            tls_upstream: None,
            http_listen: "0.0.0.0:9090".to_string(),
            https_listen: None,
            tls: None,
            webrtc_upstream: None,
            rtp_relays: Vec::new(),
            policy: EdgePolicy::default(),
            sdp_rewrite: None,
        }
    }
}

impl EdgeConfig {
    pub fn load(path: &str) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("cannot read {path}: {e}"))?;
        let config: Self = toml::from_str(&text)
            .map_err(|e| anyhow::anyhow!("invalid edge config {path}: {e}"))?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        self.sip_listen
            .parse::<std::net::SocketAddr>()
            .map_err(|e| anyhow::anyhow!("invalid sip_listen: {e}"))?;
        self.sip_upstream
            .parse::<std::net::SocketAddr>()
            .map_err(|e| anyhow::anyhow!("invalid sip_upstream: {e}"))?;
        self.http_listen
            .parse::<std::net::SocketAddr>()
            .map_err(|e| anyhow::anyhow!("invalid http_listen: {e}"))?;
        if self.public_host.trim().is_empty() {
            anyhow::bail!("public_host must not be empty");
        }
        if !self.policy.prometheus_path.starts_with('/') {
            anyhow::bail!("policy.prometheus_path must start with '/'");
        }
        if self.tcp_listen.is_some() != self.tcp_upstream.is_some() {
            anyhow::bail!("tcp_listen and tcp_upstream must be set together");
        }
        if let Some(tcp) = &self.tcp_listen {
            tcp.parse::<std::net::SocketAddr>()
                .map_err(|e| anyhow::anyhow!("invalid tcp_listen: {e}"))?;
        }
        if let Some(tcp) = &self.tcp_upstream {
            tcp.parse::<std::net::SocketAddr>()
                .map_err(|e| anyhow::anyhow!("invalid tcp_upstream: {e}"))?;
        }
        if self.tls_listen.is_some() != self.tls_upstream.is_some() {
            anyhow::bail!("tls_listen and tls_upstream must be set together");
        }
        if let Some(tls) = &self.tls_listen {
            tls.parse::<std::net::SocketAddr>()
                .map_err(|e| anyhow::anyhow!("invalid tls_listen: {e}"))?;
        }
        if let Some(tls) = &self.tls_upstream {
            tls.parse::<std::net::SocketAddr>()
                .map_err(|e| anyhow::anyhow!("invalid tls_upstream: {e}"))?;
        }
        if let Some(https) = &self.https_listen {
            https
                .parse::<std::net::SocketAddr>()
                .map_err(|e| anyhow::anyhow!("invalid https_listen: {e}"))?;
        }
        let needs_tls =
            self.tls_listen.is_some() || self.tls_upstream.is_some() || self.https_listen.is_some();
        if needs_tls {
            let Some(tls) = &self.tls else {
                anyhow::bail!("tls_listen/https_listen require a [tls] section");
            };
            if tls.cert_path.trim().is_empty() || tls.key_path.trim().is_empty() {
                anyhow::bail!("tls.cert_path and tls.key_path must not be empty");
            }
        }
        for relay in &self.rtp_relays {
            relay
                .listen
                .parse::<std::net::SocketAddr>()
                .map_err(|e| anyhow::anyhow!("invalid rtp relay listen: {e}"))?;
            relay
                .target
                .parse::<std::net::SocketAddr>()
                .map_err(|e| anyhow::anyhow!("invalid rtp relay target: {e}"))?;
        }
        if let Some(sdp) = &self.sdp_rewrite {
            if let Some(ip) = &sdp.external_ip {
                ip.trim().parse::<std::net::IpAddr>().map_err(|_| {
                    anyhow::anyhow!("invalid sdp_rewrite.external_ip: {ip}")
                })?;
            }
            crate::sdp::SdpRewrite::from_config(sdp)
                .map_err(|e| anyhow::anyhow!("invalid [sdp_rewrite]: {e}"))?;
        }
        Ok(())
    }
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
    fn default_config_is_valid() {
        EdgeConfig::default().validate().must();
    }

    #[test]
    fn tcp_pair_is_mandatory() {
        let mut config = EdgeConfig::default();
        config.tcp_listen = Some("0.0.0.0:5060".to_string());
        assert!(config.validate().is_err());
    }

    #[test]
    fn tls_listener_requires_certificate_config() {
        let mut config = EdgeConfig::default();
        config.https_listen = Some("0.0.0.0:9443".to_string());
        assert!(config.validate().is_err());
        config.tls = Some(crate::TlsConfig {
            cert_path: "cert.pem".to_string(),
            key_path: "key.pem".to_string(),
        });
        config.validate().must();
    }

    #[test]
    fn tls_listener_pair_is_mandatory() {
        let mut config = EdgeConfig::default();
        config.tls = Some(crate::TlsConfig {
            cert_path: "cert.pem".to_string(),
            key_path: "key.pem".to_string(),
        });
        config.tls_listen = Some("0.0.0.0:5061".to_string());
        assert!(config.validate().is_err());
    }

    #[test]
    fn sdp_rewrite_section_parses_and_validates() {
        let parsed: EdgeConfig = match toml::from_str(
            r#"
sip_listen = "0.0.0.0:15060"
sip_upstream = "127.0.0.1:5060"
public_host = "sip.example.com"
http_listen = "0.0.0.0:9090"

[sdp_rewrite]
enabled = true
external_ip = "203.0.113.10"
rewrite_candidates = false

[sdp_rewrite.port_map]
internal_start = 40000
internal_end = 40099
external_start = 50000
"#,
        ) {
            Ok(parsed) => parsed,
            Err(err) => panic!("config parse failed: {err}"),
        };
        assert!(parsed.validate().is_ok());
        let Some(sdp) = parsed.sdp_rewrite.as_ref() else {
            panic!("missing [sdp_rewrite] section");
        };
        assert!(sdp.enabled);
        assert_eq!(sdp.external_ip.as_deref(), Some("203.0.113.10"));
        assert!(!sdp.rewrite_candidates);
        assert_eq!(
            sdp.port_map.as_ref().map(|map| map.external_start),
            Some(50000)
        );

        let mut enabled_without_ip = EdgeConfig::default();
        enabled_without_ip.sdp_rewrite = Some(SdpRewriteConfig {
            enabled: true,
            ..SdpRewriteConfig::default()
        });
        assert!(enabled_without_ip.validate().is_err());

        let mut bad_port_map = EdgeConfig::default();
        bad_port_map.sdp_rewrite = Some(SdpRewriteConfig {
            enabled: true,
            external_ip: Some("203.0.113.10".to_string()),
            port_map: Some(SdpPortMap {
                internal_start: 40000,
                internal_end: 40099,
                external_start: 65500,
            }),
            rewrite_candidates: true,
        });
        assert!(bad_port_map.validate().is_err());

        // Disabled config without external_ip stays valid (default pass-through).
        let mut disabled = EdgeConfig::default();
        disabled.sdp_rewrite = Some(SdpRewriteConfig::default());
        assert!(disabled.validate().is_ok());
    }
}
