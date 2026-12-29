//! Cross-node call takeover execution — failover Stage B/C.
//!
//! Stage A (`dialog_snapshot.rs`) replicates active-call snapshots into the
//! shared store and exposes [`evaluate_takeover`] / [`TakeoverTracker`].
//! This module executes on top of it:
//!
//! - [`DialogTakeoverWatcher`] runs a periodic pass on every cluster node.
//!   It lists snapshots owned by other nodes and evaluates them:
//!   - live owner / fresh snapshot → left alone;
//!   - dead owner (expired snapshot + node not in the session registry's live
//!     set) or graceful drain handover (`handover_requested`) → eligible;
//!   - eligible calls are handed to the [`DialogTakeoverExecutor`] while the
//!     [`TakeoverTracker`] state machine tracks the attempt and its metrics;
//!   - calls that are not eligible (media not relayed / no recoverable
//!     dialog) or whose takeover fails or times out get a `node_lost` CDR
//!     ([`node_lost_call_record`]) and their shared snapshot is deleted.
//! - [`ReinviteTakeoverExecutor`] is the production executor: it restores the
//!   A/B dialogs into the local rsipstack `DialogLayer` (rewriting the local
//!   Contact / Route so peers retarget to this node), allocates fresh media
//!   legs, sends a media re-anchoring re-INVITE on each leg, bridges the
//!   media, registers the restored call in the active-call and session
//!   registries and spawns a supervisor task that handles peer BYE /
//!   re-INVITE and console hangup until the call ends.
//! - Stage B drain: when the local node enters draining, the watcher
//!   publishes its local calls with `handover_requested = true` so peers
//!   take them over immediately.
//!
//! Boundaries (documented in `docs/cluster-multi-node_zh.md`): only 2-leg
//! anchored calls with captured recoverable dialog state are taken over;
//! direct-media (`media_proxy = "none"`) calls, conference / 3+ leg calls and
//! peers that reject the re-INVITE are finalized as `node_lost`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::call::runtime::dialog_snapshot::{
    build_call_snapshot, evaluate_takeover, now_unix_ms, release_local_snapshots_for_takeover,
    CallDialogSnapshot, DialogLegSnapshot, DialogSnapshotMetrics, DialogSnapshotStore,
    RecoverableDialogState, TakeoverBlocker, TakeoverEligibility, TakeoverPhase, TakeoverTracker,
};
use crate::call::runtime::session_registry::{SessionGuard, SessionInfo, SessionRegistryRef};
use crate::callrecord::{
    CallDetails, CallRecord, CallRecordHangupMessage, CallRecordHangupReason, send_call_record,
};
use crate::proxy::active_call_registry::{
    ActiveProxyCallEntry, ActiveProxyCallStatus, ActiveProxyCallRegistry,
};
use crate::proxy::proxy_call::sip_session::{SessionSnapshot, SipSession, SipSessionHandle};
use rsipstack::dialog::DialogId;
use rsipstack::dialog::dialog::{Dialog, DialogState, DialogStateReceiver};
use rsipstack::dialog::dialog_layer::DialogLayer;
use rsipstack::dialog::invite_dialog::InviteDialog;

/// CDR hangup reason written when a call cannot be taken over.
pub const NODE_LOST_HANGUP_REASON: &str = "node_lost";
/// SIP status code recorded on a `node_lost` CDR (service unavailable).
pub const NODE_LOST_STATUS_CODE: u16 = 503;
/// How long a finalized call id is remembered so a snapshot delete failure
/// cannot produce a duplicate `node_lost` CDR. Default 5 minutes.
pub const DEFAULT_FINALIZED_RETENTION_MS: u64 = 300_000;
/// Default interval between takeover watcher passes.
pub const DEFAULT_TAKEOVER_INTERVAL_SECS: u64 = 10;
/// Default bound for one takeover attempt (re-INVITE exchange included).
pub const DEFAULT_TAKEOVER_TIMEOUT_SECS: u64 = 30;
/// Bound for one leg's re-INVITE exchange inside the executor.
const REINVITE_TIMEOUT: Duration = Duration::from_secs(10);

fn ms_to_datetime(ms: u64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp_millis(ms as i64).unwrap_or_else(chrono::Utc::now)
}

/// Outcome reported by a [`DialogTakeoverExecutor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakeoverExecution {
    /// The call now lives on this node (`legs` restored dialogs).
    TakenOver { legs: usize },
    /// The takeover could not be executed; the call is finalized `node_lost`.
    Rejected(String),
}

/// Executes the actual call takeover for an eligible snapshot.
#[async_trait]
pub trait DialogTakeoverExecutor: Send + Sync + 'static {
    async fn execute(&self, snapshot: &CallDialogSnapshot) -> Result<TakeoverExecution, String>;
}

/// Receives `node_lost` finalizations (production: writes the CDR).
pub trait NodeLostSink: Send + Sync + 'static {
    fn on_node_lost(&self, snapshot: &CallDialogSnapshot, reason: &str, end_ms: u64);
}

/// Summary counters of one takeover pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverPassReport {
    pub inspected: usize,
    pub eligible: usize,
    pub attempted: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub timed_out: usize,
    pub node_lost: usize,
    pub snapshots_removed: usize,
}

fn blocker_reason(blocker: TakeoverBlocker) -> &'static str {
    match blocker {
        TakeoverBlocker::NodeAlive => "owner node still alive",
        TakeoverBlocker::SnapshotFresh => "snapshot still fresh",
        TakeoverBlocker::MediaNotRelayed => "media not relayed through the PBX",
        TakeoverBlocker::NoRecoverableDialogs => "no recoverable dialog legs",
    }
}

