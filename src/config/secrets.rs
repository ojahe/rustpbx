//! Secret references for configuration values.
//!
//! Production configs should not embed credentials (SIP trunk passwords, AI
//! provider API keys, console session secrets, database URLs, ...) in plain
//! text. Any secret-bearing string field accepts a reference prefix:
//!
//! - `env:VAR_NAME` — read the value from the process environment.
//! - `file:/absolute/path` — read the value from a file (trailing line breaks
//!   stripped). Use this with a mounted KMS/Vault agent (e.g. a secret file
//!   written by the cloud provider's agent or an init container).
//! - `vault:<mount>/<path>#<field>` — read one field from HashiCorp Vault KV
//!   (v2 `data.data` or v1 `data` response shapes). The provider is configured
//!   through `VAULT_ADDR` / `VAULT_TOKEN` (or `RUSTPBX_VAULT_ADDR` /
//!   `RUSTPBX_VAULT_TOKEN`) and optional `VAULT_TIMEOUT_MS` (default 2000).
//! - `kms:<reference>` — ask a generic HTTP decrypt adapter for the plaintext.
//!   The endpoint is set with `RUSTPBX_KMS_ENDPOINT` (optional bearer token
//!   `RUSTPBX_KMS_TOKEN`, optional `RUSTPBX_KMS_TIMEOUT_MS`). Wire contract:
//!   `POST {"op":"decrypt","ref":"<reference>"}` → `200 {"value":"<plain>"}`.
//!   The adapter is a dependency-free seam that can front AWS KMS / GCP KMS /
//!   Azure Key Vault / Vault Transit without linking cloud SDKs.
//! - `literal:...` — force a literal value that happens to start with one of
//!   the prefixes above.
//!
//! Values without a prefix remain plain literals, so existing configs keep
//! working unchanged. Missing environment variables, unreadable files, or
//! unreachable secret providers fail config loading immediately (`fail fast`)
//! instead of booting with empty credentials. Resolved plaintext lives only in
//! memory, is never logged, and is re-fetched on every config load (a reload
//! or restart picks up rotated values).

use crate::config::Config;
use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

const ENV_PREFIX: &str = "env:";
const FILE_PREFIX: &str = "file:";
const LITERAL_PREFIX: &str = "literal:";
const VAULT_PREFIX: &str = "vault:";
const KMS_PREFIX: &str = "kms:";

/// Parsed secret reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretRef {
    Literal(String),
    Env(String),
    File(String),
    Vault {
        mount: String,
        path: String,
        field: String,
    },
    Kms(String),
}

/// Failure while parsing or resolving a secret reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretError {
    InvalidRef { field: String, reason: String },
    MissingEnv { field: String, var: String },
    EmptyValue { field: String, source: String },
    ReadFile { field: String, path: String, error: String },
    ProviderUnavailable { field: String, provider: &'static str, reason: String },
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SecretError::InvalidRef { field, reason } => {
                write!(f, "invalid secret reference for `{field}`: {reason}")
            }
            SecretError::MissingEnv { field, var } => {
                write!(
                    f,
                    "secret reference for `{field}` requires environment variable `{var}`, which is not set"
                )
            }
            SecretError::EmptyValue { field, source } => {
                write!(f, "secret reference for `{field}` resolved to an empty value from {source}")
            }
            SecretError::ReadFile { field, path, error } => {
                write!(
                    f,
                    "secret reference for `{field}` could not read file `{path}`: {error}"
                )
            }
            SecretError::ProviderUnavailable { field, provider, reason } => {
                write!(
                    f,
                    "secret reference for `{field}` could not be resolved through {provider}: {reason}"
                )
            }
        }
    }
}

impl std::error::Error for SecretError {}

fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Parse a raw config value into a [`SecretRef`]. Values without a recognized
/// prefix are plain literals.
pub fn parse_secret_ref(raw: &str) -> Result<SecretRef, String> {
    if let Some(rest) = raw.strip_prefix(ENV_PREFIX) {
        let var = rest.trim();
        if !valid_env_name(var) {
            return Err(format!(
                "`{raw}`: expected `env:VAR_NAME` with an ASCII identifier, got `{rest}`"
            ));
        }
        return Ok(SecretRef::Env(var.to_string()));
    }
    if let Some(rest) = raw.strip_prefix(FILE_PREFIX) {
        let path = rest.trim();
        if path.is_empty() {
            return Err("`file:` requires a path after the prefix".to_string());
        }
        return Ok(SecretRef::File(path.to_string()));
    }
    if let Some(rest) = raw.strip_prefix(LITERAL_PREFIX) {
        return Ok(SecretRef::Literal(rest.to_string()));
    }
    if let Some(rest) = raw.strip_prefix(VAULT_PREFIX) {
        let (location, field) = rest.split_once('#').ok_or_else(|| {
            format!("`{raw}`: expected `vault:<mount>/<path>#<field>`")
        })?;
        let field = field.trim();
        if field.is_empty()
            || !field
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Err(format!(
                "`{raw}`: vault field name after `#` must be non-empty [A-Za-z0-9_.-]"
            ));
        }
        let (mount, path) = location.trim().split_once('/').ok_or_else(|| {
            format!("`{raw}`: expected `vault:<mount>/<path>#<field>`")
        })?;
        if mount.is_empty() || path.is_empty() {
            return Err(format!(
                "`{raw}`: vault mount and path must both be non-empty"
            ));
        }
        return Ok(SecretRef::Vault {
            mount: mount.to_string(),
            path: path.to_string(),
            field: field.to_string(),
        });
    }
    if let Some(rest) = raw.strip_prefix(KMS_PREFIX) {
        let reference = rest.trim();
        if reference.is_empty() {
            return Err("`kms:` requires a reference after the prefix".to_string());
        }
        return Ok(SecretRef::Kms(reference.to_string()));
    }
    Ok(SecretRef::Literal(raw.to_string()))
}

type EnvLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

fn lookup_env(env_lookup: EnvLookup<'_>, names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        env_lookup(name)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    })
}

