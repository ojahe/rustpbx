use crate::{
    amd,
    auth::Tenant,
    config::CampaignConfig,
    error::{ApiError, ApiResult, JsonBody},
    ftp,
    models::{
        AddDncRequest, AmdReportRequest, Campaign, CreateCampaignRequest, CreateFlowRequest,
        CreateScriptRequest, CreateVersionRequest, FailureWebhookRequest, Flow, FlowVersion,
        ForkFlowRequest, ForkRequest, ForkSource, FtpImportRequest, QaRules, RollbackFlowRequest,
        Script, ScriptVersion, SimulateFlowRequest, TargetInput, UpdateQaRulesRequest,
        encode_json, now_ms, require_name, validate_flow_content, validate_phone,
        validate_script_content, validate_targets,
    },
    pacing, repository as repo, service,
    state::CampaignState,
    summary,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{
        IntoResponse, Response,
        sse::{Event, Sse},
    },
    routing::{delete, get, post},
};
use futures::stream;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{convert::Infallible, time::Duration};
use tracing::warn;
use uuid::Uuid;

pub fn router(config: CampaignConfig) -> Router {
    let state = match CampaignState::new(config) {
        Ok(state) => state,
        Err(error) => {
            let message = error.to_string();
            tracing::error!(%message, "campaign state initialization failed");
            return Router::new().fallback(move || {
                let message = message.clone();
                async move {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({
                            "error": {
                                "code": "campaign_unavailable",
                                "message": message,
                            }
                        })),
                    )
                        .into_response()
                }
            });
        }
    };

    router_with_state(state)
}

/// Build the campaign router around an existing state. Useful when the caller
/// already holds a [`CampaignState`] (for example to seed data or share an
/// in-memory database in tests).
pub fn router_with_state(state: CampaignState) -> Router {
    let internal = Router::new()
        .route("/internal/health", get(health))
        .route("/internal/failure-webhook", post(failure_webhook));

    let protected = Router::new()
        .route("/scripts", post(create_script).get(list_scripts))
        .route("/scripts/{id}", get(get_script))
        .route(
            "/scripts/{id}/versions",
            post(create_script_version).get(list_script_versions),
        )
        .route("/scripts/{id}/fork", post(fork_script))
        .route("/templates/scripts", get(template_scripts))
        .route("/flows", post(create_flow).get(list_flows))
        .route("/flows/{id}", get(get_flow))
        .route(
            "/flows/{id}/versions",
            post(create_flow_version).get(list_flow_versions),
        )
        .route("/flows/{id}/simulate", post(simulate_flow))
        .route("/flows/{id}/rollback", post(rollback_flow))
        .route("/flows/{id}/fork", post(fork_flow))
        .route("/templates/flows", get(template_flows))
        .route("/campaigns", post(create_campaign).get(list_campaigns))
        .route("/campaigns/{id}", get(get_campaign))
        .route(
            "/campaigns/{id}/targets",
            post(import_targets).get(list_targets),
        )
        .route("/campaigns/{id}/targets/csv", post(import_targets_csv))
        .route("/campaigns/{id}/targets/ftp", post(import_targets_ftp))
        .route(
            "/campaigns/{id}/targets/{phone}",
            delete(remove_target_data),
        )
        .route(
            "/campaigns/{id}/targets/{target_id}/dial",
            post(dial_preview_target),
        )
        .route("/campaigns/{id}/timeseries", get(campaign_timeseries))
        .route("/campaigns/{id}/data", delete(delete_data_range))
        .route("/campaigns/{id}/export", get(export_campaign_data))
        .route("/campaigns/{id}/frequency", get(campaign_frequency))
        .route("/campaigns/{id}/pacing", get(campaign_pacing))
        .route("/campaigns/{id}/alerts", get(campaign_alerts))
        .route("/campaigns/{id}/overview", get(campaign_overview))
        .route(
            "/campaigns/{id}/calibration",
            get(calibration_report).post(run_calibration),
        )
        .route(
            "/campaigns/{id}/calibration/history",
            get(calibration_history),
        )
        .route("/campaigns/{id}/calls/{call_id}/amd", post(report_call_amd))
        .route(
            "/campaigns/{id}/calls/{call_id}/summary",
            get(get_call_summary).post(generate_call_summary),
        )
        .route(
            "/campaigns/{id}/calls/{call_id}/recordings",
            get(list_call_recordings),
        )
        .route(
            "/campaigns/{id}/qa-rules",
            get(get_qa_rules).put(update_qa_rules),
        )
        .route("/campaigns/{id}/summaries", get(list_summaries))
        .route("/campaigns/{id}/start", post(start_campaign))
        .route("/campaigns/{id}/pause", post(pause_campaign))
        .route("/campaigns/{id}/resume", post(resume_campaign))
        .route("/campaigns/{id}/cancel", post(cancel_campaign))
        .route("/campaigns/{id}/calls", get(list_calls))
        .route("/campaigns/{id}/events", get(list_events))
        .route("/campaigns/{id}/events/stream", get(stream_events))
        .route("/campaigns/{id}/stats", get(campaign_stats))
        .route("/dnc", post(add_dnc).get(list_dnc))
        .route("/dnc/{phone}", delete(remove_dnc))
        .merge(crate::admin::routes())
        .merge(crate::billing::routes())
        .merge(crate::mcp::routes())
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::auth::authz_middleware,
        ));

    Router::new()
        .route("/dashboard", get(dashboard_page))
        .merge(internal)
        .merge(protected)
        .with_state(state)
}

async fn dashboard_page() -> impl IntoResponse {
    axum::response::Html(crate::dashboard::HTML)
}

async fn health(State(state): State<CampaignState>, headers: HeaderMap) -> ApiResult<Response> {
    require_internal_token(&state, &headers)?;
    state.ensure_migrated().await?;
    Ok(Json(json!({
        "status": "ok",
        "bootstrap_tokens": state.config.bootstrap_tokens.len(),
        "database": state.config.database_url,
    }))
    .into_response())
}