/// Build the `node_lost` CDR for a call whose owner node died / drained and
/// whose takeover failed or is not possible.
pub fn node_lost_call_record(
    snapshot: &CallDialogSnapshot,
    reason: &str,
    end_ms: u64,
) -> CallRecord {
    let end_ms = end_ms.max(snapshot.started_at_ms);
    let mut metadata = HashMap::new();
    metadata.insert(
        "takeover_result".to_string(),
        serde_json::Value::String(NODE_LOST_HANGUP_REASON.to_string()),
    );
    metadata.insert(
        "takeover_owner_node".to_string(),
        serde_json::Value::String(snapshot.node_id.clone()),
    );
    metadata.insert(
        "takeover_reason".to_string(),
        serde_json::Value::String(reason.to_string()),
    );
    metadata.insert(
        "takeover_media_path".to_string(),
        serde_json::Value::String(snapshot.media_path.clone()),
    );
    metadata.insert(
        "takeover_legs".to_string(),
        serde_json::Value::from(snapshot.dialogs.len() as u64),
    );
    CallRecord {
        call_id: snapshot.call_id.clone(),
        start_time: ms_to_datetime(snapshot.started_at_ms),
        answer_time: snapshot.answered_at_ms.map(ms_to_datetime),
        end_time: ms_to_datetime(end_ms),
        caller: snapshot.caller.clone(),
        callee: snapshot.callee.clone(),
        status_code: NODE_LOST_STATUS_CODE,
        hangup_reason: Some(CallRecordHangupReason::Other(
            NODE_LOST_HANGUP_REASON.to_string(),
        )),
        hangup_messages: vec![CallRecordHangupMessage {
            code: NODE_LOST_STATUS_CODE,
            reason: Some(reason.to_string()),
            target: None,
        }],
        details: CallDetails {
            direction: snapshot.direction.clone(),
            status: "failed".to_string(),
            from_number: Some(snapshot.caller.clone()).filter(|s| !s.is_empty()),
            to_number: Some(snapshot.callee.clone()).filter(|s| !s.is_empty()),
            metadata: Some(metadata),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Production sink writing the `node_lost` CDR into the call-record channel.
pub struct ServerNodeLostSink {
    server: Weak<crate::proxy::server::SipServerInner>,
}

impl ServerNodeLostSink {
    pub fn new(server: Weak<crate::proxy::server::SipServerInner>) -> Self {
        Self { server }
    }
}

impl NodeLostSink for ServerNodeLostSink {
    fn on_node_lost(&self, snapshot: &CallDialogSnapshot, reason: &str, end_ms: u64) {
        let Some(server) = self.server.upgrade() else {
            return;
        };
        let record = node_lost_call_record(snapshot, reason, end_ms);
        let Some(sender) = server.callrecord_sender() else {
            tracing::warn!(
                call_id = %snapshot.call_id,
                "node_lost CDR dropped: call record channel unavailable"
            );
            return;
        };
        send_call_record(&sender, server.callrecord_overflow.as_deref(), record);
    }
}

/// Per-node takeover pass controller: owns the attempt trackers of calls with
/// an in-flight attempt and the finalized call ids (duplicate-CDR guard).
pub struct TakeoverController {
    trackers: HashMap<String, TakeoverTracker>,
    finalized: HashMap<String, u64>,
    retention_ms: u64,
}

impl Default for TakeoverController {
    fn default() -> Self {
        Self::new()
    }
}

impl TakeoverController {
    pub fn new() -> Self {
        Self {
            trackers: HashMap::new(),
            finalized: HashMap::new(),
            retention_ms: DEFAULT_FINALIZED_RETENTION_MS,
        }
    }

    pub fn with_retention_ms(mut self, retention_ms: u64) -> Self {
        self.retention_ms = retention_ms;
        self
    }

    pub fn tracked_calls(&self) -> usize {
        self.trackers.len()
    }

    pub fn phase_of(&self, call_id: &str) -> Option<&TakeoverPhase> {
        self.trackers.get(call_id).map(TakeoverTracker::phase)
    }

    async fn delete_snapshot(
        &self,
        store: &dyn DialogSnapshotStore,
        snapshot: &CallDialogSnapshot,
        metrics: &DialogSnapshotMetrics,
        report: &mut TakeoverPassReport,
    ) {
        match store.delete_owned(&snapshot.call_id, &snapshot.node_id).await {
            Ok(true) => report.snapshots_removed += 1,
            Ok(false) => {}
            Err(error) => {
                metrics.record_maintenance_failure();
                tracing::warn!(
                    call_id = %snapshot.call_id,
                    %error,
                    "takeover watcher failed to delete handled snapshot"
                );
            }
        }
    }

    fn record_node_lost(
        &mut self,
        snapshot: &CallDialogSnapshot,
        reason: &str,
        now_ms: u64,
        sink: &dyn NodeLostSink,
        report: &mut TakeoverPassReport,
    ) {
        if self.finalized.contains_key(&snapshot.call_id) {
            return;
        }
        sink.on_node_lost(snapshot, reason, now_ms);
        self.finalized
            .insert(snapshot.call_id.clone(), now_ms);
        report.node_lost += 1;
    }

    /// One takeover pass over every snapshot in the shared store.
    #[allow(clippy::too_many_arguments)]
    pub async fn pass(
        &mut self,
        store: &dyn DialogSnapshotStore,
        self_node_id: &str,
        now_ms: u64,
        live_nodes: &HashSet<String>,
        timeout_ms: u64,
        executor: &dyn DialogTakeoverExecutor,
        sink: &dyn NodeLostSink,
        metrics: &DialogSnapshotMetrics,
    ) -> TakeoverPassReport {
        let mut report = TakeoverPassReport::default();
        let snapshots = match store.list_all().await {
            Ok(snapshots) => snapshots,
            Err(error) => {
                metrics.record_maintenance_failure();
                tracing::warn!(%error, "takeover watcher failed to list dialog snapshots");
                return report;
            }
        };
        report.inspected = snapshots.len();
        let mut seen: HashSet<String> = HashSet::new();
        for snapshot in snapshots {
            if snapshot.node_id == self_node_id {
                continue;
            }
            seen.insert(snapshot.call_id.clone());

            let eligibility = evaluate_takeover(&snapshot, now_ms, live_nodes);
            if let TakeoverEligibility::NotEligible(blocker) = eligibility {
                match blocker {
                    TakeoverBlocker::NodeAlive | TakeoverBlocker::SnapshotFresh => continue,
                    TakeoverBlocker::MediaNotRelayed | TakeoverBlocker::NoRecoverableDialogs => {
                        self.record_node_lost(
                            &snapshot,
                            blocker_reason(blocker),
                            now_ms,
                            sink,
                            &mut report,
                        );
                        self.delete_snapshot(store, &snapshot, metrics, &mut report)
                            .await;
                        continue;
                    }
                }
            }
            report.eligible += 1;

            match self.trackers.get(&snapshot.call_id).map(|t| t.phase().clone()) {
                Some(TakeoverPhase::Attempting { .. }) => {
                    if let Some(tracker) = self.trackers.get_mut(&snapshot.call_id) {
                        if tracker.poll_timeout(now_ms, metrics) {
                            report.timed_out += 1;
                        } else {
                            continue;
                        }
                    }
                    self.record_node_lost(&snapshot, "takeover timed out", now_ms, sink, &mut report);
                    self.delete_snapshot(store, &snapshot, metrics, &mut report)
                        .await;
                    continue;
                }
                Some(TakeoverPhase::Succeeded { .. }) => {
                    // Already taken over; a previous delete failed. Retry cleanup.
                    self.delete_snapshot(store, &snapshot, metrics, &mut report)
                        .await;
                    continue;
                }
                Some(TakeoverPhase::Failed { .. }) | Some(TakeoverPhase::TimedOut { .. }) => {
                    // Already finalized: retry cleanup without a duplicate CDR.
                    self.delete_snapshot(store, &snapshot, metrics, &mut report)
                        .await;
                    continue;
                }
                Some(TakeoverPhase::Pending) | None => {}
            }

            {
                let tracker = self.trackers.entry(snapshot.call_id.clone()).or_default();
                if !tracker.try_begin(eligibility, now_ms, timeout_ms, metrics) {
                    continue;
                }
            }
            report.attempted += 1;
            let outcome = tokio::time::timeout(
                Duration::from_millis(timeout_ms.max(1)),
                executor.execute(&snapshot),
            )
            .await;
            match outcome {
                Ok(Ok(TakeoverExecution::TakenOver { .. })) => {
                    if let Some(tracker) = self.trackers.get_mut(&snapshot.call_id)
                        && tracker.complete(now_ms, metrics)
                    {
                        report.succeeded += 1;
                    }
                    tracing::info!(
                        call_id = %snapshot.call_id,
                        owner = %snapshot.node_id,
                        "cross-node call takeover succeeded"
                    );
                    self.delete_snapshot(store, &snapshot, metrics, &mut report)
                        .await;
                }
                Ok(Ok(TakeoverExecution::Rejected(reason))) => {
                    if let Some(tracker) = self.trackers.get_mut(&snapshot.call_id)
                        && tracker.fail(reason.clone(), metrics)
                    {
                        report.failed += 1;
                    }
                    tracing::warn!(
                        call_id = %snapshot.call_id,
                        %reason,
                        "cross-node call takeover rejected"
                    );
                    self.record_node_lost(&snapshot, &reason, now_ms, sink, &mut report);
                    self.delete_snapshot(store, &snapshot, metrics, &mut report)
                        .await;
                }
                Ok(Err(error)) => {
                    if let Some(tracker) = self.trackers.get_mut(&snapshot.call_id)
                        && tracker.fail(error.clone(), metrics)
                    {
                        report.failed += 1;
                    }
                    tracing::warn!(
                        call_id = %snapshot.call_id,
                        %error,
                        "cross-node call takeover failed"
                    );
                    self.record_node_lost(&snapshot, &error, now_ms, sink, &mut report);
                    self.delete_snapshot(store, &snapshot, metrics, &mut report)
                        .await;
                }
                Err(_) => {
                    let deadline_ms = now_ms.saturating_add(timeout_ms);
                    let mut timed_out = false;
                    if let Some(tracker) = self.trackers.get_mut(&snapshot.call_id) {
                        timed_out = tracker.poll_timeout(deadline_ms, metrics);
                    }
                    if timed_out {
                        report.timed_out += 1;
                    }
                    tracing::warn!(
                        call_id = %snapshot.call_id,
                        "cross-node call takeover timed out"
                    );
                    self.record_node_lost(
                        &snapshot,
                        "takeover timed out",
                        deadline_ms,
                        sink,
                        &mut report,
                    );
                    self.delete_snapshot(store, &snapshot, metrics, &mut report)
                        .await;
                }
            }
        }

        self.trackers.retain(|call_id, _| seen.contains(call_id));
        self.finalized.retain(|call_id, finalized_at| {
            seen.contains(call_id)
                || now_ms.saturating_sub(*finalized_at) < self.retention_ms
        });
        report
    }
}

/// Background task running takeover passes and the Stage B drain handover.
pub struct DialogTakeoverWatcher {
    cancel: tokio_util::sync::CancellationToken,
    handle: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl DialogTakeoverWatcher {
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        store: Arc<dyn DialogSnapshotStore>,
        session_registry: SessionRegistryRef,
        active_registry: Arc<ActiveProxyCallRegistry>,
        node_id: String,
        interval: Duration,
        timeout_ms: u64,
        executor: Arc<dyn DialogTakeoverExecutor>,
        sink: Arc<dyn NodeLostSink>,
        metrics: Arc<DialogSnapshotMetrics>,
    ) -> Self {
        let cancel = tokio_util::sync::CancellationToken::new();
        let task_cancel = cancel.clone();
        let handle = crate::utils::spawn(async move {
            let mut tick = tokio::time::interval(interval.max(Duration::from_millis(100)));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut controller = TakeoverController::new();
            let mut handover_released = false;
            loop {
                tokio::select! {
                    _ = task_cancel.cancelled() => break,
                    _ = tick.tick() => {
                        if crate::shutdown::is_draining() {
                            if !handover_released {
                                let now_ms = now_unix_ms();
                                release_local_snapshots_for_takeover(
                                    store.as_ref(),
                                    &node_id,
                                    active_registry.as_ref(),
                                    metrics.as_ref(),
                                    now_ms,
                                )
                                .await;
                                tracing::info!(node_id = %node_id,
                                    "draining: local call snapshots released for peer takeover");
                                handover_released = true;
                            }
                            continue;
                        }
                        let live_nodes = match session_registry.live_nodes().await {
                            Ok(nodes) => nodes,
                            Err(error) => {
                                tracing::warn!(%error,
                                    "takeover watcher: live node query failed; skipping pass");
                                continue;
                            }
                        };
                        let live: HashSet<String> = live_nodes.into_iter().collect();
                        let now_ms = now_unix_ms();
                        let report = controller
                            .pass(
                                store.as_ref(),
                                &node_id,
                                now_ms,
                                &live,
                                timeout_ms,
                                executor.as_ref(),
                                sink.as_ref(),
                                metrics.as_ref(),
                            )
                            .await;
                        if report.attempted > 0 || report.node_lost > 0 {
                            tracing::info!(?report, node_id = %node_id, "dialog takeover pass");
                        }
                    }
                }
            }
        });
        Self {
            cancel,
            handle: std::sync::Mutex::new(Some(handle)),
        }
    }
}

impl Drop for DialogTakeoverWatcher {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Ok(mut guard) = self.handle.lock()
            && let Some(handle) = guard.take()
        {
            handle.abort();
        }
    }
}

// ── Production executor ─────────────────────────────────────────────────────

/// Removes restored dialogs and stops freshly allocated media legs when a
/// takeover attempt fails or is cancelled (outer timeout / drop).
struct TakeoverRollbackGuard {
    dialog_layer: Arc<DialogLayer>,
    dialog_ids: Vec<DialogId>,
    legs: Vec<crate::media::leg::Leg>,
    disarmed: bool,
}

impl TakeoverRollbackGuard {
    fn new(dialog_layer: Arc<DialogLayer>) -> Self {
        Self {
            dialog_layer,
            dialog_ids: Vec::new(),
            legs: Vec::new(),
            disarmed: false,
        }
    }

    fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for TakeoverRollbackGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        for leg in &self.legs {
            leg.stop();
        }
        for dialog_id in &self.dialog_ids {
            self.dialog_layer.remove_dialog(dialog_id);
        }
    }
}

fn parse_ip_list(raw: Option<&str>) -> Vec<std::net::IpAddr> {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|value| value.parse().ok())
        .into_iter()
        .collect()
}

