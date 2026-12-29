//! Cross-node ownership leases for trunk registration.
//!
//! A trunk with `register_enabled = true` must be registered by exactly one
//! node at a time, otherwise nodes overwrite each other's Contact binding at
//! the carrier. [`TrunkRegistrar`](super::trunk_registrar::TrunkRegistrar)
//! consults a [`TrunkLeaseStore`] to elect the registering node:
//!
//! - Redis/Valkey backend (`SET`/`GET` + Lua CAS, key TTL as a safety net).
//! - Database backend (`cluster_leases` row with conditional `UPDATE`).
//! - In-memory backend (single-node tests; not shared across processes).
//!
//! Lease keys are `trunk_lease:{trunk_name}`. A lease stores the owner node,
//! a fencing `epoch` bumped on every ownership change, and `expires_at_ms`.
//! The owner renews the lease well before expiry; once expired, any node can
//! acquire it and the previous owner's renew attempts fail.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use crate::call::runtime::redis_resp::{Connection, RedisEndpoint, Resp, cmd};
use crate::models::cluster_lease::{ActiveModel, Column, Entity};

/// Default lease time-to-live in milliseconds (90s; renewed every 30s).
pub const DEFAULT_LEASE_TTL_MS: i64 = 90_000;
/// Redis timeout for lease operations.
const REDIS_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseInfo {
    pub owner: String,
    pub epoch: i64,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseGrant {
    pub epoch: i64,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseOutcome {
    /// This node now owns (or renewed) the lease.
    Acquired(LeaseGrant),
    /// Another node holds a live lease.
    HeldByOther(LeaseInfo),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseRenewal {
    Renewed(LeaseGrant),
    /// The lease is gone, expired, or owned by another node/epoch.
    Lost { owner: Option<String> },
}

/// Shared lease backing store.
#[async_trait]
pub trait TrunkLeaseStore: Send + Sync {
    /// Acquire the lease if unowned/expired, or renew it if already owned by
    /// `node_id`. Atomic per key.
    async fn acquire(
        &self,
        trunk: &str,
        node_id: &str,
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<LeaseOutcome, String>;

    /// Renew only when `node_id` still owns the lease with `epoch` and it has
    /// not expired. Never renews another node's lease.
    async fn renew(
        &self,
        trunk: &str,
        node_id: &str,
        epoch: i64,
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<LeaseRenewal, String>;

    /// Release only when `node_id` still owns the lease with `epoch`.
    async fn release(&self, trunk: &str, node_id: &str, epoch: i64) -> Result<bool, String>;

    /// Current live owner, if any.
    async fn owner(&self, trunk: &str, now_ms: i64) -> Result<Option<LeaseInfo>, String>;
}

fn lease_key(trunk: &str) -> String {
    format!("trunk_lease:{trunk}")
}

// ── In-memory backend ───────────────────────────────────────────────────────

/// Process-local lease store (single-node deployments and unit tests).
#[derive(Debug, Default)]
pub struct MemoryTrunkLeaseStore {
    leases: StdMutex<HashMap<String, LeaseInfo>>,
}

impl MemoryTrunkLeaseStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, LeaseInfo>> {
        self.leases.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[async_trait]
impl TrunkLeaseStore for MemoryTrunkLeaseStore {
    async fn acquire(
        &self,
        trunk: &str,
        node_id: &str,
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<LeaseOutcome, String> {
        let mut leases = self.lock();
        let expires_at_ms = now_ms.saturating_add(ttl_ms);
        match leases.get_mut(trunk) {
            Some(info) if info.owner == node_id => {
                info.expires_at_ms = expires_at_ms;
                Ok(LeaseOutcome::Acquired(LeaseGrant {
                    epoch: info.epoch,
                    expires_at_ms,
                }))
            }
            Some(info) if info.expires_at_ms <= now_ms => {
                info.owner = node_id.to_string();
                info.epoch = info.epoch.saturating_add(1);
                info.expires_at_ms = expires_at_ms;
                Ok(LeaseOutcome::Acquired(LeaseGrant {
                    epoch: info.epoch,
                    expires_at_ms,
                }))
            }
            Some(info) => Ok(LeaseOutcome::HeldByOther(info.clone())),
            None => {
                let info = LeaseInfo {
                    owner: node_id.to_string(),
                    epoch: 1,
                    expires_at_ms,
                };
                leases.insert(trunk.to_string(), info.clone());
                Ok(LeaseOutcome::Acquired(LeaseGrant {
                    epoch: info.epoch,
                    expires_at_ms,
                }))
            }
        }
    }

    async fn renew(
        &self,
        trunk: &str,
        node_id: &str,
        epoch: i64,
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<LeaseRenewal, String> {
        let mut leases = self.lock();
        let expires_at_ms = now_ms.saturating_add(ttl_ms);
        match leases.get_mut(trunk) {
            Some(info) if info.owner == node_id && info.epoch == epoch && info.expires_at_ms > now_ms => {
                info.expires_at_ms = expires_at_ms;
                Ok(LeaseRenewal::Renewed(LeaseGrant {
                    epoch,
                    expires_at_ms,
                }))
            }
            Some(info) => Ok(LeaseRenewal::Lost {
                owner: Some(info.owner.clone()),
            }),
            None => Ok(LeaseRenewal::Lost { owner: None }),
        }
    }

    async fn release(&self, trunk: &str, node_id: &str, epoch: i64) -> Result<bool, String> {
        let mut leases = self.lock();
        let matches = leases
            .get(trunk)
            .is_some_and(|info| info.owner == node_id && info.epoch == epoch);
        if matches {
            leases.remove(trunk);
        }
        Ok(matches)
    }

    async fn owner(&self, trunk: &str, now_ms: i64) -> Result<Option<LeaseInfo>, String> {
        let leases = self.lock();
        Ok(leases
            .get(trunk)
            .filter(|info| info.expires_at_ms > now_ms)
            .cloned())
    }
}

// ── Database backend ────────────────────────────────────────────────────────

/// Shared-database lease store backed by `cluster_leases`.
#[derive(Clone)]
pub struct DbTrunkLeaseStore {
    db: sea_orm::DatabaseConnection,
}

impl DbTrunkLeaseStore {
    pub fn new(db: sea_orm::DatabaseConnection) -> Self {
        Self { db }
    }

    async fn current(&self, key: &str) -> Result<Option<LeaseInfo>, String> {
        use sea_orm::EntityTrait;
        let row = Entity::find_by_id(key.to_string())
            .one(&self.db)
            .await
            .map_err(|e| e.to_string())?;
        Ok(row.map(|row| LeaseInfo {
            owner: row.owner_node,
            epoch: row.epoch,
            expires_at_ms: row.expires_at_ms,
        }))
    }
}

#[async_trait]
impl TrunkLeaseStore for DbTrunkLeaseStore {
    async fn acquire(
        &self,
        trunk: &str,
        node_id: &str,
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<LeaseOutcome, String> {
        use sea_orm::sea_query::{Expr, ExprTrait};
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Set};
        let key = lease_key(trunk);
        let expires_at_ms = now_ms.saturating_add(ttl_ms);

        // Create-once path. A concurrent insert loses on the primary key; the
        // subsequent conditional UPDATE/SELECT decides the winner.
        let existing = self.current(&key).await?;
        if existing.is_none() {
            let insert = Entity::insert(ActiveModel {
                lease_key: Set(key.clone()),
                owner_node: Set(node_id.to_string()),
                epoch: Set(1),
                expires_at_ms: Set(expires_at_ms),
                updated_at: Set(chrono::Utc::now()),
            })
            .exec(&self.db)
            .await;
            if insert.is_ok() {
                return Ok(LeaseOutcome::Acquired(LeaseGrant {
                    epoch: 1,
                    expires_at_ms,
                }));
            }
        }

        // Renewal path: same owner, still live → keep epoch.
        let renewed = Entity::update_many()
            .col_expr(Column::ExpiresAtMs, Expr::value(expires_at_ms))
            .col_expr(Column::UpdatedAt, Expr::value(chrono::Utc::now()))
            .filter(Column::LeaseKey.eq(key.clone()))
            .filter(Column::OwnerNode.eq(node_id.to_string()))
            .filter(Column::ExpiresAtMs.gt(now_ms))
            .exec(&self.db)
            .await
            .map_err(|e| e.to_string())?;
        if renewed.rows_affected == 1 {
            let row = self.current(&key).await?;
            let epoch = row.map(|r| r.epoch).unwrap_or(1);
            return Ok(LeaseOutcome::Acquired(LeaseGrant {
                epoch,
                expires_at_ms,
            }));
        }

        // Takeover path: expired row → bump epoch and claim.
        let taken = Entity::update_many()
            .col_expr(Column::OwnerNode, Expr::value(node_id.to_string()))
            .col_expr(Column::Epoch, Expr::col(Column::Epoch).add(1))
            .col_expr(Column::ExpiresAtMs, Expr::value(expires_at_ms))
            .col_expr(Column::UpdatedAt, Expr::value(chrono::Utc::now()))
            .filter(Column::LeaseKey.eq(key.clone()))
            .filter(Column::ExpiresAtMs.lte(now_ms))
            .exec(&self.db)
            .await
            .map_err(|e| e.to_string())?;
        if taken.rows_affected == 1 {
            let row = self.current(&key).await?;
            let epoch = row.map(|r| r.epoch).unwrap_or(1);
            return Ok(LeaseOutcome::Acquired(LeaseGrant {
                epoch,
                expires_at_ms,
            }));
        }

        match self.current(&key).await? {
            Some(info) if info.owner == node_id && info.expires_at_ms <= now_ms => {
                // Row owned by us but expired and the takeover UPDATE lost a
                // race to another writer; report current state.
                Ok(LeaseOutcome::HeldByOther(info))
            }
            Some(info) => Ok(LeaseOutcome::HeldByOther(info)),
            None => Err("lease row disappeared during acquire".to_string()),
        }
    }

    async fn renew(
        &self,
        trunk: &str,
        node_id: &str,
        epoch: i64,
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<LeaseRenewal, String> {
        use sea_orm::sea_query::Expr;
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
        let key = lease_key(trunk);
        let expires_at_ms = now_ms.saturating_add(ttl_ms);
        let updated = Entity::update_many()
            .col_expr(Column::ExpiresAtMs, Expr::value(expires_at_ms))
            .col_expr(Column::UpdatedAt, Expr::value(chrono::Utc::now()))
            .filter(Column::LeaseKey.eq(key.clone()))
            .filter(Column::OwnerNode.eq(node_id.to_string()))
            .filter(Column::Epoch.eq(epoch))
            .filter(Column::ExpiresAtMs.gt(now_ms))
            .exec(&self.db)
            .await
            .map_err(|e| e.to_string())?;
        if updated.rows_affected == 1 {
            return Ok(LeaseRenewal::Renewed(LeaseGrant {
                epoch,
                expires_at_ms,
            }));
        }
        let owner = self.current(&key).await?.map(|info| info.owner);
        Ok(LeaseRenewal::Lost { owner })
    }

    async fn release(&self, trunk: &str, node_id: &str, epoch: i64) -> Result<bool, String> {
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
        let key = lease_key(trunk);
        let deleted = Entity::delete_many()
            .filter(Column::LeaseKey.eq(key))
            .filter(Column::OwnerNode.eq(node_id.to_string()))
            .filter(Column::Epoch.eq(epoch))
            .exec(&self.db)
            .await
            .map_err(|e| e.to_string())?;
        Ok(deleted.rows_affected > 0)
    }

    async fn owner(&self, trunk: &str, now_ms: i64) -> Result<Option<LeaseInfo>, String> {
        let key = lease_key(trunk);
        Ok(self
            .current(&key)
            .await?
            .filter(|info| info.expires_at_ms > now_ms))
    }
}

// ── Redis/Valkey backend ────────────────────────────────────────────────────

/// `KEYS[1]` lease key; `ARGV` = node_id, ttl_ms, now_ms.
/// Returns `{1, owner, epoch, expires_at_ms}` on acquire/renew or
/// `{0, owner, epoch, expires_at_ms}` when held by another node.
const ACQUIRE_SCRIPT: &str = r#"-- rustpbx:trunk_lease_acquire
local existing = redis.call('GET', KEYS[1])
local node = ARGV[1]
local ttl = tonumber(ARGV[2])
local now = tonumber(ARGV[3])
local expires = now + ttl
if existing then
    local ok, d = pcall(cjson.decode, existing)
    if ok and type(d) == 'table' then
        local owner = tostring(d['owner'] or '')
        local epoch = tonumber(d['epoch']) or 1
        local stored_exp = tonumber(d['expires_at_ms']) or 0
        if owner == node then
            redis.call('SET', KEYS[1], cjson.encode({owner=node, epoch=epoch, expires_at_ms=expires}), 'PX', ttl)
            return {1, node, tostring(epoch), tostring(expires)}
        end
        if stored_exp <= now then
            epoch = epoch + 1
            redis.call('SET', KEYS[1], cjson.encode({owner=node, epoch=epoch, expires_at_ms=expires}), 'PX', ttl)
            return {1, node, tostring(epoch), tostring(expires)}
        end
        return {0, owner, tostring(epoch), tostring(stored_exp)}
    end
end
redis.call('SET', KEYS[1], cjson.encode({owner=node, epoch=1, expires_at_ms=expires}), 'PX', ttl)
return {1, node, '1', tostring(expires)}
"#;

/// `KEYS[1]` lease key; `ARGV` = node_id, epoch, ttl_ms, now_ms.
/// Returns `{1, owner}` when renewed or `{0, current_owner}` when lost.
const RENEW_SCRIPT: &str = r#"-- rustpbx:trunk_lease_renew
local existing = redis.call('GET', KEYS[1])
if not existing then
    return {0, ''}
end
local ok, d = pcall(cjson.decode, existing)
if not ok or type(d) ~= 'table' then
    return {0, ''}
end
local owner = tostring(d['owner'] or '')
local epoch = tonumber(d['epoch']) or 0
local stored_exp = tonumber(d['expires_at_ms']) or 0
if owner ~= ARGV[1] or epoch ~= tonumber(ARGV[2]) or stored_exp <= tonumber(ARGV[4]) then
    return {0, owner}
end
local ttl = tonumber(ARGV[3])
local expires = tonumber(ARGV[4]) + ttl
redis.call('SET', KEYS[1], cjson.encode({owner=owner, epoch=epoch, expires_at_ms=expires}), 'PX', ttl)
return {1, owner}
"#;

/// `KEYS[1]` lease key; `ARGV` = node_id, epoch. Deletes only when both match.
const RELEASE_SCRIPT: &str = r#"-- rustpbx:trunk_lease_release
local existing = redis.call('GET', KEYS[1])
if not existing then
    return 0
end
local ok, d = pcall(cjson.decode, existing)
if not ok or type(d) ~= 'table' then
    return 0
end
if tostring(d['owner'] or '') == ARGV[1] and tostring(d['epoch'] or '') == ARGV[2] then
    return redis.call('DEL', KEYS[1])
end
return 0
"#;

/// Redis/Valkey lease store (RESP2, shared with the session registry client).
pub struct RedisTrunkLeaseStore {
    endpoint: RedisEndpoint,
    prefix: String,
    conn: tokio::sync::Mutex<Option<Connection>>,
}

impl RedisTrunkLeaseStore {
    pub fn new(url: &str, prefix: impl Into<String>) -> Result<Self, String> {
        let endpoint = RedisEndpoint::parse(url)?;
        let prefix = prefix.into();
        let prefix = if prefix.is_empty() {
            "rustpbx:".to_string()
        } else if prefix.ends_with(':') {
            prefix
        } else {
            format!("{prefix}:")
        };
        Ok(Self {
            endpoint,
            prefix,
            conn: tokio::sync::Mutex::new(None),
        })
    }

    fn key(&self, trunk: &str) -> String {
        format!("{}{}", self.prefix, lease_key(trunk))
    }

    async fn execute(&self, script: &str, key: &str, args: &[&str]) -> Result<Vec<Resp>, String> {
        let mut command = Vec::with_capacity(args.len() + 3);
        command.push("EVAL".to_string());
        command.push(script.to_string());
        command.push("1".to_string());
        command.push(key.to_string());
        command.extend(args.iter().map(|a| (*a).to_string()));

        let mut guard = self.conn.lock().await;
        let attempt: Result<Vec<Resp>, String> = async {
            if guard.is_none() {
                let connect =
                    tokio::time::timeout(REDIS_TIMEOUT, Connection::connect(&self.endpoint)).await;
                match connect {
                    Ok(Ok(conn)) => *guard = Some(conn),
                    Ok(Err(e)) => return Err(format!("redis connect failed: {e}")),
                    Err(_) => return Err("redis connect timed out".to_string()),
                }
            }
            let Some(conn) = guard.as_mut() else {
                return Err("redis connection missing".to_string());
            };
            let replies = tokio::time::timeout(REDIS_TIMEOUT, conn.roundtrip(&[command]))
                .await
                .map_err(|_| "redis request timed out".to_string())?
                .map_err(|e| format!("redis request failed: {e}"))?;
            let reply = replies
                .into_iter()
                .next()
                .ok_or_else(|| "redis returned no reply".to_string())?;
            match reply {
                Resp::Error(message) => Err(format!("redis script error: {message}")),
                Resp::Array(Some(items)) => Ok(items),
                other => Err(format!("unexpected redis script reply: {other:?}")),
            }
        }
        .await;
        if attempt.is_err() {
            // Drop the connection so the next attempt reconnects cleanly.
            *guard = None;
        }
        attempt
    }
}

fn resp_item_to_string(item: &Resp) -> Option<String> {
    match item {
        Resp::Bulk(Some(bytes)) => Some(String::from_utf8_lossy(bytes).into_owned()),
        Resp::Simple(text) => Some(text.clone()),
        Resp::Integer(value) => Some(value.to_string()),
        Resp::Bulk(None) | Resp::Array(_) => None,
        Resp::Error(_) => None,
    }
}

fn resp_item_to_i64(item: &Resp) -> Option<i64> {
    match item {
        Resp::Integer(value) => Some(*value),
        Resp::Bulk(Some(bytes)) => String::from_utf8_lossy(bytes).parse::<i64>().ok(),
        Resp::Simple(text) => text.parse::<i64>().ok(),
        Resp::Bulk(None) | Resp::Array(_) | Resp::Error(_) => None,
    }
}

#[async_trait]
impl TrunkLeaseStore for RedisTrunkLeaseStore {
    async fn acquire(
        &self,
        trunk: &str,
        node_id: &str,
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<LeaseOutcome, String> {
        let key = self.key(trunk);
        let ttl = ttl_ms.max(1).to_string();
        let now = now_ms.to_string();
        let items = self
            .execute(ACQUIRE_SCRIPT, &key, &[node_id, ttl.as_str(), now.as_str()])
            .await?;
        if items.len() < 4 {
            return Err("redis trunk lease reply malformed".to_string());
        }
        let acquired = resp_item_to_i64(&items[0]).unwrap_or(0) == 1;
        let owner = resp_item_to_string(&items[1]).unwrap_or_default();
        let epoch = resp_item_to_i64(&items[2]).unwrap_or(0);
        let expires_at_ms = resp_item_to_i64(&items[3]).unwrap_or(0);
        if acquired {
            Ok(LeaseOutcome::Acquired(LeaseGrant {
                epoch,
                expires_at_ms,
            }))
        } else {
            Ok(LeaseOutcome::HeldByOther(LeaseInfo {
                owner,
                epoch,
                expires_at_ms,
            }))
        }
    }

    async fn renew(
        &self,
        trunk: &str,
        node_id: &str,
        epoch: i64,
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<LeaseRenewal, String> {
        let key = self.key(trunk);
        let epoch = epoch.to_string();
        let ttl = ttl_ms.max(1).to_string();
        let now = now_ms.to_string();
        let items = self
            .execute(RENEW_SCRIPT, &key, &[node_id, epoch.as_str(), ttl.as_str(), now.as_str()])
            .await?;
        if items.len() < 2 {
            return Err("redis trunk lease renew reply malformed".to_string());
        }
        let renewed = resp_item_to_i64(&items[0]).unwrap_or(0) == 1;
        let owner = resp_item_to_string(&items[1]).filter(|o| !o.is_empty());
        if renewed {
            Ok(LeaseRenewal::Renewed(LeaseGrant {
                epoch: epoch.parse::<i64>().unwrap_or(0),
                expires_at_ms: now_ms.saturating_add(ttl_ms),
            }))
        } else {
            Ok(LeaseRenewal::Lost { owner })
        }
    }

    async fn release(&self, trunk: &str, node_id: &str, epoch: i64) -> Result<bool, String> {
        let key = self.key(trunk);
        let epoch = epoch.to_string();
        let mut guard = self.conn.lock().await;
        let command = vec![
            cmd(&["EVAL", RELEASE_SCRIPT, "1", &key, node_id, &epoch]),
        ];
        let attempt: Result<bool, String> = async {
            if guard.is_none() {
                let connect =
                    tokio::time::timeout(REDIS_TIMEOUT, Connection::connect(&self.endpoint)).await;
                match connect {
                    Ok(Ok(conn)) => *guard = Some(conn),
                    Ok(Err(e)) => return Err(format!("redis connect failed: {e}")),
                    Err(_) => return Err("redis connect timed out".to_string()),
                }
            }
            let Some(conn) = guard.as_mut() else {
                return Err("redis connection missing".to_string());
            };
            let replies = tokio::time::timeout(REDIS_TIMEOUT, conn.roundtrip(&command))
                .await
                .map_err(|_| "redis request timed out".to_string())?
                .map_err(|e| format!("redis request failed: {e}"))?;
            match replies.into_iter().next() {
                Some(Resp::Integer(n)) => Ok(n > 0),
                Some(Resp::Error(message)) => Err(format!("redis script error: {message}")),
                other => Err(format!("unexpected redis script reply: {other:?}")),
            }
        }
        .await;
        if attempt.is_err() {
            *guard = None;
        }
        attempt
    }

    async fn owner(&self, trunk: &str, now_ms: i64) -> Result<Option<LeaseInfo>, String> {
        let key = self.key(trunk);
        let mut guard = self.conn.lock().await;
        let command = vec![cmd(&["GET", &key])];
        let attempt: Result<Option<String>, String> = async {
            if guard.is_none() {
                let connect =
                    tokio::time::timeout(REDIS_TIMEOUT, Connection::connect(&self.endpoint)).await;
                match connect {
                    Ok(Ok(conn)) => *guard = Some(conn),
                    Ok(Err(e)) => return Err(format!("redis connect failed: {e}")),
                    Err(_) => return Err("redis connect timed out".to_string()),
                }
            }
            let Some(conn) = guard.as_mut() else {
                return Err("redis connection missing".to_string());
            };
            let replies = tokio::time::timeout(REDIS_TIMEOUT, conn.roundtrip(&command))
                .await
                .map_err(|_| "redis request timed out".to_string())?
                .map_err(|e| format!("redis request failed: {e}"))?;
            match replies.into_iter().next() {
                Some(Resp::Bulk(Some(bytes))) => {
                    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
                }
                Some(Resp::Bulk(None)) => Ok(None),
                Some(Resp::Error(message)) => Err(format!("redis error: {message}")),
                other => Err(format!("unexpected redis reply: {other:?}")),
            }
        }
        .await;
        if attempt.is_err() {
            *guard = None;
        }
        match attempt? {
            Some(raw) => {
                let stored: StoredLease = serde_json::from_str(&raw)
                    .map_err(|e| format!("invalid stored trunk lease: {e}"))?;
                if stored.expires_at_ms > now_ms {
                    Ok(Some(stored.into_info()))
                } else {
                    Ok(None)
                }
            }
            None => Ok(None),
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct StoredLease {
    owner: String,
    epoch: i64,
    expires_at_ms: i64,
}

impl StoredLease {
    fn into_info(self) -> LeaseInfo {
        LeaseInfo {
            owner: self.owner,
            epoch: self.epoch,
            expires_at_ms: self.expires_at_ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::migration::Migrator;
    use sea_orm::{ConnectionTrait, Database};
    use sea_orm_migration::MigratorTrait;

    trait LeaseResultExt<T> {
        fn lease(self) -> anyhow::Result<T>;
    }

    impl<T> LeaseResultExt<T> for Result<T, String> {
        fn lease(self) -> anyhow::Result<T> {
            self.map_err(anyhow::Error::msg)
        }
    }

    async fn sqlite_db() -> anyhow::Result<sea_orm::DatabaseConnection> {
        let mut opts = sea_orm::ConnectOptions::new("sqlite::memory:");
        opts.max_connections(1);
        let db = Database::connect(opts).await?;
        Migrator::up(&db, None).await?;
        Ok(db)
    }

    async fn exercise_lease_semantics(store: &dyn TrunkLeaseStore) -> anyhow::Result<()> {
        let t0 = 1_000_000i64;
        let ttl = 90_000i64;

        // First writer wins.
        match store.acquire("carrier", "node-a", ttl, t0).await.lease()? {
            LeaseOutcome::Acquired(grant) => {
                assert_eq!(grant.epoch, 1);
                assert_eq!(grant.expires_at_ms, t0 + ttl);
            }
            other => anyhow::bail!("node-a should acquire fresh lease, got {other:?}"),
        }
        // Second node is denied while the lease is live.
        match store.acquire("carrier", "node-b", ttl, t0 + 1_000).await.lease()? {
            LeaseOutcome::HeldByOther(info) => {
                assert_eq!(info.owner, "node-a");
                assert_eq!(info.epoch, 1);
            }
            other => anyhow::bail!("node-b must be rejected, got {other:?}"),
        }
        // Owner renews before expiry: same epoch, refreshed expiry.
        match store
            .renew("carrier", "node-a", 1, ttl, t0 + 10_000)
            .await.lease()?
        {
            LeaseRenewal::Renewed(grant) => {
                assert_eq!(grant.epoch, 1);
                assert_eq!(grant.expires_at_ms, t0 + 10_000 + ttl);
            }
            other => anyhow::bail!("node-a renewal should succeed, got {other:?}"),
        }
        // Wrong epoch or wrong owner cannot renew.
        assert!(matches!(
            store.renew("carrier", "node-a", 2, ttl, t0 + 11_000).await.lease()?,
            LeaseRenewal::Lost { .. }
        ));
        assert!(matches!(
            store.renew("carrier", "node-b", 1, ttl, t0 + 11_000).await.lease()?,
            LeaseRenewal::Lost { .. }
        ));
        // Non-owner cannot release.
        assert!(!store.release("carrier", "node-b", 1).await.lease()?);

        // After expiry, another node takes over and bumps the epoch.
        let after_expiry = t0 + 10_000 + ttl + 1;
        match store.acquire("carrier", "node-b", ttl, after_expiry).await.lease()? {
            LeaseOutcome::Acquired(grant) => {
                assert_eq!(grant.epoch, 2, "takeover must bump the fencing epoch");
                assert_eq!(grant.expires_at_ms, after_expiry + ttl);
            }
            other => anyhow::bail!("node-b should take over expired lease, got {other:?}"),
        }
        // The previous owner notices on renewal and cannot release.
        assert!(matches!(
            store.renew("carrier", "node-a", 1, ttl, after_expiry + 1).await.lease()?,
            LeaseRenewal::Lost { .. }
        ));
        assert!(!store.release("carrier", "node-a", 1).await.lease()?);
        let info = store
            .owner("carrier", after_expiry + 1)
            .await.lease()?
            .ok_or_else(|| anyhow::anyhow!("owner missing after takeover"))?;
        assert_eq!(info.owner, "node-b");
        assert_eq!(info.epoch, 2);

        // Releases only with the current owner + epoch.
        assert!(!store.release("carrier", "node-b", 1).await.lease()?);
        assert!(store.release("carrier", "node-b", 2).await.lease()?);
        assert!(store.owner("carrier", after_expiry + 2).await.lease()?.is_none());

        // Expired row is invisible to owner lookups.
        match store.acquire("carrier", "node-c", ttl, t0).await.lease()? {
            LeaseOutcome::Acquired(_) => {}
            other => anyhow::bail!("node-c should acquire released lease, got {other:?}"),
        }
        assert!(
            store.owner("carrier", t0 + ttl + 1).await.lease()?.is_none(),
            "expired lease must not report an owner"
        );
        Ok(())
    }

    #[tokio::test]
    async fn memory_store_lease_lifecycle() -> anyhow::Result<()> {
        let store = MemoryTrunkLeaseStore::new();
        exercise_lease_semantics(&store).await
    }

    #[tokio::test]
    async fn db_store_lease_lifecycle() -> anyhow::Result<()> {
        let db = sqlite_db().await?;
        let store = DbTrunkLeaseStore::new(db.clone());
        exercise_lease_semantics(&store).await?;

        // Different trunk names use independent lease keys.
        let t0 = 2_000_000i64;
        let first = store.acquire("trunk-one", "node-a", 90_000, t0).await.lease()?;
        let second = store.acquire("trunk-two", "node-b", 90_000, t0).await.lease()?;
        assert!(matches!(first, LeaseOutcome::Acquired(_)));
        assert!(matches!(second, LeaseOutcome::Acquired(_)));
        // The schema is created idempotently by the shared migrator.
        let count = db
            .query_one_raw(sea_orm::Statement::from_string(
                db.get_database_backend(),
                "SELECT COUNT(*) AS c FROM cluster_leases",
            ))
            .await?
            .and_then(|row| row.try_get::<i64>("", "c").ok())
            .unwrap_or(-1);
        assert_eq!(count, 3, "carrier, trunk-one and trunk-two lease rows exist");
        Ok(())
    }

    #[tokio::test]
    async fn redis_lease_store_requires_redis_url() {
        assert!(RedisTrunkLeaseStore::new("rediss://127.0.0.1:6379", "p").is_err());
        assert!(RedisTrunkLeaseStore::new("http://127.0.0.1:6379", "p").is_err());
        let store = RedisTrunkLeaseStore::new("redis://127.0.0.1:6379/15", "rustpbx:itest:");
        assert!(store.is_ok());
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires RUSTPBX_TEST_REDIS_URL pointing at a real Redis/Valkey instance"]
    async fn real_redis_trunk_lease_lifecycle() -> anyhow::Result<()> {
        let url = std::env::var("RUSTPBX_TEST_REDIS_URL")
            .map_err(|_| anyhow::anyhow!("RUSTPBX_TEST_REDIS_URL must be set"))?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let prefix = format!("rustpbx:llease:{}:{stamp}:", std::process::id());
        let store = RedisTrunkLeaseStore::new(&url, prefix).lease()?;
        let ttl = 60_000i64;
        let t0 = 3_000_000i64;
        let outcome = store.acquire("carrier", "node-a", ttl, t0).await.lease()?;
        let LeaseOutcome::Acquired(grant) = outcome else {
            anyhow::bail!("expected node-a acquire, got {outcome:?}");
        };
        assert_eq!(grant.epoch, 1);
        let held = store.acquire("carrier", "node-b", ttl, t0 + 1).await.lease()?;
        assert!(matches!(held, LeaseOutcome::HeldByOther(info) if info.owner == "node-a"));
        let renewed = store.renew("carrier", "node-a", 1, ttl, t0 + 1000).await.lease()?;
        assert!(matches!(renewed, LeaseRenewal::Renewed(_)));
        let lost = store.renew("carrier", "node-a", 2, ttl, t0 + 1000).await.lease()?;
        assert!(matches!(lost, LeaseRenewal::Lost { .. }));
        // Renewal at t0 + 1000 extended the expiry to t0 + 1000 + ttl.
        let taken = store
            .acquire("carrier", "node-b", ttl, t0 + 1000 + ttl + 1)
            .await
            .lease()?;
        let LeaseOutcome::Acquired(info) = taken else {
            anyhow::bail!("expected node-b takeover, got {taken:?}");
        };
        assert_eq!(info.epoch, 2);
        assert!(!store.release("carrier", "node-a", 1).await.lease()?);
        assert!(store.release("carrier", "node-b", 2).await.lease()?);
        assert!(store
            .owner("carrier", t0 + 1000 + ttl + 2)
            .await
            .lease()?
            .is_none());
        Ok(())
    }
}
