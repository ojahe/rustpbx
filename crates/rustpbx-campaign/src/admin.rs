//! Production control-plane admin endpoints: tenants, database-backed API
//! tokens and audit queries. All routes are protected by `authz_middleware`;
//! handlers additionally enforce platform-only / cross-tenant rules.

use crate::{
    auth::{AuditWritten, AuthPrincipal, audit_entry},
    error::{ApiError, ApiResult, JsonBody},
    state::CampaignState,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, patch},
};
use rustpbx_authz as authz;
use rustpbx_tenant::{ApiTokenRecord, TenantKind, TenantStatus};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub fn routes() -> Router<CampaignState> {
    Router::new()
        .route("/admin/me", get(me))
        .route("/admin/tenants", get(list_tenants).post(create_tenant))
        .route("/admin/tenants/{tenant_id}", patch(update_tenant))
        .route(
            "/admin/tenants/{tenant_id}/tokens",
            get(list_tokens).post(issue_token),
        )
        .route(
            "/admin/tenants/{tenant_id}/tokens/{token_id}",
            axum::routing::delete(revoke_token),
        )
        .route("/admin/audit", get(list_audit))
}

async fn me(principal: AuthPrincipal) -> Json<Value> {
    Json(json!({
        "token_id": principal.0.token_id,
        "token_name": principal.0.token_name,
        "tenant_id": principal.tenant_id(),
        "scopes": principal.scopes(),
        "platform": principal.is_platform(),
    }))
}

fn platform_admin_only(principal: &AuthPrincipal) -> ApiResult<()> {
    if principal.is_platform() {
        Ok(())
    } else {
        Err(ApiError::Forbidden)
    }
}

fn marked_audited(mut response: Response) -> Response {
    response.extensions_mut().insert(AuditWritten);
    response
}

fn ensure_tenant_access(principal: &AuthPrincipal, target_tenant_id: i64) -> ApiResult<()> {
    if principal.tenant_id() == target_tenant_id
        || (principal.is_platform() && principal.0.has_scope(authz::TENANT_READ))
    {
        Ok(())
    } else if principal.is_platform() {
        // Platform operators may manage any tenant's tokens; token scopes are
        // enforced by the middleware.
        Ok(())
    } else {
        Err(ApiError::Forbidden)
    }
}

