use crate::console::{ConsoleState, ReloadTarget};
use axum::{Json, Router, extract::State, response::IntoResponse, routing::get};
use http::StatusCode;
use serde_json::json;
use std::sync::Arc;

pub mod addons;
pub mod ai;
pub mod branding;
pub mod call_control;
pub mod call_record;
pub mod compliance;
pub mod copilot;
pub mod dashboard;
pub mod diagnostics;
pub mod error_codes;
pub mod extension;
pub mod federation;
pub mod forms;
pub mod licenses;
pub mod locales;
pub mod mcp;
pub mod mfa;
pub mod metrics;
pub mod notifications;
pub mod passkey;
pub mod presence;
pub mod reports;
pub mod routing;
pub mod setting;
pub mod sip_trunk;
mod sip_trunk_tenants;
pub mod security;
pub mod sipflow;
pub mod tenants;
pub mod user;
pub mod utils;

pub fn bad_request(message: impl Into<String>) -> axum::response::Response {
    crate::console::config_helpers::json_error(StatusCode::BAD_REQUEST, message)
}

#[allow(clippy::result_large_err)]
pub fn require_field(
    value: &Option<String>,
    field: &str,
) -> Result<String, axum::response::Response> {
    normalize_optional_string(value).ok_or_else(|| bad_request(format!("{} is required", field)))
}

pub fn normalize_optional_string(value: &Option<String>) -> Option<String> {
    value
        .as_ref()
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .map(|v| v.to_string())
}

pub fn sanitize_optional_string(value: Option<String>) -> Option<String> {
    normalize_optional_string(&value)
}

pub fn router(state: Arc<ConsoleState>) -> Router {
    let base_path = state.base_path().to_string();
    let api_prefix = state.api_prefix().to_string();

    // Page routes (nested under base_path)
    let mut page_routes = Router::new()
        .merge(user::urls())
        .merge(federation::urls())
        .merge(passkey::urls())
        .merge(compliance::urls())
        .merge(branding::urls())
        .merge(ai::urls())
        .merge(copilot::urls())
        .merge(extension::urls())
        .merge(sip_trunk::urls())
        .merge(setting::urls())
        .merge(routing::urls())
        .merge(call_record::urls())
        .merge(diagnostics::urls())
        .merge(error_codes::urls())
        .merge(call_control::urls())
        .merge(addons::urls())
        .merge(licenses::urls())
        .merge(sipflow::urls())
        .merge(notifications::urls())
        .merge(security::urls())
        .merge(metrics::urls())
        .merge(reports::urls())
        .merge(tenants::urls());

    // Addon page routes (collected at runtime via Addon trait hooks).
    if let Some(app_state) = state.app_state() {
        let config = app_state.config();
        for r in app_state
            .addon_registry
            .get_console_page_routes(&state, &config)
        {
            page_routes = page_routes.merge(r);
        }
        if app_state.addon_registry.has_commercial() {
            page_routes = page_routes.merge(mfa::urls());
        }
    }

    // API routes were unified into src/api/mod.rs (single /api tree with
    // api_auth_middleware). See `api::router`.
    let api_routes = Router::new();

    Router::new()
        .route(&format!("{base_path}/"), get(self::dashboard::dashboard))
        .route(
            &format!("{base_path}/dashboard/data"),
            get(self::dashboard::dashboard_data),
        )
        .nest(&base_path, page_routes)
        .nest(&api_prefix, api_routes)
        // CSRF protection on all console mutations (POST/PUT/PATCH/DELETE).
        // Auth endpoints (login/register/reset/forgot/logout) are exempt
        // inside csrf_guard itself; they rely on SameSite=Lax.
        .layer(axum::middleware::from_fn(
            crate::console::middleware::csrf_guard,
        ))
        // Tenant audit for console page mutations that were not audited in
        // the same transaction as their business write (including failures).
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::console::tenant::console_audit_middleware,
        ))
        .with_state(state)
}

