//! Redis/Valkey-backed SIP AOR locator.
//!
//! Shares registration bindings across cluster nodes so a REGISTER handled by
//! one node is routable by every other node. Storage layout:
//!
//! - One Redis hash per normalized identity:
//!   `{prefix}locator:aor:{identifier}` where `identifier` is
//!   `username` or `username@realm` (local realms collapse to `localhost`,
//!   mirroring [`super::locator_db::DbLocator`]).
//! - Hash field: `Location::binding_key()` (AoR, or AoR + instance/gruu).
//! - Hash value: JSON projection of the registration ([`StoredBinding`]),
//!   preserving the same fields the DB locator persists (AoR, expiry,
//!   destination/transport, last-modified epoch, WebRTC flag, registered
//!   username/realm/AoR, instance id, user agent, home proxy).
//! - Key-level safety TTL: derived from the latest binding deadline
//!   (`last_modified + expires + grace`) plus a 120s margin, never shorter
//!   than the configured `ttl_secs` floor. Bindings themselves are always
//!   checked against `LOCATOR_EXPIRE_GRACE_SECS` on read.
//!
//! Per-identity mutations (`register`, `expires=0` removal, same-instance
//! destination repair) run inside a single Lua script so concurrent writers
//! on different nodes cannot interleave. Cross-identity operations (lookup
//! fallbacks, address/user wide unregisters, expiry sweeps, stats, dump) scan
//! the locator key space with `SCAN` + pipelined `HGETALL` and delete only
//! snapshots that still match byte-for-byte (compare-and-delete Lua), so a
//! concurrent refresh is never lost.

use super::locator::{
    ActiveRegistrationSnapshot, Locator, LocatorEvent, LocatorEventLock, LocatorEventSender,
    LocatorOfflineReason, LocatorStats, RealmChecker, choose_registered_aor,
    invalid_host_fallback, is_location_expired, is_within_unregister_grace,
    locations_without_active_bindings, now_epoch_secs, realm_matches, sort_locations_by_recency,
    uri_matches, uri_user_matches,
};
use super::locator_db::{decode_sip_addr, encode_sip_addr, parse_transport_token};
use crate::call::runtime::redis_resp::{Connection, RedisEndpoint, Resp, cmd};
use crate::call::{LOCATOR_EXPIRE_GRACE_SECS, Location};
use anyhow::Result;
use async_trait::async_trait;
use parking_lot::Mutex;
use rsipstack::sip::Uri;
use rsipstack::transport::SipAddr;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

/// Redis command timeout for locator operations.
const REDIS_TIMEOUT: Duration = Duration::from_secs(2);
/// `SCAN` page size for identity scans.
const SCAN_COUNT: &str = "500";
/// Maximum number of pipelined `HGETALL` commands per roundtrip.
const HGETALL_CHUNK: usize = 256;

/// Per-identity register script.
///
/// `KEYS[1]` identity hash; `ARGV`:
/// `binding_key`, `payload_json`, `expires`, `instance_id`, `aor`,
/// `destination`, `transport`, `now_epoch`, `grace_secs`, `ttl_floor_secs`.
///
/// - `expires <= 0` removes every field matching the binding key or AoR
///   (mirrors `MemoryLocator` binding removal and `DbLocator` AoR deletion).
/// - `expires > 0` updates the destination of a live sibling binding with the
///   same `instance_id` (rapid-reconnect repair, scoped to this identity),
///   stores the binding, and refreshes the key-level safety TTL.
const REGISTER_SCRIPT: &str = r#"-- rustpbx:locator_register
local key = KEYS[1]
local binding = ARGV[1]
local payload = ARGV[2]
local expires = tonumber(ARGV[3]) or 0
local instance_id = ARGV[4]
local aor = ARGV[5]
local dest = ARGV[6]
local transport = ARGV[7]
local now = tonumber(ARGV[8]) or 0
local grace = tonumber(ARGV[9]) or 0
local ttl_floor = tonumber(ARGV[10]) or 0

local fields = redis.call('HGETALL', key)

if expires <= 0 then
    local removed = 0
    local i = 1
    while i <= #fields do
        local field = fields[i]
        local raw = fields[i + 1]
        local drop = (field == binding)
        if not drop then
            local ok, d = pcall(cjson.decode, raw)
            if ok and type(d) == 'table' and tostring(d['aor'] or '') == aor then
                drop = true
            end
        end
        if drop then
            redis.call('HDEL', key, field)
            removed = removed + 1
        end
        i = i + 2
    end
    if redis.call('HLEN', key) == 0 then
        redis.call('DEL', key)
    end
    return removed
end

if instance_id ~= '' then
    local i = 1
    while i <= #fields do
        local field = fields[i]
        local raw = fields[i + 1]
        if field ~= binding then
            local ok, d = pcall(cjson.decode, raw)
            if ok and type(d) == 'table' and d['instance_id'] ~= nil
                and tostring(d['instance_id']) == instance_id then
                local exp = tonumber(d['expires']) or 0
                local lm = tonumber(d['last_modified']) or 0
                local expired = exp > 0 and (now - lm) >= (exp + grace)
                if not expired then
                    d['destination'] = dest
                    d['transport'] = transport
                    redis.call('HSET', key, field, cjson.encode(d))
                    break
                end
            end
        end
        i = i + 2
    end
end

redis.call('HSET', key, binding, payload)

local deadline = now + 1
local ok, d = pcall(cjson.decode, payload)
if ok and type(d) == 'table' then
    local exp = tonumber(d['expires']) or 0
    local lm = tonumber(d['last_modified']) or 0
    local end_ts = lm + exp + grace
    if end_ts > deadline then deadline = end_ts end
end
local i = 1
while i <= #fields do
    local raw = fields[i + 1]
    local ok2, d2 = pcall(cjson.decode, raw)
    if ok2 and type(d2) == 'table' then
        local exp = tonumber(d2['expires']) or 0
        local lm = tonumber(d2['last_modified']) or 0
        local end_ts = lm + exp + grace
        if end_ts > deadline then deadline = end_ts end
    end
    i = i + 2
end
local ttl = deadline - now + 120
if ttl < ttl_floor then ttl = ttl_floor end
if ttl > 0 then
    redis.call('PEXPIRE', key, ttl * 1000)
end
return 1
"#;

/// Compare-and-delete one hash field. `KEYS[1]` hash; `ARGV[1]` field;
/// `ARGV[2]` exact stored value. Returns 1 when deleted, 0 when the value
/// changed (concurrent refresh) or disappeared.
const CAS_HDEL_SCRIPT: &str = r#"-- rustpbx:locator_cas_hdel
if redis.call('HGET', KEYS[1], ARGV[1]) == ARGV[2] then
    redis.call('HDEL', KEYS[1], ARGV[1])
    if redis.call('HLEN', KEYS[1]) == 0 then
        redis.call('DEL', KEYS[1])
    end
    return 1
end
return 0
"#;

/// JSON projection of a persisted registration (same field set the DB locator
/// stores; contact/path/credential are rebuilt as `None` on read).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredBinding {
    aor: String,
    expires: i64,
    #[serde(default)]
    destination: Option<String>,
    #[serde(default)]
    transport: Option<String>,
    last_modified: i64,
    #[serde(default)]
    supports_webrtc: bool,
    username: String,
    #[serde(default)]
    realm: String,
    #[serde(default)]
    registered_aor: Option<String>,
    #[serde(default)]
    instance_id: Option<String>,
    #[serde(default)]
    user_agent: Option<String>,
    #[serde(default)]
    home_proxy: Option<String>,
}

impl StoredBinding {
    fn from_location(
        username: &str,
        realm: &str,
        location: &Location,
        now_epoch: i64,
        now_instant: Instant,
    ) -> Result<Self> {
        let Some(destination) = location.destination.as_ref() else {
            return Err(anyhow::anyhow!("Cannot register location without destination"));
        };
        let transport = destination.r#type.or(location.transport).unwrap_or_default();
        let last_modified = match location.last_modified {
            Some(instant) => {
                now_epoch - now_instant.saturating_duration_since(instant).as_secs() as i64
            }
            None => now_epoch,
        };
        Ok(Self {
            aor: location.aor.to_string(),
            expires: location.expires as i64,
            destination: Some(encode_sip_addr(destination)),
            transport: Some(transport.to_string()),
            last_modified,
            supports_webrtc: location.supports_webrtc,
            username: username.to_string(),
            realm: realm.to_string(),
            registered_aor: location.registered_aor.as_ref().map(|aor| aor.to_string()),
            instance_id: location.instance_id.clone(),
            user_agent: location.user_agent.clone(),
            home_proxy: location.home_proxy.as_ref().map(encode_sip_addr),
        })
    }
}

