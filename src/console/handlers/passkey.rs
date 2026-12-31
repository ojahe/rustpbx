//! Passkey (WebAuthn) enrollment and login for the console.
//!
//! Registration/authentication ceremony state (challenge) is kept in a
//! short-lived signed cookie, so no server-side ceremony store is needed.
//! Verification itself lives in `crate::auth::webauthn`.

use crate::auth::federation as fed;
use crate::auth::webauthn;
use crate::console::ConsoleState;
use crate::console::handlers::user::{is_secure_request, resolve_next_redirect};
use crate::console::middleware::AuthRequired;
use crate::handler::middleware::clientaddr::ClientAddr;
use crate::models::passkey::{ActiveModel, Column, Entity, Model as PasskeyModel};
use axum::Router;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header::SET_COOKIE};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use chrono::Utc;
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, ModelTrait, PaginatorTrait, QueryFilter,
    QueryOrder,
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use tracing::{info, warn};

const CHALLENGE_COOKIE_NAME: &str = "rustpbx_webauthn_challenge";
const CHALLENGE_MAX_AGE: u64 = 600;
const MAX_PASSKEYS_PER_USER: u64 = 10;

pub fn urls() -> Router<Arc<ConsoleState>> {
    Router::new()
        .route("/account/passkeys", get(list_passkeys))
        .route(
            "/account/passkeys/register/options",
            post(register_options),
        )
        .route("/account/passkeys/register", post(register_complete))
        .route("/account/passkeys/{id}/delete", post(delete_passkey))
        .route("/login/passkey/options", post(login_options))
        .route("/login/passkey/verify", post(login_verify))
}

fn json_error(status: StatusCode, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"status": "error", "message": message})),
    )
        .into_response()
}

fn cookie_secure(state: &ConsoleState, headers: &HeaderMap) -> bool {
    state.console_config().secure_cookie || is_secure_request(headers)
}

fn set_challenge_cookie(
    state: &ConsoleState,
    headers: &HeaderMap,
    value: &str,
) -> Option<HeaderValue> {
    let secure = if cookie_secure(state, headers) {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "{CHALLENGE_COOKIE_NAME}={value}; Path=/; HttpOnly; Max-Age={CHALLENGE_MAX_AGE}; SameSite=Lax{secure}"
    );
    HeaderValue::from_str(&cookie).ok()
}

fn clear_challenge_cookie(state: &ConsoleState, headers: &HeaderMap) -> Option<HeaderValue> {
    let secure = if cookie_secure(state, headers) {
        "; Secure"
    } else {
        ""
    };
    let cookie =
        format!("{CHALLENGE_COOKIE_NAME}=; Path=/; HttpOnly; Max-Age=0; SameSite=Lax{secure}");
    HeaderValue::from_str(&cookie).ok()
}

fn read_challenge_cookie(headers: &HeaderMap) -> Option<String> {
    crate::console::i18n::get_cookie(headers, CHALLENGE_COOKIE_NAME)
}

fn flow_secret(state: &ConsoleState) -> &str {
    state.console_config().session_secret.trim()
}

fn seal_challenge(state: &ConsoleState, kind: &str, data: serde_json::Value) -> String {
    fed::seal_flow_state(flow_secret(state), "webauthn", kind, data)
}

fn unseal_challenge(
    state: &ConsoleState,
    kind: &str,
    cookie: &str,
) -> Result<serde_json::Value, String> {
    fed::unseal_flow_state(flow_secret(state), "webauthn", kind, cookie)
}

/// Derive the WebAuthn origin and rpId from the request host.
fn origin_and_rp_id(
    state: &ConsoleState,
    headers: &HeaderMap,
) -> Result<(String, String), String> {
    let host_header = headers
        .get(axum::http::header::HOST)
        .or_else(|| headers.get("x-forwarded-host"))
        .and_then(|value| value.to_str().ok())
        .map(|value| value.split(',').next().unwrap_or(value).trim())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "request has no Host header".to_string())?;
    let scheme = if cookie_secure(state, headers) {
        "https"
    } else {
        "http"
    };
    let host_no_port = if host_header.starts_with('[') {
        host_header
            .split(']')
            .next()
            .map(|host| format!("{host}]"))
            .unwrap_or_else(|| host_header.to_string())
    } else {
        host_header
            .split(':')
            .next()
            .unwrap_or(host_header)
            .to_string()
    };
    Ok((
        format!("{scheme}://{host_header}"),
        host_no_port,
    ))
}

