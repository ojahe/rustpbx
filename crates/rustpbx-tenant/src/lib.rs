#![forbid(unsafe_code)]
//! Production control-plane identity primitives backed by SQL (PostgreSQL or
//! SQLite via `sqlx::AnyPool`).
//!
//! Design rules:
//! - tenants are logical (`tenant_id`), never inferred from hostname/subdomain;
//! - an API token is generated once, stored only as a SHA-256 hash plus a
//!   short prefix/suffix for identification, and resolved exclusively on the
//!   server from the `Authorization`/token header;
//! - revoked/expired tokens and disabled tenants are rejected at lookup time;
//! - schemas are versioned and applied idempotently on startup.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::AnyPool;
use std::time::{SystemTime, UNIX_EPOCH};

pub const PLATFORM_TENANT_ID: i64 = 1;

/// Dialect-aware SQL helpers for `sqlx::AnyPool`.
///
/// `sqlx`'s `Any` driver does not rewrite bind placeholders: SQL text is sent
/// verbatim to the backend. SQLite/MySQL use `?` while PostgreSQL requires
/// `$1..$N`, so every SQL statement executed through `AnyPool` must go through
/// these helpers instead of calling `sqlx::query*` directly.
pub mod any_sql {
    use sqlx::{
        Any, AnyPool, Row,
        any::{AnyArguments, AnyRow},
        query::{Query, QueryAs, QueryScalar},
    };

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SqlDialect {
        Sqlite,
        Postgres,
        Other,
    }

    pub fn dialect_for_url(url: &str) -> SqlDialect {
        if url.starts_with("postgres://") || url.starts_with("postgresql://") {
            SqlDialect::Postgres
        } else if url.starts_with("sqlite:") || url == ":memory:" {
            SqlDialect::Sqlite
        } else {
            SqlDialect::Other
        }
    }

    pub fn dialect_of(pool: &AnyPool) -> SqlDialect {
        dialect_for_url(pool.connect_options().database_url.as_str())
    }

    /// Convert `?` placeholders to `$1..$N` for PostgreSQL, leaving quoted
    /// string literals untouched. Other dialects receive the SQL unchanged.
    pub fn rewrite(sql: &str, dialect: SqlDialect) -> String {
        if dialect != SqlDialect::Postgres {
            return sql.to_string();
        }
        let mut out = String::with_capacity(sql.len() + 16);
        let mut next = 1usize;
        let mut in_single_quote = false;
        let mut chars = sql.chars();
        while let Some(ch) = chars.next() {
            if ch == '\'' {
                out.push(ch);
                if in_single_quote && chars.clone().next() == Some('\'') {
                    out.push(chars.next().unwrap_or('\''));
                } else {
                    in_single_quote = !in_single_quote;
                }
            } else if ch == '?' && !in_single_quote {
                out.push('$');
                out.push_str(&next.to_string());
                next += 1;
            } else {
                out.push(ch);
            }
        }
        out
    }

    fn prepared(pool: &AnyPool, sql: &'static str) -> String {
        rewrite(sql, dialect_of(pool))
    }

