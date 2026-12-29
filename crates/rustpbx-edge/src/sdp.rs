//! Opt-in, fail-open SDP address/port rewriting for the edge proxy.
//!
//! Scope is deliberately narrow (see `docs/open-source-integration-plan_zh.md`
//! §3.4): only the lines needed to advertise a public address and an RTP port
//! mapping are touched — `o=`, `c=`, `m=`, `a=rtcp:` and (optionally)
//! `a=candidate:`. Unknown attributes, codecs, `a=crypto:` keys and opaque
//! SRTP payloads are preserved verbatim. This is not an SDP offer/answer
//! engine or an SBC; malformed or unsupported SDP is passed through unchanged
//! and counted by the caller (`fail-open`).

use crate::config::SdpRewriteConfig;
use std::fmt;
use std::net::IpAddr;

/// Why an SDP message could not be rewritten. The caller is expected to log
/// the error, increment the failure counter and forward the original bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SdpRewriteError {
    MalformedSdp(&'static str),
    UnsupportedAddressFamily { expected: &'static str, found: String },
}

impl fmt::Display for SdpRewriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedSdp(reason) => write!(f, "malformed SDP: {reason}"),
            Self::UnsupportedAddressFamily { expected, found } => write!(
                f,
                "SDP address family {found} does not match configured external_ip family {expected}"
            ),
        }
    }
}

impl std::error::Error for SdpRewriteError {}

#[derive(Debug, Clone, Copy)]
struct PortMap {
    internal_start: u16,
    internal_end: u16,
    external_start: u16,
}

impl PortMap {
    fn map(&self, port: u16) -> u16 {
        if port >= self.internal_start && port <= self.internal_end {
            self.external_start + (port - self.internal_start)
        } else {
            port
        }
    }
}

/// Parsed, validated rewrite rules. Built once from [`SdpRewriteConfig`].
#[derive(Debug, Clone)]
pub struct SdpRewrite {
    external_ip: IpAddr,
    external_text: String,
    port_map: Option<PortMap>,
    rewrite_candidates: bool,
}

impl SdpRewrite {
    /// Returns `Ok(None)` when rewriting is disabled.
    pub fn from_config(config: &SdpRewriteConfig) -> Result<Option<Self>, String> {
        if !config.enabled {
            return Ok(None);
        }
        let raw = config
            .external_ip
            .as_deref()
            .ok_or_else(|| "sdp_rewrite.external_ip is required when enabled".to_string())?;
        let ip: IpAddr = raw
            .trim()
            .parse()
            .map_err(|_| format!("invalid sdp_rewrite.external_ip: {raw}"))?;
        let port_map = match &config.port_map {
            Some(map) => {
                if map.internal_start == 0 || map.internal_start > map.internal_end {
                    return Err(
                        "sdp_rewrite.port_map requires internal_start in 1..=internal_end".to_string(),
                    );
                }
                let span = u32::from(map.internal_end - map.internal_start);
                if u32::from(map.external_start) + span > u32::from(u16::MAX) {
                    return Err(
                        "sdp_rewrite.port_map external range overflows u16".to_string(),
                    );
                }
                Some(PortMap {
                    internal_start: map.internal_start,
                    internal_end: map.internal_end,
                    external_start: map.external_start,
                })
            }
            None => None,
        };
        Ok(Some(Self {
            external_ip: ip,
            external_text: ip.to_string(),
            port_map,
            rewrite_candidates: config.rewrite_candidates,
        }))
    }

    pub fn external_ip(&self) -> IpAddr {
        self.external_ip
    }

    fn map_port(&self, port: u16) -> u16 {
        match &self.port_map {
            Some(map) if port > 0 => map.map(port),
            _ => port,
        }
    }

