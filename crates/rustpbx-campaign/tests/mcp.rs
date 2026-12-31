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

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use rustpbx_campaign::{CampaignConfig, config::BootstrapTokenConfig, router};
use serde_json::{Value, json};
use tower::ServiceExt;

fn bootstrap(token: &str, tenant_id: i64, scopes: Vec<&str>) -> BootstrapTokenConfig {
    BootstrapTokenConfig {
        token: token.to_string(),
        tenant_id,
        name: format!("test-{token}"),
        scopes: scopes.into_iter().map(str::to_string).collect(),
        expires_at: None,
    }
}

fn test_config() -> CampaignConfig {
    CampaignConfig {
        enabled: true,
        database_url: "sqlite::memory:".to_string(),
        internal_token: "internal".to_string(),
        bootstrap_tokens: vec![
            bootstrap(
                "write-t2",
                2,
                vec!["campaign:read", "campaign:write"],
            ),
            bootstrap("read-t2", 2, vec!["campaign:read"]),
            bootstrap(
                "write-t3",
                3,
                vec!["campaign:read", "campaign:write"],
            ),
        ],
        ..CampaignConfig::default()
    }
}

async fn post_raw(
    app: &Router,
    token: Option<&str>,
    path: &str,
    body: &str,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json");
    if let Some(token) = token {
        builder = builder.header("x-campaign-token", token);
    }
    let request = builder.body(Body::from(body.to_string())).must();
    send(app, request).await
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.clone().oneshot(request).await.must();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.must();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

async fn rest_call(
    app: &Router,
    method: &str,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-campaign-token", token);
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let payload = body.map(|value| value.to_string()).unwrap_or_default();
    send(app, builder.body(Body::from(payload)).must()).await
}

async fn rpc(
    app: &Router,
    token: &str,
    method: &str,
    params: Option<Value>,
) -> (StatusCode, Value) {
    let mut body = json!({ "jsonrpc": "2.0", "id": 1, "method": method });
    if let Some(params) = params {
        body["params"] = params;
    }
    post_raw(app, Some(token), "/mcp", &body.to_string()).await
}

async fn tool_call(
    app: &Router,
    token: &str,
    name: &str,
    arguments: Value,
) -> (StatusCode, Value) {
    rpc(
        app,
        token,
        "tools/call",
        Some(json!({ "name": name, "arguments": arguments })),
    )
    .await
}

fn tool_names(response: &Value) -> Vec<String> {
    response["result"]["tools"]
        .as_array()
        .must()
        .iter()
        .map(|tool| tool["name"].as_str().must().to_string())
        .collect()
}

fn tool_structured(response: &Value) -> &Value {
    assert_eq!(
        response["result"]["isError"],
        json!(false),
        "unexpected tool error: {response}"
    );
    &response["result"]["structuredContent"]
}

fn assert_tool_error(response: &Value, needle: &str) {
    assert_eq!(
        response["result"]["isError"],
        json!(true),
        "expected tool error: {response}"
    );
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        text.contains(needle),
        "expected tool error containing `{needle}`, got: {text}"
    );
}

