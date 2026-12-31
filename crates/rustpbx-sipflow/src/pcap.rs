//! Build a classic libpcap capture (LINKTYPE_RAW / raw IPv4) from SipFlow
//! items so SIP + RTP flows can be downloaded and opened in Wireshark.

use crate::{SipFlowItem, SipFlowMsgType};

const LINKTYPE_RAW: u32 = 101;
const PCAP_MAGIC: u32 = 0xa1b2_c3d4;
const SNAPLEN: u32 = 65_535;

fn parse_endpoint(addr: &str) -> Option<(std::net::Ipv4Addr, u16)> {
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (host, port) = if let Some((host, port)) = trimmed.rsplit_once(':') {
        (host, port.parse::<u16>().ok())
    } else {
        (trimmed, Some(0))
    };
    let host = host.trim_matches(['[', ']']);
    let ip = host.parse::<std::net::Ipv4Addr>().ok()?;
    Some((ip, port.unwrap_or(0)))
}

fn ipv4_header_checksum(header: &[u8]) -> u16 {
    let mut sum = 0u32;
    for chunk in header.chunks(2) {
        let word = if chunk.len() == 2 {
            u16::from_be_bytes([chunk[0], chunk[1]]) as u32
        } else {
            (chunk[0] as u32) << 8
        };
        sum += word;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn ipv4_udp_packet(
    src: std::net::Ipv4Addr,
    src_port: u16,
    dst: std::net::Ipv4Addr,
    dst_port: u16,
    payload: &[u8],
    identification: u16,
) -> Option<Vec<u8>> {
    let max_payload = 65_535 - 20 - 8;
    let payload = if payload.len() > max_payload {
        &payload[..max_payload]
    } else {
        payload
    };
    let udp_len = 8 + payload.len();
    let total_len = 20 + udp_len;
    let mut packet = Vec::with_capacity(total_len);
    packet.push(0x45);
    packet.push(0);
    packet.extend_from_slice(&(total_len as u16).to_be_bytes());
    packet.extend_from_slice(&identification.to_be_bytes());
    packet.extend_from_slice(&[0x40, 0x00]);
    packet.push(64);
    packet.push(17);
    packet.extend_from_slice(&[0, 0]);
    packet.extend_from_slice(&src.octets());
    packet.extend_from_slice(&dst.octets());
    let checksum = ipv4_header_checksum(&packet[..20]);
    packet[10..12].copy_from_slice(&checksum.to_be_bytes());
    packet.extend_from_slice(&src_port.to_be_bytes());
    packet.extend_from_slice(&dst_port.to_be_bytes());
    packet.extend_from_slice(&(udp_len as u16).to_be_bytes());
    packet.extend_from_slice(&[0, 0]);
    packet.extend_from_slice(payload);
    Some(packet)
}

fn push_record(out: &mut Vec<u8>, timestamp_micros: u64, packet: &[u8]) {
    let ts_sec = (timestamp_micros / 1_000_000) as u32;
    let ts_usec = (timestamp_micros % 1_000_000) as u32;
    out.extend_from_slice(&ts_sec.to_le_bytes());
    out.extend_from_slice(&ts_usec.to_le_bytes());
    out.extend_from_slice(&(packet.len() as u32).to_le_bytes());
    out.extend_from_slice(&(packet.len() as u32).to_le_bytes());
    out.extend_from_slice(packet);
}

/// Serialize SipFlow items into a PCAP file (raw IPv4 link layer). Items whose
/// addresses cannot be parsed are skipped.
pub fn build_pcap(items: &[SipFlowItem]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&PCAP_MAGIC.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&SNAPLEN.to_le_bytes());
    out.extend_from_slice(&LINKTYPE_RAW.to_le_bytes());

    let mut seq = 0u16;
    for item in items {
        let Some((src, src_port)) = parse_endpoint(&item.src_addr) else {
            continue;
        };
        let Some((dst, dst_port)) = parse_endpoint(&item.dst_addr) else {
            continue;
        };
        // SIP flows always carry signaling; RTP payloads already contain the
        // RTP header (without UDP/IP), so wrapping them in UDP is exact.
        let _ = matches!(item.msg_type, SipFlowMsgType::Sip | SipFlowMsgType::Rtp);
        let Some(packet) =
            ipv4_udp_packet(src, src_port, dst, dst_port, &item.payload, seq)
        else {
            continue;
        };
        seq = seq.wrapping_add(1);
        push_record(&mut out, item.timestamp, &packet);
    }
    out
}

#[cfg(test)]
mod tests {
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
    use bytes::Bytes;

    fn item(msg_type: SipFlowMsgType, src: &str, dst: &str, payload: &[u8]) -> SipFlowItem {
        SipFlowItem {
            timestamp: 1_700_000_000_123_456,
            seq: 0,
            leg: None,
            msg_type,
            src_addr: src.into(),
            dst_addr: dst.into(),
            payload: Bytes::copy_from_slice(payload),
        }
    }

    #[test]
    fn builds_pcap_with_sip_and_rtp_records() {
        let items = vec![
            item(
                SipFlowMsgType::Sip,
                "192.0.2.10:5060",
                "192.0.2.20:5060",
                b"INVITE sip:bob@example.com SIP/2.0\r\n",
            ),
            item(
                SipFlowMsgType::Rtp,
                "192.0.2.10:40000",
                "192.0.2.20:40002",
                &[0x80, 0x08, 0x00, 0x01],
            ),
        ];
        let pcap = build_pcap(&items);
        assert_eq!(&pcap[..4], &PCAP_MAGIC.to_le_bytes());
        assert_eq!(&pcap[20..24], &LINKTYPE_RAW.to_le_bytes());
        // Two packet records follow the 24-byte global header.
        let mut offset = 24;
        let mut records = 0;
        while offset + 16 <= pcap.len() {
            let incl_len =
                u32::from_le_bytes(pcap[offset + 8..offset + 12].try_into().must()) as usize;
            let packet = &pcap[offset + 16..offset + 16 + incl_len];
            assert_eq!(packet[0] & 0xf0, 0x40, "IPv4 version");
            assert_eq!(packet[9], 17, "UDP protocol");
            let src_ip = std::net::Ipv4Addr::new(packet[12], packet[13], packet[14], packet[15]);
            assert_eq!(src_ip, std::net::Ipv4Addr::new(192, 0, 2, 10));
            offset += 16 + incl_len;
            records += 1;
        }
        assert_eq!(records, 2);
        assert_eq!(offset, pcap.len());
    }

    #[test]
    fn skips_items_with_unparseable_addresses() {
        let pcap = build_pcap(&[
            item(SipFlowMsgType::Rtp, "127.0.0.1:5004", "", &[0x80]),
            item(SipFlowMsgType::Sip, "not-an-ip:5060", "192.0.2.1:5060", b"x"),
        ]);
        assert_eq!(pcap.len(), 24);
    }
}