fn takeover_leg_config(
    server: &crate::proxy::server::SipServerInner,
    call_id: &str,
    leg_name: &str,
) -> crate::media::leg::LegConfig {
    let profile = server.default_network_profile();
    let net = server.media_network_for_profile(&profile);
    let rtp = server.rtp_config.load();
    let mut cfg = crate::media::leg::LegConfig::rtp_pcmu();
    cfg.codecs = crate::media::negotiate::MediaNegotiator::build_local_rtp_codec_offer(
        &crate::media::negotiate::MediaNegotiator::default_rtp_codecs(),
    );
    cfg.rtp_port_range = net.rtp_start_port.zip(net.rtp_end_port);
    cfg.external_ips = parse_ip_list(net.external_ip.as_deref());
    cfg.bind_ips = parse_ip_list(net.bind_ip.as_deref());
    cfg.cname = Some(server.rtc_cname.clone());
    cfg.comfort_noise = rtp.comfort_noise;
    cfg.comfort_noise_level_db = rtp.comfort_noise_level_db;
    cfg.call_id = Some(format!("{call_id}:{leg_name}"));
    cfg.root_session_id = Some(call_id.to_string());
    cfg.enable_latching = true;
    cfg
}

/// Restores a dead/draining node's call on this node: dialog restore +
/// media re-anchor re-INVITE + bridge + registry registration + supervisor.
pub struct ReinviteTakeoverExecutor {
    server: Weak<crate::proxy::server::SipServerInner>,
    self_node_id: String,
}

impl ReinviteTakeoverExecutor {
    pub fn new(
        server: Weak<crate::proxy::server::SipServerInner>,
        self_node_id: String,
    ) -> Self {
        Self {
            server,
            self_node_id,
        }
    }

    /// Send BYE on every restored dialog (if any re-INVITE already went out)
    /// and report the attempt as rejected.  The rollback guard removes the
    /// dialogs from the layer and stops the freshly allocated media legs.
    async fn reject_after_restore(
        &self,
        restored: &[(
            &DialogLegSnapshot,
            RecoverableDialogState,
            DialogId,
            InviteDialog,
            DialogStateReceiver,
        )],
        reason: String,
    ) -> Result<TakeoverExecution, String> {
        for (_, _, _, dialog, _) in restored {
            let _ = dialog.hangup().await;
        }
        tracing::warn!(%reason, "dialog takeover rejected; restored dialogs released");
        Ok(TakeoverExecution::Rejected(reason))
    }
}

