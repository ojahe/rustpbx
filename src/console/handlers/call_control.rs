use crate::console::tenant::user_tenant_id;
use crate::console::{ConsoleState, middleware::AuthRequired};
use crate::proxy::active_call_registry::{ActiveProxyCallEntry, ActiveProxyCallRegistry};
use crate::proxy::proxy_call::sip_session::SessionSnapshot;
use crate::rwi::SetUserDataError;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

const DEFAULT_ACTIVE_CALL_LIMIT: usize = 50;
const MAX_ACTIVE_CALL_LIMIT: usize = 500;

pub fn urls() -> Router<Arc<ConsoleState>> {
    Router::new()
        .route("/calls/active", get(list_active_calls))
        .route("/calls/active/{session_id}", get(show_active_call))
        .route(
            "/calls/active/{session_id}/commands",
            post(dispatch_call_command),
        )
        .route(
            "/calls/active/{session_id}/userdata",
            put(set_call_userdata).get(get_call_userdata),
        )
}

pub fn api_urls() -> Router<Arc<ConsoleState>> {
    urls()
}

#[derive(Default, Deserialize)]
pub struct ActiveCallListQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum CallCommandPayload {
    Hangup {
        reason: Option<String>,
        code: Option<u16>,
        initiator: Option<String>,
    },
    #[serde(alias = "accept")]
    Accept {
        callee: Option<String>,
        sdp: Option<String>,
    },
    Transfer {
        target: String,
        #[serde(default)]
        attended: Option<bool>,
    },
    Hold {
        #[serde(default)]
        leg_id: Option<String>,
    },
    Unhold {
        #[serde(default)]
        leg_id: Option<String>,
    },
    SendDtmf {
        digits: String,
        #[serde(default)]
        leg_id: Option<String>,
    },
    Mute {
        track_id: String,
    },
    Unmute {
        track_id: String,
    },
    Play {
        source: ConsoleMediaSource,
        #[serde(default)]
        leg_id: Option<String>,
        #[serde(default)]
        interrupt_on_dtmf: bool,
        #[serde(default)]
        loop_playback: bool,
    },
    StopPlayback {
        #[serde(default)]
        leg_id: Option<String>,
    },
    StartRecording {
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        format: Option<String>,
    },
    StopRecording,
    PauseRecording,
    ResumeRecording,
    /// Explicitly start enabled inspection; idempotent when already running.
    StartQualityCheck,
    /// Explicitly stop inspection; independent of subtitle subscriptions.
    StopQualityCheck,
}

impl CallCommandPayload {
    pub fn action_name(&self) -> &'static str {
        match self {
            Self::Hangup { .. } => "hangup",
            Self::Accept { .. } => "accept",
            Self::Transfer { .. } => "transfer",
            Self::Hold { .. } => "hold",
            Self::Unhold { .. } => "unhold",
            Self::SendDtmf { .. } => "send_dtmf",
            Self::Mute { .. } => "mute",
            Self::Unmute { .. } => "unmute",
            Self::Play { .. } => "play",
            Self::StopPlayback { .. } => "stop_playback",
            Self::StartRecording { .. } => "start_recording",
            Self::StopRecording => "stop_recording",
            Self::PauseRecording => "pause_recording",
            Self::ResumeRecording => "resume_recording",
            Self::StartQualityCheck => "start_quality_check",
            Self::StopQualityCheck => "stop_quality_check",
        }
    }
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConsoleMediaSource {
    File { path: String },
    Url { url: String },
    Silence,
    Tone { frequency: u32, duration_ms: u32 },
}

/// Uniform "not found" for live call lookups/commands — callers outside the
/// owning tenant must not learn whether a session id exists.
fn call_not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "message": "Call not found" })),
    )
        .into_response()
}

/// Tenant scope of a console operator: `None` = platform tenant (may see and
/// operate every live call); `Some(tenant)` = only calls tagged with that
/// tenant. Untagged calls (config-only route / no tenant attribution) stay
/// platform-only.
fn operator_tenant_scope(user: &crate::models::user::Model) -> Option<i64> {
    let tenant = user_tenant_id(user);
    (tenant != rustpbx_tenant::PLATFORM_TENANT_ID).then_some(tenant)
}

