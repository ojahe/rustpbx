use super::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", content = "params")]
pub enum RwiCommandPayload {
    #[serde(rename = "session.subscribe", alias = "Subscribe")]
    Subscribe {
        #[serde(default)]
        contexts: Vec<String>,
        events: Option<Vec<String>>,
    },
    #[serde(rename = "session.unsubscribe", alias = "Unsubscribe")]
    Unsubscribe {
        #[serde(default)]
        contexts: Vec<String>,
    },
    #[serde(rename = "call.set_var")]
    SetVar {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        key: String,
        #[serde(default)]
        value: String,
    },
    #[serde(rename = "call.get_var")]
    GetVar {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        key: String,
    },
    /// Replace the whole user data object of a call session. Requires the
    /// call's `session_id` (for the main call this equals the `call_id`).
    #[serde(rename = "call.set_userdata")]
    SetUserData {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        data: serde_json::Map<String, serde_json::Value>,
    },
    /// Read the whole user data object of a call session.
    #[serde(rename = "call.get_userdata")]
    GetUserData {
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "session.attach_call")]
    AttachCall {
        #[serde(default)]
        call_id: String,
        #[serde(
            default = "default_ownership_mode",
            deserialize_with = "ownership_mode_from_wire"
        )]
        mode: OwnershipMode,
    },
    #[serde(rename = "session.list_calls", alias = "ListCalls")]
    ListCalls,
    #[serde(rename = "session.detach_call")]
    DetachCall {
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "call.originate", alias = "Originate")]
    Originate(OriginateRequest),
    #[serde(rename = "call.answer", alias = "Answer")]
    Answer {
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "call.reject")]
    Reject {
        #[serde(default)]
        call_id: String,
        reason: Option<String>,
    },
    #[serde(rename = "call.ring")]
    Ring {
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "call.hangup")]
    Hangup {
        #[serde(default)]
        call_id: String,
        reason: Option<String>,
        code: Option<u16>,
    },
    #[serde(rename = "call.bridge")]
    Bridge {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        leg_a: String,
        #[serde(default)]
        leg_b: String,
    },
    #[serde(rename = "call.unbridge")]
    Unbridge {
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "call.transfer")]
    Transfer {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        target: String,
    },
    #[serde(rename = "call.transfer.replace")]
    TransferReplace {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        target: String,
    },
    #[serde(rename = "call.transfer.attended")]
    TransferAttended {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        target: String,
        timeout_secs: Option<u32>,
    },
    #[serde(rename = "call.transfer.complete")]
    TransferComplete {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        consultation_call_id: String,
    },
    #[serde(rename = "call.transfer.cancel")]
    TransferCancel {
        #[serde(default)]
        consultation_call_id: String,
    },
    #[serde(rename = "call.hold")]
    CallHold {
        #[serde(default)]
        call_id: String,
        music: Option<String>,
    },
    #[serde(rename = "call.unhold")]
    CallUnhold {
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "call.set_ringback_source")]
    SetRingbackSource {
        #[serde(default)]
        target_call_id: String,
        #[serde(default)]
        source_call_id: String,
    },
    #[serde(rename = "media.play", alias = "MediaPlay")]
    MediaPlay(MediaPlayRequest),
    #[serde(rename = "media.stop")]
    MediaStop {
        #[serde(default)]
        call_id: String,
        /// Target leg (None = all legs)
        leg_id: Option<String>,
    },
    #[serde(rename = "call.send_dtmf")]
    CallSendDtmf {
        #[serde(default)]
        call_id: String,
        leg_id: Option<String>,
        #[serde(default)]
        digits: String,
    },
    #[serde(rename = "dtmf.collect")]
    DtmfCollect(DtmfCollectRequest),
    #[serde(rename = "record.start")]
    RecordStart(RecordStartRequest),
    #[serde(rename = "record.pause")]
    RecordPause {
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "record.resume")]
    RecordResume {
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "record.stop")]
    RecordStop {
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "queue.enqueue")]
    QueueEnqueue(QueueEnqueueRequest),
    #[serde(rename = "queue.dequeue")]
    QueueDequeue {
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "queue.hold")]
    QueueHold {
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "queue.unhold")]
    QueueUnhold {
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "queue.set_priority")]
    QueueSetPriority {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        priority: u32,
    },
    #[serde(rename = "queue.assign_agent")]
    QueueAssignAgent {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        agent_id: String,
    },
    #[serde(rename = "queue.requeue")]
    QueueRequeue {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        queue_id: String,
        priority: Option<u32>,
        /// Optional skill groups to report on the re-`queue_joined` event
        /// (mirrors `QueueEnqueueRequest::skill_groups`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skill_groups: Option<Vec<String>>,
    },
    #[serde(rename = "supervisor.listen")]
    SupervisorListen {
        #[serde(default)]
        supervisor_call_id: String,
        #[serde(default)]
        target_call_id: String,
    },
    #[serde(rename = "supervisor.whisper")]
    SupervisorWhisper {
        #[serde(default)]
        supervisor_call_id: String,
        #[serde(default)]
        target_call_id: String,
        #[serde(default)]
        agent_leg: String,
    },
    #[serde(rename = "supervisor.barge")]
    SupervisorBarge {
        #[serde(default)]
        supervisor_call_id: String,
        #[serde(default)]
        target_call_id: String,
        #[serde(default)]
        agent_leg: String,
    },
    #[serde(rename = "supervisor.takeover")]
    SupervisorTakeover {
        #[serde(default)]
        supervisor_call_id: String,
        #[serde(default)]
        target_call_id: String,
    },
    #[serde(rename = "supervisor.stop")]
    SupervisorStop {
        #[serde(default)]
        supervisor_call_id: String,
        #[serde(default)]
        target_call_id: String,
    },
    #[serde(rename = "sip.message")]
    SipMessage {
        #[serde(default)]
        call_id: String,
        #[serde(default = "default_text_plain")]
        content_type: String,
        #[serde(default)]
        body: String,
    },
    #[serde(rename = "sip.notify")]
    SipNotify {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        event: String,
        #[serde(default = "default_application_json")]
        content_type: String,
        #[serde(default)]
        body: String,
    },
    /// Ask the ringing device to answer by itself (`NOTIFY` with
    /// `Event: talk`). Unlike `call.answer`, which answers in the PBX, this
    /// makes the phone go off-hook — when its vendor supports the event.
    #[serde(rename = "call.answer_device")]
    AnswerDevice {
        #[serde(default)]
        call_id: String,
        /// The ringing leg; may be omitted when only one leg rings.
        #[serde(default)]
        leg_id: Option<String>,
    },
    #[serde(rename = "sip.options_ping")]
    SipOptionsPing {
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "call.leg_add")]
    LegAdd {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        target: String,
        leg_id: Option<String>,
        /// SDP offer answered by a new media leg instead of dialing `target`
        #[serde(default)]
        offer: Option<String>,
    },
    #[serde(rename = "call.leg_remove")]
    LegRemove {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        leg_id: String,
    },
    #[serde(rename = "call.app_start")]
    AppStart {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        app_name: String,
        params: Option<serde_json::Value>,
    },
    #[serde(rename = "call.app_stop")]
    AppStop {
        #[serde(default)]
        call_id: String,
        reason: Option<String>,
    },
    #[serde(rename = "app.chain", alias = "AppChain")]
    AppChain {
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        app_name: String,
        params: Option<serde_json::Value>,
    },
    #[serde(rename = "conference.create")]
    ConferenceCreate(ConferenceCreateRequest),
    #[serde(rename = "conference.add")]
    ConferenceAdd {
        #[serde(default)]
        conf_id: String,
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "conference.remove")]
    ConferenceRemove {
        #[serde(default)]
        conf_id: String,
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "conference.mute")]
    ConferenceMute {
        #[serde(default)]
        conf_id: String,
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "conference.unmute")]
    ConferenceUnmute {
        #[serde(default)]
        conf_id: String,
        #[serde(default)]
        call_id: String,
    },
    #[serde(rename = "conference.destroy")]
    ConferenceDestroy {
        #[serde(default)]
        conf_id: String,
    },
    #[serde(rename = "conference.end")]
    ConferenceEnd {
        #[serde(default)]
        conf_id: String,
        #[serde(default)]
        host_call_id: String,
    },
    #[serde(rename = "conference.merge")]
    ConferenceMerge {
        #[serde(default)]
        conf_id: String,
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        consultation_call_id: String,
    },
    #[serde(rename = "conference.seat_replace")]
    ConferenceSeatReplace {
        #[serde(default)]
        conf_id: String,
        #[serde(default)]
        old_call_id: String,
        #[serde(default)]
        new_call_id: String,
    },
    #[serde(rename = "session.resume")]
    SessionResume {},
    #[serde(rename = "call.resume")]
    CallResume {
        #[serde(default)]
        call_id: String,
    },
}
impl RwiCommandPayload {
    /// The call/session id this command targets, used to route event delivery
    /// and the unified-dispatch path. Conference commands return `None`: they
    /// are handled at the processor level (ConferenceManager) and never flow
    /// through the session command dispatch.
    pub fn dispatch_call_id(&self) -> Option<&str> {
        match self {
            RwiCommandPayload::Answer { call_id }
            | RwiCommandPayload::Hangup { call_id, .. }
            | RwiCommandPayload::Reject { call_id, .. }
            | RwiCommandPayload::Ring { call_id }
            | RwiCommandPayload::CallHold { call_id, .. }
            | RwiCommandPayload::CallUnhold { call_id }
            | RwiCommandPayload::Unbridge { call_id }
            | RwiCommandPayload::Transfer { call_id, .. }
            | RwiCommandPayload::TransferReplace { call_id, .. }
            | RwiCommandPayload::TransferAttended { call_id, .. }
            | RwiCommandPayload::TransferComplete { call_id, .. }
            | RwiCommandPayload::SetRingbackSource {
                target_call_id: call_id,
                ..
            }
            | RwiCommandPayload::MediaStop { call_id, .. }
            | RwiCommandPayload::AttachCall { call_id, .. }
            | RwiCommandPayload::DetachCall { call_id }
            | RwiCommandPayload::RecordPause { call_id }
            | RwiCommandPayload::RecordResume { call_id }
            | RwiCommandPayload::RecordStop { call_id }
            | RwiCommandPayload::QueueDequeue { call_id }
            | RwiCommandPayload::QueueHold { call_id }
            | RwiCommandPayload::QueueUnhold { call_id }
            | RwiCommandPayload::QueueSetPriority { call_id, .. }
            | RwiCommandPayload::QueueAssignAgent { call_id, .. }
            | RwiCommandPayload::QueueRequeue { call_id, .. }
            | RwiCommandPayload::SupervisorListen {
                target_call_id: call_id,
                ..
            }
            | RwiCommandPayload::SupervisorWhisper {
                target_call_id: call_id,
                ..
            }
            | RwiCommandPayload::SupervisorBarge {
                target_call_id: call_id,
                ..
            }
            | RwiCommandPayload::SupervisorTakeover {
                target_call_id: call_id,
                ..
            }
            | RwiCommandPayload::SupervisorStop {
                target_call_id: call_id,
                ..
            }
            | RwiCommandPayload::SipMessage { call_id, .. }
            | RwiCommandPayload::SipNotify { call_id, .. }
            | RwiCommandPayload::SipOptionsPing { call_id }
            | RwiCommandPayload::AnswerDevice { call_id, .. }
            | RwiCommandPayload::LegAdd { call_id, .. }
            | RwiCommandPayload::LegRemove { call_id, .. }
            | RwiCommandPayload::CallResume { call_id, .. } => Some(call_id.as_str()),
            RwiCommandPayload::Bridge { call_id, leg_a, .. } => Some(if call_id.is_empty() { leg_a.as_str() } else { call_id.as_str() }),
            RwiCommandPayload::TransferCancel {
                consultation_call_id,
            } => Some(consultation_call_id.as_str()),
            RwiCommandPayload::MediaPlay(req) => Some(req.call_id.as_str()),
            RwiCommandPayload::Originate(req) => Some(req.call_id.as_str()),
            RwiCommandPayload::RecordStart(req) => Some(req.call_id.as_str()),
            RwiCommandPayload::QueueEnqueue(req) => Some(req.call_id.as_str()),
            RwiCommandPayload::DtmfCollect(req) => Some(req.call_id.as_str()),
            RwiCommandPayload::SetVar { call_id, .. }
            | RwiCommandPayload::GetVar { call_id, .. }
            | RwiCommandPayload::SetUserData { call_id, .. }
            | RwiCommandPayload::GetUserData { call_id, .. } => Some(call_id.as_str()),
            RwiCommandPayload::CallSendDtmf { call_id, .. }
            | RwiCommandPayload::AppStart { call_id, .. }
            | RwiCommandPayload::AppStop { call_id, .. }
            | RwiCommandPayload::AppChain { call_id, .. } => Some(call_id.as_str()),
            RwiCommandPayload::ConferenceCreate(_)
            | RwiCommandPayload::ConferenceDestroy { .. }
            | RwiCommandPayload::ConferenceEnd { .. }
            | RwiCommandPayload::ConferenceSeatReplace { .. }
            | RwiCommandPayload::ConferenceAdd { .. }
            | RwiCommandPayload::ConferenceRemove { .. }
            | RwiCommandPayload::ConferenceMute { .. }
            | RwiCommandPayload::ConferenceUnmute { .. }
            | RwiCommandPayload::ConferenceMerge { .. }
            | RwiCommandPayload::Subscribe { .. }
            | RwiCommandPayload::Unsubscribe { .. }
            | RwiCommandPayload::ListCalls
            | RwiCommandPayload::SessionResume { .. } => None,
        }
    }
}
// ── serde helpers for the wire format ─────────────────────────────────────