fn describe_http_error(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "request timed out".to_string()
    } else if error.is_connect() {
        "connection failed".to_string()
    } else if error.is_body() || error.is_decode() {
        "invalid response body".to_string()
    } else {
        "transport error".to_string()
    }
}

fn run_blocking_http<T, F>(work: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    // Run the blocking HTTP client on a dedicated OS thread so resolution is
    // safe even when Config::load_async calls us from inside a Tokio runtime.
    std::thread::spawn(work)
        .join()
        .map_err(|_| "secret provider worker thread panicked".to_string())?
}

/// Pluggable resolver for non-local secret references (`vault:` / `kms:`).
pub trait SecretProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn fetch(&self, field: &str, reference: &SecretRef) -> Result<String, SecretError>;
}

/// HashiCorp Vault KV (v2 or v1) secret provider. Holds the token in memory
/// only; `Debug` is intentionally not derived so the token cannot leak via
/// logs or panic formatting.
#[derive(Clone)]
pub struct VaultKvProvider {
    address: String,
    token: String,
    timeout: Duration,
}

impl VaultKvProvider {
    pub fn new(address: impl Into<String>, token: impl Into<String>, timeout: Duration) -> Self {
        Self {
            address: address.into().trim().trim_end_matches('/').to_string(),
            token: token.into(),
            timeout,
        }
    }

    fn from_env(env_lookup: EnvLookup<'_>) -> Result<Self, String> {
        let address = lookup_env(env_lookup, &["VAULT_ADDR", "RUSTPBX_VAULT_ADDR"])
            .ok_or_else(|| "environment variable `VAULT_ADDR` is not set".to_string())?;
        if !address.starts_with("http://") && !address.starts_with("https://") {
            return Err("VAULT_ADDR must start with http:// or https://".to_string());
        }
        let token = lookup_env(env_lookup, &["VAULT_TOKEN", "RUSTPBX_VAULT_TOKEN"])
            .ok_or_else(|| "environment variable `VAULT_TOKEN` is not set".to_string())?;
        let timeout_ms = lookup_env(env_lookup, &["VAULT_TIMEOUT_MS"])
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(2000)
            .max(1);
        Ok(Self::new(address, token, Duration::from_millis(timeout_ms)))
    }
}

fn extract_vault_field(json: &serde_json::Value, secret_field: &str) -> Result<String, String> {
    let data = json
        .get("data")
        .ok_or_else(|| "response missing `data`".to_string())?;
    // KV v2 wraps the entry under data.data; KV v1 stores it directly.
    let entries = match data.get("data") {
        Some(inner) if inner.is_object() => inner,
        _ => data,
    };
    let value = entries
        .get(secret_field)
        .ok_or_else(|| format!("secret field `{secret_field}` not found"))?;
    match value {
        serde_json::Value::String(text) => Ok(text.clone()),
        _ => Err(format!("secret field `{secret_field}` is not a string")),
    }
}

impl SecretProvider for VaultKvProvider {
    fn name(&self) -> &'static str {
        "vault"
    }

    fn fetch(&self, field: &str, reference: &SecretRef) -> Result<String, SecretError> {
        let SecretRef::Vault {
            mount,
            path,
            field: secret_field,
        } = reference
        else {
            return Err(SecretError::InvalidRef {
                field: field.to_string(),
                reason: "not a vault reference".to_string(),
            });
        };
        let url = format!("{}/v1/{}/data/{}", self.address, mount, path);
        let token = self.token.clone();
        let timeout = self.timeout;
        let secret_field_owned = secret_field.clone();
        let value = run_blocking_http(move || {
            let client = reqwest::blocking::Client::builder()
                .timeout(timeout)
                .build()
                .map_err(|error| describe_http_error(&error))?;
            let response = client
                .get(&url)
                .header("X-Vault-Token", token)
                .send()
                .map_err(|error| describe_http_error(&error))?;
            let status = response.status();
            if !status.is_success() {
                return Err(format!("vault returned HTTP {}", status.as_u16()));
            }
            let body = response
                .text()
                .map_err(|error| describe_http_error(&error))?;
            let json: serde_json::Value =
                serde_json::from_str(&body).map_err(|_| "invalid JSON response".to_string())?;
            extract_vault_field(&json, &secret_field_owned)
        })
        .map_err(|reason| SecretError::ProviderUnavailable {
            field: field.to_string(),
            provider: "vault",
            reason,
        })?;
        if value.trim().is_empty() {
            return Err(SecretError::EmptyValue {
                field: field.to_string(),
                source: format!("vault secret `{mount}/{path}#{secret_field}`"),
            });
        }
        Ok(value)
    }
}

/// Generic HTTP KMS decrypt adapter. Wire contract:
/// `POST {"op":"decrypt","ref":"<reference>"}` -> `200 {"value":"<plaintext>"}`.
/// `Debug` is intentionally not derived so bearer tokens cannot leak.
#[derive(Clone)]
pub struct HttpKmsProvider {
    endpoint: String,
    token: Option<String>,
    timeout: Duration,
}

impl HttpKmsProvider {
    pub fn new(endpoint: impl Into<String>, token: Option<String>, timeout: Duration) -> Self {
        Self {
            endpoint: endpoint.into(),
            token,
            timeout,
        }
    }

    fn from_env(env_lookup: EnvLookup<'_>) -> Result<Self, String> {
        let endpoint = lookup_env(env_lookup, &["RUSTPBX_KMS_ENDPOINT"])
            .ok_or_else(|| "environment variable `RUSTPBX_KMS_ENDPOINT` is not set".to_string())?;
        if !endpoint.starts_with("http://") && !endpoint.starts_with("https://") {
            return Err("RUSTPBX_KMS_ENDPOINT must start with http:// or https://".to_string());
        }
        let token = lookup_env(env_lookup, &["RUSTPBX_KMS_TOKEN"]);
        let timeout_ms = lookup_env(env_lookup, &["RUSTPBX_KMS_TIMEOUT_MS"])
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(2000)
            .max(1);
        Ok(Self::new(endpoint, token, Duration::from_millis(timeout_ms)))
    }
}

