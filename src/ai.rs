//! AI provider catalog resolution and provider calls (LLM/STT/TTS).
//!
//! Provider definitions and credentials live in the server configuration
//! (`[ai]`); tenants only pick a named provider/model/voice per capability.
//! Resolution order is: tenant selection → server default → error. Provider
//! calls degrade by trying the remaining candidates in order; failures are
//! logged with provider names only (never keys or headers) and the caller gets
//! a sanitized error.

use crate::config::{
    AI_MAX_TIMEOUT_MS, AI_MIN_TIMEOUT_MS, AiConfig, LlmProviderConfig, SttProviderConfig,
    TtsProviderConfig,
};
use crate::tts::{BodyFormat, HttpTtsConfig};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::Duration;
use tracing::warn;

pub const PROMPT_TTS_MAX_CHARS: usize = 2000;
pub const TRANSCRIBE_MAX_AUDIO_BYTES: usize = 8 * 1024 * 1024;

const LLM_KINDS: [&str; 3] = ["openai_compatible", "anthropic", "local_gpu"];
const STT_KINDS: [&str; 2] = ["openai_compatible", "local_whisper"];
const TTS_KINDS: [&str; 1] = ["http"];

fn check_provider_name(capability: &str, name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || name != name.trim()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        bail!(
            "ai.{capability} provider name '{name}' must be 1..=64 characters of [A-Za-z0-9._-]"
        );
    }
    Ok(())
}

fn check_http_url(capability: &str, name: &str, field: &str, value: &str) -> Result<()> {
    if !(value.starts_with("http://") || value.starts_with("https://")) {
        bail!("ai.{capability} provider '{name}' {field} must be an http(s) URL");
    }
    Ok(())
}

fn check_timeout(capability: &str, name: &str, timeout_ms: u64) -> Result<()> {
    if !(AI_MIN_TIMEOUT_MS..=AI_MAX_TIMEOUT_MS).contains(&timeout_ms) {
        bail!(
            "ai.{capability} provider '{name}' timeout_ms must be between {AI_MIN_TIMEOUT_MS} and {AI_MAX_TIMEOUT_MS}"
        );
    }
    Ok(())
}

fn check_kind(capability: &str, name: &str, kind: &str, allowed: &[&str]) -> Result<()> {
    if !allowed.contains(&kind) {
        bail!(
            "ai.{capability} provider '{name}' kind '{kind}' is not supported (allowed: {})",
            allowed.join(", ")
        );
    }
    Ok(())
}

fn check_unique<'a>(
    capability: &str,
    names: impl Iterator<Item = &'a str>,
) -> Result<()> {
    let mut seen = HashSet::new();
    for name in names {
        if !seen.insert(name) {
            bail!("ai.{capability} providers contain duplicate name '{name}'");
        }
    }
    Ok(())
}

fn check_default(capability: &str, default: Option<&str>, names: &[&str]) -> Result<()> {
    if let Some(default) = default
        && !names.contains(&default)
    {
        bail!("ai.default_{capability} '{default}' is not defined in ai.{capability}_providers");
    }
    Ok(())
}