#[async_trait]
impl DialogTakeoverExecutor for ReinviteTakeoverExecutor {
    async fn execute(&self, snapshot: &CallDialogSnapshot) -> Result<TakeoverExecution, String> {
        let Some(server) = self.server.upgrade() else {
            return Err("proxy server unavailable".to_string());
        };
        if server
            .active_call_registry
            .get(&snapshot.call_id)
            .is_some()
        {
            // Already local (previous takeover succeeded, stale remote
            // snapshot still present): nothing to do.
            return Ok(TakeoverExecution::TakenOver { legs: 0 });
        }

        let legs_snapshot: Vec<&DialogLegSnapshot> = snapshot
            .dialogs
            .iter()
            .filter(|leg| leg.recovery.is_some())
            .collect();
        if legs_snapshot.len() != 2 {
            return Ok(TakeoverExecution::Rejected(format!(
                "unsupported leg topology for takeover: {} recoverable dialogs",
                legs_snapshot.len()
            )));
        }
        let Some(local_contact) = server.default_contact_uri() else {
            return Ok(TakeoverExecution::Rejected(
                "no local contact URI configured".to_string(),
            ));
        };
        let local_contact_str = local_contact.to_string();
        let dialog_layer = server.dialog_layer.clone();
        let mut guard = TakeoverRollbackGuard::new(dialog_layer.clone());

        // 1. Restore both dialogs into the local dialog layer.
        let mut restored: Vec<(
            &DialogLegSnapshot,
            RecoverableDialogState,
            DialogId,
            InviteDialog,
            DialogStateReceiver,
        )> = Vec::with_capacity(2);
        for leg in &legs_snapshot {
            let Some(recovery) = leg.recovery.clone() else {
                continue;
            };
            let dialog_id = recovery.dialog_id();
            let rs_snapshot = recovery
                .to_dialog_snapshot(Some(&local_contact_str))
                .map_err(|error| format!("leg {}: {error}", recovery.call_id))?;
            let (state_tx, state_rx) = dialog_layer.new_dialog_state_channel();
            match dialog_layer.restore_from_snapshot(rs_snapshot, state_tx) {
                Ok(true) => {}
                Ok(false) => {
                    return Err(format!(
                        "leg {}: dialog already exists on this node or is not confirmed",
                        dialog_id
                    ));
                }
                Err(error) => {
                    return Err(format!("leg {dialog_id}: dialog restore failed: {error}"));
                }
            }
            guard.dialog_ids.push(dialog_id.clone());
            let Some(Dialog::Invite(dialog)) = dialog_layer.get_dialog(&dialog_id) else {
                return Err(format!("leg {dialog_id}: restored dialog not found"));
            };
            restored.push((leg, recovery, dialog_id, dialog, state_rx));
        }
        if restored.len() != 2 {
            return Err("not all recoverable dialog legs were restored".to_string());
        }

        // 2. Allocate fresh media legs and build SDP offers.
        let mut offers: Vec<String> = Vec::with_capacity(2);
        for (index, (leg, _, dialog_id, _, _)) in restored.iter().enumerate() {
            let leg_name = if leg.side.is_empty() {
                format!("leg{index}")
            } else {
                leg.side.clone()
            };
            let cfg = takeover_leg_config(&server, &snapshot.call_id, &leg_name);
            let media_leg = crate::media::create_leg(
                format!("{}:{}", snapshot.call_id, leg_name),
                &cfg,
                None,
                crate::media::CaptureRoute::Deferred,
            )
            .map_err(|error| format!("leg {dialog_id}: media leg allocation failed: {error}"))?;
            let offer = media_leg
                .create_offer()
                .await
                .map_err(|error| format!("leg {dialog_id}: SDP offer failed: {error}"))?;
            offers.push(offer);
            guard.legs.push(media_leg);
        }

        // 3. Send the media re-anchoring re-INVITE on both legs.
        let mut answers: Vec<String> = Vec::with_capacity(2);
        for (index, (_, _, dialog_id, dialog, _)) in restored.iter().enumerate() {
            let request = dialog
                .prepare_reinvite(
                    Some(SipSession::sdp_headers()),
                    Some(offers[index].clone().into_bytes()),
                )
                .map_err(|error| format!("leg {dialog_id}: prepare re-INVITE failed: {error}"))?;
            let response = match tokio::time::timeout(
                REINVITE_TIMEOUT,
                dialog.send_reinvite(request, rsipstack::dialog::reinvite::ReinviteOptions::default()),
            )
            .await
            {
                Ok(Ok(Some(response))) => response,
                Ok(Ok(None)) => {
                    return self.reject_after_restore(
                        &restored,
                        format!("leg {dialog_id}: re-INVITE timed out"),
                    )
                    .await;
                }
                Ok(Err(error)) => {
                    return self
                        .reject_after_restore(
                            &restored,
                            format!("leg {dialog_id}: re-INVITE failed: {error}"),
                        )
                        .await;
                }
                Err(_) => {
                    return self
                        .reject_after_restore(
                            &restored,
                            format!("leg {dialog_id}: re-INVITE timed out"),
                        )
                        .await;
                }
            };
            if response.status_code.kind() != rsipstack::sip::StatusCodeKind::Successful {
                return self
                    .reject_after_restore(
                        &restored,
                        format!(
                            "leg {dialog_id}: re-INVITE rejected with {}",
                            response.status_code
                        ),
                    )
                    .await;
            }
            let answer = String::from_utf8_lossy(response.body()).to_string();
            if answer.trim().is_empty() {
                return self
                    .reject_after_restore(
                        &restored,
                        format!("leg {dialog_id}: re-INVITE answer carried no SDP"),
                    )
                    .await;
            }
            if let Err(error) = guard.legs[index]
                .apply_remote_sdp(&answer, rustrtc::SdpType::Answer)
                .await
            {
                return self
                    .reject_after_restore(
                        &restored,
                        format!("leg {dialog_id}: answer SDP rejected: {error}"),
                    )
                    .await;
            }
            guard.legs[index].accept();
            answers.push(answer);
        }

        // 4. Bridge the two media legs.
        let leg_a = guard.legs[0].clone();
        let leg_b = guard.legs[1].clone();
        let mut bridge = crate::media::media_bridge::MediaBridge::new(snapshot.call_id.clone());
        if let Err(error) = bridge.select_pair(leg_a, leg_b).await {
            return self
                .reject_after_restore(&restored, format!("media bridge select failed: {error}"))
                .await;
        }
        if let Err(error) = bridge.bridge().await {
            return self
                .reject_after_restore(&restored, format!("media bridge start failed: {error}"))
                .await;
        }
        bridge
            .accept(crate::media::media_bridge::LegSide::A)
            .await;
        bridge
            .accept(crate::media::media_bridge::LegSide::B)
            .await;

        // The supervisor now owns the media legs; the rollback guard must not
        // stop them anymore.
        let media_legs = std::mem::take(&mut guard.legs);

        // 5. Split restored legs (caller first for the supervisor) and disarm
        //    the rollback guard; the call is live on this node from here on.
        let caller_index = restored
            .iter()
            .position(|(leg, _, _, _, _)| leg.side == "caller")
            .unwrap_or(0);
        let callee_index = 1 - caller_index;
        let dialog_ids: Vec<DialogId> =
            restored.iter().map(|(_, _, id, _, _)| id.clone()).collect();
        let mut slots: Vec<Option<RestoredLeg>> = restored
            .into_iter()
            .zip(media_legs.into_iter())
            .map(|((_, _, dialog_id, dialog, state_rx), media_leg)| {
                Some(RestoredLeg {
                    dialog_id,
                    dialog,
                    leg: media_leg,
                    state_rx,
                })
            })
            .collect();
        let caller = slots
            .get_mut(caller_index)
            .and_then(Option::take)
            .ok_or_else(|| "caller leg missing after restore".to_string())?;
        let callee = slots
            .get_mut(callee_index)
            .and_then(Option::take)
            .ok_or_else(|| "callee leg missing after restore".to_string())?;
        guard.disarm();

        // 6. Register the restored call locally and spawn its supervisor.
        let call_id = snapshot.call_id.clone();
        let (handle, cmd_rx) = SipSession::with_handle(crate::call::runtime::SessionId::from(
            call_id.clone(),
        ));
        let entry = ActiveProxyCallEntry {
            session_id: call_id.clone(),
            caller: Some(snapshot.caller.clone()),
            callee: Some(snapshot.callee.clone()),
            direction: snapshot.direction.clone(),
            started_at: ms_to_datetime(snapshot.started_at_ms),
            answered_at: snapshot.answered_at_ms.map(ms_to_datetime),
            status: ActiveProxyCallStatus::Talking,
            tenant_id: snapshot.tenant_id,
        };
        server
            .active_call_registry
            .upsert(entry, handle.clone());
        for dialog_id in &dialog_ids {
            server
                .active_call_registry
                .register_dialog_identity(dialog_id, handle.clone());
        }
        let session_guard = match SessionGuard::register(
            server.session_registry.clone(),
            SessionInfo {
                call_id: call_id.clone(),
                node_id: self.self_node_id.clone(),
                caller: snapshot.caller.clone(),
                callee: snapshot.callee.clone(),
                direction: snapshot.direction.clone(),
                target_session_id: None,
                started_at: ms_to_datetime(snapshot.started_at_ms),
            },
        )
        .await
        {
            Ok(guard) => Some(guard),
            Err(error) => {
                tracing::warn!(call_id = %call_id, %error,
                    "restored call failed to register in the session registry");
                None
            }
        };

        let caller_dialog_id = dialog_ids[caller_index].clone();
        let callee_dialog_id = dialog_ids[callee_index].clone();
        let last_answer_sdp = answers
            .get(callee_index)
            .cloned()
            .or_else(|| answers.first().cloned());
        refresh_restored_snapshot(
            &handle,
            &dialog_layer,
            &call_id,
            &caller_dialog_id,
            &callee_dialog_id,
            &last_answer_sdp,
        );

        let supervisor_call_id = call_id.clone();
        let supervisor_dialog_layer = dialog_layer.clone();
        let supervisor_registry = server.active_call_registry.clone();
        let supervisor_cancel = server.cancel_token.clone();
        let supervisor_handle = handle.clone();
        let supervisor_cmd_rx = cmd_rx;
        crate::utils::spawn(async move {
            run_restored_call_supervisor(
                supervisor_call_id,
                supervisor_dialog_layer,
                supervisor_registry,
                supervisor_cancel,
                supervisor_handle,
                bridge,
                caller,
                callee,
                supervisor_cmd_rx,
                session_guard,
                last_answer_sdp,
            )
            .await;
        });
        tracing::info!(call_id = %call_id, owner = %snapshot.node_id,
            "restored call taken over on this node");
        Ok(TakeoverExecution::TakenOver { legs: 2 })
    }
}