fn default_text_plain() -> String {
    "text/plain".to_string()
}

fn default_application_json() -> String {
    "application/json".to_string()
}

fn default_ownership_mode() -> OwnershipMode {
    OwnershipMode::Control
}

/// Wire mode strings are lowercase ("listen"/"whisper"/"barge"); anything
/// else (including "control" and unknown values) maps to Control.
fn ownership_mode_from_wire<'de, D>(deserializer: D) -> Result<OwnershipMode, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s: Option<String> = Option::deserialize(deserializer)?;
    Ok(match s.as_deref() {
        Some("listen") => OwnershipMode::Listen,
        Some("whisper") => OwnershipMode::Whisper,
        Some("barge") => OwnershipMode::Barge,
        _ => OwnershipMode::Control,
    })
}
impl RwiCommandPayload {
    /// Post-deserialization fixups: generate call/conference ids when the
    /// client omitted them.
    pub fn normalize(&mut self) {
        match self {
            Self::Originate(r) => {
                if r.call_id.is_empty() {
                    r.call_id = Uuid::new_v4().to_string();
                }
                // Historical quirk preserved for wire compatibility: the
                // WS layer has always dropped extra_headers from originate
                // requests (the SIP-side headers come from the dialplan).
                r.extra_headers = HashMap::new();
            }
            Self::MediaPlay(r) => {
                if r.call_id.is_empty() {
                    r.call_id = Uuid::new_v4().to_string();
                }
            }
            Self::RecordStart(r) => {
                if r.call_id.is_empty() {
                    r.call_id = Uuid::new_v4().to_string();
                }
            }
            Self::QueueEnqueue(r) => {
                if r.call_id.is_empty() {
                    r.call_id = Uuid::new_v4().to_string();
                }
            }
            Self::ConferenceCreate(r) => {
                if r.conf_id.is_empty() {
                    r.conf_id = Uuid::new_v4().to_string();
                }
            }
            _ => {}
        }
    }
}
