//! Redis/Valkey-backed session registry.
//!
//! A shared-key-value alternative to the PostgreSQL/MySQL [`DbSessionRegistry`]
//! for clusters that already run Redis or Valkey (e.g. the emergency retry
//! list / cache tier) and want session ownership to survive a shared-DB
//! outage. It speaks RESP2 over plain TCP with no extra crates, using a single
//! reused connection guarded by an async mutex and pipelined batches.
//!
//! ## Key layout
//!
//! One string key per registry row: `{prefix}{call_id}` (default prefix
//! `rustpbx:session:`). The value is JSON: the serialized [`SessionInfo`] plus
//! `started_at_ms` for the age-bound sweep.
//!
//! ## Semantics mirrored from the DB backend
//!
//! - `register` upserts, except that a dialog alias never replaces an existing
//!   canonical session row (canonical rows overwrite alias rows).
//! - `claim` is atomic first-writer-wins via `SET ... NX PX`.
//! - `unregister` removes only a matching `(node_id, direction, target)` row.
//! - Freshness TTL is enforced natively by Redis/Valkey key expiry (`PX` on
//!   every register/claim; refreshed with `PEXPIRE` by the per-node batch
//!   heartbeat for *live* call ids only, so ghost rows age out). The age-bound
//!   sweep (`started_at_ms < now - max_age`) runs every 60s via `SCAN` +
//!   per-key Lua delete, keeping the immortal-ghost bound of the DB backend.
//!
//! The heartbeat is one pipelined network round-trip (one Lua `EVAL` per live
//! id) rather than the single SQL statement of the DB backend: Redis has no
//! multi-key conditional update primitive, so pipelining is the closest
//! equivalent. A node holding 10k live calls issues one ~10k-command pipeline
//! per heartbeat interval.
//!
//! ## Transport support
//!
//! `redis://[[username]:password@]host:port[/db]` only. `rediss://` (TLS) is
//! rejected with a clear error because no TLS client is bundled; front it with
//! a TLS-terminating proxy (stunnel / Envoy / provider TLS endpoint) if needed.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;

use super::redis_resp::{Connection, Resp, cmd};
pub use super::redis_resp::RedisEndpoint;
use super::{RegistryError, SessionInfo, SessionRegistry, SessionRegistryRef};
use crate::utils;

/// Sweeper cadence (same as the DB/memory backends).
const SWEEPER_INTERVAL: Duration = Duration::from_secs(60);

/// Default command/handshake timeout.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);

/// Default key prefix for registry rows.
pub const DEFAULT_PREFIX: &str = "rustpbx:session:";

/// Maximum `SCAN` iterations per sweep, guarding against a pathological server
/// that never returns cursor `0`.
const MAX_SWEEP_ITERATIONS: usize = 100_000;

/// Upsert with alias-priority. `KEYS[1]` = row key; `ARGV[1]` = incoming alias
/// flag (`1`/`0`), `ARGV[2]` = TTL ms, `ARGV[3]` = JSON value.
const REGISTER_SCRIPT: &str = r#"-- rustpbx:register
local existing = redis.call('GET', KEYS[1])
local incoming_alias = ARGV[1] == '1'
if existing then
    local ok, decoded = pcall(cjson.decode, existing)
    if ok and type(decoded) == 'table' then
        local d = decoded['direction']
        local existing_alias = d == 'alias' or (type(d) == 'string' and string.sub(d, 1, 6) == 'alias:')
        if incoming_alias and not existing_alias then
            return 0
        end
    end
end
redis.call('SET', KEYS[1], ARGV[3], 'PX', ARGV[2])
return 1
"#;

/// Remove only a matching row. `ARGV[1]` = node_id, `ARGV[2]` = direction,
/// `ARGV[3]` = has target (`1`/`0`), `ARGV[4]` = target session id.
const UNREGISTER_SCRIPT: &str = r#"-- rustpbx:unregister
local existing = redis.call('GET', KEYS[1])
if not existing then
    return 0
end
local ok, d = pcall(cjson.decode, existing)
if not ok or type(d) ~= 'table' then
    return 0
end
if d['node_id'] ~= ARGV[1] or d['direction'] ~= ARGV[2] then
    return 0
end
local target = d['target_session_id']
if ARGV[3] == '1' then
    if target ~= ARGV[4] then
        return 0
    end
else
    if target ~= nil and target ~= cjson.null then
        return 0
    end
end
return redis.call('DEL', KEYS[1])
"#;

/// Refresh the key TTL only when this node owns the row. `ARGV[1]` = node_id,
/// `ARGV[2]` = TTL ms.
const HEARTBEAT_SCRIPT: &str = r#"-- rustpbx:heartbeat
local existing = redis.call('GET', KEYS[1])
if not existing then
    return 0
end
local ok, d = pcall(cjson.decode, existing)
if not ok or type(d) ~= 'table' or d['node_id'] ~= ARGV[1] then
    return 0
end
redis.call('PEXPIRE', KEYS[1], ARGV[2])
return 1
"#;

/// Delete a row older than the age cutoff (`ARGV[1]` = cutoff ms).
const SWEEP_SCRIPT: &str = r#"-- rustpbx:sweep
local existing = redis.call('GET', KEYS[1])
if not existing then
    return 0
end
local ok, d = pcall(cjson.decode, existing)
if not ok or type(d) ~= 'table' then
    return 0
end
local started = tonumber(d['started_at_ms']) or 0
if started < tonumber(ARGV[1]) then
    return redis.call('DEL', KEYS[1])
end
return 0
"#;

/// Serialized row payload. Flattened so the Lua scripts can read `node_id`,
/// `direction`, `target_session_id` directly.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredSession {
    #[serde(flatten)]
    info: SessionInfo,
    started_at_ms: i64,
}

impl StoredSession {
    fn from_info(info: &SessionInfo) -> Self {
        Self {
            info: info.clone(),
            started_at_ms: info.started_at.timestamp_millis(),
        }
    }
}

enum AttemptError {
    BeforeWrite(String),
    AfterWrite(String),
}

impl AttemptError {
    fn into_registry(self) -> RegistryError {
        match self {
            AttemptError::BeforeWrite(message) | AttemptError::AfterWrite(message) => {
                RegistryError::Unavailable(message)
            }
        }
    }
}

/// [`SessionRegistry`] backed by Redis or Valkey (RESP2 over TCP).
pub struct RedisSessionRegistry {
    endpoint: RedisEndpoint,
    prefix: String,
    ttl: Duration,
    max_age: Duration,
    timeout: Duration,
    conn: tokio::sync::Mutex<Option<Connection>>,
    sweeper_cancel: tokio_util::sync::CancellationToken,
    sweeper_handle: std::sync::Mutex<Option<JoinHandle<()>>>,
}

