//! Tenant context, row-level scoping and audit recording for the console.
//!
//! Every authenticated console principal carries an explicit tenant id
//! (`rustpbx_users.tenant_id`; synthetic API principals inherit the tenant of
//! their token). Handlers scope every business query by that tenant and set
//! `tenant_id` explicitly on every insert — there is no fallback guessing on
//! read paths.
//!
//! Audit discipline mirrors `/api/control/*`:
//! - handlers that mutate tenant business rows write the audit row inside the
//!   same database transaction as the business write (`audit_in_tx`) and mark
//!   the response with [`ConsoleAuditWritten`];
//! - [`console_audit_middleware`] records any other mutation (including
//!   rejected/failed requests) so no console write is unaudited;
//! - audit rows live in `control_audit_log` (same table `/api/control/audit`
//!   reads) scoped by `tenant_id`, and never contain credentials or tokens.

use crate::console::ConsoleState;
use crate::console::middleware::ApiTokenAuth;
use crate::models::user::Model as UserModel;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rustpbx_tenant::PLATFORM_TENANT_ID;
use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, DbErr, Statement,
    TransactionTrait,
};
use serde_json::{Value, json};
use std::sync::Arc;
use tracing::{error, warn};

pub const AUDIT_TABLE: &str = "control_audit_log";
pub const ID_SEQ_TABLE: &str = "control_id_seq";

/// Marker inserted into a response whose mutation handler already wrote its
/// audit row in the same transaction as the business change.
#[derive(Clone)]
pub struct ConsoleAuditWritten;

/// Mark a response as already audited so the generic middleware skips it.
pub fn mark_audited(mut response: Response) -> Response {
    response.extensions_mut().insert(ConsoleAuditWritten);
    response
}

/// Tenant that owns the rows visible to `user`. Never defaults: the value is
/// loaded from the user row and required to be positive.
pub fn user_tenant_id(user: &UserModel) -> i64 {
    user.tenant_id
}

/// Whether the tenant row is active. Tenants without a `control_tenant` row
/// (pre-tenancy installations / unit-test fixtures) are treated as active so
/// existing single-tenant deployments keep working; an explicit `disabled`
/// status locks the tenant out.
pub async fn tenant_is_active(db: &DatabaseConnection, tenant_id: i64) -> Result<bool, DbErr> {
    use crate::models::tenant_management;
    use sea_orm::EntityTrait;

    Ok(match tenant_management::Entity::find_by_id(tenant_id)
        .one(db)
        .await?
    {
        Some(tenant) => tenant.is_active(),
        None => true,
    })
}

/// Stable audit actor label for a console user.
pub fn actor_name(user: &UserModel) -> String {
    format!("user:{}#{}", user.username, user.id)
}

/// A resolved principal used by the generic audit middleware.
#[derive(Debug, Clone)]
pub struct AuditActor {
    pub tenant_id: i64,
    pub actor: String,
}

impl AuditActor {
    pub fn from_user(user: &UserModel) -> Self {
        Self {
            tenant_id: user.tenant_id,
            actor: actor_name(user),
        }
    }
}

