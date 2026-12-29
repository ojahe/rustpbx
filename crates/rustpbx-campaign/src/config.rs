use serde::{Deserialize, Serialize};

/// Bootstrap token seeded into the control-plane token table on first startup.
/// It is hashed before storage and never used directly from configuration
/// afterwards: every request authenticates against the database token row.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BootstrapTokenConfig {
    pub token: String,
    pub tenant_id: i64,
    pub name: String,
    pub scopes: Vec<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
}

/// Configuration for the campaign sidecar.
///
/// Tenant identity is resolved from hashed API tokens stored in the database.
/// Request bodies must never carry `tenant_id`. Bootstrap tokens are only used
/// to seed the first rows; after that the database is the source of truth and
/// tokens can be listed, revoked and issued through the admin API.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CampaignConfig {
    pub enabled: bool,
    pub database_url: String,
    /// Header token for the internal health/failure endpoints.
    pub internal_token: String,
    pub outbound_url: String,
    pub rwi_ws_url: String,
    pub rwi_token: String,
    pub rwi_event_ingest: bool,
    pub default_caller_id: Option<String>,
    /// Allow-list of outbound caller IDs (numbers) a campaign may use. When
    /// non-empty, `create_campaign` rejects any `caller_id` not listed here.
    /// Empty disables the check.
    pub allowed_caller_ids: Vec<String>,
    pub max_concurrent_calls: usize,
    /// Allow-list of RustPBX `[[realtime]]` preset names a campaign may use.
    /// When non-empty, `start` rejects any flow whose preset is not listed.
    /// Empty disables the check (kept for callers that manage presets elsewhere).
    pub allowed_presets: Vec<String>,
    /// Dialing modes a campaign may select. `preview`/`power`/`agentless` are
    /// disabled unless explicitly listed here; selecting a disabled mode is
    /// rejected with 400 at campaign creation.
    pub enabled_dial_modes: Vec<String>,
    /// Optional OpenAI-compatible chat-completions endpoint used to generate
    /// richer post-call summaries. Server-side configuration only; tenant
    /// variables can never reach these fields. When unset, the deterministic
    /// heuristic analyzer is used.
    pub summary_llm_url: Option<String>,
    pub summary_llm_model: Option<String>,
    pub summary_llm_api_key: Option<String>,
    /// Redact phone numbers, email addresses and long numeric identifiers from
    /// transcripts before persistence, LLM submission and summarization.
    pub redact_pii: bool,
    /// Bootstrap tokens seeded into the database when their hash is not present.
    pub bootstrap_tokens: Vec<BootstrapTokenConfig>,
    /// Optional tenant billing webhook receiver. When set (and a secret is
    /// configured), each frozen CDR is queued in a transactional outbox and
    /// delivered as a signed envelope with retry/dead-letter.
    pub billing_webhook_url: Option<String>,
    pub billing_webhook_secret: Option<String>,
    pub billing_webhook_max_attempts: u32,
    /// Estimated call duration (seconds) reserved against the tenant quota at
    /// dial launch. The reservation is released after the call settles. Set to
    /// 0 to disable quota reservation.
    pub billing_reservation_secs: u32,
    /// Tenant that owns main PBX (non-campaign) CDRs when no server-derived
    /// `tenant_id` is present in the CDR metadata. Defaults to the platform
    /// tenant (1). Must be positive.
    pub pbx_billing_tenant_id: i64,
}

impl Default for CampaignConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            database_url: "sqlite://data/campaign.sqlite3".to_string(),
            internal_token: "campaign-internal-token".to_string(),
            outbound_url: "http://127.0.0.1:18080/ami/v1/outbound/dial".to_string(),
            rwi_ws_url: "ws://127.0.0.1:18080/rwi/v1".to_string(),
            rwi_token: String::new(),
            rwi_event_ingest: false,
            default_caller_id: None,
            allowed_caller_ids: Vec::new(),
            max_concurrent_calls: 1,
            allowed_presets: Vec::new(),
            enabled_dial_modes: vec![
                crate::models::DialMode::Progressive.as_str().to_string(),
                crate::models::DialMode::Predictive.as_str().to_string(),
            ],
            summary_llm_url: None,
            summary_llm_model: None,
            summary_llm_api_key: None,
            redact_pii: true,
            bootstrap_tokens: Vec::new(),
            billing_webhook_url: None,
            billing_webhook_secret: None,
            billing_webhook_max_attempts: 8,
            billing_reservation_secs: 60,
            pbx_billing_tenant_id: 1,
        }
    }
}

