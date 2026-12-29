use crate::call::app::{
    AppAction, ApplicationContext, CallApp, CallAppType, CallController, CallInfo, RecordingInfo,
};
use crate::callrecord::CallRecordHangupReason;
use crate::mail::{MailAttachment, OutboundMail};
use async_trait::async_trait;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use std::time::Duration;
use tracing::{info, warn};

/// Voicemail application that records a message for a specific extension.
pub struct VoicemailApp {
    extension: String,
    greeting_path: String,
    state: VoicemailState,
    recording_path: Option<String>,
    email_notified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum VoicemailState {
    Greeting,
    Recording,
    Done,
}

impl VoicemailApp {
    pub fn new(extension: impl Into<String>) -> Self {
        Self {
            extension: extension.into(),
            greeting_path: DEFAULT_VOICEMAIL_GREETING.to_string(),
            state: VoicemailState::Greeting,
            recording_path: None,
            email_notified: false,
        }
    }

    pub fn with_greeting_path(mut self, path: impl Into<String>) -> Self {
        self.greeting_path = path.into();
        self
    }
}

/// Build the email delivered to a mailbox owner when a voicemail is recorded.
fn build_voicemail_mail(
    extension: &str,
    email: &str,
    display_name: Option<&str>,
    call_info: &CallInfo,
    info: &RecordingInfo,
    audio: Vec<u8>,
) -> OutboundMail {
    let filename = std::path::Path::new(&info.path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("voicemail.wav")
        .to_string();
    let subject = format!("New voicemail for extension {extension}");
    let body = format!(
        "You have a new voicemail message.\n\nExtension: {extension}\nFrom: {}\nReceived: {}\nDuration: {}s\nSession: {}\n",
        call_info.caller,
        call_info.started_at.to_rfc3339(),
        info.duration.as_secs(),
        call_info.session_id,
    );
    OutboundMail {
        to: vec![email.to_string()],
        subject,
        body,
        from_name: display_name.map(str::to_string),
        footer: None,
        attachments: vec![MailAttachment {
            filename,
            content_type: "audio/wav".to_string(),
            data: audio,
        }],
    }
}

/// Deliver the recorded voicemail to the extension owner's email when
/// `[mail]` is enabled. Failures are logged and never fail the call.
async fn deliver_voicemail_email(
    ctx: &ApplicationContext,
    extension: &str,
    info: &RecordingInfo,
) {
    let Some(transport) =
        crate::mail::delivery_transport_from_config(ctx.config.mail.as_ref())
    else {
        return;
    };
    let model = match crate::models::extension::Entity::find()
        .filter(crate::models::extension::Column::Extension.eq(extension))
        .one(&ctx.db)
        .await
    {
        Ok(Some(model)) => model,
        Ok(None) => {
            warn!(extension, "voicemail email skipped: extension not found");
            return;
        }
        Err(error) => {
            warn!(extension, error = %error, "voicemail email skipped: extension lookup failed");
            return;
        }
    };
    let Some(email) = model
        .email
        .as_deref()
        .map(str::trim)
        .filter(|email| !email.is_empty())
    else {
        return;
    };
    let audio = match tokio::fs::read(&info.path).await {
        Ok(bytes) if !bytes.is_empty() => bytes,
        Ok(_) => {
            warn!(extension, path = %info.path, "voicemail email skipped: recording file is empty");
            return;
        }
        Err(error) => {
            warn!(extension, path = %info.path, error = %error, "voicemail email skipped: recording file unreadable");
            return;
        }
    };
    let mail = build_voicemail_mail(
        extension,
        email,
        model.display_name.as_deref(),
        &ctx.call_info,
        info,
        audio,
    );
    let recipient = email.to_string();
    match transport.send(&mail).await {
        Ok(()) => info!(extension, recipient = %recipient, path = %info.path, "voicemail email delivered"),
        Err(error) => warn!(extension, recipient = %recipient, error = %error, "voicemail email delivery failed"),
    }
}

/// Built-in greeting played when neither the dialplan nor the PBX config
/// provides one.
pub const DEFAULT_VOICEMAIL_GREETING: &str = "sounds/voicemail/greeting.wav";

/// Resolve the voicemail greeting.
///
/// Priority: dialplan app param `greeting_path` > PBX-wide
/// `[proxy] voicemail_greeting` > built-in default. Empty/blank values fall
/// through to the next layer.
pub fn resolve_greeting_path(param: Option<&str>, global: Option<&str>) -> String {
    param
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| global.map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or(DEFAULT_VOICEMAIL_GREETING)
        .to_string()
}

#[async_trait]
impl CallApp for VoicemailApp {
    fn app_type(&self) -> CallAppType {
        CallAppType::Voicemail
    }

    fn name(&self) -> &str {
        "voicemail"
    }

    async fn on_enter(
        &mut self,
        ctrl: &mut CallController,
        _ctx: &ApplicationContext,
    ) -> anyhow::Result<AppAction> {
        info!(extension = %self.extension, "Voicemail app entered");
        ctrl.answer().await?;
        ctrl.record_trace(
            crate::call_errors::TraceEvent::new(
                crate::call_errors::TraceKind::Voicemail,
                format!(
                    "Voicemail: playing greeting for mailbox '{}'",
                    self.extension
                ),
            )
            .severity(crate::call_errors::ErrSeverity::Info),
        );
        ctrl.play_audio(&self.greeting_path, false).await?;
        Ok(AppAction::Continue)
    }

    async fn on_audio_complete(
        &mut self,
        _track_id: String,
        ctrl: &mut CallController,
        ctx: &ApplicationContext,
    ) -> anyhow::Result<AppAction> {
        if self.state == VoicemailState::Greeting {
            self.state = VoicemailState::Recording;
            info!(
                extension = %self.extension,
                session_id = %ctx.call_info.session_id,
                "Starting voicemail recording"
            );
            // Empty path lets SipSession place the recording in the configured
            // `{recording_output_dir}/{session_id}_{seq:02}_{label}.wav` instead
            // of `/tmp/`.
            ctrl.start_recording_mono("", Some(Duration::from_secs(300)), true)
                .await?;
        }
        Ok(AppAction::Continue)
    }

    async fn on_dtmf(
        &mut self,
        digit: String,
        ctrl: &mut CallController,
        ctx: &ApplicationContext,
    ) -> anyhow::Result<AppAction> {
        if digit == "#" && self.state == VoicemailState::Recording {
            info!("DTMF # received, stopping voicemail recording");
            // `stop_recording` consumes the RecordingComplete event, so invoke
            // on_record_complete directly to finalize (state → Done → hangup).
            if let Ok(info) = ctrl.stop_recording().await {
                return self.on_record_complete(info, ctrl, ctx).await;
            }
            self.state = VoicemailState::Done;
            return Ok(AppAction::Hangup {
                reason: Some(CallRecordHangupReason::BySystem),
                code: None,
            });
        }
        Ok(AppAction::Continue)
    }

    async fn on_record_complete(
        &mut self,
        info: RecordingInfo,
        ctrl: &mut CallController,
        ctx: &ApplicationContext,
    ) -> anyhow::Result<AppAction> {
        self.recording_path = Some(info.path.clone());
        if !self.email_notified {
            self.email_notified = true;
            deliver_voicemail_email(ctx, &self.extension, &info).await;
        }
        info!(
            path = %info.path,
            duration = ?info.duration,
            size = info.size_bytes,
            "Voicemail recording completed"
        );
        ctrl.record_trace(
            crate::call_errors::TraceEvent::new(
                crate::call_errors::TraceKind::Voicemail,
                format!(
                    "Voicemail: message recorded ({}s) for mailbox '{}'",
                    info.duration.as_secs(),
                    self.extension
                ),
            )
            .severity(crate::call_errors::ErrSeverity::Info),
        );
        if self.state != VoicemailState::Done {
            self.state = VoicemailState::Done;
            return Ok(AppAction::Hangup {
                reason: Some(CallRecordHangupReason::BySystem),
                code: None,
            });
        }
        Ok(AppAction::Continue)
    }

    async fn on_timeout(
        &mut self,
        _timeout_id: String,
        ctrl: &mut CallController,
        _ctx: &ApplicationContext,
    ) -> anyhow::Result<AppAction> {
        if self.state == VoicemailState::Recording {
            warn!("Voicemail recording timed out, stopping");
            ctrl.stop_recording().await.ok();
            self.state = VoicemailState::Done;
            return Ok(AppAction::Hangup {
                reason: Some(CallRecordHangupReason::BySystem),
                code: None,
            });
        }
        Ok(AppAction::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::{build_voicemail_mail, resolve_greeting_path};
    use crate::call::app::{CallInfo, RecordingInfo};
    use chrono::Utc;
    use std::time::Duration;

    #[test]
    fn voicemail_mail_attaches_recording_and_identifies_caller() {
        let call_info = CallInfo {
            session_id: "session-123".into(),
            caller: "sip:alice@example.com".into(),
            callee: "sip:1001@example.com".into(),
            direction: "Inbound".into(),
            started_at: Utc::now(),
            sip_headers: Default::default(),
            route_name: None,
        };
        let info = RecordingInfo {
            path: "/var/recordings/1001_01_voicemail.wav".into(),
            duration: Duration::from_secs(12),
            size_bytes: 4,
        };
        let mail = build_voicemail_mail(
            "1001",
            "owner@example.com",
            Some("Front Desk"),
            &call_info,
            &info,
            vec![1, 2, 3, 4],
        );
        assert_eq!(mail.to, vec!["owner@example.com".to_string()]);
        assert_eq!(mail.from_name.as_deref(), Some("Front Desk"));
        assert!(mail.subject.contains("1001"));
        assert!(mail.body.contains("sip:alice@example.com"));
        assert!(mail.body.contains("session-123"));
        assert_eq!(mail.attachments.len(), 1);
        assert_eq!(mail.attachments[0].filename, "1001_01_voicemail.wav");
        assert_eq!(mail.attachments[0].content_type, "audio/wav");
        assert_eq!(mail.attachments[0].data, vec![1, 2, 3, 4]);
    }

    #[test]
    fn greeting_param_wins_over_global() {
        assert_eq!(
            resolve_greeting_path(Some("sounds/dialplan.wav"), Some("sounds/global.wav")),
            "sounds/dialplan.wav"
        );
    }

    #[test]
    fn greeting_global_used_when_no_param() {
        assert_eq!(
            resolve_greeting_path(None, Some("sounds/global.wav")),
            "sounds/global.wav"
        );
    }

    #[test]
    fn greeting_falls_back_to_builtin_without_config() {
        assert_eq!(
            resolve_greeting_path(None, None),
            "sounds/voicemail/greeting.wav"
        );
    }

    #[test]
    fn greeting_blank_values_fall_through() {
        // Blank dialplan param -> global; blank global -> built-in.
        assert_eq!(
            resolve_greeting_path(Some("  "), Some("sounds/global.wav")),
            "sounds/global.wav"
        );
        assert_eq!(
            resolve_greeting_path(None, Some("")),
            "sounds/voicemail/greeting.wav"
        );
    }
}
