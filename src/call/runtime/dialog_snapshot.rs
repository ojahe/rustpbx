//! Cluster dialog snapshots — cross-node failover Stage A (state replication
//! and observability).
//!
//! Every cluster node periodically publishes a recoverable snapshot of each
//! active call it hosts into a shared store (Redis/Valkey hash-like keys or
//! the `cluster_dialog_snapshots` table).  A snapshot records:
//!
//! - ownership: `node_id`, `call_id` (canonical session id);
//! - call metadata: caller/callee/direction/status/state/leg count/bridge,
//!   timestamps (`started_at_ms`, `answered_at_ms`, `updated_at_ms`,
//!   `expires_at_ms`);
//! - dialog identities of the A/B legs (`call_id`, `local_tag`, `remote_tag`);
//! - negotiated media endpoints per `m=` stream (address/port/transport/
//!   codecs/SRTP flag).  Raw SDP is deliberately **not** persisted, so ICE
//!   credentials / SRTP keying material never land in shared storage.
//!
//! The write path is a background publisher task (`DialogSnapshotPublisher`)
//! that reads the cached per-session snapshot every tick — the call path is
//! never blocked and no extra locking is added to SIP processing.
//!
//! Stage B (graceful drain handover) and Stage C (crash takeover execution)
//! build on this module: [`evaluate_takeover`] decides eligibility from a
//! snapshot (node dead or draining, snapshot expired, media anchored, dialog
//! legs with recoverable state present), [`TakeoverTracker`] is the
//! attempt/timeout state machine with metrics, and the execution side
//! (watcher, re-INVITE + media re-anchor executor, `node_lost` CDR) lives in
//! `dialog_takeover.rs`. See `docs/cluster-multi-node_zh.md`.

use async_trait::async_trait;
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::call::runtime::redis_resp::{Connection, RedisEndpoint, Resp};
use crate::proxy::active_call_registry::{ActiveProxyCallEntry, ActiveProxyCallRegistry};
use crate::proxy::proxy_call::sip_session::SessionSnapshot;
use rsipstack::dialog::DialogId;

/// Default seconds between local snapshot publishes (`[cluster]
/// dialog_snapshot_interval_secs`).
pub const DEFAULT_DIALOG_SNAPSHOT_INTERVAL_SECS: u64 = 10;
/// Default snapshot TTL in seconds (`[cluster] dialog_snapshot_ttl_secs`).
pub const DEFAULT_DIALOG_SNAPSHOT_TTL_SECS: u64 = 90;
/// Snapshot payload schema version (v2: per-leg recoverable dialog state,
/// `tenant_id` and `handover_requested`).
pub const DIALOG_SNAPSHOT_SCHEMA_VERSION: u32 = 2;

/// Grace beyond `expires_at_ms` before the publisher's periodic sweep removes
/// an expired snapshot by itself.  During this window the takeover watcher
/// owns expired rows: it attempts recovery or writes the `node_lost` CDR and
/// only then deletes the snapshot.  Without the grace the publisher sweep
/// could delete a dead node's rows before any takeover decision runs.
pub const SNAPSHOT_TAKEOVER_GRACE_MS: u64 = 300_000;

/// Extra Redis key-level TTL beyond the snapshot's own expiry.
const SNAPSHOT_KEY_TTL_MARGIN_MS: u64 = 120_000;
const REDIS_TIMEOUT: Duration = Duration::from_secs(2);
const SCAN_COUNT: usize = 500;
const MGET_CHUNK: usize = 256;

/// Current unix time in milliseconds.
pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// One negotiated media stream extracted from the answer SDP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaStreamSnapshot {
    /// `audio` / `video` / `application` …
    pub kind: String,
    pub port: u16,
    /// SDP transport profile, e.g. `RTP/AVP`, `RTP/SAVP`, `UDP/TLS/RTP/SAVPF`.
    pub transport: String,
    /// Connection address (`c=` media-level, falling back to session-level).
    pub address: Option<String>,
    /// Codecs (`a=rtpmap`) — static payload types are mapped to names.
    pub codecs: Vec<String>,
    /// True when the stream uses SRTP (`*SAVP*` transport or `a=crypto`).
    pub srtp: bool,
}

/// Dialog identity of one call leg.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogLegSnapshot {
    pub dialog_call_id: String,
    pub local_tag: String,
    pub remote_tag: String,
    /// `caller` (A leg) or `callee` (B leg).
    pub side: String,
    /// Full recoverable rsipstack dialog state used to restore the leg and
    /// send a media re-anchoring re-INVITE on the takeover node (Stage B/C).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<RecoverableDialogState>,
}

impl DialogLegSnapshot {
    fn from_dialog(dialog: &DialogId, side: &str) -> Self {
        Self {
            dialog_call_id: dialog.call_id.clone(),
            local_tag: dialog.local_tag.clone(),
            remote_tag: dialog.remote_tag.clone(),
            side: side.to_string(),
            recovery: None,
        }
    }
}

/// Serializable mirror of an rsipstack `DialogSnapshot` for one confirmed
/// dialog leg.  Header values are stored as raw SIP header values (without
/// the header name) so they round-trip through `typed::*::parse` without
/// depending on rsipstack serde support.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoverableDialogState {
    /// `calling` / `trying` / `early` / `wait_ack` / `confirmed` / `terminated`.
    pub state: String,
    /// `client` (UAC) or `server` (UAS).
    pub role: String,
    pub call_id: String,
    pub local_tag: String,
    pub remote_tag: String,
    pub from: String,
    pub to: String,
    pub local_cseq: u32,
    pub remote_cseq: u32,
    pub local_contact: Option<String>,
    pub remote_uri: String,
    pub remote_contact: Option<String>,
    #[serde(default)]
    pub route_set: Vec<String>,
    #[serde(default)]
    pub supports_100rel: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<RecoverableSessionId>,
}

/// RFC 7989 Session-ID state carried across dialog restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoverableSessionId {
    pub local: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
}

impl RecoverableDialogState {
    /// Capture a live rsipstack dialog snapshot.
    pub fn from_dialog_snapshot(snapshot: &rsipstack::dialog::dialog::DialogSnapshot) -> Self {
        use rsipstack::dialog::dialog::DialogSnapshotState;
        use rsipstack::transaction::key::TransactionRole;

        let state = match snapshot.state {
            DialogSnapshotState::Calling => "calling",
            DialogSnapshotState::Trying => "trying",
            DialogSnapshotState::Early => "early",
            DialogSnapshotState::WaitAck => "wait_ack",
            DialogSnapshotState::Confirmed => "confirmed",
            DialogSnapshotState::Terminated => "terminated",
        };
        let role = match snapshot.role {
            TransactionRole::Client => "client",
            TransactionRole::Server => "server",
        };
        Self {
            state: state.to_string(),
            role: role.to_string(),
            call_id: snapshot.id.call_id.clone(),
            local_tag: snapshot.id.local_tag.clone(),
            remote_tag: snapshot.id.remote_tag.clone(),
            from: snapshot.from.to_string(),
            to: snapshot.to.to_string(),
            local_cseq: snapshot.local_cseq,
            remote_cseq: snapshot.remote_cseq,
            local_contact: snapshot.local_contact.as_ref().map(|uri| uri.to_string()),
            remote_uri: snapshot.remote_uri.to_string(),
            remote_contact: snapshot
                .remote_contact
                .as_ref()
                .map(|contact| contact.value().to_string()),
            route_set: snapshot
                .route_set
                .iter()
                .map(|route| route.value().to_string())
                .collect(),
            supports_100rel: snapshot.supports_100rel,
            session_id: snapshot.session_id.as_ref().map(|sid| RecoverableSessionId {
                local: sid.local.clone(),
                remote: sid.remote.clone(),
            }),
        }
    }

    pub fn dialog_id(&self) -> DialogId {
        DialogId {
            call_id: self.call_id.clone(),
            local_tag: self.local_tag.clone(),
            remote_tag: self.remote_tag.clone(),
        }
    }

    pub fn matches_dialog(&self, dialog: &DialogId) -> bool {
        self.call_id == dialog.call_id
            && self.local_tag == dialog.local_tag
            && self.remote_tag == dialog.remote_tag
    }

    /// Rebuild an rsipstack `DialogSnapshot` ready for
    /// `DialogLayer::restore_from_snapshot`.  `local_contact_override`
    /// replaces the stored Contact with this node's contact URI so the remote
    /// peer retargets in-dialog requests here; route-set entries that pointed
    /// at the old local contact are rewritten the same way.
    pub fn to_dialog_snapshot(
        &self,
        local_contact_override: Option<&str>,
    ) -> Result<rsipstack::dialog::dialog::DialogSnapshot, String> {
        use rsipstack::dialog::dialog::{DialogSnapshot, DialogSnapshotState, SessionIdState};
        use rsipstack::sip::Uri;
        use rsipstack::sip::typed::{From as TypedFrom, Route as TypedRoute, To as TypedTo};
        use rsipstack::transaction::key::TransactionRole;

        let state = match self.state.as_str() {
            "confirmed" => DialogSnapshotState::Confirmed,
            other => return Err(format!("dialog state is not restorable: {other}")),
        };
        let role = match self.role.as_str() {
            "client" => TransactionRole::Client,
            "server" => TransactionRole::Server,
            other => return Err(format!("unknown dialog role: {other}")),
        };
        let from = TypedFrom::parse(&self.from).map_err(|e| format!("invalid From header: {e}"))?;
        let to = TypedTo::parse(&self.to).map_err(|e| format!("invalid To header: {e}"))?;
        let remote_uri =
            Uri::try_from(self.remote_uri.as_str()).map_err(|e| format!("invalid remote URI: {e}"))?;
        let old_local_contact = match self.local_contact.as_deref() {
            Some(raw) => {
                Some(Uri::try_from(raw).map_err(|e| format!("invalid local Contact: {e}"))?)
            }
            None => None,
        };
        let new_local_contact = match local_contact_override {
            Some(raw) => {
                Some(Uri::try_from(raw).map_err(|e| format!("invalid takeover Contact: {e}"))?)
            }
            None => old_local_contact.clone(),
        };
        let mut route_set = Vec::with_capacity(self.route_set.len());
        for raw in &self.route_set {
            let mut route =
                TypedRoute::parse(raw).map_err(|e| format!("invalid Route header: {e}"))?;
            if let (Some(old), Some(new)) = (&old_local_contact, &new_local_contact)
                && route.uri.host_with_port == old.host_with_port
            {
                route.uri = new.clone();
            }
            route_set.push(rsipstack::sip::Route::new(route.to_string()));
        }
        let remote_contact = self.remote_contact.as_ref().map(|raw| {
            rsipstack::sip::headers::untyped::Contact::new(raw.clone())
        });
        let session_id = self.session_id.as_ref().map(|sid| SessionIdState {
            local: sid.local.clone(),
            remote: sid.remote.clone(),
        });
        Ok(DialogSnapshot {
            state,
            role,
            id: self.dialog_id(),
            from,
            to,
            local_cseq: self.local_cseq,
            remote_cseq: self.remote_cseq,
            local_contact: new_local_contact,
            remote_uri,
            remote_contact,
            route_set,
            supports_100rel: self.supports_100rel,
            session_id,
        })
    }
}