/// Internal failure callback from an upstream system. Authenticated by the
/// internal token only; tenant is resolved from the call row, never from the
/// request body. Duplicate (call, event, external_id) deliveries are ignored.
async fn failure_webhook(
    State(state): State<CampaignState>,
    headers: HeaderMap,
    JsonBody(req): JsonBody<FailureWebhookRequest>,
) -> ApiResult<Response> {
    require_internal_token(&state, &headers)?;
    ready(&state).await?;
    require_name(&req.call_id)?;
    require_name(&req.event_type)?;
    require_name(&req.external_id)?;

    let (tenant_id, call_id) = repo::find_call_by_any_id(&state.pool, &req.call_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let payload = encode_json(&req.payload)?;
    let inserted = repo::insert_webhook_event(
        &state.pool,
        tenant_id,
        &call_id,
        &req.event_type,
        &req.external_id,
        &payload,
    )
    .await?;

    if inserted {
        // First delivery of this failure transitions the call to failed.
        // Retries with the same key remain idempotent and do not re-apply.
        repo::mark_call_failed(&state.pool, tenant_id, &call_id, &req.event_type).await?;
    }
    Ok(Json(json!({ "recorded": inserted })).into_response())
}

fn require_internal_token(state: &CampaignState, headers: &HeaderMap) -> ApiResult<()> {
    let provided = headers
        .get("x-campaign-internal-token")
        .and_then(|value| value.to_str().ok())
        .ok_or(ApiError::Unauthorized)?;
    if provided != state.config.internal_token {
        return Err(ApiError::Unauthorized);
    }
    Ok(())
}

async fn ready(state: &CampaignState) -> ApiResult<()> {
    state.ensure_migrated().await
}

fn new_id() -> String {
    Uuid::new_v4().to_string()
}

async fn create_script(
    State(state): State<CampaignState>,
    tenant: Tenant,
    JsonBody(req): JsonBody<CreateScriptRequest>,
) -> ApiResult<Response> {
    ready(&state).await?;
    require_name(&req.name)?;
    validate_script_content(&req.content)?;
    let content_json = encode_json(&req.content)?;
    let now = now_ms();
    let script_id = new_id();
    let script = Script {
        tenant_id: tenant.0,
        id: script_id.clone(),
        name: req.name,
        description: req.description,
        status: "active".to_string(),
        created_at: now,
        updated_at: now,
    };
    let version = ScriptVersion {
        tenant_id: tenant.0,
        id: new_id(),
        script_id: script_id.clone(),
        version: 1,
        source_tenant_id: None,
        source_version_id: None,
        content_json,
        created_at: now,
    };
    repo::insert_script(&state.pool, tenant.0, &script, &version).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": script_id, "version": 1 })),
    )
        .into_response())
}

async fn list_scripts(State(state): State<CampaignState>, tenant: Tenant) -> ApiResult<Response> {
    ready(&state).await?;
    Ok(Json(repo::list_scripts(&state.pool, tenant.0).await?).into_response())
}

async fn get_script(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let script = repo::get_script(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let versions = repo::list_script_versions(&state.pool, tenant.0, &id).await?;
    Ok(Json(json!({ "script": script, "versions": versions })).into_response())
}

async fn create_script_version(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    JsonBody(req): JsonBody<CreateVersionRequest>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_script(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    validate_script_content(&req.content)?;
    let content_json = encode_json(&req.content)?;
    let version = repo::next_script_version(&state.pool, tenant.0, &id).await?;
    let record = ScriptVersion {
        tenant_id: tenant.0,
        id: new_id(),
        script_id: id,
        version,
        source_tenant_id: None,
        source_version_id: None,
        content_json,
        created_at: now_ms(),
    };
    repo::insert_script_version(&state.pool, tenant.0, &record).await?;
    Ok((StatusCode::CREATED, Json(json!({ "version": version }))).into_response())
}

async fn list_script_versions(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_script(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(repo::list_script_versions(&state.pool, tenant.0, &id).await?).into_response())
}

async fn fork_script(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    JsonBody(req): JsonBody<ForkRequest>,
) -> ApiResult<Response> {
    ready(&state).await?;
    require_name(&req.name)?;
    let source_tenant_id = match req.source {
        ForkSource::Platform => 1,
        ForkSource::Tenant => tenant.0,
    };
    let source_script = repo::get_script(&state.pool, source_tenant_id, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let source_version = match req.source_version {
        Some(version) => repo::get_script_version(&state.pool, source_tenant_id, &id, version)
            .await?
            .ok_or(ApiError::NotFound)?,
        None => repo::latest_script_version(&state.pool, source_tenant_id, &id)
            .await?
            .ok_or(ApiError::NotFound)?,
    };

    let now = now_ms();
    let new_script_id = new_id();
    let script = Script {
        tenant_id: tenant.0,
        id: new_script_id.clone(),
        name: req.name,
        description: source_script.description,
        status: "active".to_string(),
        created_at: now,
        updated_at: now,
    };
    let version = ScriptVersion {
        tenant_id: tenant.0,
        id: new_id(),
        script_id: new_script_id.clone(),
        version: 1,
        source_tenant_id: Some(source_tenant_id),
        source_version_id: Some(source_version.id),
        content_json: source_version.content_json,
        created_at: now,
    };
    repo::insert_script(&state.pool, tenant.0, &script, &version).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": new_script_id, "version": 1 })),
    )
        .into_response())
}

async fn template_scripts(State(state): State<CampaignState>) -> ApiResult<Response> {
    ready(&state).await?;
    Ok(Json(repo::list_scripts(&state.pool, 1).await?).into_response())
}

async fn create_flow(
    State(state): State<CampaignState>,
    tenant: Tenant,
    JsonBody(req): JsonBody<CreateFlowRequest>,
) -> ApiResult<Response> {
    ready(&state).await?;
    require_name(&req.name)?;
    validate_flow_content(&req.content)?;
    let content_json = encode_json(&req.content)?;
    let now = now_ms();
    let flow_id = new_id();
    let flow = Flow {
        tenant_id: tenant.0,
        id: flow_id.clone(),
        name: req.name,
        description: req.description,
        status: "active".to_string(),
        created_at: now,
        updated_at: now,
    };
    let version = FlowVersion {
        tenant_id: tenant.0,
        id: new_id(),
        flow_id: flow_id.clone(),
        version: 1,
        source_tenant_id: None,
        source_version_id: None,
        content_json,
        created_at: now,
    };
    repo::insert_flow(&state.pool, tenant.0, &flow, &version).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": flow_id, "version": 1 })),
    )
        .into_response())
}

async fn list_flows(State(state): State<CampaignState>, tenant: Tenant) -> ApiResult<Response> {
    ready(&state).await?;
    Ok(Json(repo::list_flows(&state.pool, tenant.0).await?).into_response())
}