impl RedisSessionRegistry {
    /// Parse the endpoint and start the SWEA age sweeper.
    ///
    /// `ttl` is the heartbeat-freshness window enforced by Redis key expiry;
    /// `max_age` is the absolute ceiling by `started_at` enforced by the
    /// periodic sweep.
    pub fn new(
        url: &str,
        prefix: impl Into<String>,
        ttl: Duration,
        max_age: Duration,
    ) -> Result<Arc<Self>, RegistryError> {
        let endpoint = RedisEndpoint::parse(url)
            .map_err(|e| RegistryError::Unavailable(format!("invalid session registry redis URL: {e}")))?;
        let prefix = {
            let prefix = prefix.into();
            if prefix.is_empty() {
                DEFAULT_PREFIX.to_string()
            } else {
                prefix
            }
        };
        let reg = Arc::new(Self {
            endpoint,
            prefix,
            ttl,
            max_age,
            timeout: DEFAULT_TIMEOUT,
            conn: tokio::sync::Mutex::new(None),
            sweeper_cancel: tokio_util::sync::CancellationToken::new(),
            sweeper_handle: std::sync::Mutex::new(None),
        });
        reg.clone().start_sweeper();
        Ok(reg)
    }

    /// Upcast to the trait object for injection into consumers.
    pub fn into_ref(self: Arc<Self>) -> SessionRegistryRef {
        self
    }

    /// Parsed endpoint (for diagnostics/tests).
    pub fn endpoint(&self) -> &RedisEndpoint {
        &self.endpoint
    }

    fn start_sweeper(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let cancel = self.sweeper_cancel.clone();
        let handle = utils::spawn(async move {
            let mut interval = tokio::time::interval(SWEEPER_INTERVAL);
            interval.tick().await; // skip immediate tick
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = interval.tick() => {
                        let Some(this) = weak.upgrade() else { break };
                        if let Err(e) = this.sweep().await {
                            tracing::warn!(error = %e, "redis session registry sweep failed");
                        }
                    }
                }
            }
        });
        if let Ok(mut guard) = self.sweeper_handle.lock() {
            *guard = Some(handle);
        }
    }

    fn key(&self, call_id: &str) -> String {
        format!("{}{}", self.prefix, call_id)
    }

    fn ttl_ms(&self) -> i64 {
        self.ttl.as_millis().max(1) as i64
    }

    fn encode(&self, info: &SessionInfo) -> Result<String, RegistryError> {
        serde_json::to_string(&StoredSession::from_info(info))
            .map_err(|e| RegistryError::Unavailable(format!("encode session row failed: {e}")))
    }

    async fn execute_once(&self, commands: &[Vec<String>]) -> Result<Vec<Resp>, AttemptError> {
        let mut guard = self.conn.lock().await;
        if guard.is_none() {
            let connect = tokio::time::timeout(self.timeout, Connection::connect(&self.endpoint))
                .await;
            match connect {
                Err(_) => {
                    return Err(AttemptError::BeforeWrite(format!(
                        "redis connect to {} timed out",
                        self.endpoint.socket_addr()
                    )));
                }
                Ok(Err(e)) => {
                    return Err(AttemptError::BeforeWrite(format!(
                        "redis connect to {} failed: {e}",
                        self.endpoint.socket_addr()
                    )));
                }
                Ok(Ok(conn)) => {
                    *guard = Some(conn);
                }
            }
        }
        let conn = match guard.as_mut() {
            Some(conn) => conn,
            None => return Err(AttemptError::BeforeWrite("redis connection unavailable".into())),
        };
        match tokio::time::timeout(self.timeout, conn.roundtrip(commands)).await {
            Ok(Ok(replies)) => Ok(replies),
            Ok(Err(e)) => {
                *guard = None;
                Err(AttemptError::AfterWrite(format!("redis command failed: {e}")))
            }
            Err(_) => {
                *guard = None;
                Err(AttemptError::AfterWrite("redis command timed out".into()))
            }
        }
    }

    async fn execute(
        &self,
        commands: Vec<Vec<String>>,
        retry_after_write: bool,
    ) -> Result<Vec<Resp>, RegistryError> {
        match self.execute_once(&commands).await {
            Ok(replies) => Ok(replies),
            Err(AttemptError::BeforeWrite(_first)) => match self.execute_once(&commands).await {
                Ok(replies) => Ok(replies),
                Err(second) => Err(second.into_registry()),
            },
            Err(AttemptError::AfterWrite(_first)) if retry_after_write => {
                match self.execute_once(&commands).await {
                    Ok(replies) => Ok(replies),
                    Err(second) => Err(second.into_registry()),
                }
            }
            Err(other) => Err(other.into_registry()),
        }
    }

    /// Age-bound SWEA sweep: delete rows whose `started_at` is older than
    /// `max_age`. Freshness TTL is handled by Redis key expiry.
    pub async fn sweep(&self) -> Result<usize, RegistryError> {
        let cutoff_ms = (chrono::Utc::now()
            - chrono::Duration::from_std(self.max_age).unwrap_or_else(|_| chrono::Duration::hours(12)))
        .timestamp_millis();
        let cutoff = cutoff_ms.to_string();
        let pattern = format!("{}*", self.prefix);
        let mut cursor = "0".to_string();
        let mut deleted = 0usize;
        for _ in 0..MAX_SWEEP_ITERATIONS {
            let replies = self
                .execute(
                    vec![cmd(&["SCAN", &cursor, "MATCH", &pattern, "COUNT", "512"])],
                    true,
                )
                .await?;
            let reply = first_reply(&replies, "sweep scan")?;
            check_error_reply(reply, "sweep scan")?;
            let parts = match reply {
                Resp::Array(Some(parts)) if parts.len() == 2 => parts,
                other => return Err(unexpected_reply("sweep scan", other)),
            };
            let next_cursor = match &parts[0] {
                Resp::Bulk(Some(bytes)) => String::from_utf8_lossy(bytes).into_owned(),
                other => return Err(unexpected_reply("sweep scan cursor", other)),
            };
            let keys = match &parts[1] {
                Resp::Array(Some(keys)) => keys,
                other => return Err(unexpected_reply("sweep scan keys", other)),
            };
            let mut commands = Vec::with_capacity(keys.len());
            for key in keys {
                if let Resp::Bulk(Some(bytes)) = key {
                    if let Ok(key) = std::str::from_utf8(bytes) {
                        commands.push(cmd(&["EVAL", SWEEP_SCRIPT, "1", key, &cutoff]));
                    }
                }
            }
            if !commands.is_empty() {
                let replies = self.execute(commands, true).await?;
                for reply in &replies {
                    check_error_reply(reply, "sweep delete")?;
                    if let Resp::Integer(n) = reply {
                        if *n > 0 {
                            deleted += 1;
                        }
                    }
                }
            }
            cursor = next_cursor;
            if cursor == "0" {
                return Ok(deleted);
            }
        }
        Err(RegistryError::Unavailable(
            "redis sweep exceeded scan iteration limit".into(),
        ))
    }

    async fn fetch(&self, call_id: &str) -> Result<Option<StoredSession>, RegistryError> {
        let key = self.key(call_id);
        let replies = self.execute(vec![cmd(&["GET", &key])], true).await?;
        let reply = first_reply(&replies, "lookup")?;
        check_error_reply(reply, "lookup")?;
        match reply {
            Resp::Bulk(None) => Ok(None),
            Resp::Bulk(Some(bytes)) => {
                let stored: StoredSession = serde_json::from_slice(bytes).map_err(|e| {
                    RegistryError::Unavailable(format!("corrupt session registry row: {e}"))
                })?;
                Ok(Some(stored))
            }
            other => Err(unexpected_reply("lookup", other)),
        }
    }
}

