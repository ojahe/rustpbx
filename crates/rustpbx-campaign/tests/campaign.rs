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
use rustpbx_campaign::{CampaignConfig, compile::compile, config::BootstrapTokenConfig, router};
use serde_json::{Value, json};
use tower::ServiceExt;

fn bootstrap(token: &str, tenant_id: i64) -> BootstrapTokenConfig {
    BootstrapTokenConfig {
        token: token.to_string(),
        tenant_id,
        name: format!("test-{tenant_id}"),
        scopes: vec!["campaign:read".to_string(), "campaign:write".to_string()],
        expires_at: None,
    }
}

fn test_config() -> CampaignConfig {
    CampaignConfig {
        enabled: true,
        database_url: "sqlite::memory:".to_string(),
        internal_token: "internal".to_string(),
        bootstrap_tokens: vec![bootstrap("t2", 2), bootstrap("t3", 3)],
        ..CampaignConfig::default()
    }
}

async fn call(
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
    let request = builder.body(Body::from(payload)).must();
    let response = app.clone().oneshot(request).await.must();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.must();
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
        "sections": {
            "greeting": "您好，{{company}}",
            "qualification": ["是{{contact}}吗？"]
        }
    })
}

fn flow_content() -> Value {
    json!({
        "schema": "flow.v1",
        "engine": "realtime",
        "preset": "sales_realtime",
        "overrides": { "voice": "alloy" },
        "instructions_template": "请联系{{contact}}，公司{{company}}。"
    })
}

#[test]
fn compiler_renders_variables_and_blocks_missing_ones() {
    let app_params = compile(
        &script_content().to_string(),
        &flow_content().to_string(),
        &json!({ "company": "示例科技", "contact": "张三" }),
    )
    .must();
    let instructions = app_params["instructions"].as_str().must();
    assert!(instructions.contains("示例科技"));
    assert!(instructions.contains("张三"));
    assert_eq!(app_params["preset"], "sales_realtime");
    assert_eq!(app_params["voice"], "alloy");
    assert!(
        app_params
            .as_object()
            .must()
            .values()
            .all(Value::is_string),
        "realtime app params must all be strings"
    );

    let error = compile(
        &script_content().to_string(),
        &flow_content().to_string(),
        &json!({ "company": "示例科技" }),
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("missing target variable: contact")
    );
}

#[test]
fn compiler_rejects_unsupported_engine() {
    let mut flow = flow_content();
    flow.as_object_mut()
        .must()
        .insert("engine".to_string(), json!("ivr"));
    let error = compile(
        &script_content().to_string(),
        &flow.to_string(),
        &json!({ "company": "示例科技", "contact": "张三" }),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("unsupported flow engine"),
        "unexpected error: {error}"
    );

    let mut missing = flow_content();
    missing.as_object_mut().must().remove("engine");
    let error = compile(
        &script_content().to_string(),
        &missing.to_string(),
        &json!({ "company": "示例科技", "contact": "张三" }),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("engine is missing"),
        "flow without engine must be rejected, got: {error}"
    );
}