/// Recoverable snapshot of one active call (failover Stage A).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallDialogSnapshot {
    pub version: u32,
    /// Canonical proxy session id / SIP Call-ID.
    pub call_id: String,
    /// Owning cluster node (`addr:sip_port`, or `local` in single-node mode).
    pub node_id: String,
    pub caller: String,
    pub callee: String,
    /// `inbound` / `outbound` / …
    pub direction: String,
    /// `ringing` / `talking` (active-call registry status).
    pub status: String,
    /// Session state (`initializing` / `ringing` / `active` / `ending` …) when
    /// the session snapshot was available; `unknown` otherwise.
    pub state: String,
    pub leg_count: usize,
    pub bridge_active: bool,
    /// `anchored` / `bypass` / `adaptive` / `unknown`.
    pub media_path: String,
    pub dialogs: Vec<DialogLegSnapshot>,
    pub media: Vec<MediaStreamSnapshot>,
    /// Owning tenant label (`None` = platform/shared call); restored calls
    /// keep their tenant attribution after takeover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<i64>,
    /// True when the owning node is draining and released this call for
    /// graceful cross-node takeover (Stage B).
    #[serde(default)]
    pub handover_requested: bool,
    pub started_at_ms: u64,
    pub answered_at_ms: Option<u64>,
    pub updated_at_ms: u64,
    pub expires_at_ms: u64,
}

impl CallDialogSnapshot {
    /// True once `now_ms` reached the snapshot expiry.
    pub fn is_expired(&self, now_ms: u64) -> bool {
        self.expires_at_ms <= now_ms
    }
}

/// Build a snapshot from the registry entry, the cached session snapshot (if
/// any) and the current time.
pub fn build_call_snapshot(
    node_id: &str,
    entry: &ActiveProxyCallEntry,
    session: Option<&SessionSnapshot>,
    ttl_ms: u64,
    now_ms: u64,
) -> CallDialogSnapshot {
    let mut dialogs = Vec::new();
    let mut media = Vec::new();
    let mut state = "unknown".to_string();
    let mut leg_count = 0usize;
    let mut bridge_active = false;
    let mut media_path = "unknown".to_string();

    if let Some(session) = session {
        state = session.state.to_string();
        leg_count = session.leg_count;
        bridge_active = session.bridge_active;
        media_path = session.media_path.to_string();
        let recovery_for = |dialog: &DialogId| -> Option<RecoverableDialogState> {
            session
                .dialog_states
                .iter()
                .find(|state| state.matches_dialog(dialog))
                .cloned()
        };
        if let Some(caller) = &session.caller_dialog {
            let mut leg = DialogLegSnapshot::from_dialog(caller, "caller");
            leg.recovery = recovery_for(caller);
            dialogs.push(leg);
        }
        for callee in &session.callee_dialogs {
            let mut leg = DialogLegSnapshot::from_dialog(callee, "callee");
            leg.recovery = recovery_for(callee);
            dialogs.push(leg);
        }
        if let Some(sdp) = session.answer_sdp.as_deref() {
            media = parse_sdp_media(sdp);
        }
    }

    CallDialogSnapshot {
        version: DIALOG_SNAPSHOT_SCHEMA_VERSION,
        call_id: entry.session_id.clone(),
        node_id: node_id.to_string(),
        caller: entry.caller.clone().unwrap_or_default(),
        callee: entry.callee.clone().unwrap_or_default(),
        direction: entry.direction.clone(),
        status: entry.status.to_string(),
        state,
        leg_count,
        bridge_active,
        media_path,
        dialogs,
        media,
        tenant_id: entry.tenant_id,
        handover_requested: false,
        started_at_ms: entry.started_at.timestamp_millis().max(0) as u64,
        answered_at_ms: entry
            .answered_at
            .map(|t| t.timestamp_millis().max(0) as u64),
        updated_at_ms: now_ms,
        expires_at_ms: now_ms.saturating_add(ttl_ms),
    }
}

/// Parse the minimal SDP fields needed for failover observability: `m=` port
/// and transport, `c=` address (media-level overrides session-level),
/// `a=rtpmap` codecs and SRTP indicators.  Unknown attributes are ignored;
/// malformed lines are skipped rather than failing the whole snapshot.
pub fn parse_sdp_media(sdp: &str) -> Vec<MediaStreamSnapshot> {
    struct PendingStream {
        kind: String,
        port: u16,
        transport: String,
        address: Option<String>,
        codecs: Vec<String>,
        formats: Vec<String>,
        srtp: bool,
    }

    let mut session_address: Option<String> = None;
    let mut current: Option<PendingStream> = None;
    let mut streams = Vec::new();

    let finish = |mut stream: PendingStream, session_address: &Option<String>| {
        if stream.codecs.is_empty() {
            for payload in &stream.formats {
                if let Some(name) = static_codec_name(payload) {
                    stream.codecs.push(name.to_string());
                }
            }
        }
        let address = stream.address.clone().or_else(|| session_address.clone());
        MediaStreamSnapshot {
            kind: stream.kind,
            port: stream.port,
            transport: stream.transport,
            address,
            codecs: stream.codecs,
            srtp: stream.srtp,
        }
    };

    for raw in sdp.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("m=") {
            if let Some(previous) = current.take() {
                streams.push(finish(previous, &session_address));
            }
            let mut parts = rest.split_whitespace();
            let kind = parts.next().unwrap_or_default().to_string();
            let port_text = parts.next().unwrap_or_default();
            let port = port_text
                .split('/')
                .next()
                .and_then(|p| p.parse::<u16>().ok());
            let transport = parts.next().unwrap_or_default().to_string();
            let formats: Vec<String> = parts.map(|f| f.to_string()).collect();
            if kind.is_empty() || port.is_none() {
                continue;
            }
            let srtp = transport.to_ascii_uppercase().contains("SAVP");
            current = Some(PendingStream {
                kind,
                port: port.unwrap_or_default(),
                transport,
                address: None,
                codecs: Vec::new(),
                formats,
                srtp,
            });
            continue;
        }
        if let Some(rest) = line.strip_prefix("c=") {
            let address = rest.split_whitespace().nth(2).map(|a| a.to_string());
            if let Some(stream) = current.as_mut() {
                if address.is_some() {
                    stream.address = address;
                }
            } else if address.is_some() {
                session_address = address;
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("a=rtpmap:") {
            if let Some(stream) = current.as_mut() {
                if let Some((_, codec)) = rest.split_once(' ') {
                    let codec = codec.trim();
                    if !codec.is_empty() {
                        stream.codecs.push(codec.to_string());
                    }
                }
            }
            continue;
        }
        if line.starts_with("a=crypto:") {
            if let Some(stream) = current.as_mut() {
                stream.srtp = true;
            }
        }
    }

    if let Some(previous) = current.take() {
        streams.push(finish(previous, &session_address));
    }
    streams
}

fn static_codec_name(payload: &str) -> Option<&'static str> {
    match payload {
        "0" => Some("PCMU/8000"),
        "8" => Some("PCMA/8000"),
        "9" => Some("G722/8000"),
        "18" => Some("G729/8000"),
        _ => None,
    }
}

// ── Store ───────────────────────────────────────────────────────────────────

#[derive(Debug, thiserror::Error)]
pub enum SnapshotStoreError {
    #[error("dialog snapshot store unavailable: {0}")]
    Unavailable(String),
}

/// Shared storage for cluster dialog snapshots.
#[async_trait]
pub trait DialogSnapshotStore: Send + Sync + 'static {
    /// Insert or replace the snapshot for `snapshot.call_id`.
    async fn upsert(&self, snapshot: &CallDialogSnapshot) -> Result<(), SnapshotStoreError>;

    /// Delete the snapshot only when it is still owned by `node_id`.
    /// Returns true when a row was removed.
    async fn delete_owned(&self, call_id: &str, node_id: &str) -> Result<bool, SnapshotStoreError>;

    async fn get(&self, call_id: &str) -> Result<Option<CallDialogSnapshot>, SnapshotStoreError>;

    async fn list_for_node(&self, node_id: &str) -> Result<Vec<CallDialogSnapshot>, SnapshotStoreError>;

    async fn list_all(&self) -> Result<Vec<CallDialogSnapshot>, SnapshotStoreError>;

    /// Remove snapshots whose `expires_at_ms <= now_ms`; returns removed count.
    async fn sweep_expired(&self, now_ms: u64) -> Result<usize, SnapshotStoreError>;
}

/// Disabled / single-node store.
#[derive(Debug, Default)]
pub struct NoopDialogSnapshotStore;

