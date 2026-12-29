#![forbid(unsafe_code)]
//! Independent minimal edge guard proxy for the RustPBX public boundary.
//!
//! Explicit non-goals (see docs/open-source-integration-plan_zh.md §3.4):
//! full SBC, B2BUA, registrar, media transcoding, ICE/TURN server and a
//! general SDP offer/answer engine. TURN is delegated to coturn. This crate
//! owns only SIP proxy policy, topology hiding, scanner/rate protection,
//! opaque RTP/SRTP relay, WebRTC HTTP/WS reverse proxy, TLS termination,
//! health/metrics, plus an opt-in fail-open SDP address/port rewrite
//! (`sdp`, limited to `o=`/`c=`/`m=`/`a=rtcp:`/`a=candidate:`).

pub mod config;
pub mod metrics;
pub mod proxy;
pub mod rtp;
pub mod sdp;
pub mod sip;
pub mod tls;
pub mod webrtc;

pub use config::{EdgeConfig, RtpRelayConfig, SdpPortMap, SdpRewriteConfig, TlsConfig};
pub use webrtc::ParsedUpstream;

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgePolicy {
    pub topology_hide: bool,
    pub scan_block_enabled: bool,
    pub srtp_required: bool,
    pub webrtc_public_entry: bool,
    pub prometheus_path: String,
    pub register_burst_limit: u32,
    pub register_window_secs: u64,
}

impl Default for EdgePolicy {
    fn default() -> Self {
        Self {
            topology_hide: true,
            scan_block_enabled: true,
            srtp_required: true,
            webrtc_public_entry: true,
            prometheus_path: "/metrics".to_string(),
            register_burst_limit: 10,
            register_window_secs: 60,
        }
    }
}

/// Replace the host portion of a SIP Contact with the edge public hostname.
pub fn hide_topology(contact: &str, public_host: &str) -> String {
    let Some((scheme, rest)) = contact.split_once(':') else {
        return public_host.to_string();
    };
    let user = rest.rsplit_once('@').map(|(user, _)| user).unwrap_or(rest);
    format!("{scheme}:{user}@{public_host}")
}

pub fn is_known_scanner(user_agent: &str) -> bool {
    let ua = user_agent.to_ascii_lowercase();
    ["sipvicious", "friendly-scanner", "sipcli", "sipsak"]
        .iter()
        .any(|needle| ua.contains(needle))
}

#[derive(Debug, Clone)]
pub struct SlidingWindowLimiter {
    limit: u32,
    window_ms: u64,
    hits: HashMap<String, VecDeque<u64>>,
}

impl SlidingWindowLimiter {
    pub fn new(limit: u32, window_secs: u64) -> Self {
        Self {
            limit,
            window_ms: window_secs * 1000,
            hits: HashMap::new(),
        }
    }

    /// `now_ms` is injected so policy tests are deterministic.
    pub fn allow(&mut self, key: &str, now_ms: u64) -> bool {
        let cutoff = now_ms.saturating_sub(self.window_ms);
        let entry = self.hits.entry(key.to_string()).or_default();
        while entry.front().is_some_and(|ts| *ts <= cutoff) {
            entry.pop_front();
        }
        if entry.len() as u32 >= self.limit {
            return false;
        }
        entry.push_back(now_ms);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_internal_contact_host() {
        assert_eq!(
            hide_topology("sip:1000@10.0.0.8:5060", "sip.example.com"),
            "sip:1000@sip.example.com"
        );
    }

    #[test]
    fn detects_scanners_case_insensitively() {
        assert!(is_known_scanner("SIPVicious"));
        assert!(!is_known_scanner("RustPBX/0.5"));
    }

    #[test]
    fn sliding_window_blocks_bursts() {
        let mut limiter = SlidingWindowLimiter::new(2, 60);
        assert!(limiter.allow("1.2.3.4", 1000));
        assert!(limiter.allow("1.2.3.4", 2000));
        assert!(!limiter.allow("1.2.3.4", 3000));
        assert!(limiter.allow("5.6.7.8", 3000));
        assert!(limiter.allow("1.2.3.4", 62000));
    }
}