fn call_visible(entry: Option<&ActiveProxyCallEntry>, scope: Option<i64>) -> bool {
    match scope {
        None => true,
        Some(tenant) => entry.and_then(|e| e.tenant_id) == Some(tenant),
    }
}

pub async fn list_active_calls(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    Query(query): Query<ActiveCallListQuery>,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "callcontrol", "read").await {
        return resp;
    }
    let scope = operator_tenant_scope(&user);
    list_active_calls_inner(&state, &query, scope).await
}

pub async fn show_active_call(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    AxumPath(session_id): AxumPath<String>,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "callcontrol", "read").await {
        return resp;
    }
    let scope = operator_tenant_scope(&user);
    show_active_call_inner(&state, &session_id, scope).await
}

pub async fn dispatch_call_command(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    AxumPath(session_id): AxumPath<String>,
    Json(payload): Json<CallCommandPayload>,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "callcontrol", "command").await {
        return resp;
    }
    let scope = operator_tenant_scope(&user);
    let action = payload.action_name();
    tracing::info!(
        audit_event = "call_command",
        action = action,
        session_id = %session_id,
        source = "console_api",
        operator = %user.username,
        tenant_id = user_tenant_id(&user),
        result = "received",
        "Call command received"
    );
    dispatch_call_command_inner(&state, &session_id, payload, &user.username, scope).await
}

