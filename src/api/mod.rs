use crate::auth::DynTokenValidator;
use crate::config::ControlBootstrapTokenConfig;
use crate::console::ConsoleState;
use crate::console::middleware::ApiTokenAuth;
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use rustpbx_tenant::{TenantStore, TokenPrincipal};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

pub mod control;

/// Control-plane principal resolved from a database token (see
/// [`rustpbx_tenant::TenantStore::authenticate`]). Handlers that need the
/// caller's tenant id or scopes can extract this extension.
#[derive(Debug, Clone)]
pub struct ControlPlanePrincipal(pub TokenPrincipal);

impl ControlPlanePrincipal {
    pub fn tenant_id(&self) -> i64 {
        self.0.tenant_id
    }

    pub fn scopes(&self) -> &[String] {
        &self.0.scopes
    }
}

/// Connect the main control-plane store against the same database URL used by
/// the rest of RustPBX and apply its idempotent schema. SQLite paths are
/// normalized/prepared the same way as the SeaORM connection so Windows
/// backslash paths and missing parent directories keep working.
pub async fn connect_control_plane_store(
    database_url: &str,
) -> anyhow::Result<TenantStore> {
    sqlx::any::install_default_drivers();
    let normalized = crate::models::normalize_sqlite_url(database_url);
    let url = normalized.as_ref();
    if url.starts_with("sqlite://") {
        crate::models::prepare_sqlite_database(url).await?;
    }
    let connect_url = sqlite_any_connect_url(url);
    let in_memory = connect_url == ":memory:"
        || connect_url == "sqlite::memory:"
        || connect_url.starts_with("sqlite::memory:");
    let pool = sqlx::any::AnyPoolOptions::new()
        .max_connections(if in_memory { 1 } else { 4 })
        .connect(&connect_url)
        .await
        .map_err(|e| anyhow::anyhow!("failed to connect control-plane database: {e}"))?;
    let store = TenantStore::new(pool);
    store
        .ensure_schema()
        .await
        .map_err(|e| anyhow::anyhow!("failed to initialize control-plane schema: {e}"))?;
    Ok(store)
}

/// `sqlx`'s `Any` driver round-trips the URL through `url::Url`, which parses
/// a Windows drive letter in `sqlite://C:/path` as an empty-port authority
/// and serializes it as `sqlite://C/path`. Percent-encoding the colon keeps
/// the authority opaque so the sqlite driver (which percent-decodes before
/// opening the file) receives the original `C:/path`.
fn sqlite_any_connect_url(url: &str) -> String {
    let Some(rest) = url.strip_prefix("sqlite://") else {
        return url.to_string();
    };
    let bytes = rest.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let mut out = String::with_capacity(url.len() + 2);
        out.push_str("sqlite://");
        out.push(bytes[0] as char);
        out.push_str("%3A");
        out.push_str(&rest[2..]);
        return out;
    }
    url.to_string()
}

/// Validate `[[console.control_bootstrap_tokens]]` before touching the
/// database so misconfiguration fails startup with a clear message.
pub fn validate_control_bootstrap_tokens(
    tokens: &[ControlBootstrapTokenConfig],
) -> anyhow::Result<()> {
    let mut seen = std::collections::HashSet::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.token.trim().is_empty() {
            anyhow::bail!("console.control_bootstrap_tokens[{index}].token must not be empty");
        }
        if token.token.trim() != token.token {
            anyhow::bail!(
                "console.control_bootstrap_tokens[{index}].token must not contain leading or trailing whitespace"
            );
        }
        if token.tenant_id <= 0 {
            anyhow::bail!("console.control_bootstrap_tokens[{index}].tenant_id must be positive");
        }
        if token.name.trim().is_empty() {
            anyhow::bail!("console.control_bootstrap_tokens[{index}].name must not be empty");
        }
        if let Some(tenant_name) = &token.tenant_name
            && tenant_name.trim().is_empty()
        {
            anyhow::bail!(
                "console.control_bootstrap_tokens[{index}].tenant_name must not be empty"
            );
        }
        if !seen.insert(token.token.as_str()) {
            anyhow::bail!(
                "console.control_bootstrap_tokens contains duplicate token for tenant {}",
                token.tenant_id
            );
        }
        rustpbx_authz::validate_known_scopes(&token.scopes).map_err(|e| {
            anyhow::anyhow!("console.control_bootstrap_tokens[{index}].scopes: {e}")
        })?;
        if let Some(expires_at) = token.expires_at
            && expires_at <= 0
        {
            anyhow::bail!(
                "console.control_bootstrap_tokens[{index}].expires_at must be positive millis"
            );
        }
    }
    Ok(())
}

/// Seed validated bootstrap tokens into the control-plane store. Tokens are
/// stored as hashes only; existing rows are never overwritten, so a revoked
/// bootstrap token is not revived by a restart.
pub async fn seed_control_plane_bootstrap_tokens(
    store: &TenantStore,
    tokens: &[ControlBootstrapTokenConfig],
) -> anyhow::Result<()> {
    validate_control_bootstrap_tokens(tokens)?;
    for token in tokens {
        if let Some(tenant_name) = token.tenant_name.as_deref() {
            store
                .ensure_bootstrap_tenant(token.tenant_id, tenant_name)
                .await?;
        }
        store
            .seed_token(
                token.tenant_id,
                &token.name,
                &token.token,
                &token.scopes,
                token.expires_at,
            )
            .await?;
    }
    Ok(())
}