#[async_trait]
impl DialogSnapshotStore for NoopDialogSnapshotStore {
    async fn upsert(&self, _snapshot: &CallDialogSnapshot) -> Result<(), SnapshotStoreError> {
        Ok(())
    }

    async fn delete_owned(&self, _call_id: &str, _node_id: &str) -> Result<bool, SnapshotStoreError> {
        Ok(false)
    }

    async fn get(&self, _call_id: &str) -> Result<Option<CallDialogSnapshot>, SnapshotStoreError> {
        Ok(None)
    }

    async fn list_for_node(
        &self,
        _node_id: &str,
    ) -> Result<Vec<CallDialogSnapshot>, SnapshotStoreError> {
        Ok(Vec::new())
    }

    async fn list_all(&self) -> Result<Vec<CallDialogSnapshot>, SnapshotStoreError> {
        Ok(Vec::new())
    }

    async fn sweep_expired(&self, _now_ms: u64) -> Result<usize, SnapshotStoreError> {
        Ok(0)
    }
}

/// Process-local store (single-node deployments and unit tests).
#[derive(Debug, Default)]
pub struct MemoryDialogSnapshotStore {
    snapshots: DashMap<String, CallDialogSnapshot>,
}

impl MemoryDialogSnapshotStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.snapshots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.snapshots.is_empty()
    }
}

#[async_trait]
impl DialogSnapshotStore for MemoryDialogSnapshotStore {
    async fn upsert(&self, snapshot: &CallDialogSnapshot) -> Result<(), SnapshotStoreError> {
        self.snapshots
            .insert(snapshot.call_id.clone(), snapshot.clone());
        Ok(())
    }

    async fn delete_owned(&self, call_id: &str, node_id: &str) -> Result<bool, SnapshotStoreError> {
        let owned = self
            .snapshots
            .get(call_id)
            .map(|entry| entry.node_id == node_id)
            .unwrap_or(false);
        if !owned {
            return Ok(false);
        }
        Ok(self.snapshots.remove(call_id).is_some())
    }

    async fn get(&self, call_id: &str) -> Result<Option<CallDialogSnapshot>, SnapshotStoreError> {
        Ok(self.snapshots.get(call_id).map(|entry| entry.clone()))
    }

    async fn list_for_node(&self, node_id: &str) -> Result<Vec<CallDialogSnapshot>, SnapshotStoreError> {
        Ok(self
            .snapshots
            .iter()
            .filter(|entry| entry.value().node_id == node_id)
            .map(|entry| entry.value().clone())
            .collect())
    }

    async fn list_all(&self) -> Result<Vec<CallDialogSnapshot>, SnapshotStoreError> {
        Ok(self.snapshots.iter().map(|entry| entry.value().clone()).collect())
    }

    async fn sweep_expired(&self, now_ms: u64) -> Result<usize, SnapshotStoreError> {
        let expired: Vec<String> = self
            .snapshots
            .iter()
            .filter(|entry| entry.value().is_expired(now_ms))
            .map(|entry| entry.key().clone())
            .collect();
        let mut removed = 0usize;
        for call_id in expired {
            if self.snapshots.remove(&call_id).is_some() {
                removed += 1;
            }
        }
        Ok(removed)
    }
}

// ── Redis/Valkey backend ────────────────────────────────────────────────────

const DELETE_OWNED_SCRIPT: &str = r#"
-- rustpbx:dialog_snapshot_delete
local raw = redis.call('GET', KEYS[1])
if not raw then return 0 end
local ok, obj = pcall(cjson.decode, raw)
if not ok or type(obj) ~= 'table' or obj['node_id'] ~= ARGV[1] then return 0 end
return redis.call('DEL', KEYS[1])
"#;

const DELETE_IF_EQUAL_SCRIPT: &str = r#"
-- rustpbx:dialog_snapshot_expire
if redis.call('GET', KEYS[1]) == ARGV[1] then
    return redis.call('DEL', KEYS[1])
end
return 0
"#;

/// Redis/Valkey-backed snapshot store.
///
/// Keys are `{key_prefix}{call_id}` (prefix is normalized to end with `:`),
/// values are JSON `CallDialogSnapshot` payloads, and each key carries a
/// safety TTL (`expires_at_ms - updated_at_ms + 120s`) so a dead node's
/// snapshots disappear even if no sweeper runs.
pub struct RedisDialogSnapshotStore {
    endpoint: RedisEndpoint,
    key_prefix: String,
    conn: tokio::sync::Mutex<Option<Connection>>,
}

impl RedisDialogSnapshotStore {
    pub fn new(url: &str, key_prefix: &str) -> Result<Self, String> {
        let endpoint = RedisEndpoint::parse(url)?;
        let trimmed = key_prefix.trim();
        if trimmed.is_empty() {
            return Err("redis dialog snapshot key prefix is empty".to_string());
        }
        let key_prefix = if trimmed.ends_with(':') {
            trimmed.to_string()
        } else {
            format!("{trimmed}:")
        };
        Ok(Self {
            endpoint,
            key_prefix,
            conn: tokio::sync::Mutex::new(None),
        })
    }

    pub fn key_prefix(&self) -> &str {
        &self.key_prefix
    }

    fn key(&self, call_id: &str) -> String {
        format!("{}{}", self.key_prefix, call_id)
    }

    async fn roundtrip(&self, commands: Vec<Vec<String>>) -> Result<Vec<Resp>, String> {
        let mut guard = self.conn.lock().await;
        let attempt: Result<Vec<Resp>, String> = async {
            if guard.is_none() {
                let connect =
                    tokio::time::timeout(REDIS_TIMEOUT, Connection::connect(&self.endpoint)).await;
                match connect {
                    Ok(Ok(conn)) => *guard = Some(conn),
                    Ok(Err(e)) => return Err(format!("redis connect failed: {e}")),
                    Err(_) => return Err("redis connect timed out".to_string()),
                }
            }
            let Some(conn) = guard.as_mut() else {
                return Err("redis connection missing".to_string());
            };
            tokio::time::timeout(REDIS_TIMEOUT, conn.roundtrip(&commands))
                .await
                .map_err(|_| "redis request timed out".to_string())?
                .map_err(|e| format!("redis request failed: {e}"))
        }
        .await;
        if attempt.is_err() {
            *guard = None;
        }
        attempt
    }

    async fn scan_keys(&self) -> Result<Vec<String>, String> {
        let pattern = format!("{}*", self.key_prefix);
        let mut cursor = "0".to_string();
        let mut keys = Vec::new();
        for _ in 0..100_000 {
            let reply = self
                .roundtrip(vec![vec![
                    "SCAN".to_string(),
                    cursor.clone(),
                    "MATCH".to_string(),
                    pattern.clone(),
                    "COUNT".to_string(),
                    SCAN_COUNT.to_string(),
                ]])
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| "redis SCAN returned no reply".to_string())?;
            let Resp::Array(Some(items)) = reply else {
                return Err(format!("unexpected redis SCAN reply: {reply:?}"));
            };
            if items.len() != 2 {
                return Err("malformed redis SCAN reply".to_string());
            }
            cursor = resp_string(&items[0]).unwrap_or_default();
            if let Resp::Array(Some(batch)) = &items[1] {
                for item in batch {
                    if let Some(key) = resp_string(item) {
                        keys.push(key);
                    }
                }
            }
            if cursor == "0" {
                break;
            }
        }
        Ok(keys)
    }

    /// Pipeline `MGET` in chunks; returns `(key, raw_payload)` for hits.
    async fn mget_chunks(&self, keys: &[String]) -> Result<Vec<(String, String)>, String> {
        let mut out = Vec::new();
        for chunk in keys.chunks(MGET_CHUNK) {
            let mut command = Vec::with_capacity(chunk.len() + 1);
            command.push("MGET".to_string());
            command.extend(chunk.iter().cloned());
            let reply = self
                .roundtrip(vec![command])
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| "redis MGET returned no reply".to_string())?;
            let Resp::Array(Some(values)) = reply else {
                return Err(format!("unexpected redis MGET reply: {reply:?}"));
            };
            for (key, value) in chunk.iter().zip(values.into_iter()) {
                if let Some(raw) = resp_string(&value) {
                    out.push((key.clone(), raw));
                }
            }
        }
        Ok(out)
    }

    async fn eval_count(&self, script: &str, key: &str, arg: &str) -> Result<i64, String> {
        let reply = self
            .roundtrip(vec![vec![
                "EVAL".to_string(),
                script.to_string(),
                "1".to_string(),
                key.to_string(),
                arg.to_string(),
            ]])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| "redis EVAL returned no reply".to_string())?;
        match reply {
            Resp::Integer(value) => Ok(value),
            Resp::Error(message) => Err(format!("redis script error: {message}")),
            other => Err(format!("unexpected redis script reply: {other:?}")),
        }
    }

    async fn list_snapshots(&self, node_filter: Option<&str>) -> Result<Vec<CallDialogSnapshot>, String> {
        let keys = self.scan_keys().await?;
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let entries = self.mget_chunks(&keys).await?;
        let mut snapshots = Vec::with_capacity(entries.len());
        for (key, raw) in entries {
            match serde_json::from_str::<CallDialogSnapshot>(&raw) {
                Ok(snapshot) => {
                    if node_filter.is_none_or(|node| snapshot.node_id == node) {
                        snapshots.push(snapshot);
                    }
                }
                Err(error) => {
                    tracing::warn!(key = %key, %error, "skipping unreadable dialog snapshot payload");
                }
            }
        }
        Ok(snapshots)
    }

    #[cfg(test)]
    pub(crate) async fn purge_prefix(&self) -> Result<usize, String> {
        let keys = self.scan_keys().await?;
        let mut deleted = 0usize;
        for chunk in keys.chunks(MGET_CHUNK) {
            let mut command = Vec::with_capacity(chunk.len() + 1);
            command.push("DEL".to_string());
            command.extend(chunk.iter().cloned());
            if let Some(Resp::Integer(count)) = self.roundtrip(vec![command]).await?.into_iter().next()
                && count > 0
            {
                deleted += count as usize;
            }
        }
        Ok(deleted)
    }
}