impl SecretProvider for HttpKmsProvider {
    fn name(&self) -> &'static str {
        "kms"
    }

    fn fetch(&self, field: &str, reference: &SecretRef) -> Result<String, SecretError> {
        let SecretRef::Kms(kms_reference) = reference else {
            return Err(SecretError::InvalidRef {
                field: field.to_string(),
                reason: "not a kms reference".to_string(),
            });
        };
        let endpoint = self.endpoint.clone();
        let token = self.token.clone();
        let timeout = self.timeout;
        let request_body = serde_json::json!({
            "op": "decrypt",
            "ref": kms_reference,
        })
        .to_string();
        let value = run_blocking_http(move || {
            let client = reqwest::blocking::Client::builder()
                .timeout(timeout)
                .build()
                .map_err(|error| describe_http_error(&error))?;
            let mut request = client
                .post(&endpoint)
                .header("Content-Type", "application/json")
                .body(request_body);
            if let Some(token) = token {
                request = request.bearer_auth(token);
            }
            let response = request
                .send()
                .map_err(|error| describe_http_error(&error))?;
            let status = response.status();
            if !status.is_success() {
                return Err(format!("kms endpoint returned HTTP {}", status.as_u16()));
            }
            let body = response
                .text()
                .map_err(|error| describe_http_error(&error))?;
            let json: serde_json::Value =
                serde_json::from_str(&body).map_err(|_| "invalid JSON response".to_string())?;
            match json.get("value") {
                Some(serde_json::Value::String(text)) => Ok(text.clone()),
                Some(_) => Err("response field `value` is not a string".to_string()),
                None => Err("response missing `value`".to_string()),
            }
        })
        .map_err(|reason| SecretError::ProviderUnavailable {
            field: field.to_string(),
            provider: "kms",
            reason,
        })?;
        if value.trim().is_empty() {
            return Err(SecretError::EmptyValue {
                field: field.to_string(),
                source: "kms reference".to_string(),
            });
        }
        Ok(value)
    }
}

struct RemoteProviders {
    vault: Result<Box<dyn SecretProvider>, String>,
    kms: Result<Box<dyn SecretProvider>, String>,
}

impl RemoteProviders {
    fn from_env(env_lookup: EnvLookup<'_>) -> Self {
        let vault = VaultKvProvider::from_env(env_lookup)
            .map(|provider| Box::new(provider) as Box<dyn SecretProvider>);
        let kms = HttpKmsProvider::from_env(env_lookup)
            .map(|provider| Box::new(provider) as Box<dyn SecretProvider>);
        Self { vault, kms }
    }

    fn resolve(&self, field: &str, reference: &SecretRef) -> Result<String, SecretError> {
        match reference {
            SecretRef::Vault { .. } => match &self.vault {
                Ok(provider) => provider.fetch(field, reference),
                Err(reason) => Err(SecretError::ProviderUnavailable {
                    field: field.to_string(),
                    provider: "vault",
                    reason: reason.clone(),
                }),
            },
            SecretRef::Kms(_) => match &self.kms {
                Ok(provider) => provider.fetch(field, reference),
                Err(reason) => Err(SecretError::ProviderUnavailable {
                    field: field.to_string(),
                    provider: "kms",
                    reason: reason.clone(),
                }),
            },
            _ => Err(SecretError::InvalidRef {
                field: field.to_string(),
                reason: "not a remote secret reference".to_string(),
            }),
        }
    }
}

struct SecretResolver<'a> {
    env_lookup: EnvLookup<'a>,
    providers: RemoteProviders,
    cache: HashMap<String, String>,
}

impl<'a> SecretResolver<'a> {
    fn new(env_lookup: EnvLookup<'a>) -> Self {
        Self {
            env_lookup,
            providers: RemoteProviders::from_env(env_lookup),
            cache: HashMap::new(),
        }
    }

    fn resolve_raw(&mut self, field: &str, raw: &str) -> Result<String, SecretError> {
        let parsed = parse_secret_ref(raw).map_err(|reason| SecretError::InvalidRef {
            field: field.to_string(),
            reason,
        })?;
        match parsed {
            SecretRef::Literal(value) => Ok(value),
            SecretRef::Env(var) => {
                let value = (self.env_lookup)(&var).ok_or_else(|| SecretError::MissingEnv {
                    field: field.to_string(),
                    var: var.clone(),
                })?;
                if value.trim().is_empty() {
                    return Err(SecretError::EmptyValue {
                        field: field.to_string(),
                        source: format!("environment variable `{var}`"),
                    });
                }
                Ok(value)
            }
            SecretRef::File(path) => {
                let contents =
                    std::fs::read_to_string(&path).map_err(|error| SecretError::ReadFile {
                        field: field.to_string(),
                        path: path.clone(),
                        error: error.to_string(),
                    })?;
                let value = contents.trim_end_matches(['\r', '\n']).to_string();
                if value.trim().is_empty() {
                    return Err(SecretError::EmptyValue {
                        field: field.to_string(),
                        source: format!("file `{path}`"),
                    });
                }
                Ok(value)
            }
            SecretRef::Vault { .. } | SecretRef::Kms(_) => {
                if let Some(cached) = self.cache.get(raw) {
                    return Ok(cached.clone());
                }
                let resolved = self.providers.resolve(field, &parsed)?;
                self.cache.insert(raw.to_string(), resolved.clone());
                Ok(resolved)
            }
        }
    }

    fn resolve_in_place(&mut self, field: &str, value: &mut String) -> Result<(), SecretError> {
        let resolved = self.resolve_raw(field, value)?;
        *value = resolved;
        Ok(())
    }

    fn resolve_opt_in_place(
        &mut self,
        field: &str,
        value: &mut Option<String>,
    ) -> Result<(), SecretError> {
        if let Some(inner) = value.as_mut() {
            if !inner.is_empty() {
                self.resolve_in_place(field, inner)?;
            }
        }
        Ok(())
    }
}

/// Resolve one raw value (`env:` / `file:` / `vault:` / `kms:` / literal) for
/// the given config field name.
pub fn resolve_secret(field: &str, raw: &str) -> Result<String, SecretError> {
    let lookup = |var: &str| std::env::var(var).ok();
    let mut resolver = SecretResolver::new(&lookup);
    resolver.resolve_raw(field, raw)
}