/// Validate the `[ai]` configuration at startup so misconfiguration fails
/// loudly instead of at the first provider call.
pub fn validate_ai_config(cfg: &AiConfig) -> Result<()> {
    for provider in &cfg.llm_providers {
        check_provider_name("llm", &provider.name)?;
        check_kind("llm", &provider.name, &provider.kind, &LLM_KINDS)?;
        check_http_url("llm", &provider.name, "base_url", &provider.base_url)?;
        check_timeout("llm", &provider.name, provider.timeout_ms)?;
    }
    check_unique("llm", cfg.llm_providers.iter().map(|p| p.name.as_str()))?;

    for provider in &cfg.stt_providers {
        check_provider_name("stt", &provider.name)?;
        check_kind("stt", &provider.name, &provider.kind, &STT_KINDS)?;
        check_http_url("stt", &provider.name, "base_url", &provider.base_url)?;
        check_timeout("stt", &provider.name, provider.timeout_ms)?;
    }
    check_unique("stt", cfg.stt_providers.iter().map(|p| p.name.as_str()))?;

    for provider in &cfg.tts_providers {
        check_provider_name("tts", &provider.name)?;
        check_kind("tts", &provider.name, &provider.kind, &TTS_KINDS)?;
        check_http_url("tts", &provider.name, "url", &provider.url)?;
        check_timeout("tts", &provider.name, provider.timeout_ms)?;
    }
    check_unique("tts", cfg.tts_providers.iter().map(|p| p.name.as_str()))?;

    let llm_names: Vec<&str> = cfg.llm_providers.iter().map(|p| p.name.as_str()).collect();
    check_default("llm", cfg.default_llm.as_deref(), &llm_names)?;
    let stt_names: Vec<&str> = cfg.stt_providers.iter().map(|p| p.name.as_str()).collect();
    check_default("stt", cfg.default_stt.as_deref(), &stt_names)?;
    let tts_names: Vec<&str> = cfg.tts_providers.iter().map(|p| p.name.as_str()).collect();
    check_default("tts", cfg.default_tts.as_deref(), &tts_names)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiResolveError {
    NotConfigured { capability: &'static str },
    UnknownProvider { capability: &'static str, name: String },
}

impl std::fmt::Display for AiResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AiResolveError::NotConfigured { capability } => {
                write!(f, "no {capability} provider is configured")
            }
            AiResolveError::UnknownProvider { capability, name } => {
                write!(f, "unknown {capability} provider '{name}'")
            }
        }
    }
}

impl std::error::Error for AiResolveError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiCallError {
    NotConfigured { capability: &'static str },
    Upstream { capability: &'static str },
}

impl std::fmt::Display for AiCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AiCallError::NotConfigured { capability } => {
                write!(f, "no {capability} provider is configured")
            }
            AiCallError::Upstream { capability } => {
                write!(f, "{capability} provider call failed")
            }
        }
    }
}

impl std::error::Error for AiCallError {}

fn ordered_llm<'a>(cfg: &'a AiConfig, selected: Option<&str>) -> Vec<&'a LlmProviderConfig> {
    let mut candidates: Vec<&LlmProviderConfig> = Vec::new();
    if let Some(name) = selected.filter(|name| !name.is_empty()) {
        match cfg.llm_providers.iter().find(|p| p.name == name) {
            Some(provider) => candidates.push(provider),
            None => warn!(
                provider = name,
                "tenant-selected LLM provider is not in the server catalog; falling back to default"
            ),
        }
    }
    if let Some(name) = cfg.default_llm.as_deref()
        && let Some(provider) = cfg.llm_providers.iter().find(|p| p.name == name)
        && !candidates.iter().any(|p| p.name == provider.name)
    {
        candidates.push(provider);
    }
    candidates
}

/// Load a tenant's saved AI provider selection (`None` when the tenant never
/// saved one).
pub async fn load_tenant_selection(
    db: &sea_orm::DatabaseConnection,
    tenant_id: i64,
) -> std::result::Result<Option<TenantAiSelection>, sea_orm::DbErr> {
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
    let model = crate::models::ai_settings::Entity::find()
        .filter(crate::models::ai_settings::Column::TenantId.eq(tenant_id))
        .one(db)
        .await?;
    Ok(model.as_ref().map(TenantAiSelection::from_model))
}

#[derive(Debug, Clone)]
pub struct LlmOutput {
    pub provider: String,
    pub model: String,
    pub content: String,
}