fn resp_string(reply: &Resp) -> Option<String> {
    match reply {
        Resp::Bulk(Some(bytes)) => Some(String::from_utf8_lossy(bytes).into_owned()),
        Resp::Simple(text) => Some(text.clone()),
        Resp::Integer(value) => Some(value.to_string()),
        Resp::Bulk(None) | Resp::Array(_) | Resp::Error(_) => None,
    }
}

#[async_trait]
impl DialogSnapshotStore for RedisDialogSnapshotStore {
    async fn upsert(&self, snapshot: &CallDialogSnapshot) -> Result<(), SnapshotStoreError> {
        let payload = serde_json::to_string(snapshot)
            .map_err(|e| SnapshotStoreError::Unavailable(e.to_string()))?;
        let ttl_ms = snapshot
            .expires_at_ms
            .saturating_sub(snapshot.updated_at_ms)
            .max(1_000)
            .saturating_add(SNAPSHOT_KEY_TTL_MARGIN_MS);
        let reply = self
            .roundtrip(vec![vec![
                "SET".to_string(),
                self.key(&snapshot.call_id),
                payload,
                "PX".to_string(),
                ttl_ms.to_string(),
            ]])
            .await
            .map_err(SnapshotStoreError::Unavailable)?
            .into_iter()
            .next()
            .ok_or_else(|| SnapshotStoreError::Unavailable("redis SET returned no reply".to_string()))?;
        match reply {
            Resp::Simple(text) if text == "OK" => Ok(()),
            Resp::Error(message) => Err(SnapshotStoreError::Unavailable(format!(
                "redis SET failed: {message}"
            ))),
            other => Err(SnapshotStoreError::Unavailable(format!(
                "unexpected redis SET reply: {other:?}"
            ))),
        }
    }

    async fn delete_owned(&self, call_id: &str, node_id: &str) -> Result<bool, SnapshotStoreError> {
        let deleted = self
            .eval_count(DELETE_OWNED_SCRIPT, &self.key(call_id), node_id)
            .await
            .map_err(SnapshotStoreError::Unavailable)?;
        Ok(deleted > 0)
    }

    async fn get(&self, call_id: &str) -> Result<Option<CallDialogSnapshot>, SnapshotStoreError> {
        let reply = self
            .roundtrip(vec![vec!["GET".to_string(), self.key(call_id)]])
            .await
            .map_err(SnapshotStoreError::Unavailable)?
            .into_iter()
            .next()
            .ok_or_else(|| SnapshotStoreError::Unavailable("redis GET returned no reply".to_string()))?;
        match reply {
            Resp::Bulk(None) => Ok(None),
            Resp::Bulk(Some(bytes)) => {
                let raw = String::from_utf8_lossy(&bytes);
                serde_json::from_str::<CallDialogSnapshot>(&raw)
                    .map(Some)
                    .map_err(|e| SnapshotStoreError::Unavailable(format!("invalid snapshot payload: {e}")))
            }
            Resp::Simple(text) if text.is_empty() => Ok(None),
            Resp::Simple(text) => serde_json::from_str::<CallDialogSnapshot>(&text)
                .map(Some)
                .map_err(|e| SnapshotStoreError::Unavailable(format!("invalid snapshot payload: {e}"))),
            Resp::Error(message) => Err(SnapshotStoreError::Unavailable(format!(
                "redis GET failed: {message}"
            ))),
            other => Err(SnapshotStoreError::Unavailable(format!(
                "unexpected redis GET reply: {other:?}"
            ))),
        }
    }

    async fn list_for_node(&self, node_id: &str) -> Result<Vec<CallDialogSnapshot>, SnapshotStoreError> {
        self.list_snapshots(Some(node_id))
            .await
            .map_err(SnapshotStoreError::Unavailable)
    }

    async fn list_all(&self) -> Result<Vec<CallDialogSnapshot>, SnapshotStoreError> {
        self.list_snapshots(None)
            .await
            .map_err(SnapshotStoreError::Unavailable)
    }

    async fn sweep_expired(&self, now_ms: u64) -> Result<usize, SnapshotStoreError> {
        let keys = self
            .scan_keys()
            .await
            .map_err(SnapshotStoreError::Unavailable)?;
        if keys.is_empty() {
            return Ok(0);
        }
        let entries = self
            .mget_chunks(&keys)
            .await
            .map_err(SnapshotStoreError::Unavailable)?;
        let mut removed = 0usize;
        for (key, raw) in entries {
            match serde_json::from_str::<CallDialogSnapshot>(&raw) {
                Ok(snapshot) if snapshot.is_expired(now_ms) => {
                    let count = self
                        .eval_count(DELETE_IF_EQUAL_SCRIPT, &key, &raw)
                        .await
                        .map_err(SnapshotStoreError::Unavailable)?;
                    if count > 0 {
                        removed += 1;
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(key = %key, %error, "skipping unreadable dialog snapshot during sweep");
                }
            }
        }
        Ok(removed)
    }
}

// ── Database backend ────────────────────────────────────────────────────────

/// Database-backed snapshot store (`cluster_dialog_snapshots` table).
pub struct DbDialogSnapshotStore {
    db: sea_orm::DatabaseConnection,
}

impl DbDialogSnapshotStore {
    pub fn new(db: sea_orm::DatabaseConnection) -> Self {
        Self { db }
    }
}

fn parse_db_payload(payload: &str) -> Result<CallDialogSnapshot, SnapshotStoreError> {
    serde_json::from_str(payload)
        .map_err(|e| SnapshotStoreError::Unavailable(format!("invalid snapshot payload: {e}")))
}

#[async_trait]
impl DialogSnapshotStore for DbDialogSnapshotStore {
    async fn upsert(&self, snapshot: &CallDialogSnapshot) -> Result<(), SnapshotStoreError> {
        use crate::models::cluster_dialog_snapshot::{ActiveModel, Column, Entity};
        use sea_orm::sea_query::OnConflict;
        use sea_orm::{EntityTrait, Set};

        let payload = serde_json::to_string(snapshot)
            .map_err(|e| SnapshotStoreError::Unavailable(e.to_string()))?;
        let model = ActiveModel {
            call_id: Set(snapshot.call_id.clone()),
            node_id: Set(snapshot.node_id.clone()),
            payload: Set(payload),
            updated_at_ms: Set(snapshot.updated_at_ms as i64),
            expires_at_ms: Set(snapshot.expires_at_ms as i64),
        };
        let mut conflict = OnConflict::column(Column::CallId);
        conflict.update_columns([
            Column::NodeId,
            Column::Payload,
            Column::UpdatedAtMs,
            Column::ExpiresAtMs,
        ]);
        Entity::insert(model)
            .on_conflict(conflict.to_owned())
            .exec_without_returning(&self.db)
            .await
            .map_err(|e| SnapshotStoreError::Unavailable(e.to_string()))?;
        Ok(())
    }

    async fn delete_owned(&self, call_id: &str, node_id: &str) -> Result<bool, SnapshotStoreError> {
        use crate::models::cluster_dialog_snapshot::{Column, Entity};
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

        let result = Entity::delete_many()
            .filter(Column::CallId.eq(call_id))
            .filter(Column::NodeId.eq(node_id))
            .exec(&self.db)
            .await
            .map_err(|e| SnapshotStoreError::Unavailable(e.to_string()))?;
        Ok(result.rows_affected > 0)
    }

    async fn get(&self, call_id: &str) -> Result<Option<CallDialogSnapshot>, SnapshotStoreError> {
        use crate::models::cluster_dialog_snapshot::Entity;
        use sea_orm::EntityTrait;

        let row = Entity::find_by_id(call_id.to_string())
            .one(&self.db)
            .await
            .map_err(|e| SnapshotStoreError::Unavailable(e.to_string()))?;
        match row {
            Some(row) => parse_db_payload(&row.payload).map(Some),
            None => Ok(None),
        }
    }

    async fn list_for_node(&self, node_id: &str) -> Result<Vec<CallDialogSnapshot>, SnapshotStoreError> {
        use crate::models::cluster_dialog_snapshot::{Column, Entity};
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

        let rows = Entity::find()
            .filter(Column::NodeId.eq(node_id))
            .all(&self.db)
            .await
            .map_err(|e| SnapshotStoreError::Unavailable(e.to_string()))?;
        let mut snapshots = Vec::with_capacity(rows.len());
        for row in rows {
            match parse_db_payload(&row.payload) {
                Ok(snapshot) => snapshots.push(snapshot),
                Err(error) => {
                    tracing::warn!(call_id = %row.call_id, %error, "skipping unreadable dialog snapshot row");
                }
            }
        }
        Ok(snapshots)
    }

    async fn list_all(&self) -> Result<Vec<CallDialogSnapshot>, SnapshotStoreError> {
        use crate::models::cluster_dialog_snapshot::Entity;
        use sea_orm::EntityTrait;

        let rows = Entity::find()
            .all(&self.db)
            .await
            .map_err(|e| SnapshotStoreError::Unavailable(e.to_string()))?;
        let mut snapshots = Vec::with_capacity(rows.len());
        for row in rows {
            match parse_db_payload(&row.payload) {
                Ok(snapshot) => snapshots.push(snapshot),
                Err(error) => {
                    tracing::warn!(call_id = %row.call_id, %error, "skipping unreadable dialog snapshot row");
                }
            }
        }
        Ok(snapshots)
    }

