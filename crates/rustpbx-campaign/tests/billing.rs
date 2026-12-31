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
    Json, Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use rustpbx_billing::{RateRule, RateTier, SignedEnvelope, TimeWindow};
use rustpbx_campaign::{
    CampaignConfig, billing, config::BootstrapTokenConfig, router, router_with_state,
    state::CampaignState,
};
use rustpbx_tenant::any_sql::query as sql_query;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::mpsc;
use tower::ServiceExt;

fn bootstrap() -> BootstrapTokenConfig {
    BootstrapTokenConfig {
        token: "tenant2".to_string(),
        tenant_id: 2,
        name: "billing-test".to_string(),
        scopes: vec![
            "campaign:read".to_string(),
            "campaign:write".to_string(),
            "billing:read".to_string(),
            "billing:write".to_string(),
        ],
        expires_at: None,
    }
}

fn config() -> CampaignConfig {
    CampaignConfig {
        enabled: true,
        database_url: "sqlite::memory:".to_string(),
        internal_token: "internal".to_string(),
        bootstrap_tokens: vec![
            bootstrap(),
            BootstrapTokenConfig {
                token: "no-billing".to_string(),
                tenant_id: 2,
                name: "campaign-only".to_string(),
                scopes: vec!["campaign:read".to_string(), "campaign:write".to_string()],
                expires_at: None,
            },
        ],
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
    let payload = body.map(|v| v.to_string()).unwrap_or_default();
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

fn script_body() -> Value {
    json!({
        "name": "billing script",
        "content": {
            "schema": "script.v1",
            "sections": { "greeting": "hi", "qualification": [], "closing": "bye" },
            "variables": []
        }
    })
}

async fn create_campaign(app: &Router, extra: Value) -> String {
    let (status, script) = call(app, "POST", "/scripts", "tenant2", Some(script_body())).await;
    assert_eq!(status, StatusCode::CREATED, "{script}");
    let script_id = script["id"].as_str().must();
    let (_, detail) = call(
        app,
        "GET",
        &format!("/scripts/{script_id}"),
        "tenant2",
        None,
    )
    .await;
    let version_id = detail["versions"][0]["id"].as_str().must();
    let mut body = json!({
        "name": "billing campaign",
        "script_version_id": version_id,
        "max_concurrent": 1,
    });
    if let (Some(target), Some(source)) = (body.as_object_mut(), extra.as_object()) {
        for (key, value) in source {
            target.insert(key.clone(), value.clone());
        }
    }
    let (status, campaign) = call(app, "POST", "/campaigns", "tenant2", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{campaign}");
    campaign["id"].as_str().must().to_string()
}

#[tokio::test]
async fn billing_admin_api_scopes_validation_and_quota_gate() {
    let app = router(config());

    // Rate rule create/list/duplicate/validation/delete.
    let rule = json!({
        "trunk": "carrier-a",
        "called_prefix": "1380",
        "rate_per_minute_micros": 2_000_000,
        "connection_fee_micros": 500_000,
        "billing_increment_secs": 60,
        "min_billable_secs": 1
    });
    let (status, created) = call(
        &app,
        "POST",
        "/billing/rate-rules",
        "tenant2",
        Some(rule.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let rule_id = created["id"].as_str().must().to_string();
    let (status, duplicate) =
        call(&app, "POST", "/billing/rate-rules", "tenant2", Some(rule)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{duplicate}");
    let (status, bad) = call(
        &app,
        "POST",
        "/billing/rate-rules",
        "tenant2",
        Some(json!({
            "trunk": "carrier-a",
            "called_prefix": "abc",
            "rate_per_minute_micros": 1
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    let (status, listed) = call(&app, "GET", "/billing/rate-rules", "tenant2", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["rate_rules"].as_array().must().len(), 1);
    let (status, _) = call(&app, "GET", "/billing/rate-rules", "no-billing", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &app,
        "POST",
        "/billing/rate-rules",
        "no-billing",
        Some(json!({
            "trunk": "carrier-b",
            "called_prefix": "139",
            "rate_per_minute_micros": 1
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Production mounts campaign under /campaign/v1; scope matching must still
    // recognize the nested /billing path segment.
    let nested = Router::new().nest("/campaign/v1", router(config()));
    let (status, _) = call(
        &nested,
        "GET",
        "/campaign/v1/billing/rate-rules",
        "no-billing",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &app,
        "DELETE",
        &format!("/billing/rate-rules/{rule_id}"),
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &app,
        "DELETE",
        &format!("/billing/rate-rules/{rule_id}"),
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Without a quota row the tenant is unlimited.
    let (status, quota) = call(&app, "GET", "/billing/quota", "tenant2", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(quota["unlimited"], true);

    // Exhausted quota blocks campaign start with 402 quota_exceeded.
    let (status, quota) = call(
        &app,
        "PUT",
        "/billing/quota",
        "tenant2",
        Some(json!({ "limit_micros": 0 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{quota}");
    assert_eq!(quota["used_micros"], 0);
    let campaign_id = create_campaign(&app, json!({})).await;
    let (status, error) = call(
        &app,
        "POST",
        &format!("/campaigns/{campaign_id}/start"),
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{error}");
    assert_eq!(error["error"]["code"], "quota_exceeded");

    // Raising quota allows the start request to pass the quota gate.
    let (status, quota) = call(
        &app,
        "PUT",
        "/billing/quota",
        "tenant2",
        Some(json!({ "limit_micros": 10_000_000 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{quota}");
    assert_eq!(quota["limit_micros"], 10_000_000);

    // Unknown outbox retry is 404; lists are tenant-scoped and empty.
    let (status, _) = call(
        &app,
        "POST",
        "/billing/outbox/missing/retry",
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, cdrs) = call(&app, "GET", "/billing/cdrs", "tenant2", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(cdrs["cdrs"].as_array().must().is_empty());
}

async fn dial_handler() -> Response {
    let body = "event: call_ringing\ndata: {}\n\nevent: call_answered\ndata: {}\n\nevent: call_hangup\ndata: {}\n\n";
    (
        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
        body,
    )
        .into_response()
}

async fn webhook_handler(
    axum::extract::State(tx): axum::extract::State<mpsc::UnboundedSender<Value>>,
    Json(body): Json<Value>,
) -> StatusCode {
    let _ = tx.send(body);
    StatusCode::OK
}

#[tokio::test]
async fn answered_campaign_call_freezes_cdr_charges_quota_and_delivers_signed_webhook() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.must();
    let addr = listener.local_addr().must();
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let mock = Router::new()
        .route("/ami/v1/outbound/dial", post(dial_handler))
        .route("/webhook", post(webhook_handler))
        .with_state(tx);
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock).await;
    });

    let mut cfg = config();
    cfg.outbound_url = format!("http://{addr}/ami/v1/outbound/dial");
    cfg.billing_webhook_url = Some(format!("http://{addr}/webhook"));
    cfg.billing_webhook_secret = Some("whsec-test".to_string());
    cfg.billing_webhook_max_attempts = 3;
    let app = router(cfg);

    let (status, rule) = call(
        &app,
        "POST",
        "/billing/rate-rules",
        "tenant2",
        Some(json!({
            "trunk": "carrier-a",
            "called_prefix": "1380",
            "rate_per_minute_micros": 2_000_000,
            "connection_fee_micros": 500_000,
            "billing_increment_secs": 60,
            "min_billable_secs": 1,
            "currency": "CNY"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{rule}");
    let (status, quota) = call(
        &app,
        "PUT",
        "/billing/quota",
        "tenant2",
        Some(json!({ "limit_micros": 10_000_000 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{quota}");

    let campaign_id =
        create_campaign(&app, json!({ "trunk": "carrier-a", "caller_id": "1001" })).await;
    let (status, imported) = call(
        &app,
        "POST",
        &format!("/campaigns/{campaign_id}/targets"),
        "tenant2",
        Some(json!([{
            "phone": "13800138000",
            "display_name": "billing target",
            "vars": {}
        }])),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{imported}");
    let (status, started) = call(
        &app,
        "POST",
        &format!("/campaigns/{campaign_id}/start"),
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{started}");

    // Wait for the background dial to settle and freeze a CDR.
    let mut cdrs = Value::Null;
    for _ in 0..120 {
        let (status, body) = call(
            &app,
            "GET",
            &format!("/billing/cdrs?campaign_id={campaign_id}"),
            "tenant2",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if !body["cdrs"].as_array().must().is_empty() {
            cdrs = body;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let cdr = &cdrs["cdrs"][0];
    assert_eq!(cdr["status"], "frozen", "{cdrs}");
    assert_eq!(cdr["amount_micros"], 2_500_000, "{cdrs}");
    assert_eq!(cdr["billable_secs"], 60, "{cdrs}");
    assert_eq!(cdr["rate_per_minute_micros"], 2_000_000);
    assert_eq!(cdr["connection_fee_micros"], 500_000);
    assert!(cdr["rate_rule_id"].is_string());
    assert!(cdr["duration_secs"].as_i64().must() >= 1);
    assert!(cdr["ended_at_ms"].as_i64().must() >= cdr["answered_at_ms"].as_i64().must());

    let (status, quota) = call(&app, "GET", "/billing/quota", "tenant2", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(quota["quota"]["used_micros"], 2_500_000, "{quota}");
    assert_eq!(quota["quota"]["limit_micros"], 10_000_000);

    // Campaign call keeps accurate answer/end timestamps.
    let (status, calls) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/calls"),
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(calls[0]["status"], "answered");
    assert!(calls[0]["answered_at"].as_i64().is_some());
    assert!(calls[0]["ended_at"].as_i64().is_some());

    // The outbox worker delivers a signed envelope; receiver verifies HMAC.
    let envelope_value = tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .must()
        .must();
    let envelope: SignedEnvelope = serde_json::from_value(envelope_value.clone()).must();
    let payload: Value = envelope.verify("whsec-test").must();
    assert_eq!(payload["event_type"], "cdr.frozen");
    assert_eq!(payload["tenant_id"], 2);
    assert_eq!(payload["cdr"]["id"], cdr["id"]);
    assert_eq!(payload["cdr"]["amount_micros"], 2_500_000);

    let mut outbox = Value::Null;
    for _ in 0..40 {
        let (status, body) = call(&app, "GET", "/billing/outbox", "tenant2", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if body["outbox"][0]["status"] == "delivered" {
            outbox = body;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(outbox["outbox"][0]["status"], "delivered", "{outbox}");
    assert_eq!(outbox["outbox"][0]["event_type"], "cdr.frozen");
    assert_eq!(outbox["outbox"][0]["attempts"], 1);

    // Reporting and mediation export endpoints.
    let (status, report) = call(
        &app,
        "GET",
        "/billing/reports/usage?group_by=trunk",
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["total_calls"], 1, "{report}");
    assert_eq!(report["total_amount_micros"], 2_500_000, "{report}");
    assert_eq!(report["buckets"][0]["key"], "carrier-a");
    assert_eq!(report["buckets"][0]["currency"], "CNY");

    let (status, daily) = call(
        &app,
        "GET",
        "/billing/reports/usage?group_by=day",
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{daily}");
    assert_eq!(daily["buckets"][0]["calls"], 1, "{daily}");
    let (status, _) = call(
        &app,
        "GET",
        "/billing/reports/usage?group_by=month",
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, exported) = call(
        &app,
        "GET",
        &format!("/billing/mediation/export?campaign_id={campaign_id}&format=json"),
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{exported}");
    assert_eq!(exported["cdrs"].as_array().must().len(), 1);

    let csv_request = Request::builder()
        .method("GET")
        .uri("/billing/mediation/export?format=csv")
        .header("x-campaign-token", "tenant2")
        .body(Body::empty())
        .must();
    let csv_response = app.clone().oneshot(csv_request).await.must();
    assert_eq!(csv_response.status(), StatusCode::OK);
    let csv_bytes = to_bytes(csv_response.into_body(), usize::MAX).await.must();
    let csv = String::from_utf8(csv_bytes.to_vec()).must();
    assert!(csv.starts_with("tenant_id,campaign_id,"), "{csv}");
    assert!(csv.contains("carrier-a"), "{csv}");
    assert!(csv.contains("2500000"), "{csv}");

    let (status, _) = call(
        &app,
        "GET",
        "/billing/mediation/export?format=xml",
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn settle_is_idempotent_and_transactional() {
    let state = CampaignState::new(config()).must();
    state.ensure_migrated().await.must();
    let rule = RateRule {
        trunk: "carrier-a".to_string(),
        called_prefix: "138".to_string(),
        rate_per_minute_micros: 1_000_000,
        connection_fee_micros: 100_000,
        billing_increment_secs: 60,
        min_billable_secs: 1,
        currency: "CNY".to_string(),
        timezone_offset_minutes: 0,
        time_windows: Vec::new(),
        tiers: Vec::new(),
    };
    billing::insert_rate_rule(&state.pool, 2, &rule)
        .await
        .must();
    billing::set_quota(&state.pool, 2, 10_000_000, "CNY")
        .await
        .must();

    let input = || billing::SettleCall {
        tenant_id: 2,
        campaign_id: "camp-1",
        campaign_call_id: "call-1",
        rustpbx_call_id: Some("wire-1"),
        trunk: "carrier-a",
        called_number: "13800000000",
        started_at_ms: 1_000,
        answered_at_ms: 2_000,
        ended_at_ms: 63_000,
        duration_secs: 61,
    };
    let first = billing::settle_answered_call(&state, input())
        .await
        .must();
    let second = billing::settle_answered_call(&state, input())
        .await
        .must();
    assert_eq!(first.id, second.id);
    assert_eq!(first.amount_micros, 2_100_000);
    assert_eq!(first.billable_secs, 120);
    let quota = billing::get_quota(&state.pool, 2).await.must().must();
    assert_eq!(quota.used_micros, 2_100_000, "retry must not double charge");
    assert_eq!(
        billing::list_cdrs(&state.pool, 2, Some("camp-1"), 10)
            .await
            .must()
            .len(),
        1
    );

    // If quota accounting fails inside the transaction, the CDR insert must
    // roll back as well (no orphan frozen CDR without a charge).
    sql_query(&state.pool, "DROP TABLE billing_quota")
        .execute(&state.pool)
        .await
        .must();
    let failed = billing::settle_answered_call(
        &state,
        billing::SettleCall {
            campaign_call_id: "call-2",
            ..input()
        },
    )
    .await;
    assert!(failed.is_err(), "missing quota table must fail settlement");
    let cdrs = billing::list_cdrs(&state.pool, 2, Some("camp-1"), 10)
        .await
        .must();
    assert_eq!(cdrs.len(), 1, "failed settlement must roll back CDR insert");
}

#[tokio::test]
async fn time_windows_and_tiers_persist_and_rate_settlements() {
    let state = CampaignState::new(config()).must();
    state.ensure_migrated().await.must();

    let timed = RateRule {
        trunk: "carrier-a".to_string(),
        called_prefix: "138".to_string(),
        rate_per_minute_micros: 500_000,
        connection_fee_micros: 0,
        billing_increment_secs: 60,
        min_billable_secs: 0,
        currency: "CNY".to_string(),
        timezone_offset_minutes: 480,
        time_windows: vec![
            TimeWindow {
                start_minute: 540,
                end_minute: 1260,
                rate_per_minute_micros: 2_000_000,
                connection_fee_micros: 100_000,
            },
            TimeWindow {
                start_minute: 1260,
                end_minute: 540,
                rate_per_minute_micros: 500_000,
                connection_fee_micros: 0,
            },
        ],
        tiers: Vec::new(),
    };
    let stored = billing::insert_rate_rule(&state.pool, 2, &timed)
        .await
        .must();
    let stored_json = serde_json::to_value(&stored).must();
    assert_eq!(stored_json["timezone_offset_minutes"], 480);
    assert_eq!(stored_json["time_windows"][0]["start_minute"], 540);
    assert_eq!(stored_json["tiers"], json!([]));

    let tiered = RateRule {
        trunk: "carrier-a".to_string(),
        called_prefix: "139".to_string(),
        rate_per_minute_micros: 1_000_000,
        connection_fee_micros: 100_000,
        billing_increment_secs: 60,
        min_billable_secs: 0,
        currency: "CNY".to_string(),
        timezone_offset_minutes: 0,
        time_windows: Vec::new(),
        tiers: vec![
            RateTier {
                from_secs: 0,
                rate_per_minute_micros: 1_000_000,
            },
            RateTier {
                from_secs: 30,
                rate_per_minute_micros: 500_000,
            },
        ],
    };
    billing::insert_rate_rule(&state.pool, 2, &tiered)
        .await
        .must();

    fn settle<'a>(
        call_id: &'a str,
        number: &'a str,
        answered_at_ms: i64,
    ) -> billing::SettleCall<'a> {
        billing::SettleCall {
            tenant_id: 2,
            campaign_id: "camp-rate",
            campaign_call_id: call_id,
            rustpbx_call_id: None,
            trunk: "carrier-a",
            called_number: number,
            started_at_ms: answered_at_ms - 1_000,
            answered_at_ms,
            ended_at_ms: answered_at_ms + 60_000,
            duration_secs: 60,
        }
    }
    // 10:30Z + 8h = 18:30 local -> peak window.
    let peak = billing::settle_answered_call(&state, settle("c-peak", "13800000000", 37_800_000))
        .await
        .must();
    assert_eq!(peak.amount_micros, 2_100_000);
    // 14:00Z + 8h = 22:00 local -> off-peak wrapped window.
    let off = billing::settle_answered_call(&state, settle("c-off", "13800000000", 50_400_000))
        .await
        .must();
    assert_eq!(off.amount_micros, 500_000);
    // Tiered: 30s at 1M/min + 30s at 500k/min + 100k fee.
    let tier = billing::settle_answered_call(&state, settle("c-tier", "13900000000", 37_800_000))
        .await
        .must();
    assert_eq!(tier.amount_micros, 850_000);

    // Invalid API rules (tier not starting at 0, bad time window) are rejected.
    let app = router(config());
    for body in [
        json!({
            "trunk": "carrier-a",
            "called_prefix": "137",
            "rate_per_minute_micros": 1000,
            "tiers": [{ "from_secs": 10, "rate_per_minute_micros": 1000 }]
        }),
        json!({
            "trunk": "carrier-a",
            "called_prefix": "137",
            "rate_per_minute_micros": 1000,
            "time_windows": [{
                "start_minute": 10,
                "end_minute": 10,
                "rate_per_minute_micros": 1000
            }]
        }),
    ] {
        let (status, response) =
            call(&app, "POST", "/billing/rate-rules", "tenant2", Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    }
}

#[tokio::test]
async fn quota_reservation_blocks_concurrent_overrun_and_releases() {
    let state = CampaignState::new(config()).must();
    state.ensure_migrated().await.must();
    let rule = RateRule {
        trunk: "carrier-a".to_string(),
        called_prefix: "138".to_string(),
        rate_per_minute_micros: 1_000_000,
        connection_fee_micros: 100_000,
        billing_increment_secs: 60,
        min_billable_secs: 1,
        currency: "CNY".to_string(),
        timezone_offset_minutes: 0,
        time_windows: Vec::new(),
        tiers: Vec::new(),
    };
    billing::insert_rate_rule(&state.pool, 2, &rule)
        .await
        .must();
    billing::set_quota(&state.pool, 2, 2_000_000, "CNY")
        .await
        .must();

    let estimate = billing::reservation_estimate(
        &state.pool,
        2,
        "carrier-a",
        "13800000000",
        60,
    )
    .await
    .must();
    assert_eq!(estimate, 1_100_000);

    // First dial reserves the estimated charge; a second concurrent dial cannot
    // reserve beyond the remaining quota (used + reserved <= limit).
    assert!(billing::reserve_quota(&state.pool, 2, estimate).await.must());
    let quota = billing::get_quota(&state.pool, 2).await.must().must();
    assert_eq!(quota.reserved_micros, 1_100_000);
    assert_eq!(quota.remaining_micros(), 900_000);
    assert!(billing::quota_available(&state.pool, 2).await.must());
    assert!(!billing::reserve_quota(&state.pool, 2, estimate).await.must());
    assert!(billing::reserve_quota(&state.pool, 2, 900_000).await.must());
    assert!(!billing::quota_available(&state.pool, 2).await.must());

    // Releasing reservations frees the quota for the next dial.
    billing::release_quota(&state.pool, 2, 900_000)
        .await
        .must();
    billing::release_quota(&state.pool, 2, estimate)
        .await
        .must();
    let quota = billing::get_quota(&state.pool, 2).await.must().must();
    assert_eq!(quota.reserved_micros, 0);
    assert!(billing::quota_available(&state.pool, 2).await.must());
    assert!(billing::reserve_quota(&state.pool, 2, 2_000_000).await.must());
    assert!(!billing::reserve_quota(&state.pool, 2, 1).await.must());
    billing::release_quota(&state.pool, 2, 2_000_000)
        .await
        .must();

    // Unlimited tenants (no quota row) and duration 0 require no reservation.
    assert_eq!(
        billing::reservation_estimate(&state.pool, 2, "carrier-a", "13800000000", 0)
            .await
            .must(),
        0
    );
}

async fn toggled_webhook(
    axum::extract::State((failing, seen)): axum::extract::State<(
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    )>,
    Json(body): Json<Value>,
) -> StatusCode {
    if failing.load(std::sync::atomic::Ordering::SeqCst) {
        seen.lock().must().push(body);
        StatusCode::INTERNAL_SERVER_ERROR
    } else {
        seen.lock().must().push(body);
        StatusCode::OK
    }
}

#[tokio::test]
async fn webhook_outbox_retries_dead_letters_and_manual_retry_delivers() {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.must();
    let addr = listener.local_addr().must();
    let failing = Arc::new(AtomicBool::new(true));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mock = Router::new()
        .route("/webhook", post(toggled_webhook))
        .with_state((failing.clone(), seen.clone()));
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock).await;
    });

    let mut cfg = config();
    cfg.billing_webhook_url = Some(format!("http://{addr}/webhook"));
    cfg.billing_webhook_secret = Some("whsec-retry".to_string());
    cfg.billing_webhook_max_attempts = 2;
    let state = CampaignState::new(cfg).must();
    state.ensure_migrated().await.must();
    billing::settle_answered_call(
        &state,
        billing::SettleCall {
            tenant_id: 2,
            campaign_id: "camp-retry",
            campaign_call_id: "call-retry",
            rustpbx_call_id: Some("wire-retry"),
            trunk: "carrier-a",
            called_number: "13800138000",
            started_at_ms: 1_000,
            answered_at_ms: 2_000,
            ended_at_ms: 3_000,
            duration_secs: 1,
        },
    )
    .await
    .must();

    let (delivered, failed) = billing::deliver_due_outbox(&state).await.must();
    assert_eq!((delivered, failed), (0, 1));
    let row = &billing::list_outbox(&state.pool, 2, None, 10)
        .await
        .must()[0];
    assert_eq!(row.status, "pending");
    assert_eq!(row.attempts, 1);
    assert!(
        row.last_error
            .as_deref()
            .unwrap_or_default()
            .contains("500")
    );

    sql_query(
        &state.pool,
        "UPDATE billing_webhook_outbox SET next_attempt_at = 0 WHERE tenant_id = 2",
    )
    .execute(&state.pool)
    .await
    .must();
    let (delivered, failed) = billing::deliver_due_outbox(&state).await.must();
    assert_eq!((delivered, failed), (0, 1));
    let row = &billing::list_outbox(&state.pool, 2, Some("dead_letter"), 10)
        .await
        .must()[0];
    assert_eq!(row.attempts, 2);

    failing.store(false, Ordering::SeqCst);
    assert!(
        billing::retry_outbox(&state.pool, 2, &row.id)
            .await
            .must()
    );
    let (delivered, failed) = billing::deliver_due_outbox(&state).await.must();
    assert_eq!((delivered, failed), (1, 0));
    let row = &billing::list_outbox(&state.pool, 2, Some("delivered"), 10)
        .await
        .must()[0];
    assert_eq!(row.status, "delivered");
    let envelope: SignedEnvelope =
        serde_json::from_value(seen.lock().must().last().must().clone()).must();
    let payload: Value = envelope.verify("whsec-retry").must();
    assert_eq!(payload["event_id"], row.id);
    assert_eq!(payload["event_type"], "cdr.frozen");
}

#[tokio::test]
async fn pbx_cdr_settles_with_source_idempotency_and_owner_lookup() {
    let state = CampaignState::new(config()).must();
    state.ensure_migrated().await.must();
    let rule = RateRule {
        trunk: "carrier-a".to_string(),
        called_prefix: "138".to_string(),
        rate_per_minute_micros: 1_000_000,
        connection_fee_micros: 100_000,
        billing_increment_secs: 60,
        min_billable_secs: 1,
        currency: "CNY".to_string(),
        timezone_offset_minutes: 0,
        time_windows: Vec::new(),
        tiers: Vec::new(),
    };
    billing::insert_rate_rule(&state.pool, 2, &rule)
        .await
        .must();
    billing::set_quota(&state.pool, 2, 10_000_000, "CNY")
        .await
        .must();

    let answered = billing::settle_pbx_call(
        &state,
        billing::PbxSettleCall {
            tenant_id: 2,
            call_key: "pbx-call-1:1000",
            rustpbx_call_id: Some("pbx-call-1"),
            trunk: "carrier-a",
            called_number: "13800138000",
            started_at_ms: 1_000,
            answered_at_ms: 2_000,
            ended_at_ms: 62_000,
            duration_secs: 60,
        },
    )
    .await
    .must();
    assert_eq!(answered.source, "pbx");
    assert_eq!(answered.campaign_id, "pbx");
    assert_eq!(answered.campaign_call_id, "pbx:pbx-call-1:1000");
    assert_eq!(answered.rustpbx_call_id.as_deref(), Some("pbx-call-1"));
    assert_eq!(answered.amount_micros, 1_100_000);
    assert_eq!(answered.billable_secs, 60);

    // Idempotent replay returns the same frozen CDR and does not double-charge.
    let replay = billing::settle_pbx_call(
        &state,
        billing::PbxSettleCall {
            tenant_id: 2,
            call_key: "pbx-call-1:1000",
            rustpbx_call_id: Some("pbx-call-1"),
            trunk: "carrier-a",
            called_number: "13800138000",
            started_at_ms: 1_000,
            answered_at_ms: 2_000,
            ended_at_ms: 62_000,
            duration_secs: 60,
        },
    )
    .await
    .must();
    assert_eq!(replay.id, answered.id);
    let quota = billing::get_quota(&state.pool, 2).await.must().must();
    assert_eq!(quota.used_micros, 1_100_000);

    // Unanswered PBX CDR is recorded with zero duration/charge.
    let unanswered = billing::settle_pbx_call(
        &state,
        billing::PbxSettleCall {
            tenant_id: 2,
            call_key: "pbx-call-2:2000",
            rustpbx_call_id: Some("pbx-call-2"),
            trunk: "carrier-a",
            called_number: "13800138001",
            started_at_ms: 2_000,
            answered_at_ms: 0,
            ended_at_ms: 5_000,
            duration_secs: 0,
        },
    )
    .await
    .must();
    assert_eq!(unanswered.amount_micros, 0);
    assert_eq!(unanswered.billable_secs, 0);
    assert_eq!(unanswered.source, "pbx");

    let pbx_cdrs = billing::list_cdrs(&state.pool, 2, Some("pbx"), 10)
        .await
        .must();
    assert_eq!(pbx_cdrs.len(), 2);
    assert!(pbx_cdrs.iter().all(|cdr| cdr.source == "pbx"));
    assert!(
        billing::get_cdr_by_call(&state.pool, 2, "pbx:pbx-call-1:1000")
            .await
            .must()
            .is_some()
    );

    // Campaign-owned main call ids are reported so the PBX hook can skip them.
    sql_query(
        &state.pool,
        "INSERT INTO campaign_call
         (tenant_id, id, campaign_id, target_id, rustpbx_call_id, session_id,
          status, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(2_i64)
    .bind("camp-call-1")
    .bind("camp-1")
    .bind("target-1")
    .bind("campaign-call-wire-1")
    .bind("campaign-session-1")
    .bind("answered")
    .bind(1_i64)
    .bind(1_i64)
    .execute(&state.pool)
    .await
    .must();
    assert_eq!(
        state
            .campaign_call_owner(&["campaign-call-wire-1"])
            .await
            .must(),
        Some(2)
    );
    assert_eq!(
        state
            .campaign_call_owner(&["other", "campaign-session-1"])
            .await
            .must(),
        Some(2)
    );
    assert_eq!(
        state.campaign_call_owner(&["plain-pbx-call"]).await.must(),
        None
    );
}

async fn capture_webhook(
    axum::extract::State((failing, seen)): axum::extract::State<(
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    )>,
    Json(body): Json<Value>,
) -> StatusCode {
    seen.lock().must().push(body);
    if failing.load(std::sync::atomic::Ordering::SeqCst) {
        StatusCode::INTERNAL_SERVER_ERROR
    } else {
        StatusCode::OK
    }
}

#[tokio::test]
async fn webhook_subscription_crud_validation_and_tenant_isolation() {
    let mut cfg = config();
    cfg.bootstrap_tokens.push(BootstrapTokenConfig {
        token: "tenant3".to_string(),
        tenant_id: 3,
        name: "tenant3".to_string(),
        scopes: vec!["billing:read".to_string(), "billing:write".to_string()],
        expires_at: None,
    });
    let app = router(cfg);

    let (status, created) = call(
        &app,
        "POST",
        "/billing/webhook-subscriptions",
        "tenant2",
        Some(json!({
            "url": "https://hooks.example.com/a",
            "secret": "s1"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["tenant_id"], 2);
    assert_eq!(created["active"], true);
    assert_eq!(created["event_types"], json!(["cdr.frozen"]));
    let sub_id = created["id"].as_str().must().to_string();

    // Duplicate URL within the tenant conflicts; validation failures are 400.
    let (status, duplicate) = call(
        &app,
        "POST",
        "/billing/webhook-subscriptions",
        "tenant2",
        Some(json!({ "url": "https://hooks.example.com/a", "secret": "s2" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{duplicate}");
    for body in [
        json!({ "url": "ftp://hooks.example.com/a", "secret": "s" }),
        json!({ "url": "https://hooks.example.com/b", "secret": "" }),
        json!({ "url": "https://hooks.example.com/b", "secret": "s", "event_types": [] }),
        json!({ "url": "https://hooks.example.com/b", "secret": "s", "event_types": ["unknown"] }),
    ] {
        let (status, response) = call(
            &app,
            "POST",
            "/billing/webhook-subscriptions",
            "tenant2",
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    }

    // Second subscription + patch + list.
    let (status, second) = call(
        &app,
        "POST",
        "/billing/webhook-subscriptions",
        "tenant2",
        Some(json!({
            "url": "https://hooks.example.com/b",
            "secret": "sb",
            "active": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    assert_eq!(second["active"], false);
    let second_id = second["id"].as_str().must().to_string();

    let (status, patched) = call(
        &app,
        "PATCH",
        &format!("/billing/webhook-subscriptions/{second_id}"),
        "tenant2",
        Some(json!({ "active": true, "secret": "sb2" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["active"], true);
    assert!(patched.get("secret").is_none());

    let (status, listed) = call(&app, "GET", "/billing/webhook-subscriptions", "tenant2", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["subscriptions"].as_array().must().len(), 2);

    // Tenant isolation: tenant 3 rows are invisible to tenant 2 and vice versa.
    let (status, other) = call(
        &app,
        "POST",
        "/billing/webhook-subscriptions",
        "tenant3",
        Some(json!({
            "url": "https://hooks.example.com/tenant3",
            "secret": "t3secret"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{other}");
    assert_eq!(other["tenant_id"], 3);
    let other_id = other["id"].as_str().must().to_string();
    let (status, patched_other) = call(
        &app,
        "PATCH",
        &format!("/billing/webhook-subscriptions/{other_id}"),
        "tenant2",
        Some(json!({ "active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{patched_other}");
    let (status, deleted_other) = call(
        &app,
        "DELETE",
        &format!("/billing/webhook-subscriptions/{other_id}"),
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{deleted_other}");
    let (status, listed_t2) =
        call(&app, "GET", "/billing/webhook-subscriptions", "tenant2", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed_t2["subscriptions"].as_array().must().len(), 2);
    let (status, listed_t3) =
        call(&app, "GET", "/billing/webhook-subscriptions", "tenant3", None).await;
    assert_eq!(status, StatusCode::OK, "{listed_t3}");
    assert_eq!(listed_t3["subscriptions"].as_array().must().len(), 1);
    assert_eq!(listed_t3["subscriptions"][0]["active"], true);

    // Delete + 404 afterwards, and invalid delivery status filter.
    let (status, deleted) = call(
        &app,
        "DELETE",
        &format!("/billing/webhook-subscriptions/{sub_id}"),
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    let (status, _) = call(
        &app,
        "DELETE",
        &format!("/billing/webhook-subscriptions/{sub_id}"),
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        "GET",
        "/billing/webhook-deliveries?status=bogus",
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, deliveries) =
        call(&app, "GET", "/billing/webhook-deliveries", "tenant2", None).await;
    assert_eq!(status, StatusCode::OK, "{deliveries}");
    assert!(deliveries["deliveries"].as_array().must().is_empty());
}

#[tokio::test]
async fn webhook_subscriptions_fanout_sign_retry_and_dead_letter() {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.must();
    let addr = listener.local_addr().must();
    let failing = Arc::new(AtomicBool::new(true));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mock = Router::new()
        .route("/hook-a", post(capture_webhook))
        .route("/hook-b", post(capture_webhook))
        .with_state((failing.clone(), seen.clone()));
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock).await;
    });

    let mut cfg = config();
    cfg.billing_webhook_url = None;
    cfg.billing_webhook_secret = None;
    cfg.billing_webhook_max_attempts = 2;
    let state = CampaignState::new(cfg).must();
    state.ensure_migrated().await.must();

    let sub_a = billing::create_webhook_subscription(
        &state.pool,
        2,
        &format!("http://{addr}/hook-a"),
        "secret-a",
        &["cdr.frozen".to_string()],
        true,
    )
    .await
    .must();
    let sub_a_id = sub_a.id.clone();
    let sub_b = billing::create_webhook_subscription(
        &state.pool,
        2,
        &format!("http://{addr}/hook-b"),
        "secret-b",
        &["cdr.frozen".to_string()],
        false,
    )
    .await
    .must();
    let sub_b_id = sub_b.id.clone();

    // Inactive subscription does not receive deliveries.
    billing::settle_answered_call(
        &state,
        billing::SettleCall {
            tenant_id: 2,
            campaign_id: "camp-sub",
            campaign_call_id: "call-sub-1",
            rustpbx_call_id: Some("wire-sub-1"),
            trunk: "carrier-a",
            called_number: "13800138000",
            started_at_ms: 1_000,
            answered_at_ms: 2_000,
            ended_at_ms: 3_000,
            duration_secs: 1,
        },
    )
    .await
    .must();
    let deliveries = billing::list_webhook_deliveries(&state.pool, 2, None, None, 50)
        .await
        .must();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].subscription_id, sub_a_id);
    let delivery_id = deliveries[0].id.clone();

    // No legacy outbox row because no instance-level URL/secret is configured.
    assert!(
        billing::list_outbox(&state.pool, 2, None, 10)
            .await
            .must()
            .is_empty()
    );

    // First attempt fails -> pending with attempts=1.
    let (delivered, failed) = billing::deliver_due_subscription_webhooks(&state)
        .await
        .must();
    assert_eq!((delivered, failed), (0, 1));
    let row = &billing::list_webhook_deliveries(&state.pool, 2, Some("pending"), Some(&sub_a_id), 10)
        .await
        .must()[0];
    assert_eq!(row.attempts, 1);
    assert!(row.last_error.as_deref().unwrap_or_default().contains("500"));

    // Second failure -> dead_letter (max attempts = 2).
    sql_query(
        &state.pool,
        "UPDATE billing_webhook_delivery SET next_attempt_at = 0 WHERE tenant_id = 2",
    )
    .execute(&state.pool)
    .await
    .must();
    let (delivered, failed) = billing::deliver_due_subscription_webhooks(&state)
        .await
        .must();
    assert_eq!((delivered, failed), (0, 1));
    let dead = billing::list_webhook_deliveries(&state.pool, 2, Some("dead_letter"), None, 10)
        .await
        .must();
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].attempts, 2);

    // Manual retry, then delivery succeeds and verifies signature.
    failing.store(false, Ordering::SeqCst);
    assert!(
        billing::retry_webhook_delivery(&state.pool, 2, &delivery_id)
            .await
            .must()
    );
    let (delivered, failed) = billing::deliver_due_subscription_webhooks(&state)
        .await
        .must();
    assert_eq!((delivered, failed), (1, 0));
    let delivered_rows =
        billing::list_webhook_deliveries(&state.pool, 2, Some("delivered"), None, 10)
            .await
            .must();
    assert_eq!(delivered_rows.len(), 1);
    assert_eq!(delivered_rows[0].status, "delivered");
    assert!(delivered_rows[0].delivered_at.is_some());

    let received = seen.lock().must().last().must().clone();
    let envelope: SignedEnvelope = serde_json::from_value(received).must();
    let payload: Value = envelope.verify("secret-a").must();
    assert_eq!(payload["event_id"], delivery_id);
    assert_eq!(payload["event_type"], "cdr.frozen");
    assert_eq!(payload["tenant_id"], 2);
    assert!(payload["cdr"]["amount_micros"].is_number());

    // Re-enable the second subscription and deliver the next call to both.
    assert!(
        billing::update_webhook_subscription(
            &state.pool,
            2,
            &sub_b_id,
            &billing::WebhookSubscriptionPatch {
                url: None,
                secret: None,
                event_types: None,
                active: Some(true),
            },
        )
        .await
        .must()
        .is_some()
    );
    billing::settle_answered_call(
        &state,
        billing::SettleCall {
            tenant_id: 2,
            campaign_id: "camp-sub",
            campaign_call_id: "call-sub-2",
            rustpbx_call_id: Some("wire-sub-2"),
            trunk: "carrier-a",
            called_number: "13800138000",
            started_at_ms: 4_000,
            answered_at_ms: 5_000,
            ended_at_ms: 6_000,
            duration_secs: 1,
        },
    )
    .await
    .must();
    let pending = billing::list_webhook_deliveries(&state.pool, 2, Some("pending"), None, 50)
        .await
        .must();
    assert_eq!(pending.len(), 2);
    assert!(pending.iter().any(|row| row.subscription_id == sub_b_id));
    let (delivered, failed) = billing::deliver_due_subscription_webhooks(&state)
        .await
        .must();
    assert_eq!((delivered, failed), (2, 0));
    let mut received = seen.lock().must();
    let new_messages: Vec<Value> = received.iter().rev().take(2).cloned().collect();
    assert_eq!(new_messages.len(), 2);
    let mut verified_subscriptions = Vec::new();
    for message in new_messages {
        let envelope: SignedEnvelope = serde_json::from_value(message).must();
        let secret = if let Ok(payload) = envelope.verify::<Value>("secret-a") {
            let event_id = payload["event_id"].as_str().must();
            let row = pending
                .iter()
                .find(|row| row.id == event_id)
                .must();
            assert_eq!(row.subscription_id, sub_a_id);
            "secret-a"
        } else {
            let payload: Value = envelope.verify("secret-b").must();
            let event_id = payload["event_id"].as_str().must();
            let row = pending
                .iter()
                .find(|row| row.id == event_id)
                .must();
            assert_eq!(row.subscription_id, sub_b_id);
            assert_eq!(payload["tenant_id"], 2);
            "secret-b"
        };
        verified_subscriptions.push(secret);
    }
    verified_subscriptions.sort();
    assert_eq!(verified_subscriptions, vec!["secret-a", "secret-b"]);
    received.clear();
}

#[tokio::test]
async fn disabling_or_deleting_subscription_cancels_pending_deliveries() {
    let state = CampaignState::new(config()).must();
    state.ensure_migrated().await.must();
    let sub = billing::create_webhook_subscription(
        &state.pool,
        2,
        "https://hooks.example.com/cancel",
        "secret-cancel",
        &["cdr.frozen".to_string()],
        true,
    )
    .await
    .must();

    billing::settle_answered_call(
        &state,
        billing::SettleCall {
            tenant_id: 2,
            campaign_id: "camp-cancel",
            campaign_call_id: "call-cancel-1",
            rustpbx_call_id: None,
            trunk: "carrier-a",
            called_number: "13800138000",
            started_at_ms: 1_000,
            answered_at_ms: 2_000,
            ended_at_ms: 3_000,
            duration_secs: 1,
        },
    )
    .await
    .must();
    let updated = billing::update_webhook_subscription(
        &state.pool,
        2,
        &sub.id,
        &billing::WebhookSubscriptionPatch {
            url: None,
            secret: None,
            event_types: None,
            active: Some(false),
        },
    )
    .await
    .must()
    .must();
    assert_eq!(updated.active, 0);
    let canceled = billing::list_webhook_deliveries(
        &state.pool,
        2,
        Some("dead_letter"),
        Some(&sub.id),
        10,
    )
    .await
    .must();
    assert_eq!(canceled.len(), 1);
    assert_eq!(
        canceled[0].last_error.as_deref(),
        Some("subscription deactivated")
    );

    // Reactivate, enqueue another event, then delete: pending is canceled too.
    billing::update_webhook_subscription(
        &state.pool,
        2,
        &sub.id,
        &billing::WebhookSubscriptionPatch {
            url: None,
            secret: None,
            event_types: None,
            active: Some(true),
        },
    )
    .await
    .must();
    billing::settle_answered_call(
        &state,
        billing::SettleCall {
            tenant_id: 2,
            campaign_id: "camp-cancel",
            campaign_call_id: "call-cancel-2",
            rustpbx_call_id: None,
            trunk: "carrier-a",
            called_number: "13800138000",
            started_at_ms: 4_000,
            answered_at_ms: 5_000,
            ended_at_ms: 6_000,
            duration_secs: 1,
        },
    )
    .await
    .must();
    assert!(
        billing::delete_webhook_subscription(&state.pool, 2, &sub.id)
            .await
            .must()
    );
    let canceled = billing::list_webhook_deliveries(
        &state.pool,
        2,
        Some("dead_letter"),
        Some(&sub.id),
        10,
    )
    .await
    .must();
    assert_eq!(canceled.len(), 2);
    assert!(
        canceled
            .iter()
            .any(|row| row.last_error.as_deref() == Some("subscription deleted"))
    );
    assert!(
        billing::list_webhook_deliveries(&state.pool, 2, Some("pending"), None, 10)
            .await
            .must()
            .is_empty()
    );
}

#[tokio::test]
async fn billing_admin_apis_isolate_tenants_and_ignore_spoofed_tenant() {
    let mut cfg = config();
    cfg.billing_webhook_url = Some("http://127.0.0.1:1/unreachable".to_string());
    cfg.billing_webhook_secret = Some("whsec-iso".to_string());
    cfg.billing_webhook_max_attempts = 3;
    cfg.bootstrap_tokens.push(BootstrapTokenConfig {
        token: "tenant3".to_string(),
        tenant_id: 3,
        name: "tenant3".to_string(),
        scopes: vec![
            "campaign:read".to_string(),
            "campaign:write".to_string(),
            "billing:read".to_string(),
            "billing:write".to_string(),
        ],
        expires_at: None,
    });
    let state = CampaignState::new(cfg).must();
    state.ensure_migrated().await.must();
    let app = router_with_state(state.clone());

    // Tenant 2 owns a rate rule, a quota and a webhook subscription.
    let (status, rule) = call(
        &app,
        "POST",
        "/billing/rate-rules",
        "tenant2",
        Some(json!({
            "trunk": "carrier-a",
            "called_prefix": "138",
            "rate_per_minute_micros": 2_000_000,
            "connection_fee_micros": 0,
            "billing_increment_secs": 60,
            "min_billable_secs": 1,
            "currency": "CNY"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{rule}");
    assert_eq!(rule["tenant_id"], 2);
    let rule_id = rule["id"].as_str().must().to_string();
    let (status, quota) = call(
        &app,
        "PUT",
        "/billing/quota",
        "tenant2",
        Some(json!({ "limit_micros": 5_000_000, "currency": "CNY" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{quota}");
    assert_eq!(quota["tenant_id"], 2);
    let (status, sub) = call(
        &app,
        "POST",
        "/billing/webhook-subscriptions",
        "tenant2",
        Some(json!({
            "url": "http://127.0.0.1:1/t2-hook",
            "secret": "t2secret",
            "event_types": ["cdr.frozen"],
            "active": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{sub}");
    let sub_id = sub["id"].as_str().must().to_string();

    // Freeze one CDR per tenant; both share the same campaign_call_id to prove
    // the idempotency key is tenant-scoped.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .must()
        .as_millis() as i64;
    let t2_cdr = billing::settle_answered_call(
        &state,
        billing::SettleCall {
            tenant_id: 2,
            campaign_id: "iso-campaign",
            campaign_call_id: "iso-call-1",
            rustpbx_call_id: Some("wire-t2"),
            trunk: "carrier-a",
            called_number: "13800138000",
            started_at_ms: now - 120_000,
            answered_at_ms: now - 119_000,
            ended_at_ms: now - 60_000,
            duration_secs: 60,
        },
    )
    .await
    .must();
    assert_eq!(t2_cdr.amount_micros, 2_000_000);
    let t3_cdr = billing::settle_answered_call(
        &state,
        billing::SettleCall {
            tenant_id: 3,
            campaign_id: "iso-campaign",
            campaign_call_id: "iso-call-1",
            rustpbx_call_id: Some("wire-t3"),
            trunk: "carrier-a",
            called_number: "13800138000",
            started_at_ms: now - 120_000,
            answered_at_ms: now - 119_000,
            ended_at_ms: now - 60_000,
            duration_secs: 60,
        },
    )
    .await
    .must();
    assert_eq!(t3_cdr.tenant_id, 3);
    assert_eq!(t3_cdr.amount_micros, 0);

    // Rate rules: tenant 3 cannot list/delete tenant 2's rule, and a spoofed
    // tenant_id in the body is ignored.
    let (status, listed) = call(&app, "GET", "/billing/rate-rules", "tenant3", None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert!(listed["rate_rules"].as_array().must().is_empty());
    let (status, _) = call(
        &app,
        "DELETE",
        &format!("/billing/rate-rules/{rule_id}"),
        "tenant3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, spoofed) = call(
        &app,
        "POST",
        "/billing/rate-rules",
        "tenant3",
        Some(json!({
            "tenant_id": 2,
            "trunk": "carrier-a",
            "called_prefix": "138",
            "rate_per_minute_micros": 1,
            "currency": "CNY"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{spoofed}");
    let (status, created) = call(
        &app,
        "POST",
        "/billing/rate-rules",
        "tenant3",
        Some(json!({
            "trunk": "carrier-a",
            "called_prefix": "138",
            "rate_per_minute_micros": 1,
            "currency": "CNY"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["tenant_id"], 3);
    let (status, listed) = call(&app, "GET", "/billing/rate-rules", "tenant2", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["rate_rules"].as_array().must().len(), 1);
    assert_eq!(listed["rate_rules"][0]["id"], rule_id);

    // Quota: tenant 3 starts unlimited; a spoofed PUT is rejected and only
    // writes tenant 3 when it uses its own token.
    let (status, t3_quota) = call(&app, "GET", "/billing/quota", "tenant3", None).await;
    assert_eq!(status, StatusCode::OK, "{t3_quota}");
    assert_eq!(t3_quota["unlimited"], true);
    let (status, spoofed) = call(
        &app,
        "PUT",
        "/billing/quota",
        "tenant3",
        Some(json!({ "tenant_id": 2, "limit_micros": 1, "currency": "CNY" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{spoofed}");
    let (status, t3_set) = call(
        &app,
        "PUT",
        "/billing/quota",
        "tenant3",
        Some(json!({ "limit_micros": 1, "currency": "CNY" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{t3_set}");
    assert_eq!(t3_set["tenant_id"], 3);
    assert_eq!(t3_set["limit_micros"], 1);
    assert_eq!(t3_set["used_micros"], 0);
    let (status, t2_quota) = call(&app, "GET", "/billing/quota", "tenant2", None).await;
    assert_eq!(status, StatusCode::OK, "{t2_quota}");
    assert_eq!(t2_quota["quota"]["tenant_id"], 2);
    assert_eq!(t2_quota["quota"]["limit_micros"], 5_000_000);
    assert_eq!(t2_quota["quota"]["used_micros"], 2_000_000);

    // CDRs, usage report and mediation export only ever expose the caller's
    // tenant, even when tenant_id is spoofed in the query string.
    let (status, cdrs) = call(
        &app,
        "GET",
        "/billing/cdrs?tenant_id=3",
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cdrs}");
    let rows = cdrs["cdrs"].as_array().must();
    assert_eq!(rows.len(), 1, "{cdrs}");
    assert_eq!(rows[0]["tenant_id"], 2);
    let (status, cdrs) = call(
        &app,
        "GET",
        "/billing/cdrs?tenant_id=2",
        "tenant3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cdrs}");
    let rows = cdrs["cdrs"].as_array().must();
    assert_eq!(rows.len(), 1, "{cdrs}");
    assert_eq!(rows[0]["tenant_id"], 3);

    let (status, report) = call(
        &app,
        "GET",
        "/billing/reports/usage?tenant_id=3",
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["total_calls"], 1, "{report}");
    assert_eq!(report["total_amount_micros"], 2_000_000, "{report}");
    let (status, report) = call(
        &app,
        "GET",
        "/billing/reports/usage?tenant_id=2",
        "tenant3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["total_calls"], 1, "{report}");
    assert_eq!(report["total_amount_micros"], 0, "{report}");

    let (status, exported) = call(
        &app,
        "GET",
        "/billing/mediation/export?tenant_id=2&format=json",
        "tenant3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{exported}");
    let rows = exported["cdrs"].as_array().must();
    assert_eq!(rows.len(), 1, "{exported}");
    assert_eq!(rows[0]["tenant_id"], 3);
    let csv_request = Request::builder()
        .method("GET")
        .uri("/billing/mediation/export?tenant_id=2&format=csv")
        .header("x-campaign-token", "tenant3")
        .body(Body::empty())
        .must();
    let csv_response = app.clone().oneshot(csv_request).await.must();
    assert_eq!(csv_response.status(), StatusCode::OK);
    let csv_bytes = to_bytes(csv_response.into_body(), usize::MAX).await.must();
    let csv = String::from_utf8(csv_bytes.to_vec()).must();
    assert!(csv.contains("iso-call-1"), "{csv}");
    assert!(!csv.contains("2000000"), "tenant 2 amount leaked: {csv}");
    assert!(!csv.contains("wire-t2"), "tenant 2 CDR leaked: {csv}");

    // Outbox and webhook deliveries: tenant 3 cannot see or retry tenant 2's rows.
    let (status, outbox) = call(&app, "GET", "/billing/outbox", "tenant2", None).await;
    assert_eq!(status, StatusCode::OK, "{outbox}");
    let t2_outbox = outbox["outbox"]
        .as_array()
        .must()
        .iter()
        .find(|row| row["tenant_id"] == 2)
        .must()
        .clone();
    let t2_outbox_id = t2_outbox["id"].as_str().must().to_string();
    let (status, outbox) = call(
        &app,
        "GET",
        "/billing/outbox?tenant_id=2",
        "tenant3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{outbox}");
    let rows = outbox["outbox"].as_array().must();
    assert_eq!(rows.len(), 1, "{outbox}");
    assert_eq!(rows[0]["tenant_id"], 3);
    assert_ne!(rows[0]["id"], t2_outbox_id);
    let (status, _) = call(
        &app,
        "POST",
        &format!("/billing/outbox/{t2_outbox_id}/retry"),
        "tenant3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, retried) = call(
        &app,
        "POST",
        &format!("/billing/outbox/{t2_outbox_id}/retry"),
        "tenant2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{retried}");

    let (status, deliveries) =
        call(&app, "GET", "/billing/webhook-deliveries", "tenant2", None).await;
    assert_eq!(status, StatusCode::OK, "{deliveries}");
    let t2_delivery = deliveries["deliveries"]
        .as_array()
        .must()
        .iter()
        .find(|row| row["tenant_id"] == 2 && row["subscription_id"] == sub_id)
        .must()
        .clone();
    let t2_delivery_id = t2_delivery["id"].as_str().must().to_string();
    let (status, deliveries) = call(
        &app,
        "GET",
        &format!("/billing/webhook-deliveries?subscription_id={sub_id}"),
        "tenant3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{deliveries}");
    assert!(deliveries["deliveries"].as_array().must().is_empty());
    let (status, _) = call(
        &app,
        "POST",
        &format!("/billing/webhook-deliveries/{t2_delivery_id}/retry"),
        "tenant3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Webhook subscription management is tenant-scoped as well.
    let (status, _) = call(
        &app,
        "PATCH",
        &format!("/billing/webhook-subscriptions/{sub_id}"),
        "tenant3",
        Some(json!({ "active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        &app,
        "DELETE",
        &format!("/billing/webhook-subscriptions/{sub_id}"),
        "tenant3",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, listed) =
        call(&app, "GET", "/billing/webhook-subscriptions", "tenant2", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["subscriptions"].as_array().must().len(), 1);
    let (status, listed) =
        call(&app, "GET", "/billing/webhook-subscriptions", "tenant3", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(listed["subscriptions"].as_array().must().is_empty());
}
