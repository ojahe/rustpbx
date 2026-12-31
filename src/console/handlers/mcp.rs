//! Product-domain MCP (Model Context Protocol) server for the PBX console
//! API.
//!
//! Exposed as a JSON-RPC 2.0 endpoint at `POST /api/mcp` inside the standard
//! console API auth layers (session cookie or bearer API token). The caller's
//! tenant always comes from the authenticated principal; `tenant_id` is
//! rejected in every tool's arguments. Each tool enforces the matching RBAC
//! permission (`extensions:read`, `trunks:read`, `routes:read`, `cdr:read`,
//! `security:read`) because the HTTP method for all MCP calls is always
//! `POST`.

use crate::console::config_helpers::permission_denied;
use crate::console::middleware::AuthRequired;
use crate::console::tenant;
use crate::console::ConsoleState;
use crate::models::call_record::{
    Column as CallRecordColumn, Entity as CallRecordEntity,
};
use crate::models::extension::{Column as ExtensionColumn, Entity as ExtensionEntity};
use crate::models::routing::{Column as RouteColumn, Entity as RouteEntity};
use crate::models::sip_trunk::{Column as TrunkColumn, Entity as TrunkEntity};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use tracing::warn;

pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 2] = ["2024-11-05", "2025-03-26"];
const MAX_LIMIT: u64 = 200;
const DEFAULT_LIST_LIMIT: u64 = 100;
const DEFAULT_CDR_LIMIT: u64 = 50;

pub fn api_urls() -> Router<Arc<ConsoleState>> {
    Router::new().route("/mcp", post(mcp_endpoint))
}

struct ToolDef {
    name: &'static str,
    description: &'static str,
    permission: (&'static str, &'static str),
    input_schema: Value,
}

fn tool_definitions() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "list_extensions",
            description: "List extensions for the authenticated tenant.",
            permission: ("extensions", "read"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "default": DEFAULT_LIST_LIMIT },
                    "status": { "type": "string" },
                    "q": { "type": "string", "description": "Case-insensitive substring match on extension, display name or email." }
                }
            }),
        },
        ToolDef {
            name: "get_extension",
            description: "Get a single extension by its extension number.",
            permission: ("extensions", "read"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["extension"],
                "properties": { "extension": { "type": "string" } }
            }),
        },
        ToolDef {
            name: "list_sip_trunks",
            description: "List SIP trunks for the authenticated tenant (credentials omitted).",
            permission: ("trunks", "read"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "default": DEFAULT_LIST_LIMIT },
                    "status": { "type": "string", "enum": ["healthy", "warning", "standby", "offline"] },
                    "direction": { "type": "string", "enum": ["inbound", "outbound", "bidirectional"] }
                }
            }),
        },
        ToolDef {
            name: "list_routes",
            description: "List routing rules for the authenticated tenant.",
            permission: ("routes", "read"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "default": DEFAULT_LIST_LIMIT },
                    "direction": { "type": "string", "enum": ["inbound", "outbound"] }
                }
            }),
        },
        ToolDef {
            name: "list_call_records",
            description: "List recent call detail records (newest first) for the authenticated tenant.",
            permission: ("cdr", "read"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "default": DEFAULT_CDR_LIMIT },
                    "direction": { "type": "string" },
                    "status": { "type": "string" },
                    "from_number": { "type": "string" },
                    "to_number": { "type": "string" }
                }
            }),
        },
        ToolDef {
            name: "get_compliance_policy",
            description: "Get the compliance policy (country restrictions, CDR retention, legal hold) for the authenticated tenant.",
            permission: ("security", "read"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
    ]
}

enum ToolError {
    BadRequest(String),
    NotFound(String),
    Internal(String),
}

impl ToolError {
    fn message(&self) -> &str {
        match self {
            ToolError::BadRequest(message)
            | ToolError::NotFound(message)
            | ToolError::Internal(message) => message,
        }
    }
}

fn rpc_result(id: Value, result: Value) -> Response {
    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
}

fn rpc_error(id: Value, code: i64, message: impl Into<String>) -> Response {
    Json(json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message.into() }
    }))
    .into_response()
}