/// Derive a stable synthetic principal id from the token material. Negative so
/// it can never collide with a real `rustpbx_users.id`; the API token scope map
/// on [`ConsoleState`] is keyed by this id.
fn synthetic_id_for_token(token: &str) -> i64 {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(token.as_bytes());
    let mut id: i64 = 0;
    for byte in digest.iter().take(8) {
        id = (id << 8) | *byte as i64;
    }
    id & i64::MAX | i64::MIN // force negative, keep 63 bits of entropy
}

pub fn router(state: Arc<ConsoleState>) -> Router {
    let mut token_map: HashMap<String, Vec<String>> = HashMap::new();
    let mut unscoped_tokens = 0usize;
    for t in &state.console_config().api_tokens {
        if t.scopes.is_empty() {
            unscoped_tokens += 1;
        }
        token_map
            .entry(t.token.clone())
            .or_default()
            .extend_from_slice(&t.scopes);
    }
    if unscoped_tokens > 0 {
        tracing::warn!(
            count = unscoped_tokens,
            "[console.api_tokens] entries have no scopes and are treated as full \
             superuser API keys. Give each token an explicit `scopes` list \
             (e.g. scopes = [\"call.control\", \"recording\"]) to restrict it."
        );
    }

    let phone_auth = build_phone_auth(&state);

    let api_routes = Router::new()
        .merge(crate::console::handlers::call_control::api_urls())
        .merge(crate::console::handlers::sipflow::api_urls())
        .merge(crate::console::handlers::diagnostics::api_urls())
        .merge(crate::console::handlers::call_record::api_urls())
        .merge(crate::console::handlers::setting::api_urls())
        .merge(crate::console::handlers::routing::api_urls())
        .merge(crate::console::handlers::extension::api_urls())
        .merge(crate::console::handlers::sip_trunk::api_urls())
        .merge(crate::console::handlers::dashboard::api_urls());

    // Unified home for console-internal JSON endpoints (formerly nested inside
    // the console router). They all flow through the same api_auth_middleware.
    let mut api_routes = api_routes
        .route(
            "/pending-reloads",
            get(crate::console::handlers::pending_reloads_handler),
        )
        .merge(crate::console::handlers::locales::api_urls())
        .merge(crate::console::handlers::presence::api_urls())
        .merge(crate::console::handlers::notifications::api_urls())
        .merge(crate::console::handlers::metrics::api_urls())
        .merge(crate::console::handlers::reports::api_urls())
        .merge(crate::console::handlers::addons::api_urls())
        .merge(crate::console::handlers::mcp::api_urls())
        .merge(crate::console::handlers::ai::api_urls())
        .merge(crate::console::handlers::copilot::api_urls())
        .merge(crate::console::handlers::tenants::api_urls())
        .merge(control::routes());

    // Addon API routes (collected at runtime via Addon trait hooks), including
    // queue (`console_api_always_mounted`) and feature-gated addons.
    if let Some(app_state) = state.app_state() {
        let config = app_state.config();
        for r in app_state
            .addon_registry
            .get_console_api_routes(&state, &config)
        {
            api_routes = api_routes.merge(r);
        }
    }

    let api_routes = api_routes
        .layer(axum::middleware::from_fn(
            crate::console::middleware::csrf_guard,
        ))
        // Console tenant audit for every non-safe API request that was not
        // already audited in the same transaction as its business write.
        // Sits inside `api_auth_middleware` so it sees `ApiTokenAuth` /
        // `ControlPlanePrincipal` extensions.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::console::tenant::console_audit_middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            ApiAuthState {
                console: state.clone(),
                api_tokens: Arc::new(token_map),
                tenant_store: state.control_plane_store().cloned(),
                phone_auth,
            },
            api_auth_middleware,
        ));

    // Public (unauthenticated) addon endpoints — merged onto the same api
    // prefix tree but OUTSIDE the auth/CSRF layers above (Addon::
    // console_public_api_routes). Addons own their abuse protection on these
    // routes (body limits, rate limiting).
    let mut api_router = Router::new().merge(api_routes);
    // OpenAPI 3.0 document for the public HTTP API (generated from route
    // registrations by scripts/generate_openapi.py, embedded at build time).
    // Public documentation endpoint: no authentication required.
    api_router = api_router.route(
        "/openapi.json",
        axum::routing::get(crate::openapi::openapi_json),
    );
    if let Some(app_state) = state.app_state() {
        let config = app_state.config();
        for r in app_state
            .addon_registry
            .get_console_public_api_routes(&state, &config)
        {
            api_router = api_router.merge(r);
        }
    }

    let api_prefix = state.api_prefix().to_string();
    Router::new()
        .nest(&api_prefix, api_router)
        .with_state(state)
}

fn build_phone_auth(console: &Arc<ConsoleState>) -> Option<DynTokenValidator> {
    let app_state = console.app_state()?;
    let config = app_state.config();
    app_state
        .addon_registry
        .get_phone_auth_validator(console, &config)
}

#[derive(Clone)]
struct ApiAuthState {
    console: Arc<ConsoleState>,
    api_tokens: Arc<HashMap<String, Vec<String>>>,
    tenant_store: Option<TenantStore>,
    phone_auth: Option<DynTokenValidator>,
}

/// Permission set granted to phone/agent tokens. These tokens authenticate a
/// registered desk phone or agent client — they must not be superusers, but
/// need call control and call media access to function.
const PHONE_TOKEN_PERMISSIONS: &[&str] = &[
    "callcontrol:read",
    "callcontrol:command",
    "cdr:read",
    "sipflow:read",
    "presence:read",
    "dashboard:read",
];

