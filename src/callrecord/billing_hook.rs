//! Main PBX CDR → frozen billing CDR connector.
//!
//! Mounted on the call-record manager when `[billing].enabled` is true
//! (independent of `[campaign]`), or when `[campaign].enabled` is true without
//! a `[billing]` section. Each owned, completed call record is settled into
//! the billing ledger (rating, quota and signed tenant webhooks) through
//! [`rustpbx_campaign::billing::settle_pbx_call`]. Calls that belong to a
//! campaign are skipped here because the campaign control plane settles them
//! itself with campaign metadata.

use crate::callrecord::{CallRecord, CallRecordHook};
use crate::config::PbxBillingConfig;
use rustpbx_campaign::{
    CampaignConfig,
    billing::{self, PbxSettleCall},
    state::CampaignState,
};
use serde_json::Value;
use tracing::warn;

pub struct PbxBillingHook {
    state: CampaignState,
    default_tenant_id: i64,
}

impl PbxBillingHook {
    pub fn new(config: &CampaignConfig) -> anyhow::Result<Self> {
        let state = CampaignState::connect(config.clone())
            .map_err(|error| anyhow::anyhow!("billing hook campaign DB init failed: {error}"))?;
        Ok(Self {
            state,
            default_tenant_id: config.pbx_billing_tenant_id,
        })
    }

    /// Build the hook from the standalone `[billing]` section. Falls back to
    /// `[campaign].database_url` (and its webhook settings when `[billing]`
    /// leaves them unset) so PBX billing works with `[campaign]` disabled.
    pub fn from_billing_config(
        billing: &PbxBillingConfig,
        campaign: Option<&CampaignConfig>,
    ) -> anyhow::Result<Self> {
        billing
            .validate()
            .map_err(|error| anyhow::anyhow!("invalid [billing] configuration: {error}"))?;
        let database_url = billing
            .database_url
            .clone()
            .or_else(|| campaign.map(|config| config.database_url.clone()))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "billing.database_url is required when [campaign] is not configured"
                )
            })?;
        if database_url.trim().is_empty() {
            anyhow::bail!("billing.database_url must not be empty");
        }
        let mut resolved = campaign.cloned().unwrap_or_default();
        resolved.enabled = true;
        resolved.database_url = database_url;
        resolved.pbx_billing_tenant_id = billing.tenant_id;
        if billing.webhook_url.is_some() {
            resolved.billing_webhook_url = billing.webhook_url.clone();
            resolved.billing_webhook_secret = billing.webhook_secret.clone();
            resolved.billing_webhook_max_attempts = billing.webhook_max_attempts;
        }
        Self::new(&resolved)
    }
}

fn metadata_tenant_id(record: &CallRecord) -> Option<i64> {
    let value = record.details.metadata.as_ref()?.get("tenant_id")?;
    let parsed = match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    };
    parsed.filter(|tenant_id| *tenant_id > 0)
}

fn extract_uri_user(uri: &str) -> Option<&str> {
    let without_scheme = uri
        .strip_prefix("sip:")
        .or_else(|| uri.strip_prefix("sips:"))
        .unwrap_or(uri);
    let before_params = without_scheme.split(';').next().unwrap_or(without_scheme);
    let user = before_params.split('@').next().unwrap_or(before_params).trim();
    (!user.is_empty()).then_some(user)
}

fn normalize_called_number(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    extract_uri_user(trimmed)
        .unwrap_or(trimmed)
        .to_string()
}

fn called_number(record: &CallRecord) -> String {
    let final_callee = record.details.rewrite.callee_final.trim();
    if !final_callee.is_empty() {
        return normalize_called_number(final_callee);
    }
    if let Some(to_number) = record
        .details
        .to_number
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return normalize_called_number(to_number);
    }
    extract_uri_user(&record.callee)
        .unwrap_or(record.callee.trim())
        .to_string()
}

fn trunk_name(record: &CallRecord) -> String {
    if let Some(name) = record
        .details
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.get("outbound_trunk_name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        return name.to_string();
    }
    if let Some(gateway) = record
        .details
        .sip_gateway
        .as_deref()
        .map(str::trim)
        .filter(|gateway| !gateway.is_empty())
    {
        return gateway.to_string();
    }
    "pbx".to_string()
}

#[async_trait::async_trait]
impl CallRecordHook for PbxBillingHook {
    async fn on_record_completed(&self, records: &mut [CallRecord]) -> anyhow::Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        self.state
            .ensure_migrated()
            .await
            .map_err(|error| anyhow::anyhow!("billing hook migration failed: {error}"))?;