impl CampaignConfig {
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.max_concurrent_calls == 0 {
            anyhow::bail!("campaign.max_concurrent_calls must be greater than zero");
        }
        if self.outbound_url.trim().is_empty() {
            anyhow::bail!("campaign.outbound_url must not be empty");
        }
        if self.internal_token.trim().is_empty() {
            anyhow::bail!("campaign.internal_token must not be empty");
        }
        if self.rwi_event_ingest {
            if self.rwi_ws_url.trim().is_empty() {
                anyhow::bail!(
                    "campaign.rwi_ws_url must not be empty when rwi_event_ingest is true"
                );
            }
            if self.rwi_token.trim().is_empty() {
                anyhow::bail!("campaign.rwi_token must not be empty when rwi_event_ingest is true");
            }
        }
        if self.enabled_dial_modes.is_empty() {
            anyhow::bail!("campaign.enabled_dial_modes must contain at least one mode");
        }
        for caller_id in &self.allowed_caller_ids {
            if caller_id.trim().is_empty() || caller_id.chars().any(|c| c.is_whitespace() || c.is_control()) {
                anyhow::bail!("campaign.allowed_caller_ids contains an invalid number `{caller_id}`");
            }
        }
        let mut seen_modes = std::collections::HashSet::new();
        for mode in &self.enabled_dial_modes {
            if crate::models::DialMode::parse(mode).is_none() {
                anyhow::bail!("campaign.enabled_dial_modes contains unsupported mode `{mode}`");
            }
            if !seen_modes.insert(mode.as_str()) {
                anyhow::bail!("campaign.enabled_dial_modes contains duplicate mode `{mode}`");
            }
        }
        if self.billing_webhook_max_attempts == 0 || self.billing_webhook_max_attempts > 50 {
            anyhow::bail!("campaign.billing_webhook_max_attempts must be between 1 and 50");
        }
        if self.billing_reservation_secs > 3600 {
            anyhow::bail!("campaign.billing_reservation_secs must be between 0 and 3600");
        }
        if self.pbx_billing_tenant_id <= 0 {
            anyhow::bail!("campaign.pbx_billing_tenant_id must be positive");
        }
        if let Some(url) = self.billing_webhook_url.as_deref() {
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                anyhow::bail!("campaign.billing_webhook_url must start with http:// or https://");
            }
            if self
                .billing_webhook_secret
                .as_deref()
                .unwrap_or_default()
                .trim()
                .is_empty()
            {
                anyhow::bail!(
                    "campaign.billing_webhook_secret is required when billing_webhook_url is set"
                );
            }
        }
        let mut seen = std::collections::HashSet::new();
        for token in &self.bootstrap_tokens {
            if token.token.trim().is_empty() {
                anyhow::bail!("campaign.bootstrap_tokens[].token must not be empty");
            }
            if token.tenant_id <= 0 {
                anyhow::bail!("campaign.bootstrap_tokens[].tenant_id must be positive");
            }
            if token.name.trim().is_empty() {
                anyhow::bail!("campaign.bootstrap_tokens[].name must not be empty");
            }
            if !seen.insert(token.token.as_str()) {
                anyhow::bail!(
                    "campaign.bootstrap_tokens contains duplicate token for tenant {}",
                    token.tenant_id
                );
            }
            rustpbx_authz::validate_known_scopes(&token.scopes)
                .map_err(|e| anyhow::anyhow!("campaign.bootstrap_tokens[].scopes: {e}"))?;
            if let Some(expires_at) = token.expires_at
                && expires_at <= 0
            {
                anyhow::bail!("campaign.bootstrap_tokens[].expires_at must be positive millis");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_bootstrap_tokens_are_rejected() {
        let token = BootstrapTokenConfig {
            token: "boot".to_string(),
            tenant_id: 2,
            name: "boot".to_string(),
            scopes: vec!["campaign:read".to_string()],
            expires_at: None,
        };
        let config = CampaignConfig {
            bootstrap_tokens: vec![token.clone(), token],
            ..CampaignConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn unknown_bootstrap_scope_is_rejected() {
        let config = CampaignConfig {
            bootstrap_tokens: vec![BootstrapTokenConfig {
                token: "boot".to_string(),
                tenant_id: 2,
                name: "boot".to_string(),
                scopes: vec!["campaign:raed".to_string()],
                expires_at: None,
            }],
            ..CampaignConfig::default()
        };
        assert!(config.validate().is_err());
    }
}