    async fn sweep_expired(&self, now_ms: u64) -> Result<usize, SnapshotStoreError> {
        use crate::models::cluster_dialog_snapshot::{Column, Entity};
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

        let result = Entity::delete_many()
            .filter(Column::ExpiresAtMs.lte(now_ms as i64))
            .exec(&self.db)
            .await
            .map_err(|e| SnapshotStoreError::Unavailable(e.to_string()))?;
        Ok(result.rows_affected as usize)
    }
}

// ── Metrics + background publisher ──────────────────────────────────────────

/// Observability counters for snapshot publishing and takeover bookkeeping.
#[derive(Debug, Default)]
pub struct DialogSnapshotMetrics {
    upsert_ok: AtomicU64,
    upsert_failed: AtomicU64,
    local_pruned: AtomicU64,
    expired_swept: AtomicU64,
    maintenance_failed: AtomicU64,
    takeover_attempts: AtomicU64,
    takeover_succeeded: AtomicU64,
    takeover_failed: AtomicU64,
    takeover_timed_out: AtomicU64,
}

/// Serializable snapshot of [`DialogSnapshotMetrics`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogSnapshotMetricValues {
    pub upsert_ok: u64,
    pub upsert_failed: u64,
    pub local_pruned: u64,
    pub expired_swept: u64,
    pub maintenance_failed: u64,
    pub takeover_attempts: u64,
    pub takeover_succeeded: u64,
    pub takeover_failed: u64,
    pub takeover_timed_out: u64,
}

impl DialogSnapshotMetrics {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> DialogSnapshotMetricValues {
        DialogSnapshotMetricValues {
            upsert_ok: self.upsert_ok.load(Ordering::Relaxed),
            upsert_failed: self.upsert_failed.load(Ordering::Relaxed),
            local_pruned: self.local_pruned.load(Ordering::Relaxed),
            expired_swept: self.expired_swept.load(Ordering::Relaxed),
            maintenance_failed: self.maintenance_failed.load(Ordering::Relaxed),
            takeover_attempts: self.takeover_attempts.load(Ordering::Relaxed),
            takeover_succeeded: self.takeover_succeeded.load(Ordering::Relaxed),
            takeover_failed: self.takeover_failed.load(Ordering::Relaxed),
            takeover_timed_out: self.takeover_timed_out.load(Ordering::Relaxed),
        }
    }

    fn bump(counter: &AtomicU64, delta: u64) {
        counter.fetch_add(delta, Ordering::Relaxed);
    }

    fn record_upsert_ok(&self) {
        Self::bump(&self.upsert_ok, 1);
    }

    fn record_upsert_failure(&self) {
        Self::bump(&self.upsert_failed, 1);
    }

    fn record_local_pruned(&self) {
        Self::bump(&self.local_pruned, 1);
    }

    fn add_expired_swept(&self, count: u64) {
        Self::bump(&self.expired_swept, count);
    }

    pub(crate) fn record_maintenance_failure(&self) {
        Self::bump(&self.maintenance_failed, 1);
    }

    fn record_takeover_attempt(&self) {
        Self::bump(&self.takeover_attempts, 1);
    }

    fn record_takeover_success(&self) {
        Self::bump(&self.takeover_succeeded, 1);
    }

    fn record_takeover_failure(&self) {
        Self::bump(&self.takeover_failed, 1);
    }

    fn record_takeover_timeout(&self) {
        Self::bump(&self.takeover_timed_out, 1);
    }
}

/// Publish this node's live snapshots, prune rows for ended calls, and sweep
/// expired rows from dead nodes.  Never returns an error: individual failures
/// are counted in `metrics` and logged.
pub async fn publish_local_snapshots(
    store: &dyn DialogSnapshotStore,
    node_id: &str,
    ttl_ms: u64,
    registry: &ActiveProxyCallRegistry,
    metrics: &DialogSnapshotMetrics,
    now_ms: u64,
) {
    publish_local_snapshots_with_handover(
        store, node_id, ttl_ms, registry, metrics, now_ms, false,
    )
    .await;
}

/// Stage B graceful drain handover: publish every local call snapshot as an
/// immediately-expired handover request (`handover_requested = true`), so a
/// peer's watcher takes the calls over without waiting for this node to die.
pub async fn release_local_snapshots_for_takeover(
    store: &dyn DialogSnapshotStore,
    node_id: &str,
    registry: &ActiveProxyCallRegistry,
    metrics: &DialogSnapshotMetrics,
    now_ms: u64,
) {
    publish_local_snapshots_with_handover(store, node_id, 0, registry, metrics, now_ms, true).await;
}

async fn publish_local_snapshots_with_handover(
    store: &dyn DialogSnapshotStore,
    node_id: &str,
    ttl_ms: u64,
    registry: &ActiveProxyCallRegistry,
    metrics: &DialogSnapshotMetrics,
    now_ms: u64,
    handover: bool,
) {
    let mut live = HashSet::new();
    for entry in registry.list_recent(usize::MAX) {
        let session = registry
            .get_handle(&entry.session_id)
            .and_then(|handle| handle.snapshot());
        let mut snapshot = build_call_snapshot(node_id, &entry, session.as_ref(), ttl_ms, now_ms);
        if handover {
            snapshot.handover_requested = true;
            snapshot.expires_at_ms = now_ms;
        }
        live.insert(entry.session_id.clone());
        match store.upsert(&snapshot).await {
            Ok(()) => metrics.record_upsert_ok(),
            Err(error) => {
                metrics.record_upsert_failure();
                tracing::warn!(call_id = %snapshot.call_id, %error, "dialog snapshot upsert failed");
            }
        }
    }

    match store.list_for_node(node_id).await {
        Ok(existing) => {
            for snapshot in existing {
                if live.contains(&snapshot.call_id) {
                    continue;
                }
                match store.delete_owned(&snapshot.call_id, node_id).await {
                    Ok(true) => metrics.record_local_pruned(),
                    Ok(false) => {}
                    Err(error) => {
                        metrics.record_maintenance_failure();
                        tracing::warn!(call_id = %snapshot.call_id, %error, "dialog snapshot prune failed");
                    }
                }
            }
        }
        Err(error) => {
            metrics.record_maintenance_failure();
            tracing::warn!(node_id = %node_id, %error, "listing local dialog snapshots failed");
        }
    }

    if !handover {
        // Leave expired rows to the takeover watcher for `grace` ms: it
        // attempts recovery or writes the `node_lost` CDR before deleting.
        let sweep_before = now_ms.saturating_sub(SNAPSHOT_TAKEOVER_GRACE_MS);
        match store.sweep_expired(sweep_before).await {
            Ok(count) => {
                if count > 0 {
                    metrics.add_expired_swept(count as u64);
                }
            }
            Err(error) => {
                metrics.record_maintenance_failure();
                tracing::warn!(%error, "sweeping expired dialog snapshots failed");
            }
        }
    }
}

