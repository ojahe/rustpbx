//! Build a signaling/data ladder (sequence diagram entries) from SipFlow
//! items for the console call-flow view.

use crate::{SipFlowItem, SipFlowMsgType};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LadderEntry {
    pub timestamp: u64,
    pub leg: Option<i32>,
    pub msg_type: String,
    pub src_addr: String,
    pub dst_addr: String,
    pub method: Option<String>,
    pub status_code: Option<u16>,
    pub reason: Option<String>,
    pub call_id: Option<String>,
    pub cseq: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub raw: String,
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn extract_uri(value: &str) -> String {
    let trimmed = value.trim();
    if let (Some(start), Some(end)) = (trimmed.find('<'), trimmed.find('>'))
        && start < end
    {
        return trimmed[start + 1..end].to_string();
    }
    trimmed.to_string()
}

fn parse_sip(payload: &str) -> (
    Option<String>,
    Option<u16>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let normalized = payload.replace("\r\n", "\n");
    let mut lines = normalized.lines();
    let first_line = lines.next().unwrap_or("").trim();
    let (method, status_code, reason) = if let Some(rest) = first_line.strip_prefix("SIP/2.0 ") {
        let mut parts = rest.trim().splitn(3, ' ');
        let code = parts.next().and_then(|code| code.parse::<u16>().ok());
        let reason = parts.next().map(str::to_string).or_else(|| {
            // "200 OK" splits into code=200, reason=OK; "486" alone leaves None.
            None
        });
        let reason = reason.or_else(|| {
            let trimmed = first_line.trim();
            let mut parts = trimmed.splitn(3, ' ');
            let _ = parts.next();
            let _ = parts.next();
            parts.next().map(str::to_string)
        });
        (None, code, reason)
    } else {
        let method = first_line
            .split_whitespace()
            .next()
            .filter(|token| !token.is_empty())
            .map(str::to_string);
        (method, None, None)
    };

    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    let call_id = header_value(&headers, "Call-ID").map(str::to_string);
    let cseq = header_value(&headers, "CSeq").map(str::to_string);
    let from = header_value(&headers, "From").map(extract_uri);
    let to = header_value(&headers, "To").map(extract_uri);
    (method, status_code, reason, call_id, cseq, from, to)
}

/// Convert SipFlow items into ladder entries. RTP items appear as data markers
/// (no SIP parsing); SIP items expose method/status/identity headers.
pub fn build_ladder(items: &[SipFlowItem]) -> Vec<LadderEntry> {
    items
        .iter()
        .map(|item| {
            let raw = String::from_utf8_lossy(&item.payload);
            let raw = if raw.len() > 8_192 {
                raw[..8_192].to_string()
            } else {
                raw.to_string()
            };
            match item.msg_type {
                SipFlowMsgType::Sip => {
                    let (method, status_code, reason, call_id, cseq, from, to) =
                        parse_sip(&raw);
                    LadderEntry {
                        timestamp: item.timestamp,
                        leg: item.leg,
                        msg_type: "Sip".to_string(),
                        src_addr: item.src_addr.clone(),
                        dst_addr: item.dst_addr.clone(),
                        method,
                        status_code,
                        reason,
                        call_id,
                        cseq,
                        from,
                        to,
                        raw,
                    }
                }
                SipFlowMsgType::Rtp => LadderEntry {
                    timestamp: item.timestamp,
                    leg: item.leg,
                    msg_type: "Rtp".to_string(),
                    src_addr: item.src_addr.clone(),
                    dst_addr: item.dst_addr.clone(),
                    method: None,
                    status_code: None,
                    reason: None,
                    call_id: None,
                    cseq: None,
                    from: None,
                    to: None,
                    raw: String::new(),
                },
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;

    fn sip_item(payload: &str) -> SipFlowItem {
        SipFlowItem {
            timestamp: 1_700_000_000_000_000,
            seq: 0,
            leg: None,
            msg_type: SipFlowMsgType::Sip,
            src_addr: "192.0.2.10:5060".into(),
            dst_addr: "192.0.2.20:5060".into(),
            payload: Bytes::from(payload.to_string()),
        }
    }

    #[test]
    fn parses_request_and_response_lines() {
        let request = sip_item(
            "INVITE sip:bob@example.com SIP/2.0\r\nCall-ID: flow-1\r\nCSeq: 1 INVITE\r\nFrom: \"Alice\" <sip:alice@example.com>;tag=1\r\nTo: <sip:bob@example.com>\r\n\r\nv=0\r\n",
        );
        let response = sip_item(
            "SIP/2.0 200 OK\r\nCall-ID: flow-1\r\nCSeq: 1 INVITE\r\nFrom: <sip:alice@example.com>;tag=1\r\nTo: <sip:bob@example.com>;tag=2\r\n\r\n",
        );
        let entries = build_ladder(&[request, response]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].method.as_deref(), Some("INVITE"));
        assert_eq!(entries[0].status_code, None);
        assert_eq!(entries[0].call_id.as_deref(), Some("flow-1"));
        assert_eq!(entries[0].cseq.as_deref(), Some("1 INVITE"));
        assert_eq!(entries[0].from.as_deref(), Some("sip:alice@example.com"));
        assert_eq!(entries[0].to.as_deref(), Some("sip:bob@example.com"));
        assert_eq!(entries[1].method, None);
        assert_eq!(entries[1].status_code, Some(200));
        assert_eq!(entries[1].reason.as_deref(), Some("OK"));
        assert_eq!(entries[1].to.as_deref(), Some("sip:bob@example.com"));
    }

    #[test]
    fn marks_rtp_items_without_sip_parsing() {
        let rtp = SipFlowItem {
            timestamp: 1_700_000_000_000_001,
            seq: 0,
            leg: Some(0),
            msg_type: SipFlowMsgType::Rtp,
            src_addr: "192.0.2.10:40000".into(),
            dst_addr: "192.0.2.20:40002".into(),
            payload: Bytes::from_static(&[0x80, 0x08]),
        };
        let entries = build_ladder(&[rtp]);
        assert_eq!(entries[0].msg_type, "Rtp");
        assert_eq!(entries[0].method, None);
        assert_eq!(entries[0].leg, Some(0));
        assert!(entries[0].raw.is_empty());
    }
}