struct RestoredLeg {
    dialog_id: DialogId,
    dialog: InviteDialog,
    leg: crate::media::leg::Leg,
    state_rx: DialogStateReceiver,
}

// ── Supervisor helpers ──────────────────────────────────────────────────────

fn refresh_restored_snapshot(
    handle: &SipSessionHandle,
    dialog_layer: &DialogLayer,
    call_id: &str,
    caller_dialog_id: &DialogId,
    callee_dialog_id: &DialogId,
    answer_sdp: &Option<String>,
) {
    let mut dialog_states = Vec::new();
    for dialog_id in [caller_dialog_id, callee_dialog_id] {
        if let Some(Dialog::Invite(dialog)) = dialog_layer.get_dialog(dialog_id) {
            dialog_states.push(RecoverableDialogState::from_dialog_snapshot(
                &dialog.snapshot(),
            ));
        }
    }
    handle.set_snapshot_cache(SessionSnapshot {
        id: crate::call::runtime::SessionId(call_id.to_string()),
        state: crate::call::domain::SessionState::Active,
        leg_count: 2,
        bridge_active: true,
        media_path: crate::call::domain::MediaPathMode::Anchored,
        answer_sdp: answer_sdp.clone(),
        callee_dialogs: vec![callee_dialog_id.clone()],
        caller_dialog: Some(caller_dialog_id.clone()),
        dialog_states,
    });
}

/// Used by tests/observability: build a snapshot for a local restored call.
pub fn restored_call_snapshot(
    node_id: &str,
    entry: &ActiveProxyCallEntry,
    session: &SessionSnapshot,
    ttl_ms: u64,
    now_ms: u64,
) -> CallDialogSnapshot {
    build_call_snapshot(node_id, entry, Some(session), ttl_ms, now_ms)
}

async fn finish_restored_dialog(dialog: &InviteDialog) {
    let _ = dialog.hangup().await;
}

enum RestoredDialogEvent {
    Continue,
    Terminated,
}

async fn handle_restored_dialog_event(
    leg: &crate::media::leg::Leg,
    state: DialogState,
) -> RestoredDialogEvent {
    match state {
        DialogState::Terminated(_, _) => RestoredDialogEvent::Terminated,
        DialogState::Updated(_, request, tx_handle) => {
            let offer = String::from_utf8_lossy(&request.body).to_string();
            if offer.trim().is_empty() {
                let local_sdp = leg.negotiated_local_sdp().map(|sdp| sdp.to_sdp_string());
                match local_sdp {
                    Some(sdp) => {
                        let _ = tx_handle
                            .respond(
                                rsipstack::sip::StatusCode::OK,
                                Some(SipSession::sdp_headers()),
                                Some(sdp.into_bytes()),
                            )
                            .await;
                    }
                    None => {
                        let _ = tx_handle.reply(rsipstack::sip::StatusCode::OK).await;
                    }
                }
            } else {
                match leg.answer(&offer).await {
                    Ok(answer) => {
                        let _ = tx_handle
                            .respond(
                                rsipstack::sip::StatusCode::OK,
                                Some(SipSession::sdp_headers()),
                                Some(answer.into_bytes()),
                            )
                            .await;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "restored call failed to answer in-dialog offer");
                        let _ = tx_handle
                            .reply(rsipstack::sip::StatusCode::NotAcceptableHere)
                            .await;
                    }
                }
            }
            RestoredDialogEvent::Continue
        }
        _ => RestoredDialogEvent::Continue,
    }
}

#[derive(Debug)]
enum RestoredCallEnd {
    LocalHangup,
    RemoteBye,
    Shutdown,
    ChannelClosed,
}

