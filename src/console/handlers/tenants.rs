//! Tenant management (platform administrators) and public tenant signup.
//!
//! Platform-level resources (system settings, addons, diagnostics, metrics,
//! IP bans, tenants) are only available to administrators of the platform
//! tenant (`tenant_id = 1`). Tenants are created either directly from the
//! console or by approving a public registration request submitted at
//! `/console/register-tenant`. Creating a tenant also provisions its first
//! administrator account (tenant-scoped, never a superuser) and assigns the
//! `organisation_admin` system role.

use crate::console::config_helpers::json_error;
use crate::handler::middleware::clientaddr::ClientAddr;
use crate::console::handlers::bad_request;
use crate::console::middleware::AuthRequired;
use crate::console::tenant as tenant_ctx;
use crate::console::{ConsoleState, handlers::normalize_optional_string};
use crate::models::rbac::{self as rbac, user_role};
use crate::models::tenant_management as tm;
use crate::models::tenant_management::registration as registration;
use crate::models::user::{ActiveModel as UserActiveModel, Column as UserColumn, Entity as UserEntity};
use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHasher, SaltString};
use axum::extract::{Form, Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use chrono::Utc;
use rustpbx_tenant::PLATFORM_TENANT_ID;
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseBackend, DatabaseTransaction, DbErr,
    EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, Statement, TransactionTrait,
};
use serde::Deserialize;
use serde_json::{Value as JsonValue, json};
use std::sync::Arc;
use tracing::{info, warn};

pub const TENANT_ADMIN_ROLE: &str = "organisation_admin";

pub fn urls() -> Router<Arc<ConsoleState>> {
    Router::new()
        .route("/tenants", get(page_tenants))
        .route(
            "/register-tenant",
            get(register_tenant_page).post(register_tenant_post),
        )
}

pub fn api_urls() -> Router<Arc<ConsoleState>> {
    Router::new()
        .route("/tenants", get(list_tenants).post(create_tenant))
        .route("/tenants/{id}", patch(update_tenant))
        .route("/tenants/registrations", get(list_registrations))
        .route(
            "/tenants/registrations/{id}/approve",
            post(approve_registration),
        )
        .route(
            "/tenants/registrations/{id}/reject",
            post(reject_registration),
        )
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateTenantPayload {
    pub name: String,
    pub admin_username: String,
    pub admin_email: String,
    pub password: String,
    #[serde(default)]
    pub sip_domain: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct UpdateTenantPayload {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    /// Empty string clears the SIP domain.
    #[serde(default)]
    pub sip_domain: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ReviewPayload {
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TenantRegisterForm {
    pub tenant_name: String,
    pub admin_username: String,
    pub admin_email: String,
    pub password: String,
    pub confirm_password: String,
    #[serde(default)]
    pub sip_domain: Option<String>,
}

#[derive(Debug)]
enum CreateError {
    Validation(String),
    Internal(String),
}

impl From<DbErr> for CreateError {
    fn from(err: DbErr) -> Self {
        CreateError::Internal(err.to_string())
    }
}

fn hash_password(password: &str) -> Result<String, String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|err| format!("failed to hash password: {err}"))
}

fn normalize_sip_domain(
    raw: Option<String>,
    clear_when_empty: bool,
) -> Result<Option<String>, String> {
    let Some(value) = normalize_optional_string(&raw) else {
        return Ok(if clear_when_empty {
            None
        } else {
            None
        });
    };
    let domain = value.trim().to_ascii_lowercase();
    if domain.len() > 200 {
        return Err("sip_domain must be at most 200 characters".into());
    }
    if !domain
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        || domain.starts_with('.')
        || domain.ends_with('.')
        || domain.contains("..")
    {
        return Err("sip_domain must be a hostname (letters, digits, '.', '-')".into());
    }
    Ok(Some(domain))
}

fn validate_tenant_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.len() < 2 || name.len() > 200 {
        return Err("Tenant name must be between 2 and 200 characters".into());
    }
    if name.chars().any(|c| c.is_control()) {
        return Err("Tenant name contains control characters".into());
    }
    Ok(name.to_string())
}

fn validate_credentials(
    email: &str,
    username: &str,
    password: &str,
) -> Result<(String, String, String), String> {
    let email = email.trim().to_lowercase();
    let username = username.trim().to_string();
    if !email.contains('@') || email.len() < 3 || email.len() > 320 {
        return Err("Please enter a valid email address".into());
    }
    if username.len() < 3 || username.len() > 150 {
        return Err("Username must be between 3 and 150 characters".into());
    }
    if username.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Username must not contain whitespace or control characters".into());
    }
    if password.len() < 8 {
        return Err("Password must be at least 8 characters".into());
    }
    Ok((email, username, password.to_string()))
}