/// Send a single-turn chat completion to the tenant's LLM provider (or the
/// server default), falling back to the other candidate on failure. Supports
/// OpenAI-compatible/local endpoints (`/chat/completions`) and Anthropic
/// (`/messages`).
pub async fn chat_completion(
    cfg: &AiConfig,
    selected_provider: Option<&str>,
    model_override: Option<&str>,
    system: &str,
    prompt: &str,
    max_tokens: u32,
) -> std::result::Result<LlmOutput, AiCallError> {
    let candidates = ordered_llm(cfg, selected_provider);
    if candidates.is_empty() {
        return Err(AiCallError::NotConfigured { capability: "llm" });
    }
    let client = crate::http_util::build_keepalive_client(None, None)
        .map_err(|_| AiCallError::Upstream { capability: "llm" })?;

    for (index, provider) in candidates.iter().enumerate() {
        let model = if index == 0 {
            model_override
                .map(str::trim)
                .filter(|model| !model.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| provider.model.clone())
        } else {
            provider.model.clone()
        };
        let api_key = provider
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty());
        let base_url = provider.base_url.trim_end_matches('/');
        let request = if provider.kind == "anthropic" {
            let mut request = client
                .post(format!("{base_url}/messages"))
                .timeout(Duration::from_millis(provider.timeout_ms))
                .header("anthropic-version", "2023-06-01")
                .json(&json!({
                    "model": model,
                    "max_tokens": max_tokens,
                    "system": system,
                    "messages": [{ "role": "user", "content": prompt }],
                }));
            if let Some(key) = api_key {
                request = request.header("x-api-key", key);
            }
            request
        } else {
            let mut request = client
                .post(format!("{base_url}/chat/completions"))
                .timeout(Duration::from_millis(provider.timeout_ms))
                .json(&json!({
                    "model": model,
                    "max_tokens": max_tokens,
                    "temperature": 0.2,
                    "messages": [
                        { "role": "system", "content": system },
                        { "role": "user", "content": prompt }
                    ],
                }));
            if let Some(key) = api_key {
                request = request.header("authorization", format!("Bearer {key}"));
            }
            request
        };
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                warn!(
                    provider = %provider.name,
                    error = %error,
                    "LLM provider call failed"
                );
                continue;
            }
        };
        if !response.status().is_success() {
            warn!(
                provider = %provider.name,
                status = %response.status(),
                "LLM provider returned non-success status"
            );
            continue;
        }
        let value = match response.json::<Value>().await {
            Ok(value) => value,
            Err(error) => {
                warn!(
                    provider = %provider.name,
                    error = %error,
                    "LLM provider returned an invalid JSON response"
                );
                continue;
            }
        };
        let content = if provider.kind == "anthropic" {
            value
                .get("content")
                .and_then(Value::as_array)
                .and_then(|blocks| {
                    blocks
                        .iter()
                        .find_map(|block| block.get("text").and_then(Value::as_str))
                })
                .map(str::to_string)
        } else {
            value
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        match content.map(|text| text.trim().to_string()) {
            Some(text) if !text.is_empty() => {
                return Ok(LlmOutput {
                    provider: provider.name.clone(),
                    model,
                    content: text,
                });
            }
            _ => {
                warn!(
                    provider = %provider.name,
                    "LLM provider response did not contain assistant content"
                );
            }
        }
    }
    Err(AiCallError::Upstream { capability: "llm" })
}

/// Per-tenant provider selection (mirrors `rustpbx_tenant_ai_settings`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TenantAiSelection {
    pub llm_provider: Option<String>,
    pub llm_model: Option<String>,
    pub stt_provider: Option<String>,
    pub stt_model: Option<String>,
    pub tts_provider: Option<String>,
    pub tts_voice: Option<String>,
}

impl TenantAiSelection {
    pub fn from_model(model: &crate::models::ai_settings::Model) -> Self {
        Self {
            llm_provider: model.llm_provider.clone(),
            llm_model: model.llm_model.clone(),
            stt_provider: model.stt_provider.clone(),
            stt_model: model.stt_model.clone(),
            tts_provider: model.tts_provider.clone(),
            tts_voice: model.tts_voice.clone(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.llm_provider.is_none()
            && self.llm_model.is_none()
            && self.stt_provider.is_none()
            && self.stt_model.is_none()
            && self.tts_provider.is_none()
            && self.tts_voice.is_none()
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedLlm<'a> {
    pub provider: &'a LlmProviderConfig,
    pub model: String,
}

/// Resolve the effective LLM provider for a tenant: explicit selection →
/// server default → `NotConfigured`.
pub fn resolve_llm<'a>(
    cfg: &'a AiConfig,
    selected_provider: Option<&str>,
    model_override: Option<&str>,
) -> std::result::Result<ResolvedLlm<'a>, AiResolveError> {
    let provider = match selected_provider.filter(|name| !name.is_empty()) {
        Some(name) => cfg
            .llm_providers
            .iter()
            .find(|provider| provider.name == name)
            .ok_or_else(|| AiResolveError::UnknownProvider {
                capability: "llm",
                name: name.to_string(),
            })?,
        None => cfg
            .default_llm
            .as_deref()
            .and_then(|name| cfg.llm_providers.iter().find(|p| p.name == name))
            .ok_or(AiResolveError::NotConfigured { capability: "llm" })?,
    };
    let model = model_override
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| provider.model.clone());
    Ok(ResolvedLlm { provider, model })
}

