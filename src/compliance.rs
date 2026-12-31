//! Tenant compliance policies: destination/source country restrictions for
//! calls, CDR retention and legal hold.
//!
//! Policies are persisted in `rustpbx_compliance_policies` (one row per
//! tenant). Routing reads an in-memory [`CompliancePolicyCache`] refreshed
//! from the database; the retention purge runs on its own schedule.

use crate::models::call_record::{Column as CallRecordColumn, Entity as CallRecordEntity};
use crate::models::compliance::{Column as PolicyColumn, Entity as PolicyEntity, parse_country_list};
use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantCompliancePolicy {
    pub tenant_id: i64,
    pub allowed_destination_countries: Vec<String>,
    pub denied_destination_countries: Vec<String>,
    pub denied_source_countries: Vec<String>,
    pub retention_days: i64,
    pub legal_hold: bool,
}

impl TenantCompliancePolicy {
    pub fn from_model(model: &crate::models::compliance::Model) -> Self {
        Self {
            tenant_id: model.tenant_id,
            allowed_destination_countries: parse_country_list(&model.allowed_destination_countries),
            denied_destination_countries: parse_country_list(&model.denied_destination_countries),
            denied_source_countries: parse_country_list(&model.denied_source_countries),
            retention_days: model.retention_days,
            legal_hold: model.legal_hold,
        }
    }
}

/// Thread-safe snapshot of tenant compliance policies used on the call
/// routing path (read lock only, no DB query per call).
#[derive(Clone, Debug, Default)]
pub struct CompliancePolicyCache {
    inner: Arc<RwLock<HashMap<i64, TenantCompliancePolicy>>>,
}

/// Evaluate destination/source country restrictions for a call against a
/// tenant policy. Returns `Err(reason)` when the call must be rejected.
pub fn check_call_countries(
    policy: &TenantCompliancePolicy,
    caller: &str,
    callee: &str,
    origin_country: Option<&str>,
) -> Result<(), String> {
    let destination_country = phonenumber::parse(None, callee)
        .ok()
        .and_then(|number| number.country().id().map(|id| id.as_ref().to_string()));
    match destination_country {
        Some(dest) => {
            if policy
                .denied_destination_countries
                .iter()
                .any(|c| c.eq_ignore_ascii_case(&dest))
            {
                return Err(format!(
                    "Destination country {} is denied by compliance policy",
                    dest
                ));
            }
            if !policy.allowed_destination_countries.is_empty()
                && !policy
                    .allowed_destination_countries
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(&dest))
            {
                return Err(format!(
                    "Destination country {} is not allowed by compliance policy",
                    dest
                ));
            }
        }
        None => {
            if !policy.allowed_destination_countries.is_empty() {
                return Err(format!(
                    "Unable to determine destination country for callee {}",
                    callee
                ));
            }
        }
    }

    let source_country = phonenumber::parse(None, caller)
        .ok()
        .and_then(|number| number.country().id().map(|id| id.as_ref().to_string()));
    if let Some(src) = source_country
        && policy
            .denied_source_countries
            .iter()
            .any(|c| c.eq_ignore_ascii_case(&src))
    {
        return Err(format!(
            "Source country {} is denied by compliance policy",
            src
        ));
    }
    if let Some(origin) = origin_country
        && policy
            .denied_source_countries
            .iter()
            .any(|c| c.eq_ignore_ascii_case(origin))
    {
        return Err(format!(
            "Source country {} is denied by compliance policy",
            origin
        ));
    }
    Ok(())
}

impl CompliancePolicyCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, tenant_id: i64) -> Option<TenantCompliancePolicy> {
        self.inner
            .read()
            .ok()
            .and_then(|map| map.get(&tenant_id).cloned())
    }

    pub fn replace_all(&self, policies: HashMap<i64, TenantCompliancePolicy>) {
        if let Ok(mut map) = self.inner.write() {
            *map = policies;
        }
    }

    pub fn upsert(&self, policy: TenantCompliancePolicy) {
        if let Ok(mut map) = self.inner.write() {
            map.insert(policy.tenant_id, policy);
        }
    }

    pub fn remove(&self, tenant_id: i64) {
        if let Ok(mut map) = self.inner.write() {
            map.remove(&tenant_id);
        }
    }
}

pub async fn load_all_policies(
    db: &DatabaseConnection,
) -> Result<HashMap<i64, TenantCompliancePolicy>, sea_orm::DbErr> {
    let rows = PolicyEntity::find().all(db).await?;
    let mut map = HashMap::with_capacity(rows.len());
    for row in rows {
        let policy = TenantCompliancePolicy::from_model(&row);
        map.insert(policy.tenant_id, policy);
    }
    Ok(map)
}