        let mut first_error: Option<anyhow::Error> = None;
        for record in records.iter() {
            if !record.owns_cdr_row() {
                continue;
            }
            let tenant_id = metadata_tenant_id(record).unwrap_or(self.default_tenant_id);
            let session_id = record.session_id.as_deref();
            let mut candidate_ids = vec![record.call_id.as_str()];
            if let Some(session_id) = session_id
                && session_id != record.call_id
            {
                candidate_ids.push(session_id);
            }
            match self.state.campaign_call_owner(&candidate_ids).await {
                Ok(Some(_)) => continue,
                Ok(None) => {}
                Err(error) => {
                    // If ownership lookup fails we cannot prove this is not a
                    // campaign call; do not risk double-billing it.
                    warn!(
                        %error,
                        call_id = %record.call_id,
                        "campaign call ownership lookup failed; skipping PBX billing settlement"
                    );
                    continue;
                }
            }

            let start_ms = record.start_time.timestamp_millis();
            let end_ms = record.end_time.timestamp_millis();
            let answered_at_ms = record
                .answer_time
                .map(|time| time.timestamp_millis())
                .unwrap_or(0);
            let duration_secs = record
                .answer_time
                .map(|answered| (record.end_time - answered).num_seconds().max(0) as u64)
                .unwrap_or(0);
            let call_key = format!("{}:{}", record.call_id, start_ms);
            let trunk = trunk_name(record);
            let called = called_number(record);
            let settle = PbxSettleCall {
                tenant_id,
                call_key: &call_key,
                rustpbx_call_id: Some(&record.call_id),
                trunk: &trunk,
                called_number: &called,
                started_at_ms: start_ms,
                answered_at_ms,
                ended_at_ms: end_ms,
                duration_secs,
            };
            if let Err(error) = billing::settle_pbx_call(&self.state, settle).await {
                warn!(
                    %error,
                    call_id = %record.call_id,
                    tenant_id,
                    "failed to settle main PBX CDR into billing"
                );
                if first_error.is_none() {
                    first_error = Some(anyhow::anyhow!(
                        "failed to settle main PBX CDR {}: {error}",
                        record.call_id
                    ));
                }
            }
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(())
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
    use crate::callrecord::{CallDetails, CallRecordRewrite, CdrRowOwner};
    use chrono::DateTime;

    fn campaign_config() -> CampaignConfig {
        CampaignConfig {
            enabled: true,
            database_url: "sqlite::memory:".to_string(),
            ..CampaignConfig::default()
        }
    }

    fn timestamp_ms(ms: i64) -> DateTime<chrono::Utc> {
        DateTime::from_timestamp_millis(ms).must()
    }

    fn test_record(call_id: &str) -> CallRecord {
        CallRecord {
            call_id: call_id.to_string(),
            session_id: Some(call_id.to_string()),
            start_time: timestamp_ms(1_000),
            answer_time: Some(timestamp_ms(2_000)),
            end_time: timestamp_ms(62_000),
            caller: "sip:1000@pbx.local".to_string(),
            callee: "sip:13800138000@carrier-a".to_string(),
            status_code: 200,
            details: CallDetails {
                to_number: Some("13800138000".to_string()),
                rewrite: CallRecordRewrite {
                    callee_final: "13800138000".to_string(),
                    ..CallRecordRewrite::default()
                },
                metadata: Some(std::collections::HashMap::from([
                    (
                        "outbound_trunk_name".to_string(),
                        Value::String("carrier-a".to_string()),
                    ),
                    ("tenant_id".to_string(), Value::String("1".to_string())),
                ])),
                ..CallDetails::default()
            },
            ..CallRecord::default()
        }
    }

    #[tokio::test]
    async fn settles_owned_pbx_record_and_skips_campaign_or_unowned() {
        let hook = PbxBillingHook::new(&campaign_config()).must();
        hook.state.ensure_migrated().await.must();
        rustpbx_tenant::any_sql::query(
            &hook.state.pool,
            "INSERT INTO billing_rate_rule
             (tenant_id, id, trunk, called_prefix, rate_per_minute_micros,
              connection_fee_micros, billing_increment_secs, min_billable_secs,
              currency, timezone_offset_minutes, time_windows_json, tiers_json,
              created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(1_i64)
        .bind("rule-1")
        .bind("carrier-a")
        .bind("138")
        .bind(1_000_000_i64)
        .bind(100_000_i64)
        .bind(60_i64)
        .bind(1_i64)
        .bind("CNY")
        .bind(0_i64)
        .bind("[]")
        .bind("[]")
        .bind(1_i64)
        .bind(1_i64)
        .execute(&hook.state.pool)
        .await
        .must();
        billing::set_quota(&hook.state.pool, 1, 10_000_000, "CNY")
            .await
            .must();

        let mut record = test_record("pbx-test-call-1");
        hook.on_record_completed(std::slice::from_mut(&mut record))
            .await
            .must();
        let cdr = billing::get_cdr_by_call(&hook.state.pool, 1, "pbx:pbx-test-call-1:1000")
            .await
            .must()
            .must();
        assert_eq!(cdr.source, "pbx");
        assert_eq!(cdr.campaign_id, "pbx");
        assert_eq!(cdr.trunk, "carrier-a");
        assert_eq!(cdr.called_number, "13800138000");
        assert_eq!(cdr.amount_micros, 1_100_000);

        // Replay is idempotent and does not double-charge quota.
        let mut replay = test_record("pbx-test-call-1");
        hook.on_record_completed(std::slice::from_mut(&mut replay))
            .await
            .must();
        let quota = billing::get_quota(&hook.state.pool, 1)
            .await
            .must()
            .must();
        assert_eq!(quota.used_micros, 1_100_000);

        // Unanswered calls still freeze a zero-amount CDR.
        let mut unanswered = test_record("pbx-test-call-2");
        unanswered.start_time = timestamp_ms(70_000);
        unanswered.answer_time = None;
        unanswered.end_time = timestamp_ms(75_000);
        hook.on_record_completed(std::slice::from_mut(&mut unanswered))
            .await
            .must();
        let zero = billing::get_cdr_by_call(&hook.state.pool, 1, "pbx:pbx-test-call-2:70000")
            .await
            .must()
            .must();
        assert_eq!(zero.amount_micros, 0);
        assert_eq!(zero.billable_secs, 0);

        // Records owned by a campaign call are skipped by the PBX hook.
        rustpbx_tenant::any_sql::query(
            &hook.state.pool,
            "INSERT INTO campaign_call
             (tenant_id, id, campaign_id, target_id, rustpbx_call_id, session_id,
              status, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(1_i64)
        .bind("camp-call-1")
        .bind("camp-1")
        .bind("target-1")
        .bind("campaign-wire-2")
        .bind("campaign-session-2")
        .bind("answered")
        .bind(1_i64)
        .bind(1_i64)
        .execute(&hook.state.pool)
        .await
        .must();
        let mut campaign_call = test_record("campaign-session-2");
        campaign_call.session_id = Some("campaign-session-2".to_string());
        hook.on_record_completed(std::slice::from_mut(&mut campaign_call))
            .await
            .must();
        assert!(
            billing::get_cdr_by_call(&hook.state.pool, 1, "pbx:campaign-session-2:1000")
                .await
                .must()
                .is_none()
        );

        // Non-owner cluster legs are skipped.
        let mut carried = test_record("carried-leg");
        carried.session_id = Some("root-1".to_string());
        carried.extensions.insert(CdrRowOwner(false));
        hook.on_record_completed(std::slice::from_mut(&mut carried))
            .await
            .must();
        assert!(
            billing::get_cdr_by_call(&hook.state.pool, 1, "pbx:carried-leg:1000")
                .await
                .must()
                .is_none()
        );
    }

    #[test]
    fn extracts_called_number_and_trunk_fallbacks() {
        let mut record = CallRecord::default();
        record.callee = "sips:13912345678@carrier.example;transport=tls".to_string();
        assert_eq!(called_number(&record), "13912345678");
        assert_eq!(trunk_name(&record), "pbx");
        record.details.sip_gateway = Some("inbound-trunk".to_string());
        assert_eq!(trunk_name(&record), "inbound-trunk");
        record.details.to_number = Some("13800000000".to_string());
        assert_eq!(called_number(&record), "13800000000");
        // Originate CDRs keep the full dial URI in to_number; rating prefixes
        // are digit-only so the URI user part must be extracted.
        record.details.to_number = Some("sip:13800138000@127.0.0.1:49509".to_string());
        assert_eq!(called_number(&record), "13800138000");
        record.details.rewrite.callee_final = "sip:13800138001@carrier.example".to_string();
        assert_eq!(called_number(&record), "13800138001");
    }

    async fn settle_single_call(
        hook: &PbxBillingHook,
        call_id: &str,
    ) -> anyhow::Result<()> {
        hook.state.ensure_migrated().await?;
        rustpbx_tenant::any_sql::query(
            &hook.state.pool,
            "INSERT INTO billing_rate_rule
             (tenant_id, id, trunk, called_prefix, rate_per_minute_micros,
              connection_fee_micros, billing_increment_secs, min_billable_secs,
              currency, timezone_offset_minutes, time_windows_json, tiers_json,
              created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(1_i64)
        .bind("rule-1")
        .bind("carrier-a")
        .bind("138")
        .bind(1_000_000_i64)
        .bind(100_000_i64)
        .bind(60_i64)
        .bind(1_i64)
        .bind("CNY")
        .bind(0_i64)
        .bind("[]")
        .bind("[]")
        .bind(1_i64)
        .bind(1_i64)
        .execute(&hook.state.pool)
        .await?;
        billing::set_quota(&hook.state.pool, 1, 10_000_000, "CNY").await?;
        let mut record = test_record(call_id);
        hook.on_record_completed(std::slice::from_mut(&mut record))
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn billing_section_settles_without_campaign() -> anyhow::Result<()> {
        let billing_cfg = PbxBillingConfig {
            enabled: true,
            database_url: Some("sqlite::memory:".to_string()),
            ..PbxBillingConfig::default()
        };
        let hook = PbxBillingHook::from_billing_config(&billing_cfg, None)?;
        settle_single_call(&hook, "standalone-call-1").await?;
        let cdr = billing::get_cdr_by_call(&hook.state.pool, 1, "pbx:standalone-call-1:1000")
            .await?
            .ok_or_else(|| anyhow::anyhow!("standalone pbx cdr not settled"))?;
        assert_eq!(cdr.amount_micros, 1_100_000);

        // Disabled campaign still allows standalone billing; database_url
        // falls back to [campaign].database_url.
        let disabled_campaign = CampaignConfig {
            enabled: false,
            database_url: "sqlite::memory:".to_string(),
            ..CampaignConfig::default()
        };
        let inherited = PbxBillingConfig {
            enabled: true,
            database_url: None,
            ..PbxBillingConfig::default()
        };
        let hook =
            PbxBillingHook::from_billing_config(&inherited, Some(&disabled_campaign))?;
        settle_single_call(&hook, "inherited-call-1").await?;
        let cdr = billing::get_cdr_by_call(&hook.state.pool, 1, "pbx:inherited-call-1:1000")
            .await?
            .ok_or_else(|| anyhow::anyhow!("inherited pbx cdr not settled"))?;
        assert_eq!(cdr.amount_micros, 1_100_000);
        Ok(())
    }

    #[test]
    fn billing_section_validation_and_parse() -> anyhow::Result<()> {
        let no_db = PbxBillingConfig {
            enabled: true,
            ..PbxBillingConfig::default()
        };
        let error = PbxBillingHook::from_billing_config(&no_db, None)
            .err()
            .ok_or_else(|| anyhow::anyhow!("missing database_url must fail"))?;
        assert!(error.to_string().contains("database_url"), "{error}");

        let invalid_tenant = PbxBillingConfig {
            database_url: Some("sqlite::memory:".to_string()),
            tenant_id: 0,
            ..PbxBillingConfig::default()
        };
        assert!(PbxBillingHook::from_billing_config(&invalid_tenant, None).is_err());
        let error = invalid_tenant
            .validate()
            .err()
            .ok_or_else(|| anyhow::anyhow!("tenant_id 0 must fail"))?;
        assert!(error.contains("tenant_id"), "{error}");

        let invalid_webhook = PbxBillingConfig {
            database_url: Some("sqlite::memory:".to_string()),
            webhook_url: Some("ftp://example.com/hook".to_string()),
            ..PbxBillingConfig::default()
        };
        let error = invalid_webhook
            .validate()
            .err()
            .ok_or_else(|| anyhow::anyhow!("ftp webhook must fail"))?;
        assert!(error.contains("webhook_url"), "{error}");

        let parsed: PbxBillingConfig = toml::from_str(
            "enabled = true\ndatabase_url = \"sqlite::memory:\"\ntenant_id = 7\nwebhook_max_attempts = 3\n",
        )?;
        assert!(parsed.enabled);
        assert_eq!(parsed.tenant_id, 7);
        assert_eq!(parsed.webhook_max_attempts, 3);

        let defaults: PbxBillingConfig = toml::from_str("enabled = true\n")?;
        assert_eq!(defaults.tenant_id, 1);
        assert_eq!(defaults.webhook_max_attempts, 8);
        assert!(defaults.database_url.is_none());
        Ok(())
    }
}