fn ordered_tts<'a>(cfg: &'a AiConfig, selected: Option<&str>) -> Vec<&'a TtsProviderConfig> {
    let mut candidates: Vec<&TtsProviderConfig> = Vec::new();
    if let Some(name) = selected.filter(|name| !name.is_empty()) {
        match cfg.tts_providers.iter().find(|p| p.name == name) {
            Some(provider) => candidates.push(provider),
            None => warn!(
                provider = name,
                "tenant-selected TTS provider is not in the server catalog; falling back to default"
            ),
        }
    }
    if let Some(name) = cfg.default_tts.as_deref()
        && let Some(provider) = cfg.tts_providers.iter().find(|p| p.name == name)
        && !candidates.iter().any(|p| p.name == provider.name)
    {
        candidates.push(provider);
    }
    candidates
}

fn ordered_stt<'a>(cfg: &'a AiConfig, selected: Option<&str>) -> Vec<&'a SttProviderConfig> {
    let mut candidates: Vec<&SttProviderConfig> = Vec::new();
    if let Some(name) = selected.filter(|name| !name.is_empty()) {
        match cfg.stt_providers.iter().find(|p| p.name == name) {
            Some(provider) => candidates.push(provider),
            None => warn!(
                provider = name,
                "tenant-selected STT provider is not in the server catalog; falling back to default"
            ),
        }
    }
    if let Some(name) = cfg.default_stt.as_deref()
        && let Some(provider) = cfg.stt_providers.iter().find(|p| p.name == name)
        && !candidates.iter().any(|p| p.name == provider.name)
    {
        candidates.push(provider);
    }
    candidates
}

/// Sanitized provider catalog for API responses. Never includes API keys,
/// headers or extra parameters.
pub fn provider_catalog_json(cfg: &AiConfig) -> Value {
    let has_key = |api_key: &Option<String>| {
        api_key
            .as_deref()
            .is_some_and(|key| !key.trim().is_empty())
    };
    json!({
        "llm": cfg
            .llm_providers
            .iter()
            .map(|provider| json!({
                "name": provider.name,
                "kind": provider.kind,
                "endpoint": provider.base_url,
                "model": provider.model,
                "timeout_ms": provider.timeout_ms,
                "has_api_key": has_key(&provider.api_key),
                "is_default": cfg.default_llm.as_deref() == Some(provider.name.as_str()),
            }))
            .collect::<Vec<_>>(),
        "stt": cfg
            .stt_providers
            .iter()
            .map(|provider| json!({
                "name": provider.name,
                "kind": provider.kind,
                "endpoint": provider.base_url,
                "model": provider.model,
                "language": provider.language,
                "timeout_ms": provider.timeout_ms,
                "has_api_key": has_key(&provider.api_key),
                "is_default": cfg.default_stt.as_deref() == Some(provider.name.as_str()),
            }))
            .collect::<Vec<_>>(),
        "tts": cfg
            .tts_providers
            .iter()
            .map(|provider| json!({
                "name": provider.name,
                "kind": provider.kind,
                "endpoint": provider.url,
                "method": provider.method,
                "model": provider.model,
                "voice": provider.voice,
                "output_format": provider.output_format,
                "timeout_ms": provider.timeout_ms,
                "has_api_key": has_key(&provider.api_key),
                "is_default": cfg.default_tts.as_deref() == Some(provider.name.as_str()),
            }))
            .collect::<Vec<_>>(),
    })
}