#[allow(clippy::too_many_arguments)]
async fn run_restored_call_supervisor(
    call_id: String,
    dialog_layer: Arc<DialogLayer>,
    active_registry: Arc<ActiveProxyCallRegistry>,
    cancel_token: tokio_util::sync::CancellationToken,
    handle: SipSessionHandle,
    mut bridge: crate::media::media_bridge::MediaBridge,
    caller: RestoredLeg,
    callee: RestoredLeg,
    mut cmd_rx: tokio::sync::mpsc::Receiver<crate::call::domain::CallCommand>,
    _session_guard: Option<SessionGuard>,
    last_answer_sdp: Option<String>,
) {
    let RestoredLeg {
        dialog_id: caller_dialog_id,
        dialog: caller_dialog,
        leg: caller_leg,
        state_rx: mut caller_state_rx,
    } = caller;
    let RestoredLeg {
        dialog_id: callee_dialog_id,
        dialog: callee_dialog,
        leg: callee_leg,
        state_rx: mut callee_state_rx,
    } = callee;

    let end = 'call: loop {
        tokio::select! {
            _ = cancel_token.cancelled() => break 'call RestoredCallEnd::Shutdown,
            cmd = cmd_rx.recv() => match cmd {
                Some(crate::call::domain::CallCommand::Hangup(_)) => break 'call RestoredCallEnd::LocalHangup,
                Some(_) => continue,
                None => break 'call RestoredCallEnd::ChannelClosed,
            },
            state = caller_state_rx.recv() => match state {
                Some(state) => match handle_restored_dialog_event(&caller_leg, state).await {
                    RestoredDialogEvent::Terminated => break 'call RestoredCallEnd::RemoteBye,
                    RestoredDialogEvent::Continue => {
                        refresh_restored_snapshot(
                            &handle, &dialog_layer, &call_id,
                            &caller_dialog_id, &callee_dialog_id, &last_answer_sdp,
                        );
                    }
                },
                None => break 'call RestoredCallEnd::RemoteBye,
            },
            state = callee_state_rx.recv() => match state {
                Some(state) => match handle_restored_dialog_event(&callee_leg, state).await {
                    RestoredDialogEvent::Terminated => break 'call RestoredCallEnd::RemoteBye,
                    RestoredDialogEvent::Continue => {
                        refresh_restored_snapshot(
                            &handle, &dialog_layer, &call_id,
                            &caller_dialog_id, &callee_dialog_id, &last_answer_sdp,
                        );
                    }
                },
                None => break 'call RestoredCallEnd::RemoteBye,
            },
        }
    };

    tracing::info!(call_id = %call_id, ?end, "restored call ended; tearing down");
    finish_restored_dialog(&caller_dialog).await;
    finish_restored_dialog(&callee_dialog).await;
    bridge.close();
    active_registry.unregister_dialog_identity(&caller_dialog_id);
    active_registry.unregister_dialog_identity(&callee_dialog_id);
    active_registry.remove(&call_id);
    dialog_layer.remove_dialog(&caller_dialog_id);
    dialog_layer.remove_dialog(&callee_dialog_id);
    drop(handle);
    drop(cmd_rx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call::runtime::dialog_snapshot::{
        DIALOG_SNAPSHOT_SCHEMA_VERSION, DialogLegSnapshot, MediaStreamSnapshot,
        MemoryDialogSnapshotStore, SnapshotStoreError,
    };
    use std::sync::Mutex as StdMutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn sample_recovery(
        call_id: &str,
        local_tag: &str,
        remote_tag: &str,
        role: &str,
    ) -> RecoverableDialogState {
        RecoverableDialogState {
            state: "confirmed".to_string(),
            role: role.to_string(),
            call_id: call_id.to_string(),
            local_tag: local_tag.to_string(),
            remote_tag: remote_tag.to_string(),
            from: "<sip:alice@example.com>;tag=remote-from".to_string(),
            to: "<sip:bob@example.com>;tag=remote-to".to_string(),
            local_cseq: 2,
            remote_cseq: 3,
            local_contact: Some("sip:pbx@192.0.2.10:5060;transport=udp".to_string()),
            remote_uri: "sip:alice@192.0.2.20:5060".to_string(),
            remote_contact: Some("<sip:alice@192.0.2.20:5060>".to_string()),
            route_set: vec!["<sip:192.0.2.10:5060;lr>".to_string()],
            supports_100rel: false,
            session_id: None,
        }
    }

    fn sample_snapshot(
        call_id: &str,
        node_id: &str,
        now_ms: u64,
        expired: bool,
    ) -> CallDialogSnapshot {
        let expires_at_ms = if expired {
            now_ms.saturating_sub(1)
        } else {
            now_ms.saturating_add(60_000)
        };
        CallDialogSnapshot {
            version: DIALOG_SNAPSHOT_SCHEMA_VERSION,
            call_id: call_id.to_string(),
            node_id: node_id.to_string(),
            caller: "sip:alice@example.com".to_string(),
            callee: "sip:bob@example.com".to_string(),
            direction: "inbound".to_string(),
            status: "talking".to_string(),
            state: "active".to_string(),
            leg_count: 2,
            bridge_active: true,
            media_path: "anchored".to_string(),
            dialogs: vec![
                DialogLegSnapshot {
                    dialog_call_id: format!("{call_id}-caller"),
                    local_tag: "local-a".to_string(),
                    remote_tag: "remote-a".to_string(),
                    side: "caller".to_string(),
                    recovery: Some(sample_recovery(
                        &format!("{call_id}-caller"),
                        "local-a",
                        "remote-a",
                        "server",
                    )),
                },
                DialogLegSnapshot {
                    dialog_call_id: format!("{call_id}-callee"),
                    local_tag: "local-b".to_string(),
                    remote_tag: "remote-b".to_string(),
                    side: "callee".to_string(),
                    recovery: Some(sample_recovery(
                        &format!("{call_id}-callee"),
                        "local-b",
                        "remote-b",
                        "client",
                    )),
                },
            ],
            media: vec![MediaStreamSnapshot {
                kind: "audio".to_string(),
                port: 49170,
                transport: "RTP/AVP".to_string(),
                address: Some("192.0.2.10".to_string()),
                codecs: vec!["PCMU/8000".to_string()],
                srtp: false,
            }],
            tenant_id: Some(7),
            handover_requested: false,
            started_at_ms: now_ms.saturating_sub(30_000),
            answered_at_ms: Some(now_ms.saturating_sub(25_000)),
            updated_at_ms: now_ms.saturating_sub(2_000),
            expires_at_ms,
        }
    }

    enum ExecBehavior {
        Succeed,
        Reject(String),
        Error(String),
        Hang,
    }

    struct MockExecutor {
        calls: AtomicUsize,
        behavior: ExecBehavior,
    }

    impl MockExecutor {
        fn new(behavior: ExecBehavior) -> Self {
            Self {
                calls: AtomicUsize::new(0),
                behavior,
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl DialogTakeoverExecutor for MockExecutor {
        async fn execute(
            &self,
            _snapshot: &CallDialogSnapshot,
        ) -> Result<TakeoverExecution, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match &self.behavior {
                ExecBehavior::Succeed => Ok(TakeoverExecution::TakenOver { legs: 2 }),
                ExecBehavior::Reject(reason) => Ok(TakeoverExecution::Rejected(reason.clone())),
                ExecBehavior::Error(reason) => Err(reason.clone()),
                ExecBehavior::Hang => std::future::pending().await,
            }
        }
    }

    #[derive(Default)]
    struct RecordingSink {
        events: StdMutex<Vec<(String, String, u64)>>,
    }

    impl RecordingSink {
        fn events(&self) -> Vec<(String, String, u64)> {
            self.events
                .lock()
                .map(|guard| guard.clone())
                .unwrap_or_default()
        }
    }

    impl NodeLostSink for RecordingSink {
        fn on_node_lost(&self, snapshot: &CallDialogSnapshot, reason: &str, end_ms: u64) {
            if let Ok(mut guard) = self.events.lock() {
                guard.push((snapshot.call_id.clone(), reason.to_string(), end_ms));
            }
        }
    }

    struct FlakyDeleteStore {
        inner: MemoryDialogSnapshotStore,
        fail_delete: AtomicBool,
    }

    impl FlakyDeleteStore {
        fn new() -> Self {
            Self {
                inner: MemoryDialogSnapshotStore::new(),
                fail_delete: AtomicBool::new(true),
            }
        }
    }

    #[async_trait]
    impl DialogSnapshotStore for FlakyDeleteStore {
        async fn upsert(&self, snapshot: &CallDialogSnapshot) -> Result<(), SnapshotStoreError> {
            self.inner.upsert(snapshot).await
        }

        async fn delete_owned(
            &self,
            call_id: &str,
            node_id: &str,
        ) -> Result<bool, SnapshotStoreError> {
            if self.fail_delete.load(Ordering::SeqCst) {
                return Err(SnapshotStoreError::Unavailable(
                    "injected delete failure".to_string(),
                ));
            }
            self.inner.delete_owned(call_id, node_id).await
        }

        async fn get(&self, call_id: &str) -> Result<Option<CallDialogSnapshot>, SnapshotStoreError> {
            self.inner.get(call_id).await
        }

        async fn list_for_node(
            &self,
            node_id: &str,
        ) -> Result<Vec<CallDialogSnapshot>, SnapshotStoreError> {
            self.inner.list_for_node(node_id).await
        }

        async fn list_all(&self) -> Result<Vec<CallDialogSnapshot>, SnapshotStoreError> {
            self.inner.list_all().await
        }

        async fn sweep_expired(&self, now_ms: u64) -> Result<usize, SnapshotStoreError> {
            self.inner.sweep_expired(now_ms).await
        }
    }

    #[test]
    fn node_lost_call_record_captures_reason_and_metadata() -> anyhow::Result<()> {
        let now = 1_800_000_100_000u64;
        let snapshot = sample_snapshot("call-lost", "node-a", now, true);
        let record =
            node_lost_call_record(&snapshot, "owner node still alive", snapshot.started_at_ms - 1);

        assert_eq!(record.call_id, "call-lost");
        assert_eq!(record.caller, snapshot.caller);
        assert_eq!(record.callee, snapshot.callee);
        assert_eq!(
            record.start_time.timestamp_millis(),
            snapshot.started_at_ms as i64
        );
        assert_eq!(
            record.answer_time.map(|time| time.timestamp_millis()),
            snapshot.answered_at_ms.map(|ms| ms as i64)
        );
        // End time is clamped to the call start when a stale timestamp is passed.
        assert_eq!(
            record.end_time.timestamp_millis(),
            snapshot.started_at_ms as i64
        );
        assert_eq!(record.status_code, NODE_LOST_STATUS_CODE);
        assert!(matches!(
            &record.hangup_reason,
            Some(CallRecordHangupReason::Other(reason)) if reason == NODE_LOST_HANGUP_REASON
        ));
        assert_eq!(
            record.hangup_reason.as_ref().map(ToString::to_string),
            Some(NODE_LOST_HANGUP_REASON.to_string())
        );
        assert_eq!(
            serde_json::to_value(&record.hangup_reason)?,
            serde_json::json!({ "other": NODE_LOST_HANGUP_REASON })
        );
        assert_eq!(record.hangup_messages.len(), 1);
        assert_eq!(record.hangup_messages[0].code, NODE_LOST_STATUS_CODE);
        assert_eq!(
            record.hangup_messages[0].reason.as_deref(),
            Some("owner node still alive")
        );
        assert_eq!(record.details.direction, "inbound");
        assert_eq!(record.details.status, "failed");
        assert_eq!(
            record.details.from_number.as_deref(),
            Some("sip:alice@example.com")
        );
        assert_eq!(record.details.to_number.as_deref(), Some("sip:bob@example.com"));

        let metadata = record
            .details
            .metadata
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("node_lost metadata missing"))?;
        assert_eq!(
            metadata.get("takeover_result"),
            Some(&serde_json::json!(NODE_LOST_HANGUP_REASON))
        );
        assert_eq!(
            metadata.get("takeover_owner_node"),
            Some(&serde_json::json!("node-a"))
        );
        assert_eq!(
            metadata.get("takeover_reason"),
            Some(&serde_json::json!("owner node still alive"))
        );
        assert_eq!(
            metadata.get("takeover_media_path"),
            Some(&serde_json::json!("anchored"))
        );
        assert_eq!(
            metadata.get("takeover_legs"),
            Some(&serde_json::json!(2u64))
        );
        Ok(())
    }

    #[test]
    fn parse_ip_list_filters_invalid_entries() {
        assert!(parse_ip_list(None).is_empty());
        assert!(parse_ip_list(Some("")).is_empty());
        assert!(parse_ip_list(Some("   ")).is_empty());
        let parsed = parse_ip_list(Some("127.0.0.1"));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].to_string(), "127.0.0.1");
        assert!(parse_ip_list(Some("not-an-ip")).is_empty());
        let v6 = parse_ip_list(Some("::1"));
        assert_eq!(v6.len(), 1);
        assert_eq!(v6[0].to_string(), "::1");
    }

    #[tokio::test]
    async fn pass_skips_own_snapshots_and_ineligible_states() -> anyhow::Result<()> {
        let now = 1_800_000_100_000u64;
        let executor = MockExecutor::new(ExecBehavior::Succeed);
        let sink = RecordingSink::default();
        let metrics = DialogSnapshotMetrics::new();

        // Own snapshot (self_node_id): never inspected for takeover.
        let store = MemoryDialogSnapshotStore::new();
        store
            .upsert(&sample_snapshot("call-own", "node-b", now, true))
            .await?;
        let mut controller = TakeoverController::new();
        let report = controller
            .pass(
                &store,
                "node-b",
                now,
                &HashSet::new(),
                1_000,
                &executor,
                &sink,
                &metrics,
            )
            .await;
        assert_eq!(report.inspected, 1);
        assert_eq!(report.eligible, 0);
        assert_eq!(report.attempted, 0);
        assert_eq!(report.node_lost, 0);
        assert_eq!(executor.calls(), 0);
        assert!(sink.events().is_empty());
        assert!(store.get("call-own").await?.is_some());

        // Live owner (NodeAlive) and fresh snapshot (SnapshotFresh) are left alone.
        let store = MemoryDialogSnapshotStore::new();
        store
            .upsert(&sample_snapshot("call-live", "node-a", now, true))
            .await?;
        store
            .upsert(&sample_snapshot("call-fresh", "node-a", now, false))
            .await?;
        let mut live = HashSet::new();
        live.insert("node-a".to_string());
        let mut controller = TakeoverController::new();
        let report = controller
            .pass(&store, "node-b", now, &live, 1_000, &executor, &sink, &metrics)
            .await;
        assert_eq!(report.inspected, 2);
        assert_eq!(report.eligible, 0);
        assert_eq!(report.attempted, 0);
        assert_eq!(report.node_lost, 0);
        assert_eq!(executor.calls(), 0);
        assert!(sink.events().is_empty());
        assert_eq!(store.len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn pass_takes_over_dead_and_draining_calls() -> anyhow::Result<()> {
        let store = MemoryDialogSnapshotStore::new();
        let now = 1_800_000_100_000u64;
        store
            .upsert(&sample_snapshot("call-dead", "node-dead", now, true))
            .await?;
        let mut draining = sample_snapshot("call-drain", "node-a", now, false);
        draining.handover_requested = true;
        store.upsert(&draining).await?;

        let executor = MockExecutor::new(ExecBehavior::Succeed);
        let sink = RecordingSink::default();
        let metrics = DialogSnapshotMetrics::new();
        let mut controller = TakeoverController::new();
        let mut live = HashSet::new();
        live.insert("node-a".to_string());
        live.insert("node-b".to_string());

        let report = controller
            .pass(&store, "node-b", now, &live, 1_000, &executor, &sink, &metrics)
            .await;
        assert_eq!(report.inspected, 2);
        assert_eq!(report.eligible, 2);
        assert_eq!(report.attempted, 2);
        assert_eq!(report.succeeded, 2);
        assert_eq!(report.failed, 0);
        assert_eq!(report.node_lost, 0);
        assert_eq!(report.snapshots_removed, 2);
        assert_eq!(executor.calls(), 2);
        assert!(sink.events().is_empty());
        assert!(store.is_empty());
        let values = metrics.snapshot();
        assert_eq!(values.takeover_attempts, 2);
        assert_eq!(values.takeover_succeeded, 2);
        assert_eq!(values.takeover_failed, 0);
        assert_eq!(values.takeover_timed_out, 0);
        assert_eq!(controller.tracked_calls(), 2);
        assert!(matches!(
            controller.phase_of("call-dead"),
            Some(TakeoverPhase::Succeeded { .. })
        ));

        // Next pass with an empty store prunes finished trackers.
        let report = controller
            .pass(
                &store,
                "node-b",
                now + 1_000,
                &live,
                1_000,
                &executor,
                &sink,
                &metrics,
            )
            .await;
        assert_eq!(report.inspected, 0);
        assert_eq!(controller.tracked_calls(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn pass_finalizes_unsupported_calls_as_node_lost() -> anyhow::Result<()> {
        let store = MemoryDialogSnapshotStore::new();
        let now = 1_800_000_100_000u64;
        let mut bypass = sample_snapshot("call-bypass", "node-a", now, true);
        bypass.media_path = "bypass".to_string();
        store.upsert(&bypass).await?;
        let mut no_recovery = sample_snapshot("call-norec", "node-a", now, true);
        for leg in &mut no_recovery.dialogs {
            leg.recovery = None;
        }
        store.upsert(&no_recovery).await?;

        let executor = MockExecutor::new(ExecBehavior::Succeed);
        let sink = RecordingSink::default();
        let metrics = DialogSnapshotMetrics::new();
        let mut controller = TakeoverController::new();
        let report = controller
            .pass(
                &store,
                "node-b",
                now,
                &HashSet::new(),
                1_000,
                &executor,
                &sink,
                &metrics,
            )
            .await;
        assert_eq!(report.inspected, 2);
        assert_eq!(report.eligible, 0);
        assert_eq!(report.attempted, 0);
        assert_eq!(report.node_lost, 2);
        assert_eq!(report.snapshots_removed, 2);
        assert_eq!(executor.calls(), 0);
        assert!(store.is_empty());

        let events = sink.events();
        assert_eq!(events.len(), 2);
        let reasons: HashMap<String, String> = events
            .iter()
            .map(|(call_id, reason, _)| (call_id.clone(), reason.clone()))
            .collect();
        assert_eq!(
            reasons.get("call-bypass").map(String::as_str),
            Some("media not relayed through the PBX")
        );
        assert_eq!(
            reasons.get("call-norec").map(String::as_str),
            Some("no recoverable dialog legs")
        );
        let values = metrics.snapshot();
        assert_eq!(values.takeover_attempts, 0);
        assert_eq!(values.takeover_succeeded, 0);
        Ok(())
    }

    #[tokio::test]
    async fn pass_finalizes_rejected_and_failed_takeovers() -> anyhow::Result<()> {
        let now = 1_800_000_100_000u64;
        let live = HashSet::new();

        let store = MemoryDialogSnapshotStore::new();
        store
            .upsert(&sample_snapshot("call-rej", "node-a", now, true))
            .await?;
        let executor = MockExecutor::new(ExecBehavior::Reject(
            "re-INVITE rejected with 488".to_string(),
        ));
        let sink = RecordingSink::default();
        let metrics = DialogSnapshotMetrics::new();
        let mut controller = TakeoverController::new();
        let report = controller
            .pass(&store, "node-b", now, &live, 1_000, &executor, &sink, &metrics)
            .await;
        assert_eq!(report.eligible, 1);
        assert_eq!(report.attempted, 1);
        assert_eq!(report.failed, 1);
        assert_eq!(report.node_lost, 1);
        assert_eq!(report.snapshots_removed, 1);
        let events = sink.events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, "call-rej");
        assert_eq!(events[0].1, "re-INVITE rejected with 488");
        assert!(matches!(
            controller.phase_of("call-rej"),
            Some(TakeoverPhase::Failed { .. })
        ));
        let values = metrics.snapshot();
        assert_eq!(values.takeover_attempts, 1);
        assert_eq!(values.takeover_failed, 1);
        assert_eq!(values.takeover_succeeded, 0);

        let store = MemoryDialogSnapshotStore::new();
        store
            .upsert(&sample_snapshot("call-err", "node-a", now, true))
            .await?;
        let executor = MockExecutor::new(ExecBehavior::Error(
            "proxy server unavailable".to_string(),
        ));
        let sink = RecordingSink::default();
        let metrics = DialogSnapshotMetrics::new();
        let mut controller = TakeoverController::new();
        let report = controller
            .pass(&store, "node-b", now, &live, 1_000, &executor, &sink, &metrics)
            .await;
        assert_eq!(report.failed, 1);
        assert_eq!(report.node_lost, 1);
        let events = sink.events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].1, "proxy server unavailable");
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn pass_finalizes_takeover_timeout_as_node_lost() -> anyhow::Result<()> {
        let store = MemoryDialogSnapshotStore::new();
        let now = 1_800_000_100_000u64;
        store
            .upsert(&sample_snapshot("call-timeout", "node-a", now, true))
            .await?;
        let executor = MockExecutor::new(ExecBehavior::Hang);
        let sink = RecordingSink::default();
        let metrics = DialogSnapshotMetrics::new();
        let mut controller = TakeoverController::new();

        let report = controller
            .pass(
                &store,
                "node-b",
                now,
                &HashSet::new(),
                50,
                &executor,
                &sink,
                &metrics,
            )
            .await;
        assert_eq!(report.eligible, 1);
        assert_eq!(report.attempted, 1);
        assert_eq!(report.timed_out, 1);
        assert_eq!(report.failed, 0);
        assert_eq!(report.node_lost, 1);
        assert_eq!(report.snapshots_removed, 1);
        assert_eq!(executor.calls(), 1);
        let events = sink.events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, "call-timeout");
        assert_eq!(events[0].1, "takeover timed out");
        assert_eq!(events[0].2, now + 50);
        assert!(matches!(
            controller.phase_of("call-timeout"),
            Some(TakeoverPhase::TimedOut { .. })
        ));
        let values = metrics.snapshot();
        assert_eq!(values.takeover_attempts, 1);
        assert_eq!(values.takeover_timed_out, 1);
        assert_eq!(values.takeover_failed, 0);
        assert!(store.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn pass_retries_cleanup_without_duplicate_node_lost_cdr() -> anyhow::Result<()> {
        let store = FlakyDeleteStore::new();
        let now = 1_800_000_100_000u64;
        store
            .upsert(&sample_snapshot("call-x", "node-a", now, true))
            .await?;
        let executor = MockExecutor::new(ExecBehavior::Error("injected failure".to_string()));
        let sink = RecordingSink::default();
        let metrics = DialogSnapshotMetrics::new();
        let mut controller = TakeoverController::new().with_retention_ms(10_000);
        let live = HashSet::new();

        let first = controller
            .pass(&store, "node-b", now, &live, 1_000, &executor, &sink, &metrics)
            .await;
        assert_eq!(first.eligible, 1);
        assert_eq!(first.attempted, 1);
        assert_eq!(first.failed, 1);
        assert_eq!(first.node_lost, 1);
        assert_eq!(first.snapshots_removed, 0);
        assert_eq!(sink.events().len(), 1);
        assert!(store.get("call-x").await?.is_some());

        // Retry pass (delete still failing): no new attempt, no duplicate CDR.
        let second = controller
            .pass(
                &store,
                "node-b",
                now + 1_000,
                &live,
                1_000,
                &executor,
                &sink,
                &metrics,
            )
            .await;
        assert_eq!(second.attempted, 0);
        assert_eq!(second.failed, 0);
        assert_eq!(second.node_lost, 0);
        assert_eq!(second.snapshots_removed, 0);
        assert_eq!(executor.calls(), 1);
        assert_eq!(sink.events().len(), 1);

        // Delete recovers: snapshot is removed, still no duplicate CDR.
        store.fail_delete.store(false, Ordering::SeqCst);
        let third = controller
            .pass(
                &store,
                "node-b",
                now + 2_000,
                &live,
                1_000,
                &executor,
                &sink,
                &metrics,
            )
            .await;
        assert_eq!(third.attempted, 0);
        assert_eq!(third.node_lost, 0);
        assert_eq!(third.snapshots_removed, 1);
        assert_eq!(sink.events().len(), 1);
        assert!(store.get("call-x").await?.is_none());

        // Re-published snapshot of the same call inside the retention window:
        // finalized without a second CDR.
        let mut again = sample_snapshot("call-x", "node-a", now + 3_000, true);
        again.media_path = "bypass".to_string();
        store.upsert(&again).await?;
        let fourth = controller
            .pass(
                &store,
                "node-b",
                now + 3_000,
                &live,
                1_000,
                &executor,
                &sink,
                &metrics,
            )
            .await;
        assert_eq!(fourth.node_lost, 0);
        assert_eq!(fourth.snapshots_removed, 1);
        assert_eq!(sink.events().len(), 1);

        // Once the retention window elapses the guard forgets the call.
        let after = now + 3_000 + 10_000;
        let _prune = controller
            .pass(&store, "node-b", after, &live, 1_000, &executor, &sink, &metrics)
            .await;
        let mut late = sample_snapshot("call-x", "node-a", after + 1, true);
        late.media_path = "bypass".to_string();
        store.upsert(&late).await?;
        let fifth = controller
            .pass(
                &store,
                "node-b",
                after + 2,
                &live,
                1_000,
                &executor,
                &sink,
                &metrics,
            )
            .await;
        assert_eq!(fifth.node_lost, 1);
        let events = sink.events();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].1, "injected failure");
        assert_eq!(events[1].1, "media not relayed through the PBX");
        Ok(())
    }
}