async fn get_flow(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let flow = repo::get_flow(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let versions = repo::list_flow_versions(&state.pool, tenant.0, &id).await?;
    Ok(Json(json!({ "flow": flow, "versions": versions })).into_response())
}

async fn create_flow_version(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    JsonBody(req): JsonBody<CreateVersionRequest>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_flow(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    validate_flow_content(&req.content)?;
    let content_json = encode_json(&req.content)?;
    let version = repo::next_flow_version(&state.pool, tenant.0, &id).await?;
    let record = FlowVersion {
        tenant_id: tenant.0,
        id: new_id(),
        flow_id: id,
        version,
        source_tenant_id: None,
        source_version_id: None,
        content_json,
        created_at: now_ms(),
    };
    repo::insert_flow_version(&state.pool, tenant.0, &record).await?;
    Ok((StatusCode::CREATED, Json(json!({ "version": version }))).into_response())
}

async fn simulate_flow(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    JsonBody(req): JsonBody<SimulateFlowRequest>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let version = match req.version {
        Some(version) => repo::get_flow_version(&state.pool, tenant.0, &id, version).await?,
        None => repo::latest_flow_version(&state.pool, tenant.0, &id).await?,
    }
    .ok_or(ApiError::NotFound)?;
    if let Some(simulated_now_ms) = req.simulated_now_ms
        && simulated_now_ms < 0
    {
        return Err(ApiError::BadRequest(
            "simulated_now_ms must not be negative".to_string(),
        ));
    }
    let visited = crate::compile::simulate_flow_at(
        &version.content_json,
        &req.vars,
        &req.intents,
        req.simulated_now_ms,
    )?;
    Ok(Json(json!({
        "flow_id": id,
        "version": version.version,
        "visited": visited,
    }))
    .into_response())
}

/// Roll back a flow by copying the selected version's content into a new
/// immutable version (history is append-only; existing versions never change).
async fn rollback_flow(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    JsonBody(req): JsonBody<RollbackFlowRequest>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_flow(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if req.to_version <= 0 {
        return Err(ApiError::BadRequest(
            "to_version must be positive".to_string(),
        ));
    }
    let source = repo::get_flow_version(&state.pool, tenant.0, &id, req.to_version)
        .await?
        .ok_or(ApiError::NotFound)?;
    let version = repo::next_flow_version(&state.pool, tenant.0, &id).await?;
    let record = FlowVersion {
        tenant_id: tenant.0,
        id: new_id(),
        flow_id: id,
        version,
        source_tenant_id: None,
        source_version_id: Some(source.id),
        content_json: source.content_json,
        created_at: now_ms(),
    };
    repo::insert_flow_version(&state.pool, tenant.0, &record).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "version": version, "rolled_back_to": req.to_version })),
    )
        .into_response())
}

async fn list_flow_versions(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_flow(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(repo::list_flow_versions(&state.pool, tenant.0, &id).await?).into_response())
}

async fn fork_flow(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    JsonBody(req): JsonBody<ForkFlowRequest>,
) -> ApiResult<Response> {
    ready(&state).await?;
    require_name(&req.name)?;
    let source_tenant_id = match req.source {
        ForkSource::Platform => 1,
        ForkSource::Tenant => tenant.0,
    };
    let source_flow = repo::get_flow(&state.pool, source_tenant_id, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let source_version = match req.source_version {
        Some(version) => repo::get_flow_version(&state.pool, source_tenant_id, &id, version)
            .await?
            .ok_or(ApiError::NotFound)?,
        None => repo::latest_flow_version(&state.pool, source_tenant_id, &id)
            .await?
            .ok_or(ApiError::NotFound)?,
    };

    let now = now_ms();
    let new_flow_id = new_id();
    let flow = Flow {
        tenant_id: tenant.0,
        id: new_flow_id.clone(),
        name: req.name,
        description: source_flow.description,
        status: "active".to_string(),
        created_at: now,
        updated_at: now,
    };
    let version = FlowVersion {
        tenant_id: tenant.0,
        id: new_id(),
        flow_id: new_flow_id.clone(),
        version: 1,
        source_tenant_id: Some(source_tenant_id),
        source_version_id: Some(source_version.id),
        content_json: source_version.content_json,
        created_at: now,
    };
    repo::insert_flow(&state.pool, tenant.0, &flow, &version).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": new_flow_id, "version": 1 })),
    )
        .into_response())
}

async fn template_flows(State(state): State<CampaignState>) -> ApiResult<Response> {
    ready(&state).await?;
    Ok(Json(repo::list_flows(&state.pool, 1).await?).into_response())
}

