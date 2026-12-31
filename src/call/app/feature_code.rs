use crate::call::app::{AppAction, ApplicationContext, CallApp, CallAppType, CallController};
use crate::call::runtime::ConferenceId;
use crate::callrecord::CallRecordHangupReason;
use crate::proxy::cluster_event::EventSource;
use crate::proxy::presence::{PresenceState, PresenceStatus};
use async_trait::async_trait;
use std::time::Duration;
use tracing::info;

/// Feature code to put the caller's extension into do-not-disturb mode.
pub const FEATURE_CODE_DND_ON: &str = "*76";
/// Feature code to clear do-not-disturb mode for the caller's extension.
pub const FEATURE_CODE_DND_OFF: &str = "*77";
/// Prefix for call park (`*80<slot>`).
pub const FEATURE_CODE_PARK_PREFIX: &str = "*80";
/// Prefix for call pickup (`*81<slot>`).
pub const FEATURE_CODE_PICKUP_PREFIX: &str = "*81";

/// How long a parked call waits in its slot before it is released.
pub const FEATURE_CODE_PARK_TIMEOUT_SECS: u64 = 300;
/// Timer id used by the parked call to release itself when nobody picks it up.
pub const FEATURE_CODE_PARK_TIMEOUT_ID: &str = "feature_code_park_timeout";

/// Action names accepted by [`FeatureCodeApp`].
pub const FEATURE_CODE_ACTION_DND_ON: &str = "dnd_on";
pub const FEATURE_CODE_ACTION_DND_OFF: &str = "dnd_off";
pub const FEATURE_CODE_ACTION_PARK: &str = "park";
pub const FEATURE_CODE_ACTION_PICKUP: &str = "pickup";

/// Parsed vertical service feature code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedFeatureCode {
    /// App action (`dnd_on`, `dnd_off`, `park`, `pickup`).
    pub action: &'static str,
    /// Park slot (`1..=9`) for `park` / `pickup` codes.
    pub slot: Option<u8>,
}

/// Parse a dialed feature code (user part) into its action and optional slot.
///
/// Supported codes:
/// - `*76` / `*77`: DND on / off
/// - `*80<slot>`: park the call into slot `1..=9`
/// - `*81<slot>`: pick up the parked call in slot `1..=9`
pub fn parse_feature_code(code: &str) -> Option<ParsedFeatureCode> {
    let code = code.trim();
    match code {
        FEATURE_CODE_DND_ON => Some(ParsedFeatureCode {
            action: FEATURE_CODE_ACTION_DND_ON,
            slot: None,
        }),
        FEATURE_CODE_DND_OFF => Some(ParsedFeatureCode {
            action: FEATURE_CODE_ACTION_DND_OFF,
            slot: None,
        }),
        _ => {
            let (action, rest) = if let Some(rest) = code.strip_prefix(FEATURE_CODE_PARK_PREFIX) {
                (FEATURE_CODE_ACTION_PARK, rest)
            } else if let Some(rest) = code.strip_prefix(FEATURE_CODE_PICKUP_PREFIX) {
                (FEATURE_CODE_ACTION_PICKUP, rest)
            } else {
                return None;
            };
            let mut bytes = rest.bytes();
            let digit = bytes.next()?;
            if bytes.next().is_some() || !digit.is_ascii_digit() {
                return None;
            }
            let slot = digit - b'0';
            if !(1..=9).contains(&slot) {
                return None;
            }
            Some(ParsedFeatureCode {
                action,
                slot: Some(slot),
            })
        }
    }
}

/// Map a dialed feature code (user part) to the app action.
pub fn feature_code_action(code: &str) -> Option<&'static str> {
    parse_feature_code(code).map(|parsed| parsed.action)
}

/// Conference room id backing a park slot.
pub fn park_room_id(slot: u8) -> String {
    format!("park-{slot}")
}

/// Extract the extension from a caller identity (`"1001"`, `"sip:1001@realm"`).
pub fn caller_extension(caller: &str) -> Option<String> {
    let trimmed = caller.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(uri) = rsipstack::sip::Uri::try_from(trimmed)
        && let Some(user) = uri.user()
    {
        let user = user.trim();
        if !user.is_empty() {
            return Some(user.to_string());
        }
    }
    let fallback = trimmed
        .strip_prefix("sip:")
        .unwrap_or(trimmed)
        .split('@')
        .next()
        .unwrap_or_default()
        .trim();
    (!fallback.is_empty()).then(|| fallback.to_string())
}