/// Write an audit row through any SeaORM connection / transaction.
///
/// Allocates the id from `control_id_seq` inside the caller's transaction so
/// concurrent writers serialize on the sequence row. Fails loudly when the
/// sequence row is missing — the caller rolls the business transaction back
/// rather than committing an unaudited mutation.
pub async fn write_audit<C: ConnectionTrait>(
    conn: &C,
    tenant_id: i64,
    actor: &str,
    action: &str,
    resource: &str,
    detail: &Value,
) -> Result<i64, DbErr> {
    let backend = conn.get_database_backend();
    let detail_json = serde_json::to_string(detail)
        .map_err(|err| DbErr::Custom(format!("failed to encode audit detail: {err}")))?;
    let now = rustpbx_tenant::now_ms();

    let id = match backend {
        DatabaseBackend::Postgres => {
            let stmt = Statement::from_sql_and_values(
                backend,
                "UPDATE control_id_seq SET value = value + 1 WHERE name = 'audit_log' RETURNING value",
                Vec::new(),
            );
            let row = conn
                .query_one_raw(stmt)
                .await?
                .ok_or_else(|| DbErr::Custom("control_id_seq row 'audit_log' is missing".into()))?;
            row.try_get::<i64>("", "value")?
        }
        _ => {
            let stmt = Statement::from_sql_and_values(
                backend,
                "UPDATE control_id_seq SET value = value + 1 WHERE name = 'audit_log'",
                Vec::new(),
            );
            let res = conn.execute_raw(stmt).await?;
            if res.rows_affected() == 0 {
                return Err(DbErr::Custom(
                    "control_id_seq row 'audit_log' is missing".into(),
                ));
            }
            let stmt = Statement::from_sql_and_values(
                backend,
                "SELECT value FROM control_id_seq WHERE name = 'audit_log'",
                Vec::new(),
            );
            let row = conn
                .query_one_raw(stmt)
                .await?
                .ok_or_else(|| DbErr::Custom("control_id_seq row 'audit_log' is missing".into()))?;
            row.try_get::<i64>("", "value")?
        }
    };

    let (sql, values) = match backend {
        DatabaseBackend::Postgres => (
            "INSERT INTO control_audit_log (id, tenant_id, actor, action, resource, detail, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
            vec![
                id.into(),
                tenant_id.into(),
                actor.to_string().into(),
                action.to_string().into(),
                resource.to_string().into(),
                detail_json.into(),
                now.into(),
            ],
        ),
        _ => (
            "INSERT INTO control_audit_log (id, tenant_id, actor, action, resource, detail, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                id.into(),
                tenant_id.into(),
                actor.to_string().into(),
                action.to_string().into(),
                resource.to_string().into(),
                detail_json.into(),
                now.into(),
            ],
        ),
    };
    conn.execute_raw(Statement::from_sql_and_values(backend, sql, values))
        .await?;
    Ok(id)
}

/// Write the audit row for a business mutation inside the caller's transaction.
/// Any error must roll the transaction back.
pub async fn audit_in_tx(
    tx: &DatabaseTransaction,
    user: &UserModel,
    action: &str,
    resource: &str,
    detail: Value,
) -> Result<i64, DbErr> {
    let mut detail = detail;
    if let Some(obj) = detail.as_object_mut() {
        obj.entry("tenant_id")
            .or_insert_with(|| json!(user.tenant_id));
        obj.entry("user_id").or_insert_with(|| json!(user.id));
    }
    write_audit(
        tx,
        user.tenant_id,
        &actor_name(user),
        action,
        resource,
        &detail,
    )
    .await
}

/// Standalone audit row (own implicit transaction). Used by the middleware for
/// requests whose handler did not audit in-band (notably failures).
pub async fn audit_standalone(
    db: &DatabaseConnection,
    actor: &AuditActor,
    action: &str,
    resource: &str,
    detail: &Value,
) -> Result<i64, DbErr> {
    // `write_audit` runs two statements; wrap them so the sequence and the
    // insert commit or roll back together.
    let tx = db.begin().await?;
    let id = write_audit(
        &tx,
        actor.tenant_id,
        &actor.actor,
        action,
        resource,
        detail,
    )
    .await?;
    tx.commit().await?;
    Ok(id)
}

fn bearer_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

/// Resolve who made a request for audit purposes.
///
/// Used by the console page router where authentication happens inside
/// handlers: supports the session cookie, database-backed control-plane
/// tokens and static `[console.api_tokens]`.
pub async fn resolve_audit_actor(state: &ConsoleState, headers: &HeaderMap) -> Option<AuditActor> {
    if let Some(token) = bearer_token(headers) {
        if let Some(store) = state.control_plane_store()
            && let Ok(Some(principal)) = store.authenticate(&token).await
        {
            return Some(AuditActor {
                tenant_id: principal.tenant_id,
                actor: format!("token:{}", principal.token_name),
            });
        }
        if static_api_token_exists(state, &token) {
            return Some(AuditActor {
                tenant_id: PLATFORM_TENANT_ID,
                actor: "token:static".to_string(),
            });
        }
        if let Ok(Some(user)) = state.current_user(Some(&token)).await {
            return Some(AuditActor::from_user(&user));
        }
        return None;
    }

    let cookie = crate::console::middleware::extract_session_cookie(headers)?;
    match state.current_user(Some(&cookie)).await {
        Ok(Some(user)) => Some(AuditActor::from_user(&user)),
        _ => None,
    }
}