async fn create_campaign(
    State(state): State<CampaignState>,
    tenant: Tenant,
    JsonBody(req): JsonBody<CreateCampaignRequest>,
) -> ApiResult<Response> {
    ready(&state).await?;
    require_name(&req.name)?;
    repo::get_script_version_record(&state.pool, tenant.0, &req.script_version_id)
        .await?
        .ok_or_else(|| ApiError::BadRequest("script_version_id not found in tenant".to_string()))?;
    if let Some(flow_version_id) = &req.flow_version_id {
        repo::get_flow_version_record(&state.pool, tenant.0, flow_version_id)
            .await?
            .ok_or_else(|| {
                ApiError::BadRequest("flow_version_id not found in tenant".to_string())
            })?;
    }
    let ring_timeout_secs = req.ring_timeout_secs.unwrap_or(30);
    let max_concurrent = req.max_concurrent.unwrap_or(1);
    let max_attempts = req.max_attempts.unwrap_or(1);
    let retry_delay_secs = req.retry_delay_secs.unwrap_or(300);
    if ring_timeout_secs <= 0 {
        return Err(ApiError::BadRequest(
            "ring_timeout_secs must be greater than zero".to_string(),
        ));
    }
    if max_concurrent <= 0 {
        return Err(ApiError::BadRequest(
            "max_concurrent must be greater than zero".to_string(),
        ));
    }
    if max_attempts <= 0 {
        return Err(ApiError::BadRequest(
            "max_attempts must be greater than zero".to_string(),
        ));
    }
    if retry_delay_secs <= 0 {
        return Err(ApiError::BadRequest(
            "retry_delay_secs must be greater than zero".to_string(),
        ));
    }
    let call_window_json = match req.call_window {
        Some(window) => {
            window.validate()?;
            Some(encode_json(&serde_json::to_value(window).map_err(
                |e| ApiError::BadRequest(format!("invalid call_window: {e}")),
            )?)?)
        }
        None => None,
    };
    let consent_notice = req
        .consent_notice
        .map(|notice| notice.trim().to_string())
        .filter(|notice| !notice.is_empty());
    let max_calls_per_minute = req.max_calls_per_minute;
    if let Some(limit) = max_calls_per_minute
        && limit <= 0
    {
        return Err(ApiError::BadRequest(
            "max_calls_per_minute must be greater than zero".to_string(),
        ));
    }
    let mut caller_id = req.caller_id;
    if let Some(value) = caller_id.as_mut() {
        *value = value.trim().to_string();
        if value.is_empty()
            || value
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control())
        {
            return Err(ApiError::BadRequest(
                "caller_id must be a non-empty number without whitespace".to_string(),
            ));
        }
        if !state.config.allowed_caller_ids.is_empty()
            && !state
                .config
                .allowed_caller_ids
                .iter()
                .any(|allowed| allowed == value)
        {
            return Err(ApiError::BadRequest(format!(
                "caller_id `{value}` is not allowed"
            )));
        }
    }
    let contact_cooldown_secs = req.contact_cooldown_secs.unwrap_or(0);
    if contact_cooldown_secs < 0 {
        return Err(ApiError::BadRequest(
            "contact_cooldown_secs must not be negative".to_string(),
        ));
    }
    let retention_days = req.retention_days.unwrap_or(0);
    if retention_days < 0 {
        return Err(ApiError::BadRequest(
            "retention_days must not be negative".to_string(),
        ));
    }
    let dial_mode_raw = req
        .dial_mode
        .unwrap_or_else(|| crate::models::DialMode::Progressive.as_str().to_string());
    let dial_mode = crate::models::DialMode::parse(&dial_mode_raw).ok_or_else(|| {
        ApiError::BadRequest(format!("unsupported dial_mode: {dial_mode_raw}"))
    })?;
    if !state
        .config
        .enabled_dial_modes
        .iter()
        .any(|enabled| enabled == dial_mode.as_str())
    {
        return Err(ApiError::BadRequest(format!(
            "dial_mode `{}` is not enabled",
            dial_mode.as_str()
        )));
    }
    let dial_mode = dial_mode.as_str().to_string();
    let predictive_max_factor = req.predictive_max_factor.unwrap_or(2);
    if !(1..=5).contains(&predictive_max_factor) {
        return Err(ApiError::BadRequest(
            "predictive_max_factor must be between 1 and 5".to_string(),
        ));
    }
    let pacing_window_secs = req.pacing_window_secs.unwrap_or(300);
    if pacing_window_secs <= 0 {
        return Err(ApiError::BadRequest(
            "pacing_window_secs must be greater than zero".to_string(),
        ));
    }
    let abandon_window_secs = req.abandon_window_secs.unwrap_or(1800);
    if abandon_window_secs <= 0 {
        return Err(ApiError::BadRequest(
            "abandon_window_secs must be greater than zero".to_string(),
        ));
    }
    let max_abandon_rate_pct = req.max_abandon_rate_pct.unwrap_or(3);
    if !(0..=100).contains(&max_abandon_rate_pct) {
        return Err(ApiError::BadRequest(
            "max_abandon_rate_pct must be between 0 and 100".to_string(),
        ));
    }
    let amd_enabled = i64::from(req.amd_enabled.unwrap_or(true));
    let voicemail_drop = req
        .voicemail_drop
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let summary_enabled = i64::from(req.summary_enabled.unwrap_or(true));
    let qa_rules = req
        .qa_rules
        .unwrap_or_default()
        .normalize_and_validate()?;
    let qa_rules_json = qa_rules.to_json();
    let recording_retention_days = req.recording_retention_days.unwrap_or(0);
    if recording_retention_days < 0 {
        return Err(ApiError::BadRequest(
            "recording_retention_days must not be negative".to_string(),
        ));
    }
    let mut variant_b_script_version_id = None;
    let mut variant_b_flow_version_id = None;
    let mut variant_b_weight = 0i64;
    if let Some(variant) = &req.variant_b {
        if !(1..=99).contains(&variant.weight) {
            return Err(ApiError::BadRequest(
                "variant_b.weight must be between 1 and 99".to_string(),
            ));
        }
        repo::get_script_version_record(&state.pool, tenant.0, &variant.script_version_id)
            .await?
            .ok_or_else(|| {
                ApiError::BadRequest("variant_b.script_version_id not found in tenant".to_string())
            })?;
        if let Some(flow_version_id) = &variant.flow_version_id {
            repo::get_flow_version_record(&state.pool, tenant.0, flow_version_id)
                .await?
                .ok_or_else(|| {
                    ApiError::BadRequest(
                        "variant_b.flow_version_id not found in tenant".to_string(),
                    )
                })?;
        }
        variant_b_script_version_id = Some(variant.script_version_id.clone());
        variant_b_flow_version_id = variant.flow_version_id.clone();
        variant_b_weight = variant.weight;
    }

    let now = now_ms();
    if let Some(start_at) = req.start_at
        && start_at <= now
    {
        return Err(ApiError::BadRequest(
            "start_at must be a future unix timestamp in milliseconds".to_string(),
        ));
    }
    let scheduled = req.start_at.is_some();
    let id = new_id();
    let campaign = Campaign {
        tenant_id: tenant.0,
        id: id.clone(),
        name: req.name,
        script_version_id: req.script_version_id,
        flow_version_id: req.flow_version_id,
        status: if scheduled { "scheduled" } else { "draft" }.to_string(),
        caller_id,
        trunk: req.trunk,
        ring_timeout_secs,
        max_concurrent,
        max_attempts,
        retry_delay_secs,
        call_window_json,
        consent_notice,
        max_calls_per_minute,
        contact_cooldown_secs,
        variant_b_script_version_id,
        variant_b_flow_version_id,
        variant_b_weight,
        retention_days,
        dial_mode,
        predictive_max_factor,
        pacing_window_secs,
        abandon_window_secs,
        max_abandon_rate_pct,
        amd_enabled,
        voicemail_drop,
        summary_enabled,
        qa_rules_json,
        recording_retention_days,
        start_at: req.start_at,
        ended_at: None,
        created_at: now,
        updated_at: now,
    };
    repo::insert_campaign(&state.pool, &campaign).await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))).into_response())
}