/// Executes vertical service feature codes dialed by an extension.
pub struct FeatureCodeApp {
    action: String,
    extension: Option<String>,
    slot: Option<u8>,
}

impl FeatureCodeApp {
    pub fn new(action: impl Into<String>) -> Self {
        Self {
            action: action.into(),
            extension: None,
            slot: None,
        }
    }

    pub fn with_extension(mut self, extension: Option<String>) -> Self {
        self.extension = extension;
        self
    }

    pub fn with_slot(mut self, slot: Option<u8>) -> Self {
        self.slot = slot;
        self
    }

    pub fn is_supported_action(action: &str) -> bool {
        matches!(
            action,
            FEATURE_CODE_ACTION_DND_ON
                | FEATURE_CODE_ACTION_DND_OFF
                | FEATURE_CODE_ACTION_PARK
                | FEATURE_CODE_ACTION_PICKUP
        )
    }

    pub fn requires_slot(action: &str) -> bool {
        matches!(action, FEATURE_CODE_ACTION_PARK | FEATURE_CODE_ACTION_PICKUP)
    }
}

#[async_trait]
impl CallApp for FeatureCodeApp {
    fn app_type(&self) -> CallAppType {
        CallAppType::Custom
    }

    fn name(&self) -> &str {
        "feature_code"
    }