pub async fn pending_reloads_handler(State(state): State<Arc<ConsoleState>>) -> impl IntoResponse {
    let targets = state.pending_reload_targets();
    Json(json!({
        "pending": {
            "routes": targets.contains(&ReloadTarget::Routes),
            "trunks": targets.contains(&ReloadTarget::Trunks),
            "queues": targets.contains(&ReloadTarget::Queues),
            "app": targets.contains(&ReloadTarget::App),
            "acl": targets.contains(&ReloadTarget::Acl),
        }
    }))
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_helpers {
    use crate::{config::ConsoleConfig, console::ConsoleState, models::migration::Migrator};
    use sea_orm::{ConnectOptions, Database};
    use sea_orm_migration::MigratorTrait;
    use std::sync::Arc;

    pub async fn setup_state() -> Arc<ConsoleState> {
        setup_state_with_config(ConsoleConfig::default()).await
    }

    pub async fn setup_state_with_config(config: ConsoleConfig) -> Arc<ConsoleState> {
        // One pooled connection for an in-memory database: a multi-connection
        // pool under a saturated test runner can stall the acquire past the
        // 30s timeout (production-shaped `ConnectionAcquire(Timeout)` flake),
        // and :memory: per-connection storage divergence is a footgun anyway.
        let mut opts = ConnectOptions::new("sqlite::memory:");
        opts.max_connections(1);
        let db = Database::connect(opts)
            .await
            .expect("connect sqlite memory");
        Migrator::up(&db, None).await.expect("run migrations");
        ConsoleState::initialize(db, config, None)
            .await
            .expect("initialize console state")
    }

    pub fn superuser() -> crate::models::user::Model {
        let mut user = user_in_tenant(1, 1, true);
        user.username = "admin".into();
        user.email = "admin@rustpbx.com".into();
        user
    }

    pub fn unprivileged_user() -> crate::models::user::Model {
        let mut user = user_in_tenant(2, 1, false);
        user.username = "user".into();
        user.email = "user@rustpbx.com".into();
        user
    }

    /// Test principal belonging to `tenant_id`.
    pub fn user_in_tenant(
        id: i64,
        tenant_id: i64,
        is_superuser: bool,
    ) -> crate::models::user::Model {
        let now = chrono::Utc::now();
        crate::models::user::Model {
            id,
            tenant_id,
            email: format!("user{}@rustpbx.com", id),
            username: format!("user{}", id),
            password_hash: "hashed".into(),
            reset_token: None,
            reset_token_expires: None,
            last_login_at: None,
            last_login_ip: None,
            created_at: now,
            updated_at: now,
            is_active: true,
            is_staff: is_superuser,
            is_superuser,
            mfa_enabled: false,
            mfa_secret: None,
            session_epoch: 0,
            auth_source: "local".into(),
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

    use super::test_helpers::setup_state;
    use super::*;
    use axum::{body::to_bytes, extract::State, http::StatusCode};

    #[tokio::test]
    async fn pending_reloads_handler_false_initially() {
        let state = setup_state().await;
        let response = pending_reloads_handler(State(state)).await.into_response();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.must();
        let v: serde_json::Value = serde_json::from_slice(&body).must();
        assert_eq!(v["pending"]["routes"], false);
        assert_eq!(v["pending"]["trunks"], false);
    }

    #[tokio::test]
    async fn pending_reloads_handler_true_after_mark() {
        let state = setup_state().await;
        state.mark_pending_reload(ReloadTarget::Routes);

        let response = pending_reloads_handler(State(state)).await.into_response();
        let body = to_bytes(response.into_body(), usize::MAX).await.must();
        let v: serde_json::Value = serde_json::from_slice(&body).must();
        assert_eq!(v["pending"]["routes"], true);
        assert_eq!(v["pending"]["trunks"], false);
    }
}