impl Drop for RedisSessionRegistry {
    fn drop(&mut self) {
        self.sweeper_cancel.cancel();
        if let Ok(mut guard) = self.sweeper_handle.lock() {
            if let Some(h) = guard.take() {
                h.abort();
            }
        }
    }
}

fn first_reply<'a>(replies: &'a [Resp], op: &str) -> Result<&'a Resp, RegistryError> {
    replies
        .first()
        .ok_or_else(|| RegistryError::Unavailable(format!("redis {op}: empty reply")))
}

fn check_error_reply(reply: &Resp, op: &str) -> Result<(), RegistryError> {
    match reply {
        Resp::Error(message) => Err(RegistryError::Unavailable(format!(
            "redis {op} failed: {message}"
        ))),
        _ => Ok(()),
    }
}

fn unexpected_reply(op: &str, reply: &Resp) -> RegistryError {
    RegistryError::Unavailable(format!("unexpected redis {op} reply: {reply:?}"))
}

#[async_trait]
impl SessionRegistry for RedisSessionRegistry {
    async fn register(&self, info: &SessionInfo) -> Result<(), RegistryError> {
        let value = self.encode(info)?;
        let key = self.key(&info.call_id);
        let alias = if info.is_alias() { "1" } else { "0" };
        let ttl = self.ttl_ms().to_string();
        let replies = self
            .execute(
                vec![cmd(&["EVAL", REGISTER_SCRIPT, "1", &key, alias, &ttl, &value])],
                true,
            )
            .await?;
        let reply = first_reply(&replies, "register")?;
        check_error_reply(reply, "register")?;
        Ok(())
    }

    async fn claim(&self, info: &SessionInfo) -> Result<bool, RegistryError> {
        let value = self.encode(info)?;
        let key = self.key(&info.call_id);
        let ttl = self.ttl_ms().to_string();
        let replies = self
            .execute(vec![cmd(&["SET", &key, &value, "NX", "PX", &ttl])], false)
            .await?;
        let reply = first_reply(&replies, "claim")?;
        check_error_reply(reply, "claim")?;
        match reply {
            Resp::Simple(s) if s == "OK" => Ok(true),
            Resp::Bulk(None) => Ok(false),
            other => Err(unexpected_reply("claim", other)),
        }
    }

    async fn unregister(&self, info: &SessionInfo) -> Result<(), RegistryError> {
        let key = self.key(&info.call_id);
        let has_target = if info.target_session_id.is_some() {
            "1"
        } else {
            "0"
        };
        let target = info.target_session_id.as_deref().unwrap_or("");
        let replies = self
            .execute(
                vec![cmd(&[
                    "EVAL",
                    UNREGISTER_SCRIPT,
                    "1",
                    &key,
                    &info.node_id,
                    &info.direction,
                    has_target,
                    target,
                ])],
                true,
            )
            .await?;
        let reply = first_reply(&replies, "unregister")?;
        check_error_reply(reply, "unregister")?;
        Ok(())
    }

    async fn heartbeat_node(
        &self,
        node_id: &str,
        live_call_ids: &[String],
    ) -> Result<(), RegistryError> {
        if live_call_ids.is_empty() {
            return Ok(());
        }
        let ttl = self.ttl_ms().to_string();
        let commands: Vec<Vec<String>> = live_call_ids
            .iter()
            .map(|call_id| {
                let key = self.key(call_id);
                cmd(&["EVAL", HEARTBEAT_SCRIPT, "1", &key, node_id, &ttl])
            })
            .collect();
        let replies = self.execute(commands, true).await?;
        for reply in &replies {
            check_error_reply(reply, "heartbeat")?;
        }
        Ok(())
    }

    async fn lookup_owner(&self, call_id: &str) -> Option<String> {
        match self.lookup_owner_checked(call_id).await {
            Ok(owner) => owner,
            Err(e) => {
                tracing::error!(call_id, error = %e, "session registry lookup_owner failed");
                None
            }
        }
    }

    async fn lookup_owner_checked(&self, call_id: &str) -> Result<Option<String>, RegistryError> {
        Ok(self.fetch(call_id).await?.map(|row| row.info.node_id))
    }

    async fn lookup(&self, call_id: &str) -> Option<SessionInfo> {
        match self.fetch(call_id).await {
            Ok(row) => row.map(|stored| stored.info),
            Err(e) => {
                tracing::error!(call_id, error = %e, "session registry lookup failed");
                None
            }
        }
    }

