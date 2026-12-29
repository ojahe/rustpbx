//! Server-side AI provider catalog configuration (`[ai]` in `config.toml`).
//!
//! Provider credentials (API keys, extra headers) are configured only on the
//! server and never stored per tenant or returned by any API. Tenants select a
//! named provider from this catalog through `/settings/ai`; a `NULL` selection
//! falls back to the server default (`default_llm` / `default_stt` /
//! `default_tts`).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const AI_DEFAULT_TIMEOUT_MS: u64 = 8_000;
pub const AI_MIN_TIMEOUT_MS: u64 = 100;
pub const AI_MAX_TIMEOUT_MS: u64 = 60_000;

fn default_ai_timeout_ms() -> u64 {
    AI_DEFAULT_TIMEOUT_MS
}

fn default_provider_kind() -> String {
    "openai_compatible".to_string()
}

fn default_tts_method() -> String {
    "POST".to_string()
}

fn default_tts_param_name() -> String {
    "text".to_string()
}

fn default_tts_output_format() -> String {
    "wav".to_string()
}

fn default_allow_tenant_selection() -> bool {
    true
}

fn redact(value: &Option<String>) -> &'static str {
    match value {
        Some(_) => "<redacted>",
        None => "<unset>",
    }
}

fn redact_map(values: &HashMap<String, String>) -> String {
    if values.is_empty() {
        "{}".to_string()
    } else {
        let mut keys: Vec<&str> = values.keys().map(String::as_str).collect();
        keys.sort_unstable();
        format!("{{{} keys redacted}}", keys.join(","))
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct LlmProviderConfig {
    pub name: String,
    #[serde(default = "default_provider_kind")]
    pub kind: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default = "default_ai_timeout_ms")]
    pub timeout_ms: u64,
}

impl std::fmt::Debug for LlmProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlmProviderConfig")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("base_url", &self.base_url)
            .field("api_key", &redact(&self.api_key))
            .field("model", &self.model)
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct SttProviderConfig {
    pub name: String,
    #[serde(default = "default_provider_kind")]
    pub kind: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default = "default_ai_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub headers: HashMap<String, String>,
}

impl std::fmt::Debug for SttProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SttProviderConfig")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("base_url", &self.base_url)
            .field("api_key", &redact(&self.api_key))
            .field("model", &self.model)
            .field("language", &self.language)
            .field("timeout_ms", &self.timeout_ms)
            .field("headers", &redact_map(&self.headers))
            .finish()
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct TtsProviderConfig {
    pub name: String,
    #[serde(default = "default_provider_kind")]
    pub kind: String,
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_tts_method")]
    pub method: String,
    #[serde(default = "default_tts_param_name")]
    pub param_name: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default = "default_tts_output_format")]
    pub output_format: String,
    #[serde(default = "default_ai_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub extra_params: HashMap<String, String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
}

impl std::fmt::Debug for TtsProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TtsProviderConfig")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("url", &self.url)
            .field("method", &self.method)
            .field("param_name", &self.param_name)
            .field("api_key", &redact(&self.api_key))
            .field("model", &self.model)
            .field("voice", &self.voice)
            .field("output_format", &self.output_format)
            .field("timeout_ms", &self.timeout_ms)
            .field("extra_params", &redact_map(&self.extra_params))
            .field("headers", &redact_map(&self.headers))
            .finish()
    }
}

/// `[ai]` section: server-side AI provider catalog plus optional defaults.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AiConfig {
    #[serde(default)]
    pub default_llm: Option<String>,
    #[serde(default)]
    pub default_stt: Option<String>,
    #[serde(default)]
    pub default_tts: Option<String>,
    /// When false, tenants cannot override the server default provider (the
    /// selection API rejects non-empty selections).
    #[serde(default = "default_allow_tenant_selection")]
    pub allow_tenant_selection: bool,
    #[serde(default)]
    pub llm_providers: Vec<LlmProviderConfig>,
    #[serde(default)]
    pub stt_providers: Vec<SttProviderConfig>,
    #[serde(default)]
    pub tts_providers: Vec<TtsProviderConfig>,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            default_llm: None,
            default_stt: None,
            default_tts: None,
            allow_tenant_selection: true,
            llm_providers: Vec::new(),
            stt_providers: Vec::new(),
            tts_providers: Vec::new(),
        }
    }
}
