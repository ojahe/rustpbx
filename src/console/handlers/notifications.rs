use crate::console::config_helpers::ok_json;
use crate::console::tenant;
use crate::console::{ConsoleState, middleware::AuthRequired};
use crate::models::system_notification::{ActiveModel, Column, Entity};
use axum::{
    Json, Router,
    extract::{Path as AxumPath, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use sea_orm::sea_query::{Expr, Order};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait,
    QueryFilter, QueryOrder, TransactionTrait,
};
use serde_json::json;
use std::sync::Arc;

/// Page routes (nested under base_path)
pub fn urls() -> Router<Arc<ConsoleState>> {
    Router::new().route("/notifications", get(list_notifications))
}

/// API routes (nested under api_prefix)
pub fn api_urls() -> Router<Arc<ConsoleState>> {
    Router::new()
        .route("/notifications/unread-count", get(unread_count_handler))
        .route("/notifications/{id}/read", post(mark_read_handler))
        .route("/notifications/read-all", post(mark_all_read_handler))
}

/// The notifications page/bell is shown to users holding `system:read` or
/// `extensions:read` (see `templates/console/layout.html`); API access uses
/// the same predicate.
async fn can_view_notifications(
    state: &ConsoleState,
    user: &crate::models::user::Model,
) -> bool {
    state.has_permission(user, "system", "read").await
        || state.has_permission(user, "extensions", "read").await
}

/// Console page: list all system notifications.
pub async fn list_notifications(
    State(state): State<Arc<ConsoleState>>,
    headers: HeaderMap,
    AuthRequired(user): AuthRequired,
) -> Response {
    if !can_view_notifications(&state, &user).await {
        return crate::console::config_helpers::permission_denied();
    }

    let notifications = Entity::find()
        .order_by(Column::CreatedAt, Order::Desc)
        .all(state.db())
        .await
        .unwrap_or_default();

    let current_user = state.build_current_user_ctx(&user).await;

    state.render_with_headers(
        "console/notifications.html",
        json!({
            "nav_active": "notifications",
            "notifications": notifications,
            "current_user": current_user,
        }),
        &headers,
    )
}

/// API: return count of unread notifications (used by the sidebar bell badge).
pub async fn unread_count_handler(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
) -> Response {
    if !can_view_notifications(&state, &user).await {
        return crate::console::config_helpers::permission_denied();
    }
    let count = Entity::find()
        .filter(Column::Read.eq(false))
        .count(state.db())
        .await
        .unwrap_or(0);
    Json(json!({ "count": count })).into_response()
}

/// API: mark a single notification as read. The table is platform-global
/// (product notices, not tenant business rows), so the mutation is audited
/// with the acting principal's tenant but not tenant-filtered.
pub async fn mark_read_handler(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    if !can_view_notifications(&state, &user).await {
        return crate::console::config_helpers::permission_denied();
    }
    let tx = match state.db().begin().await {
        Ok(tx) => tx,
        Err(err) => {
            tracing::warn!("failed to begin notification read transaction: {}", err);
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "message": "failed to update notification" })),
            )
                .into_response();
        }
    };
    let existing = match Entity::find_by_id(id).one(&tx).await {
        Ok(Some(model)) => model,
        Ok(None) => {
            let _ = tx.rollback().await;
            return (
                axum::http::StatusCode::NOT_FOUND,
                Json(json!({ "message": "Notification not found" })),
            )
                .into_response();
        }
        Err(err) => {
            let _ = tx.rollback().await;
            tracing::warn!("failed to load notification {}: {}", id, err);
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "message": "failed to update notification" })),
            )
                .into_response();
        }
    };
    let mut am: ActiveModel = existing.into();
    am.read = Set(true);
    if let Err(err) = am.update(&tx).await {
        let _ = tx.rollback().await;
        tracing::warn!("failed to mark notification {} read: {}", id, err);
        return (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": "failed to update notification" })),
        )
            .into_response();
    }
    if let Err(err) = tenant::audit_in_tx(
        &tx,
        &user,
        "POST /notifications/{id}/read",
        &format!("/notifications/{}/read", id),
        json!({ "notification_id": id }),
    )
    .await
    {
        let _ = tx.rollback().await;
        tracing::warn!("failed to audit notification read {}: {}", id, err);
        return (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": "failed to update notification" })),
        )
            .into_response();
    }
    if let Err(err) = tx.commit().await {
        tracing::warn!("failed to commit notification read {}: {}", id, err);
        return (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": "failed to update notification" })),
        )
            .into_response();
    }
    tenant::mark_audited(ok_json(json!({ "ok": true })))
}

/// API: mark all notifications as read, audited in the same transaction.
pub async fn mark_all_read_handler(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
) -> Response {
    if !can_view_notifications(&state, &user).await {
        return crate::console::config_helpers::permission_denied();
    }
    let tx = match state.db().begin().await {
        Ok(tx) => tx,
        Err(err) => {
            tracing::warn!("failed to begin notifications read-all transaction: {}", err);
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "message": "failed to update notifications" })),
            )
                .into_response();
        }
    };
    let updated = match Entity::update_many()
        .col_expr(Column::Read, Expr::value(true))
        .filter(Column::Read.eq(false))
        .exec(&tx)
        .await
    {
        Ok(res) => res.rows_affected,
        Err(err) => {
            let _ = tx.rollback().await;
            tracing::warn!("failed to mark all notifications read: {}", err);
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "message": "failed to update notifications" })),
            )
                .into_response();
        }
    };
    if let Err(err) = tenant::audit_in_tx(
        &tx,
        &user,
        "POST /notifications/read-all",
        "/notifications/read-all",
        json!({ "updated": updated }),
    )
    .await
    {
        let _ = tx.rollback().await;
        tracing::warn!("failed to audit notifications read-all: {}", err);
        return (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": "failed to update notifications" })),
        )
            .into_response();
    }
    if let Err(err) = tx.commit().await {
        tracing::warn!("failed to commit notifications read-all: {}", err);
        return (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": "failed to update notifications" })),
        )
            .into_response();
    }
    tenant::mark_audited(ok_json(json!({ "ok": true })))
}
