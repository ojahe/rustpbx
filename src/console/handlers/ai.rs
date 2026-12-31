//! Console API for AI provider configuration.
//!
//! Provider definitions and API keys remain in the server configuration
//! (`[ai]`); this API exposes a sanitized catalog and lets each tenant select
//! a named provider/model/voice per capability (LLM, STT, TTS). Two utility
//! endpoints exercise the configured providers: Prompt TTS (text → audio) and
//! transcription (audio → text), both with fallback to the server default
//! provider.

use crate::ai::{
    PROMPT_TTS_MAX_CHARS, TRANSCRIBE_MAX_AUDIO_BYTES, TenantAiSelection, provider_catalog_json,
};
use crate::config::AiConfig;
use crate::console::config_helpers::json_error;
use crate::console::middleware::AuthRequired;
use crate::console::tenant;
use crate::console::ConsoleState;
use crate::models::ai_settings::{ActiveModel, Column, Entity};
use axum::Router;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::Utc;
use sea_orm::ActiveValue::Set;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, TransactionTrait};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tracing::{info, warn};

const TRANSCRIBE_BODY_LIMIT_BYTES: usize = 12 * 1024 * 1024;

pub fn urls() -> Router<Arc<ConsoleState>> {
    Router::new()
        .route("/settings/ai", get(get_ai_settings).put(update_ai_settings))
        .route("/settings/ai/prompt-tts", post(prompt_tts))
        .route(
            "/settings/ai/transcribe",
            post(transcribe).layer(DefaultBodyLimit::max(TRANSCRIBE_BODY_LIMIT_BYTES)),
        )
}

pub fn api_urls() -> Router<Arc<ConsoleState>> {
    Router::new()
        .route("/settings/ai", get(get_ai_settings).put(update_ai_settings))
        .route("/settings/ai/prompt-tts", post(prompt_tts))
        .route(
            "/settings/ai/transcribe",
            post(transcribe).layer(DefaultBodyLimit::max(TRANSCRIBE_BODY_LIMIT_BYTES)),
        )
}

fn bad_request(message: impl Into<String>) -> Response {
    json_error(StatusCode::BAD_REQUEST, message)
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AiSettingsPayload {
    #[serde(default)]
    pub llm_provider: Option<String>,
    #[serde(default)]
    pub llm_model: Option<String>,
    #[serde(default)]
    pub stt_provider: Option<String>,
    #[serde(default)]
    pub stt_model: Option<String>,
    #[serde(default)]
    pub tts_provider: Option<String>,
    #[serde(default)]
    pub tts_voice: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PromptTtsPayload {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub voice: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TranscribePayload {
    #[serde(default)]
    pub audio_base64: String,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
}

fn selection_json(selection: &TenantAiSelection) -> Value {
    json!({
        "llm_provider": selection.llm_provider,
        "llm_model": selection.llm_model,
        "stt_provider": selection.stt_provider,
        "stt_model": selection.stt_model,
        "tts_provider": selection.tts_provider,
        "tts_voice": selection.tts_voice,
    })
}

fn settings_json(ai: &AiConfig, tenant_id: i64, selection: &TenantAiSelection) -> Value {
    json!({
        "tenant_id": tenant_id,
        "allow_tenant_selection": ai.allow_tenant_selection,
        "selection": selection_json(selection),
        "providers": provider_catalog_json(ai),
    })
}

fn normalize_field(
    label: &str,
    value: Option<String>,
    max_len: usize,
) -> Result<Option<String>, String> {
    match value {
        None => Ok(None),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if trimmed.chars().count() > max_len {
                return Err(format!(
                    "{label} must be at most {max_len} characters"
                ));
            }
            if trimmed.chars().any(char::is_control) {
                return Err(format!("{label} contains control characters"));
            }
            Ok(Some(trimmed.to_string()))
        }
    }
}

fn validate_provider_exists<'a>(
    capability: &str,
    selection: Option<&str>,
    names: impl Iterator<Item = &'a str>,
) -> Result<(), String> {
    let Some(name) = selection else {
        return Ok(());
    };
    if names.into_iter().any(|candidate| candidate == name) {
        Ok(())
    } else {
        Err(format!("unknown {capability} provider '{name}'"))
    }
}

async fn load_selection(
    state: &ConsoleState,
    tenant_id: i64,
) -> Result<TenantAiSelection, Response> {
    match Entity::find()
        .filter(Column::TenantId.eq(tenant_id))
        .one(state.db())
        .await
    {
        Ok(Some(model)) => Ok(TenantAiSelection::from_model(&model)),
        Ok(None) => Ok(TenantAiSelection::default()),
        Err(err) => {
            warn!("failed to load tenant AI settings: {}", err);
            Err(json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to load AI settings",
            ))
        }
    }
}