    pub fn query<'q>(pool: &AnyPool, sql: &'static str) -> Query<'q, Any, AnyArguments> {
        sqlx::query(sqlx::AssertSqlSafe(prepared(pool, sql)))
    }

    pub fn query_as<'q, O>(pool: &AnyPool, sql: &'static str) -> QueryAs<'q, Any, O, AnyArguments>
    where
        O: for<'r> sqlx::FromRow<'r, AnyRow>,
    {
        sqlx::query_as(sqlx::AssertSqlSafe(prepared(pool, sql)))
    }

    pub fn query_scalar<'q, O>(
        pool: &AnyPool,
        sql: &'static str,
    ) -> QueryScalar<'q, Any, O, AnyArguments>
    where
        (O,): for<'r> sqlx::FromRow<'r, AnyRow>,
    {
        sqlx::query_scalar(sqlx::AssertSqlSafe(prepared(pool, sql)))
    }

    /// Extract a column value while keeping callers independent of `AnyRow`'s
    /// concrete decode error type.
    pub fn row_get<'r, T>(row: &'r AnyRow, column: &str) -> Result<T, sqlx::Error>
    where
        T: sqlx::Decode<'r, Any> + sqlx::Type<Any>,
    {
        row.try_get(column)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TenantId(pub i64);

impl TenantId {
    pub const PLATFORM: Self = Self(PLATFORM_TENANT_ID);

    pub fn is_platform(self) -> bool {
        self.0 == PLATFORM_TENANT_ID
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TenantKind {
    Platform,
    Organisation,
}

impl TenantKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Platform => "platform",
            Self::Organisation => "organisation",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "platform" => Self::Platform,
            _ => Self::Organisation,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TenantStatus {
    Active,
    Disabled,
}

impl TenantStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Disabled => "disabled",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "disabled" => Self::Disabled,
            _ => Self::Active,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Tenant {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Tenant {
    pub fn tenant_kind(&self) -> TenantKind {
        TenantKind::parse(&self.kind)
    }

    pub fn tenant_status(&self) -> TenantStatus {
        TenantStatus::parse(&self.status)
    }
}

/// Public metadata for a stored token. The plaintext secret and its hash are
/// never returned by list/detail queries.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ApiTokenRecord {
    pub id: String,
    pub tenant_id: i64,
    pub name: String,
    pub token_prefix: String,
    pub token_last4: String,
    pub scopes: String,
    pub expires_at: Option<i64>,
    pub revoked_at: Option<i64>,
    pub last_used_at: Option<i64>,
    pub created_at: i64,
}

impl ApiTokenRecord {
    pub fn scope_list(&self) -> Vec<String> {
        serde_json::from_str(&self.scopes).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct IssuedToken {
    /// Plaintext bearer token. Returned exactly once at creation time.
    pub token: String,
    pub record: ApiTokenRecord,
}

/// Authenticated server-side identity resolved from a database token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenPrincipal {
    pub token_id: String,
    pub token_name: String,
    pub tenant_id: i64,
    pub scopes: Vec<String>,
}

impl TokenPrincipal {
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct AuditRecord {
    pub id: i64,
    pub tenant_id: i64,
    pub actor: String,
    pub action: String,
    pub resource: String,
    pub detail: String,
    pub created_at: i64,
}

/// Audit metadata passed to a mutation so the business write and the audit
/// row can be committed in one database transaction.
#[derive(Debug, Clone)]
pub struct AuditEntry {
    pub tenant_id: i64,
    pub actor: String,
    pub action: String,
    pub resource: String,
    pub detail: serde_json::Value,
}

#[derive(Debug, thiserror::Error)]
pub enum TenantError {
    #[error("invalid input: {0}")]
    Validation(String),
    #[error("tenant not found")]
    TenantNotFound,
    #[error("token not found")]
    TokenNotFound,
    #[error("platform tenant cannot be disabled")]
    PlatformTenantProtected,
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

pub type TenantResult<T> = Result<T, TenantError>;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn validate_name(field: &str, value: &str) -> TenantResult<()> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(TenantError::Validation(format!("{field} must not be empty")));
    }
    if trimmed.len() > 200 {
        return Err(TenantError::Validation(format!(
            "{field} must be at most 200 characters"
        )));
    }
    Ok(())
}

fn validate_scopes(scopes: &[String]) -> TenantResult<()> {
    if scopes.is_empty() {
        return Err(TenantError::Validation(
            "at least one scope is required".to_string(),
        ));
    }
    if scopes.len() > 64 {
        return Err(TenantError::Validation(
            "at most 64 scopes are allowed".to_string(),
        ));
    }
    for scope in scopes {
        if scope.trim().is_empty() || scope.len() > 128 {
            return Err(TenantError::Validation(format!(
                "invalid scope: {scope:?}"
            )));
        }
    }
    let mut unique = scopes.to_vec();
    unique.sort();
    unique.dedup();
    if unique.len() != scopes.len() {
        return Err(TenantError::Validation(
            "duplicate scope in token request".to_string(),
        ));
    }
    Ok(())
}

/// Versioned, idempotent control-plane schema. Each entry is executed once in
/// its own transaction and recorded in `control_schema_migrations`.
const SCHEMA_MIGRATIONS: &[(&str, &[&str])] = &[(
    "0001_control_plane",
    &[
        "CREATE TABLE IF NOT EXISTS control_tenant (
            id BIGINT PRIMARY KEY,
            name TEXT NOT NULL,
            kind TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'active',
            created_at BIGINT NOT NULL,
            updated_at BIGINT NOT NULL
        )",
        "INSERT INTO control_tenant (id, name, kind, status, created_at, updated_at)
         VALUES (1, 'platform', 'platform', 'active', 0, 0)
         ON CONFLICT (id) DO NOTHING",
        "CREATE TABLE IF NOT EXISTS control_api_token (
            id TEXT PRIMARY KEY,
            tenant_id BIGINT NOT NULL,
            name TEXT NOT NULL,
            token_hash TEXT NOT NULL UNIQUE,
            token_prefix TEXT NOT NULL,
            token_last4 TEXT NOT NULL,
            scopes TEXT NOT NULL,
            expires_at BIGINT,
            revoked_at BIGINT,
            last_used_at BIGINT,
            created_at BIGINT NOT NULL
        )",
        "CREATE INDEX IF NOT EXISTS idx_control_api_token_tenant
         ON control_api_token (tenant_id, created_at)",
        "CREATE TABLE IF NOT EXISTS control_audit_log (
            id BIGINT PRIMARY KEY,
            tenant_id BIGINT NOT NULL,
            actor TEXT NOT NULL,
            action TEXT NOT NULL,
            resource TEXT NOT NULL,
            detail TEXT NOT NULL,
            created_at BIGINT NOT NULL
        )",
        "CREATE INDEX IF NOT EXISTS idx_control_audit_tenant_created
         ON control_audit_log (tenant_id, created_at)",
        "CREATE TABLE IF NOT EXISTS control_id_seq (
            name TEXT PRIMARY KEY,
            value BIGINT NOT NULL
        )",
        "INSERT INTO control_id_seq (name, value) VALUES ('audit_log', 0)
         ON CONFLICT (name) DO NOTHING",
        "INSERT INTO control_id_seq (name, value) VALUES ('tenant', 1)
         ON CONFLICT (name) DO NOTHING",
    ],
)];