/// Structurally identical to [`DbLocator`]'s row, but no schema: data lives in
/// Redis hashes shared by all cluster nodes.
pub struct RedisLocator {
    endpoint: RedisEndpoint,
    prefix: String,
    key_ttl_floor_secs: i64,
    conn: tokio::sync::Mutex<Option<Connection>>,
    realm_checker: Mutex<Option<RealmChecker>>,
    event_sender: Mutex<Option<LocatorEventSender>>,
    event_lock: Mutex<Option<LocatorEventLock>>,
}

struct LoadedEntry {
    key: String,
    identifier: String,
    field: String,
    raw: String,
    binding: StoredBinding,
}

impl RedisLocator {
    /// Build a locator for a `redis://` URL without opening a connection yet.
    /// Call [`Self::ping`] (or use `create_locator_with_migrate`) to fail fast
    /// when the shared store is unreachable.
    pub fn new(url: &str, prefix: Option<&str>, ttl_secs: Option<u64>) -> Result<Self> {
        let endpoint = RedisEndpoint::parse(url).map_err(anyhow::Error::msg)?;
        let prefix = prefix.unwrap_or("rustpbx:").trim().to_string();
        let prefix = if prefix.is_empty() {
            "rustpbx:".to_string()
        } else if prefix.ends_with(':') {
            prefix
        } else {
            format!("{prefix}:")
        };
        let key_ttl_floor_secs = ttl_secs.map(|v| v.min(i64::MAX as u64) as i64).unwrap_or(0);
        Ok(Self {
            endpoint,
            prefix,
            key_ttl_floor_secs,
            conn: tokio::sync::Mutex::new(None),
            realm_checker: Mutex::new(None),
            event_sender: Mutex::new(None),
            event_lock: Mutex::new(None),
        })
    }

    /// Key prefix in use (always ends with `:`).
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// Verify the Redis/Valkey endpoint answers `PING`.
    pub async fn ping(&self) -> Result<()> {
        let replies = self.roundtrip(&[cmd(&["PING"])]).await?;
        match replies.into_iter().next() {
            Some(Resp::Simple(text)) if text == "PONG" => Ok(()),
            Some(Resp::Bulk(Some(bytes))) if bytes.as_slice() == b"PONG" => Ok(()),
            other => Err(anyhow::anyhow!("unexpected redis PING reply: {other:?}")),
        }
    }

    fn hash_key(&self, identifier: &str) -> String {
        format!("{}locator:aor:{}", self.prefix, identifier)
    }

    fn identifier_from_key(&self, key: &str) -> String {
        let start = format!("{}locator:aor:", self.prefix);
        key.strip_prefix(&start).unwrap_or(key).to_string()
    }

    async fn roundtrip(&self, commands: &[Vec<String>]) -> Result<Vec<Resp>> {
        let mut guard = self.conn.lock().await;
        let attempt: std::result::Result<Vec<Resp>, String> = async {
            if guard.is_none() {
                let connect =
                    tokio::time::timeout(REDIS_TIMEOUT, Connection::connect(&self.endpoint)).await;
                match connect {
                    Ok(Ok(conn)) => *guard = Some(conn),
                    Ok(Err(err)) => return Err(format!("redis locator connect failed: {err}")),
                    Err(_) => return Err("redis locator connect timed out".to_string()),
                }
            }
            let Some(conn) = guard.as_mut() else {
                return Err("redis locator connection missing".to_string());
            };
            let replies = tokio::time::timeout(REDIS_TIMEOUT, conn.roundtrip(commands))
                .await
                .map_err(|_| "redis locator request timed out".to_string())?
                .map_err(|err| format!("redis locator request failed: {err}"))?;
            for reply in &replies {
                if let Resp::Error(message) = reply {
                    return Err(format!("redis locator command failed: {message}"));
                }
            }
            Ok(replies)
        }
        .await;
        match attempt {
            Ok(replies) => Ok(replies),
            Err(message) => {
                // Drop the connection so the next call reconnects cleanly.
                *guard = None;
                Err(anyhow::anyhow!(message))
            }
        }
    }

    async fn normalize_identity(
        &self,
        username: &str,
        realm: Option<&str>,
    ) -> Option<(String, String)> {
        let username = username.trim().to_ascii_lowercase();
        if username.is_empty() {
            return None;
        }
        let realm_key = match realm {
            Some(realm) if !realm.trim().is_empty() => {
                let realm = realm.trim();
                if self.is_local_realm(realm).await {
                    "localhost".to_string()
                } else {
                    realm.to_ascii_lowercase()
                }
            }
            _ => String::new(),
        };
        Some((username, realm_key))
    }

    async fn scan_keys_matching(&self, pattern: &str) -> Result<Vec<String>> {
        let mut cursor = "0".to_string();
        let mut keys: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut pages = 0usize;
        loop {
            let replies = self
                .roundtrip(&[cmd(&["SCAN", &cursor, "MATCH", pattern, "COUNT", SCAN_COUNT])])
                .await?;
            let mut top = replies
                .into_iter()
                .next()
                .and_then(resp_items)
                .ok_or_else(|| anyhow::anyhow!("redis SCAN reply malformed"))?;
            if top.len() < 2 {
                return Err(anyhow::anyhow!("redis SCAN reply missing cursor or keys"));
            }
            let key_reply = top.pop().unwrap_or(Resp::Array(None));
            let next = top
                .first()
                .and_then(resp_string)
                .ok_or_else(|| anyhow::anyhow!("redis SCAN reply missing cursor"))?;
            let key_items =
                resp_items(key_reply).ok_or_else(|| anyhow::anyhow!("redis SCAN reply missing keys"))?;
            for item in key_items {
                if let Some(key) = resp_string(&item)
                    && seen.insert(key.clone())
                {
                    keys.push(key);
                }
            }
            if next == "0" {
                break;
            }
            cursor = next;
            pages += 1;
            if pages > 100_000 {
                return Err(anyhow::anyhow!("redis SCAN did not terminate"));
            }
        }
        Ok(keys)
    }

    async fn scan_keys(&self) -> Result<Vec<String>> {
        let pattern = format!("{}locator:aor:*", self.prefix);
        self.scan_keys_matching(&pattern).await
    }

