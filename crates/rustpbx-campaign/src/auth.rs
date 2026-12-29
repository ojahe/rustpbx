use crate::{
    error::{ApiError, ApiResult},
    state::CampaignState,
};
use axum::{
    extract::{FromRequestParts, Request, State},
    http::{HeaderMap, Method, header, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
};
use rustpbx_authz as authz;
use rustpbx_tenant::{AuditEntry as TenantAuditEntry, PLATFORM_TENANT_ID, TokenPrincipal};
use tracing::error;

/// Marker inserted into a handler's response when the handler already wrote
/// the audit record inside the same transaction as the business mutation.
#[derive(Debug, Clone, Copy)]
pub struct AuditWritten;

/// Build an audit entry for an admin mutation that will be committed in the
/// same transaction as the business write.
pub fn audit_entry(
    principal: &AuthPrincipal,
    method: &str,
    path: &str,
    status: u16,
    extra: serde_json::Value,
) -> TenantAuditEntry {
    let mut detail = serde_json::Map::new();
    detail.insert(
        "token_id".to_string(),
        serde_json::json!(principal.0.token_id),
    );
    detail.insert("method".to_string(), serde_json::json!(method));
    detail.insert("path".to_string(), serde_json::json!(path));
    detail.insert("status".to_string(), serde_json::json!(status));
    if let serde_json::Value::Object(extra) = extra {
        for (key, value) in extra {
            detail.insert(key, value);
        }
    }
    TenantAuditEntry {
        tenant_id: principal.tenant_id(),
        actor: format!("token:{}", principal.0.token_name),
        action: format!("{method} {path}"),
        resource: path.to_string(),
        detail: serde_json::Value::Object(detail),
    }
}

/// Verified database-token principal attached to the request by
/// [`authz_middleware`]. Handlers can extract it directly when they need the
/// token identity or scopes beyond the tenant id.
#[derive(Debug, Clone)]
pub struct AuthPrincipal(pub TokenPrincipal);

impl AuthPrincipal {
    pub fn tenant_id(&self) -> i64 {
        self.0.tenant_id
    }

    pub fn scopes(&self) -> &[String] {
        &self.0.scopes
    }

    pub fn is_platform(&self) -> bool {
        self.0.tenant_id == PLATFORM_TENANT_ID
    }

    pub fn require_scope(&self, scope: &str) -> ApiResult<()> {
        if self.0.has_scope(scope) {
            Ok(())
        } else {
            Err(ApiError::Forbidden)
        }
    }
}

/// Logical tenant id resolved from the authenticated database token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tenant(pub i64);

impl FromRequestParts<CampaignState> for AuthPrincipal {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &CampaignState,
    ) -> Result<Self, Self::Rejection> {
        if let Some(principal) = parts.extensions.get::<AuthPrincipal>() {
            return Ok(principal.clone());
        }
        // Fallback for handlers invoked outside the middleware pipeline.
        let token = extract_token(&parts.headers).ok_or(ApiError::Unauthorized)?;
        state.ensure_migrated().await?;
        let principal = state
            .tenant_store
            .authenticate(&token)
            .await?
            .ok_or(ApiError::Unauthorized)?;
        let principal = AuthPrincipal(principal);
        parts.extensions.insert(principal.clone());
        Ok(principal)
    }
}

impl FromRequestParts<CampaignState> for Tenant {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &CampaignState,
    ) -> Result<Self, Self::Rejection> {
        let principal = AuthPrincipal::from_request_parts(parts, state).await?;
        Ok(Self(principal.tenant_id()))
    }
}

pub fn extract_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-campaign-token")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .or_else(|| {
            headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(|value| value.trim().to_string())
        })
        .filter(|token| !token.is_empty())
}