    async fn on_enter(
        &mut self,
        ctrl: &mut CallController,
        ctx: &ApplicationContext,
    ) -> anyhow::Result<AppAction> {
        ctrl.answer().await?;
        match self.action.as_str() {
            FEATURE_CODE_ACTION_DND_ON | FEATURE_CODE_ACTION_DND_OFF => {
                let extension = self
                    .extension
                    .clone()
                    .or_else(|| caller_extension(&ctx.call_info.caller))
                    .ok_or_else(|| anyhow::anyhow!("feature code call has no caller extension"))?;
                let manager = ctx
                    .presence_manager
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("presence manager is not available"))?;
                let status = if self.action == FEATURE_CODE_ACTION_DND_ON {
                    PresenceStatus::Dnd
                } else {
                    PresenceStatus::Idle
                };
                manager
                    .update_state(
                        &extension,
                        PresenceState {
                            status,
                            ..Default::default()
                        },
                        &EventSource::Local,
                    )
                    .await;
                info!(
                    extension = %extension,
                    action = %self.action,
                    "feature code applied"
                );
                Ok(AppAction::Hangup {
                    reason: Some(CallRecordHangupReason::BySystem),
                    code: None,
                })
            }
            FEATURE_CODE_ACTION_PARK => {
                let slot = self
                    .slot
                    .ok_or_else(|| anyhow::anyhow!("park feature code requires a slot"))?;
                let room_id = park_room_id(slot);
                ctrl.join_conference(room_id.clone()).await?;
                ctrl.set_timeout(
                    FEATURE_CODE_PARK_TIMEOUT_ID,
                    Duration::from_secs(FEATURE_CODE_PARK_TIMEOUT_SECS),
                );
                info!(slot, room_id = %room_id, "call parked in conference slot");
                Ok(AppAction::Continue)
            }
            FEATURE_CODE_ACTION_PICKUP => {
                let slot = self
                    .slot
                    .ok_or_else(|| anyhow::anyhow!("pickup feature code requires a slot"))?;
                let room_id = park_room_id(slot);
                let Some(manager) = ctx.conference_manager.as_ref() else {
                    info!(slot, room_id = %room_id, "pickup unavailable: no conference manager");
                    return Ok(AppAction::Hangup {
                        reason: Some(CallRecordHangupReason::BySystem),
                        code: None,
                    });
                };
                let has_parked_call = manager
                    .get_conference(&ConferenceId::from(room_id.as_str()))
                    .await
                    .is_some_and(|room| !room.is_empty());
                if !has_parked_call {
                    info!(slot, room_id = %room_id, "pickup found no parked call in slot");
                    return Ok(AppAction::Hangup {
                        reason: Some(CallRecordHangupReason::BySystem),
                        code: None,
                    });
                }
                ctrl.join_conference(room_id.clone()).await?;
                info!(slot, room_id = %room_id, "call picked up from park slot");
                Ok(AppAction::Continue)
            }
            other => Err(anyhow::anyhow!("unsupported feature code action: {other}")),
        }
    }

    async fn on_timeout(
        &mut self,
        timeout_id: String,
        ctrl: &mut CallController,
        ctx: &ApplicationContext,
    ) -> anyhow::Result<AppAction> {
        if timeout_id != FEATURE_CODE_PARK_TIMEOUT_ID
            || self.action != FEATURE_CODE_ACTION_PARK
        {
            return Ok(AppAction::Continue);
        }
        let slot = self.slot.unwrap_or_default();
        let room_id = park_room_id(slot);
        // The parked call is still waiting when the room has at most the
        // original parked leg in it. Once a pickup joins, the room has two
        // participants and the call must stay up for the conversation.
        let still_waiting = match ctx.conference_manager.as_ref() {
            Some(manager) => manager
                .get_conference(&ConferenceId::from(room_id.as_str()))
                .await
                .map_or(true, |room| room.participant_count() <= 1),
            None => true,
        };
        if still_waiting {
            info!(slot, room_id = %room_id, "park timeout elapsed; releasing parked call");
            return Ok(AppAction::Hangup {
                reason: Some(CallRecordHangupReason::BySystem),
                code: None,
            });
        }
        info!(slot, room_id = %room_id, "park timeout elapsed while picked up; re-arming");
        ctrl.set_timeout(
            FEATURE_CODE_PARK_TIMEOUT_ID,
            Duration::from_secs(FEATURE_CODE_PARK_TIMEOUT_SECS),
        );
        Ok(AppAction::Continue)
    }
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
    use crate::call::app::testing::MockCallStack;
    use crate::call::domain::{CallCommand, LegId};
    use crate::call::runtime::ConferenceManager;
    use crate::proxy::presence::PresenceManager;
    use std::sync::Arc;

    #[test]
    fn maps_feature_codes_and_extracts_caller_extension() {
        assert_eq!(feature_code_action("*76"), Some("dnd_on"));
        assert_eq!(feature_code_action("*77"), Some("dnd_off"));
        assert_eq!(feature_code_action("*99"), None);
        assert_eq!(
            caller_extension("sip:1001@example.com").as_deref(),
            Some("1001")
        );
        assert_eq!(caller_extension("1001").as_deref(), Some("1001"));
        assert_eq!(caller_extension("  "), None);
    }

    #[test]
    fn parses_park_and_pickup_feature_codes() {
        assert_eq!(
            parse_feature_code("*801"),
            Some(ParsedFeatureCode {
                action: "park",
                slot: Some(1)
            })
        );
        assert_eq!(
            parse_feature_code("*819"),
            Some(ParsedFeatureCode {
                action: "pickup",
                slot: Some(9)
            })
        );
        assert_eq!(feature_code_action("*802"), Some("park"));
        assert_eq!(feature_code_action("*813"), Some("pickup"));
        assert_eq!(park_room_id(3), "park-3");
        assert_eq!(parse_feature_code("*800"), None);
        assert_eq!(parse_feature_code("*810"), None);
        assert_eq!(parse_feature_code("*81"), None);
        assert_eq!(parse_feature_code("*8010"), None);
        assert_eq!(parse_feature_code("*81a"), None);
        assert!(FeatureCodeApp::requires_slot("park"));
        assert!(FeatureCodeApp::requires_slot("pickup"));
        assert!(!FeatureCodeApp::requires_slot("dnd_on"));
    }

    #[tokio::test]
    async fn dnd_on_and_off_feature_codes_update_presence() {
        for (action, expected) in [
            ("dnd_on", PresenceStatus::Dnd),
            ("dnd_off", PresenceStatus::Idle),
        ] {
            let manager = Arc::new(PresenceManager::new(None));
            let mut ctx =
                crate::call::app::testing::test_context_for("sip:1001@example.com", "*76");
            ctx.presence_manager = Some(manager.clone());
            let mut stack = MockCallStack::run_with_context(
                Box::new(FeatureCodeApp::new(action).with_extension(Some("1001".to_string()))),
                ctx,
            );
            stack
                .assert_cmd(2000, "Accept", |cmd| {
                    matches!(cmd, CallCommand::Answer { .. })
                })
                .await;
            stack
                .assert_cmd(2000, "Hangup", |cmd| {
                    matches!(cmd, CallCommand::Hangup { .. })
                })
                .await;
            assert_eq!(manager.get_state("1001").status, expected);
            stack.cancel();
        }
    }

    #[tokio::test]
    async fn park_feature_code_joins_slot_room_and_releases_on_timeout() {
        let manager =
            Arc::new(ConferenceManager::new().with_empty_room_grace_secs(0));
        let mut ctx =
            crate::call::app::testing::test_context_for("sip:1001@example.com", "*801");
        ctx.conference_manager = Some(manager);
        let mut stack = MockCallStack::run_with_context(
            Box::new(FeatureCodeApp::new("park").with_slot(Some(1))),
            ctx,
        );
        stack
            .assert_cmd(2000, "Accept", |cmd| {
                matches!(cmd, CallCommand::Answer { .. })
            })
            .await;
        stack
            .assert_cmd(2000, "JoinConference", |cmd| {
                matches!(cmd, CallCommand::JoinConference { conf_id } if conf_id == "park-1")
            })
            .await;
        stack.timeout(FEATURE_CODE_PARK_TIMEOUT_ID);
        stack
            .assert_cmd(2000, "TimeoutHangup", |cmd| {
                matches!(cmd, CallCommand::Hangup { .. })
            })
            .await;
        stack.cancel();
        let _ = stack.join().await;
    }

    #[tokio::test]
    async fn pickup_feature_code_joins_occupied_slot_and_hangs_up_when_empty() {
        let manager =
            Arc::new(ConferenceManager::new().with_empty_room_grace_secs(0));
        let room = ConferenceId::from(park_room_id(4));
        manager
            .create_conference(room.clone(), None)
            .await
            .must();
        manager
            .add_participant(&room, LegId::new("leg-parked"))
            .await
            .must();

        let mut ctx =
            crate::call::app::testing::test_context_for("sip:1002@example.com", "*814");
        ctx.conference_manager = Some(manager.clone());
        let mut stack = MockCallStack::run_with_context(
            Box::new(FeatureCodeApp::new("pickup").with_slot(Some(4))),
            ctx,
        );
        stack
            .assert_cmd(2000, "Accept", |cmd| {
                matches!(cmd, CallCommand::Answer { .. })
            })
            .await;
        stack
            .assert_cmd(2000, "JoinConference", |cmd| {
                matches!(cmd, CallCommand::JoinConference { conf_id } if conf_id == "park-4")
            })
            .await;
        stack.cancel();
        let _ = stack.join().await;
        manager.destroy_conference(&room).await.must();

        let empty_manager =
            Arc::new(ConferenceManager::new().with_empty_room_grace_secs(0));
        let mut ctx =
            crate::call::app::testing::test_context_for("sip:1002@example.com", "*815");
        ctx.conference_manager = Some(empty_manager);
        let mut stack = MockCallStack::run_with_context(
            Box::new(FeatureCodeApp::new("pickup").with_slot(Some(5))),
            ctx,
        );
        stack
            .assert_cmd(2000, "Accept", |cmd| {
                matches!(cmd, CallCommand::Answer { .. })
            })
            .await;
        stack
            .assert_cmd(2000, "EmptySlotHangup", |cmd| {
                matches!(cmd, CallCommand::Hangup { .. })
            })
            .await;
        stack.cancel();
        let _ = stack.join().await;
    }

    #[tokio::test]
    async fn park_timeout_rearms_while_slot_is_occupied_by_pickup() {
        let manager =
            Arc::new(ConferenceManager::new().with_empty_room_grace_secs(0));
        let room = ConferenceId::from(park_room_id(7));
        manager
            .create_conference(room.clone(), None)
            .await
            .must();
        manager
            .add_participant(&room, LegId::new("leg-parked"))
            .await
            .must();
        manager
            .add_participant(&room, LegId::new("leg-picker"))
            .await
            .must();

        let mut ctx =
            crate::call::app::testing::test_context_for("sip:1001@example.com", "*807");
        ctx.conference_manager = Some(manager.clone());
        let mut stack = MockCallStack::run_with_context(
            Box::new(FeatureCodeApp::new("park").with_slot(Some(7))),
            ctx,
        );
        stack
            .assert_cmd(2000, "Accept", |cmd| {
                matches!(cmd, CallCommand::Answer { .. })
            })
            .await;
        stack
            .assert_cmd(2000, "JoinConference", |cmd| {
                matches!(cmd, CallCommand::JoinConference { conf_id } if conf_id == "park-7")
            })
            .await;
        stack.timeout(FEATURE_CODE_PARK_TIMEOUT_ID);
        assert!(
            stack.next_cmd(300).await.is_none(),
            "park timeout must not hang up a picked-up call"
        );
        stack.cancel();
        let _ = stack.join().await;
        manager.destroy_conference(&room).await.must();
    }
}