#[derive(Debug, Clone)]
pub struct TtsOutput {
    pub provider: String,
    pub voice: Option<String>,
    pub format: String,
    pub bytes: bytes::Bytes,
}

fn timeout_seconds(timeout_ms: u64) -> u64 {
    timeout_ms.div_ceil(1000).max(1)
}

fn tts_auth_headers(provider: &TtsProviderConfig) -> std::collections::HashMap<String, String> {
    let mut headers = provider.headers.clone();
    if let Some(key) = provider.api_key.as_deref().map(str::trim).filter(|k| !k.is_empty())
        && !headers
            .keys()
            .any(|name| name.eq_ignore_ascii_case("authorization"))
    {
        headers.insert("Authorization".to_string(), format!("Bearer {key}"));
    }
    headers
}

/// Synthesize prompt text into audio using the tenant selection, falling back
/// to the server default provider when the primary call fails.
pub async fn synthesize_prompt_tts(
    cfg: &AiConfig,
    selected_provider: Option<&str>,
    selected_voice: Option<&str>,
    voice_override: Option<&str>,
    text: &str,
) -> std::result::Result<TtsOutput, AiCallError> {
    let candidates = ordered_tts(cfg, selected_provider);
    if candidates.is_empty() {
        return Err(AiCallError::NotConfigured { capability: "tts" });
    }
    let client = crate::http_util::build_keepalive_client(None, None)
        .map_err(|_| AiCallError::Upstream { capability: "tts" })?;
    let requested_voice = voice_override
        .map(str::trim)
        .filter(|voice| !voice.is_empty())
        .or_else(|| selected_voice.map(str::trim).filter(|voice| !voice.is_empty()));

    for (index, provider) in candidates.iter().enumerate() {
        let voice = if index == 0 {
            requested_voice
                .map(str::to_string)
                .or_else(|| provider.voice.clone())
        } else {
            provider.voice.clone()
        };
        let mut extra_params = provider.extra_params.clone();
        if let Some(model) = provider.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            extra_params
                .entry("model".to_string())
                .or_insert_with(|| model.to_string());
        }
        let body_format = if provider.method.eq_ignore_ascii_case("GET") {
            BodyFormat::Query
        } else {
            BodyFormat::Json
        };
        let http_config = HttpTtsConfig {
            url: provider.url.clone(),
            method: provider.method.clone(),
            param_name: provider.param_name.clone(),
            extra_params,
            headers: tts_auth_headers(provider),
            output_format: provider.output_format.clone(),
            timeout_seconds: timeout_seconds(provider.timeout_ms),
            body_format,
        };
        match crate::tts::http_driver::synthesize_http(
            &http_config,
            &client,
            text,
            voice.as_deref(),
        )
        .await
        {
            Ok(bytes) => {
                return Ok(TtsOutput {
                    provider: provider.name.clone(),
                    voice,
                    format: provider.output_format.clone(),
                    bytes,
                });
            }
            Err(error) => {
                warn!(
                    provider = %provider.name,
                    error = %error,
                    "prompt TTS provider call failed"
                );
            }
        }
    }
    Err(AiCallError::Upstream { capability: "tts" })
}

#[derive(Debug, Clone)]
pub struct SttOutput {
    pub provider: String,
    pub model: String,
    pub text: String,
    pub language: Option<String>,
}

fn stt_auth_headers(provider: &SttProviderConfig) -> std::collections::HashMap<String, String> {
    let mut headers = provider.headers.clone();
    if let Some(key) = provider.api_key.as_deref().map(str::trim).filter(|k| !k.is_empty())
        && !headers
            .keys()
            .any(|name| name.eq_ignore_ascii_case("authorization"))
    {
        headers.insert("Authorization".to_string(), format!("Bearer {key}"));
    }
    headers
}

