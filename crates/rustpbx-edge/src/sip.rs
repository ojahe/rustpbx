use std::collections::HashSet;

#[derive(Debug, Clone)]
pub struct SipMessage {
    pub is_response: bool,
    pub method: Option<String>,
    pub status_code: Option<u16>,
    pub call_id: Option<String>,
    pub user_agent: Option<String>,
    pub via: Vec<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub cseq: Option<String>,
}

pub fn parse(raw: &str) -> Option<SipMessage> {
    let mut lines = raw.split("\r\n");
    let start = lines.next()?;
    let (is_response, method, status_code) = if let Some(rest) = start.strip_prefix("SIP/2.0 ") {
        let code = rest.split_whitespace().next()?.parse::<u16>().ok()?;
        (true, None, Some(code))
    } else {
        (false, start.split_whitespace().next().map(str::to_string), None)
    };

    let mut message = SipMessage {
        is_response,
        method,
        status_code,
        call_id: None,
        user_agent: None,
        via: Vec::new(),
        from: None,
        to: None,
        cseq: None,
    };

    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        match name.trim().to_ascii_lowercase().as_str() {
            "call-id" | "i" => message.call_id = Some(value.trim().to_string()),
            "user-agent" => message.user_agent = Some(value.trim().to_string()),
            "via" | "v" => message.via.push(line.to_string()),
            "from" | "f" => message.from = Some(line.to_string()),
            "to" | "t" => message.to = Some(line.to_string()),
            "cseq" => message.cseq = Some(line.to_string()),
            _ => {}
        }
    }
    Some(message)
}

/// Replace the host portion of a Contact or Via header value with the edge's
/// public host. Keeps user info, URI parameters and branch parameters.
fn replace_host(value: &str, public_host: &str) -> String {
    if let Some(at) = value.rfind('@') {
        let (prefix, suffix) = value.split_at(at + 1);
        let end = suffix
            .find(['>', ';', ' ', ','])
            .unwrap_or(suffix.len());
        return format!("{prefix}{public_host}{}", &suffix[end..]);
    }
    if let Some(position) = value.find("SIP/2.0/") {
        let after = &value[position..];
        if let Some(space) = after.find(' ') {
            let (protocol, rest) = after.split_at(space + 1);
            let end = rest.find([';', ' ', ',']).unwrap_or(rest.len());
            return format!(
                "{}{}{public_host}{}",
                &value[..position],
                protocol,
                &rest[end..]
            );
        }
    }
    value.to_string()
}

/// Rewrite topology-revealing headers before forwarding upstream.
pub fn hide_topology_headers(raw: &str, public_host: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 64);
    for line in raw.split_inclusive("\r\n") {
        let Some(header) = line.strip_suffix("\r\n") else {
            out.push_str(line);
            continue;
        };
        let lower = header.to_ascii_lowercase();
        if lower.starts_with("contact:")
            || lower.starts_with("record-route:")
            || lower.starts_with("path:")
            || lower.starts_with("via:")
            || lower.starts_with("v:")
        {
            let Some((name, value)) = header.split_once(':') else {
                out.push_str(header);
                out.push_str("\r\n");
                continue;
            };
            out.push_str(&format!(
                "{}: {}\r\n",
                name,
                replace_host(value.trim_start(), public_host)
            ));
        } else {
            out.push_str(header);
            out.push_str("\r\n");
        }
    }
    out
}

/// Build a minimal SIP error response using headers from the request.
pub fn build_error_response(raw: &str, code: u16, reason: &str) -> String {
    let Some(message) = parse(raw) else {
        return "SIP/2.0 500 Server Internal Error\r\nContent-Length: 0\r\n\r\n".to_string();
    };
    let mut response = format!("SIP/2.0 {code} {reason}\r\n");
    for via in &message.via {
        response.push_str(via);
        response.push_str("\r\n");
    }
    if let Some(from) = &message.from {
        response.push_str(from);
        response.push_str("\r\n");
    }
    if let Some(to) = &message.to {
        response.push_str(to);
        response.push_str("\r\n");
    }
    if let Some(call_id) = &message.call_id {
        response.push_str(&format!("Call-ID: {call_id}\r\n"));
    }
    if let Some(cseq) = &message.cseq {
        response.push_str(cseq);
        response.push_str("\r\n");
    }
    response.push_str("Content-Length: 0\r\n\r\n");
    response
}