async fn list_campaigns(State(state): State<CampaignState>, tenant: Tenant) -> ApiResult<Response> {
    ready(&state).await?;
    Ok(Json(repo::list_campaigns(&state.pool, tenant.0).await?).into_response())
}

async fn get_campaign(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let campaign = repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let targets = repo::list_targets(&state.pool, tenant.0, &id).await?;
    Ok(Json(json!({
        "campaign": campaign,
        "targets": targets,
    }))
    .into_response())
}

async fn import_targets(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    JsonBody(targets): JsonBody<Vec<TargetInput>>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    validate_targets(&targets)?;
    let inserted = repo::insert_targets(&state.pool, tenant.0, &id, &targets).await?;
    Ok((StatusCode::CREATED, Json(json!({ "inserted": inserted }))).into_response())
}

async fn list_targets(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(repo::list_targets(&state.pool, tenant.0, &id).await?).into_response())
}

async fn start_campaign(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    service::start(&state, tenant.0, &id).await?;
    Ok(Json(json!({ "status": "running" })).into_response())
}

async fn dial_preview_target(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path((id, target_id)): Path<(String, String)>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let result = service::dial_preview_target(&state, tenant.0, &id, &target_id).await?;
    Ok(Json(result).into_response())
}

async fn pause_campaign(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    service::pause(&state, tenant.0, &id).await?;
    Ok(Json(json!({ "status": "paused" })).into_response())
}

async fn resume_campaign(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    service::start(&state, tenant.0, &id).await?;
    Ok(Json(json!({ "status": "running" })).into_response())
}

async fn cancel_campaign(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    service::cancel(&state, tenant.0, &id).await?;
    Ok(Json(json!({ "status": "cancelled" })).into_response())
}

async fn list_calls(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(repo::list_calls(&state.pool, tenant.0, &id).await?).into_response())
}

async fn list_events(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(repo::list_events(&state.pool, tenant.0, &id).await?).into_response())
}

/// Optional cursor for resuming an event stream after a reconnect.
#[derive(Debug, Deserialize)]
pub struct EventStreamQuery {
    #[serde(default)]
    pub after_created_at: Option<i64>,
    #[serde(default)]
    pub after_seq: Option<i64>,
}

/// SSE tail of a campaign's event log. Replays events after the supplied
/// (created_at, seq) cursor, then polls for new ones. Unlike the JSON endpoint
/// this keeps a connection open; the JSON path remains the durable record.
async fn stream_events(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    Query(cursor): Query<EventStreamQuery>,
) -> ApiResult<Sse<impl futures::Stream<Item = Result<Event, Infallible>>>> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;

    let mut after_created_at = cursor.after_created_at.unwrap_or(0);
    let mut after_seq = cursor.after_seq.unwrap_or(0);
    let state = state.clone();
    let campaign_id = id;

    let events = stream::unfold((), move |_| {
        let state = state.clone();
        let campaign_id = campaign_id.clone();
        async move {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                match repo::list_events_after(
                    &state.pool,
                    tenant.0,
                    &campaign_id,
                    after_created_at,
                    after_seq,
                )
                .await
                {
                    Ok(batch) if batch.is_empty() => {
                        // Heartbeat keeps proxies from closing an idle stream.
                        let event = Event::default().comment("keepalive");
                        return Some((Ok(event), ()));
                    }
                    Ok(batch) => {
                        let payloads: Vec<Value> = batch
                            .iter()
                            .map(|e| {
                                after_created_at = e.created_at;
                                after_seq = e.seq;
                                json!({
                                    "seq": e.seq,
                                    "event_type": e.event_type,
                                    "campaign_call_id": e.campaign_call_id,
                                    "created_at": e.created_at,
                                    "payload": serde_json::from_str::<Value>(&e.payload_json)
                                        .unwrap_or_else(|_| Value::String(e.payload_json.clone())),
                                })
                            })
                            .collect();
                        let data = json!({
                            "events": payloads,
                            "cursor": {
                                "after_created_at": after_created_at,
                                "after_seq": after_seq,
                            },
                        });
                        return Some((
                            Ok(Event::default().event("batch").data(data.to_string())),
                            (),
                        ));
                    }
                    Err(error) => {
                        warn!(%error, "campaign event stream query failed");
                        let event = Event::default()
                            .event("stream_error")
                            .data(error.to_string());
                        return Some((Ok(event), ()));
                    }
                }
            }
        }
    });
    Ok(Sse::new(events))
}

async fn campaign_stats(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(repo::campaign_stats(&state.pool, tenant.0, &id).await?).into_response())
}

/// Add a phone to the tenant-wide Do Not Call list. Targets matching it are
/// suppressed at claim time and never dialed.
async fn add_dnc(
    State(state): State<CampaignState>,
    tenant: Tenant,
    JsonBody(req): JsonBody<AddDncRequest>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let phone = validate_phone(&req.phone)?;
    repo::upsert_dnc(
        &state.pool,
        tenant.0,
        &phone,
        req.reason.trim(),
        req.expires_at,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(json!({ "phone": phone }))).into_response())
}

async fn list_dnc(State(state): State<CampaignState>, tenant: Tenant) -> ApiResult<Response> {
    ready(&state).await?;
    Ok(Json(repo::list_dnc(&state.pool, tenant.0).await?).into_response())
}

async fn remove_dnc(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(phone): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let phone = validate_phone(&phone)?;
    let removed = repo::delete_dnc(&state.pool, tenant.0, &phone).await?;
    if !removed {
        return Err(ApiError::NotFound);
    }
    Ok(Json(json!({ "phone": phone, "removed": true })).into_response())
}

/// Minimal RFC 4180 CSV parser: quoted fields, escaped quotes and CRLF/LF.
fn parse_csv(input: &str) -> Vec<Vec<String>> {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' if field.is_empty() => in_quotes = true,
                ',' => row.push(std::mem::take(&mut field)),
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                other => field.push(other),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows.retain(|row| row.iter().any(|field| !field.trim().is_empty()));
    rows
}