fn transports_to_string(transports: Option<Vec<String>>) -> Option<String> {
    let joined = transports?
        .into_iter()
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| {
            matches!(
                value.as_str(),
                "usb" | "nfc" | "ble" | "internal" | "hybrid"
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

async fn user_passkeys(
    state: &ConsoleState,
    user_id: i64,
    tenant_id: i64,
) -> Result<Vec<PasskeyModel>, sea_orm::DbErr> {
    Entity::find()
        .filter(Column::UserId.eq(user_id))
        .filter(Column::TenantId.eq(tenant_id))
        .order_by_asc(Column::Id)
        .all(state.db())
        .await
}

// ---------------------------------------------------------------------------
// Account management (authenticated)
// ---------------------------------------------------------------------------

pub async fn list_passkeys(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
) -> Response {
    match user_passkeys(&state, user.id, user.tenant_id).await {
        Ok(items) => {
            let payload: Vec<serde_json::Value> = items
                .iter()
                .map(|item| {
                    json!({
                        "id": item.id,
                        "name": item.name,
                        "aaguid": item.aaguid,
                        "transports": item.transports,
                        "sign_count": item.sign_count,
                        "created_at": item.created_at,
                        "last_used_at": item.last_used_at,
                    })
                })
                .collect();
            axum::Json(json!({"items": payload})).into_response()
        }
        Err(err) => {
            warn!("failed to list passkeys: {}", err);
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to load passkeys",
            )
        }
    }
}

pub async fn register_options(
    State(state): State<Arc<ConsoleState>>,
    headers: HeaderMap,
    AuthRequired(user): AuthRequired,
) -> Response {
    let (_origin, rp_id) = match origin_and_rp_id(&state, &headers) {
        Ok(values) => values,
        Err(err) => return json_error(StatusCode::BAD_REQUEST, &err),
    };
    let existing = match user_passkeys(&state, user.id, user.tenant_id).await {
        Ok(items) => items,
        Err(err) => {
            warn!("failed to load passkeys: {}", err);
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to load passkeys",
            );
        }
    };
    if existing.len() as u64 >= MAX_PASSKEYS_PER_USER {
        return json_error(
            StatusCode::CONFLICT,
            "Maximum number of passkeys reached",
        );
    }
    let challenge = webauthn::new_challenge();
    let exclude: Vec<String> = existing.iter().map(|item| item.credential_id.clone()).collect();
    let display_name = if user.username.trim().is_empty() {
        user.email.clone()
    } else {
        user.username.clone()
    };
    let options = webauthn::registration_options_json(
        &challenge,
        &rp_id,
        crate::config::BRAND_NAME,
        &format!("user:{}", user.id),
        &user.email,
        &display_name,
        &exclude,
    );
    let sealed = seal_challenge(
        &state,
        "register",
        json!({"challenge": challenge, "user_id": user.id}),
    );
    let mut response = axum::Json(json!({"publicKey": options})).into_response();
    if let Some(header) = set_challenge_cookie(&state, &headers, &sealed) {
        response.headers_mut().append(SET_COOKIE, header);
    }
    response
}

#[derive(Debug, Deserialize)]
pub struct RegistrationCredentialJson {
    #[serde(default, rename = "rawId")]
    pub raw_id: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    pub response: RegistrationResponseJson,
}

#[derive(Debug, Deserialize)]
pub struct RegistrationResponseJson {
    #[serde(rename = "clientDataJSON")]
    pub client_data_json: String,
    #[serde(rename = "attestationObject")]
    pub attestation_object: String,
    #[serde(default)]
    pub transports: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct RegisterCompleteRequest {
    #[serde(default)]
    pub name: Option<String>,
    pub credential: RegistrationCredentialJson,
}

pub async fn register_complete(
    State(state): State<Arc<ConsoleState>>,
    headers: HeaderMap,
    AuthRequired(user): AuthRequired,
    axum::extract::Json(payload): axum::extract::Json<RegisterCompleteRequest>,
) -> Response {
    let Some(cookie) = read_challenge_cookie(&headers) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Registration session expired, please try again",
        );
    };
    let flow = match unseal_challenge(&state, "register", &cookie) {
        Ok(flow) => flow,
        Err(_) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Registration session is invalid, please try again",
            );
        }
    };
    if flow.get("user_id").and_then(|value| value.as_i64()) != Some(user.id) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Registration session does not match the signed-in user",
        );
    }
    let challenge = flow
        .get("challenge")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let (origin, rp_id) = match origin_and_rp_id(&state, &headers) {
        Ok(values) => values,
        Err(err) => return json_error(StatusCode::BAD_REQUEST, &err),
    };
    let credential_id = payload
        .credential
        .raw_id
        .clone()
        .or_else(|| payload.credential.id.clone())
        .unwrap_or_default();
    let registered = match webauthn::verify_registration(
        challenge,
        &origin,
        &rp_id,
        &credential_id,
        &payload.credential.response.client_data_json,
        &payload.credential.response.attestation_object,
    ) {
        Ok(registered) => registered,
        Err(err) => {
            warn!(user = %user.username, error = %err, "passkey registration verification failed");
            return json_error(StatusCode::UNPROCESSABLE_ENTITY, "Passkey verification failed");
        }
    };

    let count = match Entity::find()
        .filter(Column::UserId.eq(user.id))
        .filter(Column::TenantId.eq(user.tenant_id))
        .count(state.db())
        .await
    {
        Ok(count) => count,
        Err(err) => {
            warn!("failed to count passkeys: {}", err);
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to save passkey",
            );
        }
    };
    if count >= MAX_PASSKEYS_PER_USER {
        return json_error(
            StatusCode::CONFLICT,
            "Maximum number of passkeys reached",
        );
    }
    if let Ok(Some(_)) = Entity::find()
        .filter(Column::CredentialId.eq(&registered.credential_id))
        .one(state.db())
        .await
    {
        return json_error(StatusCode::CONFLICT, "Passkey is already registered");
    }
    let name = payload
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.chars().take(64).collect::<String>())
        .unwrap_or_else(|| "Passkey".to_string());
    let active = ActiveModel {
        tenant_id: Set(user.tenant_id),
        user_id: Set(user.id),
        credential_id: Set(registered.credential_id.clone()),
        public_key: Set(registered.public_key_b64.clone()),
        sign_count: Set(registered.sign_count),
        aaguid: Set(registered.aaguid.clone()),
        transports: Set(transports_to_string(payload.credential.response.transports)),
        name: Set(name.clone()),
        created_at: Set(Utc::now()),
        last_used_at: Set(None),
        ..Default::default()
    };
    let saved = match active.insert(state.db()).await {
        Ok(saved) => saved,
        Err(err) => {
            warn!("failed to save passkey: {}", err);
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to save passkey",
            );
        }
    };
    info!(user = %user.username, passkey = %name, "registered passkey");
    let mut response = axum::Json(json!({
        "status": "ok",
        "passkey": {
            "id": saved.id,
            "name": saved.name,
            "created_at": saved.created_at,
        },
    }))
    .into_response();
    if let Some(header) = clear_challenge_cookie(&state, &headers) {
        response.headers_mut().append(SET_COOKIE, header);
    }
    response
}

