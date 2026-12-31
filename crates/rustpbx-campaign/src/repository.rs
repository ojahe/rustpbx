use crate::{
    error::ApiResult,
    models::{
        Campaign, CampaignCall, CampaignEvent, CampaignTarget, Flow, FlowVersion, Script,
        ScriptVersion,
    },
};
use rustpbx_tenant::any_sql::{query as sql_query, query_as as sql_query_as};
use sqlx::{AnyPool, Row};

pub async fn insert_script(
    pool: &AnyPool,
    tenant_id: i64,
    script: &Script,
    version: &ScriptVersion,
) -> ApiResult<()> {
    let mut tx = pool.begin().await?;
    sql_query(
        &pool,
        "INSERT INTO campaign_script
         (tenant_id, id, name, description, status, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant_id)
    .bind(&script.id)
    .bind(&script.name)
    .bind(&script.description)
    .bind(&script.status)
    .bind(script.created_at)
    .bind(script.updated_at)
    .execute(&mut *tx)
    .await?;
    sql_query(
        &pool,
        "INSERT INTO campaign_script_version
         (tenant_id, id, script_id, version, source_tenant_id, source_version_id,
          content_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant_id)
    .bind(&version.id)
    .bind(&version.script_id)
    .bind(version.version)
    .bind(version.source_tenant_id)
    .bind(&version.source_version_id)
    .bind(&version.content_json)
    .bind(version.created_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn list_scripts(pool: &AnyPool, tenant_id: i64) -> ApiResult<Vec<Script>> {
    Ok(sql_query_as::<Script>(
        &pool,
        "SELECT tenant_id, id, name, description, status, created_at, updated_at
         FROM campaign_script WHERE tenant_id = ? ORDER BY created_at DESC, id",
    )
    .bind(tenant_id)
    .fetch_all(pool)
    .await?)
}

pub async fn get_script(
    pool: &AnyPool,
    tenant_id: i64,
    script_id: &str,
) -> ApiResult<Option<Script>> {
    Ok(sql_query_as::<Script>(
        &pool,
        "SELECT tenant_id, id, name, description, status, created_at, updated_at
         FROM campaign_script WHERE tenant_id = ? AND id = ?",
    )
    .bind(tenant_id)
    .bind(script_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn insert_script_version(
    pool: &AnyPool,
    tenant_id: i64,
    version: &ScriptVersion,
) -> ApiResult<()> {
    sql_query(
        &pool,
        "INSERT INTO campaign_script_version
         (tenant_id, id, script_id, version, source_tenant_id, source_version_id,
          content_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant_id)
    .bind(&version.id)
    .bind(&version.script_id)
    .bind(version.version)
    .bind(version.source_tenant_id)
    .bind(&version.source_version_id)
    .bind(&version.content_json)
    .bind(version.created_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_script_versions(
    pool: &AnyPool,
    tenant_id: i64,
    script_id: &str,
) -> ApiResult<Vec<ScriptVersion>> {
    Ok(sql_query_as::<ScriptVersion>(
        &pool,
        "SELECT tenant_id, id, script_id, version, source_tenant_id, source_version_id,
                content_json, created_at
         FROM campaign_script_version
         WHERE tenant_id = ? AND script_id = ?
         ORDER BY version ASC",
    )
    .bind(tenant_id)
    .bind(script_id)
    .fetch_all(pool)
    .await?)
}

pub async fn get_script_version(
    pool: &AnyPool,
    tenant_id: i64,
    script_id: &str,
    version: i64,
) -> ApiResult<Option<ScriptVersion>> {
    Ok(sql_query_as::<ScriptVersion>(
        &pool,
        "SELECT tenant_id, id, script_id, version, source_tenant_id, source_version_id,
                content_json, created_at
         FROM campaign_script_version
         WHERE tenant_id = ? AND script_id = ? AND version = ?",
    )
    .bind(tenant_id)
    .bind(script_id)
    .bind(version)
    .fetch_optional(pool)
    .await?)
}

pub async fn latest_script_version(
    pool: &AnyPool,
    tenant_id: i64,
    script_id: &str,
) -> ApiResult<Option<ScriptVersion>> {
    Ok(sql_query_as::<ScriptVersion>(
        &pool,
        "SELECT tenant_id, id, script_id, version, source_tenant_id, source_version_id,
                content_json, created_at
         FROM campaign_script_version
         WHERE tenant_id = ? AND script_id = ?
         ORDER BY version DESC LIMIT 1",
    )
    .bind(tenant_id)
    .bind(script_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn next_script_version(
    pool: &AnyPool,
    tenant_id: i64,
    script_id: &str,
) -> ApiResult<i64> {
    let row = sql_query(
        &pool,
        "SELECT COALESCE(MAX(version), 0) + 1 AS next_version
         FROM campaign_script_version WHERE tenant_id = ? AND script_id = ?",
    )
    .bind(tenant_id)
    .bind(script_id)
    .fetch_one(pool)
    .await?;
    Ok(row.get::<i64, _>("next_version"))
}

pub async fn insert_flow(
    pool: &AnyPool,
    tenant_id: i64,
    flow: &Flow,
    version: &FlowVersion,
) -> ApiResult<()> {
    let mut tx = pool.begin().await?;
    sql_query(
        &pool,
        "INSERT INTO campaign_flow
         (tenant_id, id, name, description, status, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant_id)
    .bind(&flow.id)
    .bind(&flow.name)
    .bind(&flow.description)
    .bind(&flow.status)
    .bind(flow.created_at)
    .bind(flow.updated_at)
    .execute(&mut *tx)
    .await?;
    sql_query(
        &pool,
        "INSERT INTO campaign_flow_version
         (tenant_id, id, flow_id, version, source_tenant_id, source_version_id,
          content_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant_id)
    .bind(&version.id)
    .bind(&version.flow_id)
    .bind(version.version)
    .bind(version.source_tenant_id)
    .bind(&version.source_version_id)
    .bind(&version.content_json)
    .bind(version.created_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn list_flows(pool: &AnyPool, tenant_id: i64) -> ApiResult<Vec<Flow>> {
    Ok(sql_query_as::<Flow>(
        &pool,
        "SELECT tenant_id, id, name, description, status, created_at, updated_at
         FROM campaign_flow WHERE tenant_id = ? ORDER BY created_at DESC, id",
    )
    .bind(tenant_id)
    .fetch_all(pool)
    .await?)
}

pub async fn get_flow(pool: &AnyPool, tenant_id: i64, flow_id: &str) -> ApiResult<Option<Flow>> {
    Ok(sql_query_as::<Flow>(
        &pool,
        "SELECT tenant_id, id, name, description, status, created_at, updated_at
         FROM campaign_flow WHERE tenant_id = ? AND id = ?",
    )
    .bind(tenant_id)
    .bind(flow_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn insert_flow_version(
    pool: &AnyPool,
    tenant_id: i64,
    version: &FlowVersion,
) -> ApiResult<()> {
    sql_query(
        &pool,
        "INSERT INTO campaign_flow_version
         (tenant_id, id, flow_id, version, source_tenant_id, source_version_id,
          content_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant_id)
    .bind(&version.id)
    .bind(&version.flow_id)
    .bind(version.version)
    .bind(version.source_tenant_id)
    .bind(&version.source_version_id)
    .bind(&version.content_json)
    .bind(version.created_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_flow_versions(
    pool: &AnyPool,
    tenant_id: i64,
    flow_id: &str,
) -> ApiResult<Vec<FlowVersion>> {
    Ok(sql_query_as::<FlowVersion>(
        &pool,
        "SELECT tenant_id, id, flow_id, version, source_tenant_id, source_version_id,
                content_json, created_at
         FROM campaign_flow_version
         WHERE tenant_id = ? AND flow_id = ?
         ORDER BY version ASC",
    )
    .bind(tenant_id)
    .bind(flow_id)
    .fetch_all(pool)
    .await?)
}

pub async fn get_flow_version(
    pool: &AnyPool,
    tenant_id: i64,
    flow_id: &str,
    version: i64,
) -> ApiResult<Option<FlowVersion>> {
    Ok(sql_query_as::<FlowVersion>(
        &pool,
        "SELECT tenant_id, id, flow_id, version, source_tenant_id, source_version_id,
                content_json, created_at
         FROM campaign_flow_version
         WHERE tenant_id = ? AND flow_id = ? AND version = ?",
    )
    .bind(tenant_id)
    .bind(flow_id)
    .bind(version)
    .fetch_optional(pool)
    .await?)
}

pub async fn latest_flow_version(
    pool: &AnyPool,
    tenant_id: i64,
    flow_id: &str,
) -> ApiResult<Option<FlowVersion>> {
    Ok(sql_query_as::<FlowVersion>(
        &pool,
        "SELECT tenant_id, id, flow_id, version, source_tenant_id, source_version_id,
                content_json, created_at
         FROM campaign_flow_version
         WHERE tenant_id = ? AND flow_id = ?
         ORDER BY version DESC LIMIT 1",
    )
    .bind(tenant_id)
    .bind(flow_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn next_flow_version(pool: &AnyPool, tenant_id: i64, flow_id: &str) -> ApiResult<i64> {
    let row = sql_query(
        &pool,
        "SELECT COALESCE(MAX(version), 0) + 1 AS next_version
         FROM campaign_flow_version WHERE tenant_id = ? AND flow_id = ?",
    )
    .bind(tenant_id)
    .bind(flow_id)
    .fetch_one(pool)
    .await?;
    Ok(row.get::<i64, _>("next_version"))
}

pub async fn insert_campaign(pool: &AnyPool, campaign: &Campaign) -> ApiResult<()> {
    sql_query(&pool, 
        "INSERT INTO campaign
         (tenant_id, id, name, script_version_id, flow_version_id, status, caller_id,
          trunk, ring_timeout_secs, max_concurrent, max_attempts, retry_delay_secs,
          call_window_json, consent_notice, max_calls_per_minute, contact_cooldown_secs,
          variant_b_script_version_id, variant_b_flow_version_id, variant_b_weight,
          retention_days, dial_mode, predictive_max_factor, pacing_window_secs,
          abandon_window_secs, max_abandon_rate_pct, amd_enabled, voicemail_drop,
          summary_enabled, qa_rules_json, recording_retention_days, start_at, ended_at,
          created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(campaign.tenant_id)
    .bind(&campaign.id)
    .bind(&campaign.name)
    .bind(&campaign.script_version_id)
    .bind(&campaign.flow_version_id)
    .bind(&campaign.status)
    .bind(&campaign.caller_id)
    .bind(&campaign.trunk)
    .bind(campaign.ring_timeout_secs)
    .bind(campaign.max_concurrent)
    .bind(campaign.max_attempts)
    .bind(campaign.retry_delay_secs)
    .bind(&campaign.call_window_json)
    .bind(&campaign.consent_notice)
    .bind(campaign.max_calls_per_minute)
    .bind(campaign.contact_cooldown_secs)
    .bind(&campaign.variant_b_script_version_id)
    .bind(&campaign.variant_b_flow_version_id)
    .bind(campaign.variant_b_weight)
    .bind(campaign.retention_days)
    .bind(&campaign.dial_mode)
    .bind(campaign.predictive_max_factor)
    .bind(campaign.pacing_window_secs)
    .bind(campaign.abandon_window_secs)
    .bind(campaign.max_abandon_rate_pct)
    .bind(campaign.amd_enabled)
    .bind(&campaign.voicemail_drop)
    .bind(campaign.summary_enabled)
    .bind(&campaign.qa_rules_json)
    .bind(campaign.recording_retention_days)
    .bind(campaign.start_at)
    .bind(campaign.ended_at)
    .bind(campaign.created_at)
    .bind(campaign.updated_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn get_campaign(pool: &AnyPool, tenant_id: i64, id: &str) -> ApiResult<Option<Campaign>> {
    Ok(sql_query_as::<Campaign>(
        &pool,
        "SELECT tenant_id, id, name, script_version_id, flow_version_id, status, caller_id,
                trunk, ring_timeout_secs, max_concurrent, max_attempts, retry_delay_secs,
                call_window_json, consent_notice, max_calls_per_minute, contact_cooldown_secs,
                variant_b_script_version_id, variant_b_flow_version_id, variant_b_weight,
                retention_days, dial_mode, predictive_max_factor, pacing_window_secs,
                abandon_window_secs, max_abandon_rate_pct, amd_enabled, voicemail_drop,
                summary_enabled, qa_rules_json, recording_retention_days, start_at, ended_at,
                created_at, updated_at
         FROM campaign WHERE tenant_id = ? AND id = ?",
    )
    .bind(tenant_id)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn list_campaigns(pool: &AnyPool, tenant_id: i64) -> ApiResult<Vec<Campaign>> {
    Ok(sql_query_as::<Campaign>(
        &pool,
        "SELECT tenant_id, id, name, script_version_id, flow_version_id, status, caller_id,
                trunk, ring_timeout_secs, max_concurrent, max_attempts, retry_delay_secs,
                call_window_json, consent_notice, max_calls_per_minute, contact_cooldown_secs,
                variant_b_script_version_id, variant_b_flow_version_id, variant_b_weight,
                retention_days, dial_mode, predictive_max_factor, pacing_window_secs,
                abandon_window_secs, max_abandon_rate_pct, amd_enabled, voicemail_drop,
                summary_enabled, qa_rules_json, recording_retention_days, start_at, ended_at,
                created_at, updated_at
         FROM campaign WHERE tenant_id = ? ORDER BY created_at DESC, id",
    )
    .bind(tenant_id)
    .fetch_all(pool)
    .await?)
}

pub async fn set_campaign_status(
    pool: &AnyPool,
    tenant_id: i64,
    id: &str,
    status: &str,
    start_at: Option<i64>,
    ended_at: Option<i64>,
) -> ApiResult<()> {
    sql_query(
        &pool,
        "UPDATE campaign
         SET status = ?, start_at = COALESCE(?, start_at),
             ended_at = COALESCE(?, ended_at), updated_at = ?
         WHERE tenant_id = ? AND id = ?",
    )
    .bind(status)
    .bind(start_at)
    .bind(ended_at)
    .bind(crate::models::now_ms())
    .bind(tenant_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn insert_targets(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    targets: &[crate::models::TargetInput],
) -> ApiResult<usize> {
    let mut tx = pool.begin().await?;
    let now = crate::models::now_ms();
    let mut inserted = 0usize;
    for target in targets {
        let phone = crate::models::normalize_phone(&target.phone);
        let vars_json = serde_json::to_string(&target.vars).unwrap_or_else(|_| "{}".to_string());
        let result = sql_query(
            &pool,
            "INSERT INTO campaign_target
             (tenant_id, id, campaign_id, phone, display_name, vars_json, status,
              attempts, last_error, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, 'pending', 0, NULL, ?, ?)
             ON CONFLICT (tenant_id, campaign_id, phone) DO NOTHING",
        )
        .bind(tenant_id)
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(campaign_id)
        .bind(&phone)
        .bind(&target.display_name)
        .bind(vars_json)
        .bind(now)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        inserted += result.rows_affected() as usize;
    }
    tx.commit().await?;
    Ok(inserted)
}

pub async fn list_targets(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
) -> ApiResult<Vec<CampaignTarget>> {
    Ok(sql_query_as::<CampaignTarget>(
        &pool,
        "SELECT tenant_id, id, campaign_id, phone, display_name, vars_json, status,
                attempts, next_attempt_at, last_error, created_at, updated_at
         FROM campaign_target WHERE tenant_id = ? AND campaign_id = ?
         ORDER BY created_at ASC, id",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_all(pool)
    .await?)
}

pub async fn claim_next_target(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
) -> ApiResult<Option<CampaignTarget>> {
    claim_next_target_with_cooldown(pool, tenant_id, campaign_id, 0).await
}

/// Claim the next eligible pending target. Before dialing, applied gates are:
/// 1. retry backoff (`next_attempt_at`),
/// 2. tenant-wide frequency cap: `contact_cooldown_ms` since any call to the
///    same phone across all campaigns (deferred, not suppressed),
/// 3. DNC suppression (permanent).
pub async fn claim_next_target_with_cooldown(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    contact_cooldown_ms: i64,
) -> ApiResult<Option<CampaignTarget>> {
    loop {
        let now = crate::models::now_ms();
        let target = sql_query_as::<CampaignTarget>(
            &pool,
            "SELECT tenant_id, id, campaign_id, phone, display_name, vars_json, status,
                    attempts, next_attempt_at, last_error, created_at, updated_at
             FROM campaign_target
             WHERE tenant_id = ? AND campaign_id = ? AND status = 'pending'
               AND (next_attempt_at IS NULL OR next_attempt_at <= ?)
             ORDER BY created_at ASC, id LIMIT 1",
        )
        .bind(tenant_id)
        .bind(campaign_id)
        .bind(now)
        .fetch_optional(pool)
        .await?;
        let Some(target) = target else {
            return Ok(None);
        };

        // Frequency cap: defer the target when the same phone was dialed
        // recently by any campaign of this tenant.
        if contact_cooldown_ms > 0 {
            let recent = sql_query(
                &pool,
                "SELECT 1 AS hit FROM campaign_call
                 WHERE tenant_id = ? AND callee = ? AND created_at > ?
                 LIMIT 1",
            )
            .bind(tenant_id)
            .bind(&target.phone)
            .bind(now - contact_cooldown_ms)
            .fetch_optional(pool)
            .await?;
            if recent.is_some() {
                sql_query(
                    &pool,
                    "UPDATE campaign_target
                     SET next_attempt_at = ?, last_error = 'contact_cooldown', updated_at = ?
                     WHERE tenant_id = ? AND id = ? AND status = 'pending'",
                )
                .bind(now + contact_cooldown_ms)
                .bind(now)
                .bind(tenant_id)
                .bind(&target.id)
                .execute(pool)
                .await?;
                continue;
            }
        }

        // Compliance gate: a phone on the tenant DNC list is never dialed; the
        // target is suppressed instead of being retried later.
        if is_dnc(pool, tenant_id, &target.phone, now).await? {
            sql_query(
                &pool,
                "UPDATE campaign_target
                 SET status = 'suppressed', last_error = 'dnc', updated_at = ?
                 WHERE tenant_id = ? AND id = ? AND status = 'pending'",
            )
            .bind(now)
            .bind(tenant_id)
            .bind(&target.id)
            .execute(pool)
            .await?;
            continue;
        }

        let result = sql_query(
            &pool,
            "UPDATE campaign_target
             SET status = 'calling', attempts = attempts + 1, updated_at = ?
             WHERE tenant_id = ? AND id = ? AND status = 'pending'",
        )
        .bind(now)
        .bind(tenant_id)
        .bind(&target.id)
        .execute(pool)
        .await?;
        if result.rows_affected() == 0 {
            continue;
        }
        return Ok(Some(target));
    }
}

/// Return a claimed target to the pending queue without consuming an attempt
/// (used when a pre-dial gate such as quota reservation rejects the call).
pub async fn release_claimed_target(
    pool: &AnyPool,
    tenant_id: i64,
    id: &str,
    reason: &str,
) -> ApiResult<()> {
    sql_query(
        pool,
        "UPDATE campaign_target
         SET status = 'pending',
             attempts = CASE WHEN attempts > 0 THEN attempts - 1 ELSE 0 END,
             last_error = ?,
             next_attempt_at = NULL,
             updated_at = ?
         WHERE tenant_id = ? AND id = ? AND status = 'calling'",
    )
    .bind(reason)
    .bind(crate::models::now_ms())
    .bind(tenant_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Put a failed target back into the queue after `next_attempt_at`. The
/// `attempts` counter is not reset; it was incremented when the target was
/// claimed.
pub async fn set_target_retry(
    pool: &AnyPool,
    tenant_id: i64,
    id: &str,
    error: Option<&str>,
    next_attempt_at: i64,
) -> ApiResult<()> {
    sql_query(
        &pool,
        "UPDATE campaign_target
         SET status = 'pending', last_error = ?, next_attempt_at = ?, updated_at = ?
         WHERE tenant_id = ? AND id = ? AND status <> 'machine'",
    )
    .bind(error)
    .bind(next_attempt_at)
    .bind(crate::models::now_ms())
    .bind(tenant_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Insert or refresh a tenant-wide Do Not Call entry.
pub async fn upsert_dnc(
    pool: &AnyPool,
    tenant_id: i64,
    phone: &str,
    reason: &str,
    expires_at: Option<i64>,
) -> ApiResult<()> {
    sql_query(
        &pool,
        "INSERT INTO campaign_dnc (tenant_id, phone, reason, expires_at, created_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (tenant_id, phone) DO UPDATE SET
             reason = excluded.reason,
             expires_at = excluded.expires_at,
             created_at = excluded.created_at",
    )
    .bind(tenant_id)
    .bind(phone)
    .bind(reason)
    .bind(expires_at)
    .bind(crate::models::now_ms())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_dnc(pool: &AnyPool, tenant_id: i64) -> ApiResult<Vec<crate::models::DncEntry>> {
    Ok(sql_query_as::<crate::models::DncEntry>(
        &pool,
        "SELECT tenant_id, phone, reason, expires_at, created_at
         FROM campaign_dnc WHERE tenant_id = ? ORDER BY created_at DESC, phone",
    )
    .bind(tenant_id)
    .fetch_all(pool)
    .await?)
}

pub async fn delete_dnc(pool: &AnyPool, tenant_id: i64, phone: &str) -> ApiResult<bool> {
    let result = sql_query(
        &pool,
        "DELETE FROM campaign_dnc WHERE tenant_id = ? AND phone = ?",
    )
    .bind(tenant_id)
    .bind(phone)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn is_dnc(pool: &AnyPool, tenant_id: i64, phone: &str, now: i64) -> ApiResult<bool> {
    let row = sql_query(
        &pool,
        "SELECT 1 AS hit FROM campaign_dnc
         WHERE tenant_id = ? AND phone = ? AND (expires_at IS NULL OR expires_at > ?)",
    )
    .bind(tenant_id)
    .bind(phone)
    .bind(now)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

/// Aggregate campaign outcome metrics (targets/calls by status, answer rate,
/// average talk time, attempts used). Computed from the durable tables so the
/// numbers are always consistent with the call/event log.
pub async fn campaign_stats(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
) -> ApiResult<serde_json::Value> {
    use std::collections::BTreeMap;

    let target_rows = sql_query(
        &pool,
        "SELECT status, COUNT(*) AS count FROM campaign_target
         WHERE tenant_id = ? AND campaign_id = ? GROUP BY status",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_all(pool)
    .await?;
    let mut targets_by_status: BTreeMap<String, i64> = BTreeMap::new();
    let mut total_targets = 0i64;
    for row in target_rows {
        let count: i64 = row.get("count");
        total_targets += count;
        targets_by_status.insert(row.get("status"), count);
    }

    let call_rows = sql_query(
        &pool,
        "SELECT status, COUNT(*) AS count FROM campaign_call
         WHERE tenant_id = ? AND campaign_id = ? GROUP BY status",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_all(pool)
    .await?;
    let mut calls_by_status: BTreeMap<String, i64> = BTreeMap::new();
    let mut total_calls = 0i64;
    for row in call_rows {
        let count: i64 = row.get("count");
        total_calls += count;
        calls_by_status.insert(row.get("status"), count);
    }

    let aggregate = sql_query(
        &pool,
        "SELECT CAST(COALESCE(SUM(attempts), 0) AS BIGINT) AS attempts FROM campaign_target
         WHERE tenant_id = ? AND campaign_id = ?",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_one(pool)
    .await?;
    let attempts: i64 = aggregate.get("attempts");

    let talk = sql_query(
        &pool,
        "SELECT COUNT(CASE WHEN answered_at IS NOT NULL THEN 1 END) AS answered_calls,
                COUNT(CASE WHEN abandoned = 1 THEN 1 END) AS abandoned_calls,
                COUNT(CASE WHEN amd_result = 'machine' THEN 1 END) AS machine_calls,
                CAST(AVG(CASE WHEN answered_at IS NOT NULL AND ended_at IS NOT NULL
                              THEN ended_at - answered_at END) AS DOUBLE PRECISION) AS avg_talk_ms
         FROM campaign_call WHERE tenant_id = ? AND campaign_id = ?",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_one(pool)
    .await?;
    let answered_calls: i64 = talk.get("answered_calls");
    let abandoned_calls: i64 = talk.get("abandoned_calls");
    let machine_calls: i64 = talk.get("machine_calls");
    let avg_talk_ms: Option<f64> = talk.get("avg_talk_ms");
    let answer_rate = if total_calls > 0 {
        answered_calls as f64 / total_calls as f64
    } else {
        0.0
    };
    let abandon_rate = if answered_calls > 0 {
        abandoned_calls as f64 / answered_calls as f64
    } else {
        0.0
    };
    // List penetration: how many calls were needed per answered contact.
    let list_penetration = if answered_calls > 0 {
        total_calls as f64 / answered_calls as f64
    } else {
        0.0
    };

    let deferred_row = sql_query(
        &pool,
        "SELECT COUNT(CASE WHEN last_error = 'contact_cooldown' THEN 1 END) AS cooldown_deferred,
                COUNT(CASE WHEN next_attempt_at IS NOT NULL AND next_attempt_at > ? THEN 1 END)
                    AS retry_deferred
         FROM campaign_target WHERE tenant_id = ? AND campaign_id = ?",
    )
    .bind(crate::models::now_ms())
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_one(pool)
    .await?;
    let cooldown_deferred_targets: i64 = deferred_row.get("cooldown_deferred");
    let retry_deferred_targets: i64 = deferred_row.get("retry_deferred");

    let arm_rows = sql_query(
        &pool,
        "SELECT arm, COUNT(*) AS calls,
                COUNT(CASE WHEN answered_at IS NOT NULL THEN 1 END) AS answered
         FROM campaign_call WHERE tenant_id = ? AND campaign_id = ?
         GROUP BY arm ORDER BY arm",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_all(pool)
    .await?;
    let mut arms = serde_json::Map::new();
    for row in arm_rows {
        let arm: String = row.get("arm");
        let calls: i64 = row.get("calls");
        let answered: i64 = row.get("answered");
        let rate = if calls > 0 {
            answered as f64 / calls as f64
        } else {
            0.0
        };
        arms.insert(
            arm,
            serde_json::json!({ "calls": calls, "answered": answered, "answer_rate": rate }),
        );
    }

    Ok(serde_json::json!({
        "campaign_id": campaign_id,
        "total_targets": total_targets,
        "targets_by_status": targets_by_status,
        "total_attempts": attempts,
        "total_calls": total_calls,
        "calls_by_status": calls_by_status,
        "answered_calls": answered_calls,
        "answer_rate": answer_rate,
        "abandoned_calls": abandoned_calls,
        "abandon_rate": abandon_rate,
        "machine_calls": machine_calls,
        "list_penetration": list_penetration,
        "cooldown_deferred_targets": cooldown_deferred_targets,
        "retry_deferred_targets": retry_deferred_targets,
        "avg_talk_ms": avg_talk_ms,
        "arms": arms,
    }))
}

/// Delete call records/events/summaries/recordings older than each campaign's
/// `retention_days`. Returns the number of purged call rows. Campaigns with
/// `retention_days = 0` are untouched.
pub async fn purge_expired_calls(pool: &AnyPool, now: i64) -> ApiResult<u64> {
    let campaigns = sql_query(
        &pool,
        "SELECT tenant_id, id, retention_days FROM campaign WHERE retention_days > 0",
    )
    .fetch_all(pool)
    .await?;
    let mut purged = 0u64;
    for row in campaigns {
        let tenant_id: i64 = row.get("tenant_id");
        let campaign_id: String = row.get("id");
        let retention_days: i64 = row.get("retention_days");
        let cutoff = now - retention_days * 86_400_000;
        for delete_sql in [
            "DELETE FROM campaign_call_event
             WHERE tenant_id = ?
               AND campaign_call_id IN (
                   SELECT id FROM campaign_call
                   WHERE tenant_id = ? AND campaign_id = ? AND created_at < ?
               )",
            "DELETE FROM campaign_call_summary
             WHERE tenant_id = ?
               AND campaign_call_id IN (
                   SELECT id FROM campaign_call
                   WHERE tenant_id = ? AND campaign_id = ? AND created_at < ?
               )",
            "DELETE FROM campaign_recording
             WHERE tenant_id = ?
               AND campaign_call_id IN (
                   SELECT id FROM campaign_call
                   WHERE tenant_id = ? AND campaign_id = ? AND created_at < ?
               )",
        ] {
            sql_query(&pool, delete_sql)
                .bind(tenant_id)
                .bind(tenant_id)
                .bind(&campaign_id)
                .bind(cutoff)
                .execute(pool)
                .await?;
        }
        let result = sql_query(
            &pool,
            "DELETE FROM campaign_call
             WHERE tenant_id = ? AND campaign_id = ? AND created_at < ?",
        )
        .bind(tenant_id)
        .bind(&campaign_id)
        .bind(cutoff)
        .execute(pool)
        .await?;
        purged += result.rows_affected();
    }
    Ok(purged)
}

/// Delete recording references older than each campaign's
/// `recording_retention_days`. Campaigns with `recording_retention_days = 0`
/// keep recordings until their parent call is purged by
/// [`purge_expired_calls`]. Returns the number of deleted recording rows.
pub async fn purge_expired_recordings(pool: &AnyPool, now: i64) -> ApiResult<u64> {
    let campaigns = sql_query(
        &pool,
        "SELECT tenant_id, id, recording_retention_days FROM campaign
         WHERE recording_retention_days > 0",
    )
    .fetch_all(pool)
    .await?;
    let mut purged = 0u64;
    for row in campaigns {
        let tenant_id: i64 = row.get("tenant_id");
        let campaign_id: String = row.get("id");
        let retention_days: i64 = row.get("recording_retention_days");
        let cutoff = now - retention_days * 86_400_000;
        let result = sql_query(
            &pool,
            "DELETE FROM campaign_recording
             WHERE tenant_id = ? AND campaign_id = ? AND created_at < ?",
        )
        .bind(tenant_id)
        .bind(&campaign_id)
        .bind(cutoff)
        .execute(pool)
        .await?;
        purged += result.rows_affected();
    }
    Ok(purged)
}

/// Observed pacing/AMD metrics for a campaign over the last `days` days used
/// by the calibration report. `abandon_rate` follows `campaign_stats`:
/// abandoned / answered calls; `amd_hit_rate` is machine calls / answered.
pub async fn campaign_calibration_metrics(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    days: i64,
    now: i64,
) -> ApiResult<crate::calibration::CalibrationMetrics> {
    let cutoff = now - days.max(1) * 86_400_000;
    let row = sql_query(
        &pool,
        "SELECT COUNT(*) AS total_calls,
                COUNT(CASE WHEN answered_at IS NOT NULL THEN 1 END) AS answered_calls,
                COUNT(CASE WHEN abandoned = 1 THEN 1 END) AS abandoned_calls,
                COUNT(CASE WHEN amd_result = 'machine' THEN 1 END) AS machine_calls,
                CAST(AVG(CASE WHEN answered_at IS NOT NULL AND ended_at IS NOT NULL
                              THEN ended_at - answered_at END) AS DOUBLE PRECISION) AS avg_talk_ms
         FROM campaign_call
         WHERE tenant_id = ? AND campaign_id = ? AND created_at >= ?",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(cutoff)
    .fetch_one(pool)
    .await?;
    let total_calls: i64 = row.get("total_calls");
    let answered_calls: i64 = row.get("answered_calls");
    let abandoned_calls: i64 = row.get("abandoned_calls");
    let machine_calls: i64 = row.get("machine_calls");
    let avg_talk_ms: Option<f64> = row.get("avg_talk_ms");
    let ratio = |numerator: i64, denominator: i64| {
        if denominator > 0 {
            numerator as f64 / denominator as f64
        } else {
            0.0
        }
    };
    Ok(crate::calibration::CalibrationMetrics {
        window_days: days,
        total_calls,
        answered_calls,
        abandoned_calls,
        machine_calls,
        answer_rate: ratio(answered_calls, total_calls),
        abandon_rate: ratio(abandoned_calls, answered_calls),
        amd_hit_rate: ratio(machine_calls, answered_calls),
        avg_talk_ms: avg_talk_ms.unwrap_or(0.0),
    })
}

/// Write calibrated pacing thresholds back to a campaign.
pub async fn update_campaign_pacing_config(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    config: &crate::calibration::CalibrationConfig,
) -> ApiResult<()> {
    sql_query(
        &pool,
        "UPDATE campaign
         SET max_abandon_rate_pct = ?, predictive_max_factor = ?,
             pacing_window_secs = ?, abandon_window_secs = ?, amd_enabled = ?,
             updated_at = ?
         WHERE tenant_id = ? AND id = ?",
    )
    .bind(config.max_abandon_rate_pct)
    .bind(config.predictive_max_factor)
    .bind(config.pacing_window_secs)
    .bind(config.abandon_window_secs)
    .bind(i64::from(config.amd_enabled))
    .bind(crate::models::now_ms())
    .bind(tenant_id)
    .bind(campaign_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_campaign_calibration(
    pool: &AnyPool,
    tenant_id: i64,
    id: &str,
    campaign_id: &str,
    days: i64,
    sample_calls: i64,
    metrics_json: &str,
    recommended_json: &str,
    applied_json: &str,
    previous_json: &str,
    created_at: i64,
) -> ApiResult<()> {
    sql_query(
        &pool,
        "INSERT INTO campaign_pacing_calibration
         (tenant_id, id, campaign_id, days, sample_calls, metrics_json,
          recommended_json, applied_json, previous_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant_id)
    .bind(id)
    .bind(campaign_id)
    .bind(days)
    .bind(sample_calls)
    .bind(metrics_json)
    .bind(recommended_json)
    .bind(applied_json)
    .bind(previous_json)
    .bind(created_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn latest_campaign_calibration(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
) -> ApiResult<Option<crate::models::CampaignCalibration>> {
    Ok(sql_query_as::<crate::models::CampaignCalibration>(
        &pool,
        "SELECT tenant_id, id, campaign_id, days, sample_calls, metrics_json,
                recommended_json, applied_json, previous_json, created_at
         FROM campaign_pacing_calibration
         WHERE tenant_id = ? AND campaign_id = ?
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn list_campaign_calibrations(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
) -> ApiResult<Vec<crate::models::CampaignCalibration>> {
    Ok(sql_query_as::<crate::models::CampaignCalibration>(
        &pool,
        "SELECT tenant_id, id, campaign_id, days, sample_calls, metrics_json,
                recommended_json, applied_json, previous_json, created_at
         FROM campaign_pacing_calibration
         WHERE tenant_id = ? AND campaign_id = ?
         ORDER BY created_at DESC, id DESC LIMIT 200",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_all(pool)
    .await?)
}

/// Update a campaign's QA rules JSON and/or recording retention days.
/// Returns `false` when the campaign does not exist in the tenant.
pub async fn update_campaign_qa_rules(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    qa_rules_json: Option<&str>,
    recording_retention_days: Option<i64>,
) -> ApiResult<bool> {
    let now = crate::models::now_ms();
    let result = sql_query(
        &pool,
        "UPDATE campaign
         SET qa_rules_json = COALESCE(?, qa_rules_json),
             recording_retention_days = COALESCE(?, recording_retention_days),
             updated_at = ?
         WHERE tenant_id = ? AND id = ?",
    )
    .bind(qa_rules_json)
    .bind(recording_retention_days)
    .bind(now)
    .bind(tenant_id)
    .bind(campaign_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Record a recording reference captured from an RWI event. Idempotent on
/// `(tenant_id, campaign_call_id, url)`.
pub async fn insert_campaign_recording(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    campaign_call_id: &str,
    url: &str,
    duration_secs: Option<i64>,
    file_size: Option<i64>,
) -> ApiResult<bool> {
    let inserted = sql_query(
        &pool,
        "INSERT INTO campaign_recording
         (tenant_id, id, campaign_id, campaign_call_id, url, duration_secs, file_size, created_at)
         SELECT ?, ?, ?, ?, ?, ?, ?, ?
         WHERE NOT EXISTS (
             SELECT 1 FROM campaign_recording
             WHERE tenant_id = ? AND campaign_call_id = ? AND url = ?
         )",
    )
    .bind(tenant_id)
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(campaign_id)
    .bind(campaign_call_id)
    .bind(url)
    .bind(duration_secs)
    .bind(file_size)
    .bind(crate::models::now_ms())
    .bind(tenant_id)
    .bind(campaign_call_id)
    .bind(url)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(inserted > 0)
}

/// List recording references for one call (tenant-scoped, newest first).
pub async fn list_call_recordings(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_call_id: &str,
) -> ApiResult<Vec<crate::models::CampaignRecording>> {
    Ok(sql_query_as::<crate::models::CampaignRecording>(
        &pool,
        "SELECT tenant_id, id, campaign_id, campaign_call_id, url, duration_secs,
                file_size, created_at
         FROM campaign_recording
         WHERE tenant_id = ? AND campaign_call_id = ?
         ORDER BY created_at DESC, id",
    )
    .bind(tenant_id)
    .bind(campaign_call_id)
    .fetch_all(pool)
    .await?)
}

/// Remove a single contact from a campaign (data-subject request): deletes the
/// target row plus every call and event for that phone in this campaign.
/// Returns `(targets_deleted, calls_deleted, events_deleted)`.
pub async fn delete_contact_data(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    phone: &str,
) -> ApiResult<(u64, u64, u64)> {
    let mut tx = pool.begin().await?;
    let events = sql_query(
        &pool,
        "DELETE FROM campaign_call_event
         WHERE tenant_id = ?
           AND campaign_call_id IN (
               SELECT id FROM campaign_call
               WHERE tenant_id = ? AND campaign_id = ? AND callee = ?
           )",
    )
    .bind(tenant_id)
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(phone)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let calls = sql_query(
        &pool,
        "DELETE FROM campaign_call
         WHERE tenant_id = ? AND campaign_id = ? AND callee = ?",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(phone)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let targets = sql_query(
        &pool,
        "DELETE FROM campaign_target
         WHERE tenant_id = ? AND campaign_id = ? AND phone = ?",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(phone)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok((targets, calls, events))
}

/// Time-bucketed call metrics over `[from_ms, to_ms)` in fixed `bucket_ms`
/// buckets, ordered by bucket start. Empty buckets are omitted.
pub async fn campaign_timeseries(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    bucket_ms: i64,
    from_ms: i64,
    to_ms: i64,
) -> ApiResult<Vec<serde_json::Value>> {
    let rows = sql_query(
        &pool,
        "SELECT created_at, answered_at, status, attempt_no, abandoned, amd_result
         FROM campaign_call
         WHERE tenant_id = ? AND campaign_id = ? AND created_at >= ? AND created_at < ?
         ORDER BY created_at ASC LIMIT 100000",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(from_ms)
    .bind(to_ms)
    .fetch_all(pool)
    .await?;

    struct Bucket {
        calls: i64,
        answered: i64,
        failed: i64,
        retries: i64,
        abandoned: i64,
        machines: i64,
        rate_limited: i64,
        pacing_events: i64,
    }
    let mut buckets: std::collections::BTreeMap<i64, Bucket> = std::collections::BTreeMap::new();
    for row in rows {
        let created_at: i64 = row.get("created_at");
        let answered_at: Option<i64> = row.get("answered_at");
        let status: String = row.get("status");
        let attempt_no: i64 = row.get("attempt_no");
        let abandoned: i64 = row.get("abandoned");
        let amd_result: Option<String> = row.get("amd_result");
        let bucket_start = (created_at / bucket_ms) * bucket_ms;
        let bucket = buckets.entry(bucket_start).or_insert(Bucket {
            calls: 0,
            answered: 0,
            failed: 0,
            retries: 0,
            abandoned: 0,
            machines: 0,
            rate_limited: 0,
            pacing_events: 0,
        });
        bucket.calls += 1;
        if answered_at.is_some() {
            bucket.answered += 1;
        }
        if status == "failed" {
            bucket.failed += 1;
        }
        if attempt_no > 1 {
            bucket.retries += 1;
        }
        if abandoned == 1 {
            bucket.abandoned += 1;
        }
        if amd_result.as_deref() == Some("machine") {
            bucket.machines += 1;
        }
    }
    let pacing_rows = sql_query(
        &pool,
        "SELECT created_at, kind FROM campaign_pacing_event
         WHERE tenant_id = ? AND campaign_id = ? AND created_at >= ? AND created_at < ?
         ORDER BY created_at ASC LIMIT 100000",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(from_ms)
    .bind(to_ms)
    .fetch_all(pool)
    .await?;
    for row in pacing_rows {
        let created_at: i64 = row.get("created_at");
        let kind: String = row.get("kind");
        let bucket_start = (created_at / bucket_ms) * bucket_ms;
        let bucket = buckets.entry(bucket_start).or_insert(Bucket {
            calls: 0,
            answered: 0,
            failed: 0,
            retries: 0,
            abandoned: 0,
            machines: 0,
            rate_limited: 0,
            pacing_events: 0,
        });
        if kind == "rate_limit" {
            bucket.rate_limited += 1;
        } else {
            bucket.pacing_events += 1;
        }
    }
    Ok(buckets
        .into_iter()
        .map(|(bucket_start, bucket)| {
            let rate = if bucket.calls > 0 {
                bucket.answered as f64 / bucket.calls as f64
            } else {
                0.0
            };
            let abandon_rate = if bucket.answered > 0 {
                bucket.abandoned as f64 / bucket.answered as f64
            } else {
                0.0
            };
            serde_json::json!({
                "bucket_start": bucket_start,
                "calls": bucket.calls,
                "answered": bucket.answered,
                "failed": bucket.failed,
                "answer_rate": rate,
                "retries": bucket.retries,
                "abandoned": bucket.abandoned,
                "abandon_rate": abandon_rate,
                "machines": bucket.machines,
                "rate_limited": bucket.rate_limited,
                "pacing_events": bucket.pacing_events,
            })
        })
        .collect())
}

pub async fn set_target_status(
    pool: &AnyPool,
    tenant_id: i64,
    id: &str,
    status: &str,
    error: Option<&str>,
) -> ApiResult<()> {
    sql_query(
        &pool,
        "UPDATE campaign_target
         SET status = ?, last_error = ?, updated_at = ?
         WHERE tenant_id = ? AND id = ? AND status <> 'machine'",
    )
    .bind(status)
    .bind(error)
    .bind(crate::models::now_ms())
    .bind(tenant_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn insert_call(pool: &AnyPool, call: &CampaignCall) -> ApiResult<()> {
    sql_query(
        &pool,
        "INSERT INTO campaign_call
         (tenant_id, id, campaign_id, target_id, rustpbx_call_id, session_id, status, arm,
          attempt_no, amd_result, abandoned, caller_id, callee, answered_at, ended_at,
          failure_reason, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(call.tenant_id)
    .bind(&call.id)
    .bind(&call.campaign_id)
    .bind(&call.target_id)
    .bind(&call.rustpbx_call_id)
    .bind(&call.session_id)
    .bind(&call.status)
    .bind(&call.arm)
    .bind(call.attempt_no)
    .bind(&call.amd_result)
    .bind(call.abandoned)
    .bind(&call.caller_id)
    .bind(&call.callee)
    .bind(call.answered_at)
    .bind(call.ended_at)
    .bind(&call.failure_reason)
    .bind(call.created_at)
    .bind(call.updated_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn set_call_result(
    pool: &AnyPool,
    tenant_id: i64,
    id: &str,
    status: &str,
    rustpbx_call_id: Option<&str>,
    answered_at: Option<i64>,
    ended_at: Option<i64>,
    failure_reason: Option<&str>,
) -> ApiResult<()> {
    let now = crate::models::now_ms();
    sql_query(
        &pool,
        "UPDATE campaign_call
         SET status = ?, rustpbx_call_id = COALESCE(?, rustpbx_call_id),
             answered_at = COALESCE(?, answered_at), ended_at = ?,
             failure_reason = ?, updated_at = ?
         WHERE tenant_id = ? AND id = ?",
    )
    .bind(status)
    .bind(rustpbx_call_id)
    .bind(answered_at)
    .bind(ended_at.unwrap_or(now))
    .bind(failure_reason)
    .bind(now)
    .bind(tenant_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Update only the call status (intermediate transitions such as `ringing`).
/// Does not touch answered_at/ended_at/failure_reason.
pub async fn set_call_status(
    pool: &AnyPool,
    tenant_id: i64,
    id: &str,
    status: &str,
) -> ApiResult<()> {
    sql_query(
        &pool,
        "UPDATE campaign_call SET status = ?, updated_at = ?
         WHERE tenant_id = ? AND id = ?",
    )
    .bind(status)
    .bind(crate::models::now_ms())
    .bind(tenant_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Resolve a wire-level RWI id (outbound call id or session id) to the
/// campaign call row that owns it. Tenant comes from the stored row, never
/// from the event payload.
pub async fn find_call_by_wire_id(
    pool: &AnyPool,
    wire_call_id: &str,
) -> ApiResult<Option<(i64, String)>> {
    let row = sql_query(
        &pool,
        "SELECT tenant_id, id FROM campaign_call
         WHERE rustpbx_call_id = ? OR session_id = ?
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(wire_call_id)
    .bind(wire_call_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| (row.get::<i64, _>("tenant_id"), row.get::<String, _>("id"))))
}

pub async fn next_event_seq(pool: &AnyPool, tenant_id: i64, call_id: &str) -> ApiResult<i64> {
    let row = sql_query(
        &pool,
        "SELECT COALESCE(MAX(seq), 0) + 1 AS next_seq
         FROM campaign_call_event WHERE tenant_id = ? AND campaign_call_id = ?",
    )
    .bind(tenant_id)
    .bind(call_id)
    .fetch_one(pool)
    .await?;
    Ok(row.get::<i64, _>("next_seq"))
}

pub async fn insert_event(
    pool: &AnyPool,
    tenant_id: i64,
    call_id: &str,
    seq: i64,
    event_type: &str,
    payload_json: &str,
) -> ApiResult<()> {
    // Positive 64-bit id (128 -> 64 truncation kept within i63) plus
    // ON CONFLICT DO NOTHING on the (tenant, call, seq) unique key makes the
    // insert idempotent: a replayed or concurrent event can never abort the
    // whole batch with a primary/unique key violation.
    let raw = uuid::Uuid::new_v4().as_u128() as i64;
    sql_query(
        &pool,
        "INSERT INTO campaign_call_event
         (id, tenant_id, campaign_call_id, seq, event_type, payload_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT DO NOTHING",
    )
    .bind(raw & i64::MAX)
    .bind(tenant_id)
    .bind(call_id)
    .bind(seq)
    .bind(event_type)
    .bind(payload_json)
    .bind(crate::models::now_ms())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_calls(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
) -> ApiResult<Vec<CampaignCall>> {
    Ok(sql_query_as::<CampaignCall>(
        &pool,
        "SELECT tenant_id, id, campaign_id, target_id, rustpbx_call_id, session_id, status,
                arm, attempt_no, amd_result, abandoned, caller_id, callee, answered_at,
                ended_at, failure_reason, created_at, updated_at
         FROM campaign_call WHERE tenant_id = ? AND campaign_id = ?
         ORDER BY created_at ASC, id",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_all(pool)
    .await?)
}

pub async fn list_events(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
) -> ApiResult<Vec<CampaignEvent>> {
    Ok(sql_query_as::<CampaignEvent>(
        &pool,
        "SELECT e.tenant_id, e.id, e.campaign_call_id, e.seq, e.event_type,
                e.payload_json, e.created_at
         FROM campaign_call_event e
         JOIN campaign_call c
           ON c.tenant_id = e.tenant_id AND c.id = e.campaign_call_id
         WHERE e.tenant_id = ? AND c.campaign_id = ?
         ORDER BY e.created_at ASC, e.seq ASC LIMIT 500",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_all(pool)
    .await?)
}

/// Events strictly after a (created_at, seq) cursor, ordered for SSE replay.
pub async fn list_events_after(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    after_created_at: i64,
    after_seq: i64,
) -> ApiResult<Vec<CampaignEvent>> {
    Ok(sql_query_as::<CampaignEvent>(
        &pool,
        "SELECT e.tenant_id, e.id, e.campaign_call_id, e.seq, e.event_type,
                e.payload_json, e.created_at
         FROM campaign_call_event e
         JOIN campaign_call c
           ON c.tenant_id = e.tenant_id AND c.id = e.campaign_call_id
         WHERE e.tenant_id = ? AND c.campaign_id = ?
           AND (e.created_at > ? OR (e.created_at = ? AND e.seq > ?))
         ORDER BY e.created_at ASC, e.seq ASC LIMIT 500",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(after_created_at)
    .bind(after_created_at)
    .bind(after_seq)
    .fetch_all(pool)
    .await?)
}

pub async fn get_script_version_record(
    pool: &AnyPool,
    tenant_id: i64,
    version_id: &str,
) -> ApiResult<Option<ScriptVersion>> {
    Ok(sql_query_as::<ScriptVersion>(
        &pool,
        "SELECT tenant_id, id, script_id, version, source_tenant_id, source_version_id,
                content_json, created_at
         FROM campaign_script_version WHERE tenant_id = ? AND id = ?",
    )
    .bind(tenant_id)
    .bind(version_id)
    .fetch_optional(pool)
    .await?)
}

/// Campaigns whose scheduled start time has arrived. Tenant-scoped rows are
/// returned as (tenant_id, id) so the scheduler can start each one through the
/// same tenant-aware `service::start` path.
pub async fn list_due_scheduled(pool: &AnyPool, now: i64) -> ApiResult<Vec<(i64, String)>> {
    let rows = sql_query(
        &pool,
        "SELECT tenant_id, id FROM campaign
         WHERE status = 'scheduled' AND start_at IS NOT NULL AND start_at <= ?
         ORDER BY start_at ASC",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.get::<i64, _>("tenant_id"), row.get::<String, _>("id")))
        .collect())
}

pub async fn get_flow_version_record(
    pool: &AnyPool,
    tenant_id: i64,
    version_id: &str,
) -> ApiResult<Option<FlowVersion>> {
    Ok(sql_query_as::<FlowVersion>(
        &pool,
        "SELECT tenant_id, id, flow_id, version, source_tenant_id, source_version_id,
                content_json, created_at
         FROM campaign_flow_version WHERE tenant_id = ? AND id = ?",
    )
    .bind(tenant_id)
    .bind(version_id)
    .fetch_optional(pool)
    .await?)
}

/// Resolve a call by any of its ids: internal campaign call id, RustPBX wire
/// call id, or session id. Tenant always comes from the stored row.
pub async fn find_call_by_any_id(
    pool: &AnyPool,
    call_id: &str,
) -> ApiResult<Option<(i64, String)>> {
    let row = sql_query(
        &pool,
        "SELECT tenant_id, id FROM campaign_call
         WHERE id = ? OR rustpbx_call_id = ? OR session_id = ?
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(call_id)
    .bind(call_id)
    .bind(call_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| (row.get::<i64, _>("tenant_id"), row.get::<String, _>("id"))))
}

/// Idempotently record an upstream failure callback. Returns true when a new
/// row was inserted, false when the same (tenant, call, event, external_id)
/// was already seen. `ON CONFLICT ... DO NOTHING` is supported by both
/// PostgreSQL and SQLite, so this stays portable across the AnyPool drivers.
pub async fn insert_webhook_event(
    pool: &AnyPool,
    tenant_id: i64,
    call_id: &str,
    event_type: &str,
    external_id: &str,
    payload_json: &str,
) -> ApiResult<bool> {
    let result = sql_query(
        &pool,
        "INSERT INTO campaign_webhook_event
         (id, tenant_id, call_id, event_type, external_id, payload_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant_id, call_id, event_type, external_id) DO NOTHING",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(tenant_id)
    .bind(call_id)
    .bind(event_type)
    .bind(external_id)
    .bind(payload_json)
    .bind(crate::models::now_ms())
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Apply the failure reported by an upstream webhook to the campaign call.
pub async fn mark_call_failed(
    pool: &AnyPool,
    tenant_id: i64,
    call_id: &str,
    failure_reason: &str,
) -> ApiResult<()> {
    sql_query(
        &pool,
        "UPDATE campaign_call
         SET status = 'failed', failure_reason = ?, ended_at = ?, updated_at = ?
         WHERE tenant_id = ? AND id = ?",
    )
    .bind(failure_reason)
    .bind(crate::models::now_ms())
    .bind(crate::models::now_ms())
    .bind(tenant_id)
    .bind(call_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Rolling call outcome stats since `window_start` used by predictive pacing.
pub async fn campaign_window_stats(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    window_start: i64,
) -> ApiResult<crate::pacing::WindowStats> {
    let row = sql_query(
        &pool,
        "SELECT COUNT(*) AS calls,
                COUNT(CASE WHEN answered_at IS NOT NULL THEN 1 END) AS answered,
                COUNT(CASE WHEN abandoned = 1 THEN 1 END) AS abandoned
         FROM campaign_call
         WHERE tenant_id = ? AND campaign_id = ? AND created_at >= ?",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(window_start)
    .fetch_one(pool)
    .await?;
    Ok(crate::pacing::WindowStats {
        calls: row.get("calls"),
        answered: row.get("answered"),
        abandoned: row.get("abandoned"),
    })
}

/// Record a pacing decision/event (rate-limit wait, backoff, predictive
/// adjustment, abandon guard) for time-series and alerting.
pub async fn record_pacing_event(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    kind: &str,
    detail: &serde_json::Value,
) -> ApiResult<()> {
    let raw = uuid::Uuid::new_v4().as_u128() as i64;
    sql_query(
        &pool,
        "INSERT INTO campaign_pacing_event
         (id, tenant_id, campaign_id, kind, detail_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(raw & i64::MAX)
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(kind)
    .bind(detail.to_string())
    .bind(crate::models::now_ms())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn recent_pacing_events(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    since: i64,
    limit: i64,
) -> ApiResult<Vec<serde_json::Value>> {
    let rows = sql_query(
        &pool,
        "SELECT kind, detail_json, created_at FROM campaign_pacing_event
         WHERE tenant_id = ? AND campaign_id = ? AND created_at >= ?
         ORDER BY created_at DESC LIMIT ?",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(since)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let detail: String = row.get("detail_json");
            serde_json::json!({
                "kind": row.get::<String, _>("kind"),
                "detail": serde_json::from_str::<serde_json::Value>(&detail)
                    .unwrap_or(serde_json::Value::String(detail)),
                "created_at": row.get::<i64, _>("created_at"),
            })
        })
        .collect())
}

/// Count pacing events per kind since `since`.
pub async fn pacing_event_counts(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    since: i64,
) -> ApiResult<std::collections::BTreeMap<String, i64>> {
    let rows = sql_query(
        &pool,
        "SELECT kind, COUNT(*) AS count FROM campaign_pacing_event
         WHERE tenant_id = ? AND campaign_id = ? AND created_at >= ?
         GROUP BY kind",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(since)
    .fetch_all(pool)
    .await?;
    let mut counts = std::collections::BTreeMap::new();
    for row in rows {
        counts.insert(row.get::<String, _>("kind"), row.get::<i64, _>("count"));
    }
    Ok(counts)
}

/// Mark a call abandoned if it had already started ringing or was answered.
pub async fn mark_call_abandoned(pool: &AnyPool, tenant_id: i64, call_id: &str) -> ApiResult<()> {
    sql_query(
        &pool,
        "UPDATE campaign_call SET abandoned = 1, updated_at = ?
         WHERE tenant_id = ? AND id = ? AND status IN ('ringing', 'answered')",
    )
    .bind(crate::models::now_ms())
    .bind(tenant_id)
    .bind(call_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Persist an AMD result on a call. Machine dispositions are terminal for the
/// target (`status = 'machine'`) so the AI session slot is not retried.
/// Returns `(campaign_id, target_id)` when the call exists in the tenant.
pub async fn update_call_amd(
    pool: &AnyPool,
    tenant_id: i64,
    call_id: &str,
    result: &str,
) -> ApiResult<Option<(String, String)>> {
    let row = sql_query(
        &pool,
        "SELECT campaign_id, target_id FROM campaign_call WHERE tenant_id = ? AND id = ?",
    )
    .bind(tenant_id)
    .bind(call_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let campaign_id: String = row.get("campaign_id");
    let target_id: String = row.get("target_id");
    let now = crate::models::now_ms();
    sql_query(
        &pool,
        "UPDATE campaign_call SET amd_result = ?, updated_at = ?
         WHERE tenant_id = ? AND id = ?",
    )
    .bind(result)
    .bind(now)
    .bind(tenant_id)
    .bind(call_id)
    .execute(pool)
    .await?;
    if result == "machine" {
        sql_query(&pool, 
            "UPDATE campaign_target SET status = 'machine', last_error = 'amd_machine', updated_at = ?
             WHERE tenant_id = ? AND id = ? AND status <> 'machine'",
        )
        .bind(now)
        .bind(tenant_id)
        .bind(&target_id)
        .execute(pool)
        .await?;
    }
    Ok(Some((campaign_id, target_id)))
}

pub async fn call_campaign_id(
    pool: &AnyPool,
    tenant_id: i64,
    call_id: &str,
) -> ApiResult<Option<String>> {
    let row = sql_query(
        &pool,
        "SELECT campaign_id FROM campaign_call WHERE tenant_id = ? AND id = ?",
    )
    .bind(tenant_id)
    .bind(call_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| row.get::<String, _>("campaign_id")))
}

pub async fn get_call(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    call_id: &str,
) -> ApiResult<Option<CampaignCall>> {
    Ok(sql_query_as::<CampaignCall>(
        &pool,
        "SELECT tenant_id, id, campaign_id, target_id, rustpbx_call_id, session_id, status,
                arm, attempt_no, amd_result, abandoned, caller_id, callee, answered_at,
                ended_at, failure_reason, created_at, updated_at
         FROM campaign_call WHERE tenant_id = ? AND campaign_id = ? AND id = ?",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(call_id)
    .fetch_optional(pool)
    .await?)
}

/// All event `(event_type, payload_json)` rows for one call in sequence order.
pub async fn list_call_events_for_call(
    pool: &AnyPool,
    tenant_id: i64,
    call_id: &str,
) -> ApiResult<Vec<(String, String)>> {
    let rows = sql_query(
        &pool,
        "SELECT event_type, payload_json FROM campaign_call_event
         WHERE tenant_id = ? AND campaign_call_id = ?
         ORDER BY seq ASC, created_at ASC LIMIT 5000",
    )
    .bind(tenant_id)
    .bind(call_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.get::<String, _>("event_type"),
                row.get::<String, _>("payload_json"),
            )
        })
        .collect())
}

pub async fn upsert_call_summary(
    pool: &AnyPool,
    summary: &crate::models::CampaignCallSummary,
) -> ApiResult<()> {
    sql_query(
        &pool,
        "INSERT INTO campaign_call_summary
         (tenant_id, campaign_call_id, campaign_id, transcript_json, transcript_text,
          summary, intent, quality_score, engine, qa_flags_json, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant_id, campaign_call_id) DO UPDATE SET
             campaign_id = excluded.campaign_id,
             transcript_json = excluded.transcript_json,
             transcript_text = excluded.transcript_text,
             summary = excluded.summary,
             intent = excluded.intent,
             quality_score = excluded.quality_score,
             engine = excluded.engine,
             qa_flags_json = excluded.qa_flags_json,
             updated_at = excluded.updated_at",
    )
    .bind(summary.tenant_id)
    .bind(&summary.campaign_call_id)
    .bind(&summary.campaign_id)
    .bind(&summary.transcript_json)
    .bind(&summary.transcript_text)
    .bind(&summary.summary)
    .bind(&summary.intent)
    .bind(summary.quality_score)
    .bind(&summary.engine)
    .bind(&summary.qa_flags_json)
    .bind(summary.created_at)
    .bind(summary.updated_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn get_call_summary(
    pool: &AnyPool,
    tenant_id: i64,
    call_id: &str,
) -> ApiResult<Option<crate::models::CampaignCallSummary>> {
    Ok(sql_query_as::<crate::models::CampaignCallSummary>(
        &pool,
        "SELECT tenant_id, campaign_call_id, campaign_id, transcript_json, transcript_text,
                summary, intent, quality_score, engine, qa_flags_json, created_at, updated_at
         FROM campaign_call_summary WHERE tenant_id = ? AND campaign_call_id = ?",
    )
    .bind(tenant_id)
    .bind(call_id)
    .fetch_optional(pool)
    .await?)
}

pub async fn list_call_summaries(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    from_ms: i64,
    to_ms: i64,
) -> ApiResult<Vec<crate::models::CampaignCallSummary>> {
    Ok(sql_query_as::<crate::models::CampaignCallSummary>(
        &pool,
        "SELECT tenant_id, campaign_call_id, campaign_id, transcript_json, transcript_text,
                summary, intent, quality_score, engine, qa_flags_json, created_at, updated_at
         FROM campaign_call_summary
         WHERE tenant_id = ? AND campaign_id = ? AND updated_at >= ? AND updated_at < ?
         ORDER BY updated_at DESC, campaign_call_id",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(from_ms)
    .bind(to_ms)
    .fetch_all(pool)
    .await?)
}

/// Delete calls, their events and summaries in `[from_ms, to_ms)` for one
/// campaign. Returns `(calls_deleted, events_deleted)`.
pub async fn delete_campaign_data_range(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    from_ms: i64,
    to_ms: i64,
) -> ApiResult<(u64, u64)> {
    let mut tx = pool.begin().await?;
    let summaries = sql_query(
        &pool,
        "DELETE FROM campaign_call_summary
         WHERE tenant_id = ?
           AND campaign_call_id IN (
               SELECT id FROM campaign_call
               WHERE tenant_id = ? AND campaign_id = ?
                 AND created_at >= ? AND created_at < ?
           )",
    )
    .bind(tenant_id)
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(from_ms)
    .bind(to_ms)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sql_query(
        &pool,
        "DELETE FROM campaign_recording
         WHERE tenant_id = ?
           AND campaign_call_id IN (
               SELECT id FROM campaign_call
               WHERE tenant_id = ? AND campaign_id = ?
                 AND created_at >= ? AND created_at < ?
           )",
    )
    .bind(tenant_id)
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(from_ms)
    .bind(to_ms)
    .execute(&mut *tx)
    .await?;
    let events = sql_query(
        &pool,
        "DELETE FROM campaign_call_event
         WHERE tenant_id = ?
           AND campaign_call_id IN (
               SELECT id FROM campaign_call
               WHERE tenant_id = ? AND campaign_id = ?
                 AND created_at >= ? AND created_at < ?
           )",
    )
    .bind(tenant_id)
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(from_ms)
    .bind(to_ms)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let calls = sql_query(
        &pool,
        "DELETE FROM campaign_call
         WHERE tenant_id = ? AND campaign_id = ? AND created_at >= ? AND created_at < ?",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(from_ms)
    .bind(to_ms)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let _ = summaries;
    tx.commit().await?;
    Ok((calls, events))
}

/// Compliance export of targets, calls, events and summaries created in
/// `[from_ms, to_ms)` for one campaign.
pub async fn export_campaign_data(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    from_ms: i64,
    to_ms: i64,
) -> ApiResult<serde_json::Value> {
    let targets = sql_query_as::<crate::models::CampaignTarget>(
        &pool,
        "SELECT tenant_id, id, campaign_id, phone, display_name, vars_json, status,
                attempts, next_attempt_at, last_error, created_at, updated_at
         FROM campaign_target
         WHERE tenant_id = ? AND campaign_id = ? AND created_at >= ? AND created_at < ?
         ORDER BY created_at ASC, id",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(from_ms)
    .bind(to_ms)
    .fetch_all(pool)
    .await?;
    let calls = sql_query_as::<CampaignCall>(
        &pool,
        "SELECT tenant_id, id, campaign_id, target_id, rustpbx_call_id, session_id, status,
                arm, attempt_no, amd_result, abandoned, caller_id, callee, answered_at,
                ended_at, failure_reason, created_at, updated_at
         FROM campaign_call
         WHERE tenant_id = ? AND campaign_id = ? AND created_at >= ? AND created_at < ?
         ORDER BY created_at ASC, id LIMIT 100000",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(from_ms)
    .bind(to_ms)
    .fetch_all(pool)
    .await?;
    let events = sql_query_as::<CampaignEvent>(
        &pool,
        "SELECT e.tenant_id, e.id, e.campaign_call_id, e.seq, e.event_type,
                e.payload_json, e.created_at
         FROM campaign_call_event e
         JOIN campaign_call c ON c.tenant_id = e.tenant_id AND c.id = e.campaign_call_id
         WHERE e.tenant_id = ? AND c.campaign_id = ?
           AND c.created_at >= ? AND c.created_at < ?
         ORDER BY e.created_at ASC, e.seq ASC LIMIT 100000",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(from_ms)
    .bind(to_ms)
    .fetch_all(pool)
    .await?;
    let summaries = sql_query_as::<crate::models::CampaignCallSummary>(
        &pool,
        "SELECT s.tenant_id, s.campaign_call_id, s.campaign_id, s.transcript_json,
                s.transcript_text, s.summary, s.intent, s.quality_score, s.engine,
                s.qa_flags_json, s.created_at, s.updated_at
         FROM campaign_call_summary s
         JOIN campaign_call c ON c.tenant_id = s.tenant_id AND c.id = s.campaign_call_id
         WHERE s.tenant_id = ? AND s.campaign_id = ?
           AND c.created_at >= ? AND c.created_at < ?
         ORDER BY s.created_at ASC, s.campaign_call_id",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(from_ms)
    .bind(to_ms)
    .fetch_all(pool)
    .await?;
    let recordings = sql_query_as::<crate::models::CampaignRecording>(
        &pool,
        "SELECT r.tenant_id, r.id, r.campaign_id, r.campaign_call_id, r.url,
                r.duration_secs, r.file_size, r.created_at
         FROM campaign_recording r
         JOIN campaign_call c ON c.tenant_id = r.tenant_id AND c.id = r.campaign_call_id
         WHERE r.tenant_id = ? AND r.campaign_id = ?
           AND c.created_at >= ? AND c.created_at < ?
         ORDER BY r.created_at ASC, r.id",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(from_ms)
    .bind(to_ms)
    .fetch_all(pool)
    .await?;
    Ok(serde_json::json!({
        "from": from_ms,
        "to": to_ms,
        "targets": targets,
        "calls": calls,
        "events": events,
        "summaries": summaries,
        "recordings": recordings,
    }))
}

/// Snapshot of targets currently deferred by the tenant frequency cap or a
/// retry backoff, for frequency-cap visualisation.
pub async fn frequency_snapshot(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    now: i64,
) -> ApiResult<serde_json::Value> {
    let rows = sql_query(
        &pool,
        "SELECT id, phone, status, attempts, next_attempt_at, last_error
         FROM campaign_target
         WHERE tenant_id = ? AND campaign_id = ?
           AND ((next_attempt_at IS NOT NULL AND next_attempt_at > ?)
                OR last_error = 'contact_cooldown')
         ORDER BY COALESCE(next_attempt_at, 0) ASC, id LIMIT 1000",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(now)
    .fetch_all(pool)
    .await?;
    let deferred: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|row| {
            serde_json::json!({
                "id": row.get::<String, _>("id"),
                "phone": row.get::<String, _>("phone"),
                "status": row.get::<String, _>("status"),
                "attempts": row.get::<i64, _>("attempts"),
                "next_attempt_at": row.get::<Option<i64>, _>("next_attempt_at"),
                "last_error": row.get::<Option<String>, _>("last_error"),
            })
        })
        .collect();
    Ok(serde_json::json!({
        "deferred_count": deferred.len(),
        "deferred_targets": deferred,
    }))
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
    use rustpbx_tenant::any_sql::query_scalar as sql_query_scalar;
    use sqlx::any::{AnyPoolOptions, install_default_drivers};

    async fn mem_pool() -> AnyPool {
        install_default_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .must();
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .must();
        pool
    }

    async fn insert_target_row(
        pool: &AnyPool,
        tenant_id: i64,
        campaign_id: &str,
        id: &str,
        phone: &str,
    ) {
        sql_query(
            &pool,
            "INSERT INTO campaign_target
             (tenant_id, id, campaign_id, phone, display_name, vars_json, status,
              attempts, last_error, created_at, updated_at)
             VALUES (?, ?, ?, ?, '', '{}', 'pending', 0, NULL, 1, 1)",
        )
        .bind(tenant_id)
        .bind(id)
        .bind(campaign_id)
        .bind(phone)
        .execute(pool)
        .await
        .must();
    }

    #[tokio::test]
    async fn webhook_event_insert_is_idempotent() {
        let pool = mem_pool().await;

        let first = insert_webhook_event(&pool, 2, "call-1", "call_failed", "ext-1", "{}")
            .await
            .must();
        assert!(first, "first delivery should insert");

        let duplicate = insert_webhook_event(&pool, 2, "call-1", "call_failed", "ext-1", "{}")
            .await
            .must();
        assert!(!duplicate, "duplicate delivery must be ignored");
    }

    #[tokio::test]
    async fn scheduled_due_query_returns_only_due_campaigns() {
        let pool = mem_pool().await;

        let insert = |id: &str, status: &str, start_at: Option<i64>| {
            sql_query(&pool, 
                "INSERT INTO campaign (tenant_id,id,name,script_version_id,status,start_at,created_at,updated_at)
                 VALUES (?,?,?,?,?,?,?,?)",
            )
            .bind(2_i64)
            .bind(id)
            .bind("name")
            .bind("sv")
            .bind(status)
            .bind(start_at)
            .bind(0_i64)
            .bind(0_i64)
            .execute(&pool)
        };
        insert("due-1", "scheduled", Some(1000)).await.must();
        insert("future-1", "scheduled", Some(5000)).await.must();
        insert("running-1", "running", Some(1000)).await.must();
        insert("no-time", "scheduled", None).await.must();

        let due = list_due_scheduled(&pool, 2000).await.must();
        assert_eq!(due.len(), 1, "only the due scheduled campaign should fire");
        assert_eq!(due[0], (2, "due-1".to_string()));
    }

    #[tokio::test]
    async fn claim_skips_dnc_and_honors_retry_backoff() {
        let pool = mem_pool().await;
        insert_target_row(&pool, 2, "camp-1", "t-1", "1001").await;
        insert_target_row(&pool, 2, "camp-1", "t-2", "1002").await;
        upsert_dnc(&pool, 2, "1001", "caller requested", None)
            .await
            .must();

        let claimed = claim_next_target(&pool, 2, "camp-1")
            .await
            .must()
            .must();
        assert_eq!(claimed.phone, "1002", "DNC target must be skipped");

        let suppressed = list_targets(&pool, 2, "camp-1").await.must();
        let dnc_target = suppressed.iter().find(|t| t.id == "t-1").must();
        assert_eq!(dnc_target.status, "suppressed");
        assert_eq!(
            dnc_target.attempts, 0,
            "suppressed targets consume no attempt"
        );

        // Future backoff keeps the target out of the claim query.
        set_target_retry(&pool, 2, "t-2", Some("call_busy"), i64::MAX / 2)
            .await
            .must();
        assert!(
            claim_next_target(&pool, 2, "camp-1")
                .await
                .must()
                .is_none()
        );

        // Past backoff makes it eligible again.
        set_target_retry(&pool, 2, "t-2", Some("call_busy"), 0)
            .await
            .must();
        let again = claim_next_target(&pool, 2, "camp-1")
            .await
            .must()
            .must();
        assert_eq!(again.id, "t-2");

        // Expired DNC entries stop suppressing calls.
        let expired = campaign_dnc_expired_case(&pool).await;
        assert_eq!(expired, "1001", "expired DNC should not suppress");
    }

    async fn campaign_dnc_expired_case(pool: &AnyPool) -> String {
        upsert_dnc(pool, 2, "1001", "expired", Some(1))
            .await
            .must();
        insert_target_row(pool, 2, "camp-2", "t-3", "1001").await;
        claim_next_target(pool, 2, "camp-2")
            .await
            .must()
            .must()
            .phone
    }

    #[test]
    fn call_window_handles_timezone_and_midnight_wrap() {
        use crate::models::CallWindow;
        // 2026-01-01T00:00:00Z
        let midnight_utc = 1_767_225_600_000i64;

        let day = CallWindow {
            utc_offset_minutes: 480, // UTC+8 -> local 08:00
            start_minute: 540,       // 09:00
            end_minute: 1260,        // 21:00
        };
        assert!(!day.contains(midnight_utc));
        assert_eq!(day.millis_until_open(midnight_utc), Some(3_600_000));
        // local 09:30
        assert!(day.contains(midnight_utc + 90 * 60_000));
        // local 21:00 is exclusive
        assert!(!day.contains(midnight_utc + 13 * 3_600_000));

        // Overnight window 21:00-08:00 local (UTC+0 for brevity).
        let night = CallWindow {
            utc_offset_minutes: 0,
            start_minute: 1260,
            end_minute: 480,
        };
        assert!(night.contains(midnight_utc + 22 * 3_600_000)); // 22:00
        assert!(night.contains(midnight_utc + 7 * 3_600_000)); // 07:00
        assert!(!night.contains(midnight_utc + 12 * 3_600_000)); // 12:00
        // 12:00 -> next open 21:00 is 9h away.
        assert_eq!(
            night.millis_until_open(midnight_utc + 12 * 3_600_000),
            Some(9 * 3_600_000)
        );
    }

    #[tokio::test]
    async fn event_insert_is_idempotent_on_seq_conflict() {
        let pool = mem_pool().await;
        insert_event(&pool, 2, "call-1", 1, "call_ringing", "{}")
            .await
            .must();
        insert_event(&pool, 2, "call-1", 1, "call_ringing", "{}")
            .await
            .must();
        let count: i64 = sql_query_scalar(&pool, 
            "SELECT COUNT(*) FROM campaign_call_event WHERE tenant_id = 2 AND campaign_call_id = 'call-1'",
        )
        .fetch_one(&pool)
        .await
        .must();
        assert_eq!(count, 1, "duplicate (call, seq) must be ignored, not fail");
    }

    #[tokio::test]
    async fn stats_aggregates_targets_and_calls() {
        let pool = mem_pool().await;
        insert_target_row(&pool, 2, "camp-1", "t-1", "1001").await;
        insert_target_row(&pool, 2, "camp-1", "t-2", "1002").await;
        upsert_dnc(&pool, 2, "1002", "", None).await.must();
        let _ = claim_next_target(&pool, 2, "camp-1").await.must();
        // Suppress the DNC target by claiming once more.
        assert!(
            claim_next_target(&pool, 2, "camp-1")
                .await
                .must()
                .is_none()
        );

        let call = CampaignCall {
            tenant_id: 2,
            id: "call-1".to_string(),
            campaign_id: "camp-1".to_string(),
            target_id: "t-1".to_string(),
            rustpbx_call_id: None,
            session_id: None,
            status: "answered".to_string(),
            arm: "a".to_string(),
            attempt_no: 1,
            amd_result: None,
            abandoned: 0,
            caller_id: None,
            callee: Some("1001".to_string()),
            answered_at: Some(1_000),
            ended_at: Some(1_500),
            failure_reason: None,
            created_at: 1,
            updated_at: 1,
        };
        insert_call(&pool, &call).await.must();

        let stats = campaign_stats(&pool, 2, "camp-1").await.must();
        assert_eq!(stats["total_targets"], 2);
        assert_eq!(stats["total_calls"], 1);
        assert_eq!(stats["answered_calls"], 1);
        assert_eq!(stats["avg_talk_ms"], 500.0);
        assert_eq!(stats["targets_by_status"]["suppressed"], 1);
        assert_eq!(stats["arms"]["a"]["calls"], 1);
        assert_eq!(stats["arms"]["a"]["answered"], 1);
    }

    #[tokio::test]
    async fn frequency_cap_defers_recently_dialed_phones() {
        let pool = mem_pool().await;
        insert_target_row(&pool, 2, "camp-f", "tf-1", "2001").await;
        insert_target_row(&pool, 2, "camp-f", "tf-2", "2002").await;
        let now = crate::models::now_ms();
        sql_query(
            &pool,
            "INSERT INTO campaign_call
             (tenant_id, id, campaign_id, target_id, status, arm, callee, created_at, updated_at)
             VALUES (2, 'old-call', 'other-camp', 'x', 'answered', 'a', '2001', ?, ?)",
        )
        .bind(now - 1_000)
        .bind(now - 1_000)
        .execute(&pool)
        .await
        .must();

        // 2001 is inside the cooldown, 2002 is not: only 2002 is claimable.
        let claimed = claim_next_target_with_cooldown(&pool, 2, "camp-f", 60_000)
            .await
            .must()
            .must();
        assert_eq!(claimed.phone, "2002");

        // The cooled phone was deferred (pending + future next_attempt_at).
        let targets = list_targets(&pool, 2, "camp-f").await.must();
        let cooled = targets.iter().find(|t| t.id == "tf-1").must();
        assert_eq!(cooled.status, "pending");
        assert_eq!(cooled.last_error.as_deref(), Some("contact_cooldown"));
        assert!(cooled.next_attempt_at.must() > now);
    }

    #[tokio::test]
    async fn retention_purges_old_calls_and_events_only() {
        let pool = mem_pool().await;
        let now = crate::models::now_ms();
        sql_query(&pool, 
            "INSERT INTO campaign (tenant_id,id,name,script_version_id,status,retention_days,created_at,updated_at)
             VALUES (2,'camp-old','n','sv','completed',1,?,?),
                    (2,'camp-keep','n','sv','completed',0,?,?)",
        )
        .bind(now)
        .bind(now)
        .bind(now)
        .bind(now)
        .execute(&pool)
        .await
        .must();
        for (campaign, id, created) in [
            ("camp-old", "call-old", now - 3 * 86_400_000),
            ("camp-keep", "call-keep", now - 3 * 86_400_000),
        ] {
            sql_query(
                &pool,
                "INSERT INTO campaign_call
                 (tenant_id, id, campaign_id, target_id, status, arm, created_at, updated_at)
                 VALUES (2, ?, ?, 't', 'answered', 'a', ?, ?)",
            )
            .bind(id)
            .bind(campaign)
            .bind(created)
            .bind(created)
            .execute(&pool)
            .await
            .must();
            insert_event(&pool, 2, id, 1, "call_answered", "{}")
                .await
                .must();
        }

        let purged = purge_expired_calls(&pool, now).await.must();
        assert_eq!(purged, 1);
        let calls: i64 = sql_query_scalar(&pool, "SELECT COUNT(*) FROM campaign_call")
            .fetch_one(&pool)
            .await
            .must();
        assert_eq!(calls, 1, "campaign with retention_days=0 must keep records");
        let events: i64 = sql_query_scalar(&pool, "SELECT COUNT(*) FROM campaign_call_event")
            .fetch_one(&pool)
            .await
            .must();
        assert_eq!(events, 1, "events of purged calls must be removed too");
    }

    #[tokio::test]
    async fn qa_rules_update_and_recording_retention_cleanup() {
        let pool = mem_pool().await;
        let now = crate::models::now_ms();
        sql_query(
            &pool,
            "INSERT INTO campaign
             (tenant_id,id,name,script_version_id,status,recording_retention_days,created_at,updated_at)
             VALUES (2,'camp-r','n','sv','completed',7,?,?),
                    (2,'camp-keep-r','n','sv','completed',0,?,?)",
        )
        .bind(now)
        .bind(now)
        .bind(now)
        .bind(now)
        .execute(&pool)
        .await
        .must();
        for (campaign, call_id) in [("camp-r", "call-r"), ("camp-keep-r", "call-keep-r")] {
            sql_query(
                &pool,
                "INSERT INTO campaign_call
                 (tenant_id, id, campaign_id, target_id, status, arm, created_at, updated_at)
                 VALUES (2, ?, ?, 't', 'answered', 'a', ?, ?)",
            )
            .bind(call_id)
            .bind(campaign)
            .bind(now)
            .bind(now)
            .execute(&pool)
            .await
            .must();
        }

        // QA rules default to {}; update persists normalized JSON and
        // recording retention days, and cross-tenant updates do nothing.
        assert!(
            !update_campaign_qa_rules(&pool, 3, "camp-r", Some("{}"), Some(30))
                .await
                .must()
        );
        assert!(
            update_campaign_qa_rules(
                &pool,
                2,
                "camp-r",
                Some(r#"{"required_phrases":["你好"],"forbidden_phrases":["保证"],"min_score":10,"max_score":90}"#),
                Some(30),
            )
            .await
            .must()
        );
        let updated = get_campaign(&pool, 2, "camp-r").await.must().must();
        assert_eq!(updated.recording_retention_days, 30);
        let rules = crate::models::QaRules::from_json(&updated.qa_rules_json);
        assert_eq!(rules.required_phrases, vec!["你好".to_string()]);
        assert_eq!(rules.max_score, 90);

        // Recording references are idempotent per (call, url).
        assert!(
            insert_campaign_recording(
                &pool,
                2,
                "camp-r",
                "call-r",
                "https://cdn.example/old.wav",
                Some(12),
                Some(1024),
            )
            .await
            .must()
        );
        assert!(
            !insert_campaign_recording(
                &pool,
                2,
                "camp-r",
                "call-r",
                "https://cdn.example/old.wav",
                Some(12),
                Some(1024),
            )
            .await
            .must()
        );
        insert_campaign_recording(
            &pool,
            2,
            "camp-keep-r",
            "call-keep-r",
            "https://cdn.example/keep.wav",
            None,
            None,
        )
        .await
        .must();

        // compliance export includes recording references and qa_flags_json.
        let export = export_campaign_data(&pool, 2, "camp-r", 0, now + 1000)
            .await
            .must();
        assert_eq!(export["recordings"].as_array().must().len(), 1);
        assert_eq!(
            export["recordings"][0]["url"],
            "https://cdn.example/old.wav"
        );
        assert!(export["summaries"].is_array());

        // Note: campaign_recording.created_at is set to now; age it manually
        // to exercise retention cleanup.
        let old_ts = now - 40 * 86_400_000;
        sql_query(
            &pool,
            "UPDATE campaign_recording SET created_at = ? WHERE tenant_id = 2",
        )
        .bind(old_ts)
        .execute(&pool)
        .await
        .must();
        let purged = purge_expired_recordings(&pool, now).await.must();
        assert_eq!(purged, 1, "only camp-r's recording is older than 30 days");
        let remaining: i64 = sql_query_scalar(&pool, "SELECT COUNT(*) FROM campaign_recording")
            .fetch_one(&pool)
            .await
            .must();
        assert_eq!(remaining, 1, "recording_retention_days=0 keeps rows");
        let listed = list_call_recordings(&pool, 2, "call-keep-r")
            .await
            .must();
        assert_eq!(listed.len(), 1);
    }

    #[test]
    fn phone_normalization_keeps_e164_shape() {
        use crate::models::{normalize_phone, validate_phone};
        assert_eq!(normalize_phone(" +86 138-0000-0000 "), "+8613800000000");
        assert_eq!(normalize_phone("(010) 1234.5678"), "01012345678");
        assert_eq!(validate_phone("13800000000").must(), "13800000000");
        assert!(validate_phone("abc").is_err());
        assert!(
            validate_phone("1234567890123456").is_err(),
            "16 digits > E.164 max"
        );
        assert!(validate_phone("+").is_err());
    }

    #[tokio::test]
    async fn delete_contact_data_removes_target_calls_and_events() {
        let pool = mem_pool().await;
        insert_target_row(&pool, 2, "camp-d", "td-1", "13800000000").await;
        insert_target_row(&pool, 2, "camp-d", "td-2", "13800000001").await;
        sql_query(
            &pool,
            "INSERT INTO campaign_call
             (tenant_id, id, campaign_id, target_id, status, arm, callee, created_at, updated_at)
             VALUES (2,'cd-1','camp-d','td-1','answered','a','13800000000',1,1),
                    (2,'cd-2','camp-d','td-2','answered','a','13800000001',1,1)",
        )
        .execute(&pool)
        .await
        .must();
        insert_event(&pool, 2, "cd-1", 1, "call_answered", "{}")
            .await
            .must();
        insert_event(&pool, 2, "cd-2", 1, "call_answered", "{}")
            .await
            .must();

        let (targets, calls, events) = delete_contact_data(&pool, 2, "camp-d", "13800000000")
            .await
            .must();
        assert_eq!((targets, calls, events), (1, 1, 1));
        let remaining_targets = list_targets(&pool, 2, "camp-d").await.must();
        assert_eq!(remaining_targets.len(), 1);
        assert_eq!(remaining_targets[0].phone, "13800000001");
        let remaining_calls: i64 = sql_query_scalar(&pool, "SELECT COUNT(*) FROM campaign_call")
            .fetch_one(&pool)
            .await
            .must();
        assert_eq!(
            remaining_calls, 1,
            "only the requested contact's call is removed"
        );
    }

    #[tokio::test]
    async fn timeseries_buckets_calls_by_time() {
        let pool = mem_pool().await;
        let insert = |id: &str, created: i64, answered: Option<i64>, status: &str| {
            sql_query(&pool, 
                "INSERT INTO campaign_call
                 (tenant_id, id, campaign_id, target_id, status, arm, callee, answered_at, created_at, updated_at)
                 VALUES (2, ?, 'camp-ts', 't', ?, 'a', '13800000000', ?, ?, ?)",
            )
            .bind(id)
            .bind(status)
            .bind(answered)
            .bind(created)
            .bind(created)
            .execute(&pool)
        };
        insert("c1", 61_000, Some(62_000), "answered")
            .await
            .must();
        insert("c2", 65_000, None, "failed").await.must();
        insert("c3", 125_000, Some(126_000), "answered")
            .await
            .must();

        let points = campaign_timeseries(&pool, 2, "camp-ts", 60_000, 0, 300_000)
            .await
            .must();
        assert_eq!(points.len(), 2);
        assert_eq!(points[0]["bucket_start"], 60_000);
        assert_eq!(points[0]["calls"], 2);
        assert_eq!(points[0]["answered"], 1);
        assert_eq!(points[0]["failed"], 1);
        assert_eq!(points[1]["bucket_start"], 120_000);
        assert_eq!(points[1]["calls"], 1);
        assert_eq!(points[1]["answer_rate"], 1.0);
    }

    #[tokio::test]
    async fn timeseries_reports_retries_abandoned_machines_and_throttle() {
        let pool = mem_pool().await;
        sql_query(
            &pool,
            "INSERT INTO campaign_call
             (tenant_id, id, campaign_id, target_id, status, arm, attempt_no, amd_result,
              abandoned, callee, answered_at, created_at, updated_at)
             VALUES (2, 'c1', 'camp-x', 't1', 'answered', 'a', 2, 'machine', 1,
                     '13800000000', 62000, 61000, 61000),
                    (2, 'c2', 'camp-x', 't2', 'failed', 'a', 1, NULL, 0,
                     '13800000001', NULL, 121000, 121000)",
        )
        .execute(&pool)
        .await
        .must();
        sql_query(
            &pool,
            "INSERT INTO campaign_pacing_event
             (id, tenant_id, campaign_id, kind, detail_json, created_at)
             VALUES (1, 2, 'camp-x', 'rate_limit', '{\"wait_ms\":100}', 61000),
                    (2, 2, 'camp-x', 'backoff', '{}', 63000)",
        )
        .execute(&pool)
        .await
        .must();
        record_pacing_event(&pool, 2, "camp-x", "manual", &serde_json::json!({}))
            .await
            .must();
        let recent = recent_pacing_events(&pool, 2, "camp-x", 0, 10)
            .await
            .must();
        assert!(
            recent.iter().any(|event| event["kind"] == "manual"),
            "record_pacing_event should be queryable: {recent:?}"
        );
        let points = campaign_timeseries(&pool, 2, "camp-x", 60_000, 0, 300_000)
            .await
            .must();
        let first = points
            .iter()
            .find(|point| point["bucket_start"] == 60_000)
            .must();
        assert_eq!(first["calls"], 1);
        assert_eq!(first["answered"], 1);
        assert_eq!(first["retries"], 1);
        assert_eq!(first["abandoned"], 1);
        assert_eq!(first["machines"], 1);
        assert_eq!(first["abandon_rate"], 1.0);
        assert!(
            first["rate_limited"].as_i64().must() >= 1,
            "rate-limit pacing event should be bucketed: {first}"
        );
        assert!(
            first["pacing_events"].as_i64().must() >= 1,
            "other pacing events should be bucketed: {first}"
        );
    }

    #[tokio::test]
    async fn amd_summary_export_and_range_delete_flow() {
        let pool = mem_pool().await;
        sql_query(&pool, 
            "INSERT INTO campaign (tenant_id, id, name, script_version_id, status, created_at, updated_at)
             VALUES (2, 'camp-x', 'n', 'sv', 'completed', 1, 1)",
        )
        .execute(&pool)
        .await
        .must();
        sql_query(
            &pool,
            "INSERT INTO campaign_target
             (tenant_id, id, campaign_id, phone, display_name, vars_json, status,
              attempts, last_error, created_at, updated_at)
             VALUES (2, 't-x', 'camp-x', '13800000000', '', '{}', 'calling', 1, NULL, 1000, 1000),
                    (2, 't-y', 'camp-x', '13800000001', '', '{}', 'pending', 0,
                     'contact_cooldown', 1000, 1000)",
        )
        .execute(&pool)
        .await
        .must();
        let call = CampaignCall {
            tenant_id: 2,
            id: "call-x".to_string(),
            campaign_id: "camp-x".to_string(),
            target_id: "t-x".to_string(),
            rustpbx_call_id: None,
            session_id: None,
            status: "answered".to_string(),
            arm: "a".to_string(),
            attempt_no: 1,
            amd_result: None,
            abandoned: 0,
            caller_id: None,
            callee: Some("13800000000".to_string()),
            answered_at: Some(1500),
            ended_at: None,
            failure_reason: None,
            created_at: 1000,
            updated_at: 1000,
        };
        insert_call(&pool, &call).await.must();
        insert_event(&pool, 2, "call-x", 1, "call_answered", "{}")
            .await
            .must();

        // AMD result marks call + target as machine.
        let updated = update_call_amd(&pool, 2, "call-x", "machine")
            .await
            .must()
            .must();
        assert_eq!(updated, ("camp-x".to_string(), "t-x".to_string()));
        let targets = list_targets(&pool, 2, "camp-x").await.must();
        let machine = targets.iter().find(|target| target.id == "t-x").must();
        assert_eq!(machine.status, "machine");
        assert_eq!(machine.last_error.as_deref(), Some("amd_machine"));
        let fetched = get_call(&pool, 2, "camp-x", "call-x")
            .await
            .must()
            .must();
        assert_eq!(fetched.amd_result.as_deref(), Some("machine"));

        // Summary upsert / read / list.
        let summary_record = crate::models::CampaignCallSummary {
            tenant_id: 2,
            campaign_call_id: "call-x".to_string(),
            campaign_id: "camp-x".to_string(),
            transcript_json: "[]".to_string(),
            transcript_text: String::new(),
            summary: "摘要".to_string(),
            intent: "pricing".to_string(),
            quality_score: 80,
            engine: "heuristic".to_string(),
            qa_flags_json: "[]".to_string(),
            created_at: 1000,
            updated_at: 1000,
        };
        upsert_call_summary(&pool, &summary_record).await.must();
        let loaded = get_call_summary(&pool, 2, "call-x").await.must().must();
        assert_eq!(loaded.intent, "pricing");
        assert_eq!(loaded.quality_score, 80);
        let listed = list_call_summaries(&pool, 2, "camp-x", 0, 2000)
            .await
            .must();
        assert_eq!(listed.len(), 1);

        // Frequency snapshot shows the cooldown-deferred target.
        let snapshot = frequency_snapshot(&pool, 2, "camp-x", 500).await.must();
        assert_eq!(snapshot["deferred_count"], 1);
        assert_eq!(snapshot["deferred_targets"][0]["id"], "t-y");

        // Window stats reflect answered/abandoned calls.
        sql_query(
            &pool,
            "UPDATE campaign_call SET abandoned = 1 WHERE id = 'call-x'",
        )
        .execute(&pool)
        .await
        .must();
        let window = campaign_window_stats(&pool, 2, "camp-x", 0).await.must();
        assert_eq!(window.calls, 1);
        assert_eq!(window.answered, 1);
        assert_eq!(window.abandoned, 1);
        assert!((window.abandon_rate() - 1.0).abs() < 1e-9);

        // Compliance export includes everything in range.
        let export = export_campaign_data(&pool, 2, "camp-x", 0, 2000)
            .await
            .must();
        assert_eq!(export["targets"].as_array().must().len(), 2);
        assert_eq!(export["calls"].as_array().must().len(), 1);
        assert_eq!(export["events"].as_array().must().len(), 1);
        assert_eq!(export["summaries"].as_array().must().len(), 1);

        // Range deletion removes call + event + summary.
        let (calls_deleted, events_deleted) =
            delete_campaign_data_range(&pool, 2, "camp-x", 0, 2000)
                .await
                .must();
        assert_eq!((calls_deleted, events_deleted), (1, 1));
        assert!(
            get_call(&pool, 2, "camp-x", "call-x")
                .await
                .must()
                .is_none()
        );
        assert!(
            get_call_summary(&pool, 2, "call-x")
                .await
                .must()
                .is_none()
        );
    }
}

/// Claim one specific pending target (preview-mode manual dialing). Applies
/// the same DNC and tenant contact-cooldown gates as automatic claiming; a
/// gated target is left pending/suppressed and `None` is returned.
pub async fn claim_target_by_id(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
    target_id: &str,
    contact_cooldown_ms: i64,
) -> ApiResult<Option<CampaignTarget>> {
    let now = crate::models::now_ms();
    let target = sql_query_as::<CampaignTarget>(
        &pool,
        "SELECT tenant_id, id, campaign_id, phone, display_name, vars_json, status,
                attempts, next_attempt_at, last_error, created_at, updated_at
         FROM campaign_target
         WHERE tenant_id = ? AND campaign_id = ? AND id = ?
           AND status = 'pending'
           AND (next_attempt_at IS NULL OR next_attempt_at <= ?)",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .bind(target_id)
    .bind(now)
    .fetch_optional(pool)
    .await?;
    let Some(target) = target else {
        return Ok(None);
    };
    if contact_cooldown_ms > 0 {
        let recent = sql_query(
            &pool,
            "SELECT 1 AS hit FROM campaign_call
             WHERE tenant_id = ? AND callee = ? AND created_at > ?
             LIMIT 1",
        )
        .bind(tenant_id)
        .bind(&target.phone)
        .bind(now - contact_cooldown_ms)
        .fetch_optional(pool)
        .await?;
        if recent.is_some() {
            sql_query(
                &pool,
                "UPDATE campaign_target
                 SET next_attempt_at = ?, last_error = 'contact_cooldown', updated_at = ?
                 WHERE tenant_id = ? AND id = ? AND status = 'pending'",
            )
            .bind(now + contact_cooldown_ms)
            .bind(now)
            .bind(tenant_id)
            .bind(&target.id)
            .execute(pool)
            .await?;
            return Ok(None);
        }
    }
    if is_dnc(pool, tenant_id, &target.phone, now).await? {
        sql_query(
            &pool,
            "UPDATE campaign_target
             SET status = 'suppressed', last_error = 'dnc', updated_at = ?
             WHERE tenant_id = ? AND id = ? AND status = 'pending'",
        )
        .bind(now)
        .bind(tenant_id)
        .bind(&target.id)
        .execute(pool)
        .await?;
        return Ok(None);
    }
    let result = sql_query(
        &pool,
        "UPDATE campaign_target
         SET status = 'calling', attempts = attempts + 1, updated_at = ?
         WHERE tenant_id = ? AND id = ? AND status = 'pending'",
    )
    .bind(now)
    .bind(tenant_id)
    .bind(&target.id)
    .execute(pool)
    .await?;
    if result.rows_affected() == 0 {
        return Ok(None);
    }
    Ok(Some(target))
}

/// Count targets that are still queued or in flight (`pending`/`calling`).
/// Preview runs use this to stay alive while agents manually dial targets.
pub async fn count_unfinished_targets(
    pool: &AnyPool,
    tenant_id: i64,
    campaign_id: &str,
) -> ApiResult<i64> {
    let row = sql_query(
        &pool,
        "SELECT COUNT(*) AS count FROM campaign_target
         WHERE tenant_id = ? AND campaign_id = ? AND status IN ('pending', 'calling')",
    )
    .bind(tenant_id)
    .bind(campaign_id)
    .fetch_one(pool)
    .await?;
    Ok(row.try_get::<i64, _>("count").unwrap_or(0))
}
