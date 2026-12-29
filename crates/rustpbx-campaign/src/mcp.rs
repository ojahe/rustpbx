//! Organization-level MCP (Model Context Protocol) server for campaign
//! management.
//!
//! Exposed as a JSON-RPC 2.0 endpoint (`POST /mcp`) inside the protected
//! campaign router. Tenant identity always comes from the authenticated
//! database token attached by `authz_middleware`; `tenant_id` is rejected in
//! every tool's arguments. Each tool additionally enforces its own scope
//! (`campaign:read` for read-only tools, `campaign:write` for mutations)
//! because the HTTP method for all MCP calls is always `POST`.

use crate::{
    auth::AuthPrincipal,
    error::{ApiError, ApiResult},
    models::SimulateFlowRequest,
    repository as repo,
    service,
    state::CampaignState,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use rustpbx_authz as authz;
use serde_json::{Map, Value, json};

pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 2] = ["2024-11-05", "2025-03-26"];
const MAX_LIMIT: u64 = 200;
const DEFAULT_LIST_LIMIT: u64 = 100;
const DEFAULT_CALL_LIMIT: u64 = 50;

pub fn routes() -> Router<CampaignState> {
    Router::new().route("/mcp", post(mcp_endpoint))
}

struct ToolDef {
    name: &'static str,
    description: &'static str,
    scope: &'static str,
    input_schema: Value,
}

fn tool_definitions() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "list_campaigns",
            description: "List outbound campaigns for the authenticated tenant.",
            scope: authz::CAMPAIGN_READ,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "default": DEFAULT_LIST_LIMIT }
                }
            }),
        },
        ToolDef {
            name: "get_campaign",
            description: "Get a campaign together with its targets.",
            scope: authz::CAMPAIGN_READ,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["id"],
                "properties": { "id": { "type": "string" } }
            }),
        },
        ToolDef {
            name: "campaign_stats",
            description: "Get aggregate dialing statistics for a campaign.",
            scope: authz::CAMPAIGN_READ,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["id"],
                "properties": { "id": { "type": "string" } }
            }),
        },
        ToolDef {
            name: "list_calls",
            description: "List calls recorded for a campaign.",
            scope: authz::CAMPAIGN_READ,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["id"],
                "properties": {
                    "id": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "default": DEFAULT_CALL_LIMIT }
                }
            }),
        },
        ToolDef {
            name: "list_flows",
            description: "List flow designs for the authenticated tenant.",
            scope: authz::CAMPAIGN_READ,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
        },
        ToolDef {
            name: "simulate_flow",
            description: "Deterministically simulate a flow version's node path without mutating state.",
            scope: authz::CAMPAIGN_READ,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["flow_id"],
                "properties": {
                    "flow_id": { "type": "string" },
                    "version": { "type": "integer", "minimum": 1 },
                    "vars": { "type": "object" },
                    "intents": { "type": "array", "items": { "type": "string" } },
                    "simulated_now_ms": { "type": "integer", "minimum": 0 }
                }
            }),
        },
        ToolDef {
            name: "start_campaign",
            description: "Start (or resume) a campaign.",
            scope: authz::CAMPAIGN_WRITE,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["id"],
                "properties": { "id": { "type": "string" } }
            }),
        },
        ToolDef {
            name: "pause_campaign",
            description: "Pause a running campaign.",
            scope: authz::CAMPAIGN_WRITE,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["id"],
                "properties": { "id": { "type": "string" } }
            }),
        },
        ToolDef {
            name: "resume_campaign",
            description: "Resume a paused campaign.",
            scope: authz::CAMPAIGN_WRITE,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["id"],
                "properties": { "id": { "type": "string" } }
            }),
        },
        ToolDef {
            name: "cancel_campaign",
            description: "Cancel a campaign and stop its running loop.",
            scope: authz::CAMPAIGN_WRITE,
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["id"],
                "properties": { "id": { "type": "string" } }
            }),
        },
    ]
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
    State(state): State<CampaignState>,
    principal: AuthPrincipal,
    body: Bytes,
) -> ApiResult<Response> {
    let payload: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return Ok(rpc_error(Value::Null, -32700, "parse error")),
    };
    let Some(object) = payload.as_object() else {
        return Ok(rpc_error(
            Value::Null,
            -32600,
            "invalid request: batch requests are not supported",
        ));
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Ok(rpc_error(
            Value::Null,
            -32600,
            "invalid request: jsonrpc must be \"2.0\"",
        ));
    }
    let id = object.get("id").cloned();
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        return Ok(rpc_error(
            id.unwrap_or(Value::Null),
            -32600,
            "invalid request: method is required",
        ));
    };
    let params = match object.get("params") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => {
            return Ok(rpc_error(
                id.unwrap_or(Value::Null),
                -32602,
                "params must be an object",
            ));
        }
    };
    if method.starts_with("notifications/") {
        return Ok(StatusCode::ACCEPTED.into_response());
    }
    let Some(id) = id else {
        return Ok(StatusCode::ACCEPTED.into_response());
    };
    match method {
        "initialize" => {
            let protocol_version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .filter(|version| SUPPORTED_PROTOCOL_VERSIONS.contains(version))
                .unwrap_or(MCP_PROTOCOL_VERSION);
            Ok(rpc_result(
                id,
                json!({
                    "protocolVersion": protocol_version,
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "rustpbx-campaign",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ))
        }
        "ping" => Ok(rpc_result(id, json!({}))),
        "tools/list" => {
            let tools: Vec<Value> = tool_definitions()
                .into_iter()
                .filter(|tool| principal.0.has_scope(tool.scope))
                .map(|tool| {
                    json!({
                        "name": tool.name,
                        "description": tool.description,
                        "inputSchema": tool.input_schema
                    })
                })
                .collect();
            Ok(rpc_result(id, json!({ "tools": tools })))
        }
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Ok(rpc_error(id, -32602, "missing tool name"));
            };
            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(map)) => map.clone(),
                Some(_) => return Ok(rpc_error(id, -32602, "arguments must be an object")),
            };
            let Some(tool) = tool_definitions()
                .into_iter()
                .find(|tool| tool.name == name)
            else {
                return Ok(rpc_error(id, -32602, format!("unknown tool: {name}")));
            };
            if !principal.0.has_scope(tool.scope) {
                return Err(ApiError::Forbidden);
            }
            state.ensure_migrated().await?;
            let result = if arguments.contains_key("tenant_id") {
                Err(ApiError::BadRequest(
                    "tenant_id is not accepted; tenant is resolved from the authenticated token"
                        .to_string(),
                ))
            } else {
                execute_tool(&state, principal.tenant_id(), name, &arguments).await
            };
            Ok(match result {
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
                        "content": [{ "type": "text", "text": error.to_string() }],
                        "isError": true
                    }),
                ),
            })
        }
        other => Ok(rpc_error(id, -32601, format!("method not found: {other}"))),
    }
}