/// JSON-RPC 2.0 / MCP Streamable HTTP (JSON response mode) endpoint.
pub async fn mcp_endpoint(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    body: Bytes,
) -> Response {
    let payload: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return rpc_error(Value::Null, -32700, "parse error"),
    };
    let Some(object) = payload.as_object() else {
        return rpc_error(
            Value::Null,
            -32600,
            "invalid request: batch requests are not supported",
        );
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return rpc_error(
            Value::Null,
            -32600,
            "invalid request: jsonrpc must be \"2.0\"",
        );
    }
    let id = object.get("id").cloned();
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        return rpc_error(
            id.unwrap_or(Value::Null),
            -32600,
            "invalid request: method is required",
        );
    };
    let params = match object.get("params") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => {
            return rpc_error(
                id.unwrap_or(Value::Null),
                -32602,
                "params must be an object",
            );
        }
    };
    if method.starts_with("notifications/") {
        return StatusCode::ACCEPTED.into_response();
    }
    let Some(id) = id else {
        return StatusCode::ACCEPTED.into_response();
    };
    let tenant_id = tenant::user_tenant_id(&user);
    match method {
        "initialize" => {
            let protocol_version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .filter(|version| SUPPORTED_PROTOCOL_VERSIONS.contains(version))
                .unwrap_or(MCP_PROTOCOL_VERSION);
            rpc_result(
                id,
                json!({
                    "protocolVersion": protocol_version,
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "rustpbx-console",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )
        }
        "ping" => rpc_result(id, json!({})),
        "tools/list" => {
            let mut tools = Vec::new();
            for tool in tool_definitions() {
                if state
                    .has_permission(&user, tool.permission.0, tool.permission.1)
                    .await
                {
                    tools.push(json!({
                        "name": tool.name,
                        "description": tool.description,
                        "inputSchema": tool.input_schema
                    }));
                }
            }
            rpc_result(id, json!({ "tools": tools }))
        }
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return rpc_error(id, -32602, "missing tool name");
            };
            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(map)) => map.clone(),
                Some(_) => return rpc_error(id, -32602, "arguments must be an object"),
            };
            let Some(tool) = tool_definitions().into_iter().find(|tool| tool.name == name)
            else {
                return rpc_error(id, -32602, format!("unknown tool: {name}"));
            };
            if !state
                .has_permission(&user, tool.permission.0, tool.permission.1)
                .await
            {
                return permission_denied();
            }
            if arguments.contains_key("tenant_id") {
                return rpc_error(
                    id,
                    -32602,
                    "tenant_id is not accepted; tenant is resolved from the authenticated principal",
                );
            }
            let result = execute_tool(&state, tenant_id, name, &arguments).await;
            match result {
                Ok(value) => rpc_result(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": value.to_string() }],
                        "structuredContent": value,
                        "isError": false
                    }),
                ),
                Err(error) => rpc_result(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": error.message() }],
                        "isError": true
                    }),
                ),
            }
        }
        other => rpc_error(id, -32601, format!("method not found: {other}")),
    }
}

fn reject_unknown_args(args: &Map<String, Value>, allowed: &[&str]) -> Result<(), ToolError> {
    if let Some(key) = args.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(ToolError::BadRequest(format!(
            "unknown argument `{key}`"
        )));
    }
    Ok(())
}

fn require_string_arg(args: &Map<String, Value>, key: &str) -> Result<String, ToolError> {
    match args.get(key).and_then(Value::as_str).map(str::trim) {
        Some(value) if !value.is_empty() => Ok(value.to_string()),
        _ => Err(ToolError::BadRequest(format!("{key} is required"))),
    }
}

fn optional_string_arg(
    args: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(ToolError::BadRequest(format!(
                    "{key} must be a non-empty string"
                )));
            }
            Ok(Some(trimmed.to_string()))
        }
        Some(_) => Err(ToolError::BadRequest(format!(
            "{key} must be a string"
        ))),
    }
}

