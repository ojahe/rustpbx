//! Production control-plane admin API for the main RustPBX application.
//!
//! Routes are mounted under the console API prefix as `/control/*` and are
//! authenticated exclusively by database-backed tenant tokens (resolved by
//! [`super::api_auth_middleware`]). Every mutation writes an audit record in
//! the same transaction as the business write through the `*_with_audit`
//! methods on [`rustpbx_tenant::TenantStore`]; the response carries
//! [`ControlAuditWritten`] so the generic middleware does not record a second
//! audit entry. Failed requests are still audited by the middleware.

use super::ControlPlanePrincipal;
use crate::console::ConsoleState;
use axum::{
    Json, Router,
    extract::{FromRequest, FromRequestParts, Path, Query, Request, State},
    http::{HeaderValue, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
    routing::{get, patch},
};
use rustpbx_authz as authz;
use rustpbx_tenant::{
    ApiTokenRecord, AuditEntry, PLATFORM_TENANT_ID, TenantError, TenantKind, TenantStore,
    TenantStatus, TokenPrincipal,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::sync::Arc;

/// Marker inserted into a response whose mutation handler already wrote its
/// audit record atomically with the business change.
#[derive(Clone)]
pub(crate) struct ControlAuditWritten;

pub fn routes() -> Router<Arc<ConsoleState>> {
    Router::new()
        .route("/control/me", get(me))
        .route("/control/tenants", get(list_tenants).post(create_tenant))
        .route("/control/tenants/{tenant_id}", patch(update_tenant))
        .route(
            "/control/tenants/{tenant_id}/tokens",
            get(list_tokens).post(issue_token),
        )
        .route(
            "/control/tenants/{tenant_id}/tokens/{token_id}",
            axum::routing::delete(revoke_token),
        )
        .route("/control/audit", get(list_audit))
}

#[derive(Debug)]
pub enum ControlError {
    Unauthorized,
    Forbidden,
    NotFound,
    BadRequest(String),
    Unavailable,
    Internal,
}

impl From<TenantError> for ControlError {
    fn from(error: TenantError) -> Self {
        match error {
            TenantError::Validation(message) => Self::BadRequest(message),
            TenantError::TenantNotFound | TenantError::TokenNotFound => Self::NotFound,
            TenantError::PlatformTenantProtected => {
                Self::BadRequest("platform tenant cannot be disabled".to_string())
            }
            TenantError::Sqlx(error) => {
                tracing::error!(%error, "control-plane database error");
                Self::Internal
            }
        }
    }
}

impl IntoResponse for ControlError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "missing or invalid API token",
            ),
            Self::Forbidden => (StatusCode::FORBIDDEN, "forbidden", "permission denied"),
            Self::NotFound => (StatusCode::NOT_FOUND, "not_found", "resource not found"),
            Self::BadRequest(message) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": { "code": "bad_request", "message": message } })),
                )
                    .into_response();
            }
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                "control plane store is not configured",
            ),
            Self::Internal => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "internal server error",
            ),
        };
        (
            status,
            Json(json!({ "error": { "code": code, "message": message } })),
        )
            .into_response()
    }
}

pub type ControlResult<T> = Result<T, ControlError>;

/// Extracted database-token principal. Requests authenticated by a static
/// token or console session have no database principal and are rejected.
pub struct ControlPrincipal(pub TokenPrincipal);

impl FromRequestParts<Arc<ConsoleState>> for ControlPrincipal {
    type Rejection = ControlError;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &Arc<ConsoleState>,
    ) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<ControlPlanePrincipal>()
            .cloned()
            .map(|p| Self(p.0))
            .ok_or(ControlError::Unauthorized)
    }
}

/// JSON extractor that maps axum rejections into the control-plane error
/// envelope (malformed JSON / unknown fields become JSON 400 responses).
#[derive(Debug, Clone)]
struct JsonBody<T>(T);

impl<S, T> FromRequest<S> for JsonBody<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ControlError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) => Err(ControlError::BadRequest(rejection.body_text())),
        }
    }
}

