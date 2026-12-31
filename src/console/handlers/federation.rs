//! Console login via external identity providers (OIDC authorization-code and
//! SAML 2.0 SP-initiated). The protocol validation lives in
//! `crate::auth::federation`; these handlers bind it to HTTP routes, the
//! stateless flow-state cookie and the console session cookie.

use crate::auth::federation as fed;
use crate::config::{OidcProviderConfig, SamlProviderConfig};
use crate::console::ConsoleState;
use crate::console::handlers::forms::LoginQuery;
use crate::console::handlers::user::{is_secure_request, resolve_next_redirect};
use crate::handler::middleware::clientaddr::ClientAddr;
use axum::extract::{Form, Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header::SET_COOKIE};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use serde_json::json;
use std::net::IpAddr;
use std::sync::Arc;
use tracing::{info, warn};

const FLOW_COOKIE_NAME: &str = "rustpbx_federation_flow";
const FLOW_COOKIE_MAX_AGE: u64 = 600;

pub fn urls() -> Router<Arc<ConsoleState>> {
    Router::new()
        .route("/login/oidc/{provider}", get(oidc_start))
        .route("/login/oidc/{provider}/callback", get(oidc_callback))
        .route("/login/saml/{provider}", get(saml_start))
        .route("/login/saml/{provider}/acs", post(saml_acs))
}

fn find_oidc<'a>(state: &'a ConsoleState, alias: &str) -> Option<&'a OidcProviderConfig> {
    state.console_config().oidc_providers.iter().find(|provider| {
        provider.enabled
            && (provider.alias == alias
                || (provider.alias.is_empty() && provider.name == alias)
                || provider.name == alias)
    })
}

fn find_saml<'a>(state: &'a ConsoleState, alias: &str) -> Option<&'a SamlProviderConfig> {
    state.console_config().saml_providers.iter().find(|provider| {
        provider.enabled
            && (provider.alias == alias
                || (provider.alias.is_empty() && provider.name == alias)
                || provider.name == alias)
    })
}

fn cookie_is_secure(state: &ConsoleState, headers: &HeaderMap) -> bool {
    state.console_config().secure_cookie || is_secure_request(headers)
}

fn flow_cookie_header(
    state: &ConsoleState,
    headers: &HeaderMap,
    value: &str,
) -> Option<HeaderValue> {
    let secure = if cookie_is_secure(state, headers) {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "{FLOW_COOKIE_NAME}={value}; Path=/; HttpOnly; Max-Age={FLOW_COOKIE_MAX_AGE}; SameSite=Lax{secure}"
    );
    HeaderValue::from_str(&cookie).ok()
}

fn clear_flow_cookie_header(state: &ConsoleState, headers: &HeaderMap) -> Option<HeaderValue> {
    let secure = if cookie_is_secure(state, headers) {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "{FLOW_COOKIE_NAME}=; Path=/; HttpOnly; Max-Age=0; SameSite=Lax{secure}"
    );
    HeaderValue::from_str(&cookie).ok()
}

fn append_clear_flow_cookie(
    state: &ConsoleState,
    headers: &HeaderMap,
    response: &mut Response,
) {
    if let Some(header) = clear_flow_cookie_header(state, headers) {
        response.headers_mut().append(SET_COOKIE, header);
    }
}

fn not_found_provider() -> Response {
    (
        StatusCode::NOT_FOUND,
        "Unknown or disabled identity provider",
    )
        .into_response()
}

async fn login_error_page(
    state: &Arc<ConsoleState>,
    headers: &HeaderMap,
    message: &str,
    next: Option<String>,
) -> Response {
    let policy = state.registration_policy().await.unwrap_or_default();
    let register_url = if policy.allowed {
        Some(state.register_url(next.clone()))
    } else {
        None
    };
    let mut response = state.render_with_headers(
        "console/login.html",
        json!({
            "login_action": state.login_url(next.clone()),
            "register_url": register_url,
            "registration_allowed": policy.allowed,
            "demo_mode": state.config().demo_mode,
            "error_message": message,
            "identifier": "",
            "next": next,
        }),
        headers,
    );
    *response.status_mut() = StatusCode::BAD_REQUEST;
    append_clear_flow_cookie(state, headers, &mut response);
    response
}

fn internal_error(message: &str) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Federated sign-in failed: {message}"),
    )
        .into_response()
}

