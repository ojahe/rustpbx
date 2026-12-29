//! Tenant-scoped billing mediation for campaign calls: rate rules, quota,
//! immutable frozen CDRs and a signed webhook outbox with retry/dead-letter.

use crate::{
    auth::Tenant,
    error::{ApiError, ApiResult, JsonBody},
    models::now_ms,
    state::CampaignState,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use rustpbx_billing::{
    self as rating, Cdr, RateRule as RatingRule, RateTier, SignedEnvelope, TimeWindow,
};
use rustpbx_tenant::any_sql::{query as sql_query, query_as as sql_query_as};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value, json};
use sqlx::AnyPool;
use std::time::Duration;
use tracing::warn;
use uuid::Uuid;

const DEFAULT_CURRENCY: &str = "CNY";

fn default_currency() -> String {
    DEFAULT_CURRENCY.to_string()
}

fn default_increment_secs() -> u32 {
    60
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct RateRuleRecord {
    pub tenant_id: i64,
    pub id: String,
    pub trunk: String,
    pub called_prefix: String,
    pub rate_per_minute_micros: i64,
    pub connection_fee_micros: i64,
    pub billing_increment_secs: i64,
    pub min_billable_secs: i64,
    pub currency: String,
    #[serde(default)]
    pub timezone_offset_minutes: i64,
    #[serde(
        rename = "time_windows",
        serialize_with = "serialize_json_text",
        default
    )]
    pub time_windows_json: String,
    #[serde(rename = "tiers", serialize_with = "serialize_json_text", default)]
    pub tiers_json: String,
    pub created_at: i64,
    pub updated_at: i64,
}

fn serialize_json_text<S: Serializer>(value: &str, serializer: S) -> Result<S::Ok, S::Error> {
    let parsed: Value = serde_json::from_str(value).unwrap_or_else(|_| json!([]));
    parsed.serialize(serializer)
}