pub async fn get_ai_settings(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "system", "read").await {
        return resp;
    }
    let tenant_id = tenant::user_tenant_id(&user);
    let selection = match load_selection(&state, tenant_id).await {
        Ok(selection) => selection,
        Err(resp) => return resp,
    };
    axum::Json(settings_json(&state.ai_config(), tenant_id, &selection)).into_response()
}

pub async fn update_ai_settings(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    axum::extract::Json(payload): axum::extract::Json<AiSettingsPayload>,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "system", "write").await {
        return resp;
    }
    let ai = state.ai_config();
    let llm_provider = match normalize_field("llm_provider", payload.llm_provider, 128) {
        Ok(value) => value,
        Err(err) => return bad_request(err),
    };
    let llm_model = match normalize_field("llm_model", payload.llm_model, 128) {
        Ok(value) => value,
        Err(err) => return bad_request(err),
    };
    let stt_provider = match normalize_field("stt_provider", payload.stt_provider, 128) {
        Ok(value) => value,
        Err(err) => return bad_request(err),
    };
    let stt_model = match normalize_field("stt_model", payload.stt_model, 128) {
        Ok(value) => value,
        Err(err) => return bad_request(err),
    };
    let tts_provider = match normalize_field("tts_provider", payload.tts_provider, 128) {
        Ok(value) => value,
        Err(err) => return bad_request(err),
    };
    let tts_voice = match normalize_field("tts_voice", payload.tts_voice, 64) {
        Ok(value) => value,
        Err(err) => return bad_request(err),
    };
    let selection = TenantAiSelection {
        llm_provider,
        llm_model,
        stt_provider,
        stt_model,
        tts_provider,
        tts_voice,
    };
    if let Err(err) = validate_provider_exists(
        "llm",
        selection.llm_provider.as_deref(),
        ai.llm_providers.iter().map(|p| p.name.as_str()),
    ) {
        return bad_request(err);
    }
    if let Err(err) = validate_provider_exists(
        "stt",
        selection.stt_provider.as_deref(),
        ai.stt_providers.iter().map(|p| p.name.as_str()),
    ) {
        return bad_request(err);
    }
    if let Err(err) = validate_provider_exists(
        "tts",
        selection.tts_provider.as_deref(),
        ai.tts_providers.iter().map(|p| p.name.as_str()),
    ) {
        return bad_request(err);
    }
    if !ai.allow_tenant_selection && !selection.is_empty() {
        return bad_request(
            "tenant AI provider selection is disabled by the server configuration",
        );
    }

    let tenant_id = tenant::user_tenant_id(&user);
    let tx = match state.db().begin().await {
        Ok(tx) => tx,
        Err(err) => {
            warn!("failed to begin AI settings transaction: {}", err);
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to save AI settings",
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
            warn!("failed to load tenant AI settings: {}", err);
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to save AI settings",
            );
        }
    };
    let now = Utc::now();
    let saved = if let Some(model) = existing {
        let mut active: ActiveModel = model.into();
        active.llm_provider = Set(selection.llm_provider.clone());
        active.llm_model = Set(selection.llm_model.clone());
        active.stt_provider = Set(selection.stt_provider.clone());
        active.stt_model = Set(selection.stt_model.clone());
        active.tts_provider = Set(selection.tts_provider.clone());
        active.tts_voice = Set(selection.tts_voice.clone());
        active.updated_at = Set(now);
        active.updated_by = Set(Some(user.username.clone()));
        match active.update(&tx).await {
            Ok(model) => model,
            Err(err) => {
                let _ = tx.rollback().await;
                warn!("failed to update tenant AI settings: {}", err);
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save AI settings",
                );
            }
        }
    } else {
        let active = ActiveModel {
            tenant_id: Set(tenant_id),
            llm_provider: Set(selection.llm_provider.clone()),
            llm_model: Set(selection.llm_model.clone()),
            stt_provider: Set(selection.stt_provider.clone()),
            stt_model: Set(selection.stt_model.clone()),
            tts_provider: Set(selection.tts_provider.clone()),
            tts_voice: Set(selection.tts_voice.clone()),
            updated_at: Set(now),
            updated_by: Set(Some(user.username.clone())),
            ..Default::default()
        };
        match active.insert(&tx).await {
            Ok(model) => model,
            Err(err) => {
                let _ = tx.rollback().await;
                warn!("failed to insert tenant AI settings: {}", err);
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save AI settings",
                );
            }
        }
    };
    if let Err(err) = tenant::audit_in_tx(
        &tx,
        &user,
        "PUT /settings/ai",
        "/settings/ai",
        json!({ "selection": selection_json(&selection) }),
    )
    .await
    {
        let _ = tx.rollback().await;
        warn!("failed to write AI settings audit: {}", err);
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to save AI settings",
        );
    }
    if let Err(err) = tx.commit().await {
        warn!("failed to commit tenant AI settings: {}", err);
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to save AI settings",
        );
    }
    let saved_selection = TenantAiSelection::from_model(&saved);
    info!(tenant_id, "updated tenant AI provider selection");
    tenant::mark_audited(
        axum::Json(settings_json(&ai, tenant_id, &saved_selection)).into_response(),
    )
}