fn store(state: &Arc<ConsoleState>) -> ControlResult<TenantStore> {
    state
        .control_plane_store()
        .cloned()
        .ok_or(ControlError::Unavailable)
}

fn require_scope(principal: &TokenPrincipal, scope: &str) -> ControlResult<()> {
    if principal.has_scope(scope) {
        Ok(())
    } else {
        Err(ControlError::Forbidden)
    }
}

fn require_platform(principal: &TokenPrincipal, scope: &str) -> ControlResult<()> {
    if principal.tenant_id != PLATFORM_TENANT_ID {
        return Err(ControlError::Forbidden);
    }
    require_scope(principal, scope)
}

/// Self-tenant access is always allowed (subject to the route scope). A
/// platform operator may act on another tenant only with `tenant:read`.
fn ensure_tenant_access(principal: &TokenPrincipal, target_tenant_id: i64) -> ControlResult<()> {
    if principal.tenant_id == target_tenant_id {
        return Ok(());
    }
    if principal.tenant_id == PLATFORM_TENANT_ID && principal.has_scope(authz::TENANT_READ) {
        Ok(())
    } else {
        Err(ControlError::Forbidden)
    }
}

fn audit_entry(
    principal: &TokenPrincipal,
    method: &str,
    path: &str,
    status: u16,
    extra: Value,
) -> AuditEntry {
    let mut detail = serde_json::Map::new();
    detail.insert("token_id".to_string(), json!(principal.token_id));
    detail.insert("method".to_string(), json!(method));
    detail.insert("path".to_string(), json!(path));
    detail.insert("status".to_string(), json!(status));
    if let Value::Object(extra) = extra {
        for (key, value) in extra {
            detail.insert(key, value);
        }
    }
    AuditEntry {
        tenant_id: principal.tenant_id,
        actor: format!("token:{}", principal.token_name),
        action: format!("{method} {path}"),
        resource: path.to_string(),
        detail: Value::Object(detail),
    }
}

fn marked_audited(mut response: Response) -> Response {
    response.extensions_mut().insert(ControlAuditWritten);
    response
}

async fn me(ControlPrincipal(principal): ControlPrincipal) -> Json<Value> {
    Json(json!({
        "token_id": principal.token_id,
        "token_name": principal.token_name,
        "tenant_id": principal.tenant_id,
        "scopes": principal.scopes,
        "platform": principal.tenant_id == PLATFORM_TENANT_ID,
    }))
}