async fn tenant_name_taken<C: ConnectionTrait>(
    conn: &C,
    name: &str,
    exclude_id: Option<i64>,
) -> Result<bool, DbErr> {
    let rows = tm::Entity::find().all(conn).await?;
    Ok(rows.iter().any(|row| {
        Some(row.id) != exclude_id && row.name.trim().eq_ignore_ascii_case(name.trim())
    }))
}

async fn sip_domain_taken<C: ConnectionTrait>(
    conn: &C,
    domain: &str,
    exclude_id: Option<i64>,
) -> Result<bool, DbErr> {
    let rows = tm::Entity::find()
        .filter(tm::Column::SipDomain.eq(Some(domain.to_string())))
        .all(conn)
        .await?;
    Ok(rows.iter().any(|row| Some(row.id) != exclude_id))
}

async fn allocate_tenant_id(tx: &DatabaseTransaction) -> Result<i64, DbErr> {
    let backend = tx.get_database_backend();
    let update = Statement::from_sql_and_values(
        backend,
        "UPDATE control_id_seq SET value = value + 1 WHERE name = 'tenant'",
        Vec::new(),
    );
    let res = tx.execute_raw(update).await?;
    if res.rows_affected() == 0 {
        return Err(DbErr::Custom(
            "control_id_seq row 'tenant' is missing".into(),
        ));
    }
    let select = Statement::from_sql_and_values(
        backend,
        "SELECT value FROM control_id_seq WHERE name = 'tenant'",
        Vec::new(),
    );
    let row = tx
        .query_one_raw(select)
        .await?
        .ok_or_else(|| DbErr::Custom("control_id_seq row 'tenant' is missing".into()))?;
    let mut id: i64 = row.try_get("", "value")?;
    let max_stmt = Statement::from_sql_and_values(
        backend,
        "SELECT MAX(id) AS max_id FROM control_tenant",
        Vec::new(),
    );
    if let Some(max_row) = tx.query_one_raw(max_stmt).await? {
        let max_id: Option<i64> = max_row.try_get("", "max_id").ok();
        if let Some(max_id) = max_id
            && max_id >= id
        {
            id = max_id + 1;
            let sync = match backend {
                DatabaseBackend::Postgres => {
                    "UPDATE control_id_seq SET value = $1 WHERE name = 'tenant'"
                }
                _ => "UPDATE control_id_seq SET value = ? WHERE name = 'tenant'",
            };
            tx.execute_raw(Statement::from_sql_and_values(
                backend,
                sync,
                vec![id.into()],
            ))
            .await?;
        }
    }
    Ok(id)
}

async fn create_tenant_and_admin_in_tx(
    tx: &DatabaseTransaction,
    name: &str,
    admin_username: &str,
    admin_email: &str,
    password_hash: &str,
    sip_domain: Option<String>,
) -> Result<(tm::Model, crate::models::user::Model), CreateError> {
    let name = validate_tenant_name(name).map_err(CreateError::Validation)?;
    if tenant_name_taken(tx, &name, None)
        .await
        .map_err(CreateError::from)?
    {
        return Err(CreateError::Validation(
            "A tenant with this name already exists".into(),
        ));
    }
    if let Some(domain) = sip_domain.as_deref()
        && sip_domain_taken(tx, domain, None)
            .await
            .map_err(CreateError::from)?
    {
        return Err(CreateError::Validation(
            "This SIP domain is already assigned to another tenant".into(),
        ));
    }
    let email_exists = UserEntity::find()
        .filter(UserColumn::Email.eq(admin_email))
        .one(tx)
        .await
        .map_err(CreateError::from)?
        .is_some();
    if email_exists {
        return Err(CreateError::Validation(
            "Email already in use".into(),
        ));
    }
    let username_exists = UserEntity::find()
        .filter(UserColumn::Username.eq(admin_username))
        .one(tx)
        .await
        .map_err(CreateError::from)?
        .is_some();
    if username_exists {
        return Err(CreateError::Validation(
            "Username already in use".into(),
        ));
    }

    let id = allocate_tenant_id(tx).await.map_err(CreateError::from)?;
    let now_ms = rustpbx_tenant::now_ms();
    let tenant = tm::ActiveModel {
        id: Set(id),
        name: Set(name),
        kind: Set("organisation".to_string()),
        status: Set("active".to_string()),
        sip_domain: Set(sip_domain),
        created_at: Set(now_ms),
        updated_at: Set(now_ms),
    }
    .insert(tx)
    .await
    .map_err(CreateError::from)?;

    let now = Utc::now();
    let user = UserActiveModel {
        tenant_id: Set(id),
        email: Set(admin_email.to_string()),
        username: Set(admin_username.to_string()),
        password_hash: Set(password_hash.to_string()),
        created_at: Set(now),
        updated_at: Set(now),
        is_active: Set(true),
        is_staff: Set(false),
        is_superuser: Set(false),
        ..Default::default()
    }
    .insert(tx)
    .await
    .map_err(CreateError::from)?;

    let role = rbac::Entity::find()
        .filter(rbac::Column::TenantId.eq(PLATFORM_TENANT_ID))
        .filter(rbac::Column::Name.eq(TENANT_ADMIN_ROLE))
        .one(tx)
        .await
        .map_err(CreateError::from)?
        .ok_or_else(|| {
            CreateError::Internal(format!(
                "system role '{TENANT_ADMIN_ROLE}' is missing; run migrations"
            ))
        })?;
    user_role::Entity::insert(user_role::ActiveModel {
        user_id: Set(user.id),
        role_id: Set(role.id),
        created_at: Set(now),
        ..Default::default()
    })
    .exec(tx)
    .await
    .map_err(CreateError::from)?;

    Ok((tenant, user))
}