    async fn load_hashes(&self, keys: &[String]) -> Result<Vec<(String, Vec<(String, String)>)>> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(keys.len());
        for chunk in keys.chunks(HGETALL_CHUNK) {
            let commands: Vec<Vec<String>> =
                chunk.iter().map(|key| cmd(&["HGETALL", key])).collect();
            let replies = self.roundtrip(&commands).await?;
            for (key, reply) in chunk.iter().cloned().zip(replies.into_iter()) {
                let pairs = pairs_from_reply(reply)?;
                out.push((key, pairs));
            }
        }
        Ok(out)
    }

    async fn load_entries(&self) -> Result<Vec<LoadedEntry>> {
        let keys = self.scan_keys().await?;
        let hashes = self.load_hashes(&keys).await?;
        let mut out = Vec::new();
        for (key, pairs) in hashes {
            let identifier = self.identifier_from_key(&key);
            for (field, raw) in pairs {
                match serde_json::from_str::<StoredBinding>(&raw) {
                    Ok(binding) => out.push(LoadedEntry {
                        key: key.clone(),
                        identifier: identifier.clone(),
                        field,
                        raw,
                        binding,
                    }),
                    Err(err) => warn!(
                        key = %key,
                        field = %field,
                        error = %err,
                        "skipping unparsable redis locator binding"
                    ),
                }
            }
        }
        Ok(out)
    }

    async fn load_identifier_fields(
        &self,
        identifier: &str,
    ) -> Result<Vec<(String, String, StoredBinding)>> {
        if identifier.is_empty() {
            return Ok(Vec::new());
        }
        let key = self.hash_key(identifier);
        let replies = self.roundtrip(&[cmd(&["HGETALL", &key])]).await?;
        let pairs = match replies.into_iter().next() {
            Some(reply) => pairs_from_reply(reply)?,
            None => Vec::new(),
        };
        let mut out = Vec::with_capacity(pairs.len());
        for (field, raw) in pairs {
            match serde_json::from_str::<StoredBinding>(&raw) {
                Ok(binding) => out.push((field, raw, binding)),
                Err(err) => warn!(
                    identifier = %identifier,
                    field = %field,
                    error = %err,
                    "skipping unparsable redis locator binding"
                ),
            }
        }
        Ok(out)
    }

    async fn cas_delete_entries(
        &self,
        entries: &[&LoadedEntry],
        now_epoch: i64,
        now_instant: Instant,
    ) -> Result<Vec<Location>> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let commands: Vec<Vec<String>> = entries
            .iter()
            .map(|entry| {
                cmd(&[
                    "EVAL",
                    CAS_HDEL_SCRIPT,
                    "1",
                    &entry.key,
                    &entry.field,
                    &entry.raw,
                ])
            })
            .collect();
        let replies = self.roundtrip(&commands).await?;
        let mut removed = Vec::new();
        for (entry, reply) in entries.iter().zip(replies.into_iter()) {
            if resp_i64(&reply).unwrap_or(0) == 1 {
                match entry.binding.to_location_at(now_epoch, now_instant) {
                    Ok(location) => removed.push(location),
                    Err(err) => warn!(
                        field = %entry.field,
                        error = %err,
                        "removed redis locator binding could not be decoded"
                    ),
                }
            } else {
                debug!(
                    identifier = %entry.identifier,
                    field = %entry.field,
                    "expired/stale redis locator binding was refreshed before cleanup"
                );
            }
        }
        Ok(removed)
    }

    async fn unregister_by_address(
        &self,
        addr: &SipAddr,
        respect_grace: bool,
        user: Option<&str>,
    ) -> Result<Option<Vec<Location>>> {
        let entries = self.load_entries().await?;
        if entries.is_empty() {
            return Ok(None);
        }
        let now_epoch = now_epoch_secs();
        let matches: Vec<&LoadedEntry> = entries
            .iter()
            .filter(|entry| {
                if !binding_matches_address(&entry.binding, addr) {
                    return false;
                }
                if respect_grace
                    && is_within_unregister_grace(entry.binding.last_modified, now_epoch)
                {
                    return false;
                }
                match user {
                    None => true,
                    Some(user) => {
                        identifier_matches_user(&entry.identifier, user)
                            || binding_aor_user_matches(&entry.binding, user)
                    }
                }
            })
            .collect();
        if matches.is_empty() {
            return Ok(None);
        }
        let removed = self
            .cas_delete_entries(&matches, now_epoch, Instant::now())
            .await?;
        if removed.is_empty() {
            return Ok(None);
        }
        info!(
            count = removed.len(),
            %addr,
            user = user.unwrap_or("*"),
            strict = !respect_grace,
            "unregistered redis locator bindings by address"
        );
        Ok(Some(sort_locations_by_recency(removed)))
    }
}

#[async_trait]
impl Locator for RedisLocator {
    async fn dump_registrations(&self) -> Vec<(String, Location)> {
        let now_epoch = now_epoch_secs();
        let now_instant = Instant::now();
        let entries = match self.load_entries().await {
            Ok(entries) => entries,
            Err(err) => {
                warn!(error = %err, "redis locator dump failed");
                return Vec::new();
            }
        };
        let mut out = Vec::new();
        for entry in entries {
            if is_location_expired(entry.binding.expires, entry.binding.last_modified, now_epoch) {
                continue;
            }
            match entry.binding.to_location_at(now_epoch, now_instant) {
                Ok(location) => out.push((entry.identifier.clone(), location)),
                Err(err) => warn!(
                    identifier = %entry.identifier,
                    field = %entry.field,
                    error = %err,
                    "skipping undecodable redis locator binding in dump"
                ),
            }
        }
        out
    }

    async fn is_local_realm(&self, realm: &str) -> bool {
        let checker = self.realm_checker.lock().clone();
        if let Some(checker) = checker {
            checker(realm).await
        } else {
            super::locator::is_local_realm(realm)
        }
    }

    fn set_realm_checker(&self, checker: RealmChecker) {
        *self.realm_checker.lock() = Some(checker);
    }

    fn set_event_sender(&self, sender: Option<LocatorEventSender>) {
        *self.event_sender.lock() = sender;
    }

    fn set_event_lock(&self, event_lock: Option<LocatorEventLock>) {
        *self.event_lock.lock() = event_lock;
    }

    async fn register(
        &self,
        username: &str,
        realm: Option<&str>,
        location: Location,
    ) -> Result<()> {
        let Some((username_key, realm_key)) = self.normalize_identity(username, realm).await else {
            debug!(%username, "skip registering location with empty identifier");
            return Ok(());
        };
        let identifier = identifier_for(&username_key, &realm_key);
        let key = self.hash_key(&identifier);
        let binding_key = location.binding_key();
        let aor_string = location.aor.to_string();
        let now_epoch = now_epoch_secs();
        let now_instant = Instant::now();
        let grace = LOCATOR_EXPIRE_GRACE_SECS.to_string();
        let now_text = now_epoch.to_string();
        let ttl_floor = self.key_ttl_floor_secs.to_string();

        if location.expires == 0 {
            let replies = self
                .roundtrip(&[cmd(&[
                    "EVAL",
                    REGISTER_SCRIPT,
                    "1",
                    &key,
                    &binding_key,
                    "{}",
                    "0",
                    "",
                    &aor_string,
                    "",
                    "",
                    &now_text,
                    &grace,
                    &ttl_floor,
                ])])
                .await?;
            let removed = replies.first().and_then(resp_i64).unwrap_or(0);
            debug!(
                %identifier,
                binding = %binding_key,
                removed,
                "unregistered location (expires=0)"
            );
            return Ok(());
        }

        let stored =
            StoredBinding::from_location(&username_key, &realm_key, &location, now_epoch, now_instant)?;
        let payload = serde_json::to_string(&stored)?;
        let expires = stored.expires.to_string();
        let instance = stored.instance_id.clone().unwrap_or_default();
        let dest = stored.destination.clone().unwrap_or_default();
        let transport = stored.transport.clone().unwrap_or_default();
        self.roundtrip(&[cmd(&[
            "EVAL",
            REGISTER_SCRIPT,
            "1",
            &key,
            &binding_key,
            &payload,
            &expires,
            &instance,
            &aor_string,
            &dest,
            &transport,
            &now_text,
            &grace,
            &ttl_floor,
        ])])
        .await?;
        debug!(
            %identifier,
            binding = %binding_key,
            %aor_string,
            expires = stored.expires,
            "registered location"
        );
        Ok(())
    }

    async fn has_active_bindings(&self, username: &str, realm: Option<&str>) -> Result<bool> {
        let Some((username_key, realm_key)) = self.normalize_identity(username, realm).await else {
            return Ok(false);
        };
        let identifier = identifier_for(&username_key, &realm_key);
        let fields = self.load_identifier_fields(&identifier).await?;
        let now = now_epoch_secs();
        Ok(fields
            .iter()
            .any(|(_, _, binding)| !is_location_expired(binding.expires, binding.last_modified, now)))
    }

    async fn lock_active_registrations(
        &self,
        username: &str,
        realm: Option<&str>,
        local_lock: &LocatorEventLock,
    ) -> Result<ActiveRegistrationSnapshot> {
        let lock = local_lock.clone().lock_owned().await;
        let bindings = self.active_bindings(username, realm).await?;
        Ok(ActiveRegistrationSnapshot {
            bindings: sort_locations_by_recency(bindings),
            _local_lock: Some(lock),
            ..Default::default()
        })
    }