    /// A node is live while at least one of its session keys still exists:
    /// heartbeat refreshes refresh the key TTL, so a crashed node's keys
    /// expire within the TTL window.
    async fn live_nodes(&self) -> Result<Vec<String>, RegistryError> {
        let pattern = format!("{}*", self.prefix);
        let mut cursor = "0".to_string();
        let mut nodes: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for _ in 0..MAX_SWEEP_ITERATIONS {
            let replies = self
                .execute(
                    vec![cmd(&["SCAN", &cursor, "MATCH", &pattern, "COUNT", "512"])],
                    true,
                )
                .await?;
            let reply = first_reply(&replies, "live_nodes scan")?;
            check_error_reply(reply, "live_nodes scan")?;
            let parts = match reply {
                Resp::Array(Some(parts)) if parts.len() == 2 => parts,
                other => return Err(unexpected_reply("live_nodes scan", other)),
            };
            let next_cursor = match &parts[0] {
                Resp::Bulk(Some(bytes)) => String::from_utf8_lossy(bytes).into_owned(),
                other => return Err(unexpected_reply("live_nodes scan cursor", other)),
            };
            let keys = match &parts[1] {
                Resp::Array(Some(keys)) => keys,
                other => return Err(unexpected_reply("live_nodes scan keys", other)),
            };
            let mut commands = Vec::with_capacity(keys.len());
            for key in keys {
                if let Resp::Bulk(Some(bytes)) = key {
                    if let Ok(key) = std::str::from_utf8(bytes) {
                        commands.push(cmd(&["GET", key]));
                    }
                }
            }
            if !commands.is_empty() {
                let replies = self.execute(commands, true).await?;
                for reply in &replies {
                    if let Resp::Bulk(Some(bytes)) = reply {
                        if let Ok(stored) = serde_json::from_slice::<StoredSession>(bytes) {
                            nodes.insert(stored.info.node_id);
                        }
                    }
                }
            }
            cursor = next_cursor;
            if cursor == "0" {
                return Ok(nodes.into_iter().collect());
            }
        }
        Err(RegistryError::Unavailable(
            "redis live_nodes exceeded scan iteration limit".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::net::SocketAddr;
    use std::sync::Mutex as StdMutex;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{TcpListener, TcpStream};

    trait TestExpect<T> {
        fn expect_ok(self, what: &str) -> T;
    }

    impl<T, E: std::fmt::Display> TestExpect<T> for Result<T, E> {
        fn expect_ok(self, what: &str) -> T {
            match self {
                Ok(value) => value,
                Err(error) => panic!("{what}: {error}"),
            }
        }
    }

    impl<T> TestExpect<T> for Option<T> {
        fn expect_ok(self, what: &str) -> T {
            match self {
                Some(value) => value,
                None => panic!("{what}: missing value"),
            }
        }
    }

    #[derive(Clone)]
    struct FakeEntry {
        value: String,
        /// Logical expiry in the fake server's millisecond clock.
        expires_at_ms: Option<u64>,
    }

    /// Fake RESP server state. Expiry uses a test-controlled logical clock
    /// (`advance`) instead of wall-clock sleeps, so TTL tests are deterministic
    /// and fast.
    struct FakeState {
        data: HashMap<String, FakeEntry>,
        require_password: Option<String>,
        commands: Vec<Vec<String>>,
        now_ms: u64,
    }

    impl FakeState {
        fn purge(&mut self) {
            let now = self.now_ms;
            self.data
                .retain(|_, entry| entry.expires_at_ms.is_none_or(|t| now < t));
        }

        fn get(&mut self, key: &str) -> Option<&FakeEntry> {
            self.purge();
            self.data.get(key)
        }
    }

    struct FakeRedis {
        addr: SocketAddr,
        state: Arc<StdMutex<FakeState>>,
        task: JoinHandle<()>,
    }

    impl Drop for FakeRedis {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl FakeRedis {
        fn url(&self) -> String {
            format!("redis://{}", self.addr)
        }

        fn url_with_password(&self, password: &str) -> String {
            format!("redis://:{}@{}", password, self.addr)
        }

        async fn start(require_password: Option<&str>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect_ok("bind fake redis");
            let addr = listener.local_addr().expect_ok("fake redis addr");
            let state = Arc::new(StdMutex::new(FakeState {
                data: HashMap::new(),
                require_password: require_password.map(|p| p.to_string()),
                commands: Vec::new(),
                now_ms: 0,
            }));
            let server_state = state.clone();
            let task = tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else { break };
                    let conn_state = server_state.clone();
                    tokio::spawn(async move {
                        let _ = serve_fake_connection(stream, conn_state).await;
                    });
                }
            });
            Self { addr, state, task }
        }

        fn keys_with_prefix(&self, prefix: &str) -> Vec<String> {
            let mut state = self.state.lock().expect_ok("fake state lock");
            state.purge();
            let mut keys: Vec<String> = state
                .data
                .keys()
                .filter(|k| k.starts_with(prefix))
                .cloned()
                .collect();
            keys.sort();
            keys
        }

        fn stored_node(&self, key: &str) -> Option<String> {
            let mut state = self.state.lock().expect_ok("fake state lock");
            let entry = state.get(key)?;
            let value: serde_json::Value = serde_json::from_str(&entry.value).ok()?;
            value.get("node_id").and_then(|v| v.as_str()).map(|s| s.to_string())
        }

        fn ttl_millis(&self, key: &str) -> Option<i64> {
            let mut state = self.state.lock().expect_ok("fake state lock");
            let now = state.now_ms;
            let entry = state.get(key)?;
            let ttl = entry.expires_at_ms?;
            Some(ttl.saturating_sub(now) as i64)
        }

        /// Advance the fake server clock (expiry/TTL tests use this instead of
        /// real sleeps).
        fn advance(&self, millis: u64) {
            let mut state = self.state.lock().expect_ok("fake state lock");
            state.now_ms += millis;
            state.purge();
        }
    }

    async fn read_command(reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>) -> Option<Vec<String>> {
        let mut line = String::new();
        if reader.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        let count: usize = line.trim().strip_prefix('*')?.parse().ok()?;
        let mut parts = Vec::with_capacity(count);
        for _ in 0..count {
            let mut len_line = String::new();
            reader.read_line(&mut len_line).await.ok()?;
            let len: usize = len_line.trim().strip_prefix('$')?.parse().ok()?;
            let mut buf = vec![0u8; len + 2];
            reader.read_exact(&mut buf).await.ok()?;
            buf.truncate(len);
            parts.push(String::from_utf8_lossy(&buf).into_owned());
        }
        Some(parts)
    }

    fn encode_simple(out: &mut Vec<u8>, text: &str) {
        out.extend_from_slice(format!("+{text}\r\n").as_bytes());
    }

    fn encode_error(out: &mut Vec<u8>, text: &str) {
        out.extend_from_slice(format!("-{text}\r\n").as_bytes());
    }

    fn encode_integer(out: &mut Vec<u8>, value: i64) {
        out.extend_from_slice(format!(":{value}\r\n").as_bytes());
    }

    fn encode_bulk(out: &mut Vec<u8>, value: Option<&str>) {
        match value {
            Some(value) => {
                out.extend_from_slice(format!("${}\r\n", value.len()).as_bytes());
                out.extend_from_slice(value.as_bytes());
                out.extend_from_slice(b"\r\n");
            }
            None => out.extend_from_slice(b"$-1\r\n"),
        }
    }

    fn encode_bulk_array(out: &mut Vec<u8>, values: &[String]) {
        out.extend_from_slice(format!("*{}\r\n", values.len()).as_bytes());
        for value in values {
            encode_bulk(out, Some(value));
        }
    }

    async fn serve_fake_connection(
        stream: TcpStream,
        state: Arc<StdMutex<FakeState>>,
    ) -> std::io::Result<()> {
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);
        let mut authenticated = state
            .lock()
            .expect_ok("fake state lock")
            .require_password
            .is_none();
        while let Some(command) = read_command(&mut reader).await {
            if command.is_empty() {
                continue;
            }
            let mut out = Vec::new();
            let name = command[0].to_ascii_uppercase();
            let args = &command[1..];
            match name.as_str() {
                "AUTH" => {
                    let mut guard = state.lock().expect_ok("fake state lock");
                    let provided = if args.len() >= 2 { &args[1] } else { &args[0] };
                    match &guard.require_password {
                        Some(expected) if expected == provided => {
                            authenticated = true;
                            encode_simple(&mut out, "OK");
                        }
                        Some(_) => encode_error(&mut out, "WRONGPASS invalid username-password pair"),
                        None => encode_error(&mut out, "ERR AUTH called without any password configured"),
                    }
                    guard.commands.push(command.clone());
                }
                "SELECT" => encode_simple(&mut out, "OK"),
                "PING" => encode_simple(&mut out, "PONG"),
                "GET" => {
                    if !authenticated {
                        encode_error(&mut out, "NOAUTH Authentication required.");
                    } else {
                        let mut guard = state.lock().expect_ok("fake state lock");
                        let value = guard.get(&args[0]).map(|e| e.value.clone());
                        encode_bulk(&mut out, value.as_deref());
                        guard.commands.push(command.clone());
                    }
                }
                "SET" => {
                    if !authenticated {
                        encode_error(&mut out, "NOAUTH Authentication required.");
                    } else {
                        let key = args[0].clone();
                        let value = args[1].clone();
                        let mut nx = false;
                        let mut px: Option<u64> = None;
                        let mut i = 2;
                        while i < args.len() {
                            match args[i].to_ascii_uppercase().as_str() {
                                "NX" => nx = true,
                                "PX" => {
                                    px = args.get(i + 1).and_then(|v| v.parse().ok());
                                    i += 1;
                                }
                                _ => {}
                            }
                            i += 1;
                        }
                        let mut guard = state.lock().expect_ok("fake state lock");
                        guard.purge();
                        if nx && guard.data.contains_key(&key) {
                            encode_bulk(&mut out, None);
                        } else {
                            let expires_at_ms = px.map(|ms| guard.now_ms + ms);
                            guard.data.insert(
                                key,
                                FakeEntry {
                                    value,
                                    expires_at_ms,
                                },
                            );
                            encode_simple(&mut out, "OK");
                        }
                        guard.commands.push(command.clone());
                    }
                }
                "DEL" => {
                    if !authenticated {
                        encode_error(&mut out, "NOAUTH Authentication required.");
                    } else {
                        let mut guard = state.lock().expect_ok("fake state lock");
                        guard.purge();
                        let mut removed = 0;
                        for key in args {
                            if guard.data.remove(key).is_some() {
                                removed += 1;
                            }
                        }
                        encode_integer(&mut out, removed);
                        guard.commands.push(command.clone());
                    }
                }
                "PEXPIRE" => {
                    if !authenticated {
                        encode_error(&mut out, "NOAUTH Authentication required.");
                    } else {
                        let key = &args[0];
                        let ms: u64 = args[1].parse().unwrap_or(0);
                        let mut guard = state.lock().expect_ok("fake state lock");
                        guard.purge();
                        let now_ms = guard.now_ms;
                        let updated = match guard.data.get_mut(key) {
                            Some(entry) => {
                                entry.expires_at_ms = Some(now_ms + ms);
                                true
                            }
                            None => false,
                        };
                        encode_integer(&mut out, i64::from(updated));
                        guard.commands.push(command.clone());
                    }
                }
                "SCAN" => {
                    if !authenticated {
                        encode_error(&mut out, "NOAUTH Authentication required.");
                    } else {
                        let pattern = args
                            .iter()
                            .position(|a| a.eq_ignore_ascii_case("MATCH"))
                            .and_then(|i| args.get(i + 1))
                            .cloned()
                            .unwrap_or_else(|| "*".to_string());
                        let prefix = pattern.strip_suffix('*').unwrap_or(&pattern);
                        let keys = {
                            let mut guard = state.lock().expect_ok("fake state lock");
                            guard.purge();
                            let mut keys: Vec<String> = guard
                                .data
                                .keys()
                                .filter(|k| k.starts_with(prefix))
                                .cloned()
                                .collect();
                            keys.sort();
                            guard.commands.push(command.clone());
                            keys
                        };
                        out.extend_from_slice(b"*2\r\n");
                        encode_bulk(&mut out, Some("0"));
                        encode_bulk_array(&mut out, &keys);
                    }
                }
                "EVAL" => {
                    if !authenticated {
                        encode_error(&mut out, "NOAUTH Authentication required.");
                    } else {
                        let script = &args[0];
                        let numkeys: usize = args[1].parse().unwrap_or(0);
                        let keys = &args[2..2 + numkeys];
                        let script_args = &args[2 + numkeys..];
                        let mut guard = state.lock().expect_ok("fake state lock");
                        guard.commands.push(command.clone());
                        if script.contains("-- rustpbx:register") {
                            let incoming_alias = script_args[0] == "1";
                            let ttl_ms: u64 = script_args[1].parse().unwrap_or(1);
                            let value = script_args[2].clone();
                            guard.purge();
                            let allowed = match guard.data.get(&keys[0]) {
                                Some(existing) if incoming_alias => {
                                    let decoded: serde_json::Value =
                                        serde_json::from_str(&existing.value).unwrap_or_default();
                                    let direction = decoded
                                        .get("direction")
                                        .and_then(|d| d.as_str())
                                        .unwrap_or("");
                                    direction == "alias" || direction.starts_with("alias:")
                                }
                                _ => true,
                            };
                            if allowed {
                                let expires_at_ms = Some(guard.now_ms + ttl_ms);
                                guard.data.insert(
                                    keys[0].clone(),
                                    FakeEntry {
                                        value,
                                        expires_at_ms,
                                    },
                                );
                                encode_integer(&mut out, 1);
                            } else {
                                encode_integer(&mut out, 0);
                            }
                        } else if script.contains("-- rustpbx:unregister") {
                            let node_id = &script_args[0];
                            let direction = &script_args[1];
                            let has_target = script_args[2] == "1";
                            let target = &script_args[3];
                            guard.purge();
                            let matches = match guard.data.get(&keys[0]) {
                                Some(existing) => {
                                    let decoded: serde_json::Value =
                                        serde_json::from_str(&existing.value).unwrap_or_default();
                                    let node = decoded.get("node_id").and_then(|v| v.as_str());
                                    let dir = decoded.get("direction").and_then(|v| v.as_str());
                                    let row_target = decoded
                                        .get("target_session_id")
                                        .and_then(|v| v.as_str());
                                    node == Some(node_id.as_str())
                                        && dir == Some(direction.as_str())
                                        && if has_target {
                                            row_target == Some(target.as_str())
                                        } else {
                                            row_target.is_none()
                                        }
                                }
                                None => false,
                            };
                            if matches {
                                guard.data.remove(&keys[0]);
                                encode_integer(&mut out, 1);
                            } else {
                                encode_integer(&mut out, 0);
                            }
                        } else if script.contains("-- rustpbx:heartbeat") {
                            let node_id = &script_args[0];
                            let ttl_ms: u64 = script_args[1].parse().unwrap_or(1);
                            guard.purge();
                            let owned = match guard.data.get(&keys[0]) {
                                Some(existing) => {
                                    let decoded: serde_json::Value =
                                        serde_json::from_str(&existing.value).unwrap_or_default();
                                    decoded.get("node_id").and_then(|v| v.as_str())
                                        == Some(node_id.as_str())
                                }
                                None => false,
                            };
                            if owned {
                                let now_ms = guard.now_ms;
                                if let Some(entry) = guard.data.get_mut(&keys[0]) {
                                    entry.expires_at_ms = Some(now_ms + ttl_ms);
                                }
                                encode_integer(&mut out, 1);
                            } else {
                                encode_integer(&mut out, 0);
                            }
                        } else if script.contains("-- rustpbx:sweep") {
                            let cutoff: i64 = script_args[0].parse().unwrap_or(0);
                            guard.purge();
                            let expired = match guard.data.get(&keys[0]) {
                                Some(existing) => {
                                    let decoded: serde_json::Value =
                                        serde_json::from_str(&existing.value).unwrap_or_default();
                                    decoded.get("started_at_ms").and_then(|v| v.as_i64())
                                        .is_some_and(|started| started < cutoff)
                                }
                                None => false,
                            };
                            if expired {
                                guard.data.remove(&keys[0]);
                                encode_integer(&mut out, 1);
                            } else {
                                encode_integer(&mut out, 0);
                            }
                        } else {
                            encode_error(&mut out, "ERR unknown rustpbx fake script");
                        }
                    }
                }
                other => {
                    encode_error(&mut out, &format!("ERR unknown command '{other}'"));
                }
            }
            write_half.write_all(&out).await?;
        }
        Ok(())
    }