pub async fn list_active_calls_inner(
    state: &Arc<ConsoleState>,
    query: &ActiveCallListQuery,
    scope: Option<i64>,
) -> Response {
    let limit = query
        .limit
        .unwrap_or(DEFAULT_ACTIVE_CALL_LIMIT)
        .clamp(1, MAX_ACTIVE_CALL_LIMIT);

    let mut all_entries: Vec<serde_json::Value> = Vec::new();

    if let Some(server) = state.sip_server() {
        let registry = server.active_call_registry.clone();
        let local_limit = if scope.is_some() {
            MAX_ACTIVE_CALL_LIMIT
        } else {
            limit
        };
        let entries = registry.list_recent(local_limit);
        for entry in entries {
            let session_id = entry.session_id.clone();
            all_entries.push(json!({
                "node": "local",
                "meta": entry,
                "state": snapshot_for(&registry, &session_id),
            }));
        }
    }

    #[cfg(feature = "commerce")]
    {
        let peer_limit = if scope.is_some() {
            MAX_ACTIVE_CALL_LIMIT
        } else {
            limit
        };
        let peer_entries = fetch_peer_calls(state, peer_limit).await;
        all_entries.extend(peer_entries);
    }

    if let Some(tenant) = scope {
        all_entries.retain(|item| item["meta"]["tenant_id"].as_i64() == Some(tenant));
    }

    all_entries.sort_by(|a, b| {
        let ts_a = a
            .get("meta")
            .and_then(|m| m.get("started_at"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let ts_b = b
            .get("meta")
            .and_then(|m| m.get("started_at"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        ts_b.cmp(ts_a)
    });
    all_entries.truncate(limit);

    Json(json!({ "data": all_entries })).into_response()
}

pub async fn show_active_call_inner(
    state: &Arc<ConsoleState>,
    session_id: &str,
    scope: Option<i64>,
) -> Response {
    if let Some(server) = state.sip_server() {
        let registry = server.active_call_registry.clone();

        if let Some(handle) = registry.get_handle(session_id) {
            let entry = registry.get(session_id);
            if !call_visible(entry.as_ref(), scope) {
                return call_not_found();
            }
            return Json(json!({ "data": json!({
                "node": server.cluster_self_addr.as_ref().map(|addr| addr.to_string())
                    .unwrap_or_else(|| "local".to_string()),
                "meta": entry,
                "state": handle.snapshot(),
            }) }))
            .into_response();
        }
    }

    #[cfg(feature = "commerce")]
    {
        if let Some(resp) = query_session_from_peers(state, session_id, scope).await {
            return resp;
        }
    }

    call_not_found()
}

pub async fn dispatch_call_command_inner(
    state: &Arc<ConsoleState>,
    session_id: &str,
    payload: CallCommandPayload,
    operator: &str,
    scope: Option<i64>,
) -> Response {
    let action = payload.action_name();

    if let Some(server) = state.sip_server() {
        let registry = server.active_call_registry.clone();

        if registry.get_handle(session_id).is_some() {
            if !call_visible(registry.get(session_id).as_ref(), scope) {
                tracing::info!(
                    audit_event = "call_command",
                    action = action,
                    session_id = %session_id,
                    source = "console_api",
                    operator = %operator,
                    result = "not_found",
                    "Command rejected: call not found or outside tenant scope"
                );
                return call_not_found();
            }
            use crate::call::runtime::dispatch_console_command;

            return match dispatch_console_command(&registry, session_id, payload) {
                Ok(result) => {
                    if result.success {
                        tracing::info!(
                            audit_event = "call_command",
                            action = action,
                            session_id = %session_id,
                            source = "console_api",
                            operator = %operator,
                            result = "success",
                            "Command dispatched locally"
                        );
                        let mut resp = json!({ "message": "Command dispatched" });
                        if let Some(data) = result.data {
                            resp.as_object_mut().unwrap().insert("data".into(), data);
                        }
                        Json(resp).into_response()
                    } else {
                        tracing::info!(
                            audit_event = "call_command",
                            action = action,
                            session_id = %session_id,
                            source = "console_api",
                            operator = %operator,
                            result = "failure",
                            message = %result.message.as_deref().unwrap_or(""),
                            "Command failed"
                        );
                        (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "message": result.message })),
                        )
                            .into_response()
                    }
                }
                Err(e) => {
                    tracing::info!(
                        audit_event = "call_command",
                        action = action,
                        session_id = %session_id,
                        source = "console_api",
                        operator = %operator,
                        result = "failure",
                        message = %e,
                        "Failed to deliver command"
                    );
                    (
                        StatusCode::CONFLICT,
                        Json(json!({ "message": format!("Failed to deliver command: {}", e) })),
                    )
                        .into_response()
                }
            };
        }
    }

    // 2. Cluster: locate the node hosting the session and dispatch there.
    // (Previously `#[cfg(feature = "commerce")]`-gated — owner routing is
    // required on EVERY cluster build: CC builds route console control
    // commands too. A locate failure answers 503/502, never a misleading
    // local "call not found".)
    if let Some(peers) = get_cluster_peers(state).filter(|p| !p.is_empty()) {
        if let Some(server) = state.sip_server() {
            let self_node_id = server.cluster_self_addr.as_ref().map(|a| a.to_string());
            let ami_path = get_ami_path(state);
            let client = state.http_client().clone();
            let payload_value = match serde_json::to_value(&payload) {
                Ok(v) => v,
                Err(e) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "message": format!("payload not serializable: {e}") })),
                    )
                        .into_response();
                }
            };
            let op = crate::proxy::cluster_forward::ScopedConsoleCommandOp {
                payload: payload_value,
                tenant_id: scope,
            };
            match crate::proxy::cluster_forward::routed_op_on_owner(
                &server.session_registry,
                &peers,
                self_node_id.as_deref(),
                &ami_path,
                &client,
                session_id,
                &op,
            )
            .await
            {
                crate::proxy::cluster_forward::OwnerOpOutcome::Applied(status, body) => {
                    tracing::info!(
                        audit_event = "call_command",
                        action = action,
                        session_id = %session_id,
                        source = "console_api",
                        operator = %operator,
                        result = "forwarded",
                        "Command forwarded to the owning node"
                    );
                    return (status, Json(body)).into_response();
                }
                crate::proxy::cluster_forward::OwnerOpOutcome::RegistryUnavailable(e) => {
                    tracing::warn!(
                        audit_event = "call_command",
                        action = action,
                        session_id = %session_id,
                        error = %e,
                        "call command: session registry unavailable — the call may be alive on a peer"
                    );
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({ "message": format!(
                            "session registry unavailable, cannot locate call '{session_id}': {e}"
                        ) })),
                    )
                        .into_response();
                }
                crate::proxy::cluster_forward::OwnerOpOutcome::OwnerUnreachable => {
                    tracing::warn!(
                        audit_event = "call_command",
                        action = action,
                        session_id = %session_id,
                        "call command: owner node unreachable — the call may be alive on a peer"
                    );
                    return (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({ "message": format!(
                            "owner node for call '{session_id}' is unreachable"
                        ) })),
                    )
                        .into_response();
                }
                // Owner == this node (stale record) or the call exists nowhere
                // → fall through to the local 404.
                crate::proxy::cluster_forward::OwnerOpOutcome::ApplyLocally
                | crate::proxy::cluster_forward::OwnerOpOutcome::UnknownCall => {}
            }
        }
    }

    tracing::info!(
        audit_event = "call_command",
        action = action,
        session_id = %session_id,
        source = "console_api",
        operator = %operator,
        result = "not_found",
        "Call not found locally or on peers"
    );

    (
        StatusCode::NOT_FOUND,
        Json(json!({ "message": "Call not found" })),
    )
        .into_response()
}