/// Parse CSV text and import targets into a campaign. Header must contain a
/// phone column (`phone`/`mobile`/`number`); optional `display_name`/`name`;
/// every other column becomes a target variable.
async fn import_csv_targets(
    state: &CampaignState,
    tenant_id: i64,
    campaign_id: &str,
    body: &str,
) -> ApiResult<(usize, usize)> {
    repo::get_campaign(&state.pool, tenant_id, campaign_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let rows = parse_csv(body);
    if rows.is_empty() {
        return Err(ApiError::BadRequest("CSV body is empty".to_string()));
    }
    let header: Vec<String> = rows[0]
        .iter()
        .map(|column| column.trim().to_ascii_lowercase())
        .collect();
    let phone_index = header
        .iter()
        .position(|column| matches!(column.as_str(), "phone" | "mobile" | "number"))
        .ok_or_else(|| {
            ApiError::BadRequest("CSV header must include a phone column".to_string())
        })?;
    let name_index = header
        .iter()
        .position(|column| matches!(column.as_str(), "display_name" | "name"));

    let mut targets = Vec::new();
    let mut skipped = 0usize;
    for row in rows.iter().skip(1) {
        let Some(raw_phone) = row.get(phone_index) else {
            skipped += 1;
            continue;
        };
        let Ok(phone) = validate_phone(raw_phone) else {
            skipped += 1;
            continue;
        };
        let display_name = name_index
            .and_then(|index| row.get(index))
            .map(|name| name.trim().to_string())
            .unwrap_or_default();
        let mut vars = serde_json::Map::new();
        for (index, column) in header.iter().enumerate() {
            if index == phone_index || Some(index) == name_index || column.is_empty() {
                continue;
            }
            let value = row.get(index).map(|cell| cell.trim()).unwrap_or("");
            if !value.is_empty() {
                vars.insert(column.clone(), Value::String(value.to_string()));
            }
        }
        targets.push(TargetInput {
            phone,
            display_name,
            vars: Value::Object(vars),
        });
    }
    if targets.is_empty() {
        return Err(ApiError::BadRequest(
            "CSV did not contain any valid targets".to_string(),
        ));
    }
    let inserted = repo::insert_targets(&state.pool, tenant_id, campaign_id, &targets).await?;
    Ok((inserted, skipped))
}

/// Import targets from a CSV body. The header must contain a phone column
/// (`phone`/`mobile`/`number`); optional `display_name`/`name`; every other
/// column becomes a target variable (string) usable as `{{column}}` in scripts.
async fn import_targets_csv(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    body: String,
) -> ApiResult<Response> {
    ready(&state).await?;
    let (inserted, skipped) = import_csv_targets(&state, tenant.0, &id, &body).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "inserted": inserted, "skipped": skipped })),
    )
        .into_response())
}

/// Import targets from an `ftp://` CSV file using passive mode.
async fn import_targets_ftp(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    JsonBody(req): JsonBody<FtpImportRequest>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let timeout_secs = req.timeout_secs.unwrap_or(15).clamp(1, 120);
    let bytes = ftp::fetch_bytes(&req.url, Duration::from_secs(timeout_secs)).await?;
    let body = String::from_utf8_lossy(&bytes);
    let (inserted, skipped) = import_csv_targets(&state, tenant.0, &id, &body).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "inserted": inserted, "skipped": skipped, "source": "ftp" })),
    )
        .into_response())
}

/// Data-subject deletion for one phone in one campaign: removes the target,
/// its calls and all related events.
async fn remove_target_data(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path((id, phone)): Path<(String, String)>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let phone = validate_phone(&phone)?;
    let (targets_deleted, calls_deleted, events_deleted) =
        repo::delete_contact_data(&state.pool, tenant.0, &id, &phone).await?;
    Ok(Json(json!({
        "phone": phone,
        "targets_deleted": targets_deleted,
        "calls_deleted": calls_deleted,
        "events_deleted": events_deleted,
    }))
    .into_response())
}

#[derive(Debug, Deserialize)]
pub struct TimeseriesQuery {
    #[serde(default)]
    pub bucket_secs: Option<i64>,
    #[serde(default)]
    pub from: Option<i64>,
    #[serde(default)]
    pub to: Option<i64>,
}

async fn campaign_timeseries(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    Query(query): Query<TimeseriesQuery>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let now = now_ms();
    let to = query.to.unwrap_or(now);
    let bucket_secs = query.bucket_secs.unwrap_or(300);
    if !(1..=86400).contains(&bucket_secs) {
        return Err(ApiError::BadRequest(
            "bucket_secs must be between 1 and 86400".to_string(),
        ));
    }
    let from = query.from.unwrap_or(to - 24 * 3_600_000);
    if from >= to {
        return Err(ApiError::BadRequest(
            "from must be earlier than to".to_string(),
        ));
    }
    let bucket_ms = bucket_secs * 1000;
    if (to - from) / bucket_ms > 1000 {
        return Err(ApiError::BadRequest(
            "requested range produces more than 1000 buckets".to_string(),
        ));
    }
    let points = repo::campaign_timeseries(&state.pool, tenant.0, &id, bucket_ms, from, to).await?;
    Ok(Json(json!({
        "bucket_secs": bucket_secs,
        "from": from,
        "to": to,
        "points": points,
    }))
    .into_response())
}

#[derive(Debug, Deserialize)]
pub struct RangeQuery {
    #[serde(default)]
    pub from: Option<i64>,
    #[serde(default)]
    pub to: Option<i64>,
}

/// Resolve an optional `[from, to)` unix-ms range. Defaults to all history
/// up to now.
fn resolve_range(query: &RangeQuery) -> ApiResult<(i64, i64)> {
    let now = now_ms();
    let from = query.from.unwrap_or(0);
    let to = query.to.unwrap_or(now);
    if from >= to {
        return Err(ApiError::BadRequest(
            "from must be earlier than to".to_string(),
        ));
    }
    Ok((from, to))
}

/// Delete calls/events/summaries in a time range for one campaign.
async fn delete_data_range(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    Query(query): Query<RangeQuery>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let (from, to) = resolve_range(&query)?;
    let (calls_deleted, events_deleted) =
        repo::delete_campaign_data_range(&state.pool, tenant.0, &id, from, to).await?;
    Ok(Json(json!({
        "campaign_id": id,
        "from": from,
        "to": to,
        "calls_deleted": calls_deleted,
        "events_deleted": events_deleted,
    }))
    .into_response())
}