impl RateRuleRecord {
    fn as_rating_rule(&self) -> RatingRule {
        let time_windows: Vec<TimeWindow> =
            serde_json::from_str(&self.time_windows_json).unwrap_or_default();
        let tiers: Vec<RateTier> = serde_json::from_str(&self.tiers_json).unwrap_or_default();
        RatingRule {
            trunk: self.trunk.clone(),
            called_prefix: self.called_prefix.clone(),
            rate_per_minute_micros: self.rate_per_minute_micros,
            connection_fee_micros: self.connection_fee_micros,
            billing_increment_secs: u32::try_from(self.billing_increment_secs).unwrap_or(0),
            min_billable_secs: u32::try_from(self.min_billable_secs).unwrap_or(u32::MAX),
            currency: self.currency.clone(),
            timezone_offset_minutes: i32::try_from(self.timezone_offset_minutes).unwrap_or(0),
            time_windows,
            tiers,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RateRuleRequest {
    pub trunk: String,
    pub called_prefix: String,
    pub rate_per_minute_micros: i64,
    #[serde(default)]
    pub connection_fee_micros: i64,
    #[serde(default = "default_increment_secs")]
    pub billing_increment_secs: u32,
    #[serde(default)]
    pub min_billable_secs: u32,
    #[serde(default = "default_currency")]
    pub currency: String,
    #[serde(default)]
    pub timezone_offset_minutes: i32,
    #[serde(default)]
    pub time_windows: Vec<TimeWindow>,
    #[serde(default)]
    pub tiers: Vec<RateTier>,
}

impl RateRuleRequest {
    fn validated(self) -> ApiResult<RatingRule> {
        let trunk = self.trunk.trim().to_string();
        let called_prefix = self.called_prefix.trim().to_string();
        if called_prefix.is_empty()
            || !called_prefix
                .chars()
                .all(|ch| ch.is_ascii_digit() || ch == '+')
        {
            return Err(ApiError::BadRequest(
                "called_prefix must contain only digits and optional leading +".to_string(),
            ));
        }
        let rule = RatingRule {
            trunk,
            called_prefix,
            rate_per_minute_micros: self.rate_per_minute_micros,
            connection_fee_micros: self.connection_fee_micros,
            billing_increment_secs: self.billing_increment_secs,
            min_billable_secs: self.min_billable_secs,
            currency: self.currency.trim().to_string(),
            timezone_offset_minutes: self.timezone_offset_minutes,
            time_windows: self.time_windows,
            tiers: self.tiers,
        };
        rule.validate().map_err(ApiError::BadRequest)?;
        Ok(rule)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct QuotaRecord {
    pub tenant_id: i64,
    pub limit_micros: i64,
    pub used_micros: i64,
    pub reserved_micros: i64,
    pub currency: String,
    pub updated_at: i64,
}

impl QuotaRecord {
    pub fn remaining_micros(&self) -> i64 {
        self.limit_micros
            .saturating_sub(self.used_micros)
            .saturating_sub(self.reserved_micros)
    }

    pub fn exhausted(&self) -> bool {
        self.used_micros
            .saturating_add(self.reserved_micros)
            >= self.limit_micros
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuotaRequest {
    pub limit_micros: i64,
    #[serde(default = "default_currency")]
    pub currency: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct BillingCdrRecord {
    pub tenant_id: i64,
    pub id: String,
    pub campaign_id: String,
    pub campaign_call_id: String,
    pub source: String,
    pub rustpbx_call_id: Option<String>,
    pub trunk: String,
    pub called_number: String,
    pub started_at_ms: i64,
    pub answered_at_ms: i64,
    pub ended_at_ms: i64,
    pub duration_secs: i64,
    pub billable_secs: i64,
    pub rate_rule_id: Option<String>,
    pub rate_per_minute_micros: i64,
    pub connection_fee_micros: i64,
    pub amount_micros: i64,
    pub currency: String,
    pub status: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct OutboxRecord {
    pub tenant_id: i64,
    pub id: String,
    pub event_type: String,
    pub aggregate_id: String,
    pub payload_json: String,
    pub signature: String,
    pub status: String,
    pub attempts: i64,
    pub next_attempt_at: i64,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub delivered_at: Option<i64>,
}

pub struct SettleCall<'a> {
    pub tenant_id: i64,
    pub campaign_id: &'a str,
    pub campaign_call_id: &'a str,
    pub rustpbx_call_id: Option<&'a str>,
    pub trunk: &'a str,
    pub called_number: &'a str,
    pub started_at_ms: i64,
    pub answered_at_ms: i64,
    pub ended_at_ms: i64,
    pub duration_secs: u64,
}

/// Input for settling a main PBX CDR (non-campaign call) into billing.
///
/// `call_key` is a stable server-side identity for one logical CDR (for
/// example `call_id:started_at_ms`); retries with the same key are idempotent.
pub struct PbxSettleCall<'a> {
    pub tenant_id: i64,
    pub call_key: &'a str,
    pub rustpbx_call_id: Option<&'a str>,
    pub trunk: &'a str,
    pub called_number: &'a str,
    pub started_at_ms: i64,
    /// Zero when the call was never answered (duration 0, never charged).
    pub answered_at_ms: i64,
    pub ended_at_ms: i64,
    pub duration_secs: u64,
}

struct SettleInput<'a> {
    tenant_id: i64,
    campaign_id: &'a str,
    campaign_call_id: &'a str,
    source: &'a str,
    rustpbx_call_id: Option<&'a str>,
    trunk: &'a str,
    called_number: &'a str,
    started_at_ms: i64,
    answered_at_ms: i64,
    ended_at_ms: i64,
    duration_secs: u64,
}

pub async fn list_rate_rules(pool: &AnyPool, tenant_id: i64) -> ApiResult<Vec<RateRuleRecord>> {
    Ok(sql_query_as::<RateRuleRecord>(
        pool,
        "SELECT tenant_id, id, trunk, called_prefix, rate_per_minute_micros,
                connection_fee_micros, billing_increment_secs, min_billable_secs,
                currency, timezone_offset_minutes, time_windows_json, tiers_json,
                created_at, updated_at
         FROM billing_rate_rule WHERE tenant_id = ?
         ORDER BY trunk ASC, called_prefix ASC, id ASC",
    )
    .bind(tenant_id)
    .fetch_all(pool)
    .await?)
}

pub async fn get_rate_rule(
    pool: &AnyPool,
    tenant_id: i64,
    id: &str,
) -> ApiResult<Option<RateRuleRecord>> {
    Ok(sql_query_as::<RateRuleRecord>(
        pool,
        "SELECT tenant_id, id, trunk, called_prefix, rate_per_minute_micros,
                connection_fee_micros, billing_increment_secs, min_billable_secs,
                currency, timezone_offset_minutes, time_windows_json, tiers_json,
                created_at, updated_at
         FROM billing_rate_rule WHERE tenant_id = ? AND id = ?",
    )
    .bind(tenant_id)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn insert_rate_rule(
    pool: &AnyPool,
    tenant_id: i64,
    rule: &RatingRule,
) -> ApiResult<RateRuleRecord> {
    let now = now_ms();
    let record = RateRuleRecord {
        tenant_id,
        id: Uuid::new_v4().to_string(),
        trunk: rule.trunk.clone(),
        called_prefix: rule.called_prefix.clone(),
        rate_per_minute_micros: rule.rate_per_minute_micros,
        connection_fee_micros: rule.connection_fee_micros,
        billing_increment_secs: i64::from(rule.billing_increment_secs),
        min_billable_secs: i64::from(rule.min_billable_secs),
        currency: rule.currency.clone(),
        timezone_offset_minutes: i64::from(rule.timezone_offset_minutes),
        time_windows_json: serde_json::to_string(&rule.time_windows)
            .map_err(|e| ApiError::Internal(e.to_string()))?,
        tiers_json: serde_json::to_string(&rule.tiers)
            .map_err(|e| ApiError::Internal(e.to_string()))?,
        created_at: now,
        updated_at: now,
    };
    let result = sql_query(
        pool,
        "INSERT INTO billing_rate_rule
         (tenant_id, id, trunk, called_prefix, rate_per_minute_micros,
          connection_fee_micros, billing_increment_secs, min_billable_secs,
          currency, timezone_offset_minutes, time_windows_json, tiers_json,
          created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant_id, trunk, called_prefix) DO NOTHING",
    )
    .bind(record.tenant_id)
    .bind(&record.id)
    .bind(&record.trunk)
    .bind(&record.called_prefix)
    .bind(record.rate_per_minute_micros)
    .bind(record.connection_fee_micros)
    .bind(record.billing_increment_secs)
    .bind(record.min_billable_secs)
    .bind(&record.currency)
    .bind(record.timezone_offset_minutes)
    .bind(&record.time_windows_json)
    .bind(&record.tiers_json)
    .bind(record.created_at)
    .bind(record.updated_at)
    .execute(pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::Conflict(
            "a rate rule with this trunk and called_prefix already exists".to_string(),
        ));
    }
    Ok(record)
}

pub async fn delete_rate_rule(pool: &AnyPool, tenant_id: i64, id: &str) -> ApiResult<bool> {
    let result = sql_query(
        pool,
        "DELETE FROM billing_rate_rule WHERE tenant_id = ? AND id = ?",
    )
    .bind(tenant_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn get_quota(pool: &AnyPool, tenant_id: i64) -> ApiResult<Option<QuotaRecord>> {
    Ok(sql_query_as::<QuotaRecord>(
        pool,
        "SELECT tenant_id, limit_micros, used_micros, reserved_micros, currency, updated_at
         FROM billing_quota WHERE tenant_id = ?",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn set_quota(
    pool: &AnyPool,
    tenant_id: i64,
    limit_micros: i64,
    currency: &str,
) -> ApiResult<QuotaRecord> {
    if limit_micros < 0 {
        return Err(ApiError::BadRequest(
            "limit_micros must not be negative".to_string(),
        ));
    }
    if currency.is_empty() || currency.len() > 8 {
        return Err(ApiError::BadRequest(
            "quota currency must be 1..=8 characters".to_string(),
        ));
    }
    let now = now_ms();
    sql_query(
        pool,
        "INSERT INTO billing_quota (tenant_id, limit_micros, used_micros, currency, updated_at)
         VALUES (?, ?, 0, ?, ?)
         ON CONFLICT (tenant_id) DO UPDATE SET
             limit_micros = excluded.limit_micros,
             currency = excluded.currency,
             updated_at = excluded.updated_at",
    )
    .bind(tenant_id)
    .bind(limit_micros)
    .bind(currency)
    .bind(now)
    .execute(pool)
    .await?;
    get_quota(pool, tenant_id)
        .await?
        .ok_or_else(|| ApiError::Internal("billing quota upsert did not persist".to_string()))
}

/// A tenant without a quota row is unlimited. A tenant with a quota row may
/// start new calls only while `used_micros + reserved_micros < limit_micros`.
pub async fn quota_available(pool: &AnyPool, tenant_id: i64) -> ApiResult<bool> {
    Ok(match get_quota(pool, tenant_id).await? {
        Some(record) => !record.exhausted(),
        None => true,
    })
}

/// Estimate the charge for a call of `duration_secs` using the tenant's rate
/// rules, without creating a CDR. Returns 0 when no rule matches or
/// `duration_secs == 0`.
pub async fn reservation_estimate(
    pool: &AnyPool,
    tenant_id: i64,
    trunk: &str,
    called_number: &str,
    duration_secs: u32,
) -> ApiResult<i64> {
    if duration_secs == 0 {
        return Ok(0);
    }
    let rules = list_rate_rules(pool, tenant_id).await?;
    if rules.is_empty() {
        return Ok(0);
    }
    let rating_rules: Vec<RatingRule> = rules
        .iter()
        .map(|record| {
            let mut rule = record.as_rating_rule();
            let max_rate = rule
                .rate_per_minute_micros
                .max(
                    rule.time_windows
                        .iter()
                        .map(|window| window.rate_per_minute_micros)
                        .max()
                        .unwrap_or(0),
                )
                .max(
                    rule.tiers
                        .iter()
                        .map(|tier| tier.rate_per_minute_micros)
                        .max()
                        .unwrap_or(0),
                );
            let max_fee = rule
                .connection_fee_micros
                .max(
                    rule.time_windows
                        .iter()
                        .map(|window| window.connection_fee_micros)
                        .max()
                        .unwrap_or(0),
                );
            rule.rate_per_minute_micros = max_rate;
            rule.connection_fee_micros = max_fee;
            rule.time_windows.clear();
            rule.tiers.clear();
            rule
        })
        .collect();
    let cdr = Cdr {
        id: String::new(),
        tenant_id,
        call_id: String::new(),
        trunk: trunk.to_string(),
        called_number: called_number.to_string(),
        started_at_ms: 0,
        answered_at_ms: 0,
        ended_at_ms: i64::from(duration_secs) * 1000,
        duration_secs: u64::from(duration_secs),
    };
    Ok(rating::rate(&cdr, &rating_rules).amount_micros)
}

/// Atomically reserve `amount_micros` from the tenant quota. Returns `false`
/// when the remaining (unused and unreserved) quota cannot cover the amount.
/// Tenants without a quota row are unlimited and always succeed.
pub async fn reserve_quota(
    pool: &AnyPool,
    tenant_id: i64,
    amount_micros: i64,
) -> ApiResult<bool> {
    if amount_micros <= 0 {
        return Ok(true);
    }
    if get_quota(pool, tenant_id).await?.is_none() {
        return Ok(true);
    }
    let now = now_ms();
    let result = sql_query(
        pool,
        "UPDATE billing_quota
         SET reserved_micros = reserved_micros + ?, updated_at = ?
         WHERE tenant_id = ?
           AND used_micros + reserved_micros + ? <= limit_micros",
    )
    .bind(amount_micros)
    .bind(now)
    .bind(tenant_id)
    .bind(amount_micros)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Release a previously reserved quota amount. Safe to call when the quota
/// row was removed or already released (clamps at zero).
pub async fn release_quota(
    pool: &AnyPool,
    tenant_id: i64,
    amount_micros: i64,
) -> ApiResult<()> {
    if amount_micros <= 0 {
        return Ok(());
    }
    let now = now_ms();
    sql_query(
        pool,
        "UPDATE billing_quota
         SET reserved_micros = CASE
                 WHEN reserved_micros >= ? THEN reserved_micros - ?
                 ELSE 0
             END,
             updated_at = ?
         WHERE tenant_id = ?",
    )
    .bind(amount_micros)
    .bind(amount_micros)
    .bind(now)
    .bind(tenant_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct UsageBucketRow {
    pub bucket_key: String,
    pub currency: String,
    pub calls: i64,
    pub billed_secs: i64,
    pub amount_micros: i64,
}

/// Aggregate frozen CDRs for a tenant by trunk or by UTC day.
pub async fn usage_report(
    pool: &AnyPool,
    tenant_id: i64,
    from_ms: i64,
    to_ms: i64,
    group_by: &str,
) -> ApiResult<Value> {
    let mut rows = match group_by {
        "trunk" => {
            sql_query_as::<UsageBucketRow>(
                pool,
                "SELECT trunk AS bucket_key, currency, COUNT(*) AS calls,
                        CAST(COALESCE(SUM(billable_secs), 0) AS BIGINT) AS billed_secs,
                        CAST(COALESCE(SUM(amount_micros), 0) AS BIGINT) AS amount_micros
                 FROM billing_cdr
                 WHERE tenant_id = ? AND created_at >= ? AND created_at <= ?
                 GROUP BY trunk, currency",
            )
            .bind(tenant_id)
            .bind(from_ms)
            .bind(to_ms)
            .fetch_all(pool)
            .await?
        }
        "day" => {
            sql_query_as::<UsageBucketRow>(
                pool,
                "SELECT CAST(((created_at / 86400000) * 86400000) AS TEXT) AS bucket_key,
                        currency, COUNT(*) AS calls,
                        CAST(COALESCE(SUM(billable_secs), 0) AS BIGINT) AS billed_secs,
                        CAST(COALESCE(SUM(amount_micros), 0) AS BIGINT) AS amount_micros
                 FROM billing_cdr
                 WHERE tenant_id = ? AND created_at >= ? AND created_at <= ?
                 GROUP BY (created_at / 86400000), currency",
            )
            .bind(tenant_id)
            .bind(from_ms)
            .bind(to_ms)
            .fetch_all(pool)
            .await?
        }
        other => {
            return Err(ApiError::BadRequest(format!(
                "unsupported group_by `{other}`; expected trunk or day"
            )));
        }
    };
    rows.sort_by(|a, b| {
        b.amount_micros
            .cmp(&a.amount_micros)
            .then_with(|| a.bucket_key.cmp(&b.bucket_key))
            .then_with(|| a.currency.cmp(&b.currency))
    });
    let total_calls: i64 = rows.iter().map(|row| row.calls).sum();
    let total_billed_secs: i64 = rows.iter().map(|row| row.billed_secs).sum();
    let total_amount_micros: i64 = rows.iter().map(|row| row.amount_micros).sum();
    Ok(json!({
        "from_ms": from_ms,
        "to_ms": to_ms,
        "group_by": group_by,
        "total_calls": total_calls,
        "total_billed_secs": total_billed_secs,
        "total_amount_micros": total_amount_micros,
        "buckets": rows.iter().map(|row| json!({
            "key": row.bucket_key,
            "currency": row.currency,
            "calls": row.calls,
            "billed_secs": row.billed_secs,
            "amount_micros": row.amount_micros,
        })).collect::<Vec<_>>(),
    }))
}

pub async fn list_cdrs_filtered(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: Option<&str>,
    from_ms: Option<i64>,
    to_ms: Option<i64>,
    limit: i64,
) -> ApiResult<Vec<BillingCdrRecord>> {
    let limit = limit.clamp(1, 10_000);
    let mut sql = String::from(
        "SELECT tenant_id, id, campaign_id, campaign_call_id, source, rustpbx_call_id,
                trunk, called_number, started_at_ms, answered_at_ms, ended_at_ms,
                duration_secs, billable_secs, rate_rule_id, rate_per_minute_micros,
                connection_fee_micros, amount_micros, currency, status, created_at
         FROM billing_cdr WHERE tenant_id = ?",
    );
    if campaign_id.is_some() {
        sql.push_str(" AND campaign_id = ?");
    }
    if from_ms.is_some() {
        sql.push_str(" AND created_at >= ?");
    }
    if to_ms.is_some() {
        sql.push_str(" AND created_at <= ?");
    }
    sql.push_str(" ORDER BY created_at ASC, id ASC LIMIT ?");
    let prepared = rustpbx_tenant::any_sql::rewrite(&sql, rustpbx_tenant::any_sql::dialect_of(pool));
    let mut query = sqlx::query_as::<sqlx::Any, BillingCdrRecord>(sqlx::AssertSqlSafe(prepared))
        .bind(tenant_id);
    if let Some(campaign_id) = campaign_id {
        query = query.bind(campaign_id.to_string());
    }
    if let Some(from_ms) = from_ms {
        query = query.bind(from_ms);
    }
    if let Some(to_ms) = to_ms {
        query = query.bind(to_ms);
    }
    Ok(query.bind(limit).fetch_all(pool).await?)
}

fn csv_field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// Render frozen CDRs as CSV for reconciliation/mediation pipelines.
pub fn cdrs_to_csv(rows: &[BillingCdrRecord]) -> String {
    let mut out = String::from(
        "tenant_id,campaign_id,campaign_call_id,rustpbx_call_id,trunk,called_number,started_at_ms,answered_at_ms,ended_at_ms,duration_secs,billable_secs,rate_rule_id,rate_per_minute_micros,connection_fee_micros,amount_micros,currency,status,source,created_at\n",
    );
    for row in rows {
        let fields = [
            row.tenant_id.to_string(),
            csv_field(&row.campaign_id),
            csv_field(&row.campaign_call_id),
            csv_field(row.rustpbx_call_id.as_deref().unwrap_or_default()),
            csv_field(&row.trunk),
            csv_field(&row.called_number),
            row.started_at_ms.to_string(),
            row.answered_at_ms.to_string(),
            row.ended_at_ms.to_string(),
            row.duration_secs.to_string(),
            row.billable_secs.to_string(),
            csv_field(row.rate_rule_id.as_deref().unwrap_or_default()),
            row.rate_per_minute_micros.to_string(),
            row.connection_fee_micros.to_string(),
            row.amount_micros.to_string(),
            csv_field(&row.currency),
            csv_field(&row.status),
            csv_field(&row.source),
            row.created_at.to_string(),
        ];
        out.push_str(&fields.join(","));
        out.push('\n');
    }
    out
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WebhookSubscriptionRecord {
    pub tenant_id: i64,
    pub id: String,
    pub url: String,
    pub secret: String,
    pub event_types_json: String,
    pub active: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WebhookSubscriptionView {
    pub tenant_id: i64,
    pub id: String,
    pub url: String,
    pub event_types: Vec<String>,
    pub active: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<&WebhookSubscriptionRecord> for WebhookSubscriptionView {
    fn from(record: &WebhookSubscriptionRecord) -> Self {
        Self {
            tenant_id: record.tenant_id,
            id: record.id.clone(),
            url: record.url.clone(),
            event_types: serde_json::from_str(&record.event_types_json).unwrap_or_default(),
            active: record.active != 0,
            created_at: record.created_at,
            updated_at: record.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct WebhookDeliveryRecord {
    pub tenant_id: i64,
    pub id: String,
    pub outbox_id: String,
    pub subscription_id: String,
    pub url: String,
    pub payload_json: String,
    pub signature: String,
    pub event_type: String,
    pub status: String,
    pub attempts: i64,
    pub next_attempt_at: i64,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub delivered_at: Option<i64>,
}

fn default_subscription_events() -> Vec<String> {
    vec!["cdr.frozen".to_string()]
}

fn default_subscription_active() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebhookSubscriptionRequest {
    pub url: String,
    pub secret: String,
    #[serde(default = "default_subscription_events")]
    pub event_types: Vec<String>,
    #[serde(default = "default_subscription_active")]
    pub active: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebhookSubscriptionPatch {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default)]
    pub event_types: Option<Vec<String>>,
    #[serde(default)]
    pub active: Option<bool>,
}

fn validate_subscription_fields(
    url: &str,
    secret: &str,
    event_types: &[String],
) -> ApiResult<(String, String, Vec<String>)> {
    let url = url.trim().to_string();
    if url.len() > 2048 || !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(ApiError::BadRequest(
            "webhook url must start with http:// or https:// and be at most 2048 characters"
                .to_string(),
        ));
    }
    let secret = secret.trim().to_string();
    if secret.is_empty() || secret.len() > 512 {
        return Err(ApiError::BadRequest(
            "webhook secret must be 1..=512 characters".to_string(),
        ));
    }
    if event_types.is_empty() {
        return Err(ApiError::BadRequest(
            "event_types must contain at least one event type".to_string(),
        ));
    }
    for event in event_types {
        if event != "cdr.frozen" {
            return Err(ApiError::BadRequest(format!(
                "unsupported webhook event type `{event}`"
            )));
        }
    }
    Ok((url, secret, event_types.to_vec()))
}

pub async fn list_webhook_subscriptions(
    pool: &AnyPool,
    tenant_id: i64,
) -> ApiResult<Vec<WebhookSubscriptionRecord>> {
    Ok(sql_query_as::<WebhookSubscriptionRecord>(
        pool,
        "SELECT tenant_id, id, url, secret, event_types_json, active, created_at, updated_at
         FROM billing_webhook_subscription WHERE tenant_id = ? ORDER BY created_at ASC, id ASC",
    )
    .bind(tenant_id)
    .fetch_all(pool)
    .await?)
}

async fn get_webhook_subscription(
    pool: &AnyPool,
    tenant_id: i64,
    id: &str,
) -> ApiResult<Option<WebhookSubscriptionRecord>> {
    Ok(sql_query_as::<WebhookSubscriptionRecord>(
        pool,
        "SELECT tenant_id, id, url, secret, event_types_json, active, created_at, updated_at
         FROM billing_webhook_subscription WHERE tenant_id = ? AND id = ?",
    )
    .bind(tenant_id)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

async fn ensure_subscription_url_available(
    pool: &AnyPool,
    tenant_id: i64,
    url: &str,
    excluding_id: Option<&str>,
) -> ApiResult<()> {
    if let Some(existing) = sql_query_as::<WebhookSubscriptionRecord>(
        pool,
        "SELECT tenant_id, id, url, secret, event_types_json, active, created_at, updated_at
         FROM billing_webhook_subscription WHERE tenant_id = ? AND url = ?",
    )
    .bind(tenant_id)
    .bind(url)
    .fetch_optional(pool)
    .await?
        && excluding_id != Some(existing.id.as_str())
    {
        return Err(ApiError::Conflict(
            "a webhook subscription with this url already exists".to_string(),
        ));
    }
    Ok(())
}

pub async fn create_webhook_subscription(
    pool: &AnyPool,
    tenant_id: i64,
    url: &str,
    secret: &str,
    event_types: &[String],
    active: bool,
) -> ApiResult<WebhookSubscriptionRecord> {
    let (url, secret, event_types) = validate_subscription_fields(url, secret, event_types)?;
    ensure_subscription_url_available(pool, tenant_id, &url, None).await?;
    let now = now_ms();
    let record = WebhookSubscriptionRecord {
        tenant_id,
        id: Uuid::new_v4().to_string(),
        url,
        secret,
        event_types_json: serde_json::to_string(&event_types)
            .map_err(|error| ApiError::Internal(error.to_string()))?,
        active: i64::from(active),
        created_at: now,
        updated_at: now,
    };
    sql_query(
        pool,
        "INSERT INTO billing_webhook_subscription
         (tenant_id, id, url, secret, event_types_json, active, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(record.tenant_id)
    .bind(&record.id)
    .bind(&record.url)
    .bind(&record.secret)
    .bind(&record.event_types_json)
    .bind(record.active)
    .bind(record.created_at)
    .bind(record.updated_at)
    .execute(pool)
    .await?;
    Ok(record)
}

pub async fn update_webhook_subscription(
    pool: &AnyPool,
    tenant_id: i64,
    id: &str,
    patch: &WebhookSubscriptionPatch,
) -> ApiResult<Option<WebhookSubscriptionRecord>> {
    let Some(mut record) = get_webhook_subscription(pool, tenant_id, id).await? else {
        return Ok(None);
    };
    let url = patch.url.as_deref().unwrap_or(&record.url);
    let secret = patch.secret.as_deref().unwrap_or(&record.secret);
    let event_types: Vec<String> = match &patch.event_types {
        Some(events) => events.clone(),
        None => serde_json::from_str(&record.event_types_json).unwrap_or_else(|_| default_subscription_events()),
    };
    let (url, secret, event_types) = validate_subscription_fields(url, secret, &event_types)?;
    ensure_subscription_url_available(pool, tenant_id, &url, Some(id)).await?;
    let active = patch.active.map(i64::from).unwrap_or(record.active);
    let now = now_ms();
    record.url = url;
    record.secret = secret;
    record.event_types_json = serde_json::to_string(&event_types)
        .map_err(|error| ApiError::Internal(error.to_string()))?;
    record.active = active;
    record.updated_at = now;
    let mut tx = pool.begin().await?;
    sql_query(
        pool,
        "UPDATE billing_webhook_subscription
         SET url = ?, secret = ?, event_types_json = ?, active = ?, updated_at = ?
         WHERE tenant_id = ? AND id = ?",
    )
    .bind(&record.url)
    .bind(&record.secret)
    .bind(&record.event_types_json)
    .bind(record.active)
    .bind(record.updated_at)
    .bind(tenant_id)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if record.active == 0 {
        // Disabling a subscription stops queued deliveries instead of letting
        // the worker keep POSTing to a disabled endpoint.
        sql_query(
            pool,
            "UPDATE billing_webhook_delivery
             SET status = 'dead_letter', last_error = 'subscription deactivated', updated_at = ?
             WHERE tenant_id = ? AND subscription_id = ? AND status = 'pending'",
        )
        .bind(now)
        .bind(tenant_id)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Some(record))
}

pub async fn delete_webhook_subscription(
    pool: &AnyPool,
    tenant_id: i64,
    id: &str,
) -> ApiResult<bool> {
    let mut tx = pool.begin().await?;
    let result = sql_query(
        pool,
        "DELETE FROM billing_webhook_subscription WHERE tenant_id = ? AND id = ?",
    )
    .bind(tenant_id)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() > 0 {
        // Cancel queued deliveries for the removed subscription while keeping
        // the delivery history rows for audit.
        sql_query(
            pool,
            "UPDATE billing_webhook_delivery
             SET status = 'dead_letter', last_error = 'subscription deleted', updated_at = ?
             WHERE tenant_id = ? AND subscription_id = ? AND status = 'pending'",
        )
        .bind(now_ms())
        .bind(tenant_id)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(result.rows_affected() > 0)
}

pub async fn list_webhook_deliveries(
    pool: &AnyPool,
    tenant_id: i64,
    status: Option<&str>,
    subscription_id: Option<&str>,
    limit: i64,
) -> ApiResult<Vec<WebhookDeliveryRecord>> {
    let limit = limit.clamp(1, 500);
    let mut sql = String::from(
        "SELECT tenant_id, id, outbox_id, subscription_id, url, payload_json, signature,
                event_type, status, attempts, next_attempt_at, last_error, created_at,
                updated_at, delivered_at
         FROM billing_webhook_delivery WHERE tenant_id = ?",
    );
    if status.is_some() {
        sql.push_str(" AND status = ?");
    }
    if subscription_id.is_some() {
        sql.push_str(" AND subscription_id = ?");
    }
    sql.push_str(" ORDER BY created_at DESC, id DESC LIMIT ?");
    let prepared = rustpbx_tenant::any_sql::rewrite(&sql, rustpbx_tenant::any_sql::dialect_of(pool));
    let mut query =
        sqlx::query_as::<sqlx::Any, WebhookDeliveryRecord>(sqlx::AssertSqlSafe(prepared))
            .bind(tenant_id);
    if let Some(status) = status {
        query = query.bind(status.to_string());
    }
    if let Some(subscription_id) = subscription_id {
        query = query.bind(subscription_id.to_string());
    }
    Ok(query.bind(limit).fetch_all(pool).await?)
}

pub async fn retry_webhook_delivery(
    pool: &AnyPool,
    tenant_id: i64,
    id: &str,
) -> ApiResult<bool> {
    let now = now_ms();
    let result = sql_query(
        pool,
        "UPDATE billing_webhook_delivery
         SET status = 'pending', attempts = 0, next_attempt_at = ?, last_error = NULL,
             updated_at = ?, delivered_at = NULL
         WHERE tenant_id = ? AND id = ? AND status != 'delivered'",
    )
    .bind(now)
    .bind(now)
    .bind(tenant_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn list_cdrs(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: Option<&str>,
    limit: i64,
) -> ApiResult<Vec<BillingCdrRecord>> {
    let limit = limit.clamp(1, 1000);
    let rows = if let Some(campaign_id) = campaign_id {
        sql_query_as::<BillingCdrRecord>(
            pool,
            "SELECT tenant_id, id, campaign_id, campaign_call_id, source, rustpbx_call_id,
                    trunk, called_number, started_at_ms, answered_at_ms, ended_at_ms,
                    duration_secs, billable_secs, rate_rule_id, rate_per_minute_micros,
                    connection_fee_micros, amount_micros, currency, status, created_at
             FROM billing_cdr
             WHERE tenant_id = ? AND campaign_id = ?
             ORDER BY created_at DESC, id LIMIT ?",
        )
        .bind(tenant_id)
        .bind(campaign_id)
        .bind(limit)
        .fetch_all(pool)
        .await?
    } else {
        sql_query_as::<BillingCdrRecord>(
            pool,
            "SELECT tenant_id, id, campaign_id, campaign_call_id, source, rustpbx_call_id,
                    trunk, called_number, started_at_ms, answered_at_ms, ended_at_ms,
                    duration_secs, billable_secs, rate_rule_id, rate_per_minute_micros,
                    connection_fee_micros, amount_micros, currency, status, created_at
             FROM billing_cdr
             WHERE tenant_id = ?
             ORDER BY created_at DESC, id LIMIT ?",
        )
        .bind(tenant_id)
        .bind(limit)
        .fetch_all(pool)
        .await?
    };
    Ok(rows)
}

pub async fn list_outbox(
    pool: &AnyPool,
    tenant_id: i64,
    status: Option<&str>,
    limit: i64,
) -> ApiResult<Vec<OutboxRecord>> {
    let limit = limit.clamp(1, 500);
    let rows = if let Some(status) = status {
        sql_query_as::<OutboxRecord>(
            pool,
            "SELECT tenant_id, id, event_type, aggregate_id, payload_json, signature,
                    status, attempts, next_attempt_at, last_error, created_at,
                    updated_at, delivered_at
             FROM billing_webhook_outbox
             WHERE tenant_id = ? AND status = ?
             ORDER BY created_at DESC, id LIMIT ?",
        )
        .bind(tenant_id)
        .bind(status)
        .bind(limit)
        .fetch_all(pool)
        .await?
    } else {
        sql_query_as::<OutboxRecord>(
            pool,
            "SELECT tenant_id, id, event_type, aggregate_id, payload_json, signature,
                    status, attempts, next_attempt_at, last_error, created_at,
                    updated_at, delivered_at
             FROM billing_webhook_outbox
             WHERE tenant_id = ?
             ORDER BY created_at DESC, id LIMIT ?",
        )
        .bind(tenant_id)
        .bind(limit)
        .fetch_all(pool)
        .await?
    };
    Ok(rows)
}

pub async fn get_cdr_by_call(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_call_id: &str,
) -> ApiResult<Option<BillingCdrRecord>> {
    Ok(sql_query_as::<BillingCdrRecord>(
        pool,
        "SELECT tenant_id, id, campaign_id, campaign_call_id, source, rustpbx_call_id,
                trunk, called_number, started_at_ms, answered_at_ms, ended_at_ms,
                duration_secs, billable_secs, rate_rule_id, rate_per_minute_micros,
                connection_fee_micros, amount_micros, currency, status, created_at
         FROM billing_cdr WHERE tenant_id = ? AND campaign_call_id = ?",
    )
    .bind(tenant_id)
    .bind(campaign_call_id)
    .fetch_optional(pool)
    .await?)
}

/// Freeze one answered campaign call into an immutable CDR, charge tenant
/// quota in the same transaction and enqueue a signed webhook when configured.
/// Idempotent on `(tenant_id, campaign_call_id)`: retries never double-charge.
pub async fn settle_answered_call(
    state: &CampaignState,
    call: SettleCall<'_>,
) -> ApiResult<BillingCdrRecord> {
    settle_call(
        state,
        SettleInput {
            tenant_id: call.tenant_id,
            campaign_id: call.campaign_id,
            campaign_call_id: call.campaign_call_id,
            source: "campaign",
            rustpbx_call_id: call.rustpbx_call_id,
            trunk: call.trunk,
            called_number: call.called_number,
            started_at_ms: call.started_at_ms,
            answered_at_ms: call.answered_at_ms,
            ended_at_ms: call.ended_at_ms,
            duration_secs: call.duration_secs,
        },
    )
    .await
}

/// Freeze one main PBX CDR into the same immutable billing CDR table.
/// Idempotent on `(tenant_id, "pbx:<call_key>")`; unanswered calls settle with
/// duration 0 (recorded, never charged). Quota, outbox and tenant webhook
/// subscriptions behave exactly like campaign settlements.
pub async fn settle_pbx_call(
    state: &CampaignState,
    call: PbxSettleCall<'_>,
) -> ApiResult<BillingCdrRecord> {
    let campaign_call_id = format!("pbx:{}", call.call_key);
    settle_call(
        state,
        SettleInput {
            tenant_id: call.tenant_id,
            campaign_id: "pbx",
            campaign_call_id: &campaign_call_id,
            source: "pbx",
            rustpbx_call_id: call.rustpbx_call_id,
            trunk: call.trunk,
            called_number: call.called_number,
            started_at_ms: call.started_at_ms,
            answered_at_ms: call.answered_at_ms,
            ended_at_ms: call.ended_at_ms,
            duration_secs: call.duration_secs,
        },
    )
    .await
}

async fn settle_call(
    state: &CampaignState,
    call: SettleInput<'_>,
) -> ApiResult<BillingCdrRecord> {
    let mut tx = state.pool.begin().await?;
    if let Some(existing) = sql_query_as::<BillingCdrRecord>(
        &state.pool,
        "SELECT tenant_id, id, campaign_id, campaign_call_id, source, rustpbx_call_id,
                trunk, called_number, started_at_ms, answered_at_ms, ended_at_ms,
                duration_secs, billable_secs, rate_rule_id, rate_per_minute_micros,
                connection_fee_micros, amount_micros, currency, status, created_at
         FROM billing_cdr WHERE tenant_id = ? AND campaign_call_id = ?",
    )
    .bind(call.tenant_id)
    .bind(call.campaign_call_id)
    .fetch_optional(&mut *tx)
    .await?
    {
        tx.commit().await?;
        return Ok(existing);
    }

    let rules = sql_query_as::<RateRuleRecord>(
        &state.pool,
        "SELECT tenant_id, id, trunk, called_prefix, rate_per_minute_micros,
                connection_fee_micros, billing_increment_secs, min_billable_secs,
                currency, timezone_offset_minutes, time_windows_json, tiers_json,
                created_at, updated_at
         FROM billing_rate_rule WHERE tenant_id = ?
         ORDER BY trunk ASC, called_prefix ASC, id ASC",
    )
    .bind(call.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    let rating_rules: Vec<RatingRule> = rules.iter().map(RateRuleRecord::as_rating_rule).collect();
    let cdr_id = Uuid::new_v4().to_string();
    let cdr = Cdr {
        id: cdr_id.clone(),
        tenant_id: call.tenant_id,
        call_id: call.campaign_call_id.to_string(),
        trunk: call.trunk.to_string(),
        called_number: call.called_number.to_string(),
        started_at_ms: call.started_at_ms,
        answered_at_ms: call.answered_at_ms,
        ended_at_ms: call.ended_at_ms,
        duration_secs: call.duration_secs,
    };
    let rated = rating::rate(&cdr, &rating_rules);
    let selected = rated.matched_rule.as_deref().and_then(|matched| {
        rules
            .iter()
            .find(|rule| format!("{}:{}", rule.trunk, rule.called_prefix) == matched)
    });
    let (rate_rule_id, rate_per_minute_micros, connection_fee_micros) = match selected {
        Some(rule) => (
            Some(rule.id.clone()),
            rule.rate_per_minute_micros,
            rule.connection_fee_micros,
        ),
        None => (None, 0, 0),
    };
    let now = now_ms();
    let record = BillingCdrRecord {
        tenant_id: call.tenant_id,
        id: cdr_id.clone(),
        campaign_id: call.campaign_id.to_string(),
        campaign_call_id: call.campaign_call_id.to_string(),
        source: call.source.to_string(),
        rustpbx_call_id: call.rustpbx_call_id.map(str::to_string),
        trunk: call.trunk.to_string(),
        called_number: call.called_number.to_string(),
        started_at_ms: call.started_at_ms,
        answered_at_ms: call.answered_at_ms,
        ended_at_ms: call.ended_at_ms,
        duration_secs: i64::try_from(call.duration_secs).unwrap_or(i64::MAX),
        billable_secs: i64::try_from(rated.billable_secs).unwrap_or(i64::MAX),
        rate_rule_id,
        rate_per_minute_micros,
        connection_fee_micros,
        amount_micros: rated.amount_micros,
        currency: rated.currency.clone(),
        status: "frozen".to_string(),
        created_at: now,
    };
    let inserted = sql_query(
        &state.pool,
        "INSERT INTO billing_cdr
         (tenant_id, id, campaign_id, campaign_call_id, source, rustpbx_call_id, trunk,
          called_number, started_at_ms, answered_at_ms, ended_at_ms, duration_secs,
          billable_secs, rate_rule_id, rate_per_minute_micros, connection_fee_micros,
          amount_micros, currency, status, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant_id, campaign_call_id) DO NOTHING",
    )
    .bind(record.tenant_id)
    .bind(&record.id)
    .bind(&record.campaign_id)
    .bind(&record.campaign_call_id)
    .bind(&record.source)
    .bind(&record.rustpbx_call_id)
    .bind(&record.trunk)
    .bind(&record.called_number)
    .bind(record.started_at_ms)
    .bind(record.answered_at_ms)
    .bind(record.ended_at_ms)
    .bind(record.duration_secs)
    .bind(record.billable_secs)
    .bind(&record.rate_rule_id)
    .bind(record.rate_per_minute_micros)
    .bind(record.connection_fee_micros)
    .bind(record.amount_micros)
    .bind(&record.currency)
    .bind(&record.status)
    .bind(record.created_at)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        let existing = sql_query_as::<BillingCdrRecord>(
            &state.pool,
            "SELECT tenant_id, id, campaign_id, campaign_call_id, source, rustpbx_call_id,
                    trunk, called_number, started_at_ms, answered_at_ms, ended_at_ms,
                    duration_secs, billable_secs, rate_rule_id, rate_per_minute_micros,
                    connection_fee_micros, amount_micros, currency, status, created_at
             FROM billing_cdr WHERE tenant_id = ? AND campaign_call_id = ?",
        )
        .bind(call.tenant_id)
        .bind(call.campaign_call_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(existing);
    }

    sql_query(
        &state.pool,
        "UPDATE billing_quota
         SET used_micros = used_micros + ?, updated_at = ?
         WHERE tenant_id = ?",
    )
    .bind(record.amount_micros)
    .bind(now)
    .bind(record.tenant_id)
    .execute(&mut *tx)
    .await?;

    if let Some(secret) = state.config.billing_webhook_secret.as_deref() {
        let outbox_id = Uuid::new_v4().to_string();
        let payload = json!({
            "event_id": outbox_id,
            "event_type": "cdr.frozen",
            "tenant_id": record.tenant_id,
            "occurred_at": now,
            "cdr": record,
        })
        .to_string();
        let envelope = SignedEnvelope::sign(&payload, secret);
        sql_query(
            &state.pool,
            "INSERT INTO billing_webhook_outbox
             (tenant_id, id, event_type, aggregate_id, payload_json, signature,
              status, attempts, next_attempt_at, last_error, created_at, updated_at, delivered_at)
             VALUES (?, ?, ?, ?, ?, ?, 'pending', 0, ?, NULL, ?, ?, NULL)
             ON CONFLICT (tenant_id, event_type, aggregate_id) DO NOTHING",
        )
        .bind(record.tenant_id)
        .bind(&outbox_id)
        .bind("cdr.frozen")
        .bind(&record.id)
        .bind(&envelope.payload)
        .bind(&envelope.signature)
        .bind(now)
        .bind(now)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }

    // Tenant-managed subscriptions: fan out one signed delivery per active
    // subscription that includes the `cdr.frozen` event type.
    let subscriptions = sql_query_as::<WebhookSubscriptionRecord>(
        &state.pool,
        "SELECT tenant_id, id, url, secret, event_types_json, active, created_at, updated_at
         FROM billing_webhook_subscription
         WHERE tenant_id = ? AND active = 1
         ORDER BY id ASC",
    )
    .bind(record.tenant_id)
    .fetch_all(&mut *tx)
    .await?;
    for subscription in &subscriptions {
        let event_types: Vec<String> =
            serde_json::from_str(&subscription.event_types_json).unwrap_or_default();
        if !event_types.iter().any(|event| event == "cdr.frozen") {
            continue;
        }
        let delivery_id = Uuid::new_v4().to_string();
        let payload = json!({
            "event_id": delivery_id,
            "event_type": "cdr.frozen",
            "tenant_id": record.tenant_id,
            "occurred_at": now,
            "cdr": record,
        })
        .to_string();
        let envelope = SignedEnvelope::sign(&payload, &subscription.secret);
        sql_query(
            &state.pool,
            "INSERT INTO billing_webhook_delivery
             (tenant_id, id, outbox_id, subscription_id, url, payload_json, signature,
              event_type, status, attempts, next_attempt_at, last_error, created_at, updated_at, delivered_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, 'cdr.frozen', 'pending', 0, ?, NULL, ?, ?, NULL)
             ON CONFLICT (tenant_id, outbox_id, subscription_id) DO NOTHING",
        )
        .bind(record.tenant_id)
        .bind(&delivery_id)
        .bind(&record.id)
        .bind(&subscription.id)
        .bind(&subscription.url)
        .bind(&envelope.payload)
        .bind(&envelope.signature)
        .bind(now)
        .bind(now)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(record)
}

fn retry_delay_secs(attempts: i64) -> i64 {
    let exponent = attempts.saturating_sub(1).clamp(0, 10) as u32;
    (5i64.saturating_mul(1i64 << exponent)).min(3600)
}

async fn deliver_outbox_row(state: &CampaignState, row: &OutboxRecord) -> ApiResult<bool> {
    let url =
        state.config.billing_webhook_url.as_deref().ok_or_else(|| {
            ApiError::Internal("billing webhook URL is not configured".to_string())
        })?;
    let envelope = SignedEnvelope {
        payload: row.payload_json.clone(),
        signature: row.signature.clone(),
    };
    let response = state
        .http_client
        .post(url)
        .timeout(Duration::from_secs(10))
        .header("x-rustpbx-event", &row.event_type)
        .header("x-rustpbx-delivery", &row.id)
        .header("x-rustpbx-signature", &row.signature)
        .json(&envelope)
        .send()
        .await;
    let now = now_ms();
    let attempts = row.attempts + 1;
    match response {
        Ok(response) if response.status().is_success() => {
            sql_query(
                &state.pool,
                "UPDATE billing_webhook_outbox
                 SET status = 'delivered', attempts = ?, next_attempt_at = ?,
                     last_error = NULL, updated_at = ?, delivered_at = ?
                 WHERE tenant_id = ? AND id = ?",
            )
            .bind(attempts)
            .bind(now)
            .bind(now)
            .bind(now)
            .bind(row.tenant_id)
            .bind(&row.id)
            .execute(&state.pool)
            .await?;
            Ok(true)
        }
        Ok(response) => {
            let message = format!("webhook returned HTTP {}", response.status());
            record_outbox_failure(state, row, attempts, &message, now).await?;
            Ok(false)
        }
        Err(error) => {
            record_outbox_failure(state, row, attempts, &error.to_string(), now).await?;
            Ok(false)
        }
    }
}

async fn record_outbox_failure(
    state: &CampaignState,
    row: &OutboxRecord,
    attempts: i64,
    message: &str,
    now: i64,
) -> ApiResult<()> {
    let max_attempts = i64::from(state.config.billing_webhook_max_attempts.max(1));
    let (status, next_attempt_at) = if attempts >= max_attempts {
        ("dead_letter", now)
    } else {
        ("pending", now + retry_delay_secs(attempts) * 1000)
    };
    let message: String = message.chars().take(500).collect();
    sql_query(
        &state.pool,
        "UPDATE billing_webhook_outbox
         SET status = ?, attempts = ?, next_attempt_at = ?, last_error = ?, updated_at = ?
         WHERE tenant_id = ? AND id = ?",
    )
    .bind(status)
    .bind(attempts)
    .bind(next_attempt_at)
    .bind(&message)
    .bind(now)
    .bind(row.tenant_id)
    .bind(&row.id)
    .execute(&state.pool)
    .await?;
    Ok(())
}

/// Deliver every due outbox row once. Returns `(delivered, failed)`.
pub async fn deliver_due_outbox(state: &CampaignState) -> ApiResult<(usize, usize)> {
    if state.config.billing_webhook_url.is_none() {
        return Ok((0, 0));
    }
    let now = now_ms();
    let rows = sql_query_as::<OutboxRecord>(
        &state.pool,
        "SELECT tenant_id, id, event_type, aggregate_id, payload_json, signature,
                status, attempts, next_attempt_at, last_error, created_at,
                updated_at, delivered_at
         FROM billing_webhook_outbox
         WHERE status = 'pending' AND next_attempt_at <= ?
         ORDER BY next_attempt_at ASC, created_at ASC, id ASC LIMIT 50",
    )
    .bind(now)
    .fetch_all(&state.pool)
    .await?;
    let mut delivered = 0usize;
    let mut failed = 0usize;
    for row in &rows {
        match deliver_outbox_row(state, row).await {
            Ok(true) => delivered += 1,
            Ok(false) => failed += 1,
            Err(error) => {
                warn!(%error, delivery_id = %row.id, "billing webhook delivery failed before request");
                failed += 1;
            }
        }
    }
    Ok((delivered, failed))
}

async fn record_delivery_failure(
    state: &CampaignState,
    row: &WebhookDeliveryRecord,
    attempts: i64,
    message: &str,
    now: i64,
) -> ApiResult<()> {
    let max_attempts = i64::from(state.config.billing_webhook_max_attempts.max(1));
    let (status, next_attempt_at) = if attempts >= max_attempts {
        ("dead_letter", now)
    } else {
        ("pending", now + retry_delay_secs(attempts) * 1000)
    };
    let message: String = message.chars().take(500).collect();
    sql_query(
        &state.pool,
        "UPDATE billing_webhook_delivery
         SET status = ?, attempts = ?, next_attempt_at = ?, last_error = ?, updated_at = ?
         WHERE tenant_id = ? AND id = ?",
    )
    .bind(status)
    .bind(attempts)
    .bind(next_attempt_at)
    .bind(&message)
    .bind(now)
    .bind(row.tenant_id)
    .bind(&row.id)
    .execute(&state.pool)
    .await?;
    Ok(())
}

async fn deliver_subscription_delivery_row(
    state: &CampaignState,
    row: &WebhookDeliveryRecord,
) -> ApiResult<bool> {
    let envelope = SignedEnvelope {
        payload: row.payload_json.clone(),
        signature: row.signature.clone(),
    };
    let response = state
        .http_client
        .post(&row.url)
        .timeout(Duration::from_secs(10))
        .header("x-rustpbx-event", &row.event_type)
        .header("x-rustpbx-delivery", &row.id)
        .header("x-rustpbx-signature", &row.signature)
        .json(&envelope)
        .send()
        .await;
    let now = now_ms();
    let attempts = row.attempts + 1;
    match response {
        Ok(response) if response.status().is_success() => {
            sql_query(
                &state.pool,
                "UPDATE billing_webhook_delivery
                 SET status = 'delivered', attempts = ?, next_attempt_at = ?,
                     last_error = NULL, updated_at = ?, delivered_at = ?
                 WHERE tenant_id = ? AND id = ?",
            )
            .bind(attempts)
            .bind(now)
            .bind(now)
            .bind(now)
            .bind(row.tenant_id)
            .bind(&row.id)
            .execute(&state.pool)
            .await?;
            Ok(true)
        }
        Ok(response) => {
            let message = format!("webhook returned HTTP {}", response.status());
            record_delivery_failure(state, row, attempts, &message, now).await?;
            Ok(false)
        }
        Err(error) => {
            record_delivery_failure(state, row, attempts, &error.to_string(), now).await?;
            Ok(false)
        }
    }
}

/// Deliver every due subscription webhook delivery once. Returns
/// `(delivered, failed)`.
pub async fn deliver_due_subscription_webhooks(
    state: &CampaignState,
) -> ApiResult<(usize, usize)> {
    let now = now_ms();
    let rows = sql_query_as::<WebhookDeliveryRecord>(
        &state.pool,
        "SELECT tenant_id, id, outbox_id, subscription_id, url, payload_json, signature,
                event_type, status, attempts, next_attempt_at, last_error, created_at,
                updated_at, delivered_at
         FROM billing_webhook_delivery
         WHERE status = 'pending' AND next_attempt_at <= ?
         ORDER BY next_attempt_at ASC, created_at ASC, id ASC LIMIT 50",
    )
    .bind(now)
    .fetch_all(&state.pool)
    .await?;
    let mut delivered = 0usize;
    let mut failed = 0usize;
    for row in &rows {
        match deliver_subscription_delivery_row(state, row).await {
            Ok(true) => delivered += 1,
            Ok(false) => failed += 1,
            Err(error) => {
                warn!(%error, delivery_id = %row.id, "subscription webhook delivery failed before request");
                failed += 1;
            }
        }
    }
    Ok((delivered, failed))
}

pub async fn run_webhook_worker(state: CampaignState) {
    let mut ticker = tokio::time::interval(Duration::from_secs(5));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await;
    loop {
        ticker.tick().await;
        if let Err(error) = state.ensure_migrated().await {
            warn!(%error, "billing webhook outbox schema not ready");
            continue;
        }
        if let Err(error) = deliver_due_outbox(&state).await {
            warn!(%error, "billing webhook outbox scan failed");
        }
        if let Err(error) = deliver_due_subscription_webhooks(&state).await {
            warn!(%error, "billing subscription webhook scan failed");
        }
    }
}

pub async fn retry_outbox(pool: &AnyPool, tenant_id: i64, id: &str) -> ApiResult<bool> {
    let now = now_ms();
    let result = sql_query(
        pool,
        "UPDATE billing_webhook_outbox
         SET status = 'pending', attempts = 0, next_attempt_at = ?, last_error = NULL,
             updated_at = ?, delivered_at = NULL
         WHERE tenant_id = ? AND id = ? AND status != 'delivered'",
    )
    .bind(now)
    .bind(now)
    .bind(tenant_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

// ---------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------

pub fn routes() -> Router<CampaignState> {
    Router::new()
        .route(
            "/billing/rate-rules",
            get(list_rate_rules_handler).post(create_rate_rule_handler),
        )
        .route("/billing/rate-rules/{id}", delete(delete_rate_rule_handler))
        .route(
            "/billing/quota",
            get(get_quota_handler).put(set_quota_handler),
        )
        .route("/billing/cdrs", get(list_cdrs_handler))
        .route("/billing/mediation/export", get(mediation_export_handler))
        .route("/billing/reports/usage", get(usage_report_handler))
        .route(
            "/billing/webhook-subscriptions",
            get(list_webhook_subscriptions_handler).post(create_webhook_subscription_handler),
        )
        .route(
            "/billing/webhook-subscriptions/{id}",
            axum::routing::patch(update_webhook_subscription_handler)
                .delete(delete_webhook_subscription_handler),
        )
        .route("/billing/webhook-deliveries", get(list_webhook_deliveries_handler))
        .route(
            "/billing/webhook-deliveries/{id}/retry",
            post(retry_webhook_delivery_handler),
        )
        .route("/billing/outbox", get(list_outbox_handler))
        .route("/billing/outbox/{id}/retry", post(retry_outbox_handler))
}

async fn list_rate_rules_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
) -> ApiResult<Json<Value>> {
    state.ensure_migrated().await?;
    let rules = list_rate_rules(&state.pool, tenant.0).await?;
    Ok(Json(json!({ "rate_rules": rules })))
}

async fn create_rate_rule_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
    JsonBody(req): JsonBody<RateRuleRequest>,
) -> ApiResult<Response> {
    state.ensure_migrated().await?;
    let rule = req.validated()?;
    let record = insert_rate_rule(&state.pool, tenant.0, &rule).await?;
    Ok((StatusCode::CREATED, Json(record)).into_response())
}

async fn delete_rate_rule_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    state.ensure_migrated().await?;
    if delete_rate_rule(&state.pool, tenant.0, &id).await? {
        Ok(Json(json!({ "deleted": true })).into_response())
    } else {
        Err(ApiError::NotFound)
    }
}

async fn get_quota_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
) -> ApiResult<Json<Value>> {
    state.ensure_migrated().await?;
    let quota = get_quota(&state.pool, tenant.0).await?;
    Ok(Json(json!({
        "quota": quota,
        "unlimited": quota.is_none(),
    })))
}

async fn set_quota_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
    JsonBody(req): JsonBody<QuotaRequest>,
) -> ApiResult<Json<QuotaRecord>> {
    state.ensure_migrated().await?;
    let currency = req.currency.trim().to_string();
    let record = set_quota(&state.pool, tenant.0, req.limit_micros, &currency).await?;
    Ok(Json(record))
}

#[derive(Debug, Deserialize)]
pub struct CdrQuery {
    #[serde(default)]
    pub campaign_id: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct UsageReportQuery {
    #[serde(default)]
    pub from_ms: Option<i64>,
    #[serde(default)]
    pub to_ms: Option<i64>,
    #[serde(default)]
    pub group_by: Option<String>,
}

async fn usage_report_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Query(query): Query<UsageReportQuery>,
) -> ApiResult<Json<Value>> {
    state.ensure_migrated().await?;
    let now = now_ms();
    let to_ms = query.to_ms.unwrap_or(now);
    let from_ms = query
        .from_ms
        .unwrap_or_else(|| to_ms.saturating_sub(30 * 86_400_000));
    if from_ms > to_ms {
        return Err(ApiError::BadRequest(
            "from_ms must be less than or equal to to_ms".to_string(),
        ));
    }
    let group_by = query.group_by.as_deref().unwrap_or("trunk");
    let report = usage_report(&state.pool, tenant.0, from_ms, to_ms, group_by).await?;
    Ok(Json(report))
}

#[derive(Debug, Deserialize)]
pub struct MediationExportQuery {
    #[serde(default)]
    pub campaign_id: Option<String>,
    #[serde(default)]
    pub from_ms: Option<i64>,
    #[serde(default)]
    pub to_ms: Option<i64>,
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub format: Option<String>,
}

async fn mediation_export_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Query(query): Query<MediationExportQuery>,
) -> ApiResult<Response> {
    state.ensure_migrated().await?;
    if let (Some(from_ms), Some(to_ms)) = (query.from_ms, query.to_ms)
        && from_ms > to_ms
    {
        return Err(ApiError::BadRequest(
            "from_ms must be less than or equal to to_ms".to_string(),
        ));
    }
    let format = query.format.as_deref().unwrap_or("csv");
    if !matches!(format, "csv" | "json") {
        return Err(ApiError::BadRequest(format!(
            "unsupported format `{format}`; expected csv or json"
        )));
    }
    let rows = list_cdrs_filtered(
        &state.pool,
        tenant.0,
        query.campaign_id.as_deref(),
        query.from_ms,
        query.to_ms,
        query.limit.unwrap_or(1000),
    )
    .await?;
    if format == "json" {
        return Ok(Json(json!({ "cdrs": rows })).into_response());
    }
    let body = cdrs_to_csv(&rows);
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"billing-cdrs.csv\"",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response())
}

async fn list_webhook_subscriptions_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
) -> ApiResult<Json<Value>> {
    state.ensure_migrated().await?;
    let rows = list_webhook_subscriptions(&state.pool, tenant.0).await?;
    let views: Vec<WebhookSubscriptionView> = rows.iter().map(Into::into).collect();
    Ok(Json(json!({ "subscriptions": views })))
}

async fn create_webhook_subscription_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
    JsonBody(req): JsonBody<WebhookSubscriptionRequest>,
) -> ApiResult<Response> {
    state.ensure_migrated().await?;
    let record = create_webhook_subscription(
        &state.pool,
        tenant.0,
        &req.url,
        &req.secret,
        &req.event_types,
        req.active,
    )
    .await?;
    let view = WebhookSubscriptionView::from(&record);
    Ok((StatusCode::CREATED, Json(view)).into_response())
}

async fn update_webhook_subscription_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
    JsonBody(patch): JsonBody<WebhookSubscriptionPatch>,
) -> ApiResult<Response> {
    state.ensure_migrated().await?;
    let record = update_webhook_subscription(&state.pool, tenant.0, &id, &patch)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(WebhookSubscriptionView::from(&record)).into_response())
}

async fn delete_webhook_subscription_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    state.ensure_migrated().await?;
    if delete_webhook_subscription(&state.pool, tenant.0, &id).await? {
        Ok(Json(json!({ "deleted": true })).into_response())
    } else {
        Err(ApiError::NotFound)
    }
}

#[derive(Debug, Deserialize)]
pub struct WebhookDeliveryQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub subscription_id: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

async fn list_webhook_deliveries_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Query(query): Query<WebhookDeliveryQuery>,
) -> ApiResult<Json<Value>> {
    state.ensure_migrated().await?;
    if let Some(status) = query.status.as_deref()
        && !matches!(status, "pending" | "delivered" | "dead_letter")
    {
        return Err(ApiError::BadRequest(
            "status must be pending, delivered or dead_letter".to_string(),
        ));
    }
    let rows = list_webhook_deliveries(
        &state.pool,
        tenant.0,
        query.status.as_deref(),
        query.subscription_id.as_deref(),
        query.limit.unwrap_or(100),
    )
    .await?;
    Ok(Json(json!({ "deliveries": rows })))
}

async fn retry_webhook_delivery_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    state.ensure_migrated().await?;
    if retry_webhook_delivery(&state.pool, tenant.0, &id).await? {
        Ok(Json(json!({ "retried": true })).into_response())
    } else {
        Err(ApiError::NotFound)
    }
}

async fn list_cdrs_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Query(query): Query<CdrQuery>,
) -> ApiResult<Json<Value>> {
    state.ensure_migrated().await?;
    let rows = list_cdrs(
        &state.pool,
        tenant.0,
        query.campaign_id.as_deref(),
        query.limit.unwrap_or(100),
    )
    .await?;
    Ok(Json(json!({ "cdrs": rows })))
}

#[derive(Debug, Deserialize)]
pub struct OutboxQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

async fn list_outbox_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Query(query): Query<OutboxQuery>,
) -> ApiResult<Json<Value>> {
    state.ensure_migrated().await?;
    if let Some(status) = query.status.as_deref()
        && !matches!(status, "pending" | "delivered" | "dead_letter")
    {
        return Err(ApiError::BadRequest(
            "status must be pending, delivered or dead_letter".to_string(),
        ));
    }
    let rows = list_outbox(
        &state.pool,
        tenant.0,
        query.status.as_deref(),
        query.limit.unwrap_or(100),
    )
    .await?;
    Ok(Json(json!({ "outbox": rows })))
}

async fn retry_outbox_handler(
    State(state): State<CampaignState>,
    tenant: Tenant,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    state.ensure_migrated().await?;
    if retry_outbox(&state.pool, tenant.0, &id).await? {
        Ok(Json(json!({ "retried": true })).into_response())
    } else {
        Err(ApiError::NotFound)
    }
}