fn snapshot_for(
    registry: &Arc<ActiveProxyCallRegistry>,
    session_id: &str,
) -> Option<SessionSnapshot> {
    registry
        .get_handle(session_id)
        .and_then(|handle| handle.snapshot())
}

// ── Session user data ────────────────────────────────────────────────────

/// Where a userdata operation for `session_id` should execute.
enum UserdataRoute {
    /// Apply on this node (session hosted here, or clustering disabled).
    Local,
    /// A peer answered — pass its response through unchanged.
    Forwarded(Response),
    /// The session is not hosted here and its owner cannot be located or
    /// reached.  Deliberately NOT a local 404: a locate failure must not
    /// masquerade as "call not found" — the call is likely alive on a peer
    /// and the operation is retryable (502/503).
    RemoteError(Response),
}

/// Route a user-data op to the node that hosts `session_id`.
///
/// Resolution order (loop-safe — see the invariants on
/// [`crate::proxy::cluster_forward::routed_op_on_owner`]):
/// 1. Session hosted here → [`UserdataRoute::Local`].
/// 2. Cluster disabled → [`UserdataRoute::Local`] (single-node: the session
///    is always here).
/// 3. Registry resolves the owner → targeted single-cast to that node's
///    terminal `cluster/{set,get}_userdata` endpoint (those never re-resolve,
///    so a forwarded request cannot loop); fan-out stays as a bounded
///    last-resort for stale node ids.
/// 4. Registry resolves the owner to THIS node (stale record) →
///    [`UserdataRoute::Local`]; the local apply terminates with the real
///    answer (success or 404).
async fn route_userdata_to_owner(
    state: &ConsoleState,
    session_id: &str,
    payload: &serde_json::Value,
    read: bool,
    scope: Option<i64>,
) -> UserdataRoute {
    let Some(peers) = get_cluster_peers(state).filter(|p| !p.is_empty()) else {
        return UserdataRoute::Local;
    };
    let Some(server) = state.sip_server() else {
        return UserdataRoute::Local;
    };
    if server.active_call_registry.get_handle(session_id).is_some() {
        return UserdataRoute::Local;
    }

    let ami_path = get_ami_path(state);
    let client = state.http_client().clone();
    let self_node_id = server.cluster_self_addr.as_ref().map(|a| a.to_string());
    let op = crate::proxy::cluster_forward::ScopedUserdataOp {
        op: if read {
            crate::proxy::cluster_forward::UserdataOp::Get
        } else {
            crate::proxy::cluster_forward::UserdataOp::Set(payload.clone())
        },
        tenant_id: scope,
    };
    let outcome = crate::proxy::cluster_forward::routed_op_on_owner(
        &server.session_registry,
        &peers,
        self_node_id.as_deref(),
        &ami_path,
        &client,
        session_id,
        &op,
    )
    .await;

    match outcome {
        crate::proxy::cluster_forward::OwnerOpOutcome::ApplyLocally | crate::proxy::cluster_forward::OwnerOpOutcome::UnknownCall => {
            if matches!(outcome, crate::proxy::cluster_forward::OwnerOpOutcome::UnknownCall) {
                // The registry has no record.  Most often the call ended; but
                // when the owning node could not register (DB degraded) this
                // masks a live call.  Make that case visible to operators.
                tracing::warn!(
                    session_id,
                    peers = peers.len(),
                    "userdata op: session not in registry and not local — answering 404 (registry row may be missing if cluster registration degraded)"
                );
            }
            UserdataRoute::Local
        }
        crate::proxy::cluster_forward::OwnerOpOutcome::Applied(status, body) => {
            UserdataRoute::Forwarded((status, Json(body)).into_response())
        }
        crate::proxy::cluster_forward::OwnerOpOutcome::RegistryUnavailable(e) => UserdataRoute::RemoteError(
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "message": format!(
                    "session registry unavailable, cannot locate call '{session_id}': {e}"
                ) })),
            )
                .into_response(),
        ),
        crate::proxy::cluster_forward::OwnerOpOutcome::OwnerUnreachable => UserdataRoute::RemoteError(
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "message": format!(
                    "owner node for call '{session_id}' is unreachable"
                ) })),
            )
                .into_response(),
        ),
    }
}

