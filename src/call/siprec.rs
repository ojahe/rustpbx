//! SIPREC (RFC 7865 metadata / RFC 7866 multipart body) support.
//!
//! The module builds the RFC 7865 recording metadata document and the RFC 7866
//! multipart/mixed body (SDP offer + `application/rs-metadata+xml` part) used
//! when a recording session is sent to a Session Recording Server (SRS). The
//! console exposes the same metadata document per call record for compliance
//! export and offline verification.

use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tracing::{trace, warn};

/// XML namespace of RFC 7865 recording metadata.
pub const SIPREC_NAMESPACE: &str = "urn:ietf:params:xml:ns:recording:1";
/// Content type of the metadata part (RFC 7866).
pub const SIPREC_METADATA_CONTENT_TYPE: &str = "application/rs-metadata+xml";
/// Default multipart boundary used when the caller does not supply one.
pub const SIPREC_DEFAULT_BOUNDARY: &str = "rustpbx-siprec-boundary";

fn default_true() -> bool {
    true
}

fn default_siprec_timeout_secs() -> u64 {
    5
}

/// `[proxy.siprec]` configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiprecConfig {
    #[serde(default)]
    pub enabled: bool,
    /// SIP URI of the Session Recording Server (SRS), for example
    /// `sip:recorder@voice.example.com`.
    #[serde(default)]
    pub recording_server: Option<String>,
    /// Include the recording metadata export even when no SRS is configured.
    #[serde(default = "default_true")]
    pub metadata_export: bool,
    /// Timeout for establishing the SIP recording session (INVITE -> 2xx).
    #[serde(default = "default_siprec_timeout_secs")]
    pub timeout_secs: u64,
}

impl Default for SiprecConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            recording_server: None,
            metadata_export: true,
            timeout_secs: default_siprec_timeout_secs(),
        }
    }
}

impl SiprecConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if self.timeout_secs == 0 {
            return Err("siprec.timeout_secs must be positive".to_string());
        }
        if let Some(server) = self.recording_server.as_deref() {
            let server = server.trim();
            if server.is_empty() {
                return Err("siprec.recording_server must not be empty".to_string());
            }
            if !server.to_ascii_lowercase().starts_with("sip:") {
                return Err(format!(
                    "siprec.recording_server must be a sip: URI, got '{server}'"
                ));
            }
        }
        Ok(())
    }
}

/// One participant in a recording session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiprecParticipant {
    pub id: String,
    /// Address of record, e.g. `sip:alice@example.com`.
    pub aor: String,
    pub name: Option<String>,
    /// `caller` or `callee`.
    pub role: String,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
}

/// One media stream in a recording session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiprecStream {
    pub id: String,
    pub label: String,
    pub mix_type: String,
    pub codecs: Vec<String>,
    pub participant_ids: Vec<String>,
}

/// RFC 7865 recording metadata document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiprecMetadata {
    pub session_id: String,
    pub start_time: String,
    pub end_time: Option<String>,
    pub participants: Vec<SiprecParticipant>,
    pub streams: Vec<SiprecStream>,
}

impl SiprecMetadata {
    pub fn new(session_id: impl Into<String>, start_time: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            start_time: start_time.into(),
            end_time: None,
            participants: Vec::new(),
            streams: Vec::new(),
        }
    }

    pub fn with_end_time(mut self, end_time: impl Into<String>) -> Self {
        self.end_time = Some(end_time.into());
        self
    }

    pub fn with_participant(mut self, participant: SiprecParticipant) -> Self {
        self.participants.push(participant);
        self
    }

    pub fn with_stream(mut self, stream: SiprecStream) -> Self {
        self.streams.push(stream);
        self
    }

    pub fn to_xml(&self) -> String {
        build_metadata_xml(self)
    }
}

/// Escape text for XML element content or attribute values.
pub fn escape_xml(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Build an RFC 7865 recording metadata XML document.
pub fn build_metadata_xml(meta: &SiprecMetadata) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = writeln!(out, "<recording xmlns=\"{SIPREC_NAMESPACE}\">");
    out.push_str("  <datamode>complete</datamode>\n");
    let _ = writeln!(
        out,
        "  <session id=\"{}\">",
        escape_xml(&meta.session_id)
    );
    let _ = writeln!(
        out,
        "    <start-time>{}</start-time>",
        escape_xml(&meta.start_time)
    );
    if let Some(end_time) = &meta.end_time {
        let _ = writeln!(
            out,
            "    <end-time>{}</end-time>",
            escape_xml(end_time)
        );
    }
    out.push_str("  </session>\n");
    for participant in &meta.participants {
        let _ = writeln!(
            out,
            "  <participant id=\"{}\" session=\"{}\">",
            escape_xml(&participant.id),
            escape_xml(&meta.session_id)
        );
        if let Some(name) = &participant.name {
            let _ = writeln!(out, "    <name>{}</name>", escape_xml(name));
        }
        let _ = writeln!(
            out,
            "    <aor>{}</aor>",
            escape_xml(&participant.aor)
        );
        let _ = writeln!(
            out,
            "    <role>{}</role>",
            escape_xml(&participant.role)
        );
        if let Some(start_time) = &participant.start_time {
            let _ = writeln!(
                out,
                "    <start-time>{}</start-time>",
                escape_xml(start_time)
            );
        }
        if let Some(end_time) = &participant.end_time {
            let _ = writeln!(
                out,
                "    <end-time>{}</end-time>",
                escape_xml(end_time)
            );
        }
        out.push_str("  </participant>\n");
    }
    for stream in &meta.streams {
        let _ = writeln!(
            out,
            "  <stream id=\"{}\" session=\"{}\" label=\"{}\" mix-type=\"{}\">",
            escape_xml(&stream.id),
            escape_xml(&meta.session_id),
            escape_xml(&stream.label),
            escape_xml(&stream.mix_type)
        );
        for participant_id in &stream.participant_ids {
            let _ = writeln!(
                out,
                "    <participant id=\"{}\"/>",
                escape_xml(participant_id)
            );
        }
        for codec in &stream.codecs {
            let _ = writeln!(out, "    <codec>{}</codec>", escape_xml(codec));
        }
        out.push_str("  </stream>\n");
    }
    out.push_str("</recording>\n");
    out
}