fn audio_file_name(content_type: &str) -> &'static str {
    match content_type {
        "audio/mpeg" | "audio/mp3" => "audio.mp3",
        "audio/ogg" | "audio/opus" => "audio.ogg",
        "audio/webm" => "audio.webm",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "audio.m4a",
        _ => "audio.wav",
    }
}

/// Transcribe audio using the tenant selection, falling back to the server
/// default provider when the primary call fails.
pub async fn transcribe_audio(
    cfg: &AiConfig,
    selected_provider: Option<&str>,
    selected_model: Option<&str>,
    audio: &[u8],
    content_type: Option<&str>,
    language: Option<&str>,
) -> std::result::Result<SttOutput, AiCallError> {
    let candidates = ordered_stt(cfg, selected_provider);
    if candidates.is_empty() {
        return Err(AiCallError::NotConfigured { capability: "stt" });
    }
    let client = crate::http_util::build_keepalive_client(None, None)
        .map_err(|_| AiCallError::Upstream { capability: "stt" })?;
    let content_type = content_type
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("audio/wav");

    for (index, provider) in candidates.iter().enumerate() {
        let model = if index == 0 {
            selected_model
                .map(str::trim)
                .filter(|model| !model.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| provider.model.clone())
        } else {
            provider.model.clone()
        };
        let language = language
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| provider.language.clone());
        let path = match provider.kind.as_str() {
            "local_whisper" => "/inference",
            _ => "/audio/transcriptions",
        };
        let url = format!("{}{}", provider.base_url.trim_end_matches('/'), path);
        let part = match reqwest::multipart::Part::bytes(audio.to_vec())
            .file_name(audio_file_name(content_type))
            .mime_str(content_type)
        {
            Ok(part) => part,
            Err(_) => continue,
        };
        let mut form = reqwest::multipart::Form::new()
            .part("file", part)
            .text("response_format", "json");
        if !model.is_empty() {
            form = form.text("model", model.clone());
        }
        if let Some(language) = &language {
            form = form.text("language", language.clone());
        }
        let mut request = client
            .post(&url)
            .timeout(Duration::from_millis(provider.timeout_ms))
            .multipart(form);
        for (name, value) in stt_auth_headers(provider) {
            request = request.header(name.as_str(), value.as_str());
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                warn!(
                    provider = %provider.name,
                    error = %error,
                    "STT provider call failed"
                );
                continue;
            }
        };
        if !response.status().is_success() {
            warn!(
                provider = %provider.name,
                status = %response.status(),
                "STT provider returned non-success status"
            );
            continue;
        }
        match response.json::<Value>().await {
            Ok(value) => {
                if let Some(text) = value.get("text").and_then(Value::as_str) {
                    return Ok(SttOutput {
                        provider: provider.name.clone(),
                        model,
                        text: text.to_string(),
                        language,
                    });
                }
                warn!(
                    provider = %provider.name,
                    "STT provider response did not contain a text field"
                );
            }
            Err(error) => {
                warn!(
                    provider = %provider.name,
                    error = %error,
                    "STT provider returned an invalid JSON response"
                );
            }
        }
    }
    Err(AiCallError::Upstream { capability: "stt" })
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

    fn sample_tts(name: &str) -> TtsProviderConfig {
        TtsProviderConfig {
            name: name.to_string(),
            kind: "http".to_string(),
            url: "https://tts.example.com/synthesize".to_string(),
            method: "POST".to_string(),
            param_name: "text".to_string(),
            api_key: Some("super-secret-tts-key".to_string()),
            model: None,
            voice: Some("voice-a".to_string()),
            output_format: "wav".to_string(),
            timeout_ms: 4000,
            extra_params: Default::default(),
            headers: Default::default(),
        }
    }

    fn sample_config() -> AiConfig {
        AiConfig {
            default_llm: Some("llm-default".to_string()),
            default_stt: Some("stt-default".to_string()),
            default_tts: Some("tts-default".to_string()),
            allow_tenant_selection: true,
            llm_providers: vec![LlmProviderConfig {
                name: "llm-default".to_string(),
                kind: "openai_compatible".to_string(),
                base_url: "https://llm.example.com/v1".to_string(),
                api_key: Some("super-secret-llm-key".to_string()),
                model: "gpt-4o-mini".to_string(),
                timeout_ms: 8000,
            }],
            stt_providers: vec![SttProviderConfig {
                name: "stt-default".to_string(),
                kind: "openai_compatible".to_string(),
                base_url: "https://stt.example.com/v1".to_string(),
                api_key: Some("super-secret-stt-key".to_string()),
                model: "whisper-1".to_string(),
                language: None,
                timeout_ms: 5000,
                headers: Default::default(),
            }],
            tts_providers: vec![sample_tts("tts-default")],
        }
    }

    #[test]
    fn validation_rejects_bad_catalogues() {
        let ok = sample_config();
        validate_ai_config(&ok).must();

        let mut duplicate = ok.clone();
        duplicate.tts_providers.push(sample_tts("tts-default"));
        assert!(validate_ai_config(&duplicate).is_err());

        let mut bad_url = ok.clone();
        bad_url.llm_providers[0].base_url = "ftp://example.com".to_string();
        assert!(validate_ai_config(&bad_url).is_err());

        let mut bad_timeout = ok.clone();
        bad_timeout.stt_providers[0].timeout_ms = 0;
        assert!(validate_ai_config(&bad_timeout).is_err());

        let mut unknown_default = ok.clone();
        unknown_default.default_tts = Some("missing".to_string());
        assert!(validate_ai_config(&unknown_default).is_err());

        let mut bad_kind = ok.clone();
        bad_kind.tts_providers[0].kind = "carrier_pigeon".to_string();
        assert!(validate_ai_config(&bad_kind).is_err());

        let mut bad_name = ok.clone();
        bad_name.tts_providers[0].name = "has space".to_string();
        assert!(validate_ai_config(&bad_name).is_err());
    }

    #[test]
    fn debug_redacts_api_keys_and_headers() {
        let cfg = sample_config();
        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains("super-secret"));
        assert!(rendered.contains("<redacted>"));
    }

    #[test]
    fn catalog_json_never_contains_secrets() {
        let cfg = sample_config();
        let rendered = provider_catalog_json(&cfg).to_string();
        assert!(!rendered.contains("super-secret"));
        assert!(rendered.contains("\"has_api_key\":true"));
        assert!(rendered.contains("\"is_default\":true"));
    }

    #[test]
    fn resolution_prefers_tenant_selection_then_server_default() {
        let cfg = sample_config();
        let resolved = resolve_llm(&cfg, None, None).must();
        assert_eq!(resolved.provider.name, "llm-default");
        assert_eq!(resolved.model, "gpt-4o-mini");

        let resolved = resolve_llm(&cfg, Some("llm-default"), Some("custom-model")).must();
        assert_eq!(resolved.model, "custom-model");

        let error = resolve_llm(&cfg, Some("unknown"), None).unwrap_err();
        assert_eq!(
            error,
            AiResolveError::UnknownProvider {
                capability: "llm",
                name: "unknown".to_string()
            }
        );

        let empty = AiConfig::default();
        assert_eq!(
            resolve_llm(&empty, None, None).unwrap_err(),
            AiResolveError::NotConfigured { capability: "llm" }
        );
    }

    #[test]
    fn resolution_orders_tenant_provider_before_server_default() {
        let mut cfg = sample_config();
        let mut tenant_tts = sample_tts("tts-tenant");
        tenant_tts.timeout_ms = 2000;
        cfg.tts_providers.push(tenant_tts);
        let ordered = ordered_tts(&cfg, Some("tts-tenant"));
        assert_eq!(ordered.len(), 2);
        assert_eq!(ordered[0].name, "tts-tenant");
        assert_eq!(ordered[1].name, "tts-default");
        // Duplicate selection of the default collapses to one candidate.
        let ordered = ordered_tts(&cfg, Some("tts-default"));
        assert_eq!(ordered.len(), 1);
        // A stale selection falls back to the server default.
        let ordered = ordered_tts(&cfg, Some("removed"));
        assert_eq!(ordered.len(), 1);
        assert_eq!(ordered[0].name, "tts-default");
    }
}
