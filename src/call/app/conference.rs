use crate::call::app::{AppAction, ApplicationContext, CallApp, CallAppType, CallController};
use async_trait::async_trait;

/// A minimal conference call app.
///
/// This app answers the call and keeps the session alive. The actual
/// conference mixing is set up by [`SipSession`] after the app starts
/// (see `DialplanFlow::Application` handler for `"conference"`).
pub struct ConferenceApp {
    conference_id: String,
}

impl ConferenceApp {
    pub fn new(conference_id: String, _caller_id: String) -> Self {
        Self { conference_id }
    }

    pub fn conference_id(&self) -> &str {
        &self.conference_id
    }
}

#[async_trait]
impl CallApp for ConferenceApp {
    fn app_type(&self) -> CallAppType {
        CallAppType::Conference
    }

    fn name(&self) -> &str {
        "conference"
    }

    async fn on_enter(
        &mut self,
        ctrl: &mut CallController,
        _ctx: &ApplicationContext,
    ) -> anyhow::Result<AppAction> {
        ctrl.answer().await?;
        Ok(AppAction::Continue)
    }

    async fn on_dtmf(
        &mut self,
        digit: String,
        _ctrl: &mut CallController,
        _ctx: &ApplicationContext,
    ) -> anyhow::Result<AppAction> {
        // # exits the conference, other digits are ignored.
        if digit == "#" {
            return Ok(AppAction::Hangup {
                reason: None,
                code: None,
            });
        }
        Ok(AppAction::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call::app::testing::MockCallStack;
    use crate::call::domain::CallCommand;

    #[tokio::test]
    async fn conference_app_answers_and_exits_on_hash_dtmf() {
        let app = ConferenceApp::new("room-42".to_string(), "1001".to_string());
        assert_eq!(app.conference_id(), "room-42");
        let mut stack =
            MockCallStack::run(Box::new(app), "sip:1001@example.com", "sip:room-42@example.com");
        stack
            .assert_cmd(2000, "Accept", |cmd| {
                matches!(cmd, CallCommand::Answer { .. })
            })
            .await;
        stack.dtmf("1");
        assert!(
            stack.next_cmd(150).await.is_none(),
            "non-# digits must keep the caller in the conference"
        );
        stack.dtmf("#");
        stack
            .assert_cmd(2000, "Hangup", |cmd| {
                matches!(cmd, CallCommand::Hangup { .. })
            })
            .await;
        stack.cancel();
        let _ = stack.join().await;
    }
}