/// Replace the whole user data object of an active call session.
///
/// Body must be a JSON object (replace-all semantics). The value is stored on
/// the RWI gateway keyed by `session_id`, attached to every subsequent
/// call-scoped RWI event under `user_data` (a `call_userdata_updated` event
/// announces the change), and persisted into the CDR `metadata["user_data"]`.
pub async fn set_call_userdata(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    AxumPath(session_id): AxumPath<String>,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "callcontrol", "command").await {
        return resp;
    }
    let scope = operator_tenant_scope(&user);
    match route_userdata_to_owner(&state, &session_id, &payload, false, scope).await {
        UserdataRoute::Forwarded(resp) | UserdataRoute::RemoteError(resp) => resp,
        UserdataRoute::Local => {
            set_call_userdata_inner(&state, &session_id, payload, &user.username, scope)
        }
    }
}

pub fn set_call_userdata_inner(
    state: &Arc<ConsoleState>,
    session_id: &str,
    payload: serde_json::Value,
    operator: &str,
    scope: Option<i64>,
) -> Response {
    let data = match payload {
        serde_json::Value::Object(map) => map,
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "message": "user data must be a JSON object" })),
            )
                .into_response();
        }
    };

    let Some(server) = state.sip_server() else {
        tracing::info!(
            audit_event = "call_userdata_update",
            session_id = %session_id,
            source = "console_api",
            operator = %operator,
            result = "not_found",
            "User data update: call not found"
        );
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "message": "Call not found" })),
        )
            .into_response();
    };
    if server.active_call_registry.get_handle(session_id).is_none()
        || !call_visible(server.active_call_registry.get(session_id).as_ref(), scope)
    {
        tracing::info!(
            audit_event = "call_userdata_update",
            session_id = %session_id,
            source = "console_api",
            operator = %operator,
            result = "not_found",
            "User data update: call not found"
        );
        return call_not_found();
    }

    let Some(ref gateway) = server.rwi_gateway else {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "message": "RWI gateway is not available" })),
        )
            .into_response();
    };

    let mut gw = gateway.write();
    match gw.set_user_data(&session_id.to_string(), data) {
        Ok(()) => {
            let stored = serde_json::Value::Object(gw.get_user_data(&session_id.to_string()));
            drop(gw);
            tracing::info!(
                audit_event = "call_userdata_update",
                session_id = %session_id,
                source = "console_api",
                operator = %operator,
                result = "success",
                "User data updated"
            );
            Json(json!({ "message": "User data updated", "data": stored })).into_response()
        }
        Err(e) => {
            drop(gw);
            let (status, message) = match e {
                SetUserDataError::SessionNotFound => {
                    (StatusCode::NOT_FOUND, "Call not found".to_string())
                }
                SetUserDataError::TooLarge { size } => (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!(
                        "User data too large: {} bytes (max {})",
                        size,
                        crate::rwi::MAX_USER_DATA_BYTES
                    ),
                ),
            };
            tracing::info!(
                audit_event = "call_userdata_update",
                session_id = %session_id,
                source = "console_api",
                operator = %operator,
                result = "failure",
                message = %message,
                "User data update rejected"
            );
            (status, Json(json!({ "message": message }))).into_response()
        }
    }
}