#[derive(Clone)]
pub struct TenantStore {
    pool: AnyPool,
}

impl TenantStore {
    pub fn new(pool: AnyPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &AnyPool {
        &self.pool
    }

    pub async fn ensure_schema(&self) -> TenantResult<()> {
        any_sql::query(
            &self.pool,
            "CREATE TABLE IF NOT EXISTS control_schema_migrations (
                version TEXT PRIMARY KEY,
                applied_at BIGINT NOT NULL
            )",
        )
        .execute(&self.pool)
        .await?;

        for (version, statements) in SCHEMA_MIGRATIONS {
            let applied: Option<(String,)> = any_sql::query_as(
                &self.pool,
                "SELECT version FROM control_schema_migrations WHERE version = ?",
            )
            .bind(*version)
            .fetch_optional(&self.pool)
            .await?;
            if applied.is_some() {
                continue;
            }
            let mut tx = self.pool.begin().await?;
            for statement in *statements {
                sqlx::query(*statement).execute(&mut *tx).await?;
            }
            any_sql::query(
                &self.pool,
                "INSERT INTO control_schema_migrations (version, applied_at) VALUES (?, ?)
                 ON CONFLICT (version) DO NOTHING",
            )
            .bind(*version)
            .bind(now_ms())
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
        }
        Ok(())
    }

