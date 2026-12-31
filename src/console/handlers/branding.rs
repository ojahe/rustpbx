//! Console API for per-tenant branding (site name, login title, logo/icon
//! URLs, theme color, footer, background, custom CSS). Branding is
//! display-only: it never participates in authentication or authorization.

use crate::branding::{brand_from_model, format_domain_list, normalize_host};
use crate::console::config_helpers::json_error;
use crate::console::middleware::AuthRequired;
use crate::console::tenant;
use crate::console::ConsoleState;
use crate::models::branding::{ActiveModel, Column, Entity};
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use chrono::Utc;
use sea_orm::ActiveValue::Set;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, TransactionTrait};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tracing::{info, warn};

pub fn urls() -> Router<Arc<ConsoleState>> {
    Router::new().route("/settings/branding", get(get_branding).put(update_branding))
}

fn bad_request(message: &str) -> Response {
    json_error(StatusCode::BAD_REQUEST, message)
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct BrandingPayload {
    #[serde(default)]
    pub site_name: String,
    #[serde(default)]
    pub login_title: String,
    #[serde(default)]
    pub logo_url: String,
    #[serde(default)]
    pub logo_mini_url: String,
    #[serde(default)]
    pub favicon_url: String,
    #[serde(default)]
    pub primary_color: String,
    #[serde(default)]
    pub footer_text: String,
    #[serde(default)]
    pub login_background_url: String,
    #[serde(default)]
    pub custom_css: String,
    #[serde(default)]
    pub domains: Vec<String>,
}

fn branding_json(
    tenant_id: i64,
    site_name: &str,
    login_title: &str,
    logo_url: &str,
    logo_mini_url: &str,
    favicon_url: &str,
    primary_color: &str,
    footer_text: &str,
    login_background_url: &str,
    custom_css: &str,
    domains: &[String],
) -> Value {
    json!({
        "tenant_id": tenant_id,
        "site_name": site_name,
        "login_title": login_title,
        "logo_url": logo_url,
        "logo_mini_url": logo_mini_url,
        "favicon_url": favicon_url,
        "primary_color": primary_color,
        "footer_text": footer_text,
        "login_background_url": login_background_url,
        "custom_css": custom_css,
        "domains": domains,
    })
}

fn model_json(model: &crate::models::branding::Model) -> Value {
    branding_json(
        model.tenant_id,
        &model.site_name,
        &model.login_title,
        &model.logo_url,
        &model.logo_mini_url,
        &model.favicon_url,
        &model.primary_color,
        &model.footer_text,
        &model.login_background_url,
        &model.custom_css,
        &crate::branding::parse_domain_list(&model.domains),
    )
}

fn validate_url(field: &str, value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Ok(());
    }
    if value.len() > 512 {
        return Err(format!("{field} must be at most 512 characters"));
    }
    if value.starts_with("http://") || value.starts_with("https://") || value.starts_with('/') {
        Ok(())
    } else {
        Err(format!(
            "{field} must be an http(s) URL or an absolute path"
        ))
    }
}

fn validate_color(value: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed.len() > 64
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "#(),.% -".contains(c))
    {
        return Err("primary_color must be a plain CSS color value".to_string());
    }
    Ok(())
}

fn validate_domains(domains: &[String]) -> Result<Vec<String>, String> {
    if domains.len() > 32 {
        return Err("at most 32 domains are allowed".to_string());
    }
    let mut normalized = Vec::with_capacity(domains.len());
    for raw in domains {
        if raw.contains("://") || raw.chars().any(|c| c.is_whitespace()) {
            return Err(format!("invalid domain '{raw}'"));
        }
        let host = normalize_host(raw);
        if host.is_empty()
            || host.len() > 253
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_')
        {
            return Err(format!("invalid domain '{raw}'"));
        }
        normalized.push(host);
    }
    Ok(normalized)
}

pub async fn get_branding(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "system", "read").await {
        return resp;
    }
    let tenant_id = tenant::user_tenant_id(&user);
    match Entity::find()
        .filter(Column::TenantId.eq(tenant_id))
        .one(state.db())
        .await
    {
        Ok(Some(model)) => axum::Json(model_json(&model)).into_response(),
        Ok(None) => axum::Json(branding_json(
            tenant_id,
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            &[],
        ))
        .into_response(),
        Err(err) => {
            warn!("failed to load tenant branding: {}", err);
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to load tenant branding",
            )
        }
    }
}

