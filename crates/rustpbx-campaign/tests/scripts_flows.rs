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
        name: format!("test-{tenant_id}"),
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
                "platform",
                1,
                vec![
                    "campaign:read",
                    "campaign:write",
                    "campaign:admin",
                    "tenant:read",
                    "tenant:write",
                    "token:read",
                    "token:write",
                    "audit:read",
                ],
            ),
            bootstrap("t2", 2, vec!["campaign:read", "campaign:write"]),
            bootstrap("t3", 3, vec!["campaign:read", "campaign:write"]),
        ],
        ..CampaignConfig::default()
    }
}

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("x-campaign-token", token);
    }
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let payload = body.map(|value| value.to_string()).unwrap_or_default();
    let request = builder.body(Body::from(payload)).must();

    let response = app.clone().oneshot(request).await.must();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .must();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).must()
    };
    (status, value)
}

/// Call an internal endpoint using the internal token header.
async fn call_internal(
    app: &Router,
    method: &str,
    uri: &str,
    internal_token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = internal_token {
        builder = builder.header("x-campaign-internal-token", token);
    }
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let payload = body.map(|value| value.to_string()).unwrap_or_default();
    let request = builder.body(Body::from(payload)).must();
    let response = app.clone().oneshot(request).await.must();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .must();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).must()
    };
    (status, value)
}

fn script_content() -> Value {
    json!({
        "schema": "script.v1",
        "language": "zh-CN",
        "sections": {
            "greeting": "您好，这里是{{company}}。",
            "qualification": ["请问是{{contact_name}}吗？"],
            "closing": "再见。"
        },
        "variables": ["company", "contact_name"]
    })
}

fn flow_content() -> Value {
    json!({
        "schema": "flow.v1",
        "engine": "realtime",
        "preset": "sales_realtime",
        "overrides": {},
        "instructions_template": "按话术完成开场与收尾。",
        "hangup_on_disconnect": true
    })
}