fn audio_content_type(format: &str) -> &'static str {
    match format.to_ascii_lowercase().as_str() {
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg",
        "m4a" | "mp4" => "audio/mp4",
        "webm" => "audio/webm",
        _ => "application/octet-stream",
    }
}

pub async fn prompt_tts(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    axum::extract::Json(payload): axum::extract::Json<PromptTtsPayload>,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "system", "write").await {
        return resp;
    }
    let text = payload.text.trim();
    if text.is_empty() {
        return bad_request("text is required");
    }
    if text.chars().count() > PROMPT_TTS_MAX_CHARS {
        return bad_request(format!(
            "text must be at most {PROMPT_TTS_MAX_CHARS} characters"
        ));
    }
    let voice = match normalize_field("voice", payload.voice, 64) {
        Ok(voice) => voice,
        Err(err) => return bad_request(err),
    };
    let tenant_id = tenant::user_tenant_id(&user);
    let selection = match load_selection(&state, tenant_id).await {
        Ok(selection) => selection,
        Err(resp) => return resp,
    };
    let ai = state.ai_config();
    match crate::ai::synthesize_prompt_tts(
        &ai,
        selection.tts_provider.as_deref(),
        selection.tts_voice.as_deref(),
        voice.as_deref(),
        text,
    )
    .await
    {
        Ok(output) => {
            let content_type = audio_content_type(&output.format);
            axum::Json(json!({
                "provider": output.provider,
                "voice": output.voice,
                "format": output.format,
                "content_type": content_type,
                "audio_base64": BASE64.encode(&output.bytes),
            }))
            .into_response()
        }
        Err(crate::ai::AiCallError::NotConfigured { .. }) => json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "No TTS provider is configured",
        ),
        Err(error) => {
            warn!(tenant_id, error = %error, "prompt TTS failed");
            json_error(StatusCode::BAD_GATEWAY, "TTS synthesis failed")
        }
    }
}