fn flow_cookie(headers: &HeaderMap) -> Option<String> {
    crate::console::i18n::get_cookie(headers, FLOW_COOKIE_NAME)
}

// ---------------------------------------------------------------------------
// OIDC
// ---------------------------------------------------------------------------

fn oidc_flow_secret(state: &ConsoleState) -> &str {
    state.console_config().session_secret.trim()
}

pub async fn oidc_start(
    State(state): State<Arc<ConsoleState>>,
    headers: HeaderMap,
    AxumPath(alias): AxumPath<String>,
    Query(query): Query<LoginQuery>,
) -> Response {
    let Some(provider) = find_oidc(&state, &alias) else {
        return not_found_provider();
    };
    let flow_state = fed::random_token(24);
    let nonce = fed::random_token(24);
    let pkce_verifier = fed::random_token(32);
    let next = query
        .next
        .filter(|value| !value.trim().is_empty());
    let authorize_url = match fed::oidc_authorize_url(provider, &flow_state, &nonce, &pkce_verifier)
    {
        Ok(url) => url,
        Err(err) => {
            warn!(provider = %alias, error = %err, "invalid OIDC provider configuration");
            return login_error_page(
                &state,
                &headers,
                "Single sign-on is not configured correctly",
                next,
            )
            .await;
        }
    };
    let sealed = fed::seal_flow_state(
        oidc_flow_secret(&state),
        "oidc",
        &alias,
        json!({
            "state": flow_state,
            "nonce": nonce,
            "verifier": pkce_verifier,
            "next": next,
        }),
    );
    let mut response = Redirect::to(&authorize_url).into_response();
    if let Some(header) = flow_cookie_header(&state, &headers, &sealed) {
        response.headers_mut().append(SET_COOKIE, header);
    }
    response
}

