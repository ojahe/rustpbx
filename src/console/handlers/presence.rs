use crate::console::middleware::AuthRequired;
use crate::console::tenant::user_tenant_id;
use crate::console::ConsoleState;
use crate::models::extension::{Column as ExtensionColumn, Entity as ExtensionEntity};
use crate::proxy::presence::PresenceState;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use serde::Serialize;
use std::sync::Arc;

/// API routes (nested under api_prefix)
///
/// Read-only by design: a POST here used to write the SIP presence mirror
/// directly, bypassing the CC agent state machine and desyncing BLF/monitor
/// state until the next CC `project_presence` overwrote it. CC agent
/// presence must go through `POST /cc/agents/{agent_id}/status`.
pub fn api_urls() -> Router<Arc<ConsoleState>> {
    Router::new().route("/presence/{extension}", get(get_presence))
}

#[derive(Serialize)]
pub struct PresenceResponse {
    pub success: bool,
    pub data: Option<PresenceState>,
}

pub async fn get_presence(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    Path(extension): Path<String>,
) -> Response {
    let tenant_id = user_tenant_id(&user);
    // Presence lives in a process-global, extension-keyed registry. Non-platform
    // tenants may only observe extensions registered in their own tenant.
    if tenant_id != rustpbx_tenant::PLATFORM_TENANT_ID {
        let owned = ExtensionEntity::find()
            .filter(ExtensionColumn::TenantId.eq(tenant_id))
            .filter(ExtensionColumn::Extension.eq(&extension))
            .one(state.db())
            .await;
        match owned {
            Ok(Some(_)) => {}
            Ok(None) => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(PresenceResponse {
                        success: false,
                        data: None,
                    }),
                )
                    .into_response();
            }
            Err(err) => {
                tracing::warn!(%err, "failed to resolve extension for presence lookup");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(PresenceResponse {
                        success: false,
                        data: None,
                    }),
                )
                    .into_response();
            }
        }
    }
    if let Some(sip_server) = state.get_sip_server() {
        let presence = sip_server.presence_manager.get_state(&extension);
        Json(PresenceResponse {
            success: true,
            data: Some(presence),
        })
        .into_response()
    } else {
        Json(PresenceResponse {
            success: false,
            data: None,
        })
        .into_response()
    }
}