/// Export targets/calls/events/summaries in a time range for compliance.
async fn export_campaign_data(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    Query(query): Query<RangeQuery>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let (from, to) = resolve_range(&query)?;
    let mut data = repo::export_campaign_data(&state.pool, tenant.0, &id, from, to).await?;
    if let Some(object) = data.as_object_mut() {
        object.insert("campaign_id".to_string(), json!(id));
        object.insert("exported_at".to_string(), json!(now_ms()));
    }
    Ok(Json(data).into_response())
}

/// Frequency-cap visualisation: configured caps plus targets currently
/// deferred by cooldown or retry backoff.
async fn campaign_frequency(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let campaign = repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let snapshot = repo::frequency_snapshot(&state.pool, tenant.0, &id, now_ms()).await?;
    Ok(Json(json!({
        "campaign_id": id,
        "contact_cooldown_secs": campaign.contact_cooldown_secs,
        "max_calls_per_minute": campaign.max_calls_per_minute,
        "dial_mode": campaign.dial_mode,
        "deferred_count": snapshot["deferred_count"],
        "deferred_targets": snapshot["deferred_targets"],
    }))
    .into_response())
}

/// Current pacing decision (predictive concurrency, answer/abandon rates,
/// guard state) plus recent pacing events.
async fn pacing_payload(
    state: &CampaignState,
    tenant_id: i64,
    campaign: &Campaign,
) -> ApiResult<Value> {
    let now = now_ms();
    let window_start = now - campaign.pacing_window_secs.max(1) * 1000;
    let abandon_start = now - campaign.abandon_window_secs.max(1) * 1000;
    let window = repo::campaign_window_stats(&state.pool, tenant_id, &campaign.id, window_start).await?;
    let abandon_window = if campaign.abandon_window_secs == campaign.pacing_window_secs {
        window
    } else {
        repo::campaign_window_stats(&state.pool, tenant_id, &campaign.id, abandon_start).await?
    };
    let decision = pacing::decide(campaign, &window, &abandon_window);
    let since = now - 3_600_000;
    let counts = repo::pacing_event_counts(&state.pool, tenant_id, &campaign.id, since).await?;
    let recent =
        repo::recent_pacing_events(&state.pool, tenant_id, &campaign.id, since, 100).await?;
    Ok(json!({
        "campaign_id": campaign.id,
        "dial_mode": campaign.dial_mode,
        "max_concurrent": campaign.max_concurrent,
        "predictive_max_factor": campaign.predictive_max_factor,
        "pacing_window_secs": campaign.pacing_window_secs,
        "abandon_window_secs": campaign.abandon_window_secs,
        "max_abandon_rate_pct": campaign.max_abandon_rate_pct,
        "effective_concurrency": decision.effective_concurrency,
        "auto_dial": decision.auto_dial,
        "answer_rate": decision.answer_rate,
        "abandon_rate": decision.abandon_rate,
        "abandon_guard_active": decision.guard_active,
        "pacing_window": {
            "calls": window.calls,
            "answered": window.answered,
            "abandoned": window.abandoned,
        },
        "abandon_window": {
            "calls": abandon_window.calls,
            "answered": abandon_window.answered,
            "abandoned": abandon_window.abandoned,
        },
        "pacing_event_counts_last_hour": counts,
        "recent_pacing_events": recent,
    }))
}

async fn campaign_pacing(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let campaign = repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(pacing_payload(&state, tenant.0, &campaign).await?).into_response())
}

fn alerts_from_stats(
    campaign: &Campaign,
    stats: &Value,
    counts: &std::collections::BTreeMap<String, i64>,
) -> Vec<Value> {
    let mut alerts: Vec<Value> = Vec::new();
    let abandoned_calls = stats["abandoned_calls"].as_i64().unwrap_or(0);
    let abandon_rate = stats["abandon_rate"].as_f64().unwrap_or(0.0);
    if abandoned_calls > 0 && abandon_rate * 100.0 > campaign.max_abandon_rate_pct.max(0) as f64 {
        alerts.push(json!({
            "code": "abandon_rate_exceeded",
            "severity": "critical",
            "message": "rolling abandon rate exceeds the configured maximum",
            "value": abandon_rate * 100.0,
            "threshold": campaign.max_abandon_rate_pct,
        }));
    }
    let total_calls = stats["total_calls"].as_i64().unwrap_or(0);
    let answer_rate = stats["answer_rate"].as_f64().unwrap_or(0.0);
    if total_calls >= 5 && answer_rate < 0.1 {
        alerts.push(json!({
            "code": "low_answer_rate",
            "severity": "warning",
            "message": "answer rate is below 10%",
            "value": answer_rate,
            "threshold": 0.1,
        }));
    }
    let rate_limited = counts.get("rate_limit").copied().unwrap_or(0);
    if rate_limited > 0 {
        alerts.push(json!({
            "code": "rate_limited",
            "severity": "info",
            "message": "dial launches were throttled by max_calls_per_minute in the last 5 minutes",
            "value": rate_limited,
        }));
    }
    let cooldown_deferred = stats["cooldown_deferred_targets"].as_i64().unwrap_or(0);
    let retry_deferred = stats["retry_deferred_targets"].as_i64().unwrap_or(0);
    if cooldown_deferred + retry_deferred > 0 {
        alerts.push(json!({
            "code": "deferred_targets",
            "severity": "info",
            "message": "some targets are waiting on cooldown or retry backoff",
            "value": cooldown_deferred + retry_deferred,
        }));
    }
    alerts
}

/// Dashboard alerts derived from the latest stats, pacing events and deferred
/// targets.
async fn campaign_alerts(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let campaign = repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let stats = repo::campaign_stats(&state.pool, tenant.0, &id).await?;
    let now = now_ms();
    let counts = repo::pacing_event_counts(&state.pool, tenant.0, &id, now - 300_000).await?;
    let alerts = alerts_from_stats(&campaign, &stats, &counts);
    Ok(Json(json!({
        "campaign_id": id,
        "evaluated_at": now,
        "alerts": alerts,
    }))
    .into_response())
}