/// Build the RFC 7866 multipart/mixed body carrying the SDP offer and the
/// recording metadata. Returns `(content_type, body_bytes)`.
pub fn build_multipart_body(
    boundary: &str,
    sdp: &str,
    metadata_xml: &str,
) -> (String, Vec<u8>) {
    let boundary = if boundary.trim().is_empty() {
        SIPREC_DEFAULT_BOUNDARY
    } else {
        boundary.trim()
    };
    let content_type = format!("multipart/mixed;boundary={boundary}");
    let mut body = String::new();
    body.push_str(&format!("--{boundary}\r\n"));
    body.push_str("Content-Type: application/sdp\r\n");
    body.push_str("Content-Disposition: session;handling=required\r\n\r\n");
    body.push_str(sdp.trim_end_matches(['\r', '\n']));
    body.push_str("\r\n");
    body.push_str(&format!("--{boundary}\r\n"));
    body.push_str("Content-Type: application/rs-metadata+xml\r\n");
    body.push_str("Content-Disposition: recording-session\r\n");
    body.push_str("Content-ID: <metadata@rustpbx>\r\n\r\n");
    body.push_str(metadata_xml.trim_end_matches(['\r', '\n']));
    body.push_str("\r\n");
    body.push_str(&format!("--{boundary}--\r\n"));
    (content_type, body.into_bytes())
}

/// Build SIPREC metadata from the essential call-record fields.
pub fn metadata_from_call(
    session_id: &str,
    call_id: &str,
    from_uri: &str,
    to_uri: &str,
    started_at: &str,
    ended_at: Option<&str>,
) -> SiprecMetadata {
    let mut meta = SiprecMetadata::new(call_id.to_string(), started_at.to_string())
        .with_participant(SiprecParticipant {
            id: format!("{call_id}-caller"),
            aor: from_uri.to_string(),
            name: None,
            role: "caller".to_string(),
            start_time: Some(started_at.to_string()),
            end_time: ended_at.map(str::to_string),
        })
        .with_participant(SiprecParticipant {
            id: format!("{call_id}-callee"),
            aor: to_uri.to_string(),
            name: None,
            role: "callee".to_string(),
            start_time: Some(started_at.to_string()),
            end_time: ended_at.map(str::to_string),
        })
        .with_stream(SiprecStream {
            id: format!("{call_id}-stream"),
            label: "mixed".to_string(),
            mix_type: "audio".to_string(),
            codecs: vec!["PCMU".to_string(), "PCMA".to_string()],
            participant_ids: vec![
                format!("{call_id}-caller"),
                format!("{call_id}-callee"),
            ],
        });
    if !session_id.trim().is_empty() {
        meta.session_id = session_id.to_string();
    }
    meta
}

/// Active SIPREC recording session towards a Session Recording Server.
///
/// The session sends an RFC 7866 `INVITE` whose body is the RFC 7866
/// multipart/mixed payload (SDP offer + RFC 7865 metadata XML), waits for a 2xx
/// final response (ACK is handled by the dialog layer), and sends `BYE` on
/// [`SiprecSession::stop`].
pub struct SiprecSession {
    call_id: String,
    srs_uri: String,
    answer_sdp: Option<String>,
    dialog: rsipstack::dialog::invite_dialog::InviteDialog,
    dialog_layer: std::sync::Arc<rsipstack::dialog::dialog_layer::DialogLayer>,
    cancel: CancellationToken,
    _state_tx: rsipstack::dialog::dialog::DialogStateSender,
}

impl SiprecSession {
    pub fn call_id(&self) -> &str {
        &self.call_id
    }

    pub fn srs_uri(&self) -> &str {
        &self.srs_uri
    }

    pub fn answer_sdp(&self) -> Option<&str> {
        self.answer_sdp.as_deref()
    }

    /// Send BYE to the SRS and release the session transport.
    pub async fn stop(self) -> Result<(), String> {
        let hangup = self.dialog.hangup().await;
        self.cancel.cancel();
        self.dialog_layer.remove_dialog(&self.dialog.id());
        hangup.map_err(|err| format!("SIPREC BYE failed: {err}"))
    }
}