pub async fn transcribe(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    axum::extract::Json(payload): axum::extract::Json<TranscribePayload>,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "system", "write").await {
        return resp;
    }
    let encoded: String = payload
        .audio_base64
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if encoded.is_empty() {
        return bad_request("audio_base64 is required");
    }
    let audio = match BASE64.decode(encoded.as_bytes()) {
        Ok(audio) if !audio.is_empty() => audio,
        _ => return bad_request("audio_base64 is not valid base64"),
    };
    if audio.len() > TRANSCRIBE_MAX_AUDIO_BYTES {
        return bad_request(format!(
            "audio exceeds the maximum size of {TRANSCRIBE_MAX_AUDIO_BYTES} bytes"
        ));
    }
    let content_type = match normalize_field("content_type", payload.content_type, 64) {
        Ok(value) => value.unwrap_or_else(|| "audio/wav".to_string()),
        Err(err) => return bad_request(err),
    };
    if !(content_type.starts_with("audio/") || content_type == "application/octet-stream") {
        return bad_request("content_type must be an audio/* MIME type");
    }
    let language = match normalize_field("language", payload.language, 16) {
        Ok(language) => language,
        Err(err) => return bad_request(err),
    };
    if let Some(language) = &language
        && !language
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return bad_request("language must be an ISO language tag such as 'en' or 'zh-CN'");
    }
    let tenant_id = tenant::user_tenant_id(&user);
    let selection = match load_selection(&state, tenant_id).await {
        Ok(selection) => selection,
        Err(resp) => return resp,
    };
    let ai = state.ai_config();
    match crate::ai::transcribe_audio(
        &ai,
        selection.stt_provider.as_deref(),
        selection.stt_model.as_deref(),
        &audio,
        Some(&content_type),
        language.as_deref(),
    )
    .await
    {
        Ok(output) => axum::Json(json!({
            "provider": output.provider,
            "model": output.model,
            "text": output.text,
            "language": output.language,
        }))
        .into_response(),
        Err(crate::ai::AiCallError::NotConfigured { .. }) => json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "No STT provider is configured",
        ),
        Err(error) => {
            warn!(tenant_id, error = %error, "transcription failed");
            json_error(StatusCode::BAD_GATEWAY, "Transcription failed")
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
    use crate::config::{LlmProviderConfig, SttProviderConfig, TtsProviderConfig};
    use crate::console::handlers::test_helpers::{
        setup_state, superuser, unprivileged_user, user_in_tenant,
    };
    use crate::models::ai_settings::ActiveModel as AiSettingsActiveModel;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    fn test_ai_config(tts_primary_url: &str, tts_fallback_url: &str, stt_base_url: &str) -> AiConfig {
        AiConfig {
            default_llm: Some("llm-cloud".to_string()),
            default_stt: Some("stt-cloud".to_string()),
            default_tts: Some("tts-fallback".to_string()),
            allow_tenant_selection: true,
            llm_providers: vec![
                LlmProviderConfig {
                    name: "llm-cloud".to_string(),
                    kind: "openai_compatible".to_string(),
                    base_url: "https://llm.example.com/v1".to_string(),
                    api_key: Some("sk-llm-secret".to_string()),
                    model: "gpt-4o-mini".to_string(),
                    timeout_ms: 8000,
                },
                LlmProviderConfig {
                    name: "llm-local-gpu".to_string(),
                    kind: "local_gpu".to_string(),
                    base_url: "http://127.0.0.1:11434/v1".to_string(),
                    api_key: None,
                    model: "qwen2.5".to_string(),
                    timeout_ms: 8000,
                },
            ],
            stt_providers: vec![SttProviderConfig {
                name: "stt-cloud".to_string(),
                kind: "openai_compatible".to_string(),
                base_url: stt_base_url.to_string(),
                api_key: Some("sk-stt-secret".to_string()),
                model: "whisper-1".to_string(),
                language: None,
                timeout_ms: 5000,
                headers: Default::default(),
            }],
            tts_providers: vec![
                TtsProviderConfig {
                    name: "tts-primary".to_string(),
                    kind: "http".to_string(),
                    url: tts_primary_url.to_string(),
                    method: "POST".to_string(),
                    param_name: "text".to_string(),
                    api_key: Some("sk-tts-primary-secret".to_string()),
                    model: None,
                    voice: Some("voice-primary".to_string()),
                    output_format: "wav".to_string(),
                    timeout_ms: 2000,
                    extra_params: Default::default(),
                    headers: Default::default(),
                },
                TtsProviderConfig {
                    name: "tts-fallback".to_string(),
                    kind: "http".to_string(),
                    url: tts_fallback_url.to_string(),
                    method: "POST".to_string(),
                    param_name: "text".to_string(),
                    api_key: Some("sk-tts-fallback-secret".to_string()),
                    model: None,
                    voice: Some("voice-fallback".to_string()),
                    output_format: "wav".to_string(),
                    timeout_ms: 2000,
                    extra_params: Default::default(),
                    headers: Default::default(),
                },
            ],
        }
    }

    async fn login_session(app: &axum::Router, state: &ConsoleState, user: &str) -> String {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("{}/login", state.base_path()))
                    .header("host", "localhost")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("identifier={user}&password=password123")))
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
        cookies
            .iter()
            .find(|c| c.starts_with("rustpbx_session="))
            .and_then(|c| c.split_once('=').map(|(_, value)| value.to_string()))
            .must()
    }

    async fn response_json(response: Response) -> (StatusCode, String, Value) {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .must();
        let text = String::from_utf8_lossy(&bytes).to_string();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, text, value)
    }

    async fn spawn_mock(app: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.must();
        let addr = listener.local_addr().must();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn ai_settings_roundtrip_validates_isolates_and_hides_secrets() {
        let state = setup_state().await;
        state
            .create_user("aiadmin@example.com", "aiadmin", "password123")
            .await
            .must();
        state.set_ai_config(test_ai_config(
            "http://127.0.0.1:9/tts",
            "http://127.0.0.1:9/tts",
            "http://127.0.0.1:9/stt",
        ));
        let app = crate::console::handlers::router(state.clone());
        let base = state.base_path().to_string();
        let session = login_session(&app, &state, "aiadmin").await;

        // Defaults before any selection exists.
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("{base}/settings/ai"))
                    .header("host", "localhost")
                    .header("authorization", format!("Bearer {session}"))
                    .body(Body::empty())
                    .must(),
            )
            .await
            .must();
        let (status, raw, json_body) = response_json(response).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json_body["tenant_id"], 1);
        assert_eq!(json_body["allow_tenant_selection"], true);
        assert_eq!(json_body["selection"]["tts_provider"], Value::Null);
        assert!(json_body["providers"]["llm"].as_array().must().len() >= 2);
        assert!(raw.contains("\"has_api_key\":true"));
        for secret in [
            "sk-llm-secret",
            "sk-stt-secret",
            "sk-tts-primary-secret",
            "sk-tts-fallback-secret",
        ] {
            assert!(!raw.contains(secret), "response must not leak {secret}");
        }

        // Unknown provider names are rejected.
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("{base}/settings/ai"))
                    .header("host", "localhost")
                    .header("authorization", format!("Bearer {session}"))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"llm_provider":"does-not-exist"}"#))
                    .must(),
            )
            .await
            .must();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        // Valid selection is saved and echoed without secrets.
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("{base}/settings/ai"))
                    .header("host", "localhost")
                    .header("authorization", format!("Bearer {session}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "llm_provider": "llm-local-gpu",
                            "llm_model": "qwen2.5:7b",
                            "stt_provider": "stt-cloud",
                            "stt_model": "whisper-large-v3",
                            "tts_provider": "tts-primary",
                            "tts_voice": "voice-primary"
                        })
                        .to_string(),
                    ))
                    .must(),
            )
            .await
            .must();
        let (status, raw, json_body) = response_json(response).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json_body["selection"]["llm_provider"], "llm-local-gpu");
        assert_eq!(json_body["selection"]["llm_model"], "qwen2.5:7b");
        assert_eq!(json_body["selection"]["stt_provider"], "stt-cloud");
        assert_eq!(json_body["selection"]["tts_provider"], "tts-primary");
        assert_eq!(json_body["selection"]["tts_voice"], "voice-primary");
        assert!(!raw.contains("sk-llm-secret"));
        assert!(!raw.contains("sk-tts-primary-secret"));

        // Stored in the tenant's row only.
        let stored = Entity::find()
            .filter(Column::TenantId.eq(1))
            .one(state.db())
            .await
            .must()
            .must();
        assert_eq!(stored.tts_provider.as_deref(), Some("tts-primary"));
        assert_eq!(stored.updated_by.as_deref(), Some("aiadmin"));

        // Another tenant's row is isolated.
        AiSettingsActiveModel {
            tenant_id: Set(2),
            tts_provider: Set(Some("tts-fallback".to_string())),
            updated_at: Set(Utc::now()),
            updated_by: Set(Some("other".to_string())),
            ..Default::default()
        }
        .insert(state.db())
        .await
        .must();
        let tenant2 = user_in_tenant(2, 2, true);
        let response = get_ai_settings(State(state.clone()), AuthRequired(tenant2)).await;
        let (status, _, json_body) = response_json(response).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json_body["tenant_id"], 2);
        assert_eq!(json_body["selection"]["tts_provider"], "tts-fallback");
        assert_eq!(json_body["selection"]["llm_provider"], Value::Null);

        // Tenant selection can be disabled server-side.
        let mut locked = state.ai_config();
        locked.allow_tenant_selection = false;
        state.set_ai_config(locked);
        let response = update_ai_settings(
            State(state.clone()),
            AuthRequired(superuser()),
            axum::extract::Json(AiSettingsPayload {
                tts_provider: Some("tts-primary".to_string()),
                ..Default::default()
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn prompt_tts_and_transcribe_fall_back_and_never_leak_secrets() {
        let state = setup_state().await;

        let tts_fail = spawn_mock(Router::new().route(
            "/fail",
            post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "upstream error") }),
        ))
        .await;
        let tts_ok = spawn_mock(Router::new().route(
            "/speak",
            post(|| async { (StatusCode::OK, b"RIFF-fake-wav-bytes".to_vec()) }),
        ))
        .await;
        let stt_ok = spawn_mock(Router::new().route(
            "/v1/audio/transcriptions",
            post(|_multipart: axum::extract::Multipart| async {
                axum::Json(json!({ "text": "hello world" }))
            }),
        ))
        .await;

        let ai = test_ai_config(
            &format!("{tts_fail}/fail"),
            &format!("{tts_ok}/speak"),
            &format!("{stt_ok}/v1"),
        );
        state.set_ai_config(ai);

        // Tenant 1 selects the failing primary TTS provider → falls back to
        // the server default provider.
        AiSettingsActiveModel {
            tenant_id: Set(1),
            tts_provider: Set(Some("tts-primary".to_string())),
            updated_at: Set(Utc::now()),
            updated_by: Set(Some("tester".to_string())),
            ..Default::default()
        }
        .insert(state.db())
        .await
        .must();

        let response = prompt_tts(
            State(state.clone()),
            AuthRequired(superuser()),
            axum::extract::Json(PromptTtsPayload {
                text: "Welcome to the conference.".to_string(),
                voice: None,
            }),
        )
        .await;
        let (status, raw, json_body) = response_json(response).await;
        assert_eq!(status, StatusCode::OK, "body: {raw}");
        assert_eq!(json_body["provider"], "tts-fallback");
        assert_eq!(json_body["content_type"], "audio/wav");
        let audio = BASE64
            .decode(json_body["audio_base64"].as_str().must())
            .must();
        assert_eq!(audio, b"RIFF-fake-wav-bytes");
        for secret in [
            "sk-llm-secret",
            "sk-stt-secret",
            "sk-tts-primary-secret",
            "sk-tts-fallback-secret",
        ] {
            assert!(!raw.contains(secret), "body must not leak {secret}");
        }

        // Transcription uses the configured STT provider.
        let response = transcribe(
            State(state.clone()),
            AuthRequired(superuser()),
            axum::extract::Json(TranscribePayload {
                audio_base64: BASE64.encode(b"fake-audio-bytes"),
                content_type: Some("audio/wav".to_string()),
                language: Some("en".to_string()),
            }),
        )
        .await;
        let (status, raw, json_body) = response_json(response).await;
        assert_eq!(status, StatusCode::OK, "body: {raw}");
        assert_eq!(json_body["provider"], "stt-cloud");
        assert_eq!(json_body["model"], "whisper-1");
        assert_eq!(json_body["text"], "hello world");
        assert!(!raw.contains("sk-stt-secret"));

        // Validation failures.
        let response = prompt_tts(
            State(state.clone()),
            AuthRequired(superuser()),
            axum::extract::Json(PromptTtsPayload {
                text: "   ".to_string(),
                voice: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let response = transcribe(
            State(state.clone()),
            AuthRequired(superuser()),
            axum::extract::Json(TranscribePayload {
                audio_base64: "not-base64!!".to_string(),
                content_type: None,
                language: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let response = transcribe(
            State(state.clone()),
            AuthRequired(superuser()),
            axum::extract::Json(TranscribePayload {
                audio_base64: BASE64.encode(b"audio"),
                content_type: Some("text/plain".to_string()),
                language: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        // Permission denial for users without system:write.
        let response = prompt_tts(
            State(state.clone()),
            AuthRequired(unprivileged_user()),
            axum::extract::Json(PromptTtsPayload {
                text: "hello".to_string(),
                voice: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let response = transcribe(
            State(state.clone()),
            AuthRequired(unprivileged_user()),
            axum::extract::Json(TranscribePayload {
                audio_base64: BASE64.encode(b"audio"),
                content_type: None,
                language: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        // All providers failing → 502 without leaking anything.
        let failing_config = test_ai_config(
            &format!("{tts_fail}/fail"),
            &format!("{tts_fail}/fail"),
            &format!("{tts_ok}/missing"),
        );
        state.set_ai_config(failing_config);
        let response = prompt_tts(
            State(state.clone()),
            AuthRequired(superuser()),
            axum::extract::Json(PromptTtsPayload {
                text: "hello".to_string(),
                voice: None,
            }),
        )
        .await;
        let (status, raw, _) = response_json(response).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(!raw.contains("sk-"));
        let response = transcribe(
            State(state.clone()),
            AuthRequired(superuser()),
            axum::extract::Json(TranscribePayload {
                audio_base64: BASE64.encode(b"audio"),
                content_type: None,
                language: None,
            }),
        )
        .await;
        let (status, raw, _) = response_json(response).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(!raw.contains("sk-"));

        // Nothing configured → 503 degradation signal.
        state.set_ai_config(AiConfig::default());
        let response = prompt_tts(
            State(state.clone()),
            AuthRequired(superuser()),
            axum::extract::Json(PromptTtsPayload {
                text: "hello".to_string(),
                voice: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let response = transcribe(
            State(state),
            AuthRequired(superuser()),
            axum::extract::Json(TranscribePayload {
                audio_base64: BASE64.encode(b"audio"),
                content_type: None,
                language: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