#[cfg(test)]
fn resolve_secret_with(
    field: &str,
    raw: &str,
    env_lookup: EnvLookup<'_>,
) -> Result<String, SecretError> {
    let mut resolver = SecretResolver::new(env_lookup);
    resolver.resolve_raw(field, raw)
}

/// Resolve every secret-bearing field of `config` in place.
///
/// Called by both config loaders (`Config::load` / `Config::load_async`)
/// before validation. Any unresolvable reference aborts loading.
pub fn resolve_config_secrets(config: &mut Config) -> Result<(), SecretError> {
    let lookup = |var: &str| std::env::var(var).ok();
    resolve_config_secrets_with(config, &lookup)
}

fn resolve_config_secrets_with(
    config: &mut Config,
    env_lookup: EnvLookup<'_>,
) -> Result<(), SecretError> {
    let mut resolver = SecretResolver::new(env_lookup);
    resolver.resolve_in_place("database_url", &mut config.database_url)?;

    #[cfg(feature = "console")]
    if let Some(console) = config.console.as_mut() {
        resolver.resolve_in_place("console.session_secret", &mut console.session_secret)?;
        resolver.resolve_opt_in_place(
            "console.bootstrap_admin_password",
            &mut console.bootstrap_admin_password)?;
        for (idx, token) in console.api_tokens.iter_mut().enumerate() {
            resolver.resolve_in_place(&format!("console.api_tokens[{idx}].token"), &mut token.token)?;
        }
        for (idx, token) in console.control_bootstrap_tokens.iter_mut().enumerate() {
            resolver.resolve_in_place(
                &format!("console.control_bootstrap_tokens[{idx}].token"),
                &mut token.token)?;
        }
        for (idx, provider) in console.oidc_providers.iter_mut().enumerate() {
            resolver.resolve_in_place(
                &format!("console.oidc_providers[{idx}].client_secret"),
                &mut provider.client_secret)?;
        }
    }

    if let Some(ai) = config.ai.as_mut() {
        for (idx, provider) in ai.llm_providers.iter_mut().enumerate() {
            resolver.resolve_opt_in_place(
                &format!("ai.llm_providers[{idx}].api_key"),
                &mut provider.api_key)?;
        }
        for (idx, provider) in ai.stt_providers.iter_mut().enumerate() {
            resolver.resolve_opt_in_place(
                &format!("ai.stt_providers[{idx}].api_key"),
                &mut provider.api_key)?;
        }
        for (idx, provider) in ai.tts_providers.iter_mut().enumerate() {
            resolver.resolve_opt_in_place(
                &format!("ai.tts_providers[{idx}].api_key"),
                &mut provider.api_key)?;
        }
        // Some TTS providers put the key in `extra_params` / headers. Resolve
        // only the well-known secret parameter names, leaving everything else
        // untouched.
        for (idx, provider) in ai.tts_providers.iter_mut().enumerate() {
            if let Some(key) = provider.extra_params.get_mut("api_key") {
                resolver.resolve_in_place(
                    &format!("ai.tts_providers[{idx}].extra_params.api_key"),
                    key)?;
            }
        }
    }

    if let Some(entries) = config.ice_servers.as_mut() {
        for (idx, entry) in entries.iter_mut().enumerate() {
            resolver.resolve_opt_in_place(
                &format!("ice_servers[{idx}].secrete"),
                &mut entry.secrete)?;
            resolver.resolve_opt_in_place(
                &format!("ice_servers[{idx}].credential"),
                &mut entry.server.credential)?;
        }
    }

    if let Some(presets) = config.realtime.as_mut() {
        for (idx, preset) in presets.iter_mut().enumerate() {
            resolver.resolve_opt_in_place(&format!("realtime[{idx}].api_key"), &mut preset.api_key)?;
        }
    }

    for (name, trunk) in config.proxy.trunks.iter_mut() {
        resolver.resolve_opt_in_place(
            &format!("proxy.trunks.{name}.password"),
            &mut trunk.password)?;
    }

    if let Some(rwi) = config.rwi.as_mut() {
        for (idx, token) in rwi.tokens.iter_mut().enumerate() {
            resolver.resolve_in_place(&format!("rwi.tokens[{idx}].token"), &mut token.token)?;
        }
    }

    if let Some(mail) = config.mail.as_mut() {
        resolver.resolve_opt_in_place("mail.password", &mut mail.password)?;
    }

    Ok(())
}

/// Markers commonly left behind by example configs or copy/paste templates.
const PLACEHOLDER_MARKERS: &[&str] = &[
    "please_change_me",
    "please-change-me",
    "pleasechange",
    "replace-with",
    "replace_with",
    "replaceme",
    "change-me",
    "change_me",
    "changeme",
    "your-secret",
    "your_secret",
    "example-secret",
    "insert-secret",
    "placeholder",
    "todo",
];

/// Heuristic used by startup advisory checks: returns true when `value` looks
/// like an unfilled placeholder rather than a real secret.
pub fn looks_like_placeholder_secret(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    PLACEHOLDER_MARKERS.iter().any(|marker| lower.contains(marker))
}