/// Aggregated operations dashboard payload. Reuses the exact builders behind
/// `/stats`, `/pacing`, `/alerts` and `/timeseries` so the dashboard matches
/// the individual APIs. Tenant-scoped via the authenticated token.
async fn campaign_overview(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    Query(query): Query<OverviewQuery>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let campaign = repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let now = now_ms();
    let stats = repo::campaign_stats(&state.pool, tenant.0, &id).await?;
    let pacing = pacing_payload(&state, tenant.0, &campaign).await?;
    let counts = repo::pacing_event_counts(&state.pool, tenant.0, &id, now - 300_000).await?;
    let alerts = alerts_from_stats(&campaign, &stats, &counts);
    let to = query.to.unwrap_or(now);
    let from = query.from.unwrap_or(to - 3_600_000);
    if from >= to {
        return Err(ApiError::BadRequest(
            "from must be earlier than to".to_string(),
        ));
    }
    let bucket_ms = query.bucket_ms.unwrap_or(60_000);
    if bucket_ms <= 0 {
        return Err(ApiError::BadRequest(
            "bucket_ms must be greater than zero".to_string(),
        ));
    }
    let timeseries =
        repo::campaign_timeseries(&state.pool, tenant.0, &id, bucket_ms, from, to).await?;
    let recent_events = repo::list_events(&state.pool, tenant.0, &id).await?;
    let recent_events: Vec<_> = recent_events
        .into_iter()
        .rev()
        .take(50)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    Ok(Json(json!({
        "campaign_id": id,
        "generated_at": now,
        "campaign": {
            "id": campaign.id,
            "name": campaign.name,
            "status": campaign.status,
            "dial_mode": campaign.dial_mode,
            "max_concurrent": campaign.max_concurrent,
            "retention_days": campaign.retention_days,
            "recording_retention_days": campaign.recording_retention_days,
        },
        "stats": stats,
        "pacing": pacing,
        "alerts": alerts,
        "timeseries": timeseries,
        "recent_events": recent_events,
    }))
    .into_response())
}

#[derive(Debug, Deserialize)]
pub struct OverviewQuery {
    #[serde(default)]
    pub from: Option<i64>,
    #[serde(default)]
    pub to: Option<i64>,
    #[serde(default)]
    pub bucket_ms: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct CalibrationQuery {
    #[serde(default)]
    pub days: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationRunRequest {
    #[serde(default)]
    pub days: Option<i64>,
    #[serde(default)]
    pub apply: Option<bool>,
}

/// Pacing / abandon / AMD threshold calibration report: observed metrics over
/// the look-back window, recommendation for the current config and the latest
/// stored baseline.
async fn calibration_report(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    Query(query): Query<CalibrationQuery>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let days = query.days.unwrap_or(7);
    let report = crate::calibration::report(&state, tenant.0, &id, days)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(report).into_response())
}

/// Run a calibration, store it as a regression baseline, and optionally write
/// the recommended thresholds back to the campaign.
async fn run_calibration(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    JsonBody(req): JsonBody<CalibrationRunRequest>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let days = req.days.unwrap_or(7);
    let result = crate::calibration::run_calibration(
        &state,
        tenant.0,
        &id,
        days,
        req.apply.unwrap_or(false),
    )
    .await?
    .ok_or(ApiError::NotFound)?;
    Ok(Json(result).into_response())
}

async fn calibration_history(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let history = repo::list_campaign_calibrations(&state.pool, tenant.0, &id).await?;
    Ok(Json(json!({
        "campaign_id": id,
        "calibrations": history,
    }))
    .into_response())
}

/// Report an AMD result for a campaign call (external AMD integration).
async fn report_call_amd(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path((id, call_id)): Path<(String, String)>,
    JsonBody(req): JsonBody<AmdReportRequest>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    repo::get_call(&state.pool, tenant.0, &id, &call_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let applied = amd::apply_amd_result(&state, tenant.0, &call_id, &req.result)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(json!({
        "call_id": call_id,
        "amd_result": applied["amd_result"],
        "voicemail_drop_recorded": applied["voicemail_drop_recorded"],
        "reason": req.reason,
    }))
    .into_response())
}

async fn get_call_summary(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path((id, call_id)): Path<(String, String)>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    repo::get_call(&state.pool, tenant.0, &id, &call_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let record = repo::get_call_summary(&state.pool, tenant.0, &call_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(record).into_response())
}

async fn generate_call_summary(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path((id, call_id)): Path<(String, String)>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    repo::get_call(&state.pool, tenant.0, &id, &call_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let record = summary::generate_and_store(&state, tenant.0, &call_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(record).into_response())
}

async fn list_call_recordings(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path((id, call_id)): Path<(String, String)>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    repo::get_call(&state.pool, tenant.0, &id, &call_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let recordings = repo::list_call_recordings(&state.pool, tenant.0, &call_id).await?;
    Ok(Json(json!({
        "campaign_id": id,
        "call_id": call_id,
        "recordings": recordings,
    }))
    .into_response())
}

fn qa_rules_payload(campaign: &Campaign) -> Value {
    json!({
        "campaign_id": campaign.id,
        "qa_rules": QaRules::from_json(&campaign.qa_rules_json),
        "recording_retention_days": campaign.recording_retention_days,
    })
}

async fn get_qa_rules(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let campaign = repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(qa_rules_payload(&campaign)).into_response())
}

async fn update_qa_rules(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    JsonBody(req): JsonBody<UpdateQaRulesRequest>,
) -> ApiResult<Response> {
    ready(&state).await?;
    let campaign = repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let qa_rules_json = match req.qa_rules {
        Some(rules) => Some(rules.normalize_and_validate()?.to_json()),
        None => None,
    };
    if let Some(days) = req.recording_retention_days
        && days < 0
    {
        return Err(ApiError::BadRequest(
            "recording_retention_days must not be negative".to_string(),
        ));
    }
    repo::update_campaign_qa_rules(
        &state.pool,
        tenant.0,
        &campaign.id,
        qa_rules_json.as_deref(),
        req.recording_retention_days,
    )
    .await?;
    let updated = repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(qa_rules_payload(&updated)).into_response())
}

async fn list_summaries(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    Query(query): Query<RangeQuery>,
) -> ApiResult<Response> {
    ready(&state).await?;
    repo::get_campaign(&state.pool, tenant.0, &id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let from = query.from.unwrap_or(0);
    let to = query.to.unwrap_or(i64::MAX);
    if from >= to {
        return Err(ApiError::BadRequest(
            "from must be earlier than to".to_string(),
        ));
    }
    let records = repo::list_call_summaries(&state.pool, tenant.0, &id, from, to).await?;
    Ok(Json(records).into_response())
}