    fn registry(fake: &FakeRedis, ttl: Duration, max_age: Duration) -> Arc<RedisSessionRegistry> {
        RedisSessionRegistry::new(&fake.url(), "test:session:", ttl, max_age)
            .expect_ok("registry construction")
    }

    fn info(call_id: &str, node_id: &str) -> SessionInfo {
        let mut info = SessionInfo::new(call_id, node_id);
        info.caller = "1001".into();
        info.callee = "1002".into();
        info.direction = "inbound".into();
        info
    }

    #[test]
    fn parses_redis_urls_and_rejects_tls() {
        let basic = RedisEndpoint::parse("redis://127.0.0.1:6379").expect_ok("parse basic");
        assert_eq!(basic.host, "127.0.0.1");
        assert_eq!(basic.port, 6379);
        assert_eq!(basic.username, None);
        assert_eq!(basic.password, None);
        assert_eq!(basic.db, None);

        let full = RedisEndpoint::parse("redis://ops:s3cret@cache.internal:6380/2").expect_ok("parse full");
        assert_eq!(full.host, "cache.internal");
        assert_eq!(full.port, 6380);
        assert_eq!(full.username.as_deref(), Some("ops"));
        assert_eq!(full.password.as_deref(), Some("s3cret"));
        assert_eq!(full.db, Some(2));

        let password_only = RedisEndpoint::parse("redis://:pw@127.0.0.1").expect_ok("parse password only");
        assert_eq!(password_only.port, 6379);
        assert_eq!(password_only.username, None);
        assert_eq!(password_only.password.as_deref(), Some("pw"));

        assert!(RedisEndpoint::parse("rediss://127.0.0.1:6379").is_err());
        assert!(RedisEndpoint::parse("http://127.0.0.1:6379").is_err());
        assert!(RedisEndpoint::parse("redis://127.0.0.1:6379/notadb").is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn register_lookup_unregister_roundtrip_matches_db_semantics() {
        let fake = FakeRedis::start(None).await;
        let reg = registry(&fake, Duration::from_secs(3600), Duration::from_secs(43200));

        reg.register(&info("a", "node-1")).await.expect_ok("register a");
        reg.register(&info("b", "node-2")).await.expect_ok("register b");
        assert_eq!(reg.lookup_owner("a").await.as_deref(), Some("node-1"));
        assert_eq!(reg.lookup_owner_checked("b").await.expect_ok("checked").as_deref(), Some("node-2"));
        let full = reg.lookup("a").await.expect_ok("lookup a");
        assert_eq!(full.caller, "1001");
        assert_eq!(full.callee, "1002");

        // Same call id, node ownership changes (session resurrected elsewhere).
        reg.register(&info("a", "node-3")).await.expect_ok("re-register");
        assert_eq!(reg.lookup_owner("a").await.as_deref(), Some("node-3"));

        // Dialog alias maps to the canonical session id.
        let target = format!("{}-{}", "a".repeat(32), "b".repeat(100));
        reg.register(&SessionInfo::dialog_alias("dlg", target.clone(), "node-2"))
            .await
            .expect_ok("register alias");
        let alias = reg.lookup("dlg").await.expect_ok("lookup alias");
        assert!(alias.is_alias());
        assert_eq!(alias.canonical_session_id(), target);
        let (owner, canonical) = crate::call::runtime::resolve_owner_and_session(
            &(reg.clone() as SessionRegistryRef),
            "dlg",
        )
        .await
        .expect_ok("resolve owner");
        assert_eq!(owner, "node-2");
        assert_eq!(canonical, target);

        // Alias must not overwrite a canonical row.
        reg.register(&SessionInfo::dialog_alias("a", "sess-x", "node-9"))
            .await
            .expect_ok("alias over canonical");
        let canonical_after = reg.lookup("a").await.expect_ok("lookup a after alias");
        assert!(!canonical_after.is_alias());
        assert_eq!(canonical_after.node_id, "node-3");

        // Canonical row overwrites an alias row.
        reg.register(&info("dlg", "node-4")).await.expect_ok("canonical over alias");
        let replaced = reg.lookup("dlg").await.expect_ok("lookup replaced");
        assert!(!replaced.is_alias());
        assert_eq!(replaced.node_id, "node-4");

        // Unregister removes only a matching row.
        reg.unregister(&info("a", "node-wrong")).await.expect_ok("mismatch");
        assert!(reg.lookup("a").await.is_some());
        reg.unregister(&info("a", "node-3")).await.expect_ok("matching");
        assert!(reg.lookup("a").await.is_none());
        assert!(reg.lookup_owner_checked("a").await.expect_ok("checked gone").is_none());

        // Alias unregister requires matching target; a fresh dialog alias id
        // is used because "dlg" currently holds a canonical row.
        reg.register(&SessionInfo::dialog_alias("dlg-alias", "target-2", "node-2"))
            .await
            .expect_ok("alias seed");
        reg.unregister(&SessionInfo::dialog_alias("dlg-alias", "wrong-target", "node-2"))
            .await
            .expect_ok("wrong target");
        assert!(reg.lookup("dlg-alias").await.is_some());
        reg.unregister(&SessionInfo::dialog_alias("dlg-alias", "target-2", "node-2"))
            .await
            .expect_ok("matching alias");
        assert!(reg.lookup("dlg-alias").await.is_none());
        // The canonical row on "dlg" was never touched by alias operations.
        reg.unregister(&info("dlg", "node-4")).await.expect_ok("canonical cleanup");
        assert!(reg.lookup("dlg").await.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn claim_is_first_writer_wins_and_reusable_after_unregister() {
        let fake = FakeRedis::start(None).await;
        let reg = registry(&fake, Duration::from_secs(3600), Duration::from_secs(43200));
        let a = info("trunk-root", "node-a");
        let b = info("trunk-root", "node-b");
        let (a_won, b_won) = tokio::join!(reg.claim(&a), reg.claim(&b));
        let a_won = a_won.expect_ok("claim a");
        let b_won = b_won.expect_ok("claim b");
        assert_ne!(a_won, b_won);
        let (owner, other) = if a_won { (&a, &b) } else { (&b, &a) };
        reg.unregister(other).await.expect_ok("unregister other");
        assert_eq!(
            reg.lookup_owner_checked(&owner.call_id).await.expect_ok("owner").as_deref(),
            Some(owner.node_id.as_str())
        );
        reg.unregister(owner).await.expect_ok("unregister owner");
        assert!(reg.claim(other).await.expect_ok("claim after unregister"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn heartbeat_refreshes_live_rows_and_ghosts_age_out() {
        let fake = FakeRedis::start(None).await;
        let ttl = Duration::from_millis(400);
        let reg = registry(&fake, ttl, Duration::from_secs(3600));
        reg.register(&info("live", "node-1")).await.expect_ok("register live");
        reg.register(&info("ghost", "node-1")).await.expect_ok("register ghost");
        reg.register(&info("other", "node-2")).await.expect_ok("register other");

        // Register armed each key with the TTL as the expiry.
        assert!(fake.ttl_millis("test:session:live").is_some());
        fake.advance(250);
        reg.heartbeat_node("node-1", &["live".to_string(), "other".to_string()])
            .await
            .expect_ok("heartbeat");

        fake.advance(250);
        assert!(reg.lookup_owner("live").await.is_some(), "live row refreshed");
        assert!(reg.lookup_owner("ghost").await.is_none(), "unlisted ghost expired");
        // node-2's row was listed but owned by another node → not refreshed.
        assert!(reg.lookup_owner("other").await.is_none(), "foreign row not refreshed");

        // Empty live list refreshes nothing.
        reg.register(&info("idle", "node-1")).await.expect_ok("register idle");
        fake.advance(250);
        reg.heartbeat_node("node-1", &[]).await.expect_ok("empty heartbeat");
        fake.advance(250);
        assert!(reg.lookup_owner("idle").await.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sweep_deletes_rows_older_than_max_age_even_when_fresh() {
        let fake = FakeRedis::start(None).await;
        let reg = registry(&fake, Duration::from_secs(3600), Duration::from_secs(60));
        let mut ancient = info("ancient", "node-1");
        ancient.started_at = chrono::Utc::now() - chrono::Duration::seconds(120);
        reg.register(&ancient).await.expect_ok("register ancient");
        reg.register(&info("young", "node-1")).await.expect_ok("register young");

        let deleted = reg.sweep().await.expect_ok("sweep");
        assert_eq!(deleted, 1);
        assert!(reg.lookup("ancient").await.is_none());
        assert!(reg.lookup("young").await.is_some());
        assert_eq!(fake.keys_with_prefix("test:session:"), vec!["test:session:young".to_string()]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn prefix_isolates_registries_on_the_same_server() {
        let fake = FakeRedis::start(None).await;
        let a = RedisSessionRegistry::new(
            &fake.url(),
            "tenant-a:",
            Duration::from_secs(3600),
            Duration::from_secs(43200),
        )
        .expect_ok("registry a");
        let b = RedisSessionRegistry::new(
            &fake.url(),
            "tenant-b:",
            Duration::from_secs(3600),
            Duration::from_secs(43200),
        )
        .expect_ok("registry b");
        a.register(&info("shared-id", "node-a")).await.expect_ok("a register");
        b.register(&info("shared-id", "node-b")).await.expect_ok("b register");
        assert_eq!(a.lookup_owner("shared-id").await.as_deref(), Some("node-a"));
        assert_eq!(b.lookup_owner("shared-id").await.as_deref(), Some("node-b"));
        assert_eq!(fake.stored_node("tenant-a:shared-id").as_deref(), Some("node-a"));
        assert_eq!(fake.stored_node("tenant-b:shared-id").as_deref(), Some("node-b"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn authenticates_when_url_carries_password() {
        let fake = FakeRedis::start(Some("s3cret")).await;
        let good = RedisSessionRegistry::new(
            &fake.url_with_password("s3cret"),
            "auth:",
            Duration::from_secs(3600),
            Duration::from_secs(43200),
        )
        .expect_ok("registry good");
        good.register(&info("a", "node-1")).await.expect_ok("authenticated register");
        assert_eq!(good.lookup_owner("a").await.as_deref(), Some("node-1"));

        let bad = RedisSessionRegistry::new(
            &fake.url_with_password("wrong"),
            "auth:",
            Duration::from_secs(3600),
            Duration::from_secs(43200),
        )
        .expect_ok("registry bad");
        let error = bad
            .lookup_owner_checked("a")
            .await
            .expect_err("wrong password must fail");
        assert!(error.to_string().contains("AUTH"), "unexpected error: {error}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unavailable_server_surfaces_errors_instead_of_not_found() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect_ok("bind");
        let addr = listener.local_addr().expect_ok("addr");
        drop(listener);
        let reg = RedisSessionRegistry::new(
            &format!("redis://{addr}"),
            "down:",
            Duration::from_secs(3600),
            Duration::from_secs(43200),
        )
        .expect_ok("registry");
        let error = reg
            .lookup_owner_checked("a")
            .await
            .expect_err("connection refused must surface");
        assert!(matches!(error, RegistryError::Unavailable(_)));
        assert!(reg.register(&info("a", "node-1")).await.is_err());
        assert!(reg.lookup_owner("a").await.is_none());
        assert!(reg.lookup("a").await.is_none());
    }

    async fn wait_until_row_gone(reg: &RedisSessionRegistry, call_id: &str, budget_ms: u64) {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(budget_ms);
        loop {
            if reg.lookup_owner(call_id).await.is_none() {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("row {call_id} did not expire within {budget_ms}ms");
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    async fn delete_by_prefix(endpoint: &RedisEndpoint, prefix: &str) {
        let mut conn = Connection::connect(endpoint)
            .await
            .expect_ok("cleanup connection");
        let mut cursor = "0".to_string();
        let pattern = format!("{prefix}*");
        loop {
            let replies = conn
                .roundtrip(&[cmd(&["SCAN", &cursor, "MATCH", &pattern, "COUNT", "512"])])
                .await
                .expect_ok("SCAN keys");
            let Some(Resp::Array(Some(items))) = replies.first() else {
                return;
            };
            let mut next = "0".to_string();
            if let Some(Resp::Bulk(Some(raw))) = items.first() {
                next = String::from_utf8_lossy(raw).into_owned();
            }
            if let Some(Resp::Array(Some(keys))) = items.get(1) {
                let dels: Vec<Vec<String>> = keys
                    .iter()
                    .filter_map(|key| match key {
                        Resp::Bulk(Some(raw)) => {
                            let key = String::from_utf8_lossy(raw).into_owned();
                            Some(cmd(&["DEL", &key]))
                        }
                        _ => None,
                    })
                    .collect();
                if !dels.is_empty() {
                    conn.roundtrip(&dels).await.expect_ok("DEL keys");
                }
            }
            if next == "0" {
                break;
            }
            cursor = next;
        }
    }

    /// Real Redis/Valkey integration: executes the actual Lua scripts server
    /// side (`EVAL` + `cjson`) instead of the in-process fake. Run with:
    ///   RUSTPBX_TEST_REDIS_URL=redis://127.0.0.1:6379/15 \
    ///   cargo +stable test --offline --lib \
    ///     call::runtime::redis_session_registry::tests::real_redis_lua_scripts_roundtrip \
    ///     -- --ignored --exact --nocapture
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires RUSTPBX_TEST_REDIS_URL pointing at a real Redis/Valkey instance"]
    async fn real_redis_lua_scripts_roundtrip() {
        let url = std::env::var("RUSTPBX_TEST_REDIS_URL")
            .expect_ok("RUSTPBX_TEST_REDIS_URL must be set");
        let endpoint = RedisEndpoint::parse(&url).expect_ok("parse RUSTPBX_TEST_REDIS_URL");
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let prefix = format!("rustpbx:itest:{}:{}:", std::process::id(), stamp);

        let reg = RedisSessionRegistry::new(
            &url,
            &prefix,
            Duration::from_secs(3600),
            Duration::from_secs(43200),
        )
        .expect_ok("registry construction");

        // register / lookup roundtrip
        let canonical = info("itest-canonical", "node-a");
        reg.register(&canonical).await.expect_ok("register canonical");
        assert_eq!(
            reg.lookup_owner("itest-canonical").await.as_deref(),
            Some("node-a")
        );
        let stored = reg.lookup("itest-canonical").await.expect_ok("lookup row");
        assert_eq!(stored.caller, "1001");
        assert_eq!(stored.callee, "1002");
        assert_eq!(stored.direction, "inbound");

        // alias cannot override a canonical row
        let alias = SessionInfo::dialog_alias("itest-alias", "itest-canonical", "node-b");
        reg.register(&alias).await.expect_ok("register alias");
        let alias_row = reg.lookup("itest-alias").await.expect_ok("lookup alias");
        assert_eq!(alias_row.direction, SessionInfo::ALIAS_DIRECTION);
        assert_eq!(
            alias_row.target_session_id.as_deref(),
            Some("itest-canonical")
        );
        let hijack =
            SessionInfo::dialog_alias("itest-canonical", "itest-other-session", "node-c");
        reg.register(&hijack).await.expect_ok("register hijack alias");
        assert_eq!(
            reg.lookup_owner("itest-canonical").await.as_deref(),
            Some("node-a")
        );

        // unregister only matches (node_id, direction, target)
        let mut wrong_owner = alias.clone();
        wrong_owner.node_id = "node-x".to_string();
        reg.unregister(&wrong_owner)
            .await
            .expect_ok("unregister wrong owner");
        assert!(reg.lookup_owner("itest-alias").await.is_some());
        reg.unregister(&alias).await.expect_ok("unregister alias");
        assert!(reg.lookup_owner("itest-alias").await.is_none());

        // canonical rows may overwrite each other
        let replacement = info("itest-canonical", "node-b");
        reg.register(&replacement)
            .await
            .expect_ok("canonical overwrite");
        assert_eq!(
            reg.lookup_owner("itest-canonical").await.as_deref(),
            Some("node-b")
        );

        // claim is first-writer-wins
        let claim_a = info("itest-claim", "node-a");
        let claim_b = info("itest-claim", "node-b");
        assert!(reg.claim(&claim_a).await.expect_ok("claim a"));
        assert!(!reg.claim(&claim_b).await.expect_ok("claim b"));
        assert_eq!(
            reg.lookup_owner("itest-claim").await.as_deref(),
            Some("node-a")
        );
        reg.unregister(&claim_a)
            .await
            .expect_ok("unregister claim");
        assert!(reg.claim(&claim_b).await.expect_ok("claim b after unregister"));

        // natural TTL expiry + heartbeat refresh on real server clocks
        let short = RedisSessionRegistry::new(
            &url,
            &prefix,
            Duration::from_millis(600),
            Duration::from_secs(3600),
        )
        .expect_ok("short ttl registry");
        short
            .register(&info("itest-ttl", "node-a"))
            .await
            .expect_ok("register ttl row");
        short
            .register(&info("itest-hb", "node-a"))
            .await
            .expect_ok("register heartbeat row");
        let started = tokio::time::Instant::now();
        while started.elapsed() < Duration::from_millis(950) {
            short
                .heartbeat_node("node-a", &["itest-hb".to_string()])
                .await
                .expect_ok("heartbeat live row");
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        assert_eq!(
            short.lookup_owner("itest-hb").await.as_deref(),
            Some("node-a")
        );
        wait_until_row_gone(&short, "itest-ttl", 3000).await;
        // a foreign node's heartbeat cannot keep someone else's row alive
        short
            .heartbeat_node("node-z", &["itest-hb".to_string()])
            .await
            .expect_ok("foreign heartbeat");
        wait_until_row_gone(&short, "itest-hb", 3000).await;

        // age-bound sweep removes rows even while their TTL is still fresh
        let age_reg = RedisSessionRegistry::new(
            &url,
            &prefix,
            Duration::from_secs(60),
            Duration::from_millis(250),
        )
        .expect_ok("age sweep registry");
        age_reg
            .register(&info("itest-age-1", "node-a"))
            .await
            .expect_ok("register age 1");
        age_reg
            .register(&info("itest-age-2", "node-b"))
            .await
            .expect_ok("register age 2");
        let started = tokio::time::Instant::now();
        while started.elapsed() < Duration::from_millis(400) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let deleted = age_reg.sweep().await.expect_ok("sweep real redis");
        assert!(deleted >= 2, "expected sweep to delete >= 2 rows, got {deleted}");
        assert!(age_reg.lookup_owner("itest-age-1").await.is_none());

        delete_by_prefix(&endpoint, &prefix).await;
    }
}