impl Drop for SiprecSession {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

async fn resolve_srs_destination(
    callee: &rsipstack::sip::Uri,
) -> Result<std::net::SocketAddr, String> {
    use rsipstack::sip::Host;
    let port = callee
        .host_with_port
        .port
        .map(|port| port.value())
        .unwrap_or(5060);
    match &callee.host_with_port.host {
        Host::IpAddr(ip) => Ok(std::net::SocketAddr::new(*ip, port)),
        Host::Domain(domain) => {
            let host = domain.to_string();
            let mut resolved = tokio::net::lookup_host((host.as_str(), port))
                .await
                .map_err(|err| {
                    format!("SIPREC recording_server host '{host}' failed to resolve: {err}")
                })?;
            resolved.next().ok_or_else(|| {
                format!("SIPREC recording_server host '{host}' resolved to no addresses")
            })
        }
    }
}

/// Establish a SIPREC recording session against the configured SRS.
///
/// `offer_sdp` is the media SDP offer of the recording leg; the SRS answer SDP
/// is available via [`SiprecSession::answer_sdp`]. Failures return `Err` and
/// are meant to be logged without affecting the primary call.
pub async fn start_siprec_session(
    cfg: &SiprecConfig,
    metadata: &SiprecMetadata,
    offer_sdp: &str,
) -> Result<SiprecSession, String> {
    if !cfg.enabled {
        return Err("siprec is disabled".to_string());
    }
    cfg.validate()?;
    let srs_uri = cfg
        .recording_server
        .as_deref()
        .map(str::trim)
        .filter(|uri| !uri.is_empty())
        .ok_or_else(|| "siprec.recording_server is required".to_string())?;
    use rsipstack::sip::transport::Transport;
    use rsipstack::sip::uri::ParamsExt;
    let callee = rsipstack::sip::Uri::try_from(srs_uri)
        .map_err(|err| format!("invalid siprec.recording_server '{srs_uri}': {err}"))?;
    if callee
        .transport()
        .is_some_and(|transport| *transport != Transport::Udp)
    {
        return Err(format!(
            "unsupported SIPREC transport for '{srs_uri}' (only UDP is supported)"
        ));
    }
    let destination_addr = resolve_srs_destination(&callee).await?;
    if destination_addr.port() == 0 {
        return Err(format!("invalid SIPREC destination port in '{srs_uri}'"));
    }
    let bind_ip = if destination_addr.ip().is_loopback() {
        std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
    } else {
        local_ip_address::local_ip()
            .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
    };

    let cancel = CancellationToken::new();
    let transport_layer = rsipstack::transport::TransportLayer::new(cancel.clone());
    let udp = rsipstack::transport::udp::UdpConnection::create_connection(
        std::net::SocketAddr::new(bind_ip, 0),
        None,
        Some(cancel.clone()),
    )
    .await
    .map_err(|err| format!("SIPREC local UDP bind failed: {err}"))?;
    let local_addr = udp.get_addr().addr.to_string();
    transport_layer.add_transport(udp.into());

    let mut builder = rsipstack::EndpointBuilder::new();
    builder.with_cancel_token(cancel.clone());
    builder.with_transport_layer(transport_layer);
    builder.with_user_agent("rustpbx-siprec/1.0");
    let endpoint = std::sync::Arc::new(builder.build());
    let dialog_layer = std::sync::Arc::new(rsipstack::dialog::dialog_layer::DialogLayer::new(
        endpoint.inner.clone(),
    ));
    crate::utils::spawn(async move { endpoint.serve().await });

    let contact_uri = rsipstack::sip::Uri::try_from(format!("sip:rustpbx@{local_addr}"))
        .map_err(|err| format!("invalid SIPREC contact URI: {err}"))?;
    let destination = rsipstack::transport::SipAddr {
        r#type: Some(Transport::Udp),
        addr: rsipstack::sip::HostWithPort {
            host: rsipstack::sip::Host::IpAddr(destination_addr.ip()),
            port: Some(rsipstack::sip::Port::from(destination_addr.port())),
        },
    };

    let metadata_xml = metadata.to_xml();
    let (content_type, body) =
        build_multipart_body(SIPREC_DEFAULT_BOUNDARY, offer_sdp, &metadata_xml);
    let offer = rsipstack::dialog::invitation::InviteOption {
        callee,
        caller: contact_uri.clone(),
        destination: Some(destination),
        content_type: Some(content_type),
        offer: Some(body),
        contact: contact_uri,
        ..Default::default()
    };
    let (state_tx, mut state_rx) = dialog_layer.new_dialog_state_channel();
    let timeout = Duration::from_secs(cfg.timeout_secs.max(1));
    let outcome = tokio::time::timeout(
        timeout,
        dialog_layer.do_invite(offer, state_tx.clone()),
    )
    .await;
    let (dialog, response) = match outcome {
        Ok(Ok((dialog, Some(response)))) => (dialog, response),
        Ok(Ok((_, None))) => {
            cancel.cancel();
            return Err("SIPREC INVITE ended without a final response".to_string());
        }
        Ok(Err(error)) => {
            cancel.cancel();
            return Err(format!("SIPREC INVITE failed: {error}"));
        }
        Err(_) => {
            cancel.cancel();
            return Err(format!(
                "SIPREC INVITE to {srs_uri} timed out after {}s",
                timeout.as_secs()
            ));
        }
    };
    if response.status_code.kind() != rsipstack::sip::StatusCodeKind::Successful {
        cancel.cancel();
        return Err(format!(
            "SRS rejected SIPREC INVITE with {}",
            response.status_code
        ));
    }
    let answer_sdp = if response.body().is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(response.body()).into_owned())
    };
    let call_id = dialog.id().call_id.clone();
    let monitor_layer = dialog_layer.clone();
    crate::utils::spawn(async move {
        while let Some(state) = state_rx.recv().await {
            if let rsipstack::dialog::dialog::DialogState::Terminated(id, _) = state {
                monitor_layer.remove_dialog(&id);
                break;
            }
        }
    });
    Ok(SiprecSession {
        call_id,
        srs_uri: srs_uri.to_string(),
        answer_sdp,
        dialog,
        dialog_layer,
        cancel,
        _state_tx: state_tx,
    })
}