/// Returns true when the secret is empty, a placeholder, or shorter than
/// `min_len` characters.
pub fn secret_is_weak(value: &str, min_len: usize) -> bool {
    looks_like_placeholder_secret(value) || value.trim().chars().count() < min_len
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

    fn minimal_config(extra: &str) -> String {
        format!(
            r#"
http_addr = "127.0.0.1:8088"
{extra}

[proxy]
addr = "127.0.0.1"
udp_port = 15060
"#
        )
    }

    fn test_env(name: &str) -> Option<String> {
        match name {
            "TEST_DB_URL" => Some("postgres://user:from-env@db/pluse".to_string()),
            "TEST_SESSION_SECRET" => Some("session-secret-from-env-0123456789abcdef".to_string()),
            "TEST_TRUNK_PASSWORD" => Some("trunk-password-from-env".to_string()),
            "TEST_EMPTY" => Some("   ".to_string()),
            _ => None,
        }
    }

    #[test]
    fn parses_secret_reference_prefixes() {
        assert_eq!(
            parse_secret_ref("env:PULSE_DB_PASSWORD").must(),
            SecretRef::Env("PULSE_DB_PASSWORD".to_string())
        );
        assert_eq!(
            parse_secret_ref("file:/run/secrets/sip-trunk").must(),
            SecretRef::File("/run/secrets/sip-trunk".to_string())
        );
        assert_eq!(
            parse_secret_ref("literal:env:not-a-ref").must(),
            SecretRef::Literal("env:not-a-ref".to_string())
        );
        assert_eq!(
            parse_secret_ref("plain-value").must(),
            SecretRef::Literal("plain-value".to_string())
        );
        assert!(parse_secret_ref("env:").is_err());
        assert!(parse_secret_ref("env:1BAD").is_err());
        assert!(parse_secret_ref("env:BAD-NAME").is_err());
        assert!(parse_secret_ref("file:").is_err());
    }

    #[test]
    fn resolves_env_file_and_literal_values() {
        assert_eq!(
            resolve_secret_with("test.field", "env:TEST_SESSION_SECRET", &test_env).must(),
            "session-secret-from-env-0123456789abcdef"
        );

        let path = std::env::temp_dir().join("rustpbx-secret-resolve-test.txt");
        std::fs::write(&path, "from-file\r\n").must();
        let reference = format!("file:{}", path.display());
        assert_eq!(
            resolve_secret_with("test.field", &reference, &test_env).must(),
            "from-file"
        );
        std::fs::remove_file(&path).ok();

        assert_eq!(
            resolve_secret_with("test.field", "literal", &test_env).must(),
            "literal"
        );
        assert_eq!(
            resolve_secret_with("test.field", "literal:env:X", &test_env).must(),
            "env:X"
        );

        let err =
            resolve_secret_with("test.field", "env:DOES_NOT_EXIST", &test_env).unwrap_err();
        assert!(matches!(err, SecretError::MissingEnv { .. }), "{err}");
        let err = resolve_secret_with("test.field", "env:TEST_EMPTY", &test_env).unwrap_err();
        assert!(matches!(err, SecretError::EmptyValue { .. }), "{err}");
        let err = resolve_secret_with("test.field", "file:/definitely/missing/secret", &test_env)
            .unwrap_err();
        assert!(matches!(err, SecretError::ReadFile { .. }), "{err}");
    }

    #[test]
    fn resolves_secret_fields_during_config_load() {
        let file_key = std::env::temp_dir().join("rustpbx-secret-config-ai-key.txt");
        std::fs::write(&file_key, "sk-file-provider-key").must();
        // TOML basic strings treat backslash as an escape; use forward slashes.
        let file_key_ref = file_key.display().to_string().replace('\\', "/");

        let raw = minimal_config(&format!(
            r#"
database_url = "env:TEST_DB_URL"

[console]
session_secret = "env:TEST_SESSION_SECRET"
api_tokens = [{{ token = "literal-console-token", scopes = ["read"] }}]

[[ai.llm_providers]]
name = "cloud"
api_key = "file:{}"

[[realtime]]
name = "bot"
url = "wss://example.com/bot"
api_key = "literal:rt-key"

[proxy.trunks.carrier]
dest = "sip:carrier.example.com"
register_enabled = true
password = "env:TEST_TRUNK_PASSWORD"
"#,
            file_key_ref
        ));
        let mut config: Config = toml::from_str(&raw).must();
        resolve_config_secrets_with(&mut config, &test_env).must();

        assert_eq!(config.database_url, "postgres://user:from-env@db/pluse");
        #[cfg(feature = "console")]
        {
            let console = config.console.as_ref().must();
            assert_eq!(
                console.session_secret,
                "session-secret-from-env-0123456789abcdef"
            );
            assert_eq!(console.api_tokens[0].token, "literal-console-token");
        }
        assert_eq!(
            config.ai.as_ref().must().llm_providers[0]
                .api_key
                .as_deref(),
            Some("sk-file-provider-key")
        );
        assert_eq!(
            config.realtime.as_ref().must()[0].api_key.as_deref(),
            Some("rt-key")
        );
        assert_eq!(
            config.proxy.trunks["carrier"].password.as_deref(),
            Some("trunk-password-from-env")
        );

        // Missing env reference must fail loading instead of booting with an
        // empty secret.
        let bad = minimal_config("database_url = \"env:TEST_MISSING_DB_URL\"");
        let mut bad_config: Config = toml::from_str(&bad).must();
        let err = resolve_config_secrets_with(&mut bad_config, &test_env).unwrap_err();
        assert!(matches!(err, SecretError::MissingEnv { .. }), "{err}");

        std::fs::remove_file(&file_key).ok();
    }

    #[test]
    fn detects_placeholder_and_weak_secrets() {
        assert!(looks_like_placeholder_secret(""));
        assert!(looks_like_placeholder_secret("please_change_me_to_a_random_secret"));
        assert!(looks_like_placeholder_secret("replace-with-a-long-random-secret"));
        assert!(!looks_like_placeholder_secret("f3b1c0d2e4a59687b1c2d3e4f5a6b7c8"));
        assert!(secret_is_weak("123456", 24));
        assert!(secret_is_weak("short-secret", 24));
        assert!(!secret_is_weak("a-strong-random-session-secret-value-1234", 24));
    }

    // ── Vault / KMS providers (mock HTTP servers, no cloud SDK) ──────────

    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    #[derive(Debug, Clone)]
    struct MockRequest {
        method: String,
        path: String,
        headers: HashMap<String, String>,
        body: String,
    }

    struct MockResponse {
        status: u16,
        body: String,
        delay: Duration,
    }

    struct MockServer {
        addr: String,
        requests: Arc<Mutex<Vec<MockRequest>>>,
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    fn read_mock_request(stream: &mut TcpStream) -> Option<MockRequest> {
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let header_end = loop {
            let read = stream.read(&mut buf).ok()?;
            if read == 0 {
                return None;
            }
            raw.extend_from_slice(&buf[..read]);
            if let Some(position) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
            if raw.len() > 1_048_576 {
                return None;
            }
        };
        let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
        let mut lines = head.split("\r\n");
        let first = lines.next()?;
        let mut first_parts = first.split_whitespace();
        let method = first_parts.next()?.to_string();
        let path = first_parts.next()?.to_string();
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
            }
        }
        let content_length = headers
            .get("content-length")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        while raw.len() < header_end + content_length {
            let read = stream.read(&mut buf).ok()?;
            if read == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..read]);
        }
        let body = raw
            .get(header_end..header_end + content_length)
            .map(|bytes| String::from_utf8_lossy(bytes).to_string())
            .unwrap_or_default();
        Some(MockRequest {
            method,
            path,
            headers,
            body,
        })
    }

    impl MockServer {
        fn start<F>(responder: F) -> Self
        where
            F: Fn(&MockRequest) -> MockResponse + Send + Sync + 'static,
        {
            let listener = match TcpListener::bind("127.0.0.1:0") {
                Ok(listener) => listener,
                Err(error) => panic!("mock server bind failed: {error}"),
            };
            let addr = match listener.local_addr() {
                Ok(addr) => addr.to_string(),
                Err(error) => panic!("mock server local_addr failed: {error}"),
            };
            if let Err(error) = listener.set_nonblocking(true) {
                panic!("mock server set_nonblocking failed: {error}");
            }
            let requests = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let requests_worker = requests.clone();
            let stop_worker = stop.clone();
            let responder = Arc::new(responder);
            let handle = std::thread::spawn(move || {
                while !stop_worker.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _peer)) => {
                            let _ = stream.set_nonblocking(false);
                            let Some(request) = read_mock_request(&mut stream) else {
                                continue;
                            };
                            let response = responder(&request);
                            if let Ok(mut list) = requests_worker.lock() {
                                list.push(request);
                            }
                            if !response.delay.is_zero() {
                                std::thread::sleep(response.delay);
                            }
                            let reply = format!(
                                "HTTP/1.1 {} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                response.status,
                                response.body.len(),
                                response.body
                            );
                            let _ = stream.write_all(reply.as_bytes());
                            let _ = stream.flush();
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                addr,
                requests,
                stop,
                handle: Some(handle),
            }
        }

        fn request_count(&self) -> usize {
            self.requests.lock().map(|list| list.len()).unwrap_or(0)
        }

        fn requests_snapshot(&self) -> Vec<MockRequest> {
            self.requests
                .lock()
                .map(|list| list.clone())
                .unwrap_or_default()
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn env_with(extra: Vec<(&'static str, String)>) -> impl Fn(&str) -> Option<String> {
        let overrides: HashMap<String, String> = extra
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect();
        move |name: &str| match overrides.get(name) {
            Some(value) => Some(value.clone()),
            None => test_env(name),
        }
    }

    #[test]
    fn parses_vault_and_kms_references() {
        assert_eq!(
            parse_secret_ref("vault:secret/rustpbx#session_secret"),
            Ok(SecretRef::Vault {
                mount: "secret".to_string(),
                path: "rustpbx".to_string(),
                field: "session_secret".to_string(),
            })
        );
        assert_eq!(
            parse_secret_ref("vault:kv/team/app/creds#password"),
            Ok(SecretRef::Vault {
                mount: "kv".to_string(),
                path: "team/app/creds".to_string(),
                field: "password".to_string(),
            })
        );
        assert_eq!(
            parse_secret_ref("kms:opaque-ciphertext-ref"),
            Ok(SecretRef::Kms("opaque-ciphertext-ref".to_string()))
        );
        for invalid in [
            "vault:",
            "vault:secret",
            "vault:secret/rustpbx",
            "vault:/path#field",
            "vault:mount/#field",
            "vault:mount/path#",
            "vault:mount/path#bad field",
            "kms:",
        ] {
            assert!(
                parse_secret_ref(invalid).is_err(),
                "{invalid} should be rejected"
            );
        }
    }

    #[test]
    fn vault_provider_resolves_fields_caches_and_refreshes_on_reload() {
        let version = Arc::new(AtomicUsize::new(0));
        let version_server = version.clone();
        let server = MockServer::start(move |request| {
            if request.method == "GET" && request.path == "/v1/secret/data/rustpbx" {
                let current = version_server.fetch_add(1, Ordering::SeqCst) + 1;
                let password = if current == 1 {
                    "vault-trunk-password-v1"
                } else {
                    "vault-trunk-password-v2"
                };
                MockResponse {
                    status: 200,
                    body: format!(
                        r#"{{"data":{{"data":{{"trunk_password":"{password}","session_secret":"vault-session-secret-0123456789abcdef"}},"metadata":{{"version":{current}}}}}}}"#
                    ),
                    delay: Duration::ZERO,
                }
            } else {
                MockResponse {
                    status: 404,
                    body: "{}".to_string(),
                    delay: Duration::ZERO,
                }
            }
        });
        let env = env_with(vec![
            ("VAULT_ADDR", format!("http://{}", server.addr)),
            ("VAULT_TOKEN", "hvs.test-token".to_string()),
        ]);
        let raw = r#"
http_addr = "127.0.0.1:8088"
database_url = "postgresql://user@db/pluse"

[proxy]
addr = "127.0.0.1"
udp_port = 15060

[proxy.trunks.carrier_a]
dest = "sip:a.example.com"
register_enabled = true
password = "vault:secret/rustpbx#trunk_password"

[proxy.trunks.carrier_b]
dest = "sip:b.example.com"
register_enabled = true
password = "vault:secret/rustpbx#trunk_password"
"#;
        let mut config: Config = match toml::from_str(raw) {
            Ok(config) => config,
            Err(error) => panic!("parse config failed: {error}"),
        };
        if let Err(error) = resolve_config_secrets_with(&mut config, &env) {
            panic!("resolve failed: {error}");
        }
        let first = config
            .proxy
            .trunks
            .get("carrier_a")
            .and_then(|trunk| trunk.password.clone());
        let second = config
            .proxy
            .trunks
            .get("carrier_b")
            .and_then(|trunk| trunk.password.clone());
        assert_eq!(first.as_deref(), Some("vault-trunk-password-v1"));
        assert_eq!(second.as_deref(), Some("vault-trunk-password-v1"));
        // Same raw reference is fetched once per config load (cache dedupe).
        assert_eq!(server.request_count(), 1, "duplicate refs must share one fetch");
        let requests = server.requests_snapshot();
        if let Some(request) = requests.first() {
            assert_eq!(
                request.headers.get("x-vault-token").map(String::as_str),
                Some("hvs.test-token")
            );
        }
        // A fresh config load drops the cache and picks up rotated values.
        let mut reloaded: Config = match toml::from_str(raw) {
            Ok(config) => config,
            Err(error) => panic!("parse config failed: {error}"),
        };
        if let Err(error) = resolve_config_secrets_with(&mut reloaded, &env) {
            panic!("resolve failed: {error}");
        }
        assert_eq!(
            reloaded
                .proxy
                .trunks
                .get("carrier_a")
                .and_then(|trunk| trunk.password.as_deref()),
            Some("vault-trunk-password-v2")
        );
        assert_eq!(server.request_count(), 2, "reload must re-fetch from Vault");
    }

    #[test]
    fn vault_provider_accepts_kv1_and_errors_do_not_leak_secrets() {
        let server = MockServer::start(|request| match request.path.as_str() {
            "/v1/kv1/data/app" => MockResponse {
                status: 200,
                body: r#"{"data":{"trunk_password":"kv1-trunk-password-value"}}"#.to_string(),
                delay: Duration::ZERO,
            },
            "/v1/secret/data/missing" => MockResponse {
                status: 200,
                body: r#"{"data":{"data":{"other":"other-secret-value"}}}"#.to_string(),
                delay: Duration::ZERO,
            },
            "/v1/secret/data/forbidden" => MockResponse {
                status: 403,
                body: r#"{"errors":["permission denied"]}"#.to_string(),
                delay: Duration::ZERO,
            },
            _ => MockResponse {
                status: 404,
                body: "{}".to_string(),
                delay: Duration::ZERO,
            },
        });
        let env = env_with(vec![
            ("VAULT_ADDR", format!("http://{}", server.addr)),
            ("VAULT_TOKEN", "hvs.super-secret-token".to_string()),
        ]);
        assert_eq!(
            resolve_secret_with("proxy.trunks.a.password", "vault:kv1/app#trunk_password", &env),
            Ok("kv1-trunk-password-value".to_string())
        );
        let missing = match resolve_secret_with(
            "proxy.trunks.a.password",
            "vault:secret/missing#trunk_password",
            &env,
        ) {
            Err(error) => error,
            Ok(value) => panic!("unexpected success: {value}"),
        };
        assert!(
            matches!(
                missing,
                SecretError::ProviderUnavailable {
                    provider: "vault",
                    ..
                }
            ),
            "{missing}"
        );
        let missing_text = missing.to_string();
        assert!(!missing_text.contains("other-secret-value"), "{missing_text}");
        let forbidden = match resolve_secret_with(
            "proxy.trunks.a.password",
            "vault:secret/forbidden#trunk_password",
            &env,
        ) {
            Err(error) => error,
            Ok(value) => panic!("unexpected success: {value}"),
        };
        let forbidden_text = forbidden.to_string();
        assert!(forbidden_text.contains("HTTP 403"), "{forbidden_text}");
        assert!(
            !forbidden_text.contains("hvs.super-secret-token"),
            "token leaked: {forbidden_text}"
        );
        let no_env = env_with(vec![]);
        let unavailable = match resolve_secret_with(
            "proxy.trunks.a.password",
            "vault:secret/rustpbx#trunk_password",
            &no_env,
        ) {
            Err(error) => error,
            Ok(value) => panic!("unexpected success: {value}"),
        };
        assert!(
            unavailable.to_string().contains("VAULT_ADDR"),
            "{unavailable}"
        );
    }

    #[test]
    fn kms_http_provider_decrypts_and_fails_fast() {
        let server = MockServer::start(|request| {
            if request.method != "POST" {
                return MockResponse {
                    status: 405,
                    body: "{}".to_string(),
                    delay: Duration::ZERO,
                };
            }
            match request.path.as_str() {
                "/decrypt" => MockResponse {
                    status: 200,
                    body: r#"{"value":"kms-resolved-trunk-secret"}"#.to_string(),
                    delay: Duration::ZERO,
                },
                "/empty" => MockResponse {
                    status: 200,
                    body: r#"{"value":"   "}"#.to_string(),
                    delay: Duration::ZERO,
                },
                "/fail" => MockResponse {
                    status: 500,
                    body: r#"{"error":"boom"}"#.to_string(),
                    delay: Duration::ZERO,
                },
                "/slow" => MockResponse {
                    status: 200,
                    body: r#"{"value":"late-secret"}"#.to_string(),
                    delay: Duration::from_millis(400),
                },
                _ => MockResponse {
                    status: 404,
                    body: "{}".to_string(),
                    delay: Duration::ZERO,
                },
            }
        });
        let base = format!("http://{}", server.addr);
        let env = env_with(vec![
            ("RUSTPBX_KMS_ENDPOINT", format!("{base}/decrypt")),
            ("RUSTPBX_KMS_TOKEN", "kms-bearer-token".to_string()),
        ]);
        assert_eq!(
            resolve_secret_with("proxy.trunks.a.password", "kms:opaque-ciphertext", &env),
            Ok("kms-resolved-trunk-secret".to_string())
        );
        let requests = server.requests_snapshot();
        let first = match requests.first() {
            Some(request) => request,
            None => panic!("no request recorded"),
        };
        assert_eq!(first.path, "/decrypt");
        assert_eq!(
            first.headers.get("authorization").map(String::as_str),
            Some("Bearer kms-bearer-token")
        );
        let body: serde_json::Value = match serde_json::from_str(&first.body) {
            Ok(value) => value,
            Err(error) => panic!("invalid request JSON: {error}"),
        };
        assert_eq!(body.get("op").and_then(|value| value.as_str()), Some("decrypt"));
        assert_eq!(
            body.get("ref").and_then(|value| value.as_str()),
            Some("opaque-ciphertext")
        );

        let empty_env = env_with(vec![("RUSTPBX_KMS_ENDPOINT", format!("{base}/empty"))]);
        let empty = match resolve_secret_with("f", "kms:x", &empty_env) {
            Err(error) => error,
            Ok(value) => panic!("unexpected success: {value}"),
        };
        assert!(matches!(empty, SecretError::EmptyValue { .. }), "{empty}");

        let fail_env = env_with(vec![("RUSTPBX_KMS_ENDPOINT", format!("{base}/fail"))]);
        let failed = match resolve_secret_with("f", "kms:x", &fail_env) {
            Err(error) => error,
            Ok(value) => panic!("unexpected success: {value}"),
        };
        let failed_text = failed.to_string();
        assert!(failed_text.contains("HTTP 500"), "{failed_text}");
        assert!(
            !failed_text.contains("kms-resolved-trunk-secret"),
            "{failed_text}"
        );

        let slow_env = env_with(vec![
            ("RUSTPBX_KMS_ENDPOINT", format!("{base}/slow")),
            ("RUSTPBX_KMS_TIMEOUT_MS", "50".to_string()),
        ]);
        let started = Instant::now();
        let timed_out = match resolve_secret_with("f", "kms:x", &slow_env) {
            Err(error) => error,
            Ok(value) => panic!("unexpected success: {value}"),
        };
        assert!(timed_out.to_string().contains("timed out"), "{timed_out}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "timeout resolution took too long: {:?}",
            started.elapsed()
        );

        let no_env = env_with(vec![]);
        let missing = match resolve_secret_with("f", "kms:x", &no_env) {
            Err(error) => error,
            Ok(value) => panic!("unexpected success: {value}"),
        };
        assert!(
            missing.to_string().contains("RUSTPBX_KMS_ENDPOINT"),
            "{missing}"
        );
    }

    #[tokio::test]
    async fn remote_secret_resolution_is_safe_inside_tokio_runtime() {
        let server = MockServer::start(|_request| MockResponse {
            status: 200,
            body: r#"{"data":{"data":{"trunk_password":"from-vault-in-runtime"}}}"#.to_string(),
            delay: Duration::ZERO,
        });
        let env = env_with(vec![
            ("VAULT_ADDR", format!("http://{}", server.addr)),
            ("VAULT_TOKEN", "hvs.runtime-token".to_string()),
        ]);
        let raw = r#"
http_addr = "127.0.0.1:8088"
database_url = "sqlite://pbx.db"

[proxy]
addr = "127.0.0.1"
udp_port = 15060

[proxy.trunks.carrier]
dest = "sip:carrier.example.com"
register_enabled = true
password = "vault:secret/rustpbx#trunk_password"
"#;
        let mut config: Config = match toml::from_str(raw) {
            Ok(config) => config,
            Err(error) => panic!("parse config failed: {error}"),
        };
        if let Err(error) = resolve_config_secrets_with(&mut config, &env) {
            panic!("resolve inside tokio failed: {error}");
        }
        assert_eq!(
            config
                .proxy
                .trunks
                .get("carrier")
                .and_then(|trunk| trunk.password.as_deref()),
            Some("from-vault-in-runtime")
        );
    }

    #[test]
    #[ignore = "requires VAULT_ADDR and VAULT_TOKEN pointing at a Vault dev server seeded by scripts/run_vault_dev_integration.sh"]
    fn real_vault_dev_resolves_secret_through_config() -> Result<(), String> {
        let address =
            std::env::var("VAULT_ADDR").map_err(|_| "VAULT_ADDR must be set".to_string())?;
        let token = std::env::var("VAULT_TOKEN")
            .map_err(|_| "VAULT_TOKEN must be set".to_string())?;
        assert!(!token.is_empty(), "VAULT_TOKEN must not be empty");

        let resolved = resolve_secret(
            "proxy.trunks.carrier_a.password",
            "vault:secret/rustpbx#trunk_password",
        )
        .map_err(|error| format!("resolve trunk password failed: {error}"))?;
        assert_eq!(resolved, "rustpbx-vault-trunk-pw");

        let missing = match resolve_secret(
            "proxy.trunks.carrier_a.password",
            "vault:secret/rustpbx#missing_field",
        ) {
            Err(error) => error.to_string(),
            Ok(value) => return Err(format!("missing field resolved unexpectedly: {value}")),
        };
        assert!(
            missing.contains("secret field `missing_field` not found"),
            "{missing}"
        );

        let wrong_env = env_with(vec![
            ("VAULT_ADDR", address.clone()),
            ("VAULT_TOKEN", "rustpbx-wrong-token".to_string()),
        ]);
        let denied = match resolve_secret_with(
            "proxy.trunks.carrier_a.password",
            "vault:secret/rustpbx#trunk_password",
            &wrong_env,
        ) {
            Err(error) => error.to_string(),
            Ok(value) => return Err(format!("wrong token resolved unexpectedly: {value}")),
        };
        assert!(denied.contains("HTTP 403"), "{denied}");
        assert!(
            !denied.contains("rustpbx-wrong-token"),
            "token leaked: {denied}"
        );

        let raw = r#"
http_addr = "127.0.0.1:8088"
database_url = "sqlite://pbx.db"

[proxy]
addr = "127.0.0.1"
udp_port = 15060

[proxy.trunks.carrier_a]
dest = "sip:a.example.com"
register_enabled = true
password = "vault:secret/rustpbx#trunk_password"
"#;
        let mut config: Config =
            toml::from_str(raw).map_err(|error| format!("parse config failed: {error}"))?;
        resolve_config_secrets(&mut config)
            .map_err(|error| format!("resolve config secrets failed: {error}"))?;
        let password = config
            .proxy
            .trunks
            .get("carrier_a")
            .and_then(|trunk| trunk.password.as_deref());
        assert_eq!(password, Some("rustpbx-vault-trunk-pw"));
        Ok(())
    }
}