async fn list_tenants(
    State(state): State<Arc<ConsoleState>>,
    ControlPrincipal(principal): ControlPrincipal,
) -> ControlResult<Json<Value>> {
    require_platform(&principal, authz::TENANT_READ)?;
    let store = store(&state)?;
    let tenants = store.list_tenants().await?;
    Ok(Json(json!({ "tenants": tenants })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateTenantRequest {
    name: String,
}

async fn create_tenant(
    State(state): State<Arc<ConsoleState>>,
    ControlPrincipal(principal): ControlPrincipal,
    JsonBody(req): JsonBody<CreateTenantRequest>,
) -> ControlResult<Response> {
    require_platform(&principal, authz::TENANT_WRITE)?;
    let store = store(&state)?;
    let path = "/control/tenants";
    let audit = audit_entry(
        &principal,
        "POST",
        path,
        201,
        json!({ "tenant_name": req.name.trim() }),
    );
    let tenant = store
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
    State(state): State<Arc<ConsoleState>>,
    ControlPrincipal(principal): ControlPrincipal,
    Path(tenant_id): Path<i64>,
    JsonBody(req): JsonBody<UpdateTenantRequest>,
) -> ControlResult<Response> {
    require_platform(&principal, authz::TENANT_WRITE)?;
    if req.name.is_none() && req.status.is_none() {
        return Err(ControlError::BadRequest(
            "at least one of name or status is required".to_string(),
        ));
    }
    let status = match req.status.as_deref() {
        None => None,
        Some("active") => Some(TenantStatus::Active),
        Some("disabled") => Some(TenantStatus::Disabled),
        Some(other) => {
            return Err(ControlError::BadRequest(format!(
                "invalid tenant status `{other}`; expected active or disabled"
            )));
        }
    };
    let store = store(&state)?;
    let path = format!("/control/tenants/{tenant_id}");
    let mut extra = json!({ "target_tenant_id": tenant_id });
    if let Some(name) = req.name.as_deref() {
        extra["name"] = json!(name.trim());
    }
    if let Some(status) = req.status.as_deref() {
        extra["status"] = json!(status);
    }
    let audit = audit_entry(&principal, "PATCH", &path, 200, extra);
    let tenant = store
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
    State(state): State<Arc<ConsoleState>>,
    ControlPrincipal(principal): ControlPrincipal,
    Path(tenant_id): Path<i64>,
) -> ControlResult<Json<Value>> {
    require_scope(&principal, authz::TOKEN_READ)?;
    ensure_tenant_access(&principal, tenant_id)?;
    let store = store(&state)?;
    let tokens = store.list_tokens(tenant_id).await?;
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
    State(state): State<Arc<ConsoleState>>,
    ControlPrincipal(principal): ControlPrincipal,
    Path(tenant_id): Path<i64>,
    JsonBody(req): JsonBody<IssueTokenRequest>,
) -> ControlResult<Response> {
    require_scope(&principal, authz::TOKEN_WRITE)?;
    ensure_tenant_access(&principal, tenant_id)?;
    authz::validate_known_scopes(&req.scopes)
        .map_err(|e| ControlError::BadRequest(e.to_string()))?;
    // Never allow a caller to mint a token more privileged than itself.
    for scope in &req.scopes {
        if !principal.has_scope(scope) {
            return Err(ControlError::Forbidden);
        }
    }
    if let Some(expires_at) = req.expires_at
        && expires_at <= rustpbx_tenant::now_ms()
    {
        return Err(ControlError::BadRequest(
            "expires_at must be in the future".to_string(),
        ));
    }
    let store = store(&state)?;
    let path = format!("/control/tenants/{tenant_id}/tokens");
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
    let issued = store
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
    let mut response = (StatusCode::CREATED, Json(response)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(marked_audited(response))
}

async fn revoke_token(
    State(state): State<Arc<ConsoleState>>,
    ControlPrincipal(principal): ControlPrincipal,
    Path((tenant_id, token_id)): Path<(i64, String)>,
) -> ControlResult<Response> {
    require_scope(&principal, authz::TOKEN_WRITE)?;
    ensure_tenant_access(&principal, tenant_id)?;
    let store = store(&state)?;
    let path = format!("/control/tenants/{tenant_id}/tokens/{token_id}");
    let audit = audit_entry(
        &principal,
        "DELETE",
        &path,
        200,
        json!({ "target_tenant_id": tenant_id, "token_id": &token_id }),
    );
    let revoked = store
        .revoke_token_with_audit(tenant_id, &token_id, &audit)
        .await?
        .0;
    Ok(marked_audited(
        Json(json!({ "revoked": revoked, "token_id": token_id })).into_response(),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuditQuery {
    limit: Option<i64>,
    before_id: Option<i64>,
    tenant_id: Option<i64>,
}

async fn list_audit(
    State(state): State<Arc<ConsoleState>>,
    ControlPrincipal(principal): ControlPrincipal,
    Query(query): Query<AuditQuery>,
) -> ControlResult<Json<Value>> {
    require_scope(&principal, authz::AUDIT_READ)?;
    let tenant_id = match query.tenant_id {
        Some(target) if target != principal.tenant_id => {
            if principal.tenant_id != PLATFORM_TENANT_ID
                || !principal.has_scope(authz::TENANT_READ)
            {
                return Err(ControlError::Forbidden);
            }
            target
        }
        _ => principal.tenant_id,
    };
    if let Some(before_id) = query.before_id
        && before_id <= 0
    {
        return Err(ControlError::BadRequest(
            "before_id must be positive".to_string(),
        ));
    }
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let store = store(&state)?;
    let rows = store.list_audit(tenant_id, limit, query.before_id).await?;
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