    pub async fn list_tenants(&self) -> TenantResult<Vec<Tenant>> {
        let rows = any_sql::query_as::<Tenant>(
            &self.pool,
            "SELECT id, name, kind, status, created_at, updated_at
             FROM control_tenant ORDER BY id ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn get_tenant(&self, tenant_id: i64) -> TenantResult<Option<Tenant>> {
        let row = any_sql::query_as::<Tenant>(
            &self.pool,
            "SELECT id, name, kind, status, created_at, updated_at
             FROM control_tenant WHERE id = ?",
        )
        .bind(tenant_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn create_tenant(&self, name: &str, kind: TenantKind) -> TenantResult<Tenant> {
        let mut tx = self.pool.begin().await?;
        let tenant = self.create_tenant_in_tx(&mut tx, name, kind).await?;
        tx.commit().await?;
        Ok(tenant)
    }

    /// Create a tenant and insert its audit record atomically. If either write
    /// fails, neither change is committed.
    pub async fn create_tenant_with_audit(
        &self,
        name: &str,
        kind: TenantKind,
        audit: &AuditEntry,
    ) -> TenantResult<(Tenant, AuditRecord)> {
        let mut tx = self.pool.begin().await?;
        let tenant = self.create_tenant_in_tx(&mut tx, name, kind).await?;
        let record = self.insert_audit_in_tx(&mut tx, audit).await?;
        tx.commit().await?;
        Ok((tenant, record))
    }

    async fn create_tenant_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Any>,
        name: &str,
        kind: TenantKind,
    ) -> TenantResult<Tenant> {
        validate_name("name", name)?;
        if kind == TenantKind::Platform {
            return Err(TenantError::Validation(
                "platform tenant is created by the schema migration".to_string(),
            ));
        }
        let now = now_ms();
        #[derive(sqlx::FromRow)]
        struct IdRow {
            value: i64,
        }
        let id = any_sql::query_as::<IdRow>(
            &self.pool,
            "UPDATE control_id_seq SET value = value + 1 WHERE name = 'tenant' RETURNING value",
        )
        .fetch_one(&mut **tx)
        .await?
        .value;
        let row = any_sql::query_as::<Tenant>(
            &self.pool,
            "INSERT INTO control_tenant (id, name, kind, status, created_at, updated_at)
             VALUES (?, ?, ?, 'active', ?, ?)
             RETURNING id, name, kind, status, created_at, updated_at",
        )
        .bind(id)
        .bind(name.trim())
        .bind(kind.as_str())
        .bind(now)
        .bind(now)
        .fetch_one(&mut **tx)
        .await?;
        Ok(row)
    }

    /// Ensure a tenant row exists for bootstrap configuration. Existing rows
    /// are never overwritten.
    pub async fn ensure_bootstrap_tenant(&self, tenant_id: i64, name: &str) -> TenantResult<()> {
        if tenant_id <= 0 {
            return Err(TenantError::Validation(
                "tenant_id must be positive".to_string(),
            ));
        }
        let kind = if tenant_id == PLATFORM_TENANT_ID {
            TenantKind::Platform
        } else {
            TenantKind::Organisation
        };
        let now = now_ms();
        any_sql::query(
            &self.pool,
            "INSERT INTO control_tenant (id, name, kind, status, created_at, updated_at)
             VALUES (?, ?, ?, 'active', ?, ?)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(tenant_id)
        .bind(name)
        .bind(kind.as_str())
        .bind(now)
        .bind(now)
        .execute(&self.pool)
        .await?;
        // Keep the tenant id sequence ahead of bootstrap-created org tenants.
        any_sql::query(
            &self.pool,
            "UPDATE control_id_seq
             SET value = CASE WHEN value < ? THEN ? ELSE value END
             WHERE name = 'tenant'",
        )
        .bind(tenant_id)
        .bind(tenant_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn update_tenant(
        &self,
        tenant_id: i64,
        name: Option<&str>,
        status: Option<TenantStatus>,
    ) -> TenantResult<Tenant> {
        let mut tx = self.pool.begin().await?;
        let tenant = self
            .update_tenant_in_tx(&mut tx, tenant_id, name, status)
            .await?;
        tx.commit().await?;
        Ok(tenant)
    }

    /// Update a tenant and insert its audit record atomically.
    pub async fn update_tenant_with_audit(
        &self,
        tenant_id: i64,
        name: Option<&str>,
        status: Option<TenantStatus>,
        audit: &AuditEntry,
    ) -> TenantResult<(Tenant, AuditRecord)> {
        let mut tx = self.pool.begin().await?;
        let tenant = self
            .update_tenant_in_tx(&mut tx, tenant_id, name, status)
            .await?;
        let record = self.insert_audit_in_tx(&mut tx, audit).await?;
        tx.commit().await?;
        Ok((tenant, record))
    }

    async fn update_tenant_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Any>,
        tenant_id: i64,
        name: Option<&str>,
        status: Option<TenantStatus>,
    ) -> TenantResult<Tenant> {
        if tenant_id == PLATFORM_TENANT_ID && status == Some(TenantStatus::Disabled) {
            return Err(TenantError::PlatformTenantProtected);
        }
        if let Some(name) = name {
            validate_name("name", name)?;
        }
        let existing = any_sql::query_as::<Tenant>(
            &self.pool,
            "SELECT id, name, kind, status, created_at, updated_at
             FROM control_tenant WHERE id = ?",
        )
        .bind(tenant_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(TenantError::TenantNotFound)?;
        let next_name = name.map(str::trim).unwrap_or(&existing.name);
        let next_status = status
            .map(|s| s.as_str().to_string())
            .unwrap_or(existing.status);
        any_sql::query(
            &self.pool,
            "UPDATE control_tenant SET name = ?, status = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(next_name)
        .bind(&next_status)
        .bind(now_ms())
        .bind(tenant_id)
        .execute(&mut **tx)
        .await?;
        let tenant = any_sql::query_as::<Tenant>(
            &self.pool,
            "SELECT id, name, kind, status, created_at, updated_at
             FROM control_tenant WHERE id = ?",
        )
        .bind(tenant_id)
        .fetch_one(&mut **tx)
        .await?;
        Ok(tenant)
    }

    pub async fn issue_token(
        &self,
        tenant_id: i64,
        name: &str,
        scopes: &[String],
        expires_at: Option<i64>,
    ) -> TenantResult<IssuedToken> {
        let mut tx = self.pool.begin().await?;
        let issued = self
            .issue_token_in_tx(&mut tx, tenant_id, name, scopes, expires_at)
            .await?;
        tx.commit().await?;
        Ok(issued)
    }

    /// Issue a token and insert its audit record atomically.
    pub async fn issue_token_with_audit(
        &self,
        tenant_id: i64,
        name: &str,
        scopes: &[String],
        expires_at: Option<i64>,
        audit: &AuditEntry,
    ) -> TenantResult<(IssuedToken, AuditRecord)> {
        let mut tx = self.pool.begin().await?;
        let issued = self
            .issue_token_in_tx(&mut tx, tenant_id, name, scopes, expires_at)
            .await?;
        let record = self.insert_audit_in_tx(&mut tx, audit).await?;
        tx.commit().await?;
        Ok((issued, record))
    }

    async fn issue_token_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Any>,
        tenant_id: i64,
        name: &str,
        scopes: &[String],
        expires_at: Option<i64>,
    ) -> TenantResult<IssuedToken> {
        validate_name("name", name)?;
        validate_scopes(scopes)?;
        let tenant = any_sql::query_as::<Tenant>(
            &self.pool,
            "SELECT id, name, kind, status, created_at, updated_at
             FROM control_tenant WHERE id = ?",
        )
        .bind(tenant_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(TenantError::TenantNotFound)?;
        if tenant.tenant_status() != TenantStatus::Active {
            return Err(TenantError::Validation(
                "cannot issue a token for a disabled tenant".to_string(),
            ));
        }
        let now = now_ms();
        if let Some(expires_at) = expires_at
            && expires_at <= now
        {
            return Err(TenantError::Validation(
                "expires_at must be in the future".to_string(),
            ));
        }

        let token = format!(
            "pbx_{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let hash = sha256_hex(&token);
        let prefix: String = token.chars().take(12).collect();
        let last4: String = token
            .chars()
            .rev()
            .take(4)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let id = uuid::Uuid::new_v4().to_string();
        let scopes_json = serde_json::to_string(scopes)
            .map_err(|e| TenantError::Validation(format!("scopes json: {e}")))?;

        any_sql::query(
            &self.pool,
            "INSERT INTO control_api_token
             (id, tenant_id, name, token_hash, token_prefix, token_last4, scopes,
              expires_at, revoked_at, last_used_at, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?)",
        )
        .bind(&id)
        .bind(tenant_id)
        .bind(name.trim())
        .bind(&hash)
        .bind(&prefix)
        .bind(&last4)
        .bind(&scopes_json)
        .bind(expires_at)
        .bind(now)
        .execute(&mut **tx)
        .await?;

        Ok(IssuedToken {
            token,
            record: ApiTokenRecord {
                id,
                tenant_id,
                name: name.trim().to_string(),
                token_prefix: prefix,
                token_last4: last4,
                scopes: scopes_json,
                expires_at,
                revoked_at: None,
                last_used_at: None,
                created_at: now,
            },
        })
    }

    /// Seed a bootstrap token from configuration. The token is hashed before
    /// storage; if its hash already exists nothing is overwritten, so a
    /// revocation never gets undone by restarting with the old config.
    pub async fn seed_token(
        &self,
        tenant_id: i64,
        name: &str,
        token: &str,
        scopes: &[String],
        expires_at: Option<i64>,
    ) -> TenantResult<()> {
        if token.trim().is_empty() {
            return Err(TenantError::Validation(
                "bootstrap token must not be empty".to_string(),
            ));
        }
        validate_name("name", name)?;
        validate_scopes(scopes)?;
        self.ensure_bootstrap_tenant(tenant_id, &format!("tenant-{tenant_id}"))
            .await?;
        let now = now_ms();
        let hash = sha256_hex(token);
        let prefix: String = token.chars().take(12).collect();
        let last4: String = token
            .chars()
            .rev()
            .take(4)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let scopes_json = serde_json::to_string(scopes)
            .map_err(|e| TenantError::Validation(format!("scopes json: {e}")))?;
        any_sql::query(
            &self.pool,
            "INSERT INTO control_api_token
             (id, tenant_id, name, token_hash, token_prefix, token_last4, scopes,
              expires_at, revoked_at, last_used_at, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?)
             ON CONFLICT (token_hash) DO NOTHING",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(tenant_id)
        .bind(name.trim())
        .bind(&hash)
        .bind(&prefix)
        .bind(&last4)
        .bind(&scopes_json)
        .bind(expires_at)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Resolve a bearer token to its principal. Returns `Ok(None)` for any
    /// unknown, revoked, expired token or disabled tenant.
    pub async fn authenticate(&self, token: &str) -> TenantResult<Option<TokenPrincipal>> {
        if token.trim().is_empty() {
            return Ok(None);
        }
        let hash = sha256_hex(token);
        #[derive(sqlx::FromRow)]
        struct AuthRow {
            token_id: String,
            token_name: String,
            tenant_id: i64,
            scopes: String,
            expires_at: Option<i64>,
            revoked_at: Option<i64>,
            tenant_status: String,
        }
        let row = any_sql::query_as::<AuthRow>(
            &self.pool,
            "SELECT t.id AS token_id, t.name AS token_name, t.tenant_id AS tenant_id,
                    t.scopes AS scopes, t.expires_at AS expires_at, t.revoked_at AS revoked_at,
                    n.status AS tenant_status
             FROM control_api_token t
             JOIN control_tenant n ON n.id = t.tenant_id
             WHERE t.token_hash = ?",
        )
        .bind(&hash)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let now = now_ms();
        if row.revoked_at.is_some()
            || row.expires_at.is_some_and(|exp| exp <= now)
            || TenantStatus::parse(&row.tenant_status) != TenantStatus::Active
        {
            return Ok(None);
        }
        let token_id = row.token_id;
        let token_name = row.token_name;
        let tenant_id = row.tenant_id;
        let scopes: Vec<String> = serde_json::from_str(&row.scopes).unwrap_or_default();

        // Throttle last_used_at writes to at most once per minute per token.
        let _ = any_sql::query(
            &self.pool,
            "UPDATE control_api_token SET last_used_at = ?
             WHERE id = ? AND (last_used_at IS NULL OR last_used_at <= ?)",
        )
        .bind(now)
        .bind(&token_id)
        .bind(now - 60_000)
        .execute(&self.pool)
        .await;

        Ok(Some(TokenPrincipal {
            token_id,
            token_name,
            tenant_id,
            scopes,
        }))
    }

    pub async fn list_tokens(&self, tenant_id: i64) -> TenantResult<Vec<ApiTokenRecord>> {
        let rows = any_sql::query_as::<ApiTokenRecord>(
            &self.pool,
            "SELECT id, tenant_id, name, token_prefix, token_last4, scopes,
                    expires_at, revoked_at, last_used_at, created_at
             FROM control_api_token
             WHERE tenant_id = ?
             ORDER BY created_at DESC, id DESC",
        )
        .bind(tenant_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn revoke_token(&self, tenant_id: i64, token_id: &str) -> TenantResult<bool> {
        let mut tx = self.pool.begin().await?;
        let revoked = self.revoke_token_in_tx(&mut tx, tenant_id, token_id).await?;
        tx.commit().await?;
        Ok(revoked)
    }

    /// Revoke a token and insert its audit record atomically.
    pub async fn revoke_token_with_audit(
        &self,
        tenant_id: i64,
        token_id: &str,
        audit: &AuditEntry,
    ) -> TenantResult<(bool, AuditRecord)> {
        let mut tx = self.pool.begin().await?;
        let revoked = self.revoke_token_in_tx(&mut tx, tenant_id, token_id).await?;
        let record = self.insert_audit_in_tx(&mut tx, audit).await?;
        tx.commit().await?;
        Ok((revoked, record))
    }

    async fn revoke_token_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Any>,
        tenant_id: i64,
        token_id: &str,
    ) -> TenantResult<bool> {
        let result = any_sql::query(
            &self.pool,
            "UPDATE control_api_token SET revoked_at = ?
             WHERE id = ? AND tenant_id = ? AND revoked_at IS NULL",
        )
        .bind(now_ms())
        .bind(token_id)
        .bind(tenant_id)
        .execute(&mut **tx)
        .await?;
        if result.rows_affected() == 0 {
            // Distinguish not-found vs already-revoked: both are idempotent
            // from the caller's point of view, but a nonexistent token in a
            // tenant must surface as NotFound.
            let exists: Option<(String,)> = any_sql::query_as(
                &self.pool,
                "SELECT id FROM control_api_token WHERE id = ? AND tenant_id = ?",
            )
            .bind(token_id)
            .bind(tenant_id)
            .fetch_optional(&mut **tx)
            .await?;
            if exists.is_none() {
                return Err(TenantError::TokenNotFound);
            }
            return Ok(false);
        }
        Ok(true)
    }

    pub async fn insert_audit(
        &self,
        tenant_id: i64,
        actor: &str,
        action: &str,
        resource: &str,
        detail: &serde_json::Value,
    ) -> TenantResult<AuditRecord> {
        let entry = AuditEntry {
            tenant_id,
            actor: actor.to_string(),
            action: action.to_string(),
            resource: resource.to_string(),
            detail: detail.clone(),
        };
        let mut tx = self.pool.begin().await?;
        let record = self.insert_audit_in_tx(&mut tx, &entry).await?;
        tx.commit().await?;
        Ok(record)
    }

    /// Insert an audit row as part of a caller-owned mutation transaction.
    pub async fn insert_audit_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Any>,
        entry: &AuditEntry,
    ) -> TenantResult<AuditRecord> {
        let detail_json = serde_json::to_string(&entry.detail)
            .map_err(|e| TenantError::Validation(format!("audit detail: {e}")))?;
        let now = now_ms();
        // Allocate a monotonically increasing id inside the transaction. The
        // UPSERT + RETURNING pattern works on SQLite (3.35+) and PostgreSQL.
        #[derive(sqlx::FromRow)]
        struct IdRow {
            value: i64,
        }
        let row = any_sql::query_as::<IdRow>(
            &self.pool,
            "UPDATE control_id_seq SET value = value + 1 WHERE name = 'audit_log'
             RETURNING value",
        )
        .fetch_one(&mut **tx)
        .await?;
        let id = row.value;
        any_sql::query(
            &self.pool,
            "INSERT INTO control_audit_log (id, tenant_id, actor, action, resource, detail, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(entry.tenant_id)
        .bind(&entry.actor)
        .bind(&entry.action)
        .bind(&entry.resource)
        .bind(&detail_json)
        .bind(now)
        .execute(&mut **tx)
        .await?;
        Ok(AuditRecord {
            id,
            tenant_id: entry.tenant_id,
            actor: entry.actor.clone(),
            action: entry.action.clone(),
            resource: entry.resource.clone(),
            detail: detail_json,
            created_at: now,
        })
    }

    pub async fn list_audit(
        &self,
        tenant_id: i64,
        limit: i64,
        before_id: Option<i64>,
    ) -> TenantResult<Vec<AuditRecord>> {
        let limit = limit.clamp(1, 500);
        let rows = if let Some(before_id) = before_id {
            any_sql::query_as::<AuditRecord>(
                &self.pool,
                "SELECT id, tenant_id, actor, action, resource, detail, created_at
                 FROM control_audit_log
                 WHERE tenant_id = ? AND id < ?
                 ORDER BY id DESC LIMIT ?",
            )
            .bind(tenant_id)
            .bind(before_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        } else {
            any_sql::query_as::<AuditRecord>(
                &self.pool,
                "SELECT id, tenant_id, actor, action, resource, detail, created_at
                 FROM control_audit_log
                 WHERE tenant_id = ?
                 ORDER BY id DESC LIMIT ?",
            )
            .bind(tenant_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?
        };
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

trait Must<T> {
    fn must(self) -> T;
}

impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
    fn must(self) -> T {
        match self {
            Ok(value) => value,
            Err(error) => panic!("unexpected error: {error:?}"),
        }
    }
}

impl<T> Must<T> for Option<T> {
    fn must(self) -> T {
        match self {
            Some(value) => value,
            None => panic!("unexpected None"),
        }
    }
}

    async fn store() -> TenantStore {
        sqlx::any::install_default_drivers();
        let pool = sqlx::any::AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .must();
        let store = TenantStore::new(pool);
        store.ensure_schema().await.must();
        store
    }

    #[tokio::test]
    async fn schema_is_idempotent_and_platform_tenant_exists() {
        let store = store().await;
        store.ensure_schema().await.must();
        let tenants = store.list_tenants().await.must();
        assert_eq!(tenants.len(), 1);
        assert_eq!(tenants[0].id, PLATFORM_TENANT_ID);
        assert_eq!(tenants[0].tenant_kind(), TenantKind::Platform);
        assert_eq!(tenants[0].tenant_status(), TenantStatus::Active);
    }

    #[tokio::test]
    async fn token_is_hashed_resolved_and_revocable() {
        let store = store().await;
        let tenant = store
            .create_tenant("acme", TenantKind::Organisation)
            .await
            .must();
        let issued = store
            .issue_token(
                tenant.id,
                "ci",
                &["campaign:read".to_string(), "campaign:write".to_string()],
                None,
            )
            .await
            .must();
        assert!(issued.token.starts_with("pbx_"));
        let stored: String = any_sql::query_scalar(
            &store.pool,
            "SELECT token_hash FROM control_api_token WHERE id = ?",
        )
        .bind(&issued.record.id)
        .fetch_one(&store.pool)
        .await
        .must();
        assert_ne!(stored, issued.token);
        assert_eq!(stored, sha256_hex(&issued.token));

        let principal = store.authenticate(&issued.token).await.must().must();
        assert_eq!(principal.tenant_id, tenant.id);
        assert_eq!(principal.scopes.len(), 2);
        assert!(store.authenticate("wrong").await.must().is_none());

        let listed = store.list_tokens(tenant.id).await.must();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].scope_list().contains(&"campaign:read".to_string()));

        assert!(store.revoke_token(tenant.id, &issued.record.id).await.must());
        assert!(store.authenticate(&issued.token).await.must().is_none());
        assert!(!store.revoke_token(tenant.id, &issued.record.id).await.must());
    }

    #[tokio::test]
    async fn expired_tokens_and_disabled_tenants_are_rejected() {
        let store = store().await;
        let tenant = store
            .create_tenant("org", TenantKind::Organisation)
            .await
            .must();
        let issued = store
            .issue_token(tenant.id, "short", &["campaign:read".to_string()], None)
            .await
            .must();
        any_sql::query(
            &store.pool,
            "UPDATE control_api_token SET expires_at = ? WHERE id = ?",
        )
        .bind(now_ms() - 1)
        .bind(&issued.record.id)
        .execute(&store.pool)
        .await
        .must();
        assert!(store.authenticate(&issued.token).await.must().is_none());

        let second = store
            .issue_token(tenant.id, "long", &["campaign:read".to_string()], None)
            .await
            .must();
        store
            .update_tenant(tenant.id, None, Some(TenantStatus::Disabled))
            .await
            .must();
        assert!(store.authenticate(&second.token).await.must().is_none());
        assert!(matches!(
            store
                .update_tenant(PLATFORM_TENANT_ID, None, Some(TenantStatus::Disabled))
                .await,
            Err(TenantError::PlatformTenantProtected)
        ));
    }

    #[tokio::test]
    async fn bootstrap_seed_does_not_undo_revocation() {
        let store = store().await;
        let scopes = vec!["campaign:read".to_string()];
        store
            .seed_token(2, "boot", "boot-secret", &scopes, None)
            .await
            .must();
        let principal = store.authenticate("boot-secret").await.must().must();
        assert_eq!(principal.tenant_id, 2);
        store
            .revoke_token(2, &principal.token_id)
            .await
            .must();
        store
            .seed_token(2, "boot", "boot-secret", &scopes, None)
            .await
            .must();
        assert!(store.authenticate("boot-secret").await.must().is_none());
    }


    #[tokio::test]
    #[ignore = "requires RUSTPBX_TEST_POSTGRES_URL pointing at a disposable database"]
    async fn postgres_schema_and_token_roundtrip() {
        sqlx::any::install_default_drivers();
        let url = std::env::var("RUSTPBX_TEST_POSTGRES_URL").must();
        let pool = sqlx::any::AnyPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .must();
        let store = TenantStore::new(pool);
        store.ensure_schema().await.must();
        store.ensure_schema().await.must();
        let name = format!("pg-test-{}", uuid::Uuid::new_v4().simple());
        let tenant = store
            .create_tenant(&name, TenantKind::Organisation)
            .await
            .must();
        let issued = store
            .issue_token(tenant.id, "ci", &["campaign:read".to_string()], None)
            .await
            .must();
        let principal = store.authenticate(&issued.token).await.must().must();
        assert_eq!(principal.tenant_id, tenant.id);
        let audit = store
            .insert_audit(tenant.id, "admin", "POST /x", "/x", &serde_json::json!({"ok": true}))
            .await
            .must();
        assert!(audit.id > 0);
        let entry = AuditEntry {
            tenant_id: tenant.id,
            actor: "token:test".to_string(),
            action: format!("PATCH /admin/tenants/{}", tenant.id),
            resource: format!("/admin/tenants/{}", tenant.id),
            detail: serde_json::json!({"status": 200}),
        };
        let (updated, audit) = store
            .update_tenant_with_audit(tenant.id, Some("pg-audited"), None, &entry)
            .await
            .must();
        assert_eq!(updated.name, "pg-audited");
        assert!(audit.id > 0);
        let rows = store.list_audit(tenant.id, 10, None).await.must();
        assert!(rows.iter().any(|row| row.action == entry.action));
        assert!(store.revoke_token(tenant.id, &issued.record.id).await.must());
        assert!(store.authenticate(&issued.token).await.must().is_none());
    }

    #[test]
    fn placeholder_rewrite_is_dialect_aware_and_quote_safe() {
        use super::any_sql::{SqlDialect, rewrite};
        assert_eq!(
            rewrite("SELECT ? + ? FROM t WHERE s = '?''?'", SqlDialect::Postgres),
            "SELECT $1 + $2 FROM t WHERE s = '?''?'"
        );
        assert_eq!(
            rewrite("SELECT ? FROM t", SqlDialect::Sqlite),
            "SELECT ? FROM t"
        );
        assert_eq!(
            any_sql::dialect_for_url("postgres://u:p@h/db"),
            SqlDialect::Postgres
        );
        assert_eq!(
            any_sql::dialect_for_url("sqlite://data/x.sqlite3"),
            SqlDialect::Sqlite
        );
    }

    #[tokio::test]
    async fn mutation_and_audit_commit_atomically() {
        let store = store().await;
        let entry = |action: &str| AuditEntry {
            tenant_id: PLATFORM_TENANT_ID,
            actor: "token:admin".to_string(),
            action: action.to_string(),
            resource: "/admin/tenants".to_string(),
            detail: serde_json::json!({ "status": 201 }),
        };
        let (tenant, audit) = store
            .create_tenant_with_audit("atomic", TenantKind::Organisation, &entry("POST /admin/tenants"))
            .await
            .must();
        assert!(tenant.id > 1);
        assert!(audit.id > 0);
        let rows = store.list_audit(PLATFORM_TENANT_ID, 10, None).await.must();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].action, "POST /admin/tenants");

        let issued_entry = AuditEntry {
            tenant_id: PLATFORM_TENANT_ID,
            actor: "token:admin".to_string(),
            action: "POST /admin/tenants/2/tokens".to_string(),
            resource: "/admin/tenants/2/tokens".to_string(),
            detail: serde_json::json!({ "status": 201 }),
        };
        let (issued, issued_audit) = store
            .issue_token_with_audit(
                tenant.id,
                "ci",
                &["campaign:read".to_string()],
                None,
                &issued_entry,
            )
            .await
            .must();
        assert!(issued.token.starts_with("pbx_"));
        assert!(issued_audit.id > audit.id);

        let revoked_entry = AuditEntry {
            tenant_id: PLATFORM_TENANT_ID,
            actor: "token:admin".to_string(),
            action: "DELETE /admin/tenants/2/tokens/x".to_string(),
            resource: "/admin/tenants/2/tokens/x".to_string(),
            detail: serde_json::json!({ "status": 200 }),
        };
        let (revoked, _) = store
            .revoke_token_with_audit(tenant.id, &issued.record.id, &revoked_entry)
            .await
            .must();
        assert!(revoked);

        // If the audit insert fails, the business mutation must roll back.
        sqlx::query("DROP TABLE control_audit_log")
            .execute(&store.pool)
            .await
            .must();
        let failed = store
            .create_tenant_with_audit(
                "rolled-back",
                TenantKind::Organisation,
                &entry("POST /admin/tenants"),
            )
            .await;
        assert!(failed.is_err());
        let tenants = store.list_tenants().await.must();
        assert!(tenants.iter().all(|row| row.name != "rolled-back"));
        assert!(tenants.iter().any(|row| row.id == tenant.id));
    }

    #[tokio::test]
    async fn audit_ids_increase_and_are_tenant_scoped() {
        let store = store().await;
        let first = store
            .insert_audit(1, "admin", "POST /x", "/x", &serde_json::json!({"ok": true}))
            .await
            .must();
        let second = store
            .insert_audit(1, "admin", "POST /y", "/y", &serde_json::json!({"ok": true}))
            .await
            .must();
        store
            .insert_audit(2, "other", "POST /z", "/z", &serde_json::json!({}))
            .await
            .must();
        assert!(second.id > first.id);
        let rows = store.list_audit(1, 10, None).await.must();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].action, "POST /y");
        let page = store.list_audit(1, 10, Some(rows[0].id)).await.must();
        assert_eq!(page.len(), 1);
    }
}