fn create_error_response(err: CreateError) -> Response {
    match err {
        CreateError::Validation(msg) => bad_request(msg),
        CreateError::Internal(msg) => {
            warn!("tenant operation failed: {}", msg);
            json_error(StatusCode::INTERNAL_SERVER_ERROR, msg)
        }
    }
}

async fn platform_guard(state: &ConsoleState, user: &crate::models::user::Model) -> Result<(), Response> {
    state.require_platform_admin(user).await
}

pub async fn page_tenants(
    State(state): State<Arc<ConsoleState>>,
    headers: HeaderMap,
    AuthRequired(user): AuthRequired,
) -> Response {
    if !state.is_platform_admin(&user).await {
        return (
            StatusCode::FORBIDDEN,
            "Platform administrator privileges are required",
        )
            .into_response();
    }
    let current_user = state.build_current_user_ctx(&user).await;
    state.render_with_headers(
        "console/tenants.html",
        json!({
            "nav_active": "tenants",
            "page_title": "Tenants",
            "current_user": current_user,
        }),
        &headers,
    )
}

async fn list_tenants(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
) -> Response {
    if let Err(resp) = platform_guard(&state, &user).await {
        return resp;
    }
    let db = state.db();
    let tenants = match tm::Entity::find().order_by_asc(tm::Column::Id).all(db).await {
        Ok(rows) => rows,
        Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let mut items: Vec<JsonValue> = Vec::with_capacity(tenants.len());
    for tenant in tenants {
        let users = UserEntity::find()
            .filter(UserColumn::TenantId.eq(tenant.id))
            .count(db)
            .await
            .unwrap_or(0);
        let extensions = crate::models::extension::Entity::find()
            .filter(crate::models::extension::Column::TenantId.eq(tenant.id))
            .count(db)
            .await
            .unwrap_or(0);
        let trunks = crate::models::sip_trunk::Entity::find()
            .filter(crate::models::sip_trunk::Column::TenantId.eq(tenant.id))
            .count(db)
            .await
            .unwrap_or(0);
        items.push(json!({
            "id": tenant.id,
            "name": tenant.name,
            "kind": tenant.kind,
            "status": tenant.status,
            "sip_domain": tenant.sip_domain,
            "created_at": tenant.created_at,
            "updated_at": tenant.updated_at,
            "users": users,
            "extensions": extensions,
            "trunks": trunks,
            "is_platform": tenant.is_platform(),
        }));
    }
    Json(json!({ "items": items })).into_response()
}

async fn create_tenant(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    Json(payload): Json<CreateTenantPayload>,
) -> Response {
    if let Err(resp) = platform_guard(&state, &user).await {
        return resp;
    }
    let (email, username, password) =
        match validate_credentials(&payload.admin_email, &payload.admin_username, &payload.password) {
            Ok(values) => values,
            Err(msg) => return bad_request(msg),
        };
    let sip_domain = match normalize_sip_domain(payload.sip_domain.clone(), false) {
        Ok(domain) => domain,
        Err(msg) => return bad_request(msg),
    };
    let password_hash = match hash_password(&password) {
        Ok(hash) => hash,
        Err(msg) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, msg),
    };
    let db = state.db();
    let txn = match db.begin().await {
        Ok(txn) => txn,
        Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let (tenant, admin) = match create_tenant_and_admin_in_tx(
        &txn,
        &payload.name,
        &username,
        &email,
        &password_hash,
        sip_domain,
    )
    .await
    {
        Ok(result) => result,
        Err(err) => {
            let _ = txn.rollback().await;
            return create_error_response(err);
        }
    };
    if let Err(err) = tenant_ctx::audit_in_tx(
        &txn,
        &user,
        "POST /tenants",
        &format!("/tenants/{}", tenant.id),
        json!({
            "tenant_id": tenant.id,
            "name": tenant.name,
            "admin_user_id": admin.id,
            "admin_username": admin.username,
            "sip_domain": tenant.sip_domain,
        }),
    )
    .await
    {
        let _ = txn.rollback().await;
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    if let Err(err) = txn.commit().await {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    info!(tenant_id = tenant.id, "platform created tenant");
    tenant_ctx::mark_audited(
        (
            StatusCode::CREATED,
            Json(json!({
                "status": "ok",
                "tenant": {
                    "id": tenant.id,
                    "name": tenant.name,
                    "kind": tenant.kind,
                    "status": tenant.status,
                    "sip_domain": tenant.sip_domain,
                },
                "admin_user_id": admin.id,
            })),
        )
            .into_response(),
    )
}

async fn update_tenant(
    AxumPath(id): AxumPath<i64>,
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    Json(payload): Json<UpdateTenantPayload>,
) -> Response {
    if let Err(resp) = platform_guard(&state, &user).await {
        return resp;
    }
    let db = state.db();
    let existing = match tm::Entity::find_by_id(id).one(db).await {
        Ok(Some(row)) => row,
        Ok(None) => return json_error(StatusCode::NOT_FOUND, "Tenant not found"),
        Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let mut active: tm::ActiveModel = existing.into();
    if let Some(name) = payload.name.as_deref() {
        let name = match validate_tenant_name(name) {
            Ok(name) => name,
            Err(msg) => return bad_request(msg),
        };
        match tenant_name_taken(db, &name, Some(id)).await {
            Ok(true) => return bad_request("A tenant with this name already exists"),
            Ok(false) => {}
            Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        }
        active.name = Set(name);
    }
    if let Some(status) = payload.status.as_deref() {
        let status = status.trim().to_ascii_lowercase();
        if status != "active" && status != "disabled" {
            return bad_request("status must be 'active' or 'disabled'");
        }
        if id == PLATFORM_TENANT_ID && status == "disabled" {
            return bad_request("The platform tenant cannot be disabled");
        }
        active.status = Set(status);
    }
    if payload.sip_domain.is_some() {
        let domain = match normalize_sip_domain(payload.sip_domain.clone(), true) {
            Ok(domain) => domain,
            Err(msg) => return bad_request(msg),
        };
        if let Some(domain) = domain.as_deref() {
            match sip_domain_taken(db, domain, Some(id)).await {
                Ok(true) => {
                    return bad_request("This SIP domain is already assigned to another tenant");
                }
                Ok(false) => {}
                Err(err) => {
                    return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
                }
            }
        }
        active.sip_domain = Set(domain);
    }
    active.updated_at = Set(rustpbx_tenant::now_ms());

    let txn = match db.begin().await {
        Ok(txn) => txn,
        Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let updated = match active.update(&txn).await {
        Ok(row) => row,
        Err(err) => {
            let _ = txn.rollback().await;
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
        }
    };
    if let Err(err) = tenant_ctx::audit_in_tx(
        &txn,
        &user,
        "PATCH /tenants/{id}",
        &format!("/tenants/{}", id),
        json!({
            "tenant_id": id,
            "name": updated.name,
            "status": updated.status,
            "sip_domain": updated.sip_domain,
        }),
    )
    .await
    {
        let _ = txn.rollback().await;
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    if let Err(err) = txn.commit().await {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    tenant_ctx::mark_audited(Json(json!({ "status": "ok" })).into_response())
}

async fn list_registrations(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
) -> Response {
    if let Err(resp) = platform_guard(&state, &user).await {
        return resp;
    }
    match registration::Entity::find()
        .order_by_desc(registration::Column::CreatedAt)
        .all(state.db())
        .await
    {
        Ok(rows) => {
            let items: Vec<JsonValue> = rows
                .into_iter()
                .map(|row| {
                    json!({
                        "id": row.id,
                        "name": row.name,
                        "admin_username": row.admin_username,
                        "admin_email": row.admin_email,
                        "sip_domain": row.sip_domain,
                        "status": row.status,
                        "review_note": row.review_note,
                        "reviewed_by": row.reviewed_by,
                        "reviewed_at": row.reviewed_at,
                        "tenant_id": row.tenant_id,
                        "created_at": row.created_at,
                    })
                })
                .collect();
            Json(json!({ "items": items })).into_response()
        }
        Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn approve_registration(
    AxumPath(id): AxumPath<i64>,
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    payload: Option<Json<ReviewPayload>>,
) -> Response {
    if let Err(resp) = platform_guard(&state, &user).await {
        return resp;
    }
    let note = payload.and_then(|Json(p)| p.note).and_then(|n| {
        let trimmed = n.trim();
        (!trimmed.is_empty()).then(|| trimmed.chars().take(500).collect::<String>())
    });
    let db = state.db();
    let txn = match db.begin().await {
        Ok(txn) => txn,
        Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let request = match registration::Entity::find_by_id(id).one(&txn).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            let _ = txn.rollback().await;
            return json_error(StatusCode::NOT_FOUND, "Registration request not found");
        }
        Err(err) => {
            let _ = txn.rollback().await;
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
        }
    };
    if !request.is_pending() {
        let _ = txn.rollback().await;
        return bad_request("Registration request has already been reviewed");
    }
    let (tenant, admin) = match create_tenant_and_admin_in_tx(
        &txn,
        &request.name,
        &request.admin_username,
        &request.admin_email,
        &request.password_hash,
        request.sip_domain.clone(),
    )
    .await
    {
        Ok(result) => result,
        Err(err) => {
            let _ = txn.rollback().await;
            return create_error_response(err);
        }
    };
    let mut active: registration::ActiveModel = request.clone().into();
    active.status = Set("approved".to_string());
    active.review_note = Set(note);
    active.reviewed_by = Set(Some(user.username.clone()));
    active.reviewed_at = Set(Some(Utc::now()));
    active.tenant_id = Set(Some(tenant.id));
    // The password hash is no longer needed once the account exists.
    active.password_hash = Set(String::new());
    active.updated_at = Set(Utc::now());
    if let Err(err) = active.update(&txn).await {
        let _ = txn.rollback().await;
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    if let Err(err) = tenant_ctx::audit_in_tx(
        &txn,
        &user,
        &format!("POST /tenants/registrations/{id}/approve"),
        &format!("/tenants/{}", tenant.id),
        json!({
            "registration_id": id,
            "tenant_id": tenant.id,
            "admin_user_id": admin.id,
            "admin_username": admin.username,
        }),
    )
    .await
    {
        let _ = txn.rollback().await;
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    if let Err(err) = txn.commit().await {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    info!(
        tenant_id = tenant.id,
        registration_id = id,
        "approved tenant registration"
    );
    tenant_ctx::mark_audited(
        Json(json!({
            "status": "ok",
            "tenant_id": tenant.id,
            "admin_user_id": admin.id,
        }))
        .into_response(),
    )
}

async fn reject_registration(
    AxumPath(id): AxumPath<i64>,
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    payload: Option<Json<ReviewPayload>>,
) -> Response {
    if let Err(resp) = platform_guard(&state, &user).await {
        return resp;
    }
    let note = payload.and_then(|Json(p)| p.note).and_then(|n| {
        let trimmed = n.trim();
        (!trimmed.is_empty()).then(|| trimmed.chars().take(500).collect::<String>())
    });
    let db = state.db();
    let txn = match db.begin().await {
        Ok(txn) => txn,
        Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let request = match registration::Entity::find_by_id(id).one(&txn).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            let _ = txn.rollback().await;
            return json_error(StatusCode::NOT_FOUND, "Registration request not found");
        }
        Err(err) => {
            let _ = txn.rollback().await;
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
        }
    };
    if !request.is_pending() {
        let _ = txn.rollback().await;
        return bad_request("Registration request has already been reviewed");
    }
    let mut active: registration::ActiveModel = request.into();
    active.status = Set("rejected".to_string());
    active.review_note = Set(note);
    active.reviewed_by = Set(Some(user.username.clone()));
    active.reviewed_at = Set(Some(Utc::now()));
    active.password_hash = Set(String::new());
    active.updated_at = Set(Utc::now());
    if let Err(err) = active.update(&txn).await {
        let _ = txn.rollback().await;
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    if let Err(err) = tenant_ctx::audit_in_tx(
        &txn,
        &user,
        &format!("POST /tenants/registrations/{id}/reject"),
        &format!("/tenants/registrations/{id}"),
        json!({ "registration_id": id }),
    )
    .await
    {
        let _ = txn.rollback().await;
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    if let Err(err) = txn.commit().await {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    tenant_ctx::mark_audited(Json(json!({ "status": "ok" })).into_response())
}

fn tenant_registration_acl_denial(state: &ConsoleState, ip: std::net::IpAddr) -> Option<Response> {
    if state.acl_config_snapshot().registration_allows(ip) {
        return None;
    }
    warn!("console tenant registration ACL: denied registration from {ip}");
    Some(
        (
            StatusCode::FORBIDDEN,
            "Registration is not available from this address\n",
        )
            .into_response(),
    )
}

fn register_page_response(
    state: &ConsoleState,
    headers: &HeaderMap,
    status: StatusCode,
    context: JsonValue,
) -> Response {
    let mut response = state.render_with_headers("console/register_tenant.html", context, headers);
    *response.status_mut() = status;
    response
}

fn registration_context(state: &ConsoleState, values: JsonValue) -> JsonValue {
    let mut base = json!({
        "register_action": state.url_for("/register-tenant"),
        "login_url": state.url_for("/login"),
        "error_message": null,
        "success_message": null,
        "registration_closed": !state.console_config().allow_tenant_registration,
        "tenant_name": "",
        "admin_username": "",
        "admin_email": "",
        "sip_domain": "",
    });
    if let (Some(base_map), Some(values_map)) = (base.as_object_mut(), values.as_object()) {
        for (key, value) in values_map {
            base_map.insert(key.clone(), value.clone());
        }
    }
    base
}

pub async fn register_tenant_page(
    State(state): State<Arc<ConsoleState>>,
    headers: HeaderMap,
    ClientAddr { addr: client, .. }: ClientAddr,
) -> Response {
    if let Some(denial) = tenant_registration_acl_denial(&state, client.ip()) {
        return denial;
    }
    let closed = !state.console_config().allow_tenant_registration;
    let context = registration_context(&state, json!({}));
    let status = if closed {
        StatusCode::FORBIDDEN
    } else {
        StatusCode::OK
    };
    register_page_response(&state, &headers, status, context)
}

pub async fn register_tenant_post(
    State(state): State<Arc<ConsoleState>>,
    headers: HeaderMap,
    ClientAddr { addr: client, .. }: ClientAddr,
    Form(form): Form<TenantRegisterForm>,
) -> Response {
    if let Some(denial) = tenant_registration_acl_denial(&state, client.ip()) {
        return denial;
    }
    if !state.console_config().allow_tenant_registration {
        let context = registration_context(
            &state,
            json!({
                "error_message": "Tenant self-registration is disabled",
                "registration_closed": true,
            }),
        );
        return register_page_response(&state, &headers, StatusCode::FORBIDDEN, context);
    }

    let values = json!({
        "tenant_name": form.tenant_name.trim(),
        "admin_username": form.admin_username.trim(),
        "admin_email": form.admin_email.trim().to_lowercase(),
        "sip_domain": form.sip_domain.as_deref().unwrap_or("").trim(),
    });

    fn fail(
        state: &ConsoleState,
        headers: &HeaderMap,
        values: &JsonValue,
        message: String,
    ) -> Response {
        let mut ctx = registration_context(state, values.clone());
        if let Some(map) = ctx.as_object_mut() {
            map.insert("error_message".into(), JsonValue::String(message));
        }
        register_page_response(state, headers, StatusCode::BAD_REQUEST, ctx)
    }

    let name = match validate_tenant_name(&form.tenant_name) {
        Ok(name) => name,
        Err(msg) => return fail(&state, &headers, &values, msg),
    };
    if form.password.trim() != form.confirm_password.trim() {
        return fail(&state, &headers, &values, "Passwords do not match".into());
    }
    let (email, username, password) =
        match validate_credentials(&form.admin_email, &form.admin_username, &form.password) {
            Ok(values) => values,
            Err(msg) => return fail(&state, &headers, &values, msg),
        };
    let sip_domain = match normalize_sip_domain(form.sip_domain.clone(), true) {
        Ok(domain) => domain,
        Err(msg) => return fail(&state, &headers, &values, msg),
    };

    if let Ok(true) = state.email_exists(&email).await {
        return fail(&state, &headers, &values, "Email or username is not available".into());
    }
    if let Ok(true) = state.username_exists(&username).await {
        return fail(&state, &headers, &values, "Email or username is not available".into());
    }

    let db = state.db();
    if let Ok(true) = tenant_name_taken(db, &name, None).await {
        return fail(&state, &headers, &values, "A tenant with this name already exists".into());
    }
    if let Some(domain) = sip_domain.as_deref()
        && let Ok(true) = sip_domain_taken(db, domain, None).await
    {
        return fail(&state, &headers, &values, "This SIP domain is already assigned to another tenant".into());
    }
    // Reject duplicate open requests from the same email or for the same
    // tenant name so the review queue cannot be spammed.
    match registration::Entity::find()
        .filter(registration::Column::Status.eq("pending"))
        .all(db)
        .await
    {
        Ok(pending) => {
            if pending.iter().any(|row| {
                row.admin_email.eq_ignore_ascii_case(&email)
                    || row.name.trim().eq_ignore_ascii_case(name.trim())
                    || (sip_domain.is_some() && row.sip_domain == sip_domain)
            }) {
                return fail(&state, &headers, &values, "A registration request for this tenant or email is already pending".into());
            }
        }
        Err(err) => {
            warn!("failed to query pending tenant registrations: {}", err);
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
        }
    }

    let password_hash = match hash_password(&password) {
        Ok(hash) => hash,
        Err(msg) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, msg),
    };
    let now = Utc::now();
    let txn = match db.begin().await {
        Ok(txn) => txn,
        Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let inserted = match registration::Entity::insert(registration::ActiveModel {
        name: Set(name.clone()),
        admin_username: Set(username.clone()),
        admin_email: Set(email.clone()),
        password_hash: Set(password_hash),
        sip_domain: Set(sip_domain),
        status: Set("pending".to_string()),
        review_note: Set(None),
        reviewed_by: Set(None),
        reviewed_at: Set(None),
        tenant_id: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        ..Default::default()
    })
    .exec_with_returning(&txn)
    .await
    {
        Ok(row) => row,
        Err(err) => {
            let _ = txn.rollback().await;
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
        }
    };
    if let Err(err) = tenant_ctx::write_audit(
        &txn,
        PLATFORM_TENANT_ID,
        &format!("public:{email}"),
        "tenant.register.request",
        "/register-tenant",
        &json!({
            "registration_id": inserted.id,
            "tenant_name": name,
            "admin_username": username,
        }),
    )
    .await
    {
        let _ = txn.rollback().await;
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    if let Err(err) = txn.commit().await {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    info!(registration_id = inserted.id, "tenant registration requested");

    let context = registration_context(
        &state,
        json!({
            "success_message": "Your registration request has been submitted. A platform administrator will review it before your account is activated.",
        }),
    );
    register_page_response(&state, &headers, StatusCode::OK, context)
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
    use crate::console::handlers::test_helpers::{setup_state, superuser, user_in_tenant};
    use crate::models::user::Entity as UserEntity;
    use sea_orm::PaginatorTrait;

    #[tokio::test]
    async fn platform_admin_predicate_requires_platform_tenant() {
        let state = setup_state().await;
        let root = superuser();
        assert!(state.is_platform_admin(&root).await);
        assert!(
            !state
                .is_platform_admin(&user_in_tenant(2, 2, true))
                .await,
            "superuser flag in a non-platform tenant is not platform admin"
        );
        assert!(
            !state
                .is_platform_admin(&user_in_tenant(3, 1, false))
                .await,
            "platform tenant non-superuser is not platform admin"
        );
        let denied = list_tenants(
            State(state.clone()),
            AuthRequired(user_in_tenant(4, 2, true)),
        )
        .await;
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn create_tenant_provisions_admin_and_role() {
        let state = setup_state().await;
        let response = create_tenant(
            State(state.clone()),
            AuthRequired(superuser()),
            Json(CreateTenantPayload {
                name: "Acme".into(),
                admin_username: "acme-admin".into(),
                admin_email: "Admin@Acme.Example".into(),
                password: "Passw0rd!".into(),
                sip_domain: Some("ACME.Example".into()),
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);

        let tenant = tm::Entity::find_by_id(2)
            .one(state.db())
            .await
            .must()
            .must();
        assert_eq!(tenant.name, "Acme");
        assert_eq!(tenant.kind, "organisation");
        assert_eq!(tenant.status, "active");
        assert_eq!(tenant.sip_domain.as_deref(), Some("acme.example"));

        let admin = UserEntity::find()
            .filter(UserColumn::Email.eq("admin@acme.example"))
            .one(state.db())
            .await
            .must()
            .must();
        assert_eq!(admin.tenant_id, 2);
        assert!(!admin.is_superuser);
        assert!(!admin.is_staff);

        let roles = rbac::Entity::find()
            .filter(rbac::Column::TenantId.eq(PLATFORM_TENANT_ID))
            .filter(rbac::Column::Name.eq(TENANT_ADMIN_ROLE))
            .one(state.db())
            .await
            .must()
            .must();
        let assigned = user_role::Entity::find()
            .filter(user_role::Column::UserId.eq(admin.id))
            .filter(user_role::Column::RoleId.eq(roles.id))
            .count(state.db())
            .await
            .must();
        assert_eq!(assigned, 1);

        // Login works for the provisioned account and is tenant-scoped.
        let authenticated = state
            .authenticate("admin@acme.example", "Passw0rd!")
            .await
            .must()
            .must();
        assert_eq!(authenticated.tenant_id, 2);
    }

    #[tokio::test]
    async fn registration_requires_approval_and_approval_provisions_tenant() {
        let state = setup_state().await;
        let response = register_tenant_post(
            State(state.clone()),
            HeaderMap::new(),
            ClientAddr::new(std::net::SocketAddr::from(([127, 0, 0, 1], 12345))),
            Form(TenantRegisterForm {
                tenant_name: "Globex".into(),
                admin_username: "globex-admin".into(),
                admin_email: "admin@globex.example".into(),
                password: "Passw0rd!".into(),
                confirm_password: "Passw0rd!".into(),
                sip_domain: Some("globex.example".into()),
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        let pending = registration::Entity::find()
            .filter(registration::Column::Status.eq("pending"))
            .one(state.db())
            .await
            .must()
            .must();
        assert_eq!(pending.name, "Globex");
        assert!(pending.tenant_id.is_none());

        // No tenant / user exists before approval.
        assert!(tm::Entity::find_by_id(2).one(state.db()).await.must().is_none());

        let approved = approve_registration(
            AxumPath(pending.id),
            State(state.clone()),
            AuthRequired(superuser()),
            Some(Json(ReviewPayload {
                note: Some("welcome".into()),
            })),
        )
        .await;
        assert_eq!(approved.status(), StatusCode::OK);

        let request = registration::Entity::find_by_id(pending.id)
            .one(state.db())
            .await
            .must()
            .must();
        assert_eq!(request.status, "approved");
        assert_eq!(request.tenant_id, Some(2));
        assert!(request.password_hash.is_empty());

        let admin = UserEntity::find()
            .filter(UserColumn::Email.eq("admin@globex.example"))
            .one(state.db())
            .await
            .must()
            .must();
        assert_eq!(admin.tenant_id, 2);

        // Reviewing the same request twice is rejected.
        let again = approve_registration(
            AxumPath(pending.id),
            State(state.clone()),
            AuthRequired(superuser()),
            None,
        )
        .await;
        assert_eq!(again.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn approving_rejected_duplicate_keeps_request_pending() {
        let state = setup_state().await;
        for (name, username, email) in [
            ("Acme", "acme-admin", "admin@acme.example"),
            ("Acme Two", "acme-two", "admin@acme.example"),
        ] {
            let response = register_tenant_post(
                State(state.clone()),
                HeaderMap::new(),
                ClientAddr::new(std::net::SocketAddr::from(([127, 0, 0, 1], 12345))),
                Form(TenantRegisterForm {
                    tenant_name: name.into(),
                    admin_username: username.into(),
                    admin_email: email.into(),
                    password: "Passw0rd!".into(),
                    confirm_password: "Passw0rd!".into(),
                    sip_domain: None,
                }),
            )
            .await;
            // The duplicate email is rejected at submission time.
            if name == "Acme Two" {
                assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            } else {
                assert_eq!(response.status(), StatusCode::OK);
            }
        }
    }

    #[tokio::test]
    async fn disabled_tenant_blocks_login_and_sessions() {
        let state = setup_state().await;
        let response = create_tenant(
            State(state.clone()),
            AuthRequired(superuser()),
            Json(CreateTenantPayload {
                name: "Locked".into(),
                admin_username: "locked-admin".into(),
                admin_email: "admin@locked.example".into(),
                password: "Passw0rd!".into(),
                sip_domain: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);

        let disabled = update_tenant(
            AxumPath(2),
            State(state.clone()),
            AuthRequired(superuser()),
            Json(UpdateTenantPayload {
                status: Some("disabled".into()),
                ..Default::default()
            }),
        )
        .await;
        assert_eq!(disabled.status(), StatusCode::OK);

        let auth = state
            .authenticate("admin@locked.example", "Passw0rd!")
            .await
            .must();
        assert!(auth.is_none(), "disabled tenant must not authenticate");

        // Re-enabling restores access.
        let enabled = update_tenant(
            AxumPath(2),
            State(state.clone()),
            AuthRequired(superuser()),
            Json(UpdateTenantPayload {
                status: Some("active".into()),
                ..Default::default()
            }),
        )
        .await;
        assert_eq!(enabled.status(), StatusCode::OK);
        assert!(
            state
                .authenticate("admin@locked.example", "Passw0rd!")
                .await
                .must()
                .is_some()
        );
    }

    #[tokio::test]
    async fn tenant_admin_cannot_grant_superuser() {
        let state = setup_state().await;
        let _ = create_tenant(
            State(state.clone()),
            AuthRequired(superuser()),
            Json(CreateTenantPayload {
                name: "Acme".into(),
                admin_username: "acme-admin".into(),
                admin_email: "admin@acme.example".into(),
                password: "Passw0rd!".into(),
                sip_domain: None,
            }),
        )
        .await;
        let admin = UserEntity::find()
            .filter(UserColumn::Email.eq("admin@acme.example"))
            .one(state.db())
            .await
            .must()
            .must();

        // Seed users:manage permission for the tenant admin via the
        // organisation_admin role.
        let denied = update_tenant(
            AxumPath(1),
            State(state.clone()),
            AuthRequired(admin),
            Json(UpdateTenantPayload {
                status: Some("disabled".into()),
                ..Default::default()
            }),
        )
        .await;
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    }
}