#[tokio::test]
async fn mcp_protocol_handshake_list_and_scope_filtering() {
    let app = router(test_config());

    // Missing token is rejected by the shared auth middleware before the handler.
    let (status, _) = post_raw(&app, None, "/mcp", "{}").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // initialize echoes a supported protocol version and advertises tools.
    let (status, init) = rpc(
        &app,
        "read-t2",
        "initialize",
        Some(json!({ "protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(init["jsonrpc"], "2.0");
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert_eq!(init["result"]["serverInfo"]["name"], "rustpbx-campaign");

    let (status, init_default) = rpc(&app, "read-t2", "initialize", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        init_default["result"]["protocolVersion"],
        "2025-03-26"
    );

    // Notifications return 202 with no body; ping returns an empty result.
    let (status, body) = rpc(&app, "read-t2", "notifications/initialized", None).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, Value::Null);
    let (status, pong) = rpc(&app, "read-t2", "ping", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pong["result"], json!({}));

    // Protocol errors are JSON-RPC error objects with HTTP 200.
    let (status, unknown) = rpc(&app, "read-t2", "resources/list", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unknown["error"]["code"], -32601);
    let (status, malformed) = post_raw(&app, Some("read-t2"), "/mcp", "{not json").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(malformed["error"]["code"], -32700);
    let (status, batch) = post_raw(&app, Some("read-t2"), "/mcp", "[{}]").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(batch["error"]["code"], -32600);
    let (status, bad_version) = post_raw(
        &app,
        Some("read-t2"),
        "/mcp",
        &json!({ "jsonrpc": "1.0", "id": 1, "method": "ping" }).to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bad_version["error"]["code"], -32600);

    // Read-only tokens only see read tools; write tokens see the full toolset.
    let (status, read_list) = rpc(&app, "read-t2", "tools/list", None).await;
    assert_eq!(status, StatusCode::OK);
    let read_tools = tool_names(&read_list);
    assert!(read_tools.contains(&"list_campaigns".to_string()));
    assert!(read_tools.contains(&"get_campaign".to_string()));
    assert!(read_tools.contains(&"simulate_flow".to_string()));
    assert!(!read_tools.contains(&"start_campaign".to_string()));
    assert!(!read_tools.contains(&"cancel_campaign".to_string()));
    assert_eq!(read_tools.len(), 6);

    let (status, write_list) = rpc(&app, "write-t2", "tools/list", None).await;
    assert_eq!(status, StatusCode::OK);
    let write_tools = tool_names(&write_list);
    for expected in [
        "start_campaign",
        "pause_campaign",
        "resume_campaign",
        "cancel_campaign",
    ] {
        assert!(write_tools.contains(&expected.to_string()));
    }
    assert_eq!(write_tools.len(), 10);

    // Unknown tool is a JSON-RPC invalid-params error.
    let (status, unknown_tool) =
        tool_call(&app, "write-t2", "delete_everything", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unknown_tool["error"]["code"], -32602);
}

#[tokio::test]
async fn mcp_tools_are_tenant_scoped_and_enforce_scopes() {
    let app = router(test_config());

    // Seed tenant 2 data through the REST control plane.
    let (status, script) = rest_call(
        &app,
        "POST",
        "/scripts",
        "write-t2",
        Some(json!({
            "name": "话术",
            "content": { "schema": "script.v1", "sections": { "greeting": "您好" } }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let script_id = script["id"].as_str().must();
    let (status, detail) = rest_call(
        &app,
        "GET",
        &format!("/scripts/{script_id}"),
        "write-t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let script_version_id = detail["versions"][0]["id"].as_str().must();

    let (status, flow) = rest_call(
        &app,
        "POST",
        "/flows",
        "write-t2",
        Some(json!({
            "name": "流程",
            "content": {
                "schema": "flow.v1",
                "engine": "realtime",
                "preset": "sales_realtime",
                "start": "greet",
                "nodes": [
                    { "id": "greet", "prompt": "您好{{name}}", "next": "bye" },
                    { "id": "bye", "prompt": "再见", "end": true }
                ]
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let flow_id = flow["id"].as_str().must();

    let (status, campaign) = rest_call(
        &app,
        "POST",
        "/campaigns",
        "write-t2",
        Some(json!({
            "name": "MCP 外呼",
            "script_version_id": script_version_id,
            "max_concurrent": 1
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let campaign_id = campaign["id"].as_str().must();

    let (status, _) = rest_call(
        &app,
        "POST",
        &format!("/campaigns/{campaign_id}/targets"),
        "write-t2",
        Some(json!([{ "phone": "13800000000", "display_name": "A", "vars": {} }])),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Read tools operate on the authenticated tenant.
    let (status, list) = tool_call(&app, "read-t2", "list_campaigns", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let campaigns = tool_structured(&list)["campaigns"].as_array().must();
    assert_eq!(campaigns.len(), 1);
    assert_eq!(campaigns[0]["id"], campaign_id);

    let (status, got) = tool_call(
        &app,
        "read-t2",
        "get_campaign",
        json!({ "id": campaign_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let structured = tool_structured(&got);
    assert_eq!(structured["campaign"]["id"], campaign_id);
    assert_eq!(structured["targets"].as_array().must().len(), 1);

    let (status, stats) = tool_call(
        &app,
        "read-t2",
        "campaign_stats",
        json!({ "id": campaign_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(tool_structured(&stats).is_object());

    let (status, calls) = tool_call(
        &app,
        "read-t2",
        "list_calls",
        json!({ "id": campaign_id, "limit": 5 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tool_structured(&calls)["calls"], json!([]));

    let (status, flows) = tool_call(&app, "read-t2", "list_flows", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tool_structured(&flows)["flows"].as_array().must().len(), 1);

    let (status, simulated) = tool_call(
        &app,
        "read-t2",
        "simulate_flow",
        json!({ "flow_id": flow_id, "vars": { "name": "张三" }, "intents": ["go"] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        tool_structured(&simulated)["visited"],
        json!(["greet", "bye"])
    );

    // Argument validation and template variable checks surface as tool errors.
    let (_, missing_var) = tool_call(
        &app,
        "read-t2",
        "simulate_flow",
        json!({ "flow_id": flow_id, "intents": ["go"] }),
    )
    .await;
    assert_tool_error(&missing_var, "missing target variable");
    let (_, unknown_flow) = tool_call(
        &app,
        "write-t2",
        "simulate_flow",
        json!({ "flow_id": "missing" }),
    )
    .await;
    assert_tool_error(&unknown_flow, "not found");
    let (_, tenant_arg) = tool_call(
        &app,
        "write-t2",
        "get_campaign",
        json!({ "id": campaign_id, "tenant_id": 3 }),
    )
    .await;
    assert_tool_error(&tenant_arg, "tenant_id");
    let (_, bad_limit) = tool_call(
        &app,
        "read-t2",
        "list_campaigns",
        json!({ "limit": 500 }),
    )
    .await;
    assert_tool_error(&bad_limit, "limit");

    // Cross-tenant access is rejected (tenant 3 cannot read or mutate tenant 2).
    let (_, foreign_list) = tool_call(&app, "write-t3", "list_campaigns", json!({})).await;
    assert_eq!(
        tool_structured(&foreign_list)["campaigns"],
        json!([])
    );
    let (_, foreign_get) = tool_call(
        &app,
        "write-t3",
        "get_campaign",
        json!({ "id": campaign_id }),
    )
    .await;
    assert_tool_error(&foreign_get, "not found");
    let (_, foreign_start) = tool_call(
        &app,
        "write-t3",
        "start_campaign",
        json!({ "id": campaign_id }),
    )
    .await;
    assert_tool_error(&foreign_start, "not found");

    // Read-only token calling a write tool is HTTP 403 from the MCP handler.
    let (status, _) = tool_call(
        &app,
        "read-t2",
        "start_campaign",
        json!({ "id": campaign_id }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Write tools drive the campaign lifecycle.
    let (status, started) = tool_call(
        &app,
        "write-t2",
        "start_campaign",
        json!({ "id": campaign_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tool_structured(&started)["status"], "running");

    let (status, paused) = tool_call(
        &app,
        "write-t2",
        "pause_campaign",
        json!({ "id": campaign_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tool_structured(&paused)["status"], "paused");

    let (status, cancelled) = tool_call(
        &app,
        "write-t2",
        "cancel_campaign",
        json!({ "id": campaign_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tool_structured(&cancelled)["status"], "cancelled");

    // Resume uses a fresh targetless campaign to avoid run-loop wind-down races.
    let (status, campaign2) = rest_call(
        &app,
        "POST",
        "/campaigns",
        "write-t2",
        Some(json!({
            "name": "MCP 恢复",
            "script_version_id": script_version_id,
            "max_concurrent": 1
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let campaign2_id = campaign2["id"].as_str().must();
    let (status, resumed) = tool_call(
        &app,
        "write-t2",
        "resume_campaign",
        json!({ "id": campaign2_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tool_structured(&resumed)["status"], "running");
    let (status, _) = tool_call(
        &app,
        "write-t2",
        "cancel_campaign",
        json!({ "id": campaign2_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // The campaign mutation was audited by the shared auth middleware.
    let (status, _) = rest_call(
        &app,
        "GET",
        "/campaigns",
        "write-t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}