pub async fn delete_passkey(
    State(state): State<Arc<ConsoleState>>,
    headers: HeaderMap,
    AuthRequired(user): AuthRequired,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    let Some(passkey) = Entity::find()
        .filter(Column::Id.eq(id))
        .filter(Column::UserId.eq(user.id))
        .filter(Column::TenantId.eq(user.tenant_id))
        .one(state.db())
        .await
        .ok()
        .flatten()
    else {
        return json_error(StatusCode::NOT_FOUND, "Passkey not found");
    };
    if let Err(err) = passkey.delete(state.db()).await {
        warn!("failed to delete passkey: {}", err);
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to delete passkey",
        );
    }
    info!(user = %user.username, passkey_id = id, "deleted passkey");
    let mut response = axum::Json(json!({"status": "ok"})).into_response();
    if let Some(header) = clear_challenge_cookie(&state, &headers) {
        response.headers_mut().append(SET_COOKIE, header);
    }
    response
}

// ---------------------------------------------------------------------------
// Login
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
pub struct LoginOptionsRequest {
    #[serde(default)]
    pub identifier: Option<String>,
    #[serde(default)]
    pub next: Option<String>,
}

pub async fn login_options(
    State(state): State<Arc<ConsoleState>>,
    headers: HeaderMap,
    axum::extract::Json(payload): axum::extract::Json<LoginOptionsRequest>,
) -> Response {
    let (_origin, rp_id) = match origin_and_rp_id(&state, &headers) {
        Ok(values) => values,
        Err(err) => return json_error(StatusCode::BAD_REQUEST, &err),
    };
    let challenge = webauthn::new_challenge();
    let mut allow_credentials = Vec::new();
    if let Some(identifier) = payload
        .identifier
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let user = if identifier.contains('@') {
            match state.find_user_by_email(&identifier.to_lowercase()).await {
                Ok(user) => user,
                Err(err) => {
                    warn!("failed to look up user: {}", err);
                    None
                }
            }
        } else {
            match state.find_user_by_username(identifier).await {
                Ok(user) => user,
                Err(err) => {
                    warn!("failed to look up user: {}", err);
                    None
                }
            }
        };
        if let Some(user) = user.filter(|user| user.is_active) {
            if let Ok(passkeys) = user_passkeys(&state, user.id, user.tenant_id).await {
                allow_credentials = passkeys
                    .iter()
                    .map(|item| item.credential_id.clone())
                    .collect();
            }
        }
    }
    let options =
        webauthn::authentication_options_json(&challenge, &rp_id, &allow_credentials);
    let next = payload
        .next
        .filter(|value| !value.trim().is_empty());
    let sealed = seal_challenge(
        &state,
        "login",
        json!({"challenge": challenge, "next": next}),
    );
    let mut response = axum::Json(json!({"publicKey": options})).into_response();
    if let Some(header) = set_challenge_cookie(&state, &headers, &sealed) {
        response.headers_mut().append(SET_COOKIE, header);
    }
    response
}