#[tokio::test]
async fn health_requires_internal_token_and_runs_migrations() {
    let app = router(test_config());

    let (status, _) = call(&app, "GET", "/internal/health", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let request = Request::builder()
        .uri("/internal/health")
        .header("x-campaign-internal-token", "internal")
        .body(Body::empty())
        .must();
    let response = app.clone().oneshot(request).await.must();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn tenant_id_in_request_body_is_rejected() {
    let app = router(test_config());
    let mut body = json!({
        "name": "带租户字段的话术",
        "content": script_content()
    });
    body.as_object_mut()
        .must()
        .insert("tenant_id".to_string(), json!(3));

    let (status, value) = call(&app, "POST", "/scripts", Some("t2"), Some(body)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value["error"]["code"], "bad_request");
}

#[tokio::test]
async fn another_tenant_cannot_read_script() {
    let app = router(test_config());
    let (status, created) = call(
        &app,
        "POST",
        "/scripts",
        Some("t2"),
        Some(json!({
            "name": "tenant2 话术",
            "content": script_content()
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_str().must();

    let (status, _) = call(&app, "GET", &format!("/scripts/{id}"), Some("t3"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, list) = call(&app, "GET", "/scripts", Some("t3"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.as_array().must().len(), 0);
}

#[tokio::test]
async fn fork_platform_script_copies_design_json() {
    let app = router(test_config());
    let (status, created) = call(
        &app,
        "POST",
        "/scripts",
        Some("platform"),
        Some(json!({
            "name": "平台模板话术",
            "description": "platform template",
            "content": script_content()
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let source_id = created["id"].as_str().must();

    let (status, fork) = call(
        &app,
        "POST",
        &format!("/scripts/{source_id}/fork"),
        Some("t2"),
        Some(json!({
            "source": "platform",
            "source_script_id": source_id,
            "name": "租户2副本"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let fork_id = fork["id"].as_str().must();

    let (status, detail) = call(
        &app,
        "GET",
        &format!("/scripts/{fork_id}"),
        Some("t2"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["script"]["tenant_id"], 2);
    assert_eq!(detail["versions"][0]["version"], 1);
    assert_eq!(detail["versions"][0]["source_tenant_id"], 1);
    assert_eq!(
        detail["versions"][0]["content_json"],
        script_content().to_string()
    );

    let (status, _) = call(
        &app,
        "GET",
        &format!("/scripts/{fork_id}"),
        Some("t3"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn flow_versions_increment() {
    let app = router(test_config());
    let (status, created) = call(
        &app,
        "POST",
        "/flows",
        Some("t2"),
        Some(json!({
            "name": "实时AI流程",
            "content": flow_content()
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_str().must();

    let (status, version) = call(
        &app,
        "POST",
        &format!("/flows/{id}/versions"),
        Some("t2"),
        Some(json!({ "content": flow_content() })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(version["version"], 2);

    let (status, versions) = call(
        &app,
        "GET",
        &format!("/flows/{id}/versions"),
        Some("t2"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(versions.as_array().must().len(), 2);
}

#[tokio::test]
async fn missing_and_wrong_business_token_are_unauthorized() {
    let app = router(test_config());
    // No token at all.
    let (status, _) = call(&app, "GET", "/scripts", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Unknown token.
    let (status, value) = call(&app, "GET", "/scripts", Some("not-a-token"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(value["error"]["code"], "unauthorized");
}

#[tokio::test]
async fn fork_platform_flow_copies_design_json_and_is_tenant_scoped() {
    let app = router(test_config());
    let (status, created) = call(
        &app,
        "POST",
        "/flows",
        Some("platform"),
        Some(json!({ "name": "flow platform template", "content": flow_content() })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let source_id = created["id"].as_str().must();

    let (status, fork) = call(
        &app,
        "POST",
        &format!("/flows/{source_id}/fork"),
        Some("t2"),
        Some(json!({
            "source": "platform",
            "source_flow_id": source_id,
            "name": "t2 flow copy"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let fork_id = fork["id"].as_str().must();

    let (status, detail) = call(&app, "GET", &format!("/flows/{fork_id}"), Some("t2"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["flow"]["tenant_id"], 2);
    assert_eq!(detail["versions"][0]["version"], 1);
    assert_eq!(detail["versions"][0]["source_tenant_id"], 1);

    // A different tenant cannot read the forked flow.
    let (status, _) = call(&app, "GET", &format!("/flows/{fork_id}"), Some("t3"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn failure_webhook_requires_internal_token_and_rejects_tenant_id() {
    let app = router(test_config());
    let body = json!({
        "call_id": "campaign-call-missing",
        "event_type": "call_failed",
        "external_id": "ext-1"
    });

    // No internal token -> 401.
    let (status, _) = call_internal(
        &app,
        "POST",
        "/internal/failure-webhook",
        None,
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Wrong internal token -> 401.
    let (status, _) = call_internal(
        &app,
        "POST",
        "/internal/failure-webhook",
        Some("wrong"),
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Unknown call id -> 404 (token valid, no tenant leakage).
    let (status, _) = call_internal(
        &app,
        "POST",
        "/internal/failure-webhook",
        Some("internal"),
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Body carrying tenant_id -> 400.
    let mut bad = body;
    bad.as_object_mut()
        .must()
        .insert("tenant_id".to_string(), json!(2));
    let (status, _) = call_internal(
        &app,
        "POST",
        "/internal/failure-webhook",
        Some("internal"),
        Some(bad),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn event_stream_requires_token_and_existing_campaign() {
    let app = router(test_config());
    // Missing token -> 401.
    let (status, _) = call(&app, "GET", "/campaigns/none/events/stream", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Valid token but unknown campaign -> 404.
    let (status, _) = call(
        &app,
        "GET",
        "/campaigns/none/events/stream",
        Some("t2"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn flow_simulate_and_rollback_keep_versions_immutable() {
    let app = router(test_config());
    let v1 = json!({
        "schema": "flow.v1",
        "engine": "realtime",
        "preset": "sales_realtime",
        "start": "greet",
        "nodes": [
            { "id": "greet", "prompt": "你好 {{name}}", "transitions": { "yes": "bye" } },
            { "id": "bye", "prompt": "再见", "end": true }
        ]
    });
    let v2 = json!({
        "schema": "flow.v1",
        "engine": "realtime",
        "preset": "sales_realtime",
        "start": "ask",
        "nodes": [
            { "id": "ask", "prompt": "请问需要什么", "next": "close" },
            { "id": "close", "prompt": "已记录", "end": true }
        ]
    });

    let (status, created) = call(
        &app,
        "POST",
        "/flows",
        Some("t2"),
        Some(json!({ "name": "可回滚流程", "content": v1 })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_str().must();

    // Simulate latest (v1) with template variables.
    let (status, simulated) = call(
        &app,
        "POST",
        &format!("/flows/{id}/simulate"),
        Some("t2"),
        Some(json!({ "vars": { "name": "张三" }, "intents": ["yes"] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(simulated["version"], 1);
    assert_eq!(simulated["visited"], json!(["greet", "bye"]));

    // Missing template variable is rejected.
    let (status, _) = call(
        &app,
        "POST",
        &format!("/flows/{id}/simulate"),
        Some("t2"),
        Some(json!({ "vars": {}, "intents": ["yes"] })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Publish v2, then simulate v2 without an explicit version.
    let (status, version) = call(
        &app,
        "POST",
        &format!("/flows/{id}/versions"),
        Some("t2"),
        Some(json!({ "content": v2 })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(version["version"], 2);
    let (status, simulated_v2) = call(
        &app,
        "POST",
        &format!("/flows/{id}/simulate"),
        Some("t2"),
        Some(json!({ "intents": ["continue"] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(simulated_v2["version"], 2);
    assert_eq!(simulated_v2["visited"], json!(["ask", "close"]));
    // Explicit older version is still simulatable.
    let (status, simulated_v1) = call(
        &app,
        "POST",
        &format!("/flows/{id}/simulate"),
        Some("t2"),
        Some(json!({
            "version": 1,
            "vars": { "name": "李四" },
            "intents": ["yes"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(simulated_v1["version"], 1);
    assert_eq!(simulated_v1["visited"], json!(["greet", "bye"]));

    // Rollback to v1 appends v3 with v1's content; history stays immutable.
    let (status, rolled) = call(
        &app,
        "POST",
        &format!("/flows/{id}/rollback"),
        Some("t2"),
        Some(json!({ "to_version": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(rolled["version"], 3);
    assert_eq!(rolled["rolled_back_to"], 1);

    let (status, detail) = call(&app, "GET", &format!("/flows/{id}"), Some("t2"), None).await;
    assert_eq!(status, StatusCode::OK);
    let versions = detail["versions"].as_array().must();
    assert_eq!(versions.len(), 3);
    let by_version = |wanted: i64| {
        versions
            .iter()
            .find(|entry| entry["version"] == wanted)
            .unwrap_or_else(|| panic!("missing version {wanted}"))
    };
    let parsed = |entry: &Value| -> Value {
        serde_json::from_str(entry["content_json"].as_str().must()).must()
    };
    assert_eq!(parsed(by_version(1)), v1);
    assert_eq!(parsed(by_version(2)), v2);
    assert_eq!(parsed(by_version(3)), v1);
    assert!(!by_version(3)["source_version_id"].is_null());

    let (status, after_rollback) = call(
        &app,
        "POST",
        &format!("/flows/{id}/simulate"),
        Some("t2"),
        Some(json!({ "vars": { "name": "王五" }, "intents": ["yes"] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after_rollback["version"], 3);
    assert_eq!(after_rollback["visited"], json!(["greet", "bye"]));

    // Validation and tenant isolation.
    let (status, _) = call(
        &app,
        "POST",
        &format!("/flows/{id}/rollback"),
        Some("t2"),
        Some(json!({ "to_version": 99 })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        "POST",
        &format!("/flows/{id}/rollback"),
        Some("t2"),
        Some(json!({ "to_version": 0 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &app,
        "POST",
        &format!("/flows/{id}/simulate"),
        Some("t3"),
        Some(json!({ "intents": [] })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        "POST",
        &format!("/flows/{id}/rollback"),
        Some("t3"),
        Some(json!({ "to_version": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        "POST",
        &format!("/flows/{id}/simulate"),
        Some("t2"),
        Some(json!({ "tenant_id": 3, "intents": [] })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = (year - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn utc_ms(year: i64, month: u32, day: u32, hour: i64, minute: i64) -> i64 {
    days_from_civil(year, month, day) * 86_400_000
        + hour * 3_600_000
        + minute * 60_000
}

#[tokio::test]
async fn schedule_flow_node_simulates_with_simulated_clock() {
    let app = router(test_config());
    let flow = json!({
        "schema": "flow.v1",
        "engine": "realtime",
        "preset": "sales_realtime",
        "start": "hours",
        "nodes": [
            {
                "id": "hours",
                "type": "schedule",
                "schedule": {
                    "utc_offset_minutes": 480,
                    "days_of_week": [1, 2, 3, 4, 5],
                    "open_windows": [{ "start_minute": 540, "end_minute": 1080 }],
                    "holidays": ["2026-12-25"]
                },
                "open_next": "open_stage",
                "closed_next": "closed_stage"
            },
            { "id": "open_stage", "prompt": "营业中", "end": true },
            { "id": "closed_stage", "prompt": "非营业时间", "end": true }
        ]
    });
    let (status, created) = call(
        &app,
        "POST",
        "/flows",
        Some("t2"),
        Some(json!({ "name": "营业时间路由", "content": flow })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_str().must();

    let (status, open) = call(
        &app,
        "POST",
        &format!("/flows/{id}/simulate"),
        Some("t2"),
        Some(json!({
            "intents": ["go"],
            "simulated_now_ms": utc_ms(2026, 12, 17, 2, 0)
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(open["visited"], json!(["hours", "open_stage"]));

    let (status, after_hours) = call(
        &app,
        "POST",
        &format!("/flows/{id}/simulate"),
        Some("t2"),
        Some(json!({
            "intents": ["go"],
            "simulated_now_ms": utc_ms(2026, 12, 17, 12, 0)
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after_hours["visited"], json!(["hours", "closed_stage"]));

    let (status, holiday) = call(
        &app,
        "POST",
        &format!("/flows/{id}/simulate"),
        Some("t2"),
        Some(json!({
            "intents": ["go"],
            "simulated_now_ms": utc_ms(2026, 12, 25, 2, 0)
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(holiday["visited"], json!(["hours", "closed_stage"]));

    let (status, _) = call(
        &app,
        "POST",
        &format!("/flows/{id}/simulate"),
        Some("t2"),
        Some(json!({ "intents": ["go"], "simulated_now_ms": -1 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let mut bad = flow.clone();
    bad["nodes"][0]["schedule"]["holidays"] = json!(["2026-02-31"]);
    let (status, _) = call(
        &app,
        "POST",
        "/flows",
        Some("t2"),
        Some(json!({ "name": "坏日程", "content": bad })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn telephony_flow_nodes_validate_and_simulate_via_api() {
    let app = router(test_config());
    let flow = json!({
        "schema": "flow.v1",
        "engine": "realtime",
        "preset": "sales_realtime",
        "start": "menu",
        "nodes": [
            {
                "id": "menu",
                "type": "ivr_menu",
                "ivr_menu": {
                    "prompt": "按1销售，按2留言",
                    "options": { "1": "queue", "2": "vm" },
                    "invalid_next": "menu",
                    "timeout_next": "vm"
                }
            },
            {
                "id": "queue",
                "type": "queue",
                "queue": { "name": "sales", "priority": 2, "max_wait_secs": 90 },
                "next": "ring"
            },
            {
                "id": "ring",
                "type": "ring_group",
                "ring_group": { "group": "sales-team", "members": ["1001", "1002"] },
                "next": "pick"
            },
            {
                "id": "pick",
                "type": "pickup",
                "pickup": { "group": "sales" },
                "next": "rec"
            },
            {
                "id": "rec",
                "type": "record",
                "record": { "format": "wav", "max_secs": 120, "beep": true },
                "next": "goto_end"
            },
            { "id": "goto_end", "type": "goto", "target": "hook" },
            {
                "id": "hook",
                "type": "webhook",
                "webhook": {
                    "integration": "crm-sync",
                    "on_success": "vm",
                    "on_failure": "park",
                    "payload_template": "{\"caller\":\"{{caller}}\"}"
                }
            },
            {
                "id": "vm",
                "type": "voicemail",
                "voicemail": { "mailbox": "sales-1001", "email_notify": true }
            },
            {
                "id": "park",
                "type": "park",
                "park": { "slot": "lot1", "timeout_secs": 60 }
            }
        ]
    });
    let (status, created) = call(
        &app,
        "POST",
        "/flows",
        Some("t2"),
        Some(json!({ "name": "电话节点流程", "content": flow })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = created["id"].as_str().must();

    let (status, simulated) = call(
        &app,
        "POST",
        &format!("/flows/{id}/simulate"),
        Some("t2"),
        Some(json!({
            "vars": { "caller": "13800000000" },
            "intents": ["1", "auto", "auto", "auto", "auto", "auto", "auto"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        simulated["visited"],
        json!(["menu", "queue", "ring", "pick", "rec", "goto_end", "hook", "vm"])
    );

    // Invalid DTMF stays on the menu; `*` has no option -> invalid_next keeps menu.
    let (status, invalid) = call(
        &app,
        "POST",
        &format!("/flows/{id}/simulate"),
        Some("t2"),
        Some(json!({
            "vars": { "caller": "13800000000" },
            "intents": ["9", "1", "auto"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(invalid["visited"], json!(["menu", "menu", "queue", "ring"]));

    // Webhook nodes reject raw URLs and credentials.
    let mut bad_flow = flow.clone();
    bad_flow["nodes"][6]["webhook"]["url"] = json!("https://example.invalid/hook");
    let (status, _) = call(
        &app,
        "POST",
        "/flows",
        Some("t2"),
        Some(json!({ "name": "坏回调", "content": bad_flow })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Includes a cross-tenant read denial check on the new flow.
    let (status, _) = call(
        &app,
        "POST",
        &format!("/flows/{id}/simulate"),
        Some("t3"),
        Some(json!({ "intents": [] })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