    fn addrtype_matches(&self, addrtype: &str) -> Option<&'static str> {
        match addrtype.to_ascii_uppercase().as_str() {
            "IP4" => Some("IP4"),
            "IP6" => Some("IP6"),
            _ => None,
        }
    }

    /// Rewrite an address token for the given SDP `addrtype` (`IP4`/`IP6`).
    /// Returns `Ok(None)` when the address is unspecified (`0.0.0.0`/`::`,
    /// e.g. hold), which must stay untouched.
    fn rewrite_addr(
        &self,
        addr: &str,
        addrtype: &str,
    ) -> Result<Option<String>, SdpRewriteError> {
        let Some(expected) = self.addrtype_matches(addrtype) else {
            return Ok(None);
        };
        let Ok(parsed) = addr.parse::<IpAddr>() else {
            // Hostname / opaque token: leave untouched rather than guessing.
            return Ok(None);
        };
        let matches_external = match (parsed, self.external_ip) {
            (IpAddr::V4(_), IpAddr::V4(_)) | (IpAddr::V6(_), IpAddr::V6(_)) => true,
            _ => false,
        };
        if !matches_external {
            return Err(SdpRewriteError::UnsupportedAddressFamily {
                expected,
                found: addrtype.to_string(),
            });
        }
        if parsed.is_unspecified() {
            return Ok(None);
        }
        Ok(Some(self.external_text.clone()))
    }
}

fn split_line(rest: &str) -> (&str, &str, &str) {
    match rest.find('\n') {
        Some(idx) => {
            let (line, eol) = if rest[..idx].ends_with('\r') {
                (&rest[..idx - 1], "\r\n")
            } else {
                (&rest[..idx], "\n")
            };
            (line, eol, &rest[idx + 1..])
        }
        None => (rest, "", ""),
    }
}

fn rewrite_origin(line: &str, rules: &SdpRewrite) -> Result<Option<String>, SdpRewriteError> {
    let Some(value) = line.strip_prefix("o=") else {
        return Ok(None);
    };
    let parts: Vec<&str> = value.split_whitespace().collect();
    if parts.len() < 6 || !parts[3].eq_ignore_ascii_case("IN") {
        return Ok(None);
    }
    let Some(new_addr) = rules.rewrite_addr(parts[5], parts[4])? else {
        return Ok(None);
    };
    if new_addr == parts[5] {
        return Ok(None);
    }
    let mut rebuilt = parts.clone();
    rebuilt[5] = &new_addr;
    Ok(Some(format!("o={}", rebuilt.join(" "))))
}

fn rewrite_connection(line: &str, rules: &SdpRewrite) -> Result<Option<String>, SdpRewriteError> {
    let Some(value) = line.strip_prefix("c=") else {
        return Ok(None);
    };
    let parts: Vec<&str> = value.split_whitespace().collect();
    if parts.len() < 3 || !parts[0].eq_ignore_ascii_case("IN") {
        return Ok(None);
    }
    let (addr, suffix) = match parts[2].split_once('/') {
        Some((addr, ttl)) => (addr, format!("/{ttl}")),
        None => (parts[2], String::new()),
    };
    let Some(new_addr) = rules.rewrite_addr(addr, parts[1])? else {
        return Ok(None);
    };
    if new_addr == addr {
        return Ok(None);
    }
    let mut rebuilt = parts.clone();
    let combined = format!("{new_addr}{suffix}");
    rebuilt[2] = &combined;
    Ok(Some(format!("c={}", rebuilt.join(" "))))
}

fn rewrite_media(line: &str, rules: &SdpRewrite) -> Result<Option<String>, SdpRewriteError> {
    let Some(value) = line.strip_prefix("m=") else {
        return Ok(None);
    };
    let parts: Vec<&str> = value.split_whitespace().collect();
    if parts.len() < 3 {
        return Ok(None);
    }
    let (port_text, count_suffix) = match parts[1].split_once('/') {
        Some((port, count)) => (port, format!("/{count}")),
        None => (parts[1], String::new()),
    };
    let Ok(port) = port_text.parse::<u16>() else {
        return Ok(None);
    };
    let mapped = rules.map_port(port);
    if mapped == port {
        return Ok(None);
    }
    let mut rebuilt = parts.clone();
    let combined = format!("{mapped}{count_suffix}");
    rebuilt[1] = &combined;
    Ok(Some(format!("m={}", rebuilt.join(" "))))
}