fn parse_limit(args: &Map<String, Value>, default: u64) -> Result<u64, ToolError> {
    match args.get("limit") {
        None | Some(Value::Null) => Ok(default),
        Some(value) => {
            let limit = value
                .as_u64()
                .ok_or_else(|| ToolError::BadRequest("limit must be a positive integer".into()))?;
            if !(1..=MAX_LIMIT).contains(&limit) {
                return Err(ToolError::BadRequest(format!(
                    "limit must be between 1 and {MAX_LIMIT}"
                )));
            }
            Ok(limit)
        }
    }
}

fn internal_db_error(tool: &str, err: sea_orm::DbErr) -> ToolError {
    warn!(tool, error = %err, "MCP tool database query failed");
    ToolError::Internal("database query failed".to_string())
}

fn extension_json(model: &crate::models::extension::Model) -> Value {
    json!({
        "id": model.id,
        "tenant_id": model.tenant_id,
        "extension": model.extension,
        "display_name": model.display_name,
        "email": model.email,
        "status": model.status,
        "login_disabled": model.login_disabled,
        "voicemail_disabled": model.voicemail_disabled,
        "allow_guest_calls": model.allow_guest_calls,
        "call_forwarding_mode": model.call_forwarding_mode,
        "call_forwarding_destination": model.call_forwarding_destination,
        "call_forwarding_timeout": model.call_forwarding_timeout,
        "registered_at": model.registered_at,
        "created_at": model.created_at,
        "updated_at": model.updated_at,
    })
}

fn trunk_json(model: &crate::models::sip_trunk::Model) -> Value {
    // Never expose credentials (`auth_username` / `auth_password`) or free-form
    // metadata that may carry secrets.
    json!({
        "id": model.id,
        "tenant_id": model.tenant_id,
        "name": model.name,
        "display_name": model.display_name,
        "carrier": model.carrier,
        "description": model.description,
        "status": model.status,
        "direction": model.direction,
        "sip_server": model.sip_server,
        "sip_transport": model.sip_transport,
        "outbound_proxy": model.outbound_proxy,
        "max_cps": model.max_cps,
        "max_concurrent": model.max_concurrent,
        "max_call_duration": model.max_call_duration,
        "is_active": model.is_active,
        "register_enabled": model.register_enabled,
        "did_numbers": model.did_numbers,
        "tags": model.tags,
        "created_at": model.created_at,
        "updated_at": model.updated_at,
        "last_health_check_at": model.last_health_check_at,
    })
}

fn route_json(model: &crate::models::routing::Model) -> Value {
    json!({
        "id": model.id,
        "tenant_id": model.tenant_id,
        "name": model.name,
        "description": model.description,
        "direction": model.direction,
        "priority": model.priority,
        "is_active": model.is_active,
        "selection_strategy": model.selection_strategy,
        "hash_key": model.hash_key,
        "source_trunk_id": model.source_trunk_id,
        "default_trunk_id": model.default_trunk_id,
        "source_pattern": model.source_pattern,
        "destination_pattern": model.destination_pattern,
        "header_filters": model.header_filters,
        "rewrite_rules": model.rewrite_rules,
        "target_trunks": model.target_trunks,
        "owner": model.owner,
        "notes": model.notes,
        "metadata": model.metadata,
        "created_at": model.created_at,
        "updated_at": model.updated_at,
        "last_deployed_at": model.last_deployed_at,
    })
}

fn call_record_json(model: &crate::models::call_record::Model) -> Value {
    json!({
        "id": model.id,
        "tenant_id": model.tenant_id,
        "call_id": model.call_id,
        "session_id": model.session_id,
        "display_id": model.display_id,
        "direction": model.direction,
        "status": model.status,
        "started_at": model.started_at,
        "ended_at": model.ended_at,
        "duration_secs": model.duration_secs,
        "from_number": model.from_number,
        "to_number": model.to_number,
        "caller_name": model.caller_name,
        "agent_name": model.agent_name,
        "queue": model.queue,
        "sip_trunk_id": model.sip_trunk_id,
        "route_id": model.route_id,
        "hangup_reason": model.hangup_reason,
        "sip_status_code": model.sip_status_code,
        "has_transcript": model.has_transcript,
        "created_at": model.created_at,
        "updated_at": model.updated_at,
    })
}

