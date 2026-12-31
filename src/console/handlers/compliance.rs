//! Console API for tenant compliance policies: destination/source country
//! restrictions, CDR retention and legal hold.

use crate::compliance::{
    TenantCompliancePolicy, purge_expired_call_records,
};
use crate::console::config_helpers::json_error;
use crate::console::middleware::AuthRequired;
use crate::console::tenant;
use crate::console::ConsoleState;
use crate::models::compliance::{ActiveModel, Column, Entity, format_country_list};
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use chrono::Utc;
use sea_orm::ActiveValue::Set;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, TransactionTrait};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tracing::{info, warn};

pub fn urls() -> Router<Arc<ConsoleState>> {
    Router::new()
        .route("/settings/compliance", get(get_policy).put(update_policy))
        .route("/settings/compliance/purge", post(run_purge))
}

/// Simple JSON body error; mirrors `handlers::bad_request` but returns JSON.
fn bad_request(message: &str) -> Response {
    json_error(StatusCode::BAD_REQUEST, message)
}

fn policy_json(policy: &TenantCompliancePolicy) -> Value {
    json!({
        "tenant_id": policy.tenant_id,
        "allowed_destination_countries": policy.allowed_destination_countries,
        "denied_destination_countries": policy.denied_destination_countries,
        "denied_source_countries": policy.denied_source_countries,
        "retention_days": policy.retention_days,
        "legal_hold": policy.legal_hold,
    })
}

fn validate_country_codes(codes: &[String]) -> Result<(), String> {
    for code in codes {
        let trimmed = code.trim();
        if trimmed.len() != 2 || !trimmed.chars().all(|c| c.is_ascii_alphabetic()) {
            return Err(format!(
                "invalid country code '{trimmed}' (expected ISO-3166 alpha-2)"
            ));
        }
    }
    Ok(())
}

pub async fn get_policy(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "security", "read").await {
        return resp;
    }
    let tenant_id = tenant::user_tenant_id(&user);
    match crate::compliance::load_tenant_policy(state.db(), tenant_id).await {
        Ok(Some(policy)) => axum::Json(policy_json(&policy)).into_response(),
        Ok(None) => {
            let default_policy = TenantCompliancePolicy {
                tenant_id,
                allowed_destination_countries: Vec::new(),
                denied_destination_countries: Vec::new(),
                denied_source_countries: Vec::new(),
                retention_days: 0,
                legal_hold: false,
            };
            axum::Json(policy_json(&default_policy)).into_response()
        }
        Err(err) => {
            warn!("failed to load compliance policy: {}", err);
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to load compliance policy",
            )
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CompliancePolicyPayload {
    #[serde(default)]
    pub allowed_destination_countries: Vec<String>,
    #[serde(default)]
    pub denied_destination_countries: Vec<String>,
    #[serde(default)]
    pub denied_source_countries: Vec<String>,
    #[serde(default)]
    pub retention_days: i64,
    #[serde(default)]
    pub legal_hold: bool,
}

pub async fn update_policy(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    axum::extract::Json(payload): axum::extract::Json<CompliancePolicyPayload>,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "security", "write").await {
        return resp;
    }
    for codes in [
        &payload.allowed_destination_countries,
        &payload.denied_destination_countries,
        &payload.denied_source_countries,
    ] {
        if let Err(err) = validate_country_codes(codes) {
            return bad_request(&err);
        }
    }
    if !(0..=3650).contains(&payload.retention_days) {
        return bad_request("retention_days must be between 0 and 3650");
    }
    let tenant_id = tenant::user_tenant_id(&user);
    let allowed = format_country_list(&payload.allowed_destination_countries);
    let denied_dest = format_country_list(&payload.denied_destination_countries);
    let denied_src = format_country_list(&payload.denied_source_countries);
    let tx = match state.db().begin().await {
        Ok(tx) => tx,
        Err(err) => {
            warn!("failed to begin compliance policy transaction: {}", err);
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to save compliance policy",
            );
        }
    };
    let existing = match Entity::find()
        .filter(Column::TenantId.eq(tenant_id))
        .one(&tx)
        .await
    {
        Ok(existing) => existing,
        Err(err) => {
            let _ = tx.rollback().await;
            warn!("failed to load compliance policy: {}", err);
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to save compliance policy",
            );
        }
    };
    let now = Utc::now();
    let updated: TenantCompliancePolicy = if let Some(model) = existing {
        let mut active: ActiveModel = model.into();
        active.allowed_destination_countries = Set(allowed.clone());
        active.denied_destination_countries = Set(denied_dest.clone());
        active.denied_source_countries = Set(denied_src.clone());
        active.retention_days = Set(payload.retention_days);
        active.legal_hold = Set(payload.legal_hold);
        active.updated_at = Set(now);
        active.updated_by = Set(Some(user.username.clone()));
        match active.update(&tx).await {
            Ok(model) => TenantCompliancePolicy::from_model(&model),
            Err(err) => {
                let _ = tx.rollback().await;
                warn!("failed to update compliance policy: {}", err);
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save compliance policy",
                );
            }
        }
    } else {
        let model = ActiveModel {
            tenant_id: Set(tenant_id),
            allowed_destination_countries: Set(allowed.clone()),
            denied_destination_countries: Set(denied_dest.clone()),
            denied_source_countries: Set(denied_src.clone()),
            retention_days: Set(payload.retention_days),
            legal_hold: Set(payload.legal_hold),
            updated_at: Set(now),
            updated_by: Set(Some(user.username.clone())),
            ..Default::default()
        };
        match model.insert(&tx).await {
            Ok(model) => TenantCompliancePolicy::from_model(&model),
            Err(err) => {
                let _ = tx.rollback().await;
                warn!("failed to insert compliance policy: {}", err);
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save compliance policy",
                );
            }
        }
    };
    let detail = json!({
        "allowed_destination_countries": updated.allowed_destination_countries,
        "denied_destination_countries": updated.denied_destination_countries,
        "denied_source_countries": updated.denied_source_countries,
        "retention_days": updated.retention_days,
        "legal_hold": updated.legal_hold,
    });
    if let Err(err) = tenant::audit_in_tx(
        &tx,
        &user,
        "PUT /settings/compliance",
        "/settings/compliance",
        detail,
    )
    .await
    {
        let _ = tx.rollback().await;
        warn!("failed to write compliance policy audit: {}", err);
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to save compliance policy",
        );
    }
    if let Err(err) = tx.commit().await {
        warn!("failed to commit compliance policy: {}", err);
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to save compliance policy",
        );
    }
    // Refresh the routing cache immediately so country restrictions apply to
    // new calls without waiting for the periodic loader.
    if let Some(server) = state.sip_server() {
        let routing = server.routing_state.read().clone();
        if let Some(cache) = &routing.compliance_cache {
            cache.upsert(updated.clone());
        }
    }
    info!(
        tenant_id,
        retention_days = updated.retention_days,
        legal_hold = updated.legal_hold,
        "updated tenant compliance policy"
    );
    tenant::mark_audited(axum::Json(policy_json(&updated)).into_response())
}