fn rewrite_rtcp(line: &str, rules: &SdpRewrite) -> Result<Option<String>, SdpRewriteError> {
    let Some(value) = line.strip_prefix("a=rtcp:") else {
        return Ok(None);
    };
    let parts: Vec<&str> = value.split_whitespace().collect();
    let Some(first) = parts.first() else {
        return Ok(None);
    };
    let mut rebuilt: Vec<String> = parts.iter().map(|part| (*part).to_string()).collect();
    let mut changed = false;
    if let Ok(port) = first.parse::<u16>() {
        let mapped = rules.map_port(port);
        if mapped != port {
            rebuilt[0] = mapped.to_string();
            changed = true;
        }
    }
    // RFC 3605: `a=rtcp:<port> IN IP4 <addr> [options]`
    if rebuilt.len() >= 4 && rebuilt[1].eq_ignore_ascii_case("IN") {
        if let Some(new_addr) = rules.rewrite_addr(&rebuilt[3], &rebuilt[2])? {
            if new_addr != rebuilt[3] {
                rebuilt[3] = new_addr;
                changed = true;
            }
        }
    }
    if !changed {
        return Ok(None);
    }
    Ok(Some(format!("a=rtcp:{}", rebuilt.join(" "))))
}

fn rewrite_candidate(line: &str, rules: &SdpRewrite) -> Result<Option<String>, SdpRewriteError> {
    if !rules.rewrite_candidates {
        return Ok(None);
    }
    let Some(value) = line.strip_prefix("a=candidate:") else {
        return Ok(None);
    };
    let parts: Vec<&str> = value.split_whitespace().collect();
    // foundation component transport priority address port typ ...
    if parts.len() < 6 {
        return Ok(None);
    }
    let Ok(parsed) = parts[4].parse::<IpAddr>() else {
        // mDNS `.local` or hostname candidates stay byte-identical.
        return Ok(None);
    };
    let matches_external = matches!(
        (parsed, rules.external_ip),
        (IpAddr::V4(_), IpAddr::V4(_)) | (IpAddr::V6(_), IpAddr::V6(_))
    );
    if !matches_external {
        return Err(SdpRewriteError::UnsupportedAddressFamily {
            expected: if matches!(rules.external_ip, IpAddr::V4(_)) {
                "IP4"
            } else {
                "IP6"
            },
            found: if matches!(parsed, IpAddr::V4(_)) {
                "IP4".to_string()
            } else {
                "IP6".to_string()
            },
        });
    }
    let mut rebuilt: Vec<String> = parts.iter().map(|part| (*part).to_string()).collect();
    let mut changed = false;
    if !parsed.is_unspecified() && rebuilt[4] != rules.external_text {
        rebuilt[4] = rules.external_text.clone();
        changed = true;
    }
    if let Ok(port) = parts[5].parse::<u16>() {
        let mapped = rules.map_port(port);
        if mapped != port {
            rebuilt[5] = mapped.to_string();
            changed = true;
        }
    }
    if !changed {
        return Ok(None);
    }
    Ok(Some(format!("a=candidate:{}", rebuilt.join(" "))))
}

fn rewrite_line(line: &str, rules: &SdpRewrite) -> Result<Option<String>, SdpRewriteError> {
    if line.starts_with("o=") {
        return rewrite_origin(line, rules);
    }
    if line.starts_with("c=") {
        return rewrite_connection(line, rules);
    }
    if line.starts_with("m=") {
        return rewrite_media(line, rules);
    }
    if line.starts_with("a=rtcp:") {
        return rewrite_rtcp(line, rules);
    }
    if line.starts_with("a=candidate:") {
        return rewrite_candidate(line, rules);
    }
    Ok(None)
}