    async fn lock_active_registrations_for_users(
        &self,
        users: &[String],
        local_lock: &LocatorEventLock,
    ) -> Result<ActiveRegistrationSnapshot> {
        let lock = local_lock.clone().try_lock_owned()?;
        let mut snapshot = ActiveRegistrationSnapshot {
            _local_lock: Some(lock),
            ..Default::default()
        };
        for user in users {
            snapshot.bindings.extend(self.active_bindings_for_user(user).await?);
            if !snapshot.bindings.is_empty() {
                break;
            }
        }
        Ok(snapshot)
    }

    async fn unregister(&self, username: &str, realm: Option<&str>) -> Result<()> {
        let Some((username_key, realm_key)) = self.normalize_identity(username, realm).await else {
            return Ok(());
        };
        let identifier = identifier_for(&username_key, &realm_key);
        let key = self.hash_key(&identifier);
        self.roundtrip(&[cmd(&["DEL", &key])]).await?;
        debug!(%identifier, "unregistered all locations");
        Ok(())
    }

    async fn unregister_with_address(&self, addr: &SipAddr) -> Result<Option<Vec<Location>>> {
        self.unregister_by_address(addr, true, None).await
    }

    async fn unregister_with_address_now(&self, addr: &SipAddr) -> Result<Option<Vec<Location>>> {
        self.unregister_by_address(addr, false, None).await
    }

    async fn unregister_user_with_address_now(
        &self,
        username: &str,
        addr: &SipAddr,
    ) -> Result<Option<Vec<Location>>> {
        let user = username.trim().to_ascii_lowercase();
        self.unregister_by_address(addr, false, Some(&user)).await
    }

    async fn active_bindings(&self, username: &str, realm: Option<&str>) -> Result<Vec<Location>> {
        let Some((username_key, realm_key)) = self.normalize_identity(username, realm).await else {
            return Ok(Vec::new());
        };
        let identifier = identifier_for(&username_key, &realm_key);
        let fields = self.load_identifier_fields(&identifier).await?;
        let now_epoch = now_epoch_secs();
        let now_instant = Instant::now();
        let bindings = fields
            .iter()
            .filter(|(_, _, binding)| !is_location_expired(binding.expires, binding.last_modified, now_epoch))
            .filter_map(|(_, _, binding)| binding.to_location_at(now_epoch, now_instant).ok())
            .collect();
        Ok(sort_locations_by_recency(bindings))
    }