/// RTP destination and payload type advertised in the SRS 200 OK SDP answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrsRtpTarget {
    pub addr: std::net::SocketAddr,
    pub payload_type: u8,
}

/// Parse the first `m=audio` / `c=IN IP` line pair from an SRS SDP answer.
pub fn parse_srs_answer_sdp(sdp: &str) -> Result<SrsRtpTarget, String> {
    let mut connection: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut payload_type: Option<u8> = None;
    for line in sdp.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("c=IN IP4 ") {
            if let Some(ip) = rest.split_whitespace().next() {
                connection = Some(ip.to_string());
            }
        } else if let Some(rest) = line.strip_prefix("c=IN IP6 ") {
            if let Some(ip) = rest.split_whitespace().next() {
                connection = Some(format!("[{ip}]"));
            }
        } else if let Some(rest) = line.strip_prefix("m=audio ") {
            let mut parts = rest.split_whitespace();
            port = parts
                .next()
                .and_then(|value| value.split('/').next())
                .and_then(|value| value.parse::<u16>().ok());
            payload_type = parts
                .nth(1)
                .and_then(|value| value.parse::<u8>().ok());
        }
    }
    let ip = connection.ok_or_else(|| "SRS SDP answer has no c=IN IP line".to_string())?;
    let port = port.ok_or_else(|| "SRS SDP answer has no valid m=audio port".to_string())?;
    let pt = payload_type.ok_or_else(|| "SRS SDP answer has no valid m=audio payload type".to_string())?;
    let addr = format!("{ip}:{port}")
        .parse::<std::net::SocketAddr>()
        .map_err(|err| format!("invalid SRS RTP address: {err}"))?;
    Ok(SrsRtpTarget {
        addr,
        payload_type: pt,
    })
}

/// Serialize an RTP v2 packet for relay to the SRS.
pub fn build_relay_rtp_packet(
    payload_type: u8,
    sequence_number: u16,
    timestamp: u32,
    ssrc: u32,
    marker: bool,
    payload: &[u8],
) -> Vec<u8> {
    let mut packet = Vec::with_capacity(12 + payload.len());
    packet.push(0x80); // RTP version 2, no padding/extension/CSRC
    packet.push((u8::from(marker) << 7) | (payload_type & 0x7f));
    packet.extend_from_slice(&sequence_number.to_be_bytes());
    packet.extend_from_slice(&timestamp.to_be_bytes());
    packet.extend_from_slice(&ssrc.to_be_bytes());
    packet.extend_from_slice(payload);
    packet
}

/// Forwards tapped call RTP packets to the SRS as UDP/RTP (one SSRC per
/// recorded channel). Never blocks the recorder task: its queue is bounded and
/// overflow drops relay packets only.
pub struct SiprecRtpRelay {
    cancel: CancellationToken,
    forwarded: Arc<AtomicU64>,
}