fn reject_unknown_args(args: &Map<String, Value>, allowed: &[&str]) -> ApiResult<()> {
    if let Some(key) = args.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(ApiError::BadRequest(format!(
            "unknown argument `{key}`"
        )));
    }
    Ok(())
}

fn require_id_arg(args: &Map<String, Value>) -> ApiResult<String> {
    match args.get("id").and_then(Value::as_str).map(str::trim) {
        Some(id) if !id.is_empty() => Ok(id.to_string()),
        _ => Err(ApiError::BadRequest("id is required".to_string())),
    }
}

fn parse_limit(args: &Map<String, Value>, default: u64) -> ApiResult<usize> {
    match args.get("limit") {
        None | Some(Value::Null) => Ok(default as usize),
        Some(value) => {
            let limit = value.as_u64().ok_or_else(|| {
                ApiError::BadRequest("limit must be a positive integer".to_string())
            })?;
            if !(1..=MAX_LIMIT).contains(&limit) {
                return Err(ApiError::BadRequest(format!(
                    "limit must be between 1 and {MAX_LIMIT}"
                )));
            }
            Ok(limit as usize)
        }
    }
}

async fn execute_tool(
    state: &CampaignState,
    tenant_id: i64,
    name: &str,
    args: &Map<String, Value>,
) -> ApiResult<Value> {
    match name {
        "list_campaigns" => {
            reject_unknown_args(args, &["limit"])?;
            let limit = parse_limit(args, DEFAULT_LIST_LIMIT)?;
            let mut campaigns = repo::list_campaigns(&state.pool, tenant_id).await?;
            campaigns.truncate(limit);
            Ok(json!({ "campaigns": campaigns }))
        }
        "get_campaign" => {
            reject_unknown_args(args, &["id"])?;
            let id = require_id_arg(args)?;
            let campaign = repo::get_campaign(&state.pool, tenant_id, &id)
                .await?
                .ok_or(ApiError::NotFound)?;
            let targets = repo::list_targets(&state.pool, tenant_id, &id).await?;
            Ok(json!({ "campaign": campaign, "targets": targets }))
        }
        "campaign_stats" => {
            reject_unknown_args(args, &["id"])?;
            let id = require_id_arg(args)?;
            repo::get_campaign(&state.pool, tenant_id, &id)
                .await?
                .ok_or(ApiError::NotFound)?;
            Ok(repo::campaign_stats(&state.pool, tenant_id, &id).await?)
        }
        "list_calls" => {
            reject_unknown_args(args, &["id", "limit"])?;
            let id = require_id_arg(args)?;
            let limit = parse_limit(args, DEFAULT_CALL_LIMIT)?;
            repo::get_campaign(&state.pool, tenant_id, &id)
                .await?
                .ok_or(ApiError::NotFound)?;
            let mut calls = repo::list_calls(&state.pool, tenant_id, &id).await?;
            calls.truncate(limit);
            Ok(json!({ "calls": calls }))
        }
        "list_flows" => {
            reject_unknown_args(args, &[])?;
            let flows = repo::list_flows(&state.pool, tenant_id).await?;
            Ok(json!({ "flows": flows }))
        }
        "simulate_flow" => {
            let mut rest = args.clone();
            let flow_id = rest
                .remove("flow_id")
                .and_then(|value| value.as_str().map(str::trim).map(str::to_string))
                .filter(|flow_id| !flow_id.is_empty())
                .ok_or_else(|| ApiError::BadRequest("flow_id is required".to_string()))?;
            let request: SimulateFlowRequest =
                serde_json::from_value(Value::Object(rest)).map_err(|error| {
                    ApiError::BadRequest(format!("invalid simulate_flow arguments: {error}"))
                })?;
            if let Some(version) = request.version
                && version <= 0
            {
                return Err(ApiError::BadRequest(
                    "version must be positive".to_string(),
                ));
            }
            if let Some(now) = request.simulated_now_ms
                && now < 0
            {
                return Err(ApiError::BadRequest(
                    "simulated_now_ms must not be negative".to_string(),
                ));
            }
            let version = match request.version {
                Some(version) => {
                    repo::get_flow_version(&state.pool, tenant_id, &flow_id, version).await?
                }
                None => repo::latest_flow_version(&state.pool, tenant_id, &flow_id).await?,
            }
            .ok_or(ApiError::NotFound)?;
            let visited = crate::compile::simulate_flow_at(
                &version.content_json,
                &request.vars,
                &request.intents,
                request.simulated_now_ms,
            )?;
            Ok(json!({
                "flow_id": flow_id,
                "version": version.version,
                "visited": visited
            }))
        }
        "start_campaign" => {
            reject_unknown_args(args, &["id"])?;
            let id = require_id_arg(args)?;
            service::start(state, tenant_id, &id).await?;
            Ok(json!({ "id": id, "status": "running" }))
        }
        "pause_campaign" => {
            reject_unknown_args(args, &["id"])?;
            let id = require_id_arg(args)?;
            service::pause(state, tenant_id, &id).await?;
            Ok(json!({ "id": id, "status": "paused" }))
        }
        "resume_campaign" => {
            reject_unknown_args(args, &["id"])?;
            let id = require_id_arg(args)?;
            service::start(state, tenant_id, &id).await?;
            Ok(json!({ "id": id, "status": "running" }))
        }
        "cancel_campaign" => {
            reject_unknown_args(args, &["id"])?;
            let id = require_id_arg(args)?;
            service::cancel(state, tenant_id, &id).await?;
            Ok(json!({ "id": id, "status": "cancelled" }))
        }
        other => Err(ApiError::BadRequest(format!("unknown tool: {other}"))),
    }
}