pub async fn load_tenant_policy(
    db: &DatabaseConnection,
    tenant_id: i64,
) -> Result<Option<TenantCompliancePolicy>, sea_orm::DbErr> {
    let row = PolicyEntity::find()
        .filter(PolicyColumn::TenantId.eq(tenant_id))
        .one(db)
        .await?;
    Ok(row.as_ref().map(TenantCompliancePolicy::from_model))
}

/// Refresh the routing cache immediately (also used by the console handler
/// after a policy update). Best-effort: errors are logged and leave the
/// previous snapshot in place.
pub async fn refresh_cache(db: &DatabaseConnection, cache: &CompliancePolicyCache) {
    match load_all_policies(db).await {
        Ok(map) => cache.replace_all(map),
        Err(err) => warn!(error = %err, "failed to refresh compliance policy cache"),
    }
}

/// Periodically reload the cache from the database until cancelled.
pub async fn run_policy_loader(
    db: DatabaseConnection,
    cache: CompliancePolicyCache,
    token: CancellationToken,
) {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = token.cancelled() => break,
            _ = tick.tick() => {}
        }
        refresh_cache(&db, &cache).await;
    }
}

pub async fn tenant_legal_hold(db: &DatabaseConnection, tenant_id: i64) -> Result<bool> {
    let policy = load_tenant_policy(db, tenant_id).await?;
    Ok(policy.map(|p| p.legal_hold).unwrap_or(false))
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PurgeSummary {
    /// Per-tenant rows deleted.
    pub deleted: Vec<(i64, u64)>,
    /// Tenants skipped because legal hold is active.
    pub held: Vec<i64>,
}

/// Delete CDRs that are older than each tenant's `retention_days`. Tenants
/// with `retention_days <= 0` keep records forever; tenants under legal hold
/// are skipped entirely. Returns per-tenant deletion counts.
pub async fn purge_expired_call_records(
    db: &DatabaseConnection,
    now: DateTime<Utc>,
) -> Result<PurgeSummary, sea_orm::DbErr> {
    purge_expired_call_records_with_default(db, now, None).await
}

/// Same as [`purge_expired_call_records`], with an optional default retention
/// (`[retention].cdr_days`) applied to tenants that have **no** compliance
/// policy row. A tenant policy always takes precedence: a legal-hold or an
/// explicit `retention_days <= 0` policy is never overridden by the default.
pub async fn purge_expired_call_records_with_default(
    db: &DatabaseConnection,
    now: DateTime<Utc>,
    default_retention_days: Option<i64>,
) -> Result<PurgeSummary, sea_orm::DbErr> {
    let policies = PolicyEntity::find().all(db).await?;
    let mut summary = PurgeSummary::default();
    let mut covered_tenants = std::collections::HashSet::with_capacity(policies.len());
    for policy in policies {
        covered_tenants.insert(policy.tenant_id);
        if policy.legal_hold {
            summary.held.push(policy.tenant_id);
            continue;
        }
        if policy.retention_days <= 0 {
            continue;
        }
        let cutoff = now - Duration::days(policy.retention_days);
        let result = CallRecordEntity::delete_many()
            .filter(CallRecordColumn::TenantId.eq(policy.tenant_id))
            .filter(CallRecordColumn::CreatedAt.lt(cutoff))
            .exec(db)
            .await?;
        if result.rows_affected > 0 {
            info!(
                tenant_id = policy.tenant_id,
                retention_days = policy.retention_days,
                deleted = result.rows_affected,
                "purged expired call records"
            );
        }
        summary.deleted.push((policy.tenant_id, result.rows_affected));
    }

    if let Some(default_days) = default_retention_days.filter(|days| *days > 0) {
        let tenants: Vec<i64> = CallRecordEntity::find()
            .select_only()
            .column(CallRecordColumn::TenantId)
            .distinct()
            .into_tuple::<i64>()
            .all(db)
            .await?;
        let cutoff = now - Duration::days(default_days);
        for tenant_id in tenants {
            if covered_tenants.contains(&tenant_id) {
                continue;
            }
            let result = CallRecordEntity::delete_many()
                .filter(CallRecordColumn::TenantId.eq(tenant_id))
                .filter(CallRecordColumn::CreatedAt.lt(cutoff))
                .exec(db)
                .await?;
            if result.rows_affected > 0 {
                info!(
                    tenant_id,
                    retention_days = default_days,
                    deleted = result.rows_affected,
                    "purged expired call records (default retention)"
                );
            }
            summary.deleted.push((tenant_id, result.rows_affected));
        }
    }
    Ok(summary)
}

/// Total rows that would be purged now (dry-run helper for the console).
pub async fn count_expired_call_records(
    db: &DatabaseConnection,
    now: DateTime<Utc>,
) -> Result<Vec<(i64, u64)>, sea_orm::DbErr> {
    let policies = PolicyEntity::find().all(db).await?;
    let mut out = Vec::new();
    for policy in policies {
        if policy.retention_days <= 0 || policy.legal_hold {
            continue;
        }
        let cutoff = now - Duration::days(policy.retention_days);
        let count = CallRecordEntity::find()
            .filter(CallRecordColumn::TenantId.eq(policy.tenant_id))
            .filter(CallRecordColumn::CreatedAt.lt(cutoff))
            .count(db)
            .await?;
        out.push((policy.tenant_id, count));
    }
    Ok(out)
}

/// Spawn the periodic retention purge worker (hourly; first run after one
/// interval). 0 retention days on every tenant makes each tick a cheap
/// policy-table read.
pub fn spawn_retention_worker(
    db: DatabaseConnection,
    token: CancellationToken,
    interval_secs: u64,
) {
    if interval_secs == 0 {
        return;
    }
    crate::utils::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(interval_secs));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Skip the immediate first tick so startup is not delayed by a purge.
        tick.tick().await;
        loop {
            tokio::select! {
                _ = token.cancelled() => break,
                _ = tick.tick() => {}
            }
            match purge_expired_call_records(&db, Utc::now()).await {
                Ok(summary) => {
                    if !summary.deleted.is_empty() || !summary.held.is_empty() {
                        info!(
                            deleted = ?summary.deleted,
                            held = ?summary.held,
                            "compliance retention purge completed"
                        );
                    }
                }
                Err(err) => warn!(error = %err, "compliance retention purge failed"),
            }
        }
    });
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
    use crate::models::compliance::{
        ActiveModel as PolicyActiveModel, format_country_list,
    };
    use crate::models::migration::Migrator;
    use crate::models::call_record::ActiveModel as CallRecordActiveModel;
    use sea_orm::ActiveValue::Set;
    use sea_orm::{ActiveModelTrait, Database};
    use sea_orm_migration::MigratorTrait;

    async fn test_db() -> DatabaseConnection {
        let mut opts = sea_orm::ConnectOptions::new("sqlite::memory:");
        opts.max_connections(1);
        let db = Database::connect(opts).await.must();
        Migrator::up(&db, None).await.must();
        db
    }

    async fn insert_policy(
        db: &DatabaseConnection,
        tenant_id: i64,
        retention_days: i64,
        legal_hold: bool,
    ) {
        PolicyActiveModel {
            tenant_id: Set(tenant_id),
            allowed_destination_countries: Set(String::new()),
            denied_destination_countries: Set(String::new()),
            denied_source_countries: Set(String::new()),
            retention_days: Set(retention_days),
            legal_hold: Set(legal_hold),
            updated_at: Set(Utc::now()),
            updated_by: Set(None),
            ..Default::default()
        }
        .insert(db)
        .await
        .must();
    }

    async fn insert_cdr(db: &DatabaseConnection, tenant_id: i64, created_at: DateTime<Utc>) {
        CallRecordActiveModel {
            tenant_id: Set(tenant_id),
            call_id: Set(format!("call-{tenant_id}-{}", created_at.timestamp())),
            direction: Set("inbound".into()),
            status: Set("completed".into()),
            started_at: Set(created_at),
            duration_secs: Set(0),
            has_transcript: Set(false),
            transcript_status: Set("none".into()),
            created_at: Set(created_at),
            updated_at: Set(created_at),
            ..Default::default()
        }
        .insert(db)
        .await
        .must();
    }

    #[tokio::test]
    async fn retention_purges_expired_rows_and_respects_legal_hold() {
        let db = test_db().await;
        let now = Utc::now();
        let old = now - Duration::days(40);
        let recent = now - Duration::days(2);
        // Tenant 2: 30-day retention; tenant 3: legal hold; tenant 4: keep forever.
        insert_policy(&db, 2, 30, false).await;
        insert_policy(&db, 3, 30, true).await;
        insert_policy(&db, 4, 0, false).await;
        insert_cdr(&db, 2, old).await;
        insert_cdr(&db, 2, recent).await;
        insert_cdr(&db, 3, old).await;
        insert_cdr(&db, 4, old).await;

        let summary = purge_expired_call_records(&db, now).await.must();
        assert_eq!(summary.held, vec![3]);
        assert_eq!(summary.deleted, vec![(2, 1)]);

        let remaining: Vec<(i64,)> = CallRecordEntity::find()
            .all(&db)
            .await
            .must()
            .into_iter()
            .map(|row| (row.tenant_id,))
            .collect();
        assert_eq!(remaining.len(), 3);
        assert!(tenant_legal_hold(&db, 3).await.must());
        assert!(!tenant_legal_hold(&db, 2).await.must());
        assert_eq!(
            count_expired_call_records(&db, now).await.must(),
            vec![(2, 0)]
        );
    }

    #[test]
    fn country_lists_are_normalized() {
        assert_eq!(
            parse_country_list(" us, cn ,US,, "),
            vec!["CN".to_string(), "US".to_string()]
        );
        assert_eq!(
            format_country_list(&["us".to_string(), "Cn".to_string(), "US".to_string()]),
            "CN,US"
        );
    }
}