impl SiprecRtpRelay {
    pub fn start(
        target: SrsRtpTarget,
        mut rx: tokio::sync::mpsc::Receiver<crate::media::media_recorder::RtpTapPacket>,
        enabled: Arc<AtomicBool>,
    ) -> Self {
        let cancel = CancellationToken::new();
        let forwarded = Arc::new(AtomicU64::new(0));
        let task_cancel = cancel.clone();
        let task_forwarded = forwarded.clone();
        crate::utils::spawn(async move {
            let socket = match tokio::net::UdpSocket::bind("0.0.0.0:0").await {
                Ok(socket) => socket,
                Err(err) => {
                    warn!(%err, "SIPREC relay failed to bind UDP socket");
                    return;
                }
            };
            let mut sequence = [0u16; 2];
            loop {
                tokio::select! {
                    _ = task_cancel.cancelled() => break,
                    packet = rx.recv() => {
                        let Some(packet) = packet else { break };
                        if !enabled.load(Ordering::Relaxed)
                            || (packet.payload_type != 0
                                && packet.payload_type != 8
                                && packet.payload_type != target.payload_type)
                        {
                            continue;
                        }
                        let channel = match packet.channel {
                            crate::media::media_recorder::CaptureChannel::Caller => 0,
                            crate::media::media_recorder::CaptureChannel::Callee => 1,
                        };
                        sequence[channel] = sequence[channel].wrapping_add(1);
                        let ssrc = if channel == 0 { 0x53505245 } else { 0x53505243 };
                        let raw = build_relay_rtp_packet(
                            target.payload_type,
                            sequence[channel],
                            packet.timestamp,
                            ssrc,
                            packet.marker,
                            &packet.payload,
                        );
                        match socket.send_to(&raw, target.addr).await {
                            Ok(_) => {
                                task_forwarded.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(err) => trace!(%err, "SIPREC relay UDP send failed"),
                        }
                    }
                }
            }
        });
        Self { cancel, forwarded }
    }

    pub fn forwarded(&self) -> u64 {
        self.forwarded.load(Ordering::Relaxed)
    }

    pub fn stop(self) {
        self.cancel.cancel();
    }
}

/// Active SIPREC session and its RTP relay, owned by one call session.
pub struct SiprecRuntime {
    pub session: SiprecSession,
    pub relay: SiprecRtpRelay,
    pub enabled: Arc<AtomicBool>,
}

impl SiprecRuntime {
    pub async fn stop(self) {
        self.enabled.store(false, Ordering::Relaxed);
        self.relay.stop();
        if let Err(err) = self.session.stop().await {
            warn!(%err, "SIPREC BYE failed during call cleanup");
        }
    }
}

/// Send-only G.711 audio offer sent to the SRS in the RFC 7866 INVITE.
/// RTP packets themselves are relayed out-of-dialog from the call's tap
/// (one SSRC per recording channel) to the address in the SRS answer.
pub fn build_siprec_offer_sdp(session_id: &str) -> String {
    let origin_id = session_id
        .bytes()
        .fold(0u64, |acc, byte| acc.wrapping_mul(31).wrapping_add(u64::from(byte)));
    format!(
        "v=0\r\n\
         o=- {origin_id} 2 IN IP4 127.0.0.1\r\n\
         s=RustPBX SIPREC\r\n\
         c=IN IP4 0.0.0.0\r\n\
         t=0 0\r\n\
         m=audio 0 RTP/AVP 0 8\r\n\
         a=rtpmap:0 PCMU/8000\r\n\
         a=rtpmap:8 PCMA/8000\r\n\
         a=sendonly\r\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_srs_answer_sdp() {
        let sdp = concat!(
            "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\nc=IN IP4 127.0.0.2\r\n",
            "t=0 0\r\nm=audio 41000 RTP/AVP 0 8\r\na=rtpmap:0 PCMU/8000\r\n",
        );
        let target = parse_srs_answer_sdp(sdp).ok();
        assert_eq!(
            target.map(|t| (t.addr.to_string(), t.payload_type)),
            Some(("127.0.0.2:41000".to_string(), 0))
        );
        assert!(parse_srs_answer_sdp("v=0\r\n").is_err());
    }

    #[test]
    fn builds_rfc3550_rtp_header() {
        let raw = build_relay_rtp_packet(0, 0x0102, 0x03040506, 0x53505245, true, b"\x7f\xff");
        assert_eq!(raw, vec![0x80, 0x80, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x53, 0x50, 0x52, 0x45, 0x7f, 0xff]);
    }

    #[tokio::test]
    async fn relay_forwards_tapped_packets_to_srs() -> Result<(), Box<dyn std::error::Error>> {
        use crate::media::media_recorder::{CaptureChannel, RtpTapPacket};
        use tokio::sync::mpsc;

        let sink = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let target = SrsRtpTarget {
            addr: sink.local_addr()?,
            payload_type: 0,
        };
        let (tx, rx) = mpsc::channel(8);
        let enabled = Arc::new(AtomicBool::new(true));
        let relay = SiprecRtpRelay::start(target, rx, enabled.clone());
        tx.send(RtpTapPacket {
            channel: CaptureChannel::Caller,
            payload_type: 0,
            sequence_number: 7,
            timestamp: 160,
            ssrc: 0xdeadbeef,
            marker: false,
            payload: vec![0x7f, 0xff],
        })
        .await?;

        let mut buf = [0u8; 128];
        let (len, _) = tokio::time::timeout(std::time::Duration::from_secs(2), sink.recv_from(&mut buf)).await??;
        assert_eq!(&buf[..12], &[0x80, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xa0, 0x53, 0x50, 0x52, 0x45]);
        assert_eq!(&buf[12..len], b"\x7f\xff");

        enabled.store(false, Ordering::Relaxed);
        tx.send(RtpTapPacket {
            channel: CaptureChannel::Callee,
            payload_type: 0,
            sequence_number: 1,
            timestamp: 320,
            ssrc: 1,
            marker: true,
            payload: vec![0x7f],
        })
        .await?;
        let quiet = tokio::time::timeout(std::time::Duration::from_millis(120), sink.recv_from(&mut buf)).await;
        assert!(quiet.is_err());
        relay.stop();
        Ok(())
    }

    fn sample_metadata() -> SiprecMetadata {
        metadata_from_call(
            "sess-1",
            "call-1",
            "sip:alice@example.com",
            "sip:+12125550100@example.com",
            "2026-12-26T10:00:00Z",
            Some("2026-12-26T10:05:00Z"),
        )
    }

    #[test]
    fn builds_rfc7865_metadata_xml() {
        let xml = sample_metadata().to_xml();
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
        assert!(xml.contains(&format!("xmlns=\"{SIPREC_NAMESPACE}\"")));
        assert!(xml.contains("<datamode>complete</datamode>"));
        assert!(xml.contains("<session id=\"sess-1\">"));
        assert!(xml.contains("<start-time>2026-12-26T10:00:00Z</start-time>"));
        assert!(xml.contains("<end-time>2026-12-26T10:05:00Z</end-time>"));
        assert!(xml.contains("<participant id=\"call-1-caller\" session=\"sess-1\">"));
        assert!(xml.contains("<aor>sip:alice@example.com</aor>"));
        assert!(xml.contains("<role>caller</role>"));
        assert!(xml.contains("<participant id=\"call-1-callee\" session=\"sess-1\">"));
        assert!(xml.contains("<stream id=\"call-1-stream\" session=\"sess-1\" label=\"mixed\" mix-type=\"audio\">"));
        assert!(xml.contains("<codec>PCMU</codec>"));
        assert!(xml.contains("</recording>"));
    }

    #[test]
    fn escapes_xml_metacharacters() {
        let meta = SiprecMetadata::new("sess-<&>", "2026-12-26T10:00:00Z").with_participant(
            SiprecParticipant {
                id: "p&1".to_string(),
                aor: "sip:a\"b<c>@example.com".to_string(),
                name: Some("Alice & Bob".to_string()),
                role: "caller".to_string(),
                start_time: None,
                end_time: None,
            },
        );
        let xml = meta.to_xml();
        assert!(xml.contains("sess-&lt;&amp;&gt;"));
        assert!(xml.contains("p&amp;1"));
        assert!(xml.contains("sip:a&quot;b&lt;c&gt;@example.com"));
        assert!(xml.contains("Alice &amp; Bob"));
    }

    #[test]
    fn builds_rfc7866_multipart_body_with_boundary() {
        let xml = sample_metadata().to_xml();
        let sdp = "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\n";
        let (content_type, body) = build_multipart_body("testboundary", sdp, &xml);
        assert_eq!(content_type, "multipart/mixed;boundary=testboundary");
        let body = String::from_utf8_lossy(&body);
        assert!(body.starts_with("--testboundary\r\n"));
        assert!(body.contains("Content-Type: application/sdp\r\n"));
        assert!(body.contains("Content-Disposition: session;handling=required"));
        assert!(body.contains("v=0\r\no=- 1 1 IN IP4 127.0.0.1"));
        assert!(body.contains("Content-Type: application/rs-metadata+xml\r\n"));
        assert!(body.contains("Content-ID: <metadata@rustpbx>"));
        assert!(body.contains(&format!("xmlns=\"{SIPREC_NAMESPACE}\"")));
        assert!(body.ends_with("--testboundary--\r\n"));
        assert_eq!(body.matches("--testboundary\r\n").count(), 2);
    }

    #[test]
    fn multipart_uses_default_boundary_when_empty() {
        let (content_type, body) = build_multipart_body("", "v=0\r\n", "<recording/>");
        assert_eq!(
            content_type,
            format!("multipart/mixed;boundary={SIPREC_DEFAULT_BOUNDARY}")
        );
        assert!(String::from_utf8_lossy(&body)
            .contains(&format!("--{SIPREC_DEFAULT_BOUNDARY}--")));
    }

    #[test]
    fn validates_siprec_config() {
        let mut cfg = SiprecConfig {
            enabled: true,
            recording_server: Some("http://not-sip.example".to_string()),
            metadata_export: true,
            timeout_secs: 5,
        };
        assert!(cfg.validate().is_err());
        cfg.recording_server = Some("sip:recorder@example.com".to_string());
        assert!(cfg.validate().is_ok());
        cfg.timeout_secs = 0;
        assert!(cfg.validate().is_err());
        cfg.timeout_secs = 5;
        cfg.enabled = false;
        cfg.recording_server = None;
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn siprec_config_defaults_timeout() -> Result<(), Box<dyn std::error::Error>> {
        let cfg = SiprecConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.timeout_secs, 5);
        assert!(cfg.metadata_export);
        let parsed: SiprecConfig = serde_json::from_str("{\"enabled\":true}")?;
        assert_eq!(parsed.timeout_secs, 5);
        let parsed: SiprecConfig =
            serde_json::from_str("{\"enabled\":true,\"timeout_secs\":12}")?;
        assert_eq!(parsed.timeout_secs, 12);
        Ok(())
    }

    #[tokio::test]
    async fn resolve_srs_destination_defaults_port_and_resolves_domains(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let uri = rsipstack::sip::Uri::try_from("sip:recorder@127.0.0.1:5070")?;
        let destination =
            resolve_srs_destination(&uri).await.map_err(std::io::Error::other)?;
        assert_eq!(
            destination,
            "127.0.0.1:5070".parse::<std::net::SocketAddr>()?
        );
        let uri = rsipstack::sip::Uri::try_from("sip:recorder@127.0.0.1")?;
        let destination =
            resolve_srs_destination(&uri).await.map_err(std::io::Error::other)?;
        assert_eq!(destination, "127.0.0.1:5060".parse::<std::net::SocketAddr>()?);
        let uri = rsipstack::sip::Uri::try_from("sip:recorder@localhost:5071")?;
        let destination =
            resolve_srs_destination(&uri).await.map_err(std::io::Error::other)?;
        assert_eq!(destination.port(), 5071);
        Ok(())
    }

    #[tokio::test]
    async fn start_siprec_session_rejects_invalid_configuration() {
        let metadata = sample_metadata();
        let offer = "v=0\r\n";
        let disabled = SiprecConfig::default();
        assert_eq!(
            start_siprec_session(&disabled, &metadata, offer)
                .await
                .err()
                .as_deref(),
            Some("siprec is disabled")
        );
        let mut no_server = SiprecConfig {
            enabled: true,
            ..Default::default()
        };
        no_server.recording_server = None;
        assert_eq!(
            start_siprec_session(&no_server, &metadata, offer)
                .await
                .err()
                .as_deref(),
            Some("siprec.recording_server is required")
        );
        let tls = SiprecConfig {
            enabled: true,
            recording_server: Some("sips:recorder@127.0.0.1:5070".to_string()),
            ..Default::default()
        };
        let error = start_siprec_session(&tls, &metadata, offer).await.err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("must be a sip: URI")
            ),
            "unexpected error: {error:?}"
        );
        let tcp = SiprecConfig {
            enabled: true,
            recording_server: Some("sip:recorder@127.0.0.1:5070;transport=tcp".to_string()),
            ..Default::default()
        };
        let error = start_siprec_session(&tcp, &metadata, offer).await.err();
        assert!(matches!(
            error.as_deref(),
            Some(message) if message.contains("unsupported SIPREC transport")
        ));
    }

    const SRS_ANSWER_SDP: &str = "v=0\r\no=srs 1 1 IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio 40000 RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n";

    const TEST_OFFER_SDP: &str = "v=0\r\no=rustpbx 1 1 IN IP4 127.0.0.1\r\ns=rustpbx\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio 41000 RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n";

    #[derive(Debug, Clone)]
    struct CapturedInvite {
        content_type: Option<String>,
        body: Vec<u8>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum MockSrsBehavior {
        Answer,
        RejectBusy,
        Silent,
    }

    /// Minimal in-process Session Recording Server (UAS) used by the SIPREC
    /// tests: answers the multipart INVITE with 200 OK + SDP, records the
    /// request, and acknowledges BYE. `Silent` binds a UDP socket that never
    /// responds (timeout path).
    struct MockSrs {
        addr: std::net::SocketAddr,
        cancel: CancellationToken,
        invite: std::sync::Arc<std::sync::Mutex<Option<CapturedInvite>>>,
        bye_rx: Option<tokio::sync::oneshot::Receiver<()>>,
    }

    impl MockSrs {
        async fn start(
            behavior: MockSrsBehavior,
        ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
            let cancel = CancellationToken::new();
            if behavior == MockSrsBehavior::Silent {
                let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
                let addr = socket.local_addr()?;
                let token = cancel.clone();
                tokio::spawn(async move {
                    token.cancelled().await;
                    drop(socket);
                });
                return Ok(Self {
                    addr,
                    cancel,
                    invite: std::sync::Arc::new(std::sync::Mutex::new(None)),
                    bye_rx: None,
                });
            }

            let transport_layer =
                rsipstack::transport::TransportLayer::new(cancel.clone());
            let udp = rsipstack::transport::udp::UdpConnection::create_connection(
                "127.0.0.1:0".parse()?,
                None,
                Some(cancel.clone()),
            )
            .await?;
            let addr = udp.get_addr().get_socketaddr()?;
            transport_layer.add_transport(udp.into());
            let endpoint = std::sync::Arc::new(
                rsipstack::EndpointBuilder::new()
                    .with_user_agent("rustpbx-siprec-mock-srs")
                    .with_transport_layer(transport_layer)
                    .with_cancel_token(cancel.clone())
                    .build(),
            );
            let dialog_layer = std::sync::Arc::new(
                rsipstack::dialog::dialog_layer::DialogLayer::new(endpoint.inner.clone()),
            );
            let mut incoming = endpoint.incoming_transactions()?;
            let serving = endpoint.clone();
            tokio::spawn(async move {
                let _ = serving.serve().await;
            });
            let (state_tx, mut state_rx) = dialog_layer.new_dialog_state_channel();
            tokio::spawn(async move { while state_rx.recv().await.is_some() {} });

            let invite = std::sync::Arc::new(std::sync::Mutex::new(None));
            let (bye_tx, bye_rx) = tokio::sync::oneshot::channel();
            let bye_tx = std::sync::Arc::new(std::sync::Mutex::new(Some(bye_tx)));
            let invite_ref = invite.clone();
            let task_token = cancel.clone();
            tokio::spawn(async move {
                loop {
                    let mut tx = tokio::select! {
                        _ = task_token.cancelled() => break,
                        incoming = incoming.recv() => match incoming {
                            Some(tx) => tx,
                            None => break,
                        },
                    };
                    use rsipstack::sip::{Header, Method, StatusCode};
                    match tx.original.method {
                        Method::Invite => {
                            let content_type = tx.original.headers.iter().find_map(|header| {
                                match header {
                                    Header::ContentType(ct) => Some(ct.value().to_string()),
                                    _ => None,
                                }
                            });
                            let captured = CapturedInvite {
                                content_type,
                                body: tx.original.body.clone(),
                            };
                            match invite_ref.lock() {
                                Ok(mut slot) => *slot = Some(captured),
                                Err(poisoned) => *poisoned.into_inner() = Some(captured),
                            }
                            if behavior == MockSrsBehavior::RejectBusy {
                                let _ = tx.reply(StatusCode::BusyHere).await;
                                continue;
                            }
                            let Ok(mut dialog) = dialog_layer.get_or_create_server_invite(
                                &tx,
                                state_tx.clone(),
                                None,
                                None,
                            ) else {
                                continue;
                            };
                            let _ = dialog.accept(None, Some(SRS_ANSWER_SDP.as_bytes().to_vec()));
                            tokio::spawn(async move {
                                let _ = dialog.handle(&mut tx).await;
                            });
                        }
                        Method::Bye => {
                            let _ = tx.reply(StatusCode::OK).await;
                            let sender = match bye_tx.lock() {
                                Ok(mut slot) => slot.take(),
                                Err(poisoned) => poisoned.into_inner().take(),
                            };
                            if let Some(sender) = sender {
                                let _ = sender.send(());
                            }
                        }
                        Method::Ack => {}
                        _ => {
                            let _ = tx.reply(StatusCode::OK).await;
                        }
                    }
                }
            });

            Ok(Self {
                addr,
                cancel,
                invite,
                bye_rx: Some(bye_rx),
            })
        }

        fn siprec_config(&self, timeout_secs: u64) -> SiprecConfig {
            SiprecConfig {
                enabled: true,
                recording_server: Some(format!("sip:recorder@{}", self.addr)),
                metadata_export: true,
                timeout_secs,
            }
        }

        fn captured_invite(&self) -> Option<CapturedInvite> {
            match self.invite.lock() {
                Ok(slot) => slot.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }

        fn shutdown(&self) {
            self.cancel.cancel();
        }
    }

    #[tokio::test]
    async fn siprec_session_completes_invite_ack_bye_against_mock_srs(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mut mock = MockSrs::start(MockSrsBehavior::Answer).await?;
        let cfg = mock.siprec_config(5);
        let session =
            start_siprec_session(&cfg, &sample_metadata(), TEST_OFFER_SDP)
                .await
                .map_err(std::io::Error::other)?;
        assert_eq!(
            session.srs_uri(),
            format!("sip:recorder@{}", mock.addr)
        );
        assert!(!session.call_id().is_empty());
        assert_eq!(session.answer_sdp(), Some(SRS_ANSWER_SDP));

        let captured = mock.captured_invite();
        let captured = captured.ok_or_else(|| {
            std::io::Error::other("mock SRS did not receive the SIPREC INVITE")
        })?;
        let content_type = captured
            .content_type
            .ok_or_else(|| std::io::Error::other("INVITE is missing Content-Type"))?;
        assert!(
            content_type.starts_with("multipart/mixed;boundary="),
            "unexpected INVITE Content-Type: {content_type}"
        );
        let body = String::from_utf8(captured.body)?;
        assert!(body.contains("Content-Type: application/sdp"));
        assert!(body.contains(TEST_OFFER_SDP.trim()));
        assert!(body.contains("Content-Type: application/rs-metadata+xml"));
        assert!(body.contains("<recording xmlns=\"urn:ietf:params:xml:ns:recording:1\">"));
        assert!(body.contains("<participant id=\"call-1-caller\" session=\"sess-1\">"));
        assert!(body.contains("</recording>"));

        session
            .stop()
            .await
            .map_err(std::io::Error::other)?;
        let bye_rx = mock
            .bye_rx
            .take()
            .ok_or_else(|| std::io::Error::other("mock SRS has no BYE channel"))?;
        tokio::time::timeout(Duration::from_secs(3), bye_rx).await??;
        mock.shutdown();
        Ok(())
    }

    #[tokio::test]
    async fn siprec_session_reports_srs_rejection() -> Result<(), Box<dyn std::error::Error + Send + Sync>>
    {
        let mock = MockSrs::start(MockSrsBehavior::RejectBusy).await?;
        let cfg = mock.siprec_config(5);
        let error = start_siprec_session(&cfg, &sample_metadata(), TEST_OFFER_SDP)
            .await
            .err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("rejected SIPREC INVITE with 486")
            ),
            "unexpected error: {error:?}"
        );
        mock.shutdown();
        Ok(())
    }

    #[tokio::test]
    async fn siprec_session_times_out_without_srs_response(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mock = MockSrs::start(MockSrsBehavior::Silent).await?;
        let cfg = mock.siprec_config(1);
        let error = start_siprec_session(&cfg, &sample_metadata(), TEST_OFFER_SDP)
            .await
            .err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("timed out after 1s")
            ),
            "unexpected error: {error:?}"
        );
        mock.shutdown();
        Ok(())
    }

    /// SIPp UAS / external SRS check. Launch the SIPp UAS mock and run this
    /// test with `scripts/siprec_sipp_mock.sh` (renders
    /// `tests/sipp-bench/siprec_srs_uas.xml` with a free port, starts SIPp
    /// natively or in Docker, sets `SIPREC_SIPP_UAS_ADDR`). Real SRS runs can
    /// reuse the same test via `--srs-addr host:port`.
    #[tokio::test]
    #[ignore = "requires SIPREC_SIPP_UAS_ADDR=host:port pointing at a SIPp UAS / SRS (run scripts/siprec_sipp_mock.sh)"]
    async fn siprec_session_against_external_sipp_uas(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let target = std::env::var("SIPREC_SIPP_UAS_ADDR")
            .map_err(|_| std::io::Error::other("SIPREC_SIPP_UAS_ADDR must be set"))?;
        let cfg = SiprecConfig {
            enabled: true,
            recording_server: Some(format!("sip:recorder@{target}")),
            metadata_export: true,
            timeout_secs: 10,
        };
        let session = start_siprec_session(&cfg, &sample_metadata(), TEST_OFFER_SDP)
            .await
            .map_err(std::io::Error::other)?;
        let answer = session.answer_sdp().ok_or_else(|| {
            std::io::Error::other("SIPp UAS did not return an SDP answer")
        })?;
        assert!(answer.contains("m=audio"), "unexpected answer SDP: {answer}");
        session
            .stop()
            .await
            .map_err(std::io::Error::other)?;
        Ok(())
    }
}