/// Rewrite an SDP body, preserving line endings and every untouched line.
/// Returns `Ok(None)` when nothing changed.
pub fn rewrite_sdp_body(
    body: &str,
    rules: &SdpRewrite,
) -> Result<Option<String>, SdpRewriteError> {
    if !body.trim_start().starts_with("v=0") {
        return Err(SdpRewriteError::MalformedSdp("body does not start with v=0"));
    }
    let mut changed = false;
    let mut out = String::with_capacity(body.len() + 32);
    let mut rest = body;
    while !rest.is_empty() {
        let (line, eol, next) = split_line(rest);
        match rewrite_line(line, rules)? {
            Some(new_line) => {
                if new_line != line {
                    changed = true;
                }
                out.push_str(&new_line);
            }
            None => out.push_str(line),
        }
        out.push_str(eol);
        rest = next;
    }
    Ok(changed.then_some(out))
}

fn header_value<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.split("\r\n").find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim())
    })
}

fn replace_content_length(head: &str, length: usize) -> String {
    let mut out = String::with_capacity(head.len() + 16);
    let mut replaced = false;
    for line in head.split("\r\n") {
        if let Some((key, _)) = line.split_once(':') {
            if key.trim().eq_ignore_ascii_case("content-length") {
                if replaced {
                    continue;
                }
                out.push_str(&format!("Content-Length: {length}\r\n"));
                replaced = true;
                continue;
            }
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    if !replaced {
        out.push_str(&format!("Content-Length: {length}\r\n"));
    }
    out.truncate(out.len().saturating_sub(2));
    out
}

/// Rewrite the SDP body of a raw SIP message if it carries one, and fix
/// `Content-Length`. Returns `Ok(None)` when the message has no SDP or the
/// rewritten body is identical to the original. Messages that declare or
/// carry malformed SDP yield an error so the proxy can fail open.
pub fn rewrite_sip_message(
    raw: &str,
    rules: &SdpRewrite,
) -> Result<Option<String>, SdpRewriteError> {
    let Some((head, body)) = raw.split_once("\r\n\r\n") else {
        if header_value(raw, "content-type")
            .is_some_and(|value| value.to_ascii_lowercase().contains("application/sdp"))
        {
            return Err(SdpRewriteError::MalformedSdp(
                "missing header/body separator for SDP message",
            ));
        }
        return Ok(None);
    };
    let declares_sdp = header_value(head, "content-type")
        .is_some_and(|value| value.to_ascii_lowercase().contains("application/sdp"));
    let looks_like_sdp = body.trim_start().starts_with("v=0");
    if !declares_sdp && !looks_like_sdp {
        return Ok(None);
    }
    if !looks_like_sdp {
        return Err(SdpRewriteError::MalformedSdp("SDP body does not start with v=0"));
    }
    if let Some(declared) = header_value(head, "content-length") {
        match declared.parse::<usize>() {
            Ok(len) if len == body.len() => {}
            _ => {
                return Err(SdpRewriteError::MalformedSdp(
                    "Content-Length is missing numeric value or does not match body length",
                ));
            }
        }
    }
    let Some(new_body) = rewrite_sdp_body(body, rules)? else {
        return Ok(None);
    };
    let rewritten_head = replace_content_length(head, new_body.len());
    Ok(Some(format!("{rewritten_head}\r\n\r\n{new_body}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{SdpPortMap, SdpRewriteConfig};

    fn parse_ip(text: &str) -> IpAddr {
        match text.parse() {
            Ok(ip) => ip,
            Err(err) => panic!("invalid test ip {text}: {err}"),
        }
    }

    fn must_ok<T, E: fmt::Debug>(value: Result<T, E>, what: &str) -> T {
        match value {
            Ok(value) => value,
            Err(err) => panic!("{what}: {err:?}"),
        }
    }

    fn expect_rewritten(raw: &str, rules: &SdpRewrite) -> String {
        match must_ok(rewrite_sip_message(raw, rules), "rewrite") {
            Some(out) => out,
            None => panic!("expected SDP to be rewritten"),
        }
    }

    fn rules(candidates: bool) -> SdpRewrite {
        SdpRewrite {
            external_ip: parse_ip("203.0.113.10"),
            external_text: "203.0.113.10".to_string(),
            port_map: Some(PortMap {
                internal_start: 40000,
                internal_end: 40099,
                external_start: 50000,
            }),
            rewrite_candidates: candidates,
        }
    }

    const PCMU_INVITE: &str = "INVITE sip:bob@sip.example.com SIP/2.0\r\n\
Via: SIP/2.0/UDP 10.0.0.8:5060;branch=z9hG4bK1\r\n\
From: <sip:alice@10.0.0.8>;tag=1\r\n\
To: <sip:bob@sip.example.com>\r\n\
Call-ID: inv-1\r\n\
CSeq: 1 INVITE\r\n\
Content-Type: application/sdp\r\n\
Content-Length: 224\r\n\r\n\
v=0\r\n\
o=alice 2890844526 2890844526 IN IP4 10.0.0.8\r\n\
s=-\r\n\
c=IN IP4 10.0.0.8\r\n\
t=0 0\r\n\
m=audio 40010 RTP/AVP 0 8\r\n\
a=rtpmap:0 PCMU/8000\r\n\
a=rtpmap:8 PCMA/8000\r\n\
a=rtcp:40011 IN IP4 10.0.0.8\r\n\
a=ptime:20\r\n\
a=x-custom-unknown:keep-me\r\n";

    const WEBRTC_OFFER: &str = "INVITE sip:bob@sip.example.com SIP/2.0\r\n\
Via: SIP/2.0/UDP 10.0.0.8:5060;branch=z9hG4bK2\r\n\
Content-Type: application/sdp\r\n\
Content-Length: 538\r\n\r\n\
v=0\r\n\
o=- 4611731400430051336 2 IN IP4 10.0.0.8\r\n\
s=-\r\n\
t=0 0\r\n\
m=audio 40020 UDP/TLS/RTP/SAVPF 111 0\r\n\
c=IN IP4 10.0.0.8\r\n\
a=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:Zm9vYmFyYmF6cXV4\r\n\
a=fingerprint:sha-256 8F:1D:2C:AA:BB\r\n\
a=rtcp:40021 IN IP4 10.0.0.8\r\n\
a=candidate:1 1 UDP 2122260223 10.0.0.8 40020 typ host\r\n\
a=candidate:2 1 udp 1686052607 10.0.0.8 40020 typ srflx raddr 10.0.0.9 rport 40020\r\n\
a=candidate:3 1 udp 1686052607 a1b2c3d4.local 40020 typ host\r\n\
a=rtpmap:111 opus/48000/2\r\n\
a=rtcp-fb:111 transport-cc\r\n\
a=ssrc:1234 cname:abc\r\n\
a=sendrecv\r\n";

    fn body_of_(raw: &str) -> &str {
        match raw.split_once("\r\n\r\n") {
            Some((_, body)) => body,
            None => panic!("missing SDP body separator"),
        }
    }

    fn content_length_of(raw: &str) -> usize {
        let Some((head, _)) = raw.split_once("\r\n\r\n") else {
            panic!("missing SDP body separator");
        };
        head.lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                if key.trim().eq_ignore_ascii_case("content-length") {
                    match value.trim().parse::<usize>() {
                        Ok(length) => Some(length),
                        Err(err) => panic!("invalid Content-Length: {err}"),
                    }
                } else {
                    None
                }
            })
            .unwrap_or_else(|| panic!("missing Content-Length header"))
    }

    #[test]
    fn rewrites_plain_rtp_sdp_addresses_and_ports() {
        let rules = rules(true);
        let rewritten = expect_rewritten(PCMU_INVITE, &rules);
        let body = body_of_(&rewritten);
        assert!(body.contains("o=alice 2890844526 2890844526 IN IP4 203.0.113.10\r\n"));
        assert!(body.contains("c=IN IP4 203.0.113.10\r\n"));
        assert!(body.contains("m=audio 50010 RTP/AVP 0 8\r\n"));
        assert!(body.contains("a=rtcp:50011 IN IP4 203.0.113.10\r\n"));
        assert!(!body.contains("10.0.0.8"));
        // Unknown attributes, codecs and header fields are preserved.
        assert!(body.contains("a=rtpmap:0 PCMU/8000\r\n"));
        assert!(body.contains("a=rtpmap:8 PCMA/8000\r\n"));
        assert!(body.contains("a=ptime:20\r\n"));
        assert!(body.contains("a=x-custom-unknown:keep-me\r\n"));
        assert!(rewritten.contains("CSeq: 1 INVITE\r\n"));
        assert_eq!(content_length_of(&rewritten), body.len());
        assert_eq!(body_of_(&rewritten).len(), content_length_of(&rewritten));
    }

    #[test]
    fn rewrites_webrtc_ice_srtp_sdp_without_touching_crypto_or_fingerprint() {
        let rules = rules(true);
        let rewritten = expect_rewritten(WEBRTC_OFFER, &rules);
        let body = body_of_(&rewritten);
        assert!(body.contains("c=IN IP4 203.0.113.10\r\n"));
        assert!(body.contains("a=rtcp:50021 IN IP4 203.0.113.10\r\n"));
        assert!(body.contains("a=candidate:1 1 UDP 2122260223 203.0.113.10 50020 typ host\r\n"));
        assert!(body.contains(
            "a=candidate:2 1 udp 1686052607 203.0.113.10 50020 typ srflx raddr 10.0.0.9 rport 40020\r\n"
        ));
        // mDNS candidate stays untouched.
        assert!(body.contains("a=candidate:3 1 udp 1686052607 a1b2c3d4.local 40020 typ host\r\n"));
        // Crypto material, fingerprint and media protocol are byte-identical.
        assert!(body.contains("m=audio 50020 UDP/TLS/RTP/SAVPF 111 0\r\n"));
        assert!(body.contains("a=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:Zm9vYmFyYmF6cXV4\r\n"));
        assert!(body.contains("a=fingerprint:sha-256 8F:1D:2C:AA:BB\r\n"));
        assert!(body.contains("a=rtcp-fb:111 transport-cc\r\n"));
        assert!(body.contains("a=ssrc:1234 cname:abc\r\n"));
        assert_eq!(content_length_of(&rewritten), body.len());
    }

    #[test]
    fn candidates_can_be_left_untouched() {
        let rules = rules(false);
        let rewritten = expect_rewritten(WEBRTC_OFFER, &rules);
        let body = body_of_(&rewritten);
        assert!(body.contains("a=candidate:1 1 UDP 2122260223 10.0.0.8 40020 typ host\r\n"));
        assert!(body.contains("c=IN IP4 203.0.113.10\r\n"));
    }

    #[test]
    fn no_sdp_and_noop_returns_none() {
        let rules = rules(true);
        let register = "REGISTER sip:sip.example.com SIP/2.0\r\nCall-ID: x\r\nContent-Length: 0\r\n\r\n";
        assert_eq!(must_ok(rewrite_sip_message(register, &rules), "rewrite"), None);

        let same_rules = SdpRewrite {
            external_ip: parse_ip("10.0.0.8"),
            external_text: "10.0.0.8".to_string(),
            port_map: None,
            rewrite_candidates: true,
        };
        assert_eq!(
            must_ok(rewrite_sip_message(PCMU_INVITE, &same_rules), "rewrite"),
            None
        );
    }

    #[test]
    fn malformed_sdp_errors_so_proxy_can_fail_open() {
        let rules = rules(true);
        let bad_body = "INVITE sip:bob@x SIP/2.0\r\nContent-Type: application/sdp\r\nContent-Length: 12\r\n\r\nnot-sdp-here";
        assert!(matches!(
            rewrite_sip_message(bad_body, &rules),
            Err(SdpRewriteError::MalformedSdp(_))
        ));
        let no_separator = "INVITE sip:bob@x SIP/2.0\r\nContent-Type: application/sdp\r\n";
        assert!(matches!(
            rewrite_sip_message(no_separator, &rules),
            Err(SdpRewriteError::MalformedSdp(_))
        ));
        // Content-Length mismatch is treated as malformed.
        let wrong_len = PCMU_INVITE.replace("Content-Length: 224", "Content-Length: 999");
        assert!(matches!(
            rewrite_sip_message(&wrong_len, &rules),
            Err(SdpRewriteError::MalformedSdp(_))
        ));
    }

    #[test]
    fn family_mismatch_errors_and_unspecified_address_stays() {
        let rules = rules(true);
        let v6_rules = SdpRewrite {
            external_ip: parse_ip("2001:db8::10"),
            external_text: "2001:db8::10".to_string(),
            port_map: None,
            rewrite_candidates: false,
        };
        let error = match rewrite_sip_message(PCMU_INVITE, &v6_rules) {
            Err(error) => error,
            Ok(_) => panic!("expected address family mismatch"),
        };
        assert!(matches!(error, SdpRewriteError::UnsupportedAddressFamily { .. }));

        let hold = "INVITE sip:b@x SIP/2.0\r\nContent-Type: application/sdp\r\nContent-Length: 77\r\n\r\nv=0\r\no=- 1 1 IN IP4 0.0.0.0\r\ns=-\r\nc=IN IP4 0.0.0.0\r\nm=audio 40010 RTP/AVP 0\r\n";
        let rewritten = expect_rewritten(hold, &rules);
        let body = body_of_(&rewritten);
        assert!(body.contains("c=IN IP4 0.0.0.0\r\n"));
        assert!(body.contains("o=- 1 1 IN IP4 0.0.0.0\r\n"));
        assert!(body.contains("m=audio 50010 RTP/AVP 0\r\n"));
    }

    #[test]
    fn port_map_leaves_ports_outside_range_alone() {
        let map = PortMap {
            internal_start: 40000,
            internal_end: 40099,
            external_start: 50000,
        };
        assert_eq!(map.map(40000), 50000);
        assert_eq!(map.map(40099), 50099);
        assert_eq!(map.map(4000), 4000);
        assert_eq!(map.map(5060), 5060);
    }

    #[test]
    fn config_validation_requires_ip_when_enabled_and_valid_ranges() {
        let disabled = SdpRewriteConfig::default();
        assert!(
            must_ok(SdpRewrite::from_config(&disabled), "from_config").is_none()
        );

        let enabled_no_ip = SdpRewriteConfig {
            enabled: true,
            ..SdpRewriteConfig::default()
        };
        assert!(SdpRewrite::from_config(&enabled_no_ip).is_err());

        let bad_ip = SdpRewriteConfig {
            enabled: true,
            external_ip: Some("not-an-ip".to_string()),
            ..SdpRewriteConfig::default()
        };
        assert!(SdpRewrite::from_config(&bad_ip).is_err());

        let bad_range = SdpRewriteConfig {
            enabled: true,
            external_ip: Some("203.0.113.10".to_string()),
            port_map: Some(SdpPortMap {
                internal_start: 40010,
                internal_end: 40000,
                external_start: 50000,
            }),
            rewrite_candidates: true,
        };
        assert!(SdpRewrite::from_config(&bad_range).is_err());

        let ok = SdpRewriteConfig {
            enabled: true,
            external_ip: Some("203.0.113.10".to_string()),
            port_map: Some(SdpPortMap {
                internal_start: 40000,
                internal_end: 40099,
                external_start: 50000,
            }),
            rewrite_candidates: true,
        };
        assert!(must_ok(SdpRewrite::from_config(&ok), "from_config").is_some());
    }
}