/// Background task publishing local snapshots every `interval`.
pub struct DialogSnapshotPublisher {
    cancel: tokio_util::sync::CancellationToken,
    handle: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl DialogSnapshotPublisher {
    pub fn spawn(
        store: Arc<dyn DialogSnapshotStore>,
        node_id: String,
        interval: Duration,
        ttl_ms: u64,
        registry: Arc<ActiveProxyCallRegistry>,
        metrics: Arc<DialogSnapshotMetrics>,
    ) -> Self {
        let cancel = tokio_util::sync::CancellationToken::new();
        let task_cancel = cancel.clone();
        let handle = crate::utils::spawn(async move {
            let mut tick = tokio::time::interval(interval.max(Duration::from_millis(100)));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = task_cancel.cancelled() => break,
                    _ = tick.tick() => {
                        let now_ms = now_unix_ms();
                        publish_local_snapshots(
                            store.as_ref(),
                            &node_id,
                            ttl_ms,
                            registry.as_ref(),
                            metrics.as_ref(),
                            now_ms,
                        ).await;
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

impl Drop for DialogSnapshotPublisher {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Ok(mut guard) = self.handle.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }
}

// ── Takeover eligibility + state machine (Stage C building blocks) ─────────

/// Why a snapshot is not eligible for crash takeover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeoverBlocker {
    /// Owning node is still in the live-node set.
    NodeAlive,
    /// Snapshot has not expired yet (crash not confirmed / still refreshing).
    SnapshotFresh,
    /// Media is not relayed through the PBX (`media_path != anchored`), so a
    /// new node cannot re-anchor the RTP streams.
    MediaNotRelayed,
    /// Snapshot carries no dialog leg identities to re-INVITE.
    NoRecoverableDialogs,
}

/// Result of evaluating whether a snapshot may be taken over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakeoverEligibility {
    Eligible,
    NotEligible(TakeoverBlocker),
}

/// Decide whether a snapshot is eligible for takeover.
///
/// Conservative by design: only calls whose media is anchored at the PBX and
/// that carry at least one dialog leg with recoverable dialog state qualify.
/// For crash takeover (Stage C) the owning node must be gone (snapshot
/// expired and node not in `live_nodes`); for graceful drain handover
/// (Stage B, `handover_requested`) the owning node is still alive but asked
/// a peer to take the call over.  `media_path == "adaptive"` is treated as
/// not guaranteed relayed.
pub fn evaluate_takeover(
    snapshot: &CallDialogSnapshot,
    now_ms: u64,
    live_nodes: &HashSet<String>,
) -> TakeoverEligibility {
    if !snapshot.handover_requested {
        if live_nodes.contains(&snapshot.node_id) {
            return TakeoverEligibility::NotEligible(TakeoverBlocker::NodeAlive);
        }
        if !snapshot.is_expired(now_ms) {
            return TakeoverEligibility::NotEligible(TakeoverBlocker::SnapshotFresh);
        }
    }
    if snapshot.media_path != "anchored" {
        return TakeoverEligibility::NotEligible(TakeoverBlocker::MediaNotRelayed);
    }
    if !snapshot
        .dialogs
        .iter()
        .any(|leg| leg.recovery.is_some())
    {
        return TakeoverEligibility::NotEligible(TakeoverBlocker::NoRecoverableDialogs);
    }
    TakeoverEligibility::Eligible
}

/// Phases of one takeover attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakeoverPhase {
    Pending,
    Attempting {
        started_at_ms: u64,
        deadline_ms: u64,
    },
    Succeeded {
        completed_at_ms: u64,
    },
    Failed {
        reason: String,
    },
    TimedOut {
        at_ms: u64,
    },
}

/// State machine for a single takeover attempt: Pending → Attempting →
/// Succeeded / Failed / TimedOut.  Metric counters are bumped on transitions.
#[derive(Debug, Default)]
pub struct TakeoverTracker {
    phase: TakeoverPhase,
}

impl Default for TakeoverPhase {
    fn default() -> Self {
        Self::Pending
    }
}

impl TakeoverTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn phase(&self) -> &TakeoverPhase {
        &self.phase
    }

    /// Enter `Attempting` only from `Pending` and only when eligible.
    pub fn try_begin(
        &mut self,
        eligibility: TakeoverEligibility,
        now_ms: u64,
        timeout_ms: u64,
        metrics: &DialogSnapshotMetrics,
    ) -> bool {
        if !matches!(self.phase, TakeoverPhase::Pending) {
            return false;
        }
        if !matches!(eligibility, TakeoverEligibility::Eligible) {
            return false;
        }
        self.phase = TakeoverPhase::Attempting {
            started_at_ms: now_ms,
            deadline_ms: now_ms.saturating_add(timeout_ms),
        };
        metrics.record_takeover_attempt();
        true
    }

    /// Mark the in-flight attempt as succeeded.
    pub fn complete(&mut self, now_ms: u64, metrics: &DialogSnapshotMetrics) -> bool {
        if !matches!(self.phase, TakeoverPhase::Attempting { .. }) {
            return false;
        }
        self.phase = TakeoverPhase::Succeeded {
            completed_at_ms: now_ms,
        };
        metrics.record_takeover_success();
        true
    }

    /// Mark the in-flight attempt as failed.
    pub fn fail(
        &mut self,
        reason: impl Into<String>,
        metrics: &DialogSnapshotMetrics,
    ) -> bool {
        if !matches!(self.phase, TakeoverPhase::Attempting { .. }) {
            return false;
        }
        self.phase = TakeoverPhase::Failed {
            reason: reason.into(),
        };
        metrics.record_takeover_failure();
        true
    }

    /// Advance an in-flight attempt past its deadline into `TimedOut`.
    pub fn poll_timeout(&mut self, now_ms: u64, metrics: &DialogSnapshotMetrics) -> bool {
        let TakeoverPhase::Attempting { deadline_ms, .. } = self.phase else {
            return false;
        };
        if now_ms < deadline_ms {
            return false;
        }
        self.phase = TakeoverPhase::TimedOut { at_ms: now_ms };
        metrics.record_takeover_timeout();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call::domain::{MediaPathMode, SessionState};
    use crate::call::runtime::SessionId;
    use crate::proxy::active_call_registry::ActiveProxyCallStatus;
    use crate::proxy::proxy_call::sip_session::SipSessionHandle;
    use chrono::{TimeZone, Utc};

    trait StoreResultExt<T> {
        fn snap(self) -> anyhow::Result<T>;
    }

    impl<T> StoreResultExt<T> for Result<T, SnapshotStoreError> {
        fn snap(self) -> anyhow::Result<T> {
            self.map_err(anyhow::Error::msg)
        }
    }

    fn test_entry(session_id: &str) -> ActiveProxyCallEntry {
        ActiveProxyCallEntry {
            session_id: session_id.to_string(),
            caller: Some("sip:alice@example.com".to_string()),
            callee: Some("sip:bob@example.com".to_string()),
            direction: "inbound".to_string(),
            started_at: Utc.timestamp_millis_opt(1_700_000_000_000).single().unwrap_or_default(),
            answered_at: Utc
                .timestamp_millis_opt(1_700_000_005_000)
                .single(),
            status: ActiveProxyCallStatus::Talking,
            tenant_id: None,
        }
    }

    fn test_session_snapshot() -> SessionSnapshot {
        SessionSnapshot {
            id: SessionId("sess-1".to_string()),
            state: SessionState::Active,
            leg_count: 2,
            bridge_active: true,
            media_path: MediaPathMode::Anchored,
            answer_sdp: Some(
                "v=0\r\n\
                 o=rustpbx 1 1 IN IP4 192.0.2.10\r\n\
                 s=call\r\n\
                 c=IN IP4 192.0.2.10\r\n\
                 t=0 0\r\n\
                 m=audio 49170 RTP/AVP 0 8 101\r\n\
                 a=rtpmap:0 PCMU/8000\r\n\
                 a=rtpmap:8 PCMA/8000\r\n\
                 a=rtpmap:101 telephone-event/8000\r\n"
                    .to_string(),
            ),
            callee_dialogs: vec![DialogId {
                call_id: "callee-dialog".to_string(),
                local_tag: "callee-local".to_string(),
                remote_tag: "callee-remote".to_string(),
            }],
            caller_dialog: Some(DialogId {
                call_id: "caller-dialog".to_string(),
                local_tag: "caller-local".to_string(),
                remote_tag: "caller-remote".to_string(),
            }),
            dialog_states: vec![
                sample_recovery_for("caller-dialog", "caller-local", "caller-remote", "server"),
                sample_recovery_for("callee-dialog", "callee-local", "callee-remote", "client"),
            ],
        }
    }

    fn sample_recovery_for(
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

    fn test_snapshot(call_id: &str, node_id: &str, expires_at_ms: u64) -> CallDialogSnapshot {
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
            dialogs: vec![DialogLegSnapshot {
                dialog_call_id: format!("{call_id}-dialog"),
                local_tag: "lt".to_string(),
                remote_tag: "rt".to_string(),
                side: "caller".to_string(),
                recovery: Some(sample_recovery_for(
                    &format!("{call_id}-dialog"),
                    "lt",
                    "rt",
                    "server",
                )),
            }],
            media: vec![MediaStreamSnapshot {
                kind: "audio".to_string(),
                port: 49170,
                transport: "RTP/AVP".to_string(),
                address: Some("192.0.2.10".to_string()),
                codecs: vec!["PCMU/8000".to_string()],
                srtp: false,
            }],
            tenant_id: None,
            handover_requested: false,
            started_at_ms: 1_700_000_000_000,
            answered_at_ms: Some(1_700_000_005_000),
            updated_at_ms: expires_at_ms.saturating_sub(60_000),
            expires_at_ms,
        }
    }

    async fn exercise_store_semantics(store: &dyn DialogSnapshotStore) -> anyhow::Result<()> {
        let base = 1_800_000_000_000u64;
        let first = test_snapshot("call-a", "node-a", base + 60_000);
        let second = test_snapshot("call-b", "node-b", base + 60_000);
        store.upsert(&first).await.snap()?;
        store.upsert(&second).await.snap()?;

        assert_eq!(store.get("call-a").await.snap()?, Some(first.clone()));
        assert_eq!(store.get("missing").await.snap()?, None);
        assert_eq!(store.list_all().await.snap()?.len(), 2);

        let node_a = store.list_for_node("node-a").await.snap()?;
        assert_eq!(node_a.len(), 1);
        assert_eq!(node_a[0].call_id, "call-a");

        // Wrong owner cannot delete; the real owner can.
        assert!(!store.delete_owned("call-a", "node-b").await.snap()?);
        assert!(store.get("call-a").await.snap()?.is_some());
        assert!(store.delete_owned("call-a", "node-a").await.snap()?);
        assert_eq!(store.get("call-a").await.snap()?, None);

        // Expired rows are swept, live rows survive.
        let expired = test_snapshot("call-expired", "node-c", base + 1_000);
        store.upsert(&expired).await.snap()?;
        assert_eq!(store.sweep_expired(base + 2_000).await.snap()?, 1);
        assert_eq!(store.get("call-expired").await.snap()?, None);
        assert_eq!(store.list_all().await.snap()?.len(), 1);
        assert_eq!(store.list_all().await.snap()?[0].call_id, "call-b");
        Ok(())
    }

    #[test]
    fn sdp_parser_extracts_streams_codecs_and_srtp() {
        let sdp = "v=0\r\n\
                   o=- 1 1 IN IP4 198.51.100.1\r\n\
                   s=-\r\n\
                   c=IN IP4 198.51.100.10\r\n\
                   t=0 0\r\n\
                   m=audio 40000 RTP/AVP 0 8 101\r\n\
                   a=rtpmap:0 PCMU/8000\r\n\
                   a=rtpmap:8 PCMA/8000\r\n\
                   a=rtpmap:101 telephone-event/8000\r\n\
                   m=video 40002/2 RTP/SAVP 99\r\n\
                   c=IN IP4 198.51.100.20\r\n\
                   a=rtpmap:99 H264/90000\r\n\
                   a=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:secret\r\n\
                   m=audio 9 UDP/TLS/RTP/SAVPF 111\r\n\
                   a=rtpmap:111 opus/48000/2\r\n";
        let streams = parse_sdp_media(sdp);
        assert_eq!(streams.len(), 3);

        assert_eq!(streams[0].kind, "audio");
        assert_eq!(streams[0].port, 40000);
        assert_eq!(streams[0].transport, "RTP/AVP");
        assert_eq!(streams[0].address.as_deref(), Some("198.51.100.10"));
        assert_eq!(
            streams[0].codecs,
            vec!["PCMU/8000", "PCMA/8000", "telephone-event/8000"]
        );
        assert!(!streams[0].srtp);

        assert_eq!(streams[1].kind, "video");
        assert_eq!(streams[1].port, 40002);
        assert_eq!(streams[1].transport, "RTP/SAVP");
        assert_eq!(streams[1].address.as_deref(), Some("198.51.100.20"));
        assert_eq!(streams[1].codecs, vec!["H264/90000"]);
        assert!(streams[1].srtp);

        assert_eq!(streams[2].transport, "UDP/TLS/RTP/SAVPF");
        assert_eq!(streams[2].address.as_deref(), Some("198.51.100.10"));
        assert_eq!(streams[2].codecs, vec!["opus/48000/2"]);
        assert!(streams[2].srtp);

        // Static payload types map to names when rtpmap is absent.
        let static_only = parse_sdp_media("m=audio 5000 RTP/AVP 0 8 19\r\n");
        assert_eq!(static_only.len(), 1);
        assert_eq!(static_only[0].codecs, vec!["PCMU/8000", "PCMA/8000"]);
        assert!(parse_sdp_media("not an sdp").is_empty());
    }

    #[test]
    fn build_snapshot_captures_metadata_dialogs_and_media() {
        let entry = test_entry("sess-1");
        let session = test_session_snapshot();
        let snapshot = build_call_snapshot("node-a", &entry, Some(&session), 90_000, 1_800_000_000_000);

        assert_eq!(snapshot.version, DIALOG_SNAPSHOT_SCHEMA_VERSION);
        assert_eq!(snapshot.call_id, "sess-1");
        assert_eq!(snapshot.node_id, "node-a");
        assert_eq!(snapshot.caller, "sip:alice@example.com");
        assert_eq!(snapshot.callee, "sip:bob@example.com");
        assert_eq!(snapshot.status, "talking");
        assert_eq!(snapshot.state, "active");
        assert_eq!(snapshot.leg_count, 2);
        assert!(snapshot.bridge_active);
        assert_eq!(snapshot.media_path, "anchored");
        assert_eq!(snapshot.started_at_ms, 1_700_000_000_000);
        assert_eq!(snapshot.answered_at_ms, Some(1_700_000_005_000));
        assert_eq!(snapshot.updated_at_ms, 1_800_000_000_000);
        assert_eq!(snapshot.expires_at_ms, 1_800_000_090_000);
        assert_eq!(snapshot.dialogs.len(), 2);
        assert_eq!(snapshot.dialogs[0].side, "caller");
        assert_eq!(snapshot.dialogs[0].dialog_call_id, "caller-dialog");
        assert!(snapshot.dialogs[0].recovery.is_some());
        assert_eq!(snapshot.dialogs[1].side, "callee");
        assert_eq!(snapshot.dialogs[1].dialog_call_id, "callee-dialog");
        assert!(snapshot.dialogs[1].recovery.is_some());
        assert_eq!(snapshot.tenant_id, None);
        assert!(!snapshot.handover_requested);
        assert_eq!(snapshot.media.len(), 1);
        assert_eq!(snapshot.media[0].port, 49170);
        assert_eq!(
            snapshot.media[0].codecs,
            vec!["PCMU/8000", "PCMA/8000", "telephone-event/8000"]
        );

        // Session snapshot absent: metadata-only snapshot, still publishable.
        let meta_only = build_call_snapshot("node-a", &entry, None, 90_000, 1_800_000_000_000);
        assert_eq!(meta_only.state, "unknown");
        assert_eq!(meta_only.media_path, "unknown");
        assert!(meta_only.dialogs.is_empty());
        assert!(meta_only.media.is_empty());
        assert_eq!(meta_only.expires_at_ms, 1_800_000_090_000);

        // Serialization roundtrip.
        let json = serde_json::to_string(&snapshot);
        assert!(json.is_ok());
        let Ok(json) = json else { return };
        let decoded: Result<CallDialogSnapshot, _> = serde_json::from_str(&json);
        assert_eq!(decoded.ok(), Some(snapshot));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn memory_store_roundtrip_owned_delete_and_sweep() -> anyhow::Result<()> {
        let store = MemoryDialogSnapshotStore::new();
        exercise_store_semantics(&store).await?;
        assert_eq!(store.len(), 1);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn db_store_snapshot_lifecycle() -> anyhow::Result<()> {
        use crate::models::migration::Migrator;
        use sea_orm::Database;
        use sea_orm_migration::MigratorTrait;

        let mut opts = sea_orm::ConnectOptions::new("sqlite::memory:");
        opts.max_connections(1);
        let db = Database::connect(opts).await?;
        Migrator::up(&db, None).await?;
        let store = DbDialogSnapshotStore::new(db);
        exercise_store_semantics(&store).await?;
        Ok(())
    }

    #[test]
    fn redis_snapshot_store_validates_url_and_prefix() {
        assert!(RedisDialogSnapshotStore::new("rediss://127.0.0.1:6379", "p:").is_err());
        assert!(RedisDialogSnapshotStore::new("http://127.0.0.1:6379", "p:").is_err());
        assert!(RedisDialogSnapshotStore::new("redis://127.0.0.1:6379/0", "  ").is_err());
        let Ok(store) = RedisDialogSnapshotStore::new("redis://127.0.0.1:6379/15", "test:dialog") else {
            return;
        };
        assert_eq!(store.key_prefix(), "test:dialog:");
        assert_eq!(store.key("call-1"), "test:dialog:call-1");
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires RUSTPBX_TEST_REDIS_URL pointing at a real Redis/Valkey instance"]
    async fn real_redis_dialog_snapshot_store_lifecycle() -> anyhow::Result<()> {
        let url = std::env::var("RUSTPBX_TEST_REDIS_URL")
            .map_err(|_| anyhow::anyhow!("RUSTPBX_TEST_REDIS_URL must be set"))?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let prefix = format!("rustpbx:dsnaptest:{}:{stamp}:", std::process::id());
        let store = RedisDialogSnapshotStore::new(&url, &prefix).map_err(anyhow::Error::msg)?;

        exercise_store_semantics(&store).await?;

        // Node-scoped listing across multiple owners.
        let base = 1_800_000_000_000u64;
        store
            .upsert(&test_snapshot("call-x", "node-x", base + 60_000))
            .await
            .snap()?;
        store
            .upsert(&test_snapshot("call-y", "node-y", base + 60_000))
            .await
            .snap()?;
        assert_eq!(store.list_for_node("node-x").await.snap()?.len(), 1);
        assert_eq!(store.list_for_node("node-y").await.snap()?.len(), 1);
        assert_eq!(store.list_all().await.snap()?.len(), 3);
        // delete_owned leaves other owners (and other calls) untouched.
        assert!(!store.delete_owned("call-x", "node-y").await.snap()?);
        assert!(store.delete_owned("call-x", "node-x").await.snap()?);
        assert_eq!(store.list_all().await.snap()?.len(), 2);

        let purged = store.purge_prefix().await.map_err(anyhow::Error::msg)?;
        assert!(purged >= 2, "purge should remove all test keys, removed {purged}");
        Ok(())
    }

    #[test]
    fn config_parses_cluster_dialog_snapshot_settings() -> anyhow::Result<()> {
        use crate::call::runtime::dialog_takeover::{
            DEFAULT_TAKEOVER_INTERVAL_SECS, DEFAULT_TAKEOVER_TIMEOUT_SECS,
        };
        use crate::config::ClusterConfig;

        #[derive(Deserialize)]
        struct Wrapper {
            cluster: ClusterConfig,
        }

        let defaults: Wrapper = toml::from_str(
            r#"
[cluster]
peers = [{ addr = "127.0.0.1", sip_port = 5060, ami_port = 8080 }]
"#,
        )?;
        assert_eq!(
            defaults.cluster.dialog_snapshot_interval_secs,
            DEFAULT_DIALOG_SNAPSHOT_INTERVAL_SECS
        );
        assert_eq!(
            defaults.cluster.dialog_snapshot_ttl_secs,
            DEFAULT_DIALOG_SNAPSHOT_TTL_SECS
        );
        assert!(defaults.cluster.dialog_takeover_enabled);
        assert_eq!(
            defaults.cluster.dialog_takeover_interval_secs,
            DEFAULT_TAKEOVER_INTERVAL_SECS
        );
        assert_eq!(
            defaults.cluster.dialog_takeover_timeout_secs,
            DEFAULT_TAKEOVER_TIMEOUT_SECS
        );

        let custom: Wrapper = toml::from_str(
            r#"
[cluster]
peers = [{ addr = "127.0.0.1", sip_port = 5060, ami_port = 8080 }]
dialog_snapshot_interval_secs = 0
dialog_snapshot_ttl_secs = 120
dialog_takeover_enabled = false
dialog_takeover_interval_secs = 3
dialog_takeover_timeout_secs = 5
"#,
        )?;
        assert_eq!(custom.cluster.dialog_snapshot_interval_secs, 0);
        assert_eq!(custom.cluster.dialog_snapshot_ttl_secs, 120);
        assert!(!custom.cluster.dialog_takeover_enabled);
        assert_eq!(custom.cluster.dialog_takeover_interval_secs, 3);
        assert_eq!(custom.cluster.dialog_takeover_timeout_secs, 5);
        Ok(())
    }

    #[test]
    fn evaluate_takeover_requires_dead_node_expiry_relay_and_dialogs() {
        let now = 1_800_000_100_000u64;
        let snapshot = test_snapshot("call-a", "node-a", now - 1);
        let mut live = HashSet::new();
        assert_eq!(
            evaluate_takeover(&snapshot, now, &live),
            TakeoverEligibility::Eligible
        );

        live.insert("node-a".to_string());
        assert_eq!(
            evaluate_takeover(&snapshot, now, &live),
            TakeoverEligibility::NotEligible(TakeoverBlocker::NodeAlive)
        );
        live.clear();

        let fresh = test_snapshot("call-a", "node-a", now + 1);
        assert_eq!(
            evaluate_takeover(&fresh, now, &live),
            TakeoverEligibility::NotEligible(TakeoverBlocker::SnapshotFresh)
        );

        let mut bypass = test_snapshot("call-a", "node-a", now - 1);
        bypass.media_path = "bypass".to_string();
        assert_eq!(
            evaluate_takeover(&bypass, now, &live),
            TakeoverEligibility::NotEligible(TakeoverBlocker::MediaNotRelayed)
        );
        bypass.media_path = "adaptive".to_string();
        assert_eq!(
            evaluate_takeover(&bypass, now, &live),
            TakeoverEligibility::NotEligible(TakeoverBlocker::MediaNotRelayed)
        );

        let mut no_dialogs = test_snapshot("call-a", "node-a", now - 1);
        no_dialogs.dialogs.clear();
        assert_eq!(
            evaluate_takeover(&no_dialogs, now, &live),
            TakeoverEligibility::NotEligible(TakeoverBlocker::NoRecoverableDialogs)
        );

        // Dialog legs without recoverable dialog state cannot be restored.
        let mut no_recovery = test_snapshot("call-a", "node-a", now - 1);
        no_recovery.dialogs[0].recovery = None;
        assert_eq!(
            evaluate_takeover(&no_recovery, now, &live),
            TakeoverEligibility::NotEligible(TakeoverBlocker::NoRecoverableDialogs)
        );

        // Graceful drain handover: the owning node is alive and the snapshot
        // is fresh, but `handover_requested` makes it eligible immediately.
        live.insert("node-a".to_string());
        let mut handover = test_snapshot("call-a", "node-a", now + 60_000);
        handover.handover_requested = true;
        assert_eq!(
            evaluate_takeover(&handover, now, &live),
            TakeoverEligibility::Eligible
        );
        handover.media_path = "bypass".to_string();
        assert_eq!(
            evaluate_takeover(&handover, now, &live),
            TakeoverEligibility::NotEligible(TakeoverBlocker::MediaNotRelayed)
        );
    }

    #[test]
    fn recoverable_dialog_state_roundtrips_typed_headers_and_rewrites_contact() {
        let recovery = sample_recovery_for("dlg-1", "local-tag", "remote-tag", "server");

        // Serialization roundtrip.
        let json = serde_json::to_string(&recovery);
        assert!(json.is_ok());
        let Ok(json) = json else { return };
        let decoded: Result<RecoverableDialogState, _> = serde_json::from_str(&json);
        assert_eq!(decoded.ok(), Some(recovery.clone()));

        // Conversion back to an rsipstack DialogSnapshot, overriding the
        // local Contact (and rewriting a Route pointing at the old node).
        let new_contact = "sip:pbx@198.51.100.5:5060;transport=udp";
        let restored = recovery.to_dialog_snapshot(Some(new_contact));
        assert!(restored.is_ok());
        let Ok(restored) = restored else { return };
        assert_eq!(restored.id.call_id, "dlg-1");
        assert_eq!(restored.local_cseq, 2);
        assert_eq!(restored.remote_cseq, 3);
        assert_eq!(
            restored.local_contact.as_ref().map(|u| u.to_string()),
            Some("sip:pbx@198.51.100.5:5060;transport=UDP".to_string())
        );
        assert_eq!(restored.remote_uri.to_string(), "sip:alice@192.0.2.20:5060");
        assert_eq!(
            restored
                .remote_contact
                .as_ref()
                .map(|c| c.value().to_string()),
            Some("<sip:alice@192.0.2.20:5060>".to_string())
        );
        assert_eq!(restored.route_set.len(), 1);
        let route_raw = restored.route_set[0].value().to_string();
        assert!(
            route_raw.starts_with("<sip:pbx@198.51.100.5:5060"),
            "route should be rewritten to the takeover contact: {route_raw}"
        );

        // Roundtrip the restored DialogSnapshot back into the mirror.
        let again = RecoverableDialogState::from_dialog_snapshot(&restored);
        assert_eq!(again.call_id, recovery.call_id);
        assert_eq!(again.from, recovery.from);
        assert_eq!(again.to, recovery.to);
        assert_eq!(
            again.local_contact.as_deref(),
            Some("sip:pbx@198.51.100.5:5060;transport=UDP")
        );
        assert!(again.matches_dialog(&recovery.dialog_id()));

        // Non-confirmed / malformed states are rejected, not silently restored.
        let mut pending = recovery.clone();
        pending.state = "early".to_string();
        assert!(pending.to_dialog_snapshot(None).is_err());
        let mut bad = recovery.clone();
        bad.from = "not a sip header".to_string();
        assert!(bad.to_dialog_snapshot(None).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn release_local_snapshots_marks_handover_for_peers() -> anyhow::Result<()> {
        let store = Arc::new(MemoryDialogSnapshotStore::new());
        let registry = Arc::new(ActiveProxyCallRegistry::new());
        let metrics = Arc::new(DialogSnapshotMetrics::new());

        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let handle = SipSessionHandle::new_for_test("call-live", tx);
        handle.set_snapshot_cache(test_session_snapshot());
        registry.upsert(test_entry("call-live"), handle);
        let _keep_rx = rx;

        let now = 1_800_000_000_000u64;
        release_local_snapshots_for_takeover(
            store.as_ref(),
            "node-a",
            registry.as_ref(),
            metrics.as_ref(),
            now,
        )
        .await;

        let Some(published) = store.get("call-live").await.snap()? else {
            anyhow::bail!("local call snapshot should be published");
        };
        assert!(published.handover_requested);
        assert_eq!(published.expires_at_ms, now);
        let mut live = HashSet::new();
        live.insert("node-a".to_string());
        assert_eq!(
            evaluate_takeover(&published, now, &live),
            TakeoverEligibility::Eligible
        );
        Ok(())
    }

    #[test]
    fn takeover_tracker_state_machine_and_metrics() {
        let metrics = DialogSnapshotMetrics::new();
        let mut tracker = TakeoverTracker::new();
        assert_eq!(tracker.phase(), &TakeoverPhase::Pending);

        // Not eligible: stays Pending, no counters.
        assert!(!tracker.try_begin(
            TakeoverEligibility::NotEligible(TakeoverBlocker::NodeAlive),
            1_000,
            5_000,
            &metrics,
        ));
        assert_eq!(tracker.phase(), &TakeoverPhase::Pending);
        assert_eq!(metrics.snapshot().takeover_attempts, 0);
        // Cannot complete/fail/timeout from Pending.
        assert!(!tracker.complete(1_000, &metrics));
        assert!(!tracker.fail("nope", &metrics));
        assert!(!tracker.poll_timeout(9_999, &metrics));

        // Success path.
        assert!(tracker.try_begin(TakeoverEligibility::Eligible, 1_000, 5_000, &metrics));
        assert_eq!(
            tracker.phase(),
            &TakeoverPhase::Attempting {
                started_at_ms: 1_000,
                deadline_ms: 6_000,
            }
        );
        // Double-begin rejected.
        assert!(!tracker.try_begin(TakeoverEligibility::Eligible, 1_500, 5_000, &metrics));
        assert!(tracker.complete(2_000, &metrics));
        assert_eq!(
            tracker.phase(),
            &TakeoverPhase::Succeeded {
                completed_at_ms: 2_000
            }
        );
        assert!(!tracker.complete(2_100, &metrics));
        let values = metrics.snapshot();
        assert_eq!(values.takeover_attempts, 1);
        assert_eq!(values.takeover_succeeded, 1);

        // Failure path.
        let mut failed = TakeoverTracker::new();
        assert!(failed.try_begin(TakeoverEligibility::Eligible, 1_000, 5_000, &metrics));
        assert!(failed.fail("reinvite rejected", &metrics));
        assert_eq!(
            failed.phase(),
            &TakeoverPhase::Failed {
                reason: "reinvite rejected".to_string()
            }
        );
        assert_eq!(metrics.snapshot().takeover_failed, 1);

        // Timeout path.
        let mut timed_out = TakeoverTracker::new();
        assert!(timed_out.try_begin(TakeoverEligibility::Eligible, 1_000, 5_000, &metrics));
        assert!(!timed_out.poll_timeout(5_999, &metrics));
        assert!(timed_out.poll_timeout(6_000, &metrics));
        assert_eq!(
            timed_out.phase(),
            &TakeoverPhase::TimedOut { at_ms: 6_000 }
        );
        assert!(!timed_out.complete(6_100, &metrics));
        let values = metrics.snapshot();
        assert_eq!(values.takeover_attempts, 3);
        assert_eq!(values.takeover_succeeded, 1);
        assert_eq!(values.takeover_failed, 1);
        assert_eq!(values.takeover_timed_out, 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn publish_local_snapshots_writes_prunes_and_sweeps() -> anyhow::Result<()> {
        let store = Arc::new(MemoryDialogSnapshotStore::new());
        let registry = Arc::new(ActiveProxyCallRegistry::new());
        let metrics = Arc::new(DialogSnapshotMetrics::new());

        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let handle = SipSessionHandle::new_for_test("call-live", tx);
        registry.upsert(test_entry("call-live"), handle);
        let _keep_rx = rx;

        // An expired snapshot from another node beyond the takeover grace
        // window is swept by the publish cycle.
        let now = 1_800_000_000_000u64;
        store
            .upsert(&test_snapshot(
                "dead-call",
                "node-dead",
                now - SNAPSHOT_TAKEOVER_GRACE_MS - 1,
            ))
            .await
            .snap()?;

        publish_local_snapshots(
            store.as_ref(),
            "node-a",
            90_000,
            registry.as_ref(),
            metrics.as_ref(),
            now,
        )
        .await;

        let published = store.get("call-live").await.snap()?;
        let Some(published) = published else {
            anyhow::bail!("live call snapshot should be published");
        };
        assert_eq!(published.node_id, "node-a");
        assert_eq!(published.caller, "sip:alice@example.com");
        assert_eq!(published.status, "talking");
        assert_eq!(published.expires_at_ms, now + 90_000);
        assert_eq!(store.get("dead-call").await.snap()?, None);
        let values = metrics.snapshot();
        assert_eq!(values.upsert_ok, 1);
        assert_eq!(values.expired_swept, 1);

        // Call ends: next publish cycle prunes the local row.
        registry.remove("call-live");
        publish_local_snapshots(
            store.as_ref(),
            "node-a",
            90_000,
            registry.as_ref(),
            metrics.as_ref(),
            now + 10_000,
        )
        .await;
        assert_eq!(store.get("call-live").await.snap()?, None);
        assert_eq!(metrics.snapshot().local_pruned, 1);
        Ok(())
    }
}