pub async fn run_purge(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "security", "write").await {
        return resp;
    }
    match purge_expired_call_records(state.db(), Utc::now()).await {
        Ok(summary) => {
            let detail = json!({
                "deleted": summary.deleted.iter().map(|(tenant, rows)| json!({"tenant_id": tenant, "rows": rows})).collect::<Vec<_>>(),
                "held": summary.held,
            });
            let actor = tenant::AuditActor::from_user(&user);
            if let Err(err) = tenant::audit_standalone(
                state.db(),
                &actor,
                "POST /settings/compliance/purge",
                "/settings/compliance/purge",
                &detail,
            )
            .await
            {
                warn!("failed to write purge audit: {}", err);
            }
            tenant::mark_audited(axum::Json(json!({"status": "ok", "result": detail})).into_response())
        }
        Err(err) => {
            warn!("compliance purge failed: {}", err);
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Retention purge failed",
            )
        }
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
    use crate::console::handlers::test_helpers::setup_state;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn compliance_policy_roundtrip_and_validation() {
        let state = setup_state().await;
        let user = state
            .create_user("compliance@example.com", "complianceadmin", "password123")
            .await
            .must();
        let session = state.session_cookie_header(&user, false).must();
        let token = session
            .to_str()
            .must()
            .split(';')
            .next()
            .must()
            .split_once('=')
            .must()
            .1
            .to_string();
        let app = crate::console::handlers::router(state.clone());
        let base = state.base_path().to_string();
        let request = Request::builder()
            .method("PUT")
            .uri(format!("{base}/settings/compliance"))
            .header("host", "localhost")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"allowed_destination_countries":["us","cn"],"denied_destination_countries":["kp"],"retention_days":90,"legal_hold":true}"#,
            ))
            .must();
        let response = app.clone().oneshot(request).await.must();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .must();
        let json: Value = serde_json::from_slice(&body).must();
        assert_eq!(json["allowed_destination_countries"], json!(["CN", "US"]));
        assert_eq!(json["retention_days"], 90);
        assert_eq!(json["legal_hold"], true);
        let stored = crate::compliance::load_tenant_policy(state.db(), 1)
            .await
            .must()
            .must();
        assert_eq!(stored.denied_destination_countries, vec!["KP".to_string()]);
        assert!(crate::compliance::tenant_legal_hold(state.db(), 1).await.must());

        // Invalid country code rejected and leaves the stored row untouched.
        let request = Request::builder()
            .method("PUT")
            .uri(format!("{base}/settings/compliance"))
            .header("host", "localhost")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(r#"{"allowed_destination_countries":["USA"]}"#))
            .must();
        let response = app.clone().oneshot(request).await.must();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let stored = crate::compliance::load_tenant_policy(state.db(), 1)
            .await
            .must()
            .must();
        assert_eq!(stored.retention_days, 90);

        // Invalid retention window rejected.
        let request = Request::builder()
            .method("PUT")
            .uri(format!("{base}/settings/compliance"))
            .header("host", "localhost")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(r#"{"retention_days":99999}"#))
            .must();
        let response = app.clone().oneshot(request).await.must();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