pub fn event_types_of_interest() -> HashSet<&'static str> {
    HashSet::from(["call_answered", "call_busy", "call_hangup", "call_no_answer"])
}

fn body_of(raw: &str) -> Option<&str> {
    raw.split_once("\r\n\r\n").map(|(_, body)| body)
}

/// Whether the SIP message carries an SDP offer/answer (starts with `v=0`).
pub fn has_sdp(raw: &str) -> bool {
    body_of(raw).is_some_and(|body| body.lines().any(|line| line.trim() == "v=0"))
}

/// Whether the SDP body negotiates SRTP (`RTP/SAVP`, `RTP/SAVPF`,
/// `UDP/TLS/RTP/SAVP*` or a `crypto:` attribute). Plain `RTP/AVP` is not SRTP.
pub fn sdp_has_srtp(raw: &str) -> bool {
    let Some(body) = body_of(raw) else {
        return false;
    };
    body.lines().any(|line| {
        let line = line.trim();
        line.contains("RTP/SAVP") || line.starts_with("a=crypto:") || line.starts_with("crypto:")
    })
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

    const REGISTER: &str = "REGISTER sip:sip.example.com SIP/2.0\r\n\
Via: SIP/2.0/UDP 10.0.0.8:5060;branch=z9hG4bK1\r\n\
From: <sip:1000@10.0.0.8>;tag=1\r\n\
To: <sip:1000@sip.example.com>\r\n\
Call-ID: abc123\r\n\
CSeq: 1 REGISTER\r\n\
User-Agent: SIPVicious/1.0\r\n\
Contact: <sip:1000@10.0.0.8:5060>;expires=60\r\n\
Content-Length: 0\r\n\r\n";

    #[test]
    fn parses_register() {
        let msg = parse(REGISTER).must();
        assert_eq!(msg.method.as_deref(), Some("REGISTER"));
        assert_eq!(msg.call_id.as_deref(), Some("abc123"));
        assert!(msg.user_agent.must().to_ascii_lowercase().contains("sipvicious"));
    }

    #[test]
    fn hides_contact_and_via() {
        let rewritten = hide_topology_headers(REGISTER, "edge.example.com:15060");
        assert!(rewritten.contains("Contact: <sip:1000@edge.example.com:15060>;expires=60"));
        assert!(rewritten.contains("Via: SIP/2.0/UDP edge.example.com:15060;branch=z9hG4bK1"));
        assert!(!rewritten.contains("10.0.0.8:5060"));
    }

    #[test]
    fn builds_error_response_with_dialog_headers() {
        let response = build_error_response(REGISTER, 403, "Forbidden");
        assert!(response.starts_with("SIP/2.0 403 Forbidden\r\n"));
        assert!(response.contains("Call-ID: abc123\r\n"));
        assert!(response.contains("CSeq: 1 REGISTER\r\n"));
    }

    #[test]
    fn detects_srtp_capable_sdp() {
        let plain = "INVITE sip:x SIP/2.0\r\nContent-Type: application/sdp\r\nContent-Length: 40\r\n\r\nv=0\r\nm=audio 4000 RTP/AVP 0 8\r\n";
        assert!(has_sdp(plain));
        assert!(!sdp_has_srtp(plain));

        let srtp = "INVITE sip:x SIP/2.0\r\nContent-Type: application/sdp\r\nContent-Length: 60\r\n\r\nv=0\r\nm=audio 4000 RTP/SAVP 0\r\na=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:abc\r\n";
        assert!(has_sdp(srtp));
        assert!(sdp_has_srtp(srtp));

        let no_sdp = "INVITE sip:x SIP/2.0\r\nContent-Length: 0\r\n\r\n";
        assert!(!has_sdp(no_sdp));
    }
}