    async fn has_active_binding_for_user(&self, username: &str) -> Result<bool> {
        let user = username.trim().to_ascii_lowercase();
        if user.is_empty() {
            return Ok(false);
        }
        let entries = self.load_entries().await?;
        let now = now_epoch_secs();
        for entry in &entries {
            if is_location_expired(entry.binding.expires, entry.binding.last_modified, now) {
                continue;
            }
            if identifier_matches_user(&entry.identifier, &user)
                || binding_aor_user_matches(&entry.binding, &user)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn active_bindings_for_user(&self, username: &str) -> Result<Vec<Location>> {
        let user = username.trim().to_ascii_lowercase();
        if user.is_empty() {
            return Ok(Vec::new());
        }
        let entries = self.load_entries().await?;
        let now_epoch = now_epoch_secs();
        let now_instant = Instant::now();
        let mut bindings = Vec::new();
        for entry in &entries {
            if is_location_expired(entry.binding.expires, entry.binding.last_modified, now_epoch) {
                continue;
            }
            if !(identifier_matches_user(&entry.identifier, &user)
                || binding_aor_user_matches(&entry.binding, &user))
            {
                continue;
            }
            match entry.binding.to_location_at(now_epoch, now_instant) {
                Ok(location) => bindings.push(location),
                Err(err) => warn!(
                    identifier = %entry.identifier,
                    field = %entry.field,
                    error = %err,
                    "skipping undecodable redis locator binding"
                ),
            }
        }
        Ok(sort_locations_by_recency(bindings))
    }

    async fn unregister_all_for_user(&self, username: &str) -> Result<Vec<Location>> {
        let user = username.trim().to_ascii_lowercase();
        if user.is_empty() {
            return Ok(Vec::new());
        }
        let entries = self.load_entries().await?;
        let matches: Vec<&LoadedEntry> = entries
            .iter()
            .filter(|entry| {
                identifier_matches_user(&entry.identifier, &user)
                    || binding_aor_user_matches(&entry.binding, &user)
            })
            .collect();
        if matches.is_empty() {
            return Ok(Vec::new());
        }
        let now_epoch = now_epoch_secs();
        let removed = self
            .cas_delete_entries(&matches, now_epoch, Instant::now())
            .await?;
        for location in &removed {
            debug!(aor = %location.aor, %user, "removed location (publish-offline logout)");
        }
        Ok(removed)
    }

    async fn lookup(&self, uri: &Uri) -> Result<Vec<Location>> {
        let entries = self.load_entries().await?;
        let now_epoch = now_epoch_secs();

        // 1. Exact AoR / canonical registered-AoR match (shared backend contract).
        let direct: Vec<&LoadedEntry> = entries
            .iter()
            .filter(|entry| {
                let aor_match = Uri::try_from(entry.binding.aor.as_str())
                    .map(|aor| &aor == uri || uri_matches(&aor, uri))
                    .unwrap_or(false);
                if aor_match {
                    return true;
                }
                entry
                    .binding
                    .registered_aor
                    .as_deref()
                    .and_then(|raw| Uri::try_from(raw).ok())
                    .map(|aor| &aor == uri || uri_matches(&aor, uri))
                    .unwrap_or(false)
            })
            .collect();
        if !direct.is_empty() {
            return self.resolve_lookup_candidates(&direct, now_epoch).await;
        }

        // 2. WebRTC `.invalid` host fallback (AoR pattern, then username).
        if let Some(fallback) = invalid_host_fallback(uri) {
            let needle = format!("{}@{}", fallback.user, fallback.host);
            let by_aor: Vec<&LoadedEntry> = entries
                .iter()
                .filter(|entry| entry.binding.aor.to_ascii_lowercase().contains(&needle))
                .collect();
            if !by_aor.is_empty() {
                return self.resolve_lookup_candidates(&by_aor, now_epoch).await;
            }
            let by_username: Vec<&LoadedEntry> = entries
                .iter()
                .filter(|entry| entry.binding.username.eq_ignore_ascii_case(&fallback.user))
                .collect();
            if !by_username.is_empty() {
                return self.resolve_lookup_candidates(&by_username, now_epoch).await;
            }
        }

        // 3. Identity lookup from the Request-URI user + realm.
        let username_raw = uri.user().unwrap_or("").trim().to_ascii_lowercase();
        if !username_raw.is_empty() {
            let realm_raw = uri.host().to_string();
            let is_local = {
                let trimmed = realm_raw.trim();
                trimmed.is_empty() || self.is_local_realm(trimmed).await
            };
            let identifier = match self.normalize_identity(&username_raw, Some(&realm_raw)).await {
                Some((username_key, realm_key)) => identifier_for(&username_key, &realm_key),
                None => username_raw.clone(),
            };
            let mut matched: Vec<&LoadedEntry> = entries
                .iter()
                .filter(|entry| entry.identifier == identifier)
                .collect();
            if matched.is_empty() && is_local {
                matched = entries
                    .iter()
                    .filter(|entry| entry.binding.username == username_raw)
                    .collect();
            }
            if !matched.is_empty() {
                return self.resolve_lookup_candidates(&matched, now_epoch).await;
            }

            // 4. Realm-agnostic user + realm scan.
            let realm_trimmed = realm_raw.trim().to_string();
            let invalid_realm = realm_trimmed.ends_with(".invalid");
            let this: &dyn Locator = self;
            let mut fallback_hits: Vec<&LoadedEntry> = Vec::new();
            for entry in &entries {
                let binding = &entry.binding;
                let mut candidate = false;
                if let Some(registered) = binding
                    .registered_aor
                    .as_deref()
                    .and_then(|raw| Uri::try_from(raw).ok())
                {
                    let user_match = registered
                        .user()
                        .map(|value| value.trim().eq_ignore_ascii_case(&username_raw))
                        .unwrap_or(false);
                    let registered_host = registered.host().to_string();
                    let realm_match = invalid_realm
                        || realm_matches(this, &realm_trimmed, registered_host.trim()).await;
                    if user_match && realm_match {
                        candidate = true;
                    }
                }
                if !candidate
                    && let Ok(aor) = Uri::try_from(binding.aor.as_str())
                {
                    let user_match = aor
                        .user()
                        .map(|value| value.trim().eq_ignore_ascii_case(&username_raw))
                        .unwrap_or(false);
                    let aor_host = aor.host().to_string();
                    let realm_match =
                        invalid_realm || realm_matches(this, &realm_trimmed, aor_host.trim()).await;
                    if user_match && realm_match {
                        candidate = true;
                    }
                }
                if candidate {
                    fallback_hits.push(entry);
                }
            }
            if !fallback_hits.is_empty() {
                return self.resolve_lookup_candidates(&fallback_hits, now_epoch).await;
            }
        }

        Ok(Vec::new())
    }

    async fn diagnostic_lookup(&self, uri: &Uri) -> Result<Vec<Location>> {
        let realm = uri.host().to_string();
        let Some((username_key, realm_key)) = self
            .normalize_identity(uri.user().unwrap_or_default(), Some(&realm))
            .await
        else {
            return Ok(Vec::new());
        };
        let identifier = identifier_for(&username_key, &realm_key);
        let fields = self.load_identifier_fields(&identifier).await?;
        let now_epoch = now_epoch_secs();
        let now_instant = Instant::now();
        let live = fields
            .iter()
            .filter(|(_, _, binding)| !is_location_expired(binding.expires, binding.last_modified, now_epoch))
            .filter_map(|(_, _, binding)| binding.to_location_at(now_epoch, now_instant).ok())
            .collect();
        Ok(sort_locations_by_recency(live))
    }

    async fn sweep_expired(&self) -> Result<Vec<Location>> {
        let entries = self.load_entries().await?;
        let now_epoch = now_epoch_secs();
        let now_instant = Instant::now();
        let expired: Vec<&LoadedEntry> = entries
            .iter()
            .filter(|entry| is_location_expired(entry.binding.expires, entry.binding.last_modified, now_epoch))
            .collect();
        if expired.is_empty() {
            return Ok(Vec::new());
        }
        let removed = self.cas_delete_entries(&expired, now_epoch, now_instant).await?;
        for location in &removed {
            info!(binding = %location.aor, "swept expired registration");
        }
        Ok(removed)
    }

    async fn online_stats(&self) -> Result<LocatorStats> {
        let entries = self.load_entries().await?;
        let now = now_epoch_secs();
        let mut stats = LocatorStats::default();
        let mut users: HashSet<String> = HashSet::new();
        for entry in &entries {
            if is_location_expired(entry.binding.expires, entry.binding.last_modified, now) {
                continue;
            }
            stats.online_locations += 1;
            users.insert(entry.identifier.clone());
            if let Some(transport) = entry.binding.transport.as_deref() {
                *stats.by_transport.entry(transport.to_string()).or_insert(0) += 1;
            }
            if entry.binding.supports_webrtc {
                stats.webrtc_locations += 1;
            }
        }
        stats.online_users = users.len();
        stats.non_webrtc_locations = stats.online_locations - stats.webrtc_locations;
        Ok(stats)
    }
}

impl RedisLocator {
    /// Resolve lookup candidates: keep live bindings, best-effort clean up
    /// expired snapshots (compare-and-delete) and announce bindings that went
    /// offline when the backend removed them itself.
    async fn resolve_lookup_candidates(
        &self,
        candidates: &[&LoadedEntry],
        now_epoch: i64,
    ) -> Result<Vec<Location>> {
        let now_instant = Instant::now();
        let mut live: Vec<Location> = Vec::new();
        let mut expired: Vec<&LoadedEntry> = Vec::new();
        for entry in candidates {
            if is_location_expired(entry.binding.expires, entry.binding.last_modified, now_epoch) {
                expired.push(entry);
                continue;
            }
            match entry.binding.to_location_at(now_epoch, now_instant) {
                Ok(location) => live.push(location),
                Err(err) => warn!(
                    identifier = %entry.identifier,
                    field = %entry.field,
                    error = %err,
                    "skipping undecodable redis locator binding in lookup"
                ),
            }
        }
        if !expired.is_empty() {
            let event_lock = self.event_lock.lock().clone();
            let _event_guard = match event_lock {
                Some(lock) => Some(lock.lock_owned().await),
                None => None,
            };
            match self.cas_delete_entries(&expired, now_epoch, now_instant).await {
                Ok(removed) if !removed.is_empty() => {
                    let offline = locations_without_active_bindings(self, removed).await;
                    if !offline.is_empty() {
                        let sender = self.event_sender.lock().clone();
                        if let Some(sender) = sender {
                            let _ = sender.send(LocatorEvent::Offline(
                                offline,
                                LocatorOfflineReason::Expired,
                            ));
                        }
                    }
                }
                Ok(_) => {}
                Err(err) => warn!(
                    error = %err,
                    "redis locator failed to delete expired bindings during lookup"
                ),
            }
        }
        Ok(sort_locations_by_recency(live))
    }
}

impl StoredBinding {
    fn to_location_at(&self, now_epoch: i64, now_instant: Instant) -> Result<Location> {
        let aor = Uri::try_from(self.aor.as_str())
            .map_err(|e| anyhow::anyhow!("stored locator aor parse failed: {e}"))?;
        let transport = self.transport.as_deref().and_then(parse_transport_token);
        let mut destination = self.destination.as_deref().and_then(decode_sip_addr);
        if let Some(dest) = destination.as_mut()
            && dest.r#type.is_none()
        {
            dest.r#type = transport;
        }
        let decoded_registered_aor = self
            .registered_aor
            .as_deref()
            .and_then(|raw| Uri::try_from(raw).ok());
        let registered_aor =
            choose_registered_aor(&self.username, &self.realm, &aor, decoded_registered_aor);
        let home_proxy = self.home_proxy.as_deref().and_then(decode_sip_addr);
        let age = if self.last_modified >= now_epoch {
            0
        } else {
            (now_epoch - self.last_modified) as u64
        };
        let last_modified = now_instant
            .checked_sub(Duration::from_secs(age))
            .unwrap_or(now_instant);
        Ok(Location {
            aor,
            expires: self.expires.max(0) as u32,
            destination,
            last_modified: Some(last_modified),
            supports_webrtc: self.supports_webrtc,
            registered_username: Some(self.username.clone()),
            registered_realm: (!self.realm.is_empty()).then(|| self.realm.clone()),
            registered_aor: Some(registered_aor),
            instance_id: self.instance_id.clone(),
            transport,
            user_agent: self.user_agent.clone(),
            home_proxy,
            ..Default::default()
        })
    }
}

fn identifier_for(username_key: &str, realm_key: &str) -> String {
    if realm_key.is_empty() {
        username_key.to_string()
    } else {
        format!("{username_key}@{realm_key}")
    }
}

fn identifier_matches_user(identifier: &str, user: &str) -> bool {
    let lower = identifier.to_ascii_lowercase();
    lower == user || lower.starts_with(&format!("{user}@"))
}

fn binding_aor_user_matches(binding: &StoredBinding, user: &str) -> bool {
    let matches = |raw: &str| {
        Uri::try_from(raw)
            .map(|uri| uri_user_matches(&uri, user))
            .unwrap_or(false)
    };
    matches(&binding.aor) || binding.registered_aor.as_deref().is_some_and(matches)
}

fn binding_destination(binding: &StoredBinding) -> Option<SipAddr> {
    let raw = binding.destination.as_deref()?;
    let mut addr = decode_sip_addr(raw)?;
    if addr.r#type.is_none() {
        addr.r#type = binding.transport.as_deref().and_then(parse_transport_token);
    }
    Some(addr)
}

fn binding_matches_address(binding: &StoredBinding, addr: &SipAddr) -> bool {
    binding_destination(binding)
        .map(|dest| &dest == addr)
        .unwrap_or(false)
}

fn resp_string(item: &Resp) -> Option<String> {
    match item {
        Resp::Simple(text) => Some(text.clone()),
        Resp::Bulk(Some(bytes)) => Some(String::from_utf8_lossy(bytes).into_owned()),
        Resp::Integer(value) => Some(value.to_string()),
        Resp::Bulk(None) | Resp::Array(_) | Resp::Error(_) => None,
    }
}

fn resp_i64(item: &Resp) -> Option<i64> {
    match item {
        Resp::Integer(value) => Some(*value),
        Resp::Bulk(Some(bytes)) => String::from_utf8_lossy(bytes).parse::<i64>().ok(),
        Resp::Simple(text) => text.parse::<i64>().ok(),
        Resp::Bulk(None) | Resp::Array(_) | Resp::Error(_) => None,
    }
}

fn resp_items(item: Resp) -> Option<Vec<Resp>> {
    match item {
        Resp::Array(Some(items)) => Some(items),
        _ => None,
    }
}

fn pairs_from_reply(reply: Resp) -> Result<Vec<(String, String)>> {
    let items = resp_items(reply)
        .ok_or_else(|| anyhow::anyhow!("redis HGETALL reply was not an array"))?;
    let mut pairs = Vec::with_capacity(items.len() / 2);
    let mut iter = items.into_iter();
    while let Some(field_item) = iter.next() {
        let Some(value_item) = iter.next() else {
            break;
        };
        let Some(field) = resp_string(&field_item) else {
            continue;
        };
        let Some(value) = resp_string(&value_item) else {
            continue;
        };
        pairs.push((field, value));
    }
    Ok(pairs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::LocatorConfig;
    use rsipstack::sip::HostWithPort;
    use rsipstack::sip::transport::Transport;
    use serde::Deserialize;
    use std::sync::Arc;

    fn parse_uri(raw: &str) -> anyhow::Result<Uri> {
        raw.parse::<Uri>()
            .map_err(|err| anyhow::anyhow!("parse uri {raw}: {err}"))
    }

    fn parse_host(raw: &str) -> anyhow::Result<HostWithPort> {
        HostWithPort::try_from(raw).map_err(|err| anyhow::anyhow!("parse host {raw}: {err}"))
    }

    fn test_location(
        aor: &str,
        dest: &str,
        transport: Transport,
        expires: u32,
    ) -> anyhow::Result<Location> {
        Ok(Location {
            aor: parse_uri(aor)?,
            expires,
            destination: Some(SipAddr {
                r#type: Some(transport),
                addr: parse_host(dest)?,
            }),
            ..Default::default()
        })
    }

    #[test]
    fn redis_locator_rejects_bad_urls_and_normalizes_prefix() -> anyhow::Result<()> {
        assert!(RedisLocator::new("rediss://127.0.0.1:6379", None, None).is_err());
        assert!(RedisLocator::new("http://127.0.0.1:6379", None, None).is_err());
        assert!(RedisLocator::new("redis://", None, None).is_err());

        let locator = RedisLocator::new("redis://127.0.0.1:6379/15", Some("test"), Some(30))?;
        assert_eq!(locator.prefix(), "test:");
        assert_eq!(locator.key_ttl_floor_secs, 30);
        assert_eq!(
            locator.hash_key("alice@localhost"),
            "test:locator:aor:alice@localhost"
        );
        assert_eq!(
            locator.identifier_from_key("test:locator:aor:alice@localhost"),
            "alice@localhost"
        );
        let defaulted = RedisLocator::new("redis://127.0.0.1:6379", None, None)?;
        assert_eq!(defaulted.prefix(), "rustpbx:");
        Ok(())
    }

    #[test]
    fn stored_binding_roundtrips_registration_fields() -> anyhow::Result<()> {
        let now_instant = Instant::now();
        let now_epoch = 100_000i64;
        let home = SipAddr {
            r#type: Some(Transport::Udp),
            addr: parse_host("10.0.0.1:5080")?,
        };
        let location = Location {
            aor: parse_uri("sip:alice@192.0.2.10:5060;transport=ws")?,
            expires: 120,
            destination: Some(SipAddr {
                r#type: Some(Transport::Wss),
                addr: parse_host("192.0.2.10:443")?,
            }),
            last_modified: Some(now_instant - Duration::from_secs(50)),
            supports_webrtc: true,
            instance_id: Some("urn:uuid:abc".to_string()),
            user_agent: Some("TestUA/1.0".to_string()),
            home_proxy: Some(home.clone()),
            registered_aor: Some(parse_uri("sip:alice@example.com")?),
            transport: Some(Transport::Ws),
            ..Default::default()
        };
        let stored =
            StoredBinding::from_location("alice", "example.com", &location, now_epoch, now_instant)?;
        assert_eq!(stored.last_modified, now_epoch - 50);
        let json = serde_json::to_string(&stored)?;
        let decoded: StoredBinding = serde_json::from_str(&json)?;
        let restored = decoded.to_location_at(now_epoch, now_instant)?;
        assert_eq!(restored.aor, location.aor);
        assert_eq!(restored.expires, 120);
        assert_eq!(restored.destination, location.destination);
        assert_eq!(restored.transport, Some(Transport::Wss));
        assert!(restored.supports_webrtc);
        assert_eq!(restored.instance_id.as_deref(), Some("urn:uuid:abc"));
        assert_eq!(restored.user_agent.as_deref(), Some("TestUA/1.0"));
        assert_eq!(restored.home_proxy, Some(home));
        assert_eq!(restored.registered_username.as_deref(), Some("alice"));
        assert_eq!(restored.registered_realm.as_deref(), Some("example.com"));
        assert_eq!(
            restored.registered_aor.map(|aor| aor.to_string()).as_deref(),
            Some("sip:alice@example.com")
        );
        assert!(restored.last_modified.is_some());

        let missing_destination = Location {
            aor: parse_uri("sip:alice@192.0.2.10:5060")?,
            expires: 120,
            ..Default::default()
        };
        assert!(
            StoredBinding::from_location("alice", "", &missing_destination, now_epoch, now_instant)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn config_parses_redis_locator_settings() -> anyhow::Result<()> {
        #[derive(Deserialize)]
        struct Wrapper {
            locator: LocatorConfig,
        }

        let parsed: Wrapper = toml::from_str(
            "[locator]\ntype = \"redis\"\nurl = \"redis://127.0.0.1:6379/0\"\nprefix = \"p:\"\nttl_secs = 300\n",
        )?;
        match parsed.locator {
            LocatorConfig::Redis {
                url,
                prefix,
                ttl_secs,
            } => {
                assert_eq!(url, "redis://127.0.0.1:6379/0");
                assert_eq!(prefix.as_deref(), Some("p:"));
                assert_eq!(ttl_secs, Some(300));
            }
            other => anyhow::bail!("expected redis locator, got {other:?}"),
        }

        let minimal: Wrapper = toml::from_str(
            "[locator]\ntype = \"redis\"\nurl = \"redis://127.0.0.1:6379/0\"\n",
        )?;
        match minimal.locator {
            LocatorConfig::Redis {
                prefix, ttl_secs, ..
            } => {
                assert!(prefix.is_none());
                assert!(ttl_secs.is_none());
            }
            other => anyhow::bail!("expected redis locator, got {other:?}"),
        }

        let memory: Wrapper = toml::from_str("[locator]\ntype = \"memory\"\n")?;
        assert!(matches!(memory.locator, LocatorConfig::Memory));
        Ok(())
    }

    fn redis_url() -> anyhow::Result<String> {
        std::env::var("RUSTPBX_TEST_REDIS_URL")
            .map_err(|_| anyhow::anyhow!("RUSTPBX_TEST_REDIS_URL must be set"))
    }

    fn unique_prefix() -> String {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("rustpbx:ltest:{}:{stamp}:", std::process::id())
    }

    async fn new_locator(prefix: &str) -> anyhow::Result<RedisLocator> {
        let url = redis_url()?;
        let locator = RedisLocator::new(&url, Some(prefix), None)?;
        locator.ping().await?;
        Ok(locator)
    }

    async fn cleanup(locator: &RedisLocator) {
        if let Ok(keys) = locator.scan_keys().await {
            let commands: Vec<Vec<String>> =
                keys.iter().map(|key| cmd(&["DEL", key.as_str()])).collect();
            let _ = locator.roundtrip(&commands).await;
        }
    }

    async fn backdated_location(
        aor: &str,
        dest: &str,
        expires: u32,
        age_secs: u64,
    ) -> anyhow::Result<Location> {
        let mut location = test_location(aor, dest, Transport::Udp, expires)?;
        location.last_modified = Some(Instant::now() - Duration::from_secs(age_secs));
        Ok(location)
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires RUSTPBX_TEST_REDIS_URL pointing at a real Redis/Valkey instance"]
    async fn real_redis_locator_register_lookup_refresh_and_unregister() -> anyhow::Result<()> {
        let prefix = unique_prefix();
        let locator = new_locator(&prefix).await?;
        let realm = Some("example.com");

        locator
            .register(
                "Alice",
                realm,
                test_location("sip:alice@192.0.2.10:5060", "192.0.2.10:5060", Transport::Udp, 120)?,
            )
            .await?;
        assert!(locator.has_active_bindings("alice", realm).await?);
        let lookup = locator.lookup(&parse_uri("sip:alice@example.com")?).await?;
        assert_eq!(lookup.len(), 1);
        assert_eq!(lookup[0].aor.to_string(), "sip:alice@192.0.2.10:5060");
        assert_eq!(lookup[0].registered_realm.as_deref(), Some("example.com"));
        assert_eq!(
            lookup[0].destination.as_ref().map(|dest| dest.to_string()).as_deref(),
            Some("UDP 192.0.2.10:5060")
        );

        locator
            .register(
                "alice",
                realm,
                test_location("sip:alice@192.0.2.11:5060", "192.0.2.11:5060", Transport::Udp, 120)?,
            )
            .await?;
        assert_eq!(
            locator.lookup(&parse_uri("sip:alice@192.0.2.11:5060")?).await?.len(),
            1
        );
        assert_eq!(locator.lookup(&parse_uri("sip:alice@example.com")?).await?.len(), 2);

        locator
            .register(
                "alice",
                realm,
                test_location("sip:alice@192.0.2.10:5060", "192.0.2.10:5060", Transport::Udp, 300)?,
            )
            .await?;
        let active = locator.active_bindings("alice", realm).await?;
        assert_eq!(active.len(), 2);
        assert!(active.iter().any(|loc| loc.expires == 300));

        locator
            .register(
                "alice",
                realm,
                test_location("sip:alice@192.0.2.10:5060", "192.0.2.10:5060", Transport::Udp, 0)?,
            )
            .await?;
        assert_eq!(locator.lookup(&parse_uri("sip:alice@example.com")?).await?.len(), 1);
        assert!(locator.lookup(&parse_uri("sip:alice@other.example.com")?).await?.is_empty());

        locator.unregister("alice", realm).await?;
        assert!(!locator.has_active_bindings("alice", realm).await?);
        assert!(locator.lookup(&parse_uri("sip:alice@example.com")?).await?.is_empty());

        cleanup(&locator).await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires RUSTPBX_TEST_REDIS_URL pointing at a real Redis/Valkey instance"]
    async fn real_redis_locator_identity_scans_and_instance_id_update() -> anyhow::Result<()> {
        let prefix = unique_prefix();
        let locator = new_locator(&prefix).await?;

        locator
            .register(
                "alice",
                Some("example.com"),
                test_location("sip:alice@192.0.2.10:5060", "192.0.2.10:5060", Transport::Udp, 120)?,
            )
            .await?;
        locator
            .register(
                "alice",
                None,
                test_location("sip:alice@192.0.2.20:5060", "192.0.2.20:5060", Transport::Udp, 120)?,
            )
            .await?;
        locator
            .register(
                "alice",
                Some("branch.example.com"),
                test_location("sip:alice@192.0.2.40:5060", "192.0.2.40:5060", Transport::Udp, 120)?,
            )
            .await?;
        assert!(locator.has_active_binding_for_user("alice").await?);
        assert_eq!(locator.active_bindings_for_user("alice").await?.len(), 3);

        // Local realm aliases collapse to the same identity.
        locator
            .register(
                "bob",
                Some("127.0.0.1"),
                test_location("sip:bob@192.0.2.30:5060", "192.0.2.30:5060", Transport::Udp, 60)?,
            )
            .await?;
        assert_eq!(locator.lookup(&parse_uri("sip:bob@localhost")?).await?.len(), 1);

        // Same instance_id under the same identity updates the old binding's
        // destination only; other identities keep theirs.
        let mut first =
            test_location("sip:alice@192.0.2.50:5060", "192.0.2.50:5060", Transport::Udp, 120)?;
        first.instance_id = Some("urn:uuid:shared".to_string());
        locator.register("alice", Some("example.com"), first).await?;
        let mut second =
            test_location("sip:alice@192.0.2.51:5060", "192.0.2.51:5060", Transport::Udp, 120)?;
        second.instance_id = Some("urn:uuid:shared".to_string());
        locator.register("alice", Some("example.com"), second).await?;
        let active = locator.active_bindings("alice", Some("example.com")).await?;
        let old_binding = active
            .iter()
            .find(|loc| loc.aor.to_string() == "sip:alice@192.0.2.50:5060")
            .ok_or_else(|| anyhow::anyhow!("old instance binding missing"))?;
        assert_eq!(
            old_binding.destination.as_ref().map(|dest| dest.to_string()).as_deref(),
            Some("UDP 192.0.2.51:5060")
        );
        let mut other =
            test_location("sip:carol@192.0.2.60:5060", "192.0.2.60:5060", Transport::Udp, 120)?;
        other.instance_id = Some("urn:uuid:shared".to_string());
        locator.register("carol", Some("example.com"), other).await?;
        let carol = locator.active_bindings("carol", Some("example.com")).await?;
        assert_eq!(carol.len(), 1);
        assert_eq!(
            carol[0].destination.as_ref().map(|dest| dest.to_string()).as_deref(),
            Some("UDP 192.0.2.60:5060")
        );

        // Realm-agnostic removal covers every identity form of alice only.
        let removed = locator.unregister_all_for_user("alice").await?;
        assert_eq!(removed.len(), 5, "3 realm variants + 2 instance bindings");
        assert!(!locator.has_active_binding_for_user("alice").await?);
        assert!(locator.active_bindings_for_user("alice").await?.is_empty());
        assert!(locator.has_active_binding_for_user("bob").await?);
        assert!(locator.has_active_binding_for_user("carol").await?);

        cleanup(&locator).await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires RUSTPBX_TEST_REDIS_URL pointing at a real Redis/Valkey instance"]
    async fn real_redis_locator_address_unregister_grace_and_user_scope() -> anyhow::Result<()> {
        let prefix = unique_prefix();
        let locator = new_locator(&prefix).await?;
        let realm = Some("example.com");
        let addr = SipAddr {
            r#type: Some(Transport::Udp),
            addr: parse_host("192.0.2.70:5060")?,
        };

        locator
            .register(
                "alice",
                realm,
                test_location("sip:alice@192.0.2.70:5060", "192.0.2.70:5060", Transport::Udp, 120)?,
            )
            .await?;
        assert!(
            locator.unregister_with_address(&addr).await?.is_none(),
            "fresh binding must be protected by the unregister grace window"
        );

        let bob = backdated_location("sip:bob@192.0.2.70:5060", "192.0.2.70:5060", 120, 10).await?;
        locator.register("bob", realm, bob).await?;
        let seat = backdated_location("sip:seat@192.0.2.70:5060", "192.0.2.70:5060", 120, 10).await?;
        locator.register("seat", realm, seat).await?;
        let removed = locator
            .unregister_with_address(&addr)
            .await?
            .ok_or_else(|| anyhow::anyhow!("expected stale bindings to be removed"))?;
        assert_eq!(removed.len(), 2);
        assert!(locator.has_active_bindings("alice", realm).await?);
        assert!(!locator.has_active_bindings("bob", realm).await?);
        assert!(!locator.has_active_bindings("seat", realm).await?);

        // A user-scoped strict unregister removes only that user's bindings on
        // the connection and keeps the sibling identity.
        let seat = backdated_location("sip:seat@192.0.2.70:5060", "192.0.2.70:5060", 120, 10).await?;
        locator.register("seat", realm, seat).await?;
        let removed_user = locator
            .unregister_user_with_address_now("seat", &addr)
            .await?
            .ok_or_else(|| anyhow::anyhow!("expected seat binding to be removed"))?;
        assert_eq!(removed_user.len(), 1);
        assert!(locator.has_active_bindings("alice", realm).await?);
        assert!(!locator.has_active_bindings("seat", realm).await?);

        let removed_now = locator
            .unregister_with_address_now(&addr)
            .await?
            .ok_or_else(|| anyhow::anyhow!("expected alice removed grace-free"))?;
        assert_eq!(removed_now.len(), 1);
        assert!(!locator.has_active_bindings("alice", realm).await?);

        cleanup(&locator).await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires RUSTPBX_TEST_REDIS_URL pointing at a real Redis/Valkey instance"]
    async fn real_redis_locator_expiry_cleanup_events_sweep_and_stats() -> anyhow::Result<()> {
        let prefix = unique_prefix();
        let locator = new_locator(&prefix).await?;
        let realm = Some("example.com");

        let (tx, mut rx) = tokio::sync::broadcast::channel(8);
        locator.set_event_sender(Some(tx));
        locator.set_event_lock(Some(Arc::new(tokio::sync::Mutex::new(()))));

        let eve = backdated_location("sip:eve@192.0.2.90:5060", "192.0.2.90:5060", 30, 120).await?;
        locator.register("eve", realm, eve).await?;
        let lookup = locator.lookup(&parse_uri("sip:eve@example.com")?).await?;
        assert!(lookup.is_empty(), "expired binding must not be returned");
        let event = rx
            .try_recv()
            .map_err(|err| anyhow::anyhow!("expected offline event: {err}"))?;
        match event {
            LocatorEvent::Offline(locations, LocatorOfflineReason::Expired) => {
                assert_eq!(locations.len(), 1);
                assert_eq!(locations[0].aor.to_string(), "sip:eve@192.0.2.90:5060");
            }
            other => anyhow::bail!("unexpected event: {other:?}"),
        }
        assert!(
            locator.lookup(&parse_uri("sip:eve@example.com")?).await?.is_empty(),
            "expired binding must be removed after lookup cleanup"
        );
        assert!(
            rx.try_recv().is_err(),
            "cleanup must not emit a duplicate offline event"
        );

        locator
            .register(
                "frank",
                realm,
                test_location("sip:frank@192.0.2.91:5060", "192.0.2.91:5060", Transport::Udp, 120)?,
            )
            .await?;
        let grace = backdated_location("sip:grace@192.0.2.92:5060", "192.0.2.92:5060", 30, 120).await?;
        locator.register("grace", realm, grace).await?;

        let stats = locator.online_stats().await?;
        assert_eq!(stats.online_locations, 1, "only frank is live before sweep");
        assert_eq!(stats.online_users, 1);
        assert_eq!(stats.by_transport.get("UDP").copied(), Some(1));
        assert_eq!(stats.webrtc_locations, 0);
        assert_eq!(stats.non_webrtc_locations, 1);

        let swept = locator.sweep_expired().await?;
        assert_eq!(swept.len(), 1);
        assert_eq!(swept[0].aor.to_string(), "sip:grace@192.0.2.92:5060");
        assert!(locator.sweep_expired().await?.is_empty());

        let dumped = locator.dump_registrations().await;
        assert_eq!(dumped.len(), 1);
        assert_eq!(dumped[0].0, "frank@example.com");
        assert_eq!(dumped[0].1.aor.to_string(), "sip:frank@192.0.2.91:5060");

        cleanup(&locator).await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires RUSTPBX_TEST_REDIS_URL pointing at a real Redis/Valkey instance"]
    async fn real_redis_locator_shared_nodes_and_invalid_host_fallback() -> anyhow::Result<()> {
        let prefix = unique_prefix();
        let node_a = new_locator(&prefix).await?;
        let node_b = new_locator(&prefix).await?;
        let realm = Some("example.com");

        node_a
            .register(
                "alice",
                realm,
                test_location("sip:alice@192.0.2.10:5060", "192.0.2.10:5060", Transport::Udp, 120)?,
            )
            .await?;
        assert_eq!(
            node_b.lookup(&parse_uri("sip:alice@example.com")?).await?.len(),
            1
        );
        assert_eq!(node_b.dump_registrations().await.len(), 1);

        // Node B sweeps a binding that expired after node A wrote it.
        let old = backdated_location("sip:old@192.0.2.11:5060", "192.0.2.11:5060", 30, 120).await?;
        node_a.register("old", realm, old).await?;
        let swept = node_b.sweep_expired().await?;
        assert_eq!(swept.len(), 1);
        assert!(node_a.lookup(&parse_uri("sip:old@example.com")?).await?.is_empty());

        // WebRTC .invalid contact: AoR pattern fallback and username fallback.
        node_a
            .register(
                "webrtc",
                realm,
                test_location(
                    "sip:qn27nogk@2kbkhn3beiif.invalid;transport=ws",
                    "192.0.2.20:443",
                    Transport::Wss,
                    120,
                )?,
            )
            .await?;
        let hit = node_b
            .lookup(&parse_uri("sip:qn27nogk@2kbkhn3beiif.invalid;transport=ws;ob")?)
            .await?;
        assert_eq!(hit.len(), 1);
        assert_eq!(
            hit[0].aor.to_string(),
            "sip:qn27nogk@2kbkhn3beiif.invalid;transport=WS"
        );
        let by_username = node_b
            .lookup(&parse_uri("sip:webrtc@random.invalid")?)
            .await?;
        assert_eq!(by_username.len(), 1);
        assert!(
            node_b
                .lookup(&parse_uri("sip:nobody@2kbkhn3beiif.invalid")?)
                .await?
                .is_empty()
        );

        cleanup(&node_a).await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires RUSTPBX_TEST_REDIS_URL pointing at a real Redis/Valkey instance"]
    async fn real_redis_locator_locks_and_diagnostic_lookup() -> anyhow::Result<()> {
        let prefix = unique_prefix();
        let locator = new_locator(&prefix).await?;
        let realm = Some("example.com");
        locator
            .register(
                "alice",
                realm,
                test_location("sip:alice@192.0.2.10:5060", "192.0.2.10:5060", Transport::Udp, 120)?,
            )
            .await?;

        let lock: LocatorEventLock = Arc::new(tokio::sync::Mutex::new(()));
        let snapshot = locator
            .lock_active_registrations("alice", realm, &lock)
            .await?;
        assert_eq!(snapshot.bindings.len(), 1);
        drop(snapshot);
        let snapshot = locator
            .lock_active_registrations_for_users(&["bob".to_string(), "alice".to_string()], &lock)
            .await?;
        assert_eq!(snapshot.bindings.len(), 1);
        drop(snapshot);

        let diagnosed = locator
            .diagnostic_lookup(&parse_uri("sip:alice@example.com")?)
            .await?;
        assert_eq!(diagnosed.len(), 1);
        assert_eq!(diagnosed[0].aor.to_string(), "sip:alice@192.0.2.10:5060");

        let old = backdated_location("sip:old@192.0.2.11:5060", "192.0.2.11:5060", 30, 120).await?;
        locator.register("old", realm, old).await?;
        assert!(
            locator
                .diagnostic_lookup(&parse_uri("sip:old@example.com")?)
                .await?
                .is_empty(),
            "diagnostic lookup filters expired bindings"
        );
        assert!(!locator.has_active_binding_for_user("old").await?);
        let swept = locator.sweep_expired().await?;
        assert_eq!(swept.len(), 1, "diagnostic lookup must not delete rows");

        cleanup(&locator).await;
        Ok(())
    }

    #[tokio::test]
    async fn create_locator_fails_fast_when_redis_unreachable() {
        let config = LocatorConfig::Redis {
            url: "redis://127.0.0.1:1/0".to_string(),
            prefix: Some("rustpbx:test:".to_string()),
            ttl_secs: None,
        };
        assert!(super::super::locator::create_locator_with_migrate(&config, true).await.is_err());
    }
}