fn static_api_token_exists(state: &ConsoleState, token: &str) -> bool {
    state
        .console_config()
        .api_tokens
        .iter()
        .any(|entry| entry.token == token)
}

/// Authentication endpoints are not console business mutations; they are
/// exempt from the generic audit layer (login brute force is already
/// rate-limited and logged separately).
fn is_auth_path(path: &str) -> bool {
    path.ends_with("/login")
        || path.ends_with("/login/mfa")
        || path.contains("/login/mfa/")
        || path.contains("/login/oidc/")
        || path.contains("/login/saml/")
        || path.contains("/login/passkey")
        || path.ends_with("/register")
        || path.ends_with("/register-tenant")
        || path.ends_with("/forgot")
        || path.ends_with("/logout")
        || path.contains("/reset/")
}

fn is_safe_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::GET | Method::HEAD | Method::OPTIONS | Method::TRACE
    )
}

/// Generic console audit layer: records every non-safe request that was not
/// already audited in the same transaction as its business write (marked with
/// [`ConsoleAuditWritten`]). Requests authenticated with a database-backed
/// control-plane token are audited by `api_auth_middleware` instead.
pub async fn console_audit_middleware(
    State(state): State<Arc<ConsoleState>>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    if is_safe_method(&method) || is_auth_path(&path) {
        return next.run(request).await;
    }

    // Database control-plane tokens are audited by api_auth_middleware (which
    // also respects the ConsoleAuditWritten marker).
    let control_plane_principal = request
        .extensions()
        .get::<crate::api::ControlPlanePrincipal>()
        .is_some();
    let api_user = request
        .extensions()
        .get::<ApiTokenAuth>()
        .map(|auth| auth.0.clone());
    let headers = request.headers().clone();

    let response = next.run(request).await;
    if response.extensions().get::<ConsoleAuditWritten>().is_some() {
        return response;
    }
    if control_plane_principal {
        return response;
    }

    let actor = match api_user {
        Some(user) => Some(AuditActor::from_user(&user)),
        None => resolve_audit_actor(&state, &headers).await,
    };
    let Some(actor) = actor else {
        return response;
    };

    let status = response.status().as_u16();
    let action = format!("{} {}", method.as_str(), path);
    let detail = json!({
        "method": method.as_str(),
        "path": path,
        "status": status,
        "tenant_id": actor.tenant_id,
    });
    if let Err(err) = audit_standalone(&state.db, &actor, &action, &path, &detail).await {
        error!(%err, method = %method, path = %path, "failed to persist console audit record");
    }
    response
}

/// Verify that every id in `department_ids` exists inside `tenant_id`.
/// Returns the normalized (sorted, deduplicated) ids or an error response.
pub async fn validate_tenant_departments(
    db: &DatabaseConnection,
    tenant_id: i64,
    department_ids: &[i64],
) -> Result<Vec<i64>, Response> {
    use crate::models::department::{Column as DepartmentColumn, Entity as DepartmentEntity};
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

    let mut ids = department_ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(ids);
    }
    let found = DepartmentEntity::find()
        .filter(DepartmentColumn::TenantId.eq(tenant_id))
        .filter(DepartmentColumn::Id.is_in(ids.clone()))
        .all(db)
        .await
        .map_err(|err| {
            warn!(%err, "failed to validate departments");
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"message": format!("Failed to validate departments: {err}")})),
            )
                .into_response()
        })?;
    if found.len() != ids.len() {
        return Err((
            axum::http::StatusCode::BAD_REQUEST,
            axum::Json(json!({"message": "Unknown department id for this tenant"})),
        )
            .into_response());
    }
    Ok(ids)
}