async fn execute_tool(
    state: &ConsoleState,
    tenant_id: i64,
    name: &str,
    args: &Map<String, Value>,
) -> Result<Value, ToolError> {
    match name {
        "list_extensions" => {
            reject_unknown_args(args, &["limit", "status", "q"])?;
            let limit = parse_limit(args, DEFAULT_LIST_LIMIT)?;
            let status = optional_string_arg(args, "status")?;
            let query_text = optional_string_arg(args, "q")?;
            let mut query =
                ExtensionEntity::find().filter(ExtensionColumn::TenantId.eq(tenant_id));
            if let Some(status) = status {
                query = query.filter(ExtensionColumn::Status.eq(status));
            }
            if let Some(q) = query_text {
                query = query.filter(
                    Condition::any()
                        .add(ExtensionColumn::Extension.contains(&q))
                        .add(ExtensionColumn::DisplayName.contains(&q))
                        .add(ExtensionColumn::Email.contains(&q)),
                );
            }
            let rows = query
                .order_by_asc(ExtensionColumn::Extension)
                .limit(limit)
                .all(state.db())
                .await
                .map_err(|err| internal_db_error(name, err))?;
            Ok(json!({
                "extensions": rows.iter().map(extension_json).collect::<Vec<_>>()
            }))
        }
        "get_extension" => {
            reject_unknown_args(args, &["extension"])?;
            let extension = require_string_arg(args, "extension")?;
            let model = ExtensionEntity::find()
                .filter(ExtensionColumn::TenantId.eq(tenant_id))
                .filter(ExtensionColumn::Extension.eq(&extension))
                .one(state.db())
                .await
                .map_err(|err| internal_db_error(name, err))?
                .ok_or_else(|| {
                    ToolError::NotFound(format!("extension '{extension}' not found"))
                })?;
            Ok(json!({ "extension": extension_json(&model) }))
        }
        "list_sip_trunks" => {
            reject_unknown_args(args, &["limit", "status", "direction"])?;
            let limit = parse_limit(args, DEFAULT_LIST_LIMIT)?;
            let status = optional_string_arg(args, "status")?;
            let direction = optional_string_arg(args, "direction")?;
            let mut query = TrunkEntity::find().filter(TrunkColumn::TenantId.eq(tenant_id));
            if let Some(status) = status {
                let parsed = match status.as_str() {
                    "healthy" => crate::models::sip_trunk::SipTrunkStatus::Healthy,
                    "warning" => crate::models::sip_trunk::SipTrunkStatus::Warning,
                    "standby" => crate::models::sip_trunk::SipTrunkStatus::Standby,
                    "offline" => crate::models::sip_trunk::SipTrunkStatus::Offline,
                    _ => {
                        return Err(ToolError::BadRequest(
                            "status must be one of healthy, warning, standby, offline".into(),
                        ));
                    }
                };
                query = query.filter(TrunkColumn::Status.eq(parsed));
            }
            if let Some(direction) = direction {
                let parsed = match direction.as_str() {
                    "inbound" => crate::models::sip_trunk::SipTrunkDirection::Inbound,
                    "outbound" => crate::models::sip_trunk::SipTrunkDirection::Outbound,
                    "bidirectional" => crate::models::sip_trunk::SipTrunkDirection::Bidirectional,
                    _ => {
                        return Err(ToolError::BadRequest(
                            "direction must be one of inbound, outbound, bidirectional".into(),
                        ));
                    }
                };
                query = query.filter(TrunkColumn::Direction.eq(parsed));
            }
            let rows = query
                .order_by_asc(TrunkColumn::Name)
                .limit(limit)
                .all(state.db())
                .await
                .map_err(|err| internal_db_error(name, err))?;
            Ok(json!({
                "sip_trunks": rows.iter().map(trunk_json).collect::<Vec<_>>()
            }))
        }
        "list_routes" => {
            reject_unknown_args(args, &["limit", "direction"])?;
            let limit = parse_limit(args, DEFAULT_LIST_LIMIT)?;
            let direction = optional_string_arg(args, "direction")?;
            let mut query = RouteEntity::find().filter(RouteColumn::TenantId.eq(tenant_id));
            if let Some(direction) = direction {
                let parsed = match direction.as_str() {
                    "inbound" => crate::models::routing::RoutingDirection::Inbound,
                    "outbound" => crate::models::routing::RoutingDirection::Outbound,
                    _ => {
                        return Err(ToolError::BadRequest(
                            "direction must be one of inbound, outbound".into(),
                        ));
                    }
                };
                query = query.filter(RouteColumn::Direction.eq(parsed));
            }
            let rows = query
                .order_by_asc(RouteColumn::Priority)
                .order_by_asc(RouteColumn::Name)
                .limit(limit)
                .all(state.db())
                .await
                .map_err(|err| internal_db_error(name, err))?;
            Ok(json!({
                "routes": rows.iter().map(route_json).collect::<Vec<_>>()
            }))
        }
        "list_call_records" => {
            reject_unknown_args(
                args,
                &["limit", "direction", "status", "from_number", "to_number"],
            )?;
            let limit = parse_limit(args, DEFAULT_CDR_LIMIT)?;
            let direction = optional_string_arg(args, "direction")?;
            let status = optional_string_arg(args, "status")?;
            let from_number = optional_string_arg(args, "from_number")?;
            let to_number = optional_string_arg(args, "to_number")?;
            let mut query =
                CallRecordEntity::find().filter(CallRecordColumn::TenantId.eq(tenant_id));
            if let Some(direction) = direction {
                query = query.filter(CallRecordColumn::Direction.eq(direction));
            }
            if let Some(status) = status {
                query = query.filter(CallRecordColumn::Status.eq(status));
            }
            if let Some(from_number) = from_number {
                query = query.filter(CallRecordColumn::FromNumber.eq(from_number));
            }
            if let Some(to_number) = to_number {
                query = query.filter(CallRecordColumn::ToNumber.eq(to_number));
            }
            let rows = query
                .order_by_desc(CallRecordColumn::StartedAt)
                .order_by_desc(CallRecordColumn::Id)
                .limit(limit)
                .all(state.db())
                .await
                .map_err(|err| internal_db_error(name, err))?;
            Ok(json!({
                "call_records": rows.iter().map(call_record_json).collect::<Vec<_>>()
            }))
        }
        "get_compliance_policy" => {
            reject_unknown_args(args, &[])?;
            let policy = crate::compliance::load_tenant_policy(state.db(), tenant_id)
                .await
                .map_err(|err| {
                    warn!(tool = name, error = %err, "MCP tool database query failed");
                    ToolError::Internal("database query failed".to_string())
                })?
                .unwrap_or_else(|| crate::compliance::TenantCompliancePolicy {
                    tenant_id,
                    allowed_destination_countries: Vec::new(),
                    denied_destination_countries: Vec::new(),
                    denied_source_countries: Vec::new(),
                    retention_days: 0,
                    legal_hold: false,
                });
            Ok(json!({
                "tenant_id": policy.tenant_id,
                "allowed_destination_countries": policy.allowed_destination_countries,
                "denied_destination_countries": policy.denied_destination_countries,
                "denied_source_countries": policy.denied_source_countries,
                "retention_days": policy.retention_days,
                "legal_hold": policy.legal_hold,
            }))
        }
        other => Err(ToolError::BadRequest(format!("unknown tool: {other}"))),
    }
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
    use crate::console::handlers::test_helpers::{
        setup_state, setup_state_with_config, superuser, unprivileged_user, user_in_tenant,
    };
    use crate::models::compliance::ActiveModel as ComplianceActiveModel;
    use crate::models::extension::ActiveModel as ExtensionActiveModel;
    use crate::models::sip_trunk::ActiveModel as TrunkActiveModel;
    use axum::body::Body;
    use axum::http::Request;
    use sea_orm::ActiveModelTrait;
    use sea_orm::ActiveValue::Set;
    use std::collections::HashSet;
    use tower::ServiceExt;

    fn tool_call_body(id: u64, tool: &str, args: Value) -> Bytes {
        Bytes::from(
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            })
            .to_string(),
        )
    }

    async fn call_direct(
        state: &Arc<ConsoleState>,
        user: &crate::models::user::Model,
        body: Bytes,
    ) -> (StatusCode, Value) {
        let response = mcp_endpoint(State(state.clone()), AuthRequired(user.clone()), body).await;
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .must();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    #[tokio::test]
    async fn mcp_lists_only_permitted_tools_and_rejects_tenant_override() {
        let state = setup_state().await;
        let mut scoped = user_in_tenant(-42, 1, false);
        scoped.username = "mcp-reader".into();
        let mut perms = HashSet::new();
        perms.insert("extensions:read".to_string());
        state.register_api_token_permissions(scoped.id, perms);

        // tools/list only exposes the tools the principal can use.
        let body = Bytes::from(
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string(),
        );
        let (status, value) = call_direct(&state, &scoped, body).await;
        assert_eq!(status, StatusCode::OK);
        let names: Vec<&str> = value["result"]["tools"]
            .as_array()
            .must()
            .iter()
            .map(|tool| tool["name"].as_str().must())
            .collect();
        assert_eq!(names, vec!["list_extensions", "get_extension"]);

        // initialize / ping / notifications shape.
        let body = Bytes::from(
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "initialize",
                "params": { "protocolVersion": "2025-03-26" }
            })
            .to_string(),
        );
        let (status, value) = call_direct(&state, &scoped, body).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert_eq!(value["result"]["serverInfo"]["name"], "rustpbx-console");

        // Permitted tool works.
        let (status, value) = call_direct(
            &state,
            &scoped,
            tool_call_body(3, "list_extensions", json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["result"]["isError"], false);
        assert_eq!(value["result"]["structuredContent"]["extensions"], json!([]));

        // Tool outside the granted permission is denied with HTTP 403.
        let (status, _) = call_direct(
            &state,
            &scoped,
            tool_call_body(4, "list_call_records", json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // tenant_id is rejected instead of being honoured or ignored.
        let (status, value) = call_direct(
            &state,
            &scoped,
            tool_call_body(5, "list_extensions", json!({ "tenant_id": 2 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["error"]["code"], -32602);
        assert!(
            value["error"]["message"]
                .as_str()
                .must()
                .contains("tenant_id")
        );

        // Unknown arguments are rejected as tool errors.
        let (status, value) = call_direct(
            &state,
            &scoped,
            tool_call_body(6, "list_extensions", json!({ "bogus": 1 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["result"]["isError"], true);
        assert!(
            value["result"]["content"][0]["text"]
                .as_str()
                .must()
                .contains("unknown argument")
        );
    }

    #[tokio::test]
    async fn mcp_tools_are_tenant_scoped() {
        let state = setup_state().await;
        for (tenant_id, extension) in [(1, "1001"), (2, "2001")] {
            ExtensionActiveModel {
                tenant_id: Set(tenant_id),
                extension: Set(extension.into()),
                display_name: Set(Some(format!("tenant {tenant_id} ext"))),
                ..Default::default()
            }
            .insert(state.db())
            .await
            .must();
        }
        for (tenant_id, name) in [(1, "trunk-one"), (2, "trunk-two")] {
            TrunkActiveModel {
                tenant_id: Set(tenant_id),
                name: Set(name.into()),
                auth_username: Set(Some("secret-user".into())),
                auth_password: Set(Some("secret-pass".into())),
                ..Default::default()
            }
            .insert(state.db())
            .await
            .must();
        }
        ComplianceActiveModel {
            tenant_id: Set(2),
            allowed_destination_countries: Set("US,CA".into()),
            denied_destination_countries: Set(String::new()),
            denied_source_countries: Set(String::new()),
            retention_days: Set(30),
            legal_hold: Set(true),
            updated_at: Set(chrono::Utc::now()),
            updated_by: Set(Some("tester".into())),
            ..Default::default()
        }
        .insert(state.db())
        .await
        .must();

        // Tenant 1 principal sees only tenant 1 rows.
        let tenant1 = superuser();
        let (status, value) = call_direct(
            &state,
            &tenant1,
            tool_call_body(1, "list_extensions", json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let rows = value["result"]["structuredContent"]["extensions"]
            .as_array()
            .must();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["extension"], "1001");
        assert_eq!(rows[0]["tenant_id"], 1);

        let (status, value) = call_direct(
            &state,
            &tenant1,
            tool_call_body(2, "list_sip_trunks", json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let rows = value["result"]["structuredContent"]["sip_trunks"]
            .as_array()
            .must();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], "trunk-one");
        assert!(rows[0].get("auth_password").is_none());
        assert!(rows[0].get("auth_username").is_none());

        // Tenant 2's extension is not visible to tenant 1's get_extension.
        let (status, value) = call_direct(
            &state,
            &tenant1,
            tool_call_body(3, "get_extension", json!({ "extension": "2001" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["result"]["isError"], true);
        assert!(
            value["result"]["content"][0]["text"]
                .as_str()
                .must()
                .contains("not found")
        );

        // Tenant 2 principal sees only tenant 2 rows and its compliance policy.
        let tenant2 = user_in_tenant(2, 2, true);
        let (status, value) = call_direct(
            &state,
            &tenant2,
            tool_call_body(4, "list_extensions", json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let rows = value["result"]["structuredContent"]["extensions"]
            .as_array()
            .must();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["extension"], "2001");
        assert_eq!(rows[0]["tenant_id"], 2);

        let (status, value) = call_direct(
            &state,
            &tenant2,
            tool_call_body(5, "get_compliance_policy", json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let policy = &value["result"]["structuredContent"];
        assert_eq!(policy["tenant_id"], 2);
        assert_eq!(policy["allowed_destination_countries"], json!(["CA", "US"]));
        assert_eq!(policy["retention_days"], 30);
        assert_eq!(policy["legal_hold"], true);

        // Tenant 1 has no stored policy → default empty policy for tenant 1.
        let (status, value) = call_direct(
            &state,
            &tenant1,
            tool_call_body(6, "get_compliance_policy", json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let policy = &value["result"]["structuredContent"];
        assert_eq!(policy["tenant_id"], 1);
        assert_eq!(policy["allowed_destination_countries"], json!([]));
        assert_eq!(policy["legal_hold"], false);

        // Unprivileged principal (no roles, not superuser) gets 403.
        let unprivileged = unprivileged_user();
        let (status, _) = call_direct(
            &state,
            &unprivileged,
            tool_call_body(7, "list_extensions", json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn mcp_route_is_mounted_under_api_with_scoped_token() {
        let mut config = crate::config::ConsoleConfig::default();
        config.api_tokens = vec![crate::config::ApiTokenConfig {
            token: "mcp-scoped-token".into(),
            scopes: vec!["trunks:read".into()],
        }];
        let state = setup_state_with_config(config).await;
        TrunkActiveModel {
            tenant_id: Set(1),
            name: Set("platform-trunk".into()),
            auth_password: Set(Some("secret-pass".into())),
            ..Default::default()
        }
        .insert(state.db())
        .await
        .must();
        let app = crate::api::router(state.clone());
        let prefix = state.api_prefix().to_string();

        // Unauthenticated request is rejected by the API auth layer.
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("{prefix}/mcp"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })
                            .to_string(),
                    ))
                    .must(),
            )
            .await
            .must();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        // Scoped static token: tools/list exposes only trunks tools.
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("{prefix}/mcp"))
                    .header("authorization", "Bearer mcp-scoped-token")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })
                            .to_string(),
                    ))
                    .must(),
            )
            .await
            .must();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .must();
        let value: Value = serde_json::from_slice(&bytes).must();
        let names: Vec<&str> = value["result"]["tools"]
            .as_array()
            .must()
            .iter()
            .map(|tool| tool["name"].as_str().must())
            .collect();
        assert_eq!(names, vec!["list_sip_trunks"]);

        // Calling the permitted tool returns the tenant's trunk without secrets.
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("{prefix}/mcp"))
                    .header("authorization", "Bearer mcp-scoped-token")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "jsonrpc": "2.0",
                            "id": 3,
                            "method": "tools/call",
                            "params": { "name": "list_sip_trunks", "arguments": {} }
                        })
                        .to_string(),
                    ))
                    .must(),
            )
            .await
            .must();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .must();
        let value: Value = serde_json::from_slice(&bytes).must();
        assert_eq!(value["result"]["isError"], false);
        let rows = value["result"]["structuredContent"]["sip_trunks"]
            .as_array()
            .must();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], "platform-trunk");
        assert!(rows[0].get("auth_password").is_none());
    }
}