/// Read the whole user data object of an active call session.
pub async fn get_call_userdata(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    AxumPath(session_id): AxumPath<String>,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "callcontrol", "read").await {
        return resp;
    }
    let scope = operator_tenant_scope(&user);
    match route_userdata_to_owner(&state, &session_id, &serde_json::Value::Null, true, scope).await
    {
        UserdataRoute::Forwarded(resp) | UserdataRoute::RemoteError(resp) => resp,
        UserdataRoute::Local => get_call_userdata_local(&state, &session_id, scope),
    }
}

/// Local read path — the session is hosted on this node (or clustering is
/// disabled).
fn get_call_userdata_local(
    state: &Arc<ConsoleState>,
    session_id: &str,
    scope: Option<i64>,
) -> Response {
    let Some(server) = state.sip_server() else {
        return call_not_found();
    };
    if server
        .active_call_registry
        .get_handle(session_id)
        .is_none()
        || !call_visible(
            server.active_call_registry.get(session_id).as_ref(),
            scope,
        )
    {
        return call_not_found();
    }

    let Some(ref gateway) = server.rwi_gateway else {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "message": "RWI gateway is not available" })),
        )
            .into_response();
    };

    let data = gateway.read().get_user_data(&session_id.to_string());
    Json(json!({ "data": serde_json::Value::Object(data) })).into_response()
}

/// Cluster peers configured on this node, if clustering is enabled.
///
/// Not `commerce`-gated: session user-data forwarding must work on
/// contact-center builds, which do not enable the `commerce` feature.
fn get_cluster_peers(state: &ConsoleState) -> Option<Vec<crate::config::ClusterPeer>> {
    state
        .app_state()
        .and_then(|app| app.config().cluster.as_ref().map(|c| c.peers.clone()))
}

fn get_ami_path(state: &ConsoleState) -> String {
    state
        .app_state()
        .map(|app| {
            app.config()
                .proxy
                .ami_path
                .clone()
                .unwrap_or_else(|| crate::config::DEFAULT_AMI_PATH.to_string())
        })
        .unwrap_or_else(|| crate::config::DEFAULT_AMI_PATH.to_string())
}

#[cfg(feature = "commerce")]
async fn query_session_from_peers(
    state: &ConsoleState,
    session_id: &str,
    scope: Option<i64>,
) -> Option<Response> {
    let peers = get_cluster_peers(state)?;
    if peers.is_empty() {
        return None;
    }
    let Some(server) = state.sip_server() else {
        return None;
    };

    let ami_path = get_ami_path(state);
    let client = state.http_client().clone();
    let self_node_id = server.cluster_self_addr.as_ref().map(|a| a.to_string());

    match crate::proxy::cluster_forward::routed_op_on_owner(
        &server.session_registry,
        &peers,
        self_node_id.as_deref(),
        &ami_path,
        &client,
        session_id,
        &crate::proxy::cluster_forward::ShowSessionOp,
    )
    .await
    {
        crate::proxy::cluster_forward::OwnerOpOutcome::Applied(status, body) => {
            if let Some(tenant) = scope
                && body["data"]["meta"]["tenant_id"].as_i64() != Some(tenant)
            {
                return None;
            }
            Some((status, Json(body)).into_response())
        }
        _ => None,
    }
}

