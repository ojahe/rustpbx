#![forbid(unsafe_code)]
//! Executable SIP release gate for RustPBX.
//!
//! Two layers of evidence are combined before a release gate can pass:
//!
//! 1. **Protocol conformance vectors** run locally against the real `rsipstack`
//!    parser used by the workspace (RFC 4475 torture-message subset).
//! 2. **Interoperability observations** supplied via a JSON manifest produced
//!    by running the SIPp / Asterisk / FreeSWITCH / Kamailio / OpenSIPS /
//!    baresip scenarios. Missing stable observations block the gate instead of
//!    being silently treated as passed.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Maturity {
    Stable,
    Beta,
    Preview,
}

impl fmt::Display for Maturity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stable => f.write_str("stable"),
            Self::Beta => f.write_str("beta"),
            Self::Preview => f.write_str("preview"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseExpect {
    pub register_success: bool,
    pub invite_bye: bool,
    pub min_rtp_packets: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteropCase {
    pub id: String,
    pub peer: String,
    pub scenario: String,
    pub maturity: Maturity,
    pub expect: CaseExpect,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observed {
    pub register_success: bool,
    pub invite_bye: bool,
    pub rtp_sent: u64,
    pub rtp_received: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateReport {
    pub case_id: String,
    pub passed: bool,
    pub details: Vec<String>,
}

pub fn default_cases() -> Vec<InteropCase> {
    let full = CaseExpect {
        register_success: true,
        invite_bye: true,
        min_rtp_packets: 250,
    };
    let signaling_only = CaseExpect {
        register_success: true,
        invite_bye: true,
        min_rtp_packets: 0,
    };

    vec![
        InteropCase {
            id: "sipp-digest-register".to_string(),
            peer: "SIPp 3.8".to_string(),
            scenario: "Digest REGISTER concurrency + authenticated INVITE/BYE".to_string(),
            maturity: Maturity::Stable,
            expect: signaling_only.clone(),
        },
        InteropCase {
            id: "sipp-rtp-g711u".to_string(),
            peer: "SIPp 3.8".to_string(),
            scenario: "407 -> INVITE -> 180/200 -> ACK -> RTP -> BYE, 250/250 packets".to_string(),
            maturity: Maturity::Stable,
            expect: full.clone(),
        },
        InteropCase {
            id: "asterisk".to_string(),
            peer: "Asterisk".to_string(),
            scenario: "register + inbound/outbound INVITE + DTMF".to_string(),
            maturity: Maturity::Beta,
            expect: signaling_only.clone(),
        },
        InteropCase {
            id: "freeswitch".to_string(),
            peer: "FreeSWITCH".to_string(),
            scenario: "register + B2BUA + RTP relay".to_string(),
            maturity: Maturity::Beta,
            expect: full.clone(),
        },
        InteropCase {
            id: "kamailio".to_string(),
            peer: "Kamailio".to_string(),
            scenario: "REGISTER proxy + INVITE loop".to_string(),
            maturity: Maturity::Beta,
            expect: signaling_only.clone(),
        },
        InteropCase {
            id: "opensips".to_string(),
            peer: "OpenSIPS".to_string(),
            scenario: "SBC-facing REGISTER + INVITE".to_string(),
            maturity: Maturity::Preview,
            expect: signaling_only.clone(),
        },
        InteropCase {
            id: "baresip".to_string(),
            peer: "baresip".to_string(),
            scenario: "UA interoperability and audio".to_string(),
            maturity: Maturity::Preview,
            expect: full,
        },
    ]
}

#[derive(Debug, Clone)]
pub struct ReleaseGate {
    cases: Vec<InteropCase>,
}

impl ReleaseGate {
    pub fn new(cases: Vec<InteropCase>) -> Self {
        Self { cases }
    }

    pub fn with_default_cases() -> Self {
        Self::new(default_cases())
    }

    pub fn cases(&self) -> &[InteropCase] {
        &self.cases
    }

    pub fn evaluate(&self, case_id: &str, observed: &Observed) -> GateReport {
        let Some(case) = self.cases.iter().find(|case| case.id == case_id) else {
            return GateReport {
                case_id: case_id.to_string(),
                passed: false,
                details: vec!["unknown case".to_string()],
            };
        };
        let mut details = Vec::new();
        if case.expect.register_success && !observed.register_success {
            details.push("register failed".to_string());
        }
        if case.expect.invite_bye && !observed.invite_bye {
            details.push("invite/bye failed".to_string());
        }
        if observed.rtp_sent < case.expect.min_rtp_packets
            || observed.rtp_received < case.expect.min_rtp_packets
        {
            details.push(format!(
                "rtp packet count {}/{} below {}",
                observed.rtp_sent, observed.rtp_received, case.expect.min_rtp_packets
            ));
        }
        GateReport {
            case_id: case.id.clone(),
            passed: details.is_empty(),
            details,
        }
    }

    /// A release is ready when every stable case has passed. Beta/preview
    /// failures are reported but do not block the local native release.
    pub fn release_ready(&self, reports: &[GateReport]) -> bool {
        self.cases
            .iter()
            .filter(|case| case.maturity == Maturity::Stable)
            .all(|case| {
                reports
                    .iter()
                    .any(|report| report.case_id == case.id && report.passed)
            })
    }

    /// Strict gate used by the CLI and CI: every stable interop case must have
    /// a passing observation, every observed case must pass, and all local
    /// protocol vectors must pass. With `allow_unverified`, missing stable
    /// observations are reported as skipped instead of blocking; failures are
    /// never excused.
    pub fn strict_ready(
        &self,
        manifest: &InteropManifest,
        vectors: &[ProtocolVectorResult],
        allow_unverified: bool,
    ) -> bool {
        let vectors_ok = vectors.iter().all(|vector| vector.passed);
        let stable_ok = self
            .cases
            .iter()
            .filter(|case| case.maturity == Maturity::Stable)
            .all(|case| match manifest.cases.get(&case.id) {
                Some(observed) => self.evaluate(&case.id, observed).passed,
                None => allow_unverified,
            });
        let observed_ok = manifest
            .cases
            .iter()
            .all(|(case_id, observed)| self.evaluate(case_id, observed).passed);
        vectors_ok && stable_ok && observed_ok
    }
}

/// Raw interop observations produced by external SIP peers. Keys are the case
/// ids from [`default_cases`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteropManifest {
    #[serde(default)]
    pub cases: BTreeMap<String, Observed>,
}

impl InteropManifest {
    pub fn parse(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseStatus {
    Passed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, Serialize)]
pub struct CaseEvaluation {
    pub case_id: String,
    pub peer: String,
    pub maturity: Maturity,
    pub status: CaseStatus,
    pub details: Vec<String>,
}

/// Evaluate every configured case against an observation manifest. Cases
/// without an observation are `skipped` with a machine-readable reason.
pub fn evaluate_manifest(
    gate: &ReleaseGate,
    manifest: &InteropManifest,
) -> Vec<CaseEvaluation> {
    gate.cases()
        .iter()
        .map(|case| match manifest.cases.get(&case.id) {
            Some(observed) => {
                let report = gate.evaluate(&case.id, observed);
                CaseEvaluation {
                    case_id: case.id.clone(),
                    peer: case.peer.clone(),
                    maturity: case.maturity,
                    status: if report.passed {
                        CaseStatus::Passed
                    } else {
                        CaseStatus::Failed
                    },
                    details: report.details,
                }
            }
            None => CaseEvaluation {
                case_id: case.id.clone(),
                peer: case.peer.clone(),
                maturity: case.maturity,
                status: CaseStatus::Skipped,
                details: vec!["no observation in manifest".to_string()],
            },
        })
        .collect()
}

/// Fail fast when the manifest contains case ids that are not part of the
/// gate contract; wrong ids are usually a typo that would hide a missing run.
pub fn validate_manifest(
    gate: &ReleaseGate,
    manifest: &InteropManifest,
) -> Result<(), Vec<String>> {
    let unknown: Vec<String> = manifest
        .cases
        .keys()
        .filter(|case_id| !gate.cases().iter().any(|case| &case.id == *case_id))
        .cloned()
        .collect();
    if unknown.is_empty() {
        Ok(())
    } else {
        Err(unknown)
    }
}

// ── RFC 4475 protocol conformance vectors ───────────────────────────────────

#[derive(Debug, Clone, Copy)]
pub enum ProtocolExpectation {
    Request {
        method: &'static str,
        call_id: &'static str,
        body: &'static str,
    },
    Response {
        status: u16,
        call_id: &'static str,
    },
    Reject,
}

#[derive(Debug, Clone, Copy)]
pub struct ProtocolVector {
    pub id: &'static str,
    pub rfc_section: &'static str,
    pub description: &'static str,
    pub input: &'static str,
    pub expectation: ProtocolExpectation,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProtocolVectorResult {
    pub id: String,
    pub rfc_section: String,
    pub passed: bool,
    pub details: Vec<String>,
}

const VECTOR_MINIMAL_INVITE: &str = "INVITE sip:bob@biloxi.com SIP/2.0\r\n\
Via: SIP/2.0/UDP pc33.atlanta.com;branch=z9hG4bK776asdhds\r\n\
Max-Forwards: 70\r\n\
To: Bob <sip:bob@biloxi.com>\r\n\
From: Alice <sip:alice@atlanta.com>;tag=1928301774\r\n\
Call-ID: a84b4c76e66710@pc33.atlanta.com\r\n\
CSeq: 314159 INVITE\r\n\
Contact: <sip:alice@pc33.atlanta.com>\r\n\
Content-Length: 0\r\n\r\n";

const VECTOR_COMPACT_HEADERS: &str = "INVITE sip:bob@biloxi.com SIP/2.0\r\n\
v: SIP/2.0/UDP pc33.atlanta.com;branch=z9hG4bK-compact\r\n\
f: Alice <sip:alice@atlanta.com>;tag=1\r\n\
t: Bob <sip:bob@biloxi.com>\r\n\
i: compact-call-id@atlanta.com\r\n\
CSeq: 1 INVITE\r\n\
l: 0\r\n\r\n";

const VECTOR_SDP_BODY_WITH_COLONS: &str = "INVITE sip:bob@biloxi.com SIP/2.0\r\n\
Via: SIP/2.0/UDP pc33.atlanta.com;branch=z9hG4bK-sdp\r\n\
From: <sip:alice@atlanta.com>;tag=2\r\n\
To: <sip:bob@biloxi.com>\r\n\
Call-ID: sdp-colon@atlanta.com\r\n\
CSeq: 2 INVITE\r\n\
Content-Type: application/sdp\r\n\
Content-Length: 52\r\n\r\n\
v=0\r\n\
m=audio 49170 RTP/AVP 0\r\n\
a=rtpmap:0 PCMU/8000\r\n";

const VECTOR_200_OK: &str = "SIP/2.0 200 OK\r\n\
Via: SIP/2.0/UDP pc33.atlanta.com;branch=z9hG4bK776asdhds\r\n\
To: Bob <sip:bob@biloxi.com>;tag=a6c85cf\r\n\
From: Alice <sip:alice@atlanta.com>;tag=1928301774\r\n\
Call-ID: a84b4c76e66710@pc33.atlanta.com\r\n\
CSeq: 314159 INVITE\r\n\
Content-Length: 0\r\n\r\n";

const VECTOR_DUPLICATE_CONTENT_LENGTH: &str = "INVITE sip:bob@biloxi.com SIP/2.0\r\n\
Via: SIP/2.0/UDP pc33.atlanta.com;branch=z9hG4bK-dup\r\n\
From: <sip:alice@atlanta.com>;tag=3\r\n\
To: <sip:bob@biloxi.com>\r\n\
Call-ID: dup-cl@atlanta.com\r\n\
CSeq: 1 INVITE\r\n\
Content-Length: 0\r\n\
Content-Length: 0\r\n\r\n";

const VECTOR_MULTIPLE_VIA: &str = "OPTIONS sip:proxy.example.com SIP/2.0\r\n\
Via: SIP/2.0/UDP 10.0.0.1:5060;branch=z9hG4bK-a\r\n\
Via: SIP/2.0/UDP 10.0.0.2:5060;branch=z9hG4bK-b\r\n\
From: <sip:alice@example.com>;tag=4\r\n\
To: <sip:proxy.example.com>\r\n\
Call-ID: multi-via@example.com\r\n\
CSeq: 1 OPTIONS\r\n\
Content-Length: 0\r\n\r\n";

const VECTOR_URI_ESCAPED: &str = "INVITE sip:alice%40atlanta.com@sip.example.com SIP/2.0\r\n\
Via: SIP/2.0/UDP pc33.atlanta.com;branch=z9hG4bK-uri\r\n\
From: <sip:alice@atlanta.com>;tag=5\r\n\
To: <sip:bob@biloxi.com>\r\n\
Call-ID: uri-escape@example.com\r\n\
CSeq: 1 INVITE\r\n\
Content-Length: 0\r\n\r\n";

const VECTOR_HEADER_FOLDING: &str = "INVITE sip:bob@biloxi.com SIP/2.0\r\n\
Via: SIP/2.0/UDP pc33.atlanta.com;branch=z9hG4bK-fold\r\n\
From: Alice <sip:alice@atlanta.com>;\r\n tag=6\r\n\
To: Bob <sip:bob@biloxi.com>\r\n\
Call-ID: folding@atlanta.com\r\n\
CSeq: 1 INVITE\r\n\
Content-Length: 0\r\n\r\n";

static PROTOCOL_VECTORS: &[ProtocolVector] = &[
    ProtocolVector {
        id: "rfc4475-3.1.1.1-minimal-invite",
        rfc_section: "RFC 4475 §3.1.1.1",
        description: "minimal valid INVITE parses with headers intact",
        input: VECTOR_MINIMAL_INVITE,
        expectation: ProtocolExpectation::Request {
            method: "INVITE",
            call_id: "a84b4c76e66710@pc33.atlanta.com",
            body: "",
        },
    },
    ProtocolVector {
        id: "rfc4475-3.1.1.2-200-ok",
        rfc_section: "RFC 4475 §3.1.1.2",
        description: "minimal 200 OK response parses with status and Call-ID",
        input: VECTOR_200_OK,
        expectation: ProtocolExpectation::Response {
            status: 200,
            call_id: "a84b4c76e66710@pc33.atlanta.com",
        },
    },
    ProtocolVector {
        id: "rfc4475-3.1.2.1-compact-form",
        rfc_section: "RFC 4475 §3.1.2.1",
        description: "compact header names (v/f/t/i/l) are accepted",
        input: VECTOR_COMPACT_HEADERS,
        expectation: ProtocolExpectation::Request {
            method: "INVITE",
            call_id: "compact-call-id@atlanta.com",
            body: "",
        },
    },
    ProtocolVector {
        id: "rfc4475-3.1.2.2-sdp-body-colons",
        rfc_section: "RFC 4475 §3.1.2.2",
        description: "Content-Length framing keeps SDP body with colons intact",
        input: VECTOR_SDP_BODY_WITH_COLONS,
        expectation: ProtocolExpectation::Request {
            method: "INVITE",
            call_id: "sdp-colon@atlanta.com",
            body: "v=0\r\nm=audio 49170 RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n",
        },
    },
    ProtocolVector {
        id: "rfc4475-3.3.9-duplicate-content-length",
        rfc_section: "RFC 4475 §3.3.9",
        description: "duplicate Content-Length must be rejected",
        input: VECTOR_DUPLICATE_CONTENT_LENGTH,
        expectation: ProtocolExpectation::Reject,
    },
    ProtocolVector {
        id: "rfc4475-multiple-via",
        rfc_section: "RFC 3261 §7.3.2",
        description: "multiple Via headers parse as a valid request",
        input: VECTOR_MULTIPLE_VIA,
        expectation: ProtocolExpectation::Request {
            method: "OPTIONS",
            call_id: "multi-via@example.com",
            body: "",
        },
    },
    ProtocolVector {
        id: "rfc4475-escaped-uri-user",
        rfc_section: "RFC 3261 §19.1.1",
        description: "escaped characters in request URI user part are accepted",
        input: VECTOR_URI_ESCAPED,
        expectation: ProtocolExpectation::Request {
            method: "INVITE",
            call_id: "uri-escape@example.com",
            body: "",
        },
    },
    ProtocolVector {
        id: "rfc4475-header-line-folding",
        rfc_section: "RFC 3261 §7.3.1",
        description: "folded header lines (CRLF + whitespace) are accepted",
        input: VECTOR_HEADER_FOLDING,
        expectation: ProtocolExpectation::Request {
            method: "INVITE",
            call_id: "folding@atlanta.com",
            body: "",
        },
    },
];

pub fn protocol_vectors() -> &'static [ProtocolVector] {
    PROTOCOL_VECTORS
}

fn check_vector(vector: &ProtocolVector) -> ProtocolVectorResult {
    use rsipstack::sip::SipMessage;
    use rsipstack::sip::message::HeadersExt;
    use rsipstack::sip::parser::parse_message;

    let mut details = Vec::new();
    let passed = match parse_message(vector.input.as_bytes()) {
        Ok(message) => match vector.expectation {
            ProtocolExpectation::Request {
                method,
                call_id,
                body,
            } => {
                let mut ok = true;
                match message {
                    SipMessage::Request(request) => {
                        if request.method.to_string() != method {
                            ok = false;
                            details.push(format!(
                                "expected method {method}, got {}",
                                request.method
                            ));
                        }
                        let parsed_call_id = request
                            .call_id_header()
                            .map(|header| header.value().trim().to_string())
                            .unwrap_or_default();
                        if parsed_call_id != call_id {
                            ok = false;
                            details.push(format!(
                                "expected Call-ID {call_id}, got {parsed_call_id:?}"
                            ));
                        }
                        let parsed_body = String::from_utf8_lossy(request.body());
                        if parsed_body != body {
                            ok = false;
                            details.push(format!(
                                "body mismatch: expected {} bytes, got {} bytes",
                                body.len(),
                                parsed_body.len()
                            ));
                        }
                    }
                    SipMessage::Response(response) => {
                        ok = false;
                        details.push(format!(
                            "expected request, got response {}",
                            response.status_code()
                        ));
                    }
                }
                ok
            }
            ProtocolExpectation::Response { status, call_id } => {
                let mut ok = true;
                match message {
                    SipMessage::Response(response) => {
                        if response.status_code().code() != status {
                            ok = false;
                            details.push(format!(
                                "expected status {status}, got {}",
                                response.status_code()
                            ));
                        }
                        let parsed_call_id = response
                            .call_id_header()
                            .map(|header| header.value().trim().to_string())
                            .unwrap_or_default();
                        if parsed_call_id != call_id {
                            ok = false;
                            details.push(format!(
                                "expected Call-ID {call_id}, got {parsed_call_id:?}"
                            ));
                        }
                    }
                    SipMessage::Request(_) => {
                        ok = false;
                        details.push("expected response, got request".to_string());
                    }
                }
                ok
            }
            ProtocolExpectation::Reject => {
                details.push("expected parser rejection, but message parsed".to_string());
                false
            }
        },
        Err(error) => match vector.expectation {
            ProtocolExpectation::Reject => true,
            _ => {
                details.push(format!("parser error: {error}"));
                false
            }
        },
    };
    ProtocolVectorResult {
        id: vector.id.to_string(),
        rfc_section: vector.rfc_section.to_string(),
        passed,
        details,
    }
}

pub fn run_protocol_vectors() -> Vec<ProtocolVectorResult> {
    PROTOCOL_VECTORS.iter().map(check_vector).collect()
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
    fn sipp_rtp_case_requires_250_packets_each_way() {
        let gate = ReleaseGate::with_default_cases();
        let observed = Observed {
            register_success: true,
            invite_bye: true,
            rtp_sent: 250,
            rtp_received: 249,
        };
        let report = gate.evaluate("sipp-rtp-g711u", &observed);
        assert!(!report.passed);
        assert!(report.details.iter().any(|d| d.contains("rtp packet count")));
    }

    #[test]
    fn stable_cases_gate_release() {
        let gate = ReleaseGate::with_default_cases();
        let good = Observed {
            register_success: true,
            invite_bye: true,
            rtp_sent: 250,
            rtp_received: 250,
        };
        let reports = vec![
            gate.evaluate("sipp-digest-register", &good),
            gate.evaluate("sipp-rtp-g711u", &good),
        ];
        assert!(gate.release_ready(&reports));
        assert!(!gate.release_ready(&[]));
    }

    #[test]
    fn protocol_vectors_pass_against_real_parser() {
        let results = run_protocol_vectors();
        assert!(results.len() >= 6);
        for result in results {
            assert!(
                result.passed,
                "{} failed: {:?}",
                result.id, result.details
            );
        }
    }

    #[test]
    fn strict_gate_requires_stable_observations_unless_allowed() {
        let gate = ReleaseGate::with_default_cases();
        let vectors = run_protocol_vectors();
        let empty = InteropManifest::default();
        assert!(!gate.strict_ready(&empty, &vectors, false));
        assert!(gate.strict_ready(&empty, &vectors, true));

        let full = Observed {
            register_success: true,
            invite_bye: true,
            rtp_sent: 250,
            rtp_received: 250,
        };
        let mut manifest = InteropManifest::default();
        manifest.cases.insert("sipp-digest-register".into(), full.clone());
        manifest.cases.insert("sipp-rtp-g711u".into(), full);
        assert!(gate.strict_ready(&manifest, &vectors, false));
    }

    #[test]
    fn manifest_rejects_unknown_cases_and_reports_skips() {
        let gate = ReleaseGate::with_default_cases();
        let manifest = InteropManifest::parse(
            r#"{"cases":{"not-a-case":{"register_success":true,"invite_bye":true,"rtp_sent":0,"rtp_received":0}}}"#,
        )
        .must();
        assert_eq!(validate_manifest(&gate, &manifest), Err(vec!["not-a-case".to_string()]));
        let evaluations = evaluate_manifest(&gate, &manifest);
        assert!(evaluations.iter().any(|item| item.status == CaseStatus::Skipped));
    }
}