pub async fn update_branding(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    axum::extract::Json(payload): axum::extract::Json<BrandingPayload>,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "system", "write").await {
        return resp;
    }
    if payload.site_name.chars().count() > 128 {
        return bad_request("site_name must be at most 128 characters");
    }
    if payload.login_title.chars().count() > 256 {
        return bad_request("login_title must be at most 256 characters");
    }
    if payload.footer_text.chars().count() > 512 {
        return bad_request("footer_text must be at most 512 characters");
    }
    if payload.custom_css.len() > 20_000 {
        return bad_request("custom_css must be at most 20000 characters");
    }
    for (field, value) in [
        ("logo_url", payload.logo_url.as_str()),
        ("logo_mini_url", payload.logo_mini_url.as_str()),
        ("favicon_url", payload.favicon_url.as_str()),
        ("login_background_url", payload.login_background_url.as_str()),
    ] {
        if let Err(err) = validate_url(field, value) {
            return bad_request(&err);
        }
    }
    if let Err(err) = validate_color(&payload.primary_color) {
        return bad_request(&err);
    }
    let domains = match validate_domains(&payload.domains) {
        Ok(domains) => domains,
        Err(err) => return bad_request(&err),
    };
    let tenant_id = tenant::user_tenant_id(&user);
    let domains_csv = format_domain_list(&domains);
    let tx = match state.db().begin().await {
        Ok(tx) => tx,
        Err(err) => {
            warn!("failed to begin branding transaction: {}", err);
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to save tenant branding",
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
            warn!("failed to load tenant branding: {}", err);
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to save tenant branding",
            );
        }
    };
    let now = Utc::now();
    let saved = if let Some(model) = existing {
        let mut active: ActiveModel = model.into();
        active.site_name = Set(payload.site_name.clone());
        active.login_title = Set(payload.login_title.clone());
        active.logo_url = Set(payload.logo_url.clone());
        active.logo_mini_url = Set(payload.logo_mini_url.clone());
        active.favicon_url = Set(payload.favicon_url.clone());
        active.primary_color = Set(payload.primary_color.clone());
        active.footer_text = Set(payload.footer_text.clone());
        active.login_background_url = Set(payload.login_background_url.clone());
        active.custom_css = Set(payload.custom_css.clone());
        active.domains = Set(domains_csv.clone());
        active.updated_at = Set(now);
        active.updated_by = Set(Some(user.username.clone()));
        match active.update(&tx).await {
            Ok(model) => model,
            Err(err) => {
                let _ = tx.rollback().await;
                warn!("failed to update tenant branding: {}", err);
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save tenant branding",
                );
            }
        }
    } else {
        let active = ActiveModel {
            tenant_id: Set(tenant_id),
            site_name: Set(payload.site_name.clone()),
            login_title: Set(payload.login_title.clone()),
            logo_url: Set(payload.logo_url.clone()),
            logo_mini_url: Set(payload.logo_mini_url.clone()),
            favicon_url: Set(payload.favicon_url.clone()),
            primary_color: Set(payload.primary_color.clone()),
            footer_text: Set(payload.footer_text.clone()),
            login_background_url: Set(payload.login_background_url.clone()),
            custom_css: Set(payload.custom_css.clone()),
            domains: Set(domains_csv.clone()),
            updated_at: Set(now),
            updated_by: Set(Some(user.username.clone())),
            ..Default::default()
        };
        match active.insert(&tx).await {
            Ok(model) => model,
            Err(err) => {
                let _ = tx.rollback().await;
                warn!("failed to insert tenant branding: {}", err);
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save tenant branding",
                );
            }
        }
    };
    let detail = json!({
        "site_name": saved.site_name,
        "login_title": saved.login_title,
        "logo_url": saved.logo_url,
        "logo_mini_url": saved.logo_mini_url,
        "favicon_url": saved.favicon_url,
        "primary_color": saved.primary_color,
        "footer_text": saved.footer_text,
        "login_background_url": saved.login_background_url,
        "domains": domains,
    });
    if let Err(err) = tenant::audit_in_tx(
        &tx,
        &user,
        "PUT /settings/branding",
        "/settings/branding",
        detail,
    )
    .await
    {
        let _ = tx.rollback().await;
        warn!("failed to write branding audit: {}", err);
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to save tenant branding",
        );
    }
    if let Err(err) = tx.commit().await {
        warn!("failed to commit tenant branding: {}", err);
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to save tenant branding",
        );
    }
    // Update the display cache immediately so pages reflect the new brand
    // without waiting for the periodic loader.
    state
        .branding_cache()
        .upsert(tenant_id, brand_from_model(&saved), &domains);
    info!(tenant_id, "updated tenant branding");
    tenant::mark_audited(axum::Json(model_json(&saved)).into_response())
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

    async fn login_cookie(app: &axum::Router, state: &ConsoleState) -> (String, String) {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("{}/login", state.base_path()))
                    .header("host", "localhost")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from("identifier=brandadmin&password=password123"))
                    .must(),
            )
            .await
            .must();
        assert!(response.status().is_redirection());
        let cookies: Vec<String> = response
            .headers()
            .get_all(axum::http::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .map(|value| value.split(';').next().unwrap_or("").to_string())
            .collect();
        let session = cookies
            .iter()
            .find(|c| c.starts_with("rustpbx_session="))
            .cloned()
            .must();
        let session_value = session.split_once('=').must().1.to_string();
        let brand = cookies
            .iter()
            .find(|c| c.starts_with("rustpbx_last_tenant="))
            .cloned()
            .must();
        (session_value, brand)
    }

    #[tokio::test]
    async fn branding_roundtrip_renders_login_and_console_and_is_cached() {
        let state = setup_state().await;
        state
            .create_user("brandadmin@example.com", "brandadmin", "password123")
            .await
            .must();
        let app = crate::console::handlers::router(state.clone());
        let base = state.base_path().to_string();
        let (session, _) = login_cookie(&app, &state).await;

        // Defaults before any branding row exists.
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("{base}/settings/branding"))
                    .header("host", "localhost")
                    .header("authorization", format!("Bearer {session}"))
                    .body(Body::empty())
                    .must(),
            )
            .await
            .must();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .must();
        let json: Value = serde_json::from_slice(&body).must();
        assert_eq!(json["tenant_id"], 1);
        assert_eq!(json["domains"], json!([]));

        // Save branding.
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("{base}/settings/branding"))
                    .header("host", "localhost")
                    .header("authorization", format!("Bearer {session}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r##"{
                            "site_name": "Acme Cloud PBX",
                            "login_title": "Welcome to Acme",
                            "logo_url": "https://cdn.example.com/acme-logo.png",
                            "favicon_url": "https://cdn.example.com/acme.ico",
                            "primary_color": "#e11d48",
                            "footer_text": "Acme Corp",
                            "login_background_url": "/static/acme-bg.jpg",
                            "custom_css": ".acme { color: red; }",
                            "domains": ["PBX.Example.com:8443", "acme.example.com"]
                        }"##,
                    ))
                    .must(),
            )
            .await
            .must();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .must();
        let json: Value = serde_json::from_slice(&body).must();
        assert_eq!(json["site_name"], "Acme Cloud PBX");
        assert_eq!(json["domains"], json!(["acme.example.com", "pbx.example.com"]));
        assert_eq!(json["tenant_id"], 1);

        // Cache updated immediately (display-only).
        let cache = state.branding_cache();
        assert_eq!(
            cache.brand_for_tenant(1).must().site_name,
            "Acme Cloud PBX"
        );
        assert_eq!(cache.tenant_for_host("PBX.Example.com"), Some(1));

        // Login page with the last-tenant display cookie renders the brand.
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("{base}/login"))
                    .header("host", "localhost")
                    .header("cookie", "rustpbx_last_tenant=1")
                    .body(Body::empty())
                    .must(),
            )
            .await
            .must();
        let html = String::from_utf8(
            axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .must()
                .to_vec(),
        )
        .must();
        assert!(html.contains("Acme Cloud PBX"));
        assert!(html.contains("acme-logo.png"));
        assert!(html.contains("--brand-primary: #e11d48"));
        assert!(html.contains("Welcome to Acme"));

        // Console page for the signed-in tenant renders the brand. Refresh the
        // cache from the database first (as the background loader does) so the
        // user → tenant mapping is populated.
        crate::branding::refresh_branding_cache(state.db(), state.branding_cache()).await;
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("{base}/"))
                    .header("host", "localhost")
                    .header("cookie", format!("rustpbx_session={session}"))
                    .body(Body::empty())
                    .must(),
            )
            .await
            .must();
        let html = String::from_utf8(
            axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .must()
                .to_vec(),
        )
        .must();
        assert!(html.contains("Acme Cloud PBX"));

        // Login response carries the display-only cookie for the tenant.
        let (_, brand_cookie) = login_cookie(&app, &state).await;
        assert_eq!(brand_cookie, "rustpbx_last_tenant=1");

        // Invalid values are rejected and leave stored branding untouched.
        for (payload, label) in [
            (r#"{"primary_color":"red;<script>"}"#, "color"),
            (r#"{"logo_url":"javascript:alert(1)"}"#, "url"),
            (r#"{"domains":["http://bad host"]}"#, "domain"),
            (r#"{"custom_css":"x"}"#, "css-length"),
        ] {
            let body = if label == "css-length" {
                format!("{{\"custom_css\":\"{}\"}}", "x".repeat(20_001))
            } else {
                payload.to_string()
            };
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("PUT")
                        .uri(format!("{base}/settings/branding"))
                        .header("host", "localhost")
                        .header("authorization", format!("Bearer {session}"))
                        .header("content-type", "application/json")
                        .body(Body::from(body))
                        .must(),
                )
                .await
                .must();
            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "invalid payload ({label}) must be rejected"
            );
        }
        let stored = Entity::find()
            .filter(Column::TenantId.eq(1))
            .one(state.db())
            .await
            .must()
            .must();
        assert_eq!(stored.site_name, "Acme Cloud PBX");
    }

    #[tokio::test]
    async fn branding_display_cookie_does_not_grant_access() {
        let state = setup_state().await;
        state
            .create_user("brandadmin2@example.com", "brandadmin2", "password123")
            .await
            .must();
        let app = crate::console::handlers::router(state.clone());
        let base = state.base_path().to_string();
        // Forged display cookie without a session must still redirect to login.
        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("{base}/"))
                    .header("host", "localhost")
                    .header("cookie", "rustpbx_last_tenant=999")
                    .body(Body::empty())
                    .must(),
            )
            .await
            .must();
        assert!(response.status().is_redirection());
        let location = response.headers()[axum::http::header::LOCATION]
            .to_str()
            .must();
        assert!(location.contains("/login"));
    }
}