#[derive(Debug, Deserialize)]
pub struct AuthenticationResponseJson {
    #[serde(rename = "clientDataJSON")]
    pub client_data_json: String,
    #[serde(rename = "authenticatorData")]
    pub authenticator_data: String,
    pub signature: String,
    #[serde(default, rename = "userHandle")]
    pub user_handle: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AuthenticationCredentialJson {
    #[serde(default, rename = "rawId")]
    pub raw_id: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    pub response: AuthenticationResponseJson,
}

#[derive(Debug, Deserialize)]
pub struct LoginVerifyRequest {
    pub credential: AuthenticationCredentialJson,
}

pub async fn login_verify(
    client_addr: ClientAddr,
    State(state): State<Arc<ConsoleState>>,
    headers: HeaderMap,
    axum::extract::Json(payload): axum::extract::Json<LoginVerifyRequest>,
) -> Response {
    let Some(cookie) = read_challenge_cookie(&headers) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Sign-in session expired, please try again",
        );
    };
    let flow = match unseal_challenge(&state, "login", &cookie) {
        Ok(flow) => flow,
        Err(_) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Sign-in session is invalid, please try again",
            );
        }
    };
    let challenge = flow
        .get("challenge")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let next = flow
        .get("next")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let (origin, rp_id) = match origin_and_rp_id(&state, &headers) {
        Ok(values) => values,
        Err(err) => return json_error(StatusCode::BAD_REQUEST, &err),
    };
    let credential_id = payload
        .credential
        .raw_id
        .clone()
        .or_else(|| payload.credential.id.clone())
        .unwrap_or_default();
    let passkey = match Entity::find()
        .filter(Column::CredentialId.eq(&credential_id))
        .one(state.db())
        .await
    {
        Ok(Some(passkey)) => passkey,
        Ok(None) => {
            return json_error(StatusCode::UNAUTHORIZED, "Passkey sign-in failed");
        }
        Err(err) => {
            warn!("failed to look up passkey: {}", err);
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Passkey sign-in failed",
            );
        }
    };
    let result = match webauthn::verify_authentication(
        challenge,
        &origin,
        &rp_id,
        &passkey.public_key,
        passkey.sign_count,
        &credential_id,
        &payload.credential.response.client_data_json,
        &payload.credential.response.authenticator_data,
        &payload.credential.response.signature,
    ) {
        Ok(result) => result,
        Err(err) => {
            warn!(passkey_id = passkey.id, error = %err, "passkey authentication failed");
            return json_error(StatusCode::UNAUTHORIZED, "Passkey sign-in failed");
        }
    };
    let user = match crate::models::user::Entity::find_by_id(passkey.user_id)
        .one(state.db())
        .await
    {
        Ok(Some(user)) if user.is_active && user.tenant_id == passkey.tenant_id => user,
        _ => return json_error(StatusCode::UNAUTHORIZED, "Passkey sign-in failed"),
    };
    // Persist counter and last-used timestamp.
    let mut active: ActiveModel = passkey.clone().into();
    active.sign_count = Set(result.new_sign_count);
    active.last_used_at = Set(Some(Utc::now()));
    if let Err(err) = active.update(state.db()).await {
        warn!("failed to update passkey counter: {}", err);
    }

    if let Err(err) = state
        .mark_login(&user, client_addr.ip().to_string())
        .await
    {
        warn!("failed to update last_login: {}", err);
    }
    info!(user = %user.username, "console login via passkey");

    let mut response = if !result.user_verified && user.mfa_enabled {
        let redirect = state.url_for("/login/mfa");
        let mut resp = axum::Json(json!({"status": "ok", "redirect": redirect})).into_response();
        if let Some(header) =
            state.mfa_session_cookie_header(user.id, is_secure_request(&headers))
        {
            resp.headers_mut().append(SET_COOKIE, header);
        }
        resp
    } else if !result.user_verified && state.require_mfa() {
        let redirect = format!("{}?mode=enroll", state.url_for("/login/mfa"));
        let mut resp = axum::Json(json!({"status": "ok", "redirect": redirect})).into_response();
        if let Some(header) =
            state.mfa_session_cookie_header(user.id, is_secure_request(&headers))
        {
            resp.headers_mut().append(SET_COOKIE, header);
        }
        resp
    } else {
        let redirect = resolve_next_redirect(state.as_ref(), next);
        let mut resp = axum::Json(json!({"status": "ok", "redirect": redirect})).into_response();
        state.append_login_cookies(&mut resp, &user, is_secure_request(&headers));
        resp
    };
    if let Some(header) = clear_challenge_cookie(&state, &headers) {
        response.headers_mut().append(SET_COOKIE, header);
    }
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
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
    use sha2::{Digest, Sha256};
    use tower::ServiceExt;

    fn b64url(bytes: &[u8]) -> String {
        URL_SAFE_NO_PAD.encode(bytes)
    }

    fn cbor_head(major: u8, len: usize, out: &mut Vec<u8>) {
        if len < 24 {
            out.push((major << 5) | len as u8);
        } else if len <= 0xff {
            out.push((major << 5) | 24);
            out.push(len as u8);
        } else if len <= 0xffff {
            out.push((major << 5) | 25);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            out.push((major << 5) | 26);
            out.extend_from_slice(&(len as u32).to_be_bytes());
        }
    }
    fn cbor_uint(v: u64, out: &mut Vec<u8>) {
        cbor_head(0, v as usize, out);
    }
    fn cbor_neg(v: i64, out: &mut Vec<u8>) {
        cbor_head(1, (-1 - v) as usize, out);
    }
    fn cbor_bytes(b: &[u8], out: &mut Vec<u8>) {
        cbor_head(2, b.len(), out);
        out.extend_from_slice(b);
    }
    fn cbor_text(s: &str, out: &mut Vec<u8>) {
        cbor_head(3, s.len(), out);
        out.extend_from_slice(s.as_bytes());
    }
    fn cbor_map(entries: &[(Vec<u8>, Vec<u8>)], out: &mut Vec<u8>) {
        cbor_head(5, entries.len(), out);
        for (k, v) in entries {
            out.extend_from_slice(k);
            out.extend_from_slice(v);
        }
    }
    fn cose_es256(x: &[u8], y: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut k1 = Vec::new();
        cbor_uint(1, &mut k1);
        let mut v1 = Vec::new();
        cbor_uint(2, &mut v1);
        let mut k3 = Vec::new();
        cbor_uint(3, &mut k3);
        let mut v3 = Vec::new();
        cbor_neg(-7, &mut v3);
        let mut km1 = Vec::new();
        cbor_neg(-1, &mut km1);
        let mut vm1 = Vec::new();
        cbor_uint(1, &mut vm1);
        let mut km2 = Vec::new();
        cbor_neg(-2, &mut km2);
        let mut vm2 = Vec::new();
        cbor_bytes(x, &mut vm2);
        let mut km3 = Vec::new();
        cbor_neg(-3, &mut km3);
        let mut vm3 = Vec::new();
        cbor_bytes(y, &mut vm3);
        cbor_map(
            &[(k1, v1), (k3, v3), (km1, vm1), (km2, vm2), (km3, vm3)],
            &mut out,
        );
        out
    }
    fn attestation(rp_id: &str, cred_id: &[u8], cose: &[u8]) -> Vec<u8> {
        let mut auth_data = Vec::new();
        auth_data.extend_from_slice(Sha256::digest(rp_id.as_bytes()).as_slice());
        auth_data.push(0x41);
        auth_data.extend_from_slice(&0u32.to_be_bytes());
        auth_data.extend_from_slice(&[0u8; 16]);
        auth_data.extend_from_slice(&(cred_id.len() as u16).to_be_bytes());
        auth_data.extend_from_slice(cred_id);
        auth_data.extend_from_slice(cose);
        let mut out = Vec::new();
        let mut k1 = Vec::new();
        cbor_text("fmt", &mut k1);
        let mut v1 = Vec::new();
        cbor_text("none", &mut v1);
        let mut k2 = Vec::new();
        cbor_text("authData", &mut k2);
        let mut v2 = Vec::new();
        cbor_bytes(&auth_data, &mut v2);
        let mut k3 = Vec::new();
        cbor_text("attStmt", &mut k3);
        let mut v3 = Vec::new();
        cbor_map(&[], &mut v3);
        cbor_map(&[(k1, v1), (k2, v2), (k3, v3)], &mut out);
        out
    }
    fn client_data(typ: &str, challenge: &str, origin: &str) -> String {
        b64url(
            &serde_json::to_vec(&json!({
                "type": typ,
                "challenge": challenge,
                "origin": origin,
                "crossOrigin": false,
            }))
            .must(),
        )
    }

    async fn send(app: &Router, request: Request<Body>) -> Response {
        app.clone().oneshot(request).await.must()
    }

    async fn body_json(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .must();
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
    }

    fn cookie_value(response: &Response, name: &str) -> Option<String> {
        response
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find_map(|raw| {
                let first = raw.split(';').next()?;
                let (key, value) = first.split_once('=')?;
                if key == name {
                    Some(value.to_string())
                } else {
                    None
                }
            })
    }

    #[tokio::test]
    async fn passkey_register_login_and_delete_flow() {
        let state = crate::console::handlers::test_helpers::setup_state_with_config(
            ConsoleConfig::default(),
        )
        .await;
        let app = crate::console::handlers::router(state.clone());
        let user = state
            .create_user("passkey@example.com", "passkeyuser", "password123")
            .await
            .must();
        let session_cookie = state.session_cookie_header(&user, false).must();
        let session_value = session_cookie
            .to_str()
            .must()
            .split(';')
            .next()
            .must()
            .split_once('=')
            .must()
            .1
            .to_string();

        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).must();
        let keypair =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
                .must();
        let point = keypair.public_key().as_ref().to_vec();
        let cose = cose_es256(&point[1..33], &point[33..65]);
        let cred_id = b"test-passkey-credential-1";
        let origin = "http://localhost";
        let rp_id = "localhost";

        // 1. Registration options.
        let request = Request::builder()
            .method("POST")
            .uri("/console/account/passkeys/register/options")
            .header("host", "localhost")
            .header("authorization", format!("Bearer {session_value}"))
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .must();
        let response = send(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let challenge_cookie = cookie_value(&response, CHALLENGE_COOKIE_NAME).must();
        let options = body_json(response).await;
        let challenge = options["publicKey"]["challenge"].as_str().must().to_string();
        assert_eq!(options["publicKey"]["rp"]["id"], "localhost");

        // 2. Complete registration.
        let credential = json!({
            "name": "Test security key",
            "credential": {
                "id": b64url(cred_id),
                "rawId": b64url(cred_id),
                "type": "public-key",
                "response": {
                    "clientDataJSON": client_data("webauthn.create", &challenge, origin),
                    "attestationObject": b64url(&attestation(rp_id, cred_id, &cose)),
                    "transports": ["internal"],
                }
            }
        });
        let request = Request::builder()
            .method("POST")
            .uri("/console/account/passkeys/register")
            .header("host", "localhost")
            .header("authorization", format!("Bearer {session_value}"))
            .header("content-type", "application/json")
            .header("cookie", format!("{CHALLENGE_COOKIE_NAME}={challenge_cookie}"))
            .body(Body::from(credential.to_string()))
            .must();
        let response = send(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let registered = body_json(response).await;
        let passkey_id = registered["passkey"]["id"].as_i64().must();
        assert_eq!(registered["passkey"]["name"], "Test security key");

        // 3. List passkeys.
        let request = Request::builder()
            .uri("/console/account/passkeys")
            .header("host", "localhost")
            .header("authorization", format!("Bearer {session_value}"))
            .body(Body::empty())
            .must();
        let response = send(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let listed = body_json(response).await;
        assert_eq!(listed["items"].as_array().must().len(), 1);
        assert_eq!(listed["items"][0]["name"], "Test security key");

        // 4. Login options + verify.
        let request = Request::builder()
            .method("POST")
            .uri("/console/login/passkey/options")
            .header("host", "localhost")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"next":"/reports"}"#))
            .must();
        let response = send(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let login_cookie = cookie_value(&response, CHALLENGE_COOKIE_NAME).must();
        let login_options = body_json(response).await;
        let login_challenge = login_options["publicKey"]["challenge"]
            .as_str()
            .must()
            .to_string();
        let client = client_data("webauthn.get", &login_challenge, origin);
        let client_raw = URL_SAFE_NO_PAD.decode(&client).must();
        let mut auth_data = Vec::new();
        auth_data.extend_from_slice(Sha256::digest(rp_id.as_bytes()).as_slice());
        auth_data.push(0x05);
        auth_data.extend_from_slice(&1u32.to_be_bytes());
        let mut signed = auth_data.clone();
        signed.extend_from_slice(Sha256::digest(&client_raw).as_slice());
        let signature = keypair.sign(&rng, &signed).must();
        let login_body = json!({
            "credential": {
                "id": b64url(cred_id),
                "rawId": b64url(cred_id),
                "type": "public-key",
                "response": {
                    "clientDataJSON": client,
                    "authenticatorData": b64url(&auth_data),
                    "signature": b64url(signature.as_ref()),
                }
            }
        });
        let request = Request::builder()
            .method("POST")
            .uri("/console/login/passkey/verify")
            .header("host", "localhost")
            .header("content-type", "application/json")
            .header("cookie", format!("{CHALLENGE_COOKIE_NAME}={login_cookie}"))
            .body(Body::from(login_body.to_string()))
            .must();
        let response = send(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(cookie_value(&response, "rustpbx_session").is_some());
        let verified = body_json(response).await;
        assert_eq!(verified["redirect"], "/console/reports");
        let stored = Entity::find_by_id(passkey_id).one(state.db()).await.must().must();
        assert_eq!(stored.sign_count, 1);
        assert!(stored.last_used_at.is_some());

        // 5. Delete passkey.
        let request = Request::builder()
            .method("POST")
            .uri(format!("/console/account/passkeys/{passkey_id}/delete"))
            .header("host", "localhost")
            .header("authorization", format!("Bearer {session_value}"))
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .must();
        let response = send(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            Entity::find_by_id(passkey_id)
                .one(state.db())
                .await
                .must()
                .is_none()
        );
    }

    #[tokio::test]
    async fn passkey_verify_rejects_missing_challenge_cookie() {
        let state = crate::console::handlers::test_helpers::setup_state_with_config(
            ConsoleConfig::default(),
        )
        .await;
        let app = crate::console::handlers::router(state);
        let request = Request::builder()
            .method("POST")
            .uri("/console/login/passkey/verify")
            .header("host", "localhost")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"credential":{"id":"x","response":{"clientDataJSON":"","authenticatorData":"","signature":""}}}"#))
            .must();
        let response = send(&app, request).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