async fn api_auth_middleware(
    axum::extract::State(auth_state): axum::extract::State<ApiAuthState>,
    mut req: axum::http::Request<axum::body::Body>,
    next: Next,
) -> Response {
    let headers = req.headers().clone();

    if let Some(bearer) = extract_bearer_token(&headers) {
        if let Some(scopes) = auth_state.api_tokens.get(bearer.as_str()) {
            let user = if scopes.is_empty() {
                // Unscoped token: explicit opt-in to full access (warned about
                // at startup). Static tokens belong to the platform tenant.
                make_synthetic_user(true, rustpbx_tenant::PLATFORM_TENANT_ID)
            } else {
                let perms = ConsoleState::scopes_to_permissions(scopes);
                let synthetic_id = synthetic_id_for_token(&bearer);
                auth_state
                    .console
                    .register_api_token_permissions(synthetic_id, perms);
                make_scoped_synthetic_user(synthetic_id, rustpbx_tenant::PLATFORM_TENANT_ID)
            };
            req.extensions_mut().insert(ApiTokenAuth(user));
            return next.run(req).await;
        }

        // Database-issued control-plane tokens (hashed storage, revocable,
        // tenant-scoped). Static tokens above keep precedence.
        if let Some(store) = auth_state.tenant_store.as_ref() {
            match store.authenticate(&bearer).await {
                Ok(Some(principal)) => {
                    let perms = ConsoleState::scopes_to_permissions(&principal.scopes);
                    let synthetic_id = synthetic_id_for_token(&bearer);
                    auth_state
                        .console
                        .register_api_token_permissions(synthetic_id, perms);
                    let method = req.method().clone();
                    let path = req.uri().path().to_string();
                    req.extensions_mut().insert(ApiTokenAuth(
                        make_scoped_synthetic_user(synthetic_id, principal.tenant_id),
                    ));
                    req.extensions_mut()
                        .insert(ControlPlanePrincipal(principal.clone()));
                    let response = next.run(req).await;
                    let already_audited = response
                        .extensions()
                        .get::<control::ControlAuditWritten>()
                        .is_some()
                        || response
                            .extensions()
                            .get::<crate::console::tenant::ConsoleAuditWritten>()
                            .is_some();
                    if !already_audited
                        && !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS)
                    {
                        record_control_plane_audit(
                            store,
                            &principal,
                            &method,
                            &path,
                            response.status().as_u16(),
                        )
                        .await;
                    }
                    return response;
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::error!(%error, "failed to resolve control-plane token");
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({
                            "status": "error",
                            "message": "authentication store unavailable"
                        })),
                    )
                        .into_response();
                }
            }
        }

        if let Some(ref validator) = auth_state.phone_auth {
            if let Some(_agent_id) = validator.validate_token(&bearer) {
                let mut perms = std::collections::HashSet::new();
                for p in PHONE_TOKEN_PERMISSIONS {
                    perms.insert(p.to_string());
                }
                let synthetic_id = synthetic_id_for_token(&bearer);
                auth_state
                    .console
                    .register_api_token_permissions(synthetic_id, perms);
                req.extensions_mut()
                    .insert(ApiTokenAuth(make_scoped_synthetic_user(
                        synthetic_id,
                        rustpbx_tenant::PLATFORM_TENANT_ID,
                    )));
                return next.run(req).await;
            }
        }

        // SSO broker tokens (enterprise JWT passthrough or rustpbx-minted).
        // Unmatched bearers still fall through to the session check below.
        #[cfg(feature = "commerce")]
        if let Some(user) =
            crate::auth::sso::resolve_user_for_bearer(&auth_state.console, &bearer).await
        {
            req.extensions_mut().insert(ApiTokenAuth(user));
            return next.run(req).await;
        }

        if let Ok(Some(user)) = auth_state.console.current_user(Some(&bearer)).await {
            req.extensions_mut().insert(ApiTokenAuth(user));
            return next.run(req).await;
        }

        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "status": "error", "message": "invalid or expired token" })),
        )
            .into_response();
    }

    if let Some(session_token) = crate::console::middleware::extract_session_cookie(&headers) {
        if let Ok(Some(user)) = auth_state.console.current_user(Some(&session_token)).await {
            req.extensions_mut().insert(ApiTokenAuth(user));
            return next.run(req).await;
        }
    }

    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "status": "error", "message": "authentication required" })),
    )
        .into_response()
}

fn extract_bearer_token(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(|s| s.trim().to_string())
}

async fn record_control_plane_audit(
    store: &TenantStore,
    principal: &TokenPrincipal,
    method: &Method,
    path: &str,
    status: u16,
) {
    let detail = json!({
        "token_id": principal.token_id,
        "method": method.as_str(),
        "path": path,
        "status": status,
    });
    if let Err(error) = store
        .insert_audit(
            principal.tenant_id,
            &format!("token:{}", principal.token_name),
            &format!("{} {}", method.as_str(), path),
            path,
            &detail,
        )
        .await
    {
        tracing::error!(%error, "failed to persist control-plane audit record");
    }
}

fn make_synthetic_user(superuser: bool, tenant_id: i64) -> crate::models::user::Model {
    use chrono::Utc;
    crate::models::user::Model {
        id: 0,
        tenant_id,
        email: "api-token@system".to_string(),
        username: "api-token".to_string(),
        password_hash: String::new(),
        reset_token: None,
        reset_token_expires: None,
        last_login_at: None,
        last_login_ip: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        is_active: true,
        is_staff: superuser,
        is_superuser: superuser,
        mfa_enabled: false,
        mfa_secret: None,
        session_epoch: 0,
        auth_source: "api-token".to_string(),
    }
}