/// Scope required for a protected route, based on method + path. Internal
/// endpoints (`/internal/*`) are never wrapped by this middleware.
fn required_scope(method: &Method, path: &str) -> Option<&'static str> {
    // MCP tools/call is always POST but may invoke read-only tools; the MCP
    // handler enforces each tool's own scope from the authenticated principal.
    if path == "/mcp" || path.ends_with("/mcp") {
        return None;
    }
    let is_read = matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    let is_billing_route = path.find("/billing").is_some_and(|idx| {
        let rest = &path[idx + "/billing".len()..];
        rest.is_empty() || rest.starts_with('/')
    });
    if is_billing_route {
        return Some(if is_read {
            authz::BILLING_READ
        } else {
            authz::BILLING_WRITE
        });
    }
    let admin_rest = path.find("/admin").map(|idx| &path[idx + "/admin".len()..]);
    if let Some(rest) = admin_rest {
        let rest = if rest.is_empty() { "/" } else { rest };
        if rest == "/me" {
            return None;
        }
        if rest.contains("/tokens") {
            return Some(if is_read {
                authz::TOKEN_READ
            } else {
                authz::TOKEN_WRITE
            });
        }
        if rest.ends_with("/audit") || rest.contains("/audit?") {
            return Some(authz::AUDIT_READ);
        }
        if rest.starts_with("/tenants") {
            return Some(if is_read {
                authz::TENANT_READ
            } else {
                authz::TENANT_WRITE
            });
        }
        return Some(authz::TENANT_READ);
    }
    if is_read {
        Some(authz::CAMPAIGN_READ)
    } else {
        Some(authz::CAMPAIGN_WRITE)
    }
}

struct AuditEntry {
    tenant_id: i64,
    actor: String,
    action: String,
    resource: String,
    detail: serde_json::Value,
}

/// Single authentication/authorization gate for all protected campaign APIs:
/// 1. resolve the bearer token against the database (hash lookup, active
///    tenant, not revoked, not expired);
/// 2. enforce the route/method scope;
/// 3. attach the principal for handlers;
/// 4. persist an audit record for every authenticated mutation.
pub async fn authz_middleware(
    State(state): State<CampaignState>,
    mut req: Request,
    next: Next,
) -> Response {
    let Some(token) = extract_token(req.headers()) else {
        return ApiError::Unauthorized.into_response();
    };
    if let Err(error) = state.ensure_migrated().await {
        return error.into_response();
    }
    let principal = match state.tenant_store.authenticate(&token).await {
        Ok(Some(principal)) => principal,
        Ok(None) => return ApiError::Unauthorized.into_response(),
        Err(error) => return ApiError::from(error).into_response(),
    };

    let method = req.method().clone();
    let path = req.uri().path().to_string();
    if let Some(required) = required_scope(&method, &path)
        && !principal.has_scope(required)
    {
        return ApiError::Forbidden.into_response();
    }

    let audit = if matches!(method, Method::GET | Method::HEAD | Method::OPTIONS) {
        None
    } else {
        Some(AuditEntry {
            tenant_id: principal.tenant_id,
            actor: format!("token:{}", principal.token_name),
            action: format!("{} {}", method.as_str(), path),
            resource: path.clone(),
            detail: serde_json::json!({
                "token_id": principal.token_id,
                "method": method.as_str(),
                "path": path,
            }),
        })
    };

    req.extensions_mut().insert(AuthPrincipal(principal));
    let response = next.run(req).await;

    if response.extensions().get::<AuditWritten>().is_some() {
        return response;
    }

    if let Some(mut entry) = audit {
        let status = response.status().as_u16();
        if let Some(detail) = entry.detail.as_object_mut() {
            detail.insert("status".to_string(), serde_json::json!(status));
        }
        if let Err(error) = state
            .tenant_store
            .insert_audit(
                entry.tenant_id,
                &entry.actor,
                &entry.action,
                &entry.resource,
                &entry.detail,
            )
            .await
        {
            error!(%error, "failed to persist control-plane audit record");
        }
    }
    response
}