/// Uniform 404 for resources not visible to the caller's tenant.
///
/// Cross-tenant ids and missing ids return the same response so a caller
/// cannot enumerate other tenants' rows.
pub fn tenant_not_found(label: &str) -> Response {
    (
        axum::http::StatusCode::NOT_FOUND,
        axum::Json(json!({"message": format!("{label} not found")})),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::console::handlers::test_helpers::setup_state;
    use crate::models::department::{Entity as DepartmentEntity, Model as DepartmentModel};
    use crate::models::extension::{Entity as ExtensionEntity, Model as ExtensionModel};
    use crate::models::user::{
        ActiveModel as UserActiveModel, Entity as UserEntity, Model as UserModel,
    };
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Method, Request, StatusCode},
        response::Response,
    };
    use sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
        Statement,
    };
    use serde_json::{Value, json};
    use std::sync::Arc;
    use tower::ServiceExt;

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

    async fn insert_tenant_superuser(
        state: &Arc<ConsoleState>,
        tenant_id: i64,
        username: &str,
    ) -> (UserModel, String) {
        let now = chrono::Utc::now();
        let model = UserActiveModel {
            tenant_id: Set(tenant_id),
            email: Set(format!("{username}@tenant{tenant_id}.test")),
            username: Set(username.to_string()),
            password_hash: Set("unused".to_string()),
            created_at: Set(now),
            updated_at: Set(now),
            is_active: Set(true),
            is_staff: Set(true),
            is_superuser: Set(true),
            ..Default::default()
        }
        .insert(state.db())
        .await
        .must();
        let token = state
            .generate_session_token(model.id, model.session_epoch)
            .must();
        (model, token)
    }

    async fn api_call(
        router: &Router,
        token: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Response {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {token}"));
        if body.is_some() {
            builder = builder.header("content-type", "application/json");
        }
        let request = builder
            .body(match body {
                Some(value) => Body::from(value.to_string()),
                None => Body::empty(),
            })
            .must();
        router.clone().oneshot(request).await.must()
    }

    async fn json_body(response: Response) -> Value {
        let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .must();
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}))
    }

    async fn audit_rows(state: &Arc<ConsoleState>) -> Vec<(i64, String, String, String)> {
        let db = state.db();
        let rows = db
            .query_all_raw(Statement::from_sql_and_values(
                db.get_database_backend(),
                "SELECT tenant_id, actor, action, detail FROM control_audit_log ORDER BY id",
                Vec::new(),
            ))
            .await
            .must();
        rows.into_iter()
            .map(|row| {
                let tenant_id: i64 = row.try_get("", "tenant_id").must();
                let actor: String = row.try_get("", "actor").must();
                let action: String = row.try_get("", "action").must();
                let detail: String = row.try_get("", "detail").must();
                (tenant_id, actor, action, detail)
            })
            .collect()
    }

    #[tokio::test]
    async fn console_api_isolates_tenant_rows_and_audits_mutations() {
        let state = setup_state().await;
        let router = crate::api::router(state.clone());
        let (user_a, token_a) = insert_tenant_superuser(&state, 2, "tenant2admin").await;
        let (_user_b, token_b) = insert_tenant_superuser(&state, 3, "tenant3admin").await;

        // Tenant A creates an extension carrying a SIP password (must never be
        // echoed into the audit detail) and a user/department.
        let resp = api_call(
            &router,
            &token_a,
            Method::PUT,
            "/api/extensions",
            Some(json!({"extension": "9001", "sip_password": "TopSecret!123"})),
        )
        .await;
        assert!(
            resp.status().is_success(),
            "tenant extension create failed: {}",
            resp.status()
        );
        let ext_id = json_body(resp).await["id"].as_i64().must();
        let ext: ExtensionModel = ExtensionEntity::find_by_id(ext_id)
            .one(state.db())
            .await
            .must()
            .must();
        assert_eq!(ext.tenant_id, 2);

        let resp = api_call(
            &router,
            &token_a,
            Method::PUT,
            "/api/settings/departments",
            Some(json!({"name": "Sales-A"})),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        let dept_a = json_body(resp).await["id"].as_i64().must();
        let dept: DepartmentModel = DepartmentEntity::find_by_id(dept_a)
            .one(state.db())
            .await
            .must()
            .must();
        assert_eq!(dept.tenant_id, 2);

        let resp = api_call(
            &router,
            &token_a,
            Method::PUT,
            "/api/settings/users",
            Some(json!({
                "email": "alice@tenant2.test",
                "username": "alice",
                "password": "AlicePass123!"
            })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        let created_user_id = json_body(resp).await["id"].as_i64().must();
        let created_user: UserModel = UserEntity::find_by_id(created_user_id)
            .one(state.db())
            .await
            .must()
            .must();
        assert_eq!(created_user.tenant_id, 2);

        // Tenant A creating an extension referencing Tenant B's department is
        // rejected as an unknown department.
        let resp = api_call(
            &router,
            &token_b,
            Method::PUT,
            "/api/settings/departments",
            Some(json!({"name": "Sales-B"})),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        let dept_b = json_body(resp).await["id"].as_i64().must();
        let dept_b_model: DepartmentModel = DepartmentEntity::find_by_id(dept_b)
            .one(state.db())
            .await
            .must()
            .must();
        assert_eq!(dept_b_model.tenant_id, 3);

        // Console login identity (email/username) is globally unique: tenant B
        // cannot reuse tenant A's email or username.
        let resp = api_call(
            &router,
            &token_b,
            Method::PUT,
            "/api/settings/users",
            Some(json!({
                "email": "alice@tenant2.test",
                "username": "alice-b",
                "password": "AlicePass123!"
            })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let resp = api_call(
            &router,
            &token_b,
            Method::PUT,
            "/api/settings/users",
            Some(json!({
                "email": "alice@tenant3.test",
                "username": "alice",
                "password": "AlicePass123!"
            })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let resp = api_call(
            &router,
            &token_b,
            Method::PUT,
            "/api/settings/users",
            Some(json!({
                "email": "alice@tenant3.test",
                "username": "alice-b",
                "password": "AlicePass123!"
            })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        assert_eq!(json_body(resp).await["tenant_id"], 3);
        let resp = api_call(
            &router,
            &token_a,
            Method::PUT,
            "/api/settings/users",
            Some(json!({
                "email": "alice@tenant2.test",
                "username": "alice-dup",
                "password": "AlicePass123!"
            })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let resp = api_call(
            &router,
            &token_a,
            Method::PUT,
            "/api/extensions",
            Some(json!({"extension": "9002", "department_ids": [dept_b]})),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        // Tenant B lists only its own rows.
        let resp = api_call(
            &router,
            &token_b,
            Method::POST,
            "/api/extensions",
            Some(json!({"page": 1, "per_page": 20})),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(json_body(resp).await["items"].as_array().must().len(), 0);

        // Cross-tenant access/update/delete/reveal is a uniform 404.
        for (method, path, body) in [
            (
                Method::PATCH,
                format!("/api/extensions/{ext_id}"),
                Some(json!({"display_name": "hacked"})),
            ),
            (
                Method::DELETE,
                format!("/api/extensions/{ext_id}"),
                None,
            ),
            (
                Method::GET,
                format!("/api/extensions/{ext_id}/sip-password"),
                None,
            ),
            (
                Method::PATCH,
                format!("/api/settings/departments/{dept_a}"),
                Some(json!({"name": "hacked"})),
            ),
            (
                Method::DELETE,
                format!("/api/settings/departments/{dept_a}"),
                None,
            ),
            (
                Method::GET,
                format!("/api/settings/departments/{dept_a}"),
                None,
            ),
            (
                Method::GET,
                format!("/api/settings/users/{created_user_id}"),
                None,
            ),
            (
                Method::PATCH,
                format!("/api/settings/users/{created_user_id}"),
                Some(json!({"email": "alice@tenant2.test", "username": "alice"})),
            ),
            (
                Method::DELETE,
                format!("/api/settings/users/{created_user_id}"),
                None,
            ),
            (
                Method::POST,
                format!("/api/settings/users/{created_user_id}/roles"),
                Some(json!({"role_ids": []})),
            ),
        ] {
            let resp = api_call(&router, &token_b, method, &path, body).await;
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "path {path}");
        }
        assert!(ExtensionEntity::find_by_id(ext_id).one(state.db()).await.must().is_some());
        assert!(DepartmentEntity::find_by_id(dept_a).one(state.db()).await.must().is_some());
        assert!(UserEntity::find_by_id(created_user_id).one(state.db()).await.must().is_some());

        // Tenant A still reveals its own extension.
        let resp = api_call(
            &router,
            &token_a,
            Method::GET,
            &format!("/api/extensions/{ext_id}/sip-password"),
            None,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(json_body(resp).await["tenant_id"], 2);

        let rows = audit_rows(&state).await;
        assert!(
            rows.iter().any(|(tenant, actor, action, _)| {
                *tenant == 2
                    && *actor == format!("user:tenant2admin#{}", user_a.id)
                    && action.as_str() == "POST /extensions"
            }),
            "in-tx audit row missing: {rows:?}"
        );
        assert!(
            rows.iter().any(|(tenant, _, action, detail)| {
                *tenant == 3
                    && action.as_str() == format!("PATCH /extensions/{ext_id}")
                    && detail.contains("\"status\":404")
            }),
            "middleware audit row for rejected cross-tenant write missing: {rows:?}"
        );
        assert!(
            rows.iter().all(|(_, _, _, detail)| !detail.contains("TopSecret!123")),
            "audit detail must not contain credentials: {rows:?}"
        );
        // Successful in-tx mutations are marked audited: no duplicate
        // middleware row for the tenant-2 extension create; only the rejected
        // create (unknown department) is audited by the middleware.
        assert_eq!(
            rows.iter()
                .filter(|(_, _, action, _)| action.as_str() == "PUT /extensions")
                .count(),
            1,
            "only the rejected extension create may be audited by middleware: {rows:?}"
        );
        // Tenant B's read-style list POST is a non-safe method and is audited
        // by the middleware as well.
        assert!(
            rows.iter().any(|(tenant, actor, action, detail)| {
                *tenant == 3
                    && actor.starts_with("user:tenant3admin#")
                    && action.as_str() == "POST /extensions"
                    && detail.contains("\"status\":200")
            }),
            "middleware audit row for list POST missing: {rows:?}"
        );
    }

    #[tokio::test]
    async fn self_service_auth_flows_write_audit_rows() {
        let state = setup_state().await;
        let user = state
            .create_user_in_tenant("authflow@example.com", "authflow", "password123", 2)
            .await
            .must();
        let (_token, _expires) = state.upsert_reset_token(&user).await.must();
        let updated = state.update_password(&user, "NewPass123!").await.must();
        state
            .mark_login(&updated, "127.0.0.1".to_string())
            .await
            .must();

        let rows = audit_rows(&state).await;
        for action in [
            "auth.register",
            "auth.password_reset_request",
            "auth.password_change",
            "auth.login",
        ] {
            assert!(
                rows.iter().any(|(tenant, actor, recorded, _)| {
                    *tenant == 2
                        && actor.starts_with(&format!("user:authflow#{}", user.id))
                        && recorded == action
                }),
                "missing audit row {action}: {rows:?}"
            );
        }
        assert!(
            rows.iter().all(|(_, _, _, detail)| !detail.contains(&_token)),
            "audit detail must not contain the reset token: {rows:?}"
        );
    }

    #[tokio::test]
    async fn audit_failure_rolls_back_business_write() {
        let state = setup_state().await;
        let router = crate::api::router(state.clone());
        let (_user_a, token_a) = insert_tenant_superuser(&state, 2, "rollbackadmin").await;
        state
            .db()
            .execute_unprepared("DELETE FROM control_id_seq WHERE name = 'audit_log'")
            .await
            .must();

        let resp = api_call(
            &router,
            &token_a,
            Method::PUT,
            "/api/extensions",
            Some(json!({"extension": "9100"})),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        // Business row must not have been committed without its audit row.
        use crate::models::extension::Column as ExtensionColumn;
        let row = ExtensionEntity::find()
            .filter(ExtensionColumn::Extension.eq("9100"))
            .one(state.db())
            .await
            .must();
        assert!(row.is_none(), "extension committed despite audit failure");
    }
}