/// A synthetic principal for a scoped token / phone token: authenticated, but
/// restricted to the permissions registered for its synthetic id.
fn make_scoped_synthetic_user(
    synthetic_id: i64,
    tenant_id: i64,
) -> crate::models::user::Model {
    let mut user = make_synthetic_user(false, tenant_id);
    user.id = synthetic_id;
    user.username = "api-token".to_string();
    user.auth_source = "api-token-scoped".to_string();
    user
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
    use axum::body::{Body, to_bytes};
    use axum::extract::{Extension, State};
    use axum::http::{Request, header};
    use rustpbx_authz as authz;
    use rustpbx_tenant::{TenantKind, TenantStatus};
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicU32, Ordering};
    use tower::ServiceExt;

    #[test]
    fn synthetic_ids_are_negative_and_stable() {
        let a = synthetic_id_for_token("token-a");
        let b = synthetic_id_for_token("token-a");
        let c = synthetic_id_for_token("token-b");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a < 0);
    }

    #[test]
    fn unscoped_is_superusers_only_via_explicit_flag() {
        assert!(make_synthetic_user(true, 1).is_superuser);
        assert!(!make_synthetic_user(false, 1).is_superuser);
        assert!(make_scoped_synthetic_user(-42, 1).id < 0);
        assert!(!make_scoped_synthetic_user(-42, 1).is_superuser);
        assert_eq!(make_scoped_synthetic_user(-42, 7).tenant_id, 7);
    }

    async fn test_console() -> Arc<ConsoleState> {
        let db = sea_orm::Database::connect("sqlite::memory:")
            .await
            .must();
        ConsoleState::initialize(db, crate::config::ConsoleConfig::default(), None)
            .await
            .must()
    }

    async fn test_store() -> TenantStore {
        sqlx::any::install_default_drivers();
        let pool = sqlx::any::AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .must();
        let store = TenantStore::new(pool);
        store.ensure_schema().await.must();
        store
    }

    #[derive(Clone)]
    struct ProbeState {
        console: Arc<ConsoleState>,
    }

    async fn probe_read(
        State(probe): State<ProbeState>,
        Extension(auth): Extension<ApiTokenAuth>,
        principal: Option<Extension<ControlPlanePrincipal>>,
    ) -> Response {
        if !probe.console.has_permission(&auth.0, "cdr", "read").await {
            return (StatusCode::FORBIDDEN, Json(json!({"error": "forbidden"}))).into_response();
        }
        let principal = principal.map(|Extension(p)| p.0);
        Json(json!({
            "user_id": auth.0.id,
            "is_superuser": auth.0.is_superuser,
            "tenant_id": principal.as_ref().map(|p| p.tenant_id),
            "token_id": principal.as_ref().map(|p| p.token_id.clone()),
        }))
        .into_response()
    }

    async fn probe_write(
        State(probe): State<ProbeState>,
        Extension(auth): Extension<ApiTokenAuth>,
    ) -> Response {
        if !probe.console.has_permission(&auth.0, "cdr", "write").await {
            return (StatusCode::FORBIDDEN, Json(json!({"error": "forbidden"}))).into_response();
        }
        (StatusCode::CREATED, Json(json!({"ok": true}))).into_response()
    }

    fn probe_router(
        console: Arc<ConsoleState>,
        static_tokens: HashMap<String, Vec<String>>,
        store: Option<TenantStore>,
    ) -> Router {
        Router::new()
            .route("/probe", get(probe_read).post(probe_write))
            .with_state(ProbeState {
                console: console.clone(),
            })
            .layer(axum::middleware::from_fn_with_state(
                ApiAuthState {
                    console,
                    api_tokens: Arc::new(static_tokens),
                    tenant_store: store,
                    phone_auth: None,
                },
                api_auth_middleware,
            ))
    }

    fn bearer_request(method: &str, token: &str) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri("/probe")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .must()
    }

    #[tokio::test]
    async fn database_token_authenticates_maps_scopes_and_audits_mutations() {
        let console = test_console().await;
        let store = test_store().await;
        let tenant = store
            .create_tenant("acme", TenantKind::Organisation)
            .await
            .must();
        let issued = store
            .issue_token(tenant.id, "ops", &["cdr:read".to_string()], None)
            .await
            .must();
        let app = probe_router(console, HashMap::new(), Some(store.clone()));

        // Read is allowed by cdr:read and does not create an audit row.
        let resp = app
            .clone()
            .oneshot(bearer_request("GET", &issued.token))
            .await
            .must();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), 4096).await.must();
        let body: serde_json::Value = serde_json::from_slice(&body).must();
        assert_eq!(body["tenant_id"], tenant.id);
        assert_eq!(body["token_id"], issued.record.id);
        assert_eq!(body["is_superuser"], false);
        assert!(body["user_id"].as_i64().must() < 0);
        assert!(
            store
                .list_audit(tenant.id, 10, None)
                .await
                .must()
                .is_empty()
        );

        // Write is denied (no cdr:write) and the denied mutation is audited.
        let resp = app
            .clone()
            .oneshot(bearer_request("POST", &issued.token))
            .await
            .must();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let rows = store.list_audit(tenant.id, 10, None).await.must();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].actor, "token:ops");
        assert_eq!(rows[0].action, "POST /probe");
        assert_eq!(rows[0].resource, "/probe");
        let detail: serde_json::Value = serde_json::from_str(&rows[0].detail).must();
        assert_eq!(detail["status"], 403);
        assert_eq!(detail["method"], "POST");
        assert_eq!(detail["path"], "/probe");
        assert_eq!(detail["token_id"], issued.record.id);
        let token_hash = hex::encode(Sha256::digest(issued.token.as_bytes()));
        assert!(!rows[0].detail.contains(&issued.token));
        assert!(!rows[0].detail.contains(&token_hash));

        // Granting cdr:write lets the same path succeed and audits status 201.
        let writer = store
            .issue_token(
                tenant.id,
                "writer",
                &["cdr:read".to_string(), "cdr:write".to_string()],
                None,
            )
            .await
            .must();
        let resp = app
            .clone()
            .oneshot(bearer_request("POST", &writer.token))
            .await
            .must();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let rows = store.list_audit(tenant.id, 10, None).await.must();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].actor, "token:writer");
        let detail: serde_json::Value = serde_json::from_str(&rows[0].detail).must();
        assert_eq!(detail["status"], 201);
    }

    #[tokio::test]
    async fn revoked_and_expired_database_tokens_are_rejected() {
        let console = test_console().await;
        let store = test_store().await;
        let tenant = store
            .create_tenant("org", TenantKind::Organisation)
            .await
            .must();
        let revoked = store
            .issue_token(tenant.id, "revoked", &["cdr:read".to_string()], None)
            .await
            .must();
        let expired = store
            .issue_token(tenant.id, "expired", &["cdr:read".to_string()], None)
            .await
            .must();
        let app = probe_router(console, HashMap::new(), Some(store.clone()));

        let resp = app
            .clone()
            .oneshot(bearer_request("GET", &revoked.token))
            .await
            .must();
        assert_eq!(resp.status(), StatusCode::OK);

        store
            .revoke_token(tenant.id, &revoked.record.id)
            .await
            .must();
        let resp = app
            .clone()
            .oneshot(bearer_request("GET", &revoked.token))
            .await
            .must();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        sqlx::query("UPDATE control_api_token SET expires_at = ? WHERE id = ?")
            .bind(rustpbx_tenant::now_ms() - 1)
            .bind(&expired.record.id)
            .execute(store.pool())
            .await
            .must();
        let resp = app
            .clone()
            .oneshot(bearer_request("GET", &expired.token))
            .await
            .must();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        let resp = app
            .oneshot(bearer_request("GET", "pbx_unknown"))
            .await
            .must();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn static_tokens_keep_precedence_and_skip_control_plane_audit() {
        let console = test_console().await;
        let store = test_store().await;
        let tenant = store
            .create_tenant("org", TenantKind::Organisation)
            .await
            .must();
        let mut static_tokens = HashMap::new();
        static_tokens.insert(
            "static-token".to_string(),
            vec!["cdr:read".to_string()],
        );
        let app = probe_router(console, static_tokens, Some(store.clone()));

        let resp = app
            .clone()
            .oneshot(bearer_request("GET", "static-token"))
            .await
            .must();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), 4096).await.must();
        let body: serde_json::Value = serde_json::from_slice(&body).must();
        assert!(body["tenant_id"].is_null());
        assert!(body["is_superuser"].as_bool() == Some(false));

        let resp = app
            .clone()
            .oneshot(bearer_request("POST", "static-token"))
            .await
            .must();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert!(
            store
                .list_audit(tenant.id, 10, None)
                .await
                .must()
                .is_empty()
        );
    }

    #[test]
    fn sqlite_any_connect_url_preserves_windows_drive_prefix() {
        assert_eq!(
            sqlite_any_connect_url("sqlite://C:/data/rustpbx.sqlite3"),
            "sqlite://C%3A/data/rustpbx.sqlite3"
        );
        assert_eq!(
            sqlite_any_connect_url("sqlite://data/campaign.sqlite3"),
            "sqlite://data/campaign.sqlite3"
        );
        assert_eq!(
            sqlite_any_connect_url("sqlite:///data/rustpbx.sqlite3"),
            "sqlite:///data/rustpbx.sqlite3"
        );
        assert_eq!(sqlite_any_connect_url("sqlite::memory:"), "sqlite::memory:");
        assert_eq!(
            sqlite_any_connect_url("postgres://u:p@h/db"),
            "postgres://u:p@h/db"
        );
    }

    #[tokio::test]
    async fn connect_control_plane_store_prepares_nested_sqlite_path() {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rustpbx-control-plane-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let path = dir.join("nested").join("control.sqlite3");
        let url = format!("sqlite://{}", path.display());

        let store = connect_control_plane_store(&url).await.must();
        let tenants = store.list_tenants().await.must();
        assert_eq!(tenants.len(), 1);
        assert_eq!(tenants[0].id, rustpbx_tenant::PLATFORM_TENANT_ID);

        // Reconnecting applies the idempotent schema again and keeps data.
        let reopened = connect_control_plane_store(&url).await.must();
        assert_eq!(reopened.list_tenants().await.must().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn control_test_app() -> (Router, TenantStore) {
        let store = test_store().await;
        let console = test_console().await;
        console.attach_control_plane_store(store.clone());
        let app = crate::api::router(console);
        (app, store)
    }

    fn json_request(
        method: &str,
        uri: &str,
        token: &str,
        body: Option<serde_json::Value>,
    ) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        let body = match body {
            Some(value) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(&value).must())
            }
            None => Body::empty(),
        };
        builder.body(body).must()
    }

    async fn call_json(
        app: &Router,
        method: &str,
        uri: &str,
        token: &str,
        body: Option<serde_json::Value>,
    ) -> (
        StatusCode,
        serde_json::Value,
        axum::http::HeaderMap,
    ) {
        let response = app
            .clone()
            .oneshot(json_request(method, uri, token, body))
            .await
            .must();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), 1_048_576).await.must();
        let value = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into()))
        };
        (status, value, headers)
    }

    fn audit_detail(row: &rustpbx_tenant::AuditRecord) -> serde_json::Value {
        serde_json::from_str(&row.detail).unwrap_or(serde_json::Value::Null)
    }

    #[tokio::test]
    async fn control_plane_admin_api_lifecycle_scopes_and_audit() {
        let (app, store) = control_test_app().await;
        let platform = store
            .issue_token(
                rustpbx_tenant::PLATFORM_TENANT_ID,
                "platform-admin",
                &authz::all_scopes(),
                None,
            )
            .await
            .must();

        let (status, body, _) =
            call_json(&app, "GET", "/api/control/me", &platform.token, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["tenant_id"], 1);
        assert_eq!(body["platform"], true);
        assert_eq!(body["token_name"], "platform-admin");

        // Tenant creation is audited atomically (exactly one audit row; the
        // middleware must not add a duplicate).
        let (status, body, _) = call_json(
            &app,
            "POST",
            "/api/control/tenants",
            &platform.token,
            Some(json!({ "name": "Acme" })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let org_id = body["tenant"]["id"].as_i64().must();
        assert!(org_id > 1);
        let rows = store.list_audit(1, 200, None).await.must();
        let create_rows: Vec<_> = rows
            .iter()
            .filter(|r| r.action == "POST /control/tenants")
            .collect();
        assert_eq!(create_rows.len(), 1);
        let detail = audit_detail(create_rows[0]);
        assert_eq!(detail["status"], 201);
        assert_eq!(detail["tenant_name"], "Acme");
        assert_eq!(detail["token_id"], platform.record.id);
        assert_eq!(detail["method"], "POST");

        // Unknown fields (including a spoofed tenant_id) are rejected.
        let (status, _, _) = call_json(
            &app,
            "POST",
            "/api/control/tenants",
            &platform.token,
            Some(json!({ "name": "Spoof", "tenant_id": 99 })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Issue a tenant token that maps to a console permission.
        let (status, issued, headers) = call_json(
            &app,
            "POST",
            &format!("/api/control/tenants/{org_id}/tokens"),
            &platform.token,
            Some(json!({
                "name": "org-sipflow",
                "scopes": [authz::SIPFLOW_READ]
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{issued}");
        assert!(issued["token"].as_str().must().starts_with("pbx_"));
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        let org_sipflow_token = issued["token"].as_str().must().to_string();
        let org_sipflow_id = issued["id"].as_str().must().to_string();
        assert_eq!(issued["scopes"], json!([authz::SIPFLOW_READ]));

        let (status, me, _) =
            call_json(&app, "GET", "/api/control/me", &org_sipflow_token, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(me["tenant_id"], org_id);
        assert_eq!(me["platform"], false);

        // Scope -> console RBAC permission mapping: sipflow:read passes the
        // handler permission gate (503 here because no AppState is attached).
        let (status, _, _) = call_json(
            &app,
            "GET",
            "/api/sipflow/settings",
            &org_sipflow_token,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

        // A token without the scope is denied by the real console handler.
        let (status, org_cdr, _) = call_json(
            &app,
            "POST",
            &format!("/api/control/tenants/{org_id}/tokens"),
            &platform.token,
            Some(json!({ "name": "org-cdr", "scopes": [authz::CDR_READ] })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, _, _) = call_json(
            &app,
            "GET",
            "/api/sipflow/settings",
            org_cdr["token"].as_str().must(),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Non-platform tokens cannot use platform-only endpoints.
        let (status, _, _) = call_json(
            &app,
            "GET",
            "/api/control/tenants",
            &org_sipflow_token,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Tenant self-service token management needs token:* scopes.
        let (status, _, _) = call_json(
            &app,
            "GET",
            &format!("/api/control/tenants/{org_id}/tokens"),
            &org_sipflow_token,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, org_admin, _) = call_json(
            &app,
            "POST",
            &format!("/api/control/tenants/{org_id}/tokens"),
            &platform.token,
            Some(json!({
                "name": "org-admin",
                "scopes": [authz::TOKEN_READ, authz::TOKEN_WRITE, authz::AUDIT_READ]
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let org_admin_token = org_admin["token"].as_str().must().to_string();

        let (status, tokens, _) = call_json(
            &app,
            "GET",
            &format!("/api/control/tenants/{org_id}/tokens"),
            &org_admin_token,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{tokens}");
        let listed = tokens["tokens"].as_array().must();
        assert!(listed.iter().any(|t| t["id"] == org_sipflow_id));
        let tokens_json = serde_json::to_string(&tokens).must();
        assert!(!tokens_json.contains(&org_sipflow_token));
        assert!(!tokens_json.contains("token_hash"));
        assert!(!listed.iter().any(|t| t.get("token_hash").is_some()));
        assert!(!tokens_json.contains(&hex::encode(Sha256::digest(
            org_sipflow_token.as_bytes()
        ))));

        // Cross-tenant token listing is denied for a tenant admin.
        let (status, _, _) = call_json(
            &app,
            "GET",
            "/api/control/tenants/1/tokens",
            &org_admin_token,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // A platform token needs tenant:read for cross-tenant token access.
        let (_, platform_token_reader, _) = call_json(
            &app,
            "POST",
            "/api/control/tenants/1/tokens",
            &platform.token,
            Some(json!({ "name": "platform-token-reader", "scopes": [authz::TOKEN_READ] })),
        )
        .await;
        let (status, _, _) = call_json(
            &app,
            "GET",
            &format!("/api/control/tenants/{org_id}/tokens"),
            platform_token_reader["token"].as_str().must(),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Callers cannot mint tokens with scopes they do not hold (no
        // privilege escalation); subset scopes are allowed.
        let (status, _, _) = call_json(
            &app,
            "POST",
            &format!("/api/control/tenants/{org_id}/tokens"),
            &org_admin_token,
            Some(json!({ "name": "escalate", "scopes": [authz::SYSTEM_WRITE] })),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, child, _) = call_json(
            &app,
            "POST",
            &format!("/api/control/tenants/{org_id}/tokens"),
            &org_admin_token,
            Some(json!({ "name": "child", "scopes": [authz::TOKEN_READ] })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let child_token = child["token"].as_str().must().to_string();
        let child_id = child["id"].as_str().must().to_string();
        assert_eq!(child["tenant_id"], org_id);

        // Revoke the child token and verify it stops authenticating.
        let (status, revoked, _) = call_json(
            &app,
            "DELETE",
            &format!("/api/control/tenants/{org_id}/tokens/{child_id}"),
            &org_admin_token,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{revoked}");
        assert_eq!(revoked["revoked"], true);
        let (status, _, _) =
            call_json(&app, "GET", "/api/control/me", &child_token, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Tenant audit is isolated; org admin sees only its own tenant.
        let (status, audit, _) =
            call_json(&app, "GET", "/api/control/audit", &org_admin_token, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(audit["tenant_id"], org_id);
        let entries = audit["entries"].as_array().must();
        assert!(entries.iter().all(|e| e["tenant_id"] == org_id));
        assert!(entries.iter().any(|e| {
            e["action"] == format!("POST /control/tenants/{org_id}/tokens")
                && e["actor"] == "token:org-admin"
        }));
        let audit_json = serde_json::to_string(&audit).must();
        assert!(!audit_json.contains(&org_admin_token));
        assert!(!audit_json.contains(&child_token));
        assert!(!audit_json.contains(&hex::encode(Sha256::digest(
            child_token.as_bytes()
        ))));
        let (status, _, _) = call_json(
            &app,
            "GET",
            "/api/control/audit?tenant_id=1",
            &org_admin_token,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Platform can audit another tenant with tenant:read + audit:read.
        let (status, platform_audit, _) = call_json(
            &app,
            "GET",
            &format!("/api/control/audit?tenant_id={org_id}"),
            &platform.token,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(platform_audit["tenant_id"], org_id);

        // Disabling a tenant invalidates all of its tokens; re-enabling
        // restores them. The platform tenant itself cannot be disabled.
        let (status, disabled, _) = call_json(
            &app,
            "PATCH",
            &format!("/api/control/tenants/{org_id}"),
            &platform.token,
            Some(json!({ "status": "disabled" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{disabled}");
        assert_eq!(disabled["tenant"]["status"], "disabled");
        let (status, _, _) =
            call_json(&app, "GET", "/api/control/me", &org_admin_token, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _, _) = call_json(
            &app,
            "PATCH",
            &format!("/api/control/tenants/{org_id}"),
            &platform.token,
            Some(json!({ "status": "active" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) =
            call_json(&app, "GET", "/api/control/me", &org_admin_token, None).await;
        assert_eq!(status, StatusCode::OK);

        let (status, _, _) = call_json(
            &app,
            "PATCH",
            "/api/control/tenants/1",
            &platform.token,
            Some(json!({ "status": "disabled" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let rows = store.list_audit(1, 200, None).await.must();
        assert!(rows.iter().any(|r| {
            r.action == "PATCH /control/tenants/1" && audit_detail(r)["status"] == 400
        }));

        // Successful mutations each have exactly one audited row (handler
        // same-transaction audit; middleware skipped).
        let rows = store.list_audit(1, 500, None).await.must();
        let token_issue_rows: Vec<_> = rows
            .iter()
            .filter(|r| r.action == "POST /control/tenants/1/tokens")
            .collect();
        assert_eq!(token_issue_rows.len(), 1);
        assert!(rows.iter().all(|r| !r.detail.contains(&platform.token)));
        let _ = store.get_tenant(org_id).await.must().must();
        assert_eq!(
            store.get_tenant(org_id).await.must().must().tenant_status(),
            TenantStatus::Active
        );
    }

    #[tokio::test]
    async fn control_plane_mutation_rolls_back_when_audit_write_fails() {
        let (app, store) = control_test_app().await;
        let platform = store
            .issue_token(
                rustpbx_tenant::PLATFORM_TENANT_ID,
                "platform-admin",
                &[authz::TENANT_WRITE.to_string()],
                None,
            )
            .await
            .must();
        sqlx::query("DROP TABLE control_audit_log")
            .execute(store.pool())
            .await
            .must();

        let (status, body, _) = call_json(
            &app,
            "POST",
            "/api/control/tenants",
            &platform.token,
            Some(json!({ "name": "must-roll-back" })),
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(body["error"]["code"], "internal_error");
        let tenants = store.list_tenants().await.must();
        assert_eq!(tenants.len(), 1);
        assert_eq!(tenants[0].id, rustpbx_tenant::PLATFORM_TENANT_ID);
    }

    #[tokio::test]
    async fn bootstrap_tokens_validate_seed_and_do_not_revive_after_revocation() {
        let token = |name: &str, value: &str, scopes: Vec<String>| ControlBootstrapTokenConfig {
            token: value.to_string(),
            tenant_id: 1,
            name: name.to_string(),
            scopes,
            expires_at: None,
            tenant_name: None,
        };
        assert!(validate_control_bootstrap_tokens(&[token("a", "", vec!["tenant:read".into()])]).is_err());
        assert!(validate_control_bootstrap_tokens(&[token("a", " boot ", vec!["tenant:read".into()])]).is_err());
        assert!(
            validate_control_bootstrap_tokens(&[token("a", "boot", vec!["not:a:scope".into()])])
                .is_err()
        );
        let mut bad_tenant = token("a", "boot", vec!["tenant:read".into()]);
        bad_tenant.tenant_id = 0;
        assert!(validate_control_bootstrap_tokens(&[bad_tenant]).is_err());
        assert!(
            validate_control_bootstrap_tokens(&[
                token("a", "same", vec!["tenant:read".into()]),
                token("b", "same", vec!["tenant:read".into()]),
            ])
            .is_err()
        );

        let store = test_store().await;
        let configs = vec![
            token("boot-platform", "boot-platform-secret", vec![authz::TENANT_READ.to_string()]),
            ControlBootstrapTokenConfig {
                token: "boot-org-secret".to_string(),
                tenant_id: 2,
                name: "boot-org".to_string(),
                scopes: vec![authz::SIPFLOW_READ.to_string()],
                expires_at: None,
                tenant_name: Some("Acme".to_string()),
            },
        ];
        seed_control_plane_bootstrap_tokens(&store, &configs)
            .await
            .must();
        let platform = store.authenticate("boot-platform-secret").await.must().must();
        assert_eq!(platform.tenant_id, 1);
        let org = store.authenticate("boot-org-secret").await.must().must();
        assert_eq!(org.tenant_id, 2);
        let tenants = store.list_tenants().await.must();
        assert!(tenants.iter().any(|t| t.id == 2 && t.name == "Acme"));

        // Bootstrap tokens are hashed at rest.
        let records = store.list_tokens(1).await.must();
        let record = records
            .iter()
            .find(|r| r.name == "boot-platform")
            .cloned()
            .must();
        assert!(!record.token_prefix.contains("boot-platform-secret"));
        assert!(record.token_prefix.starts_with("boot-platfor"));
        assert!(!serde_json::to_string(&record).must().contains("boot-platform-secret"));

        // Revoking a bootstrap token survives a restart with the same config.
        assert!(store.revoke_token(1, &record.id).await.must());
        seed_control_plane_bootstrap_tokens(&store, &configs)
            .await
            .must();
        assert!(store.authenticate("boot-platform-secret").await.must().is_none());
        assert!(store.authenticate("boot-org-secret").await.must().is_some());
    }

    #[tokio::test]
    #[ignore = "requires RUSTPBX_TEST_POSTGRES_URL pointing at a disposable database"]
    async fn postgres_control_plane_admin_api_roundtrip() {
        let url = std::env::var("RUSTPBX_TEST_POSTGRES_URL").must();
        let store = connect_control_plane_store(&url).await.must();
        let console = test_console().await;
        console.attach_control_plane_store(store.clone());
        let app = crate::api::router(console);

        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let platform = store
            .issue_token(
                rustpbx_tenant::PLATFORM_TENANT_ID,
                &format!("pg-platform-{suffix}"),
                &authz::all_scopes(),
                None,
            )
            .await
            .must();

        let (status, created, _) = call_json(
            &app,
            "POST",
            "/api/control/tenants",
            &platform.token,
            Some(json!({ "name": format!("pg-org-{suffix}") })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let org_id = created["tenant"]["id"].as_i64().must();

        let (status, issued, _) = call_json(
            &app,
            "POST",
            &format!("/api/control/tenants/{org_id}/tokens"),
            &platform.token,
            Some(json!({ "name": "pg-token", "scopes": [authz::SIPFLOW_READ] })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{issued}");
        let token = issued["token"].as_str().must().to_string();
        let token_id = issued["id"].as_str().must().to_string();

        let (status, me, _) = call_json(&app, "GET", "/api/control/me", &token, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(me["tenant_id"], org_id);

        let (status, audit, _) =
            call_json(&app, "GET", "/api/control/audit", &platform.token, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(audit["tenant_id"], 1);
        assert!(audit["entries"].as_array().must().iter().any(|e| {
            e["action"] == format!("POST /control/tenants/{org_id}/tokens")
        }));

        // Cross-tenant audit reads are authorized for platform tokens with
        // tenant:read and stay scoped to the requested tenant.
        let (status, org_audit, _) = call_json(
            &app,
            "GET",
            &format!("/api/control/audit?tenant_id={org_id}"),
            &platform.token,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(org_audit["tenant_id"], org_id);
        assert!(
            org_audit["entries"]
                .as_array()
                .must()
                .iter()
                .all(|e| e["tenant_id"] == org_id)
        );

        let (status, _, _) = call_json(
            &app,
            "DELETE",
            &format!("/api/control/tenants/{org_id}/tokens/{token_id}"),
            &platform.token,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = call_json(&app, "GET", "/api/control/me", &token, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let (status, disabled, _) = call_json(
            &app,
            "PATCH",
            &format!("/api/control/tenants/{org_id}"),
            &platform.token,
            Some(json!({ "status": "disabled" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{disabled}");
        assert_eq!(disabled["tenant"]["status"], "disabled");
    }
}