#[cfg(feature = "commerce")]
async fn fetch_peer_calls(state: &ConsoleState, limit: usize) -> Vec<serde_json::Value> {
    let peers = match get_cluster_peers(state) {
        Some(p) if !p.is_empty() => p,
        _ => return Vec::new(),
    };

    let ami_path = get_ami_path(state);
    let client = state.http_client().clone();
    let mut handles: Vec<tokio::task::JoinHandle<Vec<serde_json::Value>>> = Vec::new();

    for peer in &peers {
        let url = format!(
            "{}/cluster/list_calls?limit={}",
            crate::proxy::cluster_forward::peer_ami_base(peer, &ami_path),
            limit
        );
        let client = client.clone();
        let peer_label = format!("{}:{}", peer.addr, peer.sip_port);

        handles.push(tokio::spawn(async move {
            match crate::proxy::cluster_forward::forward_json(
                &client,
                &url,
                reqwest::Method::GET,
                None,
            )
            .await {
                Some((_, body)) => {
                    if let Some(data) = body.get("data").and_then(|d| d.as_array()) {
                        return data
                            .iter()
                            .map(|item| {
                                let mut item = item.clone();
                                if let Some(obj) = item.as_object_mut() {
                                    obj.insert(
                                        "node".to_string(),
                                        serde_json::Value::String(peer_label.clone()),
                                    );
                                }
                                item
                            })
                            .collect();
                    }
                    Vec::new()
                }
                None => Vec::new(),
            }
        }));
    }

    let mut results = Vec::new();
    for handle in handles {
        if let Ok(entries) = handle.await {
            results.extend(entries);
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::console::handlers::test_helpers::{superuser, unprivileged_user, user_in_tenant};
    use crate::proxy::active_call_registry::{ActiveProxyCallEntry, ActiveProxyCallStatus};
    use crate::proxy::proxy_call::sip_session::SipSessionHandle;
    use axum::body::to_bytes;

    /// `AppStateBuilder` writes the shared `config/trunks/trunks.generated.toml`
    /// file; serialize app builds across tests instead of racing on it.
    static APP_BUILD_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn json_body(response: Response) -> serde_json::Value {
        let bytes = match to_bytes(response.into_body(), 1024 * 1024).await {
            Ok(bytes) => bytes,
            Err(e) => panic!("read body failed: {e}"),
        };
        match serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(e) => panic!("parse body failed: {e}"),
        }
    }

    async fn build_test_state() -> (
        crate::app::AppState,
        Arc<ConsoleState>,
    ) {
        let app = match crate::app::AppStateBuilder::new()
            .with_config(crate::config::Config {
                database_url: "sqlite::memory:".into(),
                ..Default::default()
            })
            .with_skip_sip_bind()
            .build()
            .await
        {
            Ok(app) => app,
            Err(e) => panic!("app build failed: {e}"),
        };
        let state = match ConsoleState::initialize(
            app.db().clone(),
            crate::config::ConsoleConfig::default(),
            None,
        )
        .await
        {
            Ok(state) => state,
            Err(e) => panic!("console state init failed: {e}"),
        };
        state.set_sip_server(Some(app.sip_server().inner.clone()));
        (app, state)
    }

    fn data_items(body: &serde_json::Value) -> &Vec<serde_json::Value> {
        match body["data"].as_array() {
            Some(items) => items,
            None => panic!("data array missing"),
        }
    }

    fn entry(session_id: &str, tenant_id: Option<i64>) -> ActiveProxyCallEntry {
        ActiveProxyCallEntry {
            session_id: session_id.to_string(),
            caller: None,
            callee: None,
            direction: "inbound".into(),
            started_at: chrono::Utc::now(),
            answered_at: None,
            status: ActiveProxyCallStatus::Talking,
            tenant_id,
        }
    }

    #[tokio::test]
    async fn active_call_read_identifies_the_node_that_holds_the_call() {
        let _guard = APP_BUILD_LOCK.lock().await;
        let (app, state) = build_test_state().await;
        let registry = &app.sip_server().inner.active_call_registry;
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        registry.upsert(entry("owner-call", None), SipSessionHandle::new_for_test("owner-call", tx));
        let response = show_active_call_inner(&state, "owner-call", None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = json_body(response).await;
        assert_eq!(body["data"]["meta"]["session_id"], "owner-call");
        assert_eq!(body["data"]["node"], "local", "single-node owner must be explicit");
        app.token().cancel();
    }

    /// Live calls carry a tenant tag; console call control scopes list/show/
    /// command/userdata by the operator's tenant (platform sees all, a tenant
    /// operator only its own calls, cross-tenant lookups answer 404).
    #[tokio::test]
    async fn active_call_tenant_isolation_scopes_list_show_command_and_userdata() {
        let _guard = APP_BUILD_LOCK.lock().await;
        let (app, state) = build_test_state().await;
        let registry = &app.sip_server().inner.active_call_registry;
        let mut receivers = Vec::new();
        for (session_id, tenant_id) in [
            ("platform-call", None),
            ("tenant-2-call", Some(2)),
            ("tenant-3-call", Some(3)),
        ] {
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            registry.upsert(
                entry(session_id, tenant_id),
                SipSessionHandle::new_for_test(session_id, tx),
            );
            receivers.push(rx);
        }

        let list_ids = |body: &serde_json::Value| -> Vec<String> {
            let mut ids: Vec<String> = data_items(body)
                .iter()
                .filter_map(|item| item["meta"]["session_id"].as_str().map(str::to_string))
                .collect();
            ids.sort();
            ids
        };

        // Platform tenant sees every tagged and untagged call.
        let response = list_active_calls(
            State(state.clone()),
            AuthRequired(superuser()),
            Query(ActiveCallListQuery::default()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = json_body(response).await;
        assert_eq!(list_ids(&body), vec!["platform-call", "tenant-2-call", "tenant-3-call"]);
        let platform_meta = match data_items(&body)
            .iter()
            .find(|item| item["meta"]["session_id"] == "tenant-2-call")
        {
            Some(item) => item,
            None => panic!("tenant-2-call missing from platform list"),
        };
        assert_eq!(platform_meta["meta"]["tenant_id"], 2, "tenant label is exposed in the meta");

        // Tenant 2 operator only lists its own call (superuser in tenant 2 so
        // the RBAC permission check passes and the tenant filter is what bites).
        let tenant2 = user_in_tenant(21, 2, true);
        let response = list_active_calls(
            State(state.clone()),
            AuthRequired(tenant2.clone()),
            Query(ActiveCallListQuery::default()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(list_ids(&json_body(response).await), vec!["tenant-2-call"]);

        // Own call is readable; other-tenant and untagged platform calls are
        // indistinguishable from a missing call (404).
        let response = show_active_call(
            State(state.clone()),
            AuthRequired(tenant2.clone()),
            AxumPath("tenant-2-call".into()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(json_body(response).await["data"]["meta"]["tenant_id"], 2);
        for hidden in ["tenant-3-call", "platform-call", "missing-call"] {
            let response = show_active_call(
                State(state.clone()),
                AuthRequired(tenant2.clone()),
                AxumPath(hidden.into()),
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{hidden} must be hidden");
        }

        // Commands: cross-tenant rejected with 404, own call accepted.
        let hangup = CallCommandPayload::Hangup { reason: None, code: None, initiator: None };
        let response = dispatch_call_command(
            State(state.clone()),
            AuthRequired(tenant2.clone()),
            AxumPath("tenant-3-call".into()),
            Json(hangup.clone()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let response = dispatch_call_command(
            State(state.clone()),
            AuthRequired(tenant2.clone()),
            AxumPath("tenant-2-call".into()),
            Json(hangup),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        // Userdata: cross-tenant 404 before the RWI gateway is consulted; own
        // call reaches the gateway check (409 when no gateway is configured).
        let response = get_call_userdata(
            State(state.clone()),
            AuthRequired(tenant2.clone()),
            AxumPath("tenant-3-call".into()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let response = set_call_userdata(
            State(state.clone()),
            AuthRequired(tenant2.clone()),
            AxumPath("tenant-3-call".into()),
            Json(json!({"tenant": "other"})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let response = get_call_userdata(
            State(state.clone()),
            AuthRequired(tenant2),
            AxumPath("tenant-2-call".into()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);

        // RBAC still gates operators without callcontrol permissions.
        let response = list_active_calls(
            State(state.clone()),
            AuthRequired(unprivileged_user()),
            Query(ActiveCallListQuery::default()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        drop(receivers);
        app.token().cancel();
    }
}