async fn list_tenants(
    State(state): State<CampaignState>,
    principal: AuthPrincipal,
) -> ApiResult<Json<Value>> {
    platform_admin_only(&principal)?;
    state.ensure_migrated().await?;
    let tenants = state.tenant_store.list_tenants().await?;
    Ok(Json(json!({ "tenants": tenants })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateTenantRequest {
    name: String,
}

async fn create_tenant(
    State(state): State<CampaignState>,
    principal: AuthPrincipal,
    JsonBody(req): JsonBody<CreateTenantRequest>,
) -> ApiResult<Response> {
    platform_admin_only(&principal)?;
    state.ensure_migrated().await?;
    let path = "/admin/tenants";
    let audit = audit_entry(
        &principal,
        "POST",
        path,
        201,
        json!({ "tenant_name": req.name.trim() }),
    );
    let tenant = state
        .tenant_store
        .create_tenant_with_audit(&req.name, TenantKind::Organisation, &audit)
        .await?
        .0;
    Ok(marked_audited(
        (StatusCode::CREATED, Json(json!({ "tenant": tenant }))).into_response(),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateTenantRequest {
    name: Option<String>,
    status: Option<String>,
}

async fn update_tenant(
    State(state): State<CampaignState>,
    principal: AuthPrincipal,
    Path(tenant_id): Path<i64>,
    JsonBody(req): JsonBody<UpdateTenantRequest>,
) -> ApiResult<Response> {
    platform_admin_only(&principal)?;
    if req.name.is_none() && req.status.is_none() {
        return Err(ApiError::BadRequest(
            "at least one of name or status is required".to_string(),
        ));
    }
    let status = match req.status.as_deref() {
        None => None,
        Some("active") => Some(TenantStatus::Active),
        Some("disabled") => Some(TenantStatus::Disabled),
        Some(other) => {
            return Err(ApiError::BadRequest(format!(
                "invalid tenant status `{other}`; expected active or disabled"
            )));
        }
    };
    state.ensure_migrated().await?;
    let path = format!("/admin/tenants/{tenant_id}");
    let mut extra = json!({ "target_tenant_id": tenant_id });
    if let Some(name) = req.name.as_deref() {
        extra["name"] = json!(name.trim());
    }
    if let Some(status) = req.status.as_deref() {
        extra["status"] = json!(status);
    }
    let audit = audit_entry(&principal, "PATCH", &path, 200, extra);
    let tenant = state
        .tenant_store
        .update_tenant_with_audit(tenant_id, req.name.as_deref(), status, &audit)
        .await?
        .0;
    Ok(marked_audited(
        Json(json!({ "tenant": tenant })).into_response(),
    ))
}

fn token_json(record: &ApiTokenRecord) -> Value {
    json!({
        "id": record.id,
        "tenant_id": record.tenant_id,
        "name": record.name,
        "token_prefix": record.token_prefix,
        "token_last4": record.token_last4,
        "scopes": record.scope_list(),
        "expires_at": record.expires_at,
        "revoked_at": record.revoked_at,
        "last_used_at": record.last_used_at,
        "created_at": record.created_at,
    })
}

async fn list_tokens(
    State(state): State<CampaignState>,
    principal: AuthPrincipal,
    Path(tenant_id): Path<i64>,
) -> ApiResult<Json<Value>> {
    ensure_tenant_access(&principal, tenant_id)?;
    state.ensure_migrated().await?;
    let tokens = state.tenant_store.list_tokens(tenant_id).await?;
    let tokens: Vec<Value> = tokens.iter().map(token_json).collect();
    Ok(Json(json!({ "tenant_id": tenant_id, "tokens": tokens })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct IssueTokenRequest {
    name: String,
    scopes: Vec<String>,
    expires_at: Option<i64>,
}

#[derive(Debug, Serialize)]
struct IssuedTokenResponse {
    token: String,
    id: String,
    tenant_id: i64,
    name: String,
    token_prefix: String,
    token_last4: String,
    scopes: Vec<String>,
    expires_at: Option<i64>,
}

async fn issue_token(
    State(state): State<CampaignState>,
    principal: AuthPrincipal,
    Path(tenant_id): Path<i64>,
    JsonBody(req): JsonBody<IssueTokenRequest>,
) -> ApiResult<Response> {
    ensure_tenant_access(&principal, tenant_id)?;
    authz::validate_known_scopes(&req.scopes).map_err(|e| ApiError::BadRequest(e.to_string()))?;
    state.ensure_migrated().await?;
    let path = format!("/admin/tenants/{tenant_id}/tokens");
    let audit = audit_entry(
        &principal,
        "POST",
        &path,
        201,
        json!({
            "target_tenant_id": tenant_id,
            "token_name": req.name.trim(),
            "scopes": &req.scopes,
            "expires_at": req.expires_at,
        }),
    );
    let issued = state
        .tenant_store
        .issue_token_with_audit(tenant_id, &req.name, &req.scopes, req.expires_at, &audit)
        .await?
        .0;
    let scopes = issued.record.scope_list();
    let response = IssuedTokenResponse {
        token: issued.token,
        id: issued.record.id,
        tenant_id: issued.record.tenant_id,
        name: issued.record.name,
        token_prefix: issued.record.token_prefix,
        token_last4: issued.record.token_last4,
        scopes,
        expires_at: issued.record.expires_at,
    };
    Ok(marked_audited(
        (StatusCode::CREATED, Json(response)).into_response(),
    ))
}

async fn revoke_token(
    State(state): State<CampaignState>,
    principal: AuthPrincipal,
    Path((tenant_id, token_id)): Path<(i64, String)>,
) -> ApiResult<Response> {
    ensure_tenant_access(&principal, tenant_id)?;
    state.ensure_migrated().await?;
    let path = format!("/admin/tenants/{tenant_id}/tokens/{token_id}");
    let audit = audit_entry(
        &principal,
        "DELETE",
        &path,
        200,
        json!({ "target_tenant_id": tenant_id, "token_id": &token_id }),
    );
    let revoked = state
        .tenant_store
        .revoke_token_with_audit(tenant_id, &token_id, &audit)
        .await?
        .0;
    Ok(marked_audited(
        Json(json!({ "revoked": revoked, "token_id": token_id })).into_response(),
    ))
}

#[derive(Debug, Deserialize)]
struct AuditQuery {
    limit: Option<i64>,
    before_id: Option<i64>,
    tenant_id: Option<i64>,
}

async fn list_audit(
    State(state): State<CampaignState>,
    principal: AuthPrincipal,
    Query(query): Query<AuditQuery>,
) -> ApiResult<Json<Value>> {
    let tenant_id = match query.tenant_id {
        Some(target) if target != principal.tenant_id() => {
            platform_admin_only(&principal)?;
            target
        }
        _ => principal.tenant_id(),
    };
    state.ensure_migrated().await?;
    let rows = state
        .tenant_store
        .list_audit(tenant_id, query.limit.unwrap_or(50), query.before_id)
        .await?;
    let entries: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let detail: Value =
                serde_json::from_str(&row.detail).unwrap_or(Value::String(row.detail));
            json!({
                "id": row.id,
                "tenant_id": row.tenant_id,
                "actor": row.actor,
                "action": row.action,
                "resource": row.resource,
                "detail": detail,
                "created_at": row.created_at,
            })
        })
        .collect();
    Ok(Json(json!({ "tenant_id": tenant_id, "entries": entries })))
}