#[tokio::test]
async fn campaign_targets_are_tenant_scoped() {
    let app = router(test_config());
    let (status, script) = call(
        &app,
        "POST",
        "/scripts",
        "t2",
        Some(json!({ "name": "话术", "content": script_content() })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let script_version_id = script["id"].as_str().must();

    let (status, detail) = call(
        &app,
        "GET",
        &format!("/scripts/{script_version_id}"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let version_id = detail["versions"][0]["id"].as_str().must();

    let (status, campaign) = call(
        &app,
        "POST",
        "/campaigns",
        "t2",
        Some(json!({
            "name": "首轮外呼",
            "script_version_id": version_id,
            "max_concurrent": 2
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let campaign_id = campaign["id"].as_str().must();

    let (status, imported) = call(
        &app,
        "POST",
        &format!("/campaigns/{campaign_id}/targets"),
        "t2",
        Some(json!([
            {
                "phone": "13800000000",
                "display_name": "测试A",
                "vars": { "company": "示例科技", "contact": "张三" }
            },
            {
                "phone": "13800000000",
                "display_name": "重复号码",
                "vars": {}
            }
        ])),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(imported["inserted"], 1);

    let (status, targets) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/targets"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(targets.as_array().must().len(), 1);

    let (status, _) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}"),
        "t3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn campaign_rejects_foreign_script_version() {
    let app = router(test_config());
    let (status, script) = call(
        &app,
        "POST",
        "/scripts",
        "t3",
        Some(json!({ "name": "租户3话术", "content": script_content() })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let script_id = script["id"].as_str().must();

    let (status, detail) = call(&app, "GET", &format!("/scripts/{script_id}"), "t3", None).await;
    assert_eq!(status, StatusCode::OK);
    let version_id = detail["versions"][0]["id"].as_str().must();

    let (status, _) = call(
        &app,
        "POST",
        "/campaigns",
        "t2",
        Some(json!({
            "name": "跨租户任务",
            "script_version_id": version_id
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn dnc_api_and_runtime_policy_fields() {
    let app = router(test_config());
    let (status, script) = call(
        &app,
        "POST",
        "/scripts",
        "t2",
        Some(json!({ "name": "话术", "content": script_content() })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let script_version_id = script["id"].as_str().must();
    let (_, detail) = call(
        &app,
        "GET",
        &format!("/scripts/{script_version_id}"),
        "t2",
        None,
    )
    .await;
    let version_id = detail["versions"][0]["id"].as_str().must();

    // Campaign accepts the runtime policy fields and rejects bad windows.
    let (status, campaign) = call(
        &app,
        "POST",
        "/campaigns",
        "t2",
        Some(json!({
            "name": "政策任务",
            "script_version_id": version_id,
            "max_attempts": 3,
            "retry_delay_secs": 120,
            "call_window": { "utc_offset_minutes": 480, "start_minute": 540, "end_minute": 1260 },
            "consent_notice": "本通话可能被录音",
            "max_calls_per_minute": 30,
            "contact_cooldown_secs": 3600,
            "retention_days": 30,
            "variant_b": { "script_version_id": version_id, "weight": 50 }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let campaign_id = campaign["id"].as_str().must();

    let (status, _) = call(
        &app,
        "POST",
        "/campaigns",
        "t2",
        Some(json!({
            "name": "坏权重",
            "script_version_id": version_id,
            "variant_b": { "script_version_id": version_id, "weight": 100 }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = call(
        &app,
        "POST",
        "/campaigns",
        "t2",
        Some(json!({
            "name": "坏窗口",
            "script_version_id": version_id,
            "call_window": { "utc_offset_minutes": 480, "start_minute": 540, "end_minute": 540 }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (_, detail) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}"),
        "t2",
        None,
    )
    .await;
    assert_eq!(detail["campaign"]["max_attempts"], 3);
    assert_eq!(detail["campaign"]["retry_delay_secs"], 120);
    assert_eq!(detail["campaign"]["consent_notice"], "本通话可能被录音");
    assert!(detail["campaign"]["call_window_json"].is_string());
    assert_eq!(detail["campaign"]["max_calls_per_minute"], 30);
    assert_eq!(detail["campaign"]["contact_cooldown_secs"], 3600);
    assert_eq!(detail["campaign"]["retention_days"], 30);
    assert_eq!(detail["campaign"]["variant_b_weight"], 50);

    // DNC list is tenant scoped.
    let (status, _) = call(
        &app,
        "POST",
        "/dnc",
        "t2",
        Some(json!({ "phone": "13800000000", "reason": "客户要求" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, list) = call(&app, "GET", "/dnc", "t2", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.as_array().must().len(), 1);
    let (status, other) = call(&app, "GET", "/dnc", "t3", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(other.as_array().must().is_empty());
    let (status, _) = call(&app, "DELETE", "/dnc/13800000000", "t2", None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "DELETE", "/dnc/13800000000", "t2", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, stats) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/stats"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stats["total_targets"], 0);
    assert_eq!(stats["answer_rate"], 0.0);
    let (status, _) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/stats"),
        "t3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn csv_import_timeseries_and_contact_deletion() {
    let app = router(test_config());
    let (status, script) = call(
        &app,
        "POST",
        "/scripts",
        "t2",
        Some(json!({ "name": "话术", "content": script_content() })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let script_id = script["id"].as_str().must();
    let (_, detail) = call(&app, "GET", &format!("/scripts/{script_id}"), "t2", None).await;
    let version_id = detail["versions"][0]["id"].as_str().must();
    let (status, campaign) = call(
        &app,
        "POST",
        "/campaigns",
        "t2",
        Some(json!({ "name": "CSV 任务", "script_version_id": version_id })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let campaign_id = campaign["id"].as_str().must();

    let csv = "phone,display_name,company\n\
               +86 138-0000-0000,张三,示例科技\n\
               bad,跳过,-\n\
               \"13800000001\",李四,\"示例,科技\"\n";
    let request = Request::builder()
        .method("POST")
        .uri(format!("/campaigns/{campaign_id}/targets/csv"))
        .header("x-campaign-token", "t2")
        .header("content-type", "text/csv")
        .body(Body::from(csv))
        .must();
    let response = app.clone().oneshot(request).await.must();
    assert_eq!(response.status(), StatusCode::CREATED);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.must();
    let body: Value = serde_json::from_slice(&bytes).must();
    assert_eq!(body["inserted"], 2);
    assert_eq!(body["skipped"], 1);

    let (status, targets) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/targets"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let targets = targets.as_array().must();
    assert_eq!(targets.len(), 2);
    let first = targets
        .iter()
        .find(|t| t["phone"] == "+8613800000000")
        .must();
    assert_eq!(first["vars_json"], r#"{"company":"示例科技"}"#);
    let second = targets
        .iter()
        .find(|t| t["phone"] == "13800000001")
        .must();
    assert_eq!(second["vars_json"], r#"{"company":"示例,科技"}"#);

    let (status, series) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/timeseries?bucket_secs=3600"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(series["points"].is_array());

    let (status, _) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/timeseries?bucket_secs=0"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, removed) = call(
        &app,
        "DELETE",
        &format!("/campaigns/{campaign_id}/targets/%2B8613800000000"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(removed["targets_deleted"], 1);

    let (_, targets) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/targets"),
        "t2",
        None,
    )
    .await;
    assert_eq!(targets.as_array().must().len(), 1);
}

#[tokio::test]
async fn predictive_pacing_frequency_alerts_and_compliance_endpoints() {
    let app = router(test_config());
    let (status, script) = call(
        &app,
        "POST",
        "/scripts",
        "t2",
        Some(json!({ "name": "话术", "content": script_content() })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let script_id = script["id"].as_str().must();
    let (_, detail) = call(&app, "GET", &format!("/scripts/{script_id}"), "t2", None).await;
    let version_id = detail["versions"][0]["id"].as_str().must();

    let (status, campaign) = call(
        &app,
        "POST",
        "/campaigns",
        "t2",
        Some(json!({
            "name": "预测式任务",
            "script_version_id": version_id,
            "max_concurrent": 4,
            "dial_mode": "predictive",
            "predictive_max_factor": 3,
            "pacing_window_secs": 60,
            "abandon_window_secs": 120,
            "max_abandon_rate_pct": 2,
            "amd_enabled": true,
            "voicemail_drop": "请在此留言",
            "summary_enabled": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let campaign_id = campaign["id"].as_str().must();

    let (_, detail) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}"),
        "t2",
        None,
    )
    .await;
    assert_eq!(detail["campaign"]["dial_mode"], "predictive");
    assert_eq!(detail["campaign"]["predictive_max_factor"], 3);
    assert_eq!(detail["campaign"]["pacing_window_secs"], 60);
    assert_eq!(detail["campaign"]["abandon_window_secs"], 120);
    assert_eq!(detail["campaign"]["max_abandon_rate_pct"], 2);
    assert_eq!(detail["campaign"]["amd_enabled"], 1);
    assert_eq!(detail["campaign"]["voicemail_drop"], "请在此留言");
    assert_eq!(detail["campaign"]["summary_enabled"], 1);

    for bad in [
        json!({ "name": "x", "script_version_id": version_id, "dial_mode": "turbo" }),
        json!({ "name": "x", "script_version_id": version_id, "predictive_max_factor": 9 }),
        json!({ "name": "x", "script_version_id": version_id, "max_abandon_rate_pct": 101 }),
        json!({ "name": "x", "script_version_id": version_id, "pacing_window_secs": 0 }),
    ] {
        let (status, _) = call(&app, "POST", "/campaigns", "t2", Some(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    let (status, pacing) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/pacing"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pacing["dial_mode"], "predictive");
    assert_eq!(pacing["effective_concurrency"], 4);
    assert_eq!(pacing["abandon_guard_active"], false);
    assert!(pacing["recent_pacing_events"].is_array());

    let (status, frequency) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/frequency"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(frequency["deferred_count"], 0);
    assert!(frequency["deferred_targets"].is_array());

    let (status, alerts) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/alerts"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(alerts["alerts"].as_array().must().is_empty());

    let (status, summaries) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/summaries"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(summaries.as_array().must().is_empty());

    let (status, exported) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/export"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(exported["campaign_id"], campaign_id);
    assert!(exported["targets"].is_array());
    assert!(exported["calls"].is_array());
    assert!(exported["events"].is_array());
    assert!(exported["summaries"].is_array());

    let (status, deleted) = call(
        &app,
        "DELETE",
        &format!("/campaigns/{campaign_id}/data?from=1&to=2"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["calls_deleted"], 0);
    assert_eq!(deleted["events_deleted"], 0);

    let (status, _) = call(
        &app,
        "DELETE",
        &format!("/campaigns/{campaign_id}/data?from=5&to=5"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/calls/missing/summary"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        "POST",
        &format!("/campaigns/{campaign_id}/calls/missing/amd"),
        "t2",
        Some(json!({ "result": "machine" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Another tenant cannot read these endpoints.
    let (status, _) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/pacing"),
        "t3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/export"),
        "t3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn spawn_fake_ftp(csv: &'static str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.must();
    let addr = listener.local_addr().must();
    let data_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.must();
    let data_addr = data_listener.local_addr().must();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.must();
        let (read_half, mut writer) = stream.into_split();
        let mut reader = tokio::io::BufReader::new(read_half);
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        writer.write_all(b"220 ready\r\n").await.must();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).await.must() == 0 {
                break;
            }
            let command = line.trim().to_ascii_uppercase();
            if command.starts_with("USER") || command.starts_with("PASS") {
                writer.write_all(b"230 ok\r\n").await.must();
            } else if command.starts_with("TYPE") {
                writer.write_all(b"200 ok\r\n").await.must();
            } else if command.starts_with("PASV") {
                let octets: Vec<&str> = "127.0.0.1".split('.').collect();
                let port = data_addr.port();
                let response = format!(
                    "227 Entering Passive Mode ({},{},{},{},{},{}).\r\n",
                    octets[0],
                    octets[1],
                    octets[2],
                    octets[3],
                    port / 256,
                    port % 256
                );
                writer.write_all(response.as_bytes()).await.must();
            } else if command.starts_with("RETR") {
                writer.write_all(b"150 opening\r\n").await.must();
                let (mut data_stream, _) = data_listener.accept().await.must();
                data_stream.write_all(csv.as_bytes()).await.must();
                data_stream.shutdown().await.ok();
                writer.write_all(b"226 done\r\n").await.must();
            } else if command.starts_with("QUIT") {
                writer.write_all(b"221 bye\r\n").await.must();
                break;
            } else {
                writer.write_all(b"200 ok\r\n").await.must();
            }
        }
    });
    format!("ftp://127.0.0.1:{}/list.csv", addr.port())
}

#[tokio::test]
async fn ftp_imports_csv_from_server() {
    let app = router(test_config());
    let (status, script) = call(
        &app,
        "POST",
        "/scripts",
        "t2",
        Some(json!({ "name": "话术", "content": script_content() })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let script_id = script["id"].as_str().must();
    let (_, detail) = call(&app, "GET", &format!("/scripts/{script_id}"), "t2", None).await;
    let version_id = detail["versions"][0]["id"].as_str().must();
    let (status, campaign) = call(
        &app,
        "POST",
        "/campaigns",
        "t2",
        Some(json!({ "name": "FTP 导入", "script_version_id": version_id })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let campaign_id = campaign["id"].as_str().must();

    let url =
        spawn_fake_ftp("phone,display_name,company\n+86 139-0000-0000,王五,示例科技\nbad,无效,-\n")
            .await;
    let (status, result) = call(
        &app,
        "POST",
        &format!("/campaigns/{campaign_id}/targets/ftp"),
        "t2",
        Some(json!({ "url": url, "timeout_secs": 5 })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body: {result}");
    assert_eq!(result["inserted"], 1);
    assert_eq!(result["skipped"], 1);
    assert_eq!(result["source"], "ftp");

    let (status, targets) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/targets"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(targets.as_array().must().len(), 1);
    assert_eq!(targets[0]["phone"], "+8613900000000");
    assert_eq!(targets[0]["vars_json"], r#"{"company":"示例科技"}"#);

    let (status, _) = call(
        &app,
        "POST",
        &format!("/campaigns/{campaign_id}/targets/ftp"),
        "t2",
        Some(json!({ "url": "http://127.0.0.1/list.csv" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn node_flow_compiles_validates_and_simulates() {
    let flow = json!({
        "schema": "flow.v1",
        "engine": "realtime",
        "preset": "sales_realtime",
        "start": "greet",
        "nodes": [
            {
                "id": "greet",
                "prompt": "向 {{contact}} 问好并确认身份",
                "transitions": { "pricing": "quote", "rejected": "bye" }
            },
            {
                "id": "quote",
                "prompt": "介绍 {{company}} 的价格方案",
                "next": "bye"
            },
            { "id": "bye", "prompt": "致谢并结束通话", "end": true }
        ],
        "global_exit": {
            "prompt": "客户明确拒绝时立即致歉并结束",
            "on_intent": { "rejected": "好的，不打扰您了" }
        }
    });
    rustpbx_campaign::models::validate_flow_content(&flow).must();
    let app_params = compile(
        &script_content().to_string(),
        &flow.to_string(),
        &json!({ "company": "示例科技", "contact": "张三" }),
    )
    .must();
    let instructions = app_params["instructions"].as_str().must();
    assert!(instructions.contains("节点 `greet`"));
    assert!(instructions.contains("向 张三 问好"));
    assert!(instructions.contains("识别到意图 `pricing` 时进入节点 `quote`"));
    assert!(instructions.contains("全局退出"));
    assert!(instructions.contains("好的，不打扰您了"));

    let simulated = rustpbx_campaign::compile::simulate_flow(
        &flow.to_string(),
        &json!({ "contact": "张三", "company": "示例科技" }),
        &["pricing".to_string()],
    )
    .must();
    assert_eq!(simulated, vec!["greet", "quote"]);
    let follow_next = rustpbx_campaign::compile::simulate_flow(
        &flow.to_string(),
        &json!({ "contact": "张三", "company": "示例科技" }),
        &["pricing".to_string(), "anything".to_string()],
    )
    .must();
    assert_eq!(follow_next, vec!["greet", "quote", "bye"]);
    let exited = rustpbx_campaign::compile::simulate_flow(
        &flow.to_string(),
        &json!({ "contact": "张三", "company": "示例科技" }),
        &["pricing".to_string(), "rejected".to_string()],
    )
    .must();
    assert_eq!(exited, vec!["greet", "quote", "global_exit"]);

    let mut bad = flow.clone();
    bad["nodes"][0]["transitions"]["pricing"] = json!("missing-node");
    assert!(rustpbx_campaign::models::validate_flow_content(&bad).is_err());

    let handoff_flow = json!({
        "schema": "flow.v1",
        "engine": "realtime",
        "preset": "sales_realtime",
        "start": "greet",
        "nodes": [
            { "id": "greet", "prompt": "确认客户意图", "transitions": { "transfer_agent": "transfer" } },
            {
                "id": "transfer",
                "type": "handoff",
                "target": "sales-desk",
                "message": "正在为您转接销售坐席",
                "end": true
            }
        ]
    });
    rustpbx_campaign::models::validate_flow_content(&handoff_flow).must();
    let handoff_params = compile(
        &script_content().to_string(),
        &handoff_flow.to_string(),
        &json!({ "company": "示例科技", "contact": "张三" }),
    )
    .must();
    let handoff_instructions = handoff_params["instructions"].as_str().must();
    assert!(handoff_instructions.contains("转人工"));
    assert!(handoff_instructions.contains("sales-desk"));
    assert!(handoff_instructions.contains("正在为您转接销售坐席"));
    let handoff_path = rustpbx_campaign::compile::simulate_flow(
        &handoff_flow.to_string(),
        &json!({}),
        &["transfer_agent".to_string(), "anything".to_string()],
    )
    .must();
    assert_eq!(handoff_path, vec!["greet", "transfer", "handoff:sales-desk"]);

    let mut bad_handoff = handoff_flow.clone();
    bad_handoff["nodes"][1].as_object_mut().must().remove("target");
    assert!(rustpbx_campaign::models::validate_flow_content(&bad_handoff).is_err());

    let app = router(test_config());
    let (status, _) = call(
        &app,
        "POST",
        "/flows",
        "t2",
        Some(json!({ "name": "坏节点流", "content": bad })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &app,
        "POST",
        "/flows",
        "t2",
        Some(json!({ "name": "节点流", "content": flow })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test]
async fn dial_modes_require_enablement_and_preview_uses_manual_dial_state() {
    // Default config only enables progressive/predictive.
    let app = router(test_config());
    let (status, script) = call(
        &app,
        "POST",
        "/scripts",
        "t2",
        Some(json!({ "name": "话术", "content": script_content() })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let script_id = script["id"].as_str().must();
    let (_, detail) = call(&app, "GET", &format!("/scripts/{script_id}"), "t2", None).await;
    let version_id = detail["versions"][0]["id"].as_str().must();
    for mode in ["preview", "power", "agentless"] {
        let (status, body) = call(
            &app,
            "POST",
            "/campaigns",
            "t2",
            Some(json!({
                "name": format!("禁用模式 {mode}"),
                "script_version_id": version_id,
                "dial_mode": mode,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "mode {mode} must be rejected");
        assert!(
            body.to_string().contains("is not enabled"),
            "unexpected body for {mode}: {body}"
        );
    }

    // Enable every mode and verify each state machine's pacing decision.
    let mut config = test_config();
    config.enabled_dial_modes = rustpbx_campaign::models::DialMode::ALL
        .into_iter()
        .map(|mode| mode.as_str().to_string())
        .collect();
    let app = router(config);
    let (status, script) = call(
        &app,
        "POST",
        "/scripts",
        "t2",
        Some(json!({ "name": "话术", "content": script_content() })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let script_id = script["id"].as_str().must();
    let (_, detail) = call(&app, "GET", &format!("/scripts/{script_id}"), "t2", None).await;
    let version_id = detail["versions"][0]["id"].as_str().must();

    let mut campaign_ids = std::collections::HashMap::new();
    for mode in ["preview", "power", "agentless", "progressive", "predictive"] {
        let (status, campaign) = call(
            &app,
            "POST",
            "/campaigns",
            "t2",
            Some(json!({
                "name": format!("模式 {mode}"),
                "script_version_id": version_id,
                "dial_mode": mode,
                "max_concurrent": 2,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "mode {mode} must be accepted");
        let campaign_id = campaign["id"].as_str().must().to_string();
        let (status, detail) = call(
            &app,
            "GET",
            &format!("/campaigns/{campaign_id}"),
            "t2",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["campaign"]["dial_mode"], mode);
        campaign_ids.insert(mode, campaign_id);
    }

    let (status, pacing) = call(
        &app,
        "GET",
        &format!("/campaigns/{}/pacing", campaign_ids["preview"]),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pacing["auto_dial"], false);
    assert_eq!(pacing["effective_concurrency"], 0);

    for mode in ["power", "agentless", "progressive", "predictive"] {
        let (status, pacing) = call(
            &app,
            "GET",
            &format!("/campaigns/{}/pacing", campaign_ids[mode]),
            "t2",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(pacing["auto_dial"], true, "mode {mode} auto-dials");
        assert_eq!(
            pacing["effective_concurrency"], 2,
            "mode {mode} keeps fixed concurrency without live history"
        );
    }

    // Preview state machine: the run loop does not auto-claim targets; an
    // agent dials a specific pending target through the manual dial endpoint.
    let preview_id = &campaign_ids["preview"];
    let csv = "phone,display_name\n+86 138 0000 0009,预览客户\n";
    let request = Request::builder()
        .method("POST")
        .uri(format!("/campaigns/{preview_id}/targets/csv"))
        .header("x-campaign-token", "t2")
        .header("content-type", "text/csv")
        .body(Body::from(csv))
        .must();
    let response = app.clone().oneshot(request).await.must();
    assert_eq!(response.status(), StatusCode::CREATED);

    let (status, _) = call(
        &app,
        "POST",
        &format!("/campaigns/{preview_id}/start"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let (_, targets) = call(
        &app,
        "GET",
        &format!("/campaigns/{preview_id}/targets"),
        "t2",
        None,
    )
    .await;
    let targets = targets.as_array().must();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0]["status"], "pending", "preview never auto-dials");
    let target_id = targets[0]["id"].as_str().must();

    let (status, body) = call(
        &app,
        "POST",
        &format!("/campaigns/{preview_id}/targets/{target_id}/dial"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "manual preview dial accepted: {body}");
    assert_eq!(body["target_id"], target_id);
    assert_eq!(body["status"], "dialing");

    // After the target is claimed, a second manual dial is rejected.
    let (status, _) = call(
        &app,
        "POST",
        &format!("/campaigns/{preview_id}/targets/{target_id}/dial"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Non-preview campaigns reject the preview dial endpoint.
    let (status, _) = call(
        &app,
        "POST",
        &format!("/campaigns/{}/targets/{target_id}/dial", campaign_ids["power"]),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let _ = call(
        &app,
        "POST",
        &format!("/campaigns/{preview_id}/cancel"),
        "t2",
        None,
    )
    .await;
}

#[tokio::test]
async fn qa_rules_api_validates_updates_and_isolates_tenants() {
    let app = router(test_config());
    let (status, script) = call(
        &app,
        "POST",
        "/scripts",
        "t2",
        Some(json!({ "name": "质检话术", "content": script_content() })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let script_id = script["id"].as_str().must();
    let (_, detail) = call(&app, "GET", &format!("/scripts/{script_id}"), "t2", None).await;
    let version_id = detail["versions"][0]["id"].as_str().must();

    // Invalid rule sets are rejected at campaign creation.
    let (status, _) = call(
        &app,
        "POST",
        "/campaigns",
        "t2",
        Some(json!({
            "name": "坏规则",
            "script_version_id": version_id,
            "qa_rules": { "min_score": 80, "max_score": 20 }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &app,
        "POST",
        "/campaigns",
        "t2",
        Some(json!({
            "name": "空短语",
            "script_version_id": version_id,
            "qa_rules": { "required_phrases": ["  "] }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &app,
        "POST",
        "/campaigns",
        "t2",
        Some(json!({
            "name": "负留存",
            "script_version_id": version_id,
            "recording_retention_days": -1
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Valid rules persist and are exposed through the API.
    let (status, campaign) = call(
        &app,
        "POST",
        "/campaigns",
        "t2",
        Some(json!({
            "name": "质检规则",
            "script_version_id": version_id,
            "recording_retention_days": 14,
            "qa_rules": {
                "required_phrases": ["你好"],
                "forbidden_phrases": ["保证收益"],
                "forbidden_penalty": 30,
                "missing_required_penalty": 5,
                "min_score": 10,
                "max_score": 90
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let campaign_id = campaign["id"].as_str().must();

    let (status, body) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/qa-rules"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["qa_rules"]["required_phrases"], json!(["你好"]));
    assert_eq!(body["qa_rules"]["forbidden_penalty"], 30);
    assert_eq!(body["qa_rules"]["missing_required_penalty"], 5);
    assert_eq!(body["qa_rules"]["max_score"], 90);
    assert_eq!(body["recording_retention_days"], 14);

    // Rule changes apply immediately; omitted fields take defaults and phrases
    // are trimmed/deduplicated.
    let (status, updated) = call(
        &app,
        "PUT",
        &format!("/campaigns/{campaign_id}/qa-rules"),
        "t2",
        Some(json!({
            "qa_rules": {
                "required_phrases": [" 你好 ", "你好"],
                "forbidden_phrases": ["违规"]
            },
            "recording_retention_days": 7
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["qa_rules"]["required_phrases"], json!(["你好"]));
    assert_eq!(updated["qa_rules"]["forbidden_penalty"], 25);
    assert_eq!(updated["qa_rules"]["missing_required_penalty"], 10);
    assert_eq!(updated["recording_retention_days"], 7);

    // Invalid updates are rejected without persisting.
    let (status, _) = call(
        &app,
        "PUT",
        &format!("/campaigns/{campaign_id}/qa-rules"),
        "t2",
        Some(json!({ "qa_rules": { "min_score": 80, "max_score": 20 } })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &app,
        "PUT",
        &format!("/campaigns/{campaign_id}/qa-rules"),
        "t2",
        Some(json!({ "recording_retention_days": -5 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, unchanged) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/qa-rules"),
        "t2",
        None,
    )
    .await;
    assert_eq!(unchanged["recording_retention_days"], 7);
    assert_eq!(unchanged["qa_rules"]["required_phrases"], json!(["你好"]));

    // Another tenant sees 404 for read and write; call recordings are scoped.
    let (status, _) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/qa-rules"),
        "t3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        "PUT",
        &format!("/campaigns/{campaign_id}/qa-rules"),
        "t3",
        Some(json!({ "recording_retention_days": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/calls/missing/recordings"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn dashboard_page_and_overview_match_apis_and_enforce_tenancy() {
    let app = router(test_config());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/dashboard")
                .body(Body::empty())
                .must(),
        )
        .await
        .must();
    assert_eq!(response.status(), StatusCode::OK);
    let html = String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .must()
            .to_vec(),
    )
    .must();
    assert!(html.contains("Campaign Ops Dashboard"));
    assert!(html.contains("/overview"));
    assert!(html.contains("events/stream"));

    let (status, script) = call(
        &app,
        "POST",
        "/scripts",
        "t2",
        Some(json!({ "name": "看板话术", "content": script_content() })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let script_id = script["id"].as_str().must();
    let (_, detail) = call(&app, "GET", &format!("/scripts/{script_id}"), "t2", None).await;
    let version_id = detail["versions"][0]["id"].as_str().must();
    let (status, campaign) = call(
        &app,
        "POST",
        "/campaigns",
        "t2",
        Some(json!({
            "name": "看板活动",
            "script_version_id": version_id,
            "dial_mode": "progressive",
            "max_concurrent": 3,
            "recording_retention_days": 21
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = campaign["id"].as_str().must();

    let (status, overview) = call(
        &app,
        "GET",
        &format!("/campaigns/{id}/overview"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{overview}");
    assert_eq!(overview["campaign"]["id"], id);
    assert_eq!(overview["campaign"]["dial_mode"], "progressive");
    assert_eq!(overview["campaign"]["max_concurrent"], 3);
    assert_eq!(overview["campaign"]["recording_retention_days"], 21);

    let (_, stats) = call(&app, "GET", &format!("/campaigns/{id}/stats"), "t2", None).await;
    let (_, pacing) = call(&app, "GET", &format!("/campaigns/{id}/pacing"), "t2", None).await;
    let (_, alerts) = call(&app, "GET", &format!("/campaigns/{id}/alerts"), "t2", None).await;
    assert_eq!(overview["stats"], stats, "overview stats must match /stats");
    assert_eq!(overview["pacing"], pacing, "overview pacing must match /pacing");
    assert_eq!(overview["alerts"], alerts["alerts"], "overview alerts must match /alerts");
    assert!(overview["timeseries"].is_array());
    assert!(overview["recent_events"].is_array());

    // Invalid range is rejected; tenant isolation returns 404.
    let (status, _) = call(
        &app,
        "GET",
        &format!("/campaigns/{id}/overview?from=200&to=100"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &app,
        "GET",
        &format!("/campaigns/{id}/overview"),
        "t3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/campaigns/{id}/overview"))
                .body(Body::empty())
                .must(),
        )
        .await
        .must();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn calibration_report_apply_and_history_record_baseline() {
    let app = router(test_config());
    let (status, script) = call(
        &app,
        "POST",
        "/scripts",
        "t2",
        Some(json!({ "name": "标定话术", "content": script_content() })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let script_id = script["id"].as_str().must();
    let (_, detail) = call(&app, "GET", &format!("/scripts/{script_id}"), "t2", None).await;
    let version_id = detail["versions"][0]["id"].as_str().must();
    let (status, campaign) = call(
        &app,
        "POST",
        "/campaigns",
        "t2",
        Some(json!({
            "name": "标定活动",
            "script_version_id": version_id,
            "dial_mode": "predictive",
            "max_concurrent": 2,
            "max_abandon_rate_pct": 5,
            "predictive_max_factor": 2,
            "pacing_window_secs": 300,
            "abandon_window_secs": 1200,
            "amd_enabled": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = campaign["id"].as_str().must();

    // Report on zero calls: insufficient sample keeps thresholds.
    let (status, report) = call(
        &app,
        "GET",
        &format!("/campaigns/{id}/calibration?days=7"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["metrics"]["total_calls"], 0);
    assert_eq!(report["recommendation"]["sufficient_sample"], false);
    assert_eq!(
        report["recommendation"]["warnings"],
        json!(["insufficient_sample"])
    );
    assert_eq!(report["current"]["max_abandon_rate_pct"], 5);
    assert!(report["latest_baseline"].is_null());

    // Invalid look-back windows are rejected.
    let (status, _) = call(
        &app,
        "GET",
        &format!("/campaigns/{id}/calibration?days=0"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &app,
        "POST",
        &format!("/campaigns/{id}/calibration"),
        "t2",
        Some(json!({ "days": 9999 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Run + apply records the baseline and persists previous/applied config.
    let (status, run) = call(
        &app,
        "POST",
        &format!("/campaigns/{id}/calibration"),
        "t2",
        Some(json!({ "days": 7, "apply": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(run["sample_calls"], 0);
    assert_eq!(run["previous"]["max_abandon_rate_pct"], 5);
    assert_eq!(run["applied"]["max_abandon_rate_pct"], 5);
    assert_eq!(run["applied"]["amd_enabled"], false);
    let baseline_id = run["id"].as_str().must();

    // The report now exposes the latest baseline; history has the row.
    let (_, report) = call(
        &app,
        "GET",
        &format!("/campaigns/{id}/calibration"),
        "t2",
        None,
    )
    .await;
    assert_eq!(report["latest_baseline"]["id"], baseline_id);
    let (status, history) = call(
        &app,
        "GET",
        &format!("/campaigns/{id}/calibration/history"),
        "t2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let calibrations = history["calibrations"].as_array().must();
    assert_eq!(calibrations.len(), 1);
    assert_eq!(calibrations[0]["id"], baseline_id);
    assert_ne!(calibrations[0]["applied_json"], "{}");

    // Tenant isolation.
    let (status, _) = call(
        &app,
        "GET",
        &format!("/campaigns/{id}/calibration"),
        "t3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        "POST",
        &format!("/campaigns/{id}/calibration"),
        "t3",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        "GET",
        &format!("/campaigns/{id}/calibration/history"),
        "t3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