#[derive(Debug, Deserialize)]
pub struct OidcCallbackQuery {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

pub async fn oidc_callback(
    client_addr: ClientAddr,
    State(state): State<Arc<ConsoleState>>,
    headers: HeaderMap,
    AxumPath(alias): AxumPath<String>,
    Query(params): Query<OidcCallbackQuery>,
) -> Response {
    let Some(provider) = find_oidc(&state, &alias) else {
        return not_found_provider();
    };
    let Some(cookie) = flow_cookie(&headers) else {
        return login_error_page(
            &state,
            &headers,
            "Sign-in session expired. Please try again.",
            None,
        )
        .await;
    };
    let flow = match fed::unseal_flow_state(oidc_flow_secret(&state), "oidc", &alias, &cookie) {
        Ok(flow) => flow,
        Err(err) => {
            warn!(provider = %alias, error = %err, "invalid OIDC flow state");
            return login_error_page(
                &state,
                &headers,
                "Sign-in session is invalid. Please try again.",
                None,
            )
            .await;
        }
    };
    let next = flow
        .get("next")
        .and_then(|value| value.as_str())
        .map(str::to_string);

    if let Some(error) = params.error.as_deref() {
        let detail = params
            .error_description
            .as_deref()
            .unwrap_or(error)
            .trim();
        warn!(provider = %alias, error = %error, "OIDC provider returned an error");
        return login_error_page(
            &state,
            &headers,
            &format!("Single sign-on failed: {detail}"),
            next,
        )
        .await;
    }

    let expected_state = flow.get("state").and_then(|value| value.as_str()).unwrap_or("");
    let actual_state = params.state.as_deref().unwrap_or("");
    if expected_state.is_empty() || actual_state != expected_state {
        warn!(provider = %alias, "OIDC state mismatch");
        return login_error_page(
            &state,
            &headers,
            "Sign-in state mismatch. Please try again.",
            next,
        )
        .await;
    }
    let Some(code) = params
        .code
        .as_deref()
        .map(str::trim)
        .filter(|code| !code.is_empty())
    else {
        return login_error_page(
            &state,
            &headers,
            "Single sign-on did not return an authorization code",
            next,
        )
        .await;
    };
    let nonce = flow.get("nonce").and_then(|value| value.as_str()).unwrap_or("");
    let verifier = flow
        .get("verifier")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let identity = match fed::exchange_oidc_code(provider, code, verifier, &provider.redirect_uri, nonce)
        .await
    {
        Ok(identity) => identity,
        Err(err) => {
            warn!(provider = %alias, error = %err, "OIDC code exchange failed");
            return login_error_page(
                &state,
                &headers,
                "Single sign-on could not be verified",
                next,
            )
            .await;
        }
    };
    complete_federated_login(
        &state,
        &headers,
        client_addr.ip(),
        &format!("oidc:{alias}"),
        identity,
        provider.auto_provision,
        provider.default_tenant_id,
        next,
    )
    .await
}

// ---------------------------------------------------------------------------
// SAML 2.0
// ---------------------------------------------------------------------------

pub async fn saml_start(
    State(state): State<Arc<ConsoleState>>,
    headers: HeaderMap,
    AxumPath(alias): AxumPath<String>,
    Query(query): Query<LoginQuery>,
) -> Response {
    let Some(provider) = find_saml(&state, &alias) else {
        return not_found_provider();
    };
    let request_id = format!("_{}", uuid::Uuid::new_v4().simple());
    let relay_state = fed::random_token(18);
    let issue_instant = chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let next = query.next.filter(|value| !value.trim().is_empty());
    let redirect_url =
        match fed::saml_redirect_url(provider, &request_id, &issue_instant, &relay_state) {
            Ok(url) => url,
            Err(err) => {
                warn!(provider = %alias, error = %err, "invalid SAML provider configuration");
                return login_error_page(
                    &state,
                    &headers,
                    "Single sign-on is not configured correctly",
                    next,
                )
                .await;
            }
        };
    let sealed = fed::seal_flow_state(
        oidc_flow_secret(&state),
        "saml",
        &alias,
        json!({
            "request_id": request_id,
            "relay_state": relay_state,
            "next": next,
        }),
    );
    let mut response = Redirect::to(&redirect_url).into_response();
    if let Some(header) = flow_cookie_header(&state, &headers, &sealed) {
        response.headers_mut().append(SET_COOKIE, header);
    }
    response
}

#[derive(Debug, Deserialize)]
pub struct SamlAcsForm {
    #[serde(rename = "SAMLResponse")]
    pub saml_response: String,
    #[serde(rename = "RelayState")]
    pub relay_state: Option<String>,
}

pub async fn saml_acs(
    client_addr: ClientAddr,
    State(state): State<Arc<ConsoleState>>,
    headers: HeaderMap,
    AxumPath(alias): AxumPath<String>,
    Form(form): Form<SamlAcsForm>,
) -> Response {
    let Some(provider) = find_saml(&state, &alias) else {
        return not_found_provider();
    };
    let Some(cookie) = flow_cookie(&headers) else {
        return login_error_page(
            &state,
            &headers,
            "Sign-in session expired. Please try again.",
            None,
        )
        .await;
    };
    let flow = match fed::unseal_flow_state(oidc_flow_secret(&state), "saml", &alias, &cookie) {
        Ok(flow) => flow,
        Err(err) => {
            warn!(provider = %alias, error = %err, "invalid SAML flow state");
            return login_error_page(
                &state,
                &headers,
                "Sign-in session is invalid. Please try again.",
                None,
            )
            .await;
        }
    };
    let next = flow
        .get("next")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let expected_relay = flow
        .get("relay_state")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let actual_relay = form.relay_state.as_deref().unwrap_or("");
    if !expected_relay.is_empty() && actual_relay != expected_relay {
        warn!(provider = %alias, "SAML RelayState mismatch");
        return login_error_page(
            &state,
            &headers,
            "Sign-in state mismatch. Please try again.",
            next,
        )
        .await;
    }
    let request_id = flow
        .get("request_id")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let identity = match fed::validate_saml_response(
        provider,
        &form.saml_response,
        if request_id.is_empty() {
            None
        } else {
            Some(request_id)
        },
        fed::now_epoch(),
    ) {
        Ok(identity) => identity,
        Err(err) => {
            warn!(provider = %alias, error = %err, "SAML response validation failed");
            return login_error_page(
                &state,
                &headers,
                "Single sign-on could not be verified",
                next,
            )
            .await;
        }
    };
    complete_federated_login(
        &state,
        &headers,
        client_addr.ip(),
        &format!("saml:{alias}"),
        identity,
        provider.auto_provision,
        provider.default_tenant_id,
        next,
    )
    .await
}

// ---------------------------------------------------------------------------
// Shared account resolution + session issuance
// ---------------------------------------------------------------------------

async fn resolve_identity_user(
    state: &Arc<ConsoleState>,
    identity: &fed::ExternalIdentity,
    auto_provision: bool,
    default_tenant_id: Option<i64>,
) -> anyhow::Result<Option<crate::models::user::Model>> {
    if let Some(email) = identity
        .email
        .as_deref()
        .map(str::trim)
        .filter(|email| !email.is_empty())
        && let Some(user) = state.find_user_by_email(email).await?
    {
        return Ok(Some(user));
    }
    if let Some(username) = identity
        .username
        .as_deref()
        .map(str::trim)
        .filter(|username| !username.is_empty())
        && let Some(user) = state.find_user_by_username(username).await?
    {
        return Ok(Some(user));
    }
    if !auto_provision {
        return Ok(None);
    }
    let Some(email) = identity
        .email
        .as_deref()
        .map(|email| email.trim().to_lowercase())
        .filter(|email| !email.is_empty())
    else {
        anyhow::bail!("identity provider did not supply an email address for auto-provisioning");
    };
    let base = identity
        .username
        .as_deref()
        .map(str::trim)
        .filter(|username| !username.is_empty())
        .map(str::to_string)
        .or_else(|| {
            email
                .split('@')
                .next()
                .filter(|local| !local.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "user".to_string());
    let mut username = base.clone();
    let mut suffix = 1u32;
    while state.username_exists(&username).await? {
        suffix += 1;
        username = format!("{base}{suffix}");
    }
    let tenant_id = default_tenant_id.unwrap_or(rustpbx_tenant::PLATFORM_TENANT_ID);
    let user = state
        .create_federated_user(&email, &username, tenant_id)
        .await?;
    info!(
        username = %user.username,
        tenant_id,
        subject = %identity.subject,
        "auto-provisioned console user from federated identity"
    );
    Ok(Some(user))
}

#[allow(clippy::too_many_arguments)]
async fn complete_federated_login(
    state: &Arc<ConsoleState>,
    headers: &HeaderMap,
    client_ip: IpAddr,
    provider_label: &str,
    identity: fed::ExternalIdentity,
    auto_provision: bool,
    default_tenant_id: Option<i64>,
    next: Option<String>,
) -> Response {
    let user = match resolve_identity_user(state, &identity, auto_provision, default_tenant_id).await
    {
        Ok(Some(user)) => user,
        Ok(None) => {
            warn!(provider = provider_label, subject = %identity.subject, "no console account linked to federated identity");
            return login_error_page(
                state,
                headers,
                "No console account is linked to this identity",
                next,
            )
            .await;
        }
        Err(err) => {
            warn!(provider = provider_label, error = %err, "failed to resolve federated user");
            return internal_error(&err.to_string());
        }
    };
    if !user.is_active {
        return login_error_page(state, headers, "Account is disabled", next).await;
    }
    let secure = is_secure_request(headers);
    if user.mfa_enabled {
        let redirect_target = state.url_for("/login/mfa");
        let mut response = Redirect::to(&redirect_target).into_response();
        if let Some(header) = state.mfa_session_cookie_header(user.id, secure) {
            response.headers_mut().append(SET_COOKIE, header);
        }
        return response;
    }
    if state.require_mfa() {
        let redirect_target = format!("{}?mode=enroll", state.url_for("/login/mfa"));
        let mut response = Redirect::to(&redirect_target).into_response();
        if let Some(header) = state.mfa_session_cookie_header(user.id, secure) {
            response.headers_mut().append(SET_COOKIE, header);
        }
        return response;
    }
    if let Err(err) = state.mark_login(&user, client_ip.to_string()).await {
        warn!("failed to update last_login: {}", err);
    }
    info!(
        provider = provider_label,
        username = %user.username,
        "console login via federated identity"
    );
    let redirect_target = resolve_next_redirect(state.as_ref(), next);
    let mut response = Redirect::to(&redirect_target).into_response();
    state.append_login_cookies(&mut response, &user, secure);
    append_clear_flow_cookie(state, headers, &mut response);
    response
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
    use crate::config::ConsoleConfig;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    async fn state_with_providers() -> Arc<ConsoleState> {
        let mut config = ConsoleConfig::default();
        config.oidc_providers.push(OidcProviderConfig {
            name: "corp".into(),
            alias: "corp".into(),
            enabled: true,
            issuer: "https://idp.example.com".into(),
            client_id: "rustpbx-web".into(),
            client_secret: "secret".into(),
            authorization_endpoint: "https://idp.example.com/authorize".into(),
            token_endpoint: "https://idp.example.com/token".into(),
            jwks_uri: None,
            redirect_uri: "http://localhost/login/oidc/corp/callback".into(),
            scopes: "openid email profile".into(),
            username_claim: "preferred_username".into(),
            auto_provision: false,
            default_tenant_id: None,
            clock_skew_secs: None,
        });
        config.saml_providers.push(SamlProviderConfig {
            name: "corp-saml".into(),
            alias: "corp-saml".into(),
            enabled: true,
            idp_sso_url: "https://idp.example.com/sso".into(),
            idp_entity_id: Some("https://idp.example.com/metadata".into()),
            sp_entity_id: "https://pbx.example.com/saml/metadata".into(),
            acs_url: "http://localhost/login/saml/corp-saml/acs".into(),
            idp_x509_cert: include_str!("../../../tests/fixtures/saml_test_cert.pem").to_string(),
            email_attribute: "email".into(),
            username_attribute: "uid".into(),
            auto_provision: false,
            default_tenant_id: None,
        });
        crate::console::handlers::test_helpers::setup_state_with_config(config).await
    }

    async fn get(app: &Router, uri: &str) -> Response {
        app.clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).must())
            .await
            .must()
    }

    #[test]
    fn federation_provider_config_parses_from_toml() {
        #[derive(Deserialize)]
        struct Wrapper {
            console: ConsoleConfig,
        }
        let toml = r#"
            [console]
            [[console.oidc_providers]]
            name = "corp"
            alias = "corp"
            enabled = true
            issuer = "https://idp.example.com"
            client_id = "web"
            authorization_endpoint = "https://idp.example.com/authorize"
            token_endpoint = "https://idp.example.com/token"
            redirect_uri = "https://pbx.example.com/login/oidc/corp/callback"

            [[console.saml_providers]]
            name = "corp-saml"
            enabled = true
            idp_sso_url = "https://idp.example.com/sso"
            sp_entity_id = "https://pbx.example.com/saml/metadata"
            acs_url = "https://pbx.example.com/login/saml/corp-saml/acs"
            idp_x509_cert = "CERT"
        "#;
        let console = toml::from_str::<Wrapper>(toml).must().console;
        assert_eq!(console.oidc_providers.len(), 1);
        assert_eq!(console.oidc_providers[0].scopes, "openid email profile");
        assert_eq!(console.oidc_providers[0].username_claim, "preferred_username");
        assert!(!console.oidc_providers[0].auto_provision);
        assert_eq!(console.saml_providers.len(), 1);
        assert_eq!(console.saml_providers[0].email_attribute, "email");
        assert_eq!(console.saml_providers[0].username_attribute, "uid");
    }

    #[tokio::test]
    async fn oidc_start_redirects_and_sets_flow_cookie() {
        let state = state_with_providers().await;
        let app = crate::console::handlers::router(state.clone());
        let base = state.base_path().to_string();
        let response = get(&app, &format!("{base}/login/oidc/corp?next=/reports")).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let location = response
            .headers()
            .get(axum::http::header::LOCATION)
            .must()
            .to_str()
            .must();
        assert!(location.starts_with("https://idp.example.com/authorize?"));
        assert!(location.contains("code_challenge_method=S256"));
        assert!(location.contains("state="));
        assert!(location.contains("nonce="));
        let cookies: Vec<String> = response
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok().map(str::to_string))
            .collect();
        assert!(
            cookies
                .iter()
                .any(|cookie| cookie.starts_with("rustpbx_federation_flow=")),
            "expected flow cookie, got {cookies:?}"
        );

        let missing = get(&app, &format!("{base}/login/oidc/missing")).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn oidc_callback_without_flow_cookie_renders_error() {
        let state = state_with_providers().await;
        let app = crate::console::handlers::router(state.clone());
        let base = state.base_path().to_string();
        let response = get(
            &app,
            &format!("{base}/login/oidc/corp/callback?code=abc&state=xyz"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn saml_start_redirects_with_deflated_request() {
        let state = state_with_providers().await;
        let app = crate::console::handlers::router(state.clone());
        let base = state.base_path().to_string();
        let response = get(&app, &format!("{base}/login/saml/corp-saml")).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let location = response
            .headers()
            .get(axum::http::header::LOCATION)
            .must()
            .to_str()
            .must();
        assert!(location.starts_with("https://idp.example.com/sso?SAMLRequest="));
        assert!(location.contains("RelayState="));

        let missing = get(&app, &format!("{base}/login/saml/missing")).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }
}
