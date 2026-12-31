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
use rustpbx_campaign::{
    CampaignConfig, billing, config::BootstrapTokenConfig, router, state::CampaignState,
};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
use tower::ServiceExt;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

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
        builder = builder.header("authorization", format!("Bearer {token}"));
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

fn script_body() -> Value {
    json!({
        "name": "secure script",
        "content": {
            "schema": "script.v1",
            "sections": { "greeting": "hi", "qualification": [], "closing": "bye" },
            "variables": []
        }
    })
}

#[tokio::test]
async fn scope_enforcement_and_token_revocation() {
    let app = router(test_config());

    let (status, issued) = call(
        &app,
        "POST",
        "/admin/tenants/2/tokens",
        Some("platform"),
        Some(json!({ "name": "readonly", "scopes": ["campaign:read"] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{issued}");
    let readonly = issued["token"].as_str().must().to_string();
    assert!(readonly.starts_with("pbx_"));
    let token_id = issued["id"].as_str().must().to_string();
    assert_eq!(issued["tenant_id"], 2);
    assert_eq!(issued["token_prefix"], readonly[..12]);

    let (status, _) = call(&app, "GET", "/scripts", Some(&readonly), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(
        &app,
        "POST",
        "/scripts",
        Some(&readonly),
        Some(script_body()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // List exposes only metadata, never the secret or its hash.
    let (status, list) = call(
        &app,
        "GET",
        "/admin/tenants/2/tokens",
        Some("platform"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let tokens = list["tokens"].as_array().must();
    assert!(tokens.iter().any(|row| row["id"] == token_id));
    assert!(tokens.iter().all(|row| row.get("token").is_none()));
    assert!(tokens.iter().all(|row| row.get("token_hash").is_none()));

    let (status, revoked) = call(
        &app,
        "DELETE",
        &format!("/admin/tenants/2/tokens/{token_id}"),
        Some("platform"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{revoked}");
    assert_eq!(revoked["revoked"], true);

    let (status, _) = call(&app, "GET", "/scripts", Some(&readonly), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn expired_tokens_are_rejected() {
    let app = router(test_config());
    let expires_at = now_ms() + 1_500;
    let (status, issued) = call(
        &app,
        "POST",
        "/admin/tenants/2/tokens",
        Some("platform"),
        Some(json!({
            "name": "short-lived",
            "scopes": ["campaign:read"],
            "expires_at": expires_at
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{issued}");
    let token = issued["token"].as_str().must().to_string();
    let (status, _) = call(&app, "GET", "/scripts", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(1_600)).await;
    let (status, _) = call(&app, "GET", "/scripts", Some(&token), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = call(
        &app,
        "POST",
        "/admin/tenants/2/tokens",
        Some("platform"),
        Some(json!({
            "name": "already-expired",
            "scopes": ["campaign:read"],
            "expires_at": now_ms() - 1
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn tenant_admin_cannot_cross_tenant_and_disabled_tenant_is_rejected() {
    let app = router(test_config());

    let (status, _) = call(&app, "GET", "/admin/tenants", Some("t2"), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = call(
        &app,
        "POST",
        "/admin/tenants/3/tokens",
        Some("t2"),
        Some(json!({ "name": "steal", "scopes": ["campaign:read"] })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, me) = call(&app, "GET", "/admin/me", Some("t2"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["tenant_id"], 2);
    assert_eq!(me["platform"], false);

    let (status, created) = call(
        &app,
        "POST",
        "/admin/tenants",
        Some("platform"),
        Some(json!({ "name": "acme" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let new_id = created["tenant"]["id"].as_i64().must();
    assert!(new_id > 3);

    let (status, updated) = call(
        &app,
        "PATCH",
        "/admin/tenants/3",
        Some("platform"),
        Some(json!({ "status": "disabled" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["tenant"]["status"], "disabled");
    let (status, _) = call(&app, "GET", "/scripts", Some("t3"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = call(
        &app,
        "PATCH",
        "/admin/tenants/1",
        Some("platform"),
        Some(json!({ "status": "disabled" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = call(
        &app,
        "POST",
        "/admin/tenants/2/tokens",
        Some("platform"),
        Some(json!({ "name": "bad", "scopes": ["campaign:raed"] })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = call(
        &app,
        "POST",
        "/admin/tenants/2/tokens",
        Some("platform"),
        Some(json!({ "name": "bad", "scopes": ["campaign:read"], "tenant_id": 3 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn admin_mutations_audit_atomically_without_duplicates_or_secrets() {
    let app = router(test_config());

    let (status, created) = call(
        &app,
        "POST",
        "/admin/tenants",
        Some("platform"),
        Some(json!({ "name": "audited-co" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");

    let (status, issued) = call(
        &app,
        "POST",
        "/admin/tenants/2/tokens",
        Some("platform"),
        Some(json!({ "name": "audited-token", "scopes": ["campaign:read"] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{issued}");
    let plaintext = issued["token"].as_str().must().to_string();
    let token_id = issued["id"].as_str().must().to_string();

    let (status, _) = call(
        &app,
        "PATCH",
        "/admin/tenants/1",
        Some("platform"),
        Some(json!({ "status": "disabled" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, audit) = call(
        &app,
        "GET",
        "/admin/audit?tenant_id=1&limit=50",
        Some("platform"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{audit}");
    let entries = audit["entries"].as_array().must();
    let created_entries: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry["action"] == "POST /admin/tenants")
        .collect();
    assert_eq!(created_entries.len(), 1, "{audit}");
    assert_eq!(created_entries[0]["detail"]["status"], 201);
    assert_eq!(created_entries[0]["detail"]["tenant_name"], "audited-co");

    let token_entries: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry["action"] == "POST /admin/tenants/2/tokens")
        .collect();
    assert_eq!(token_entries.len(), 1, "{audit}");
    assert_eq!(token_entries[0]["detail"]["status"], 201);
    assert_eq!(token_entries[0]["detail"]["target_tenant_id"], 2);
    assert_eq!(token_entries[0]["detail"]["token_name"], "audited-token");

    let failed_patch: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry["action"] == "PATCH /admin/tenants/1")
        .collect();
    assert_eq!(failed_patch.len(), 1, "{audit}");
    assert_eq!(failed_patch[0]["detail"]["status"], 400);

    let raw = audit.to_string();
    assert!(!raw.contains(&plaintext), "audit leaked a plaintext token");
    assert!(!raw.contains("token_hash"), "audit leaked token hash field");

    let (status, _) = call(
        &app,
        "DELETE",
        &format!("/admin/tenants/2/tokens/{token_id}"),
        Some("platform"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, audit) = call(&app, "GET", "/admin/audit?limit=50", Some("platform"), None).await;
    assert_eq!(status, StatusCode::OK, "{audit}");
    let entries = audit["entries"].as_array().must();
    assert!(entries.iter().any(|entry| {
        entry["action"] == format!("DELETE /admin/tenants/2/tokens/{token_id}")
            && entry["detail"]["status"] == 200
            && entry["detail"]["token_id"] == token_id
    }));
}

#[tokio::test]
async fn mutations_are_audited_without_leaking_secrets() {
    let app = router(test_config());

    let (status, issued) = call(
        &app,
        "POST",
        "/admin/tenants/2/tokens",
        Some("platform"),
        Some(json!({ "name": "audited", "scopes": ["campaign:read"] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{issued}");
    let plaintext = issued["token"].as_str().must().to_string();

    let (status, _) = call(&app, "POST", "/scripts", Some("t2"), Some(script_body())).await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, audit) = call(
        &app,
        "GET",
        "/admin/audit?tenant_id=2",
        Some("platform"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{audit}");
    let entries = audit["entries"].as_array().must();
    assert!(entries.iter().any(|entry| {
        entry["tenant_id"] == 2
            && entry["action"] == "POST /scripts"
            && entry["detail"]["status"] == 201
    }));
    let raw = audit.to_string();
    assert!(!raw.contains(&plaintext), "audit leaked a plaintext token");
    assert!(!raw.contains("token_hash"), "audit leaked token hash field");

    let (status, _) = call(&app, "GET", "/admin/audit", Some("t2"), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
#[ignore = "requires RUSTPBX_TEST_POSTGRES_URL pointing at a disposable database"]
async fn postgres_migrations_auth_and_campaign_flow() {
    let url = std::env::var("RUSTPBX_TEST_POSTGRES_URL").must();
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let platform_token = format!("pg-platform-{suffix}");
    let t2_token = format!("pg-t2-{suffix}");
    let mut config = test_config();
    config.database_url = url.clone();
    config.bootstrap_tokens = vec![
        bootstrap(
            &platform_token,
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
        bootstrap(
            &t2_token,
            2,
            vec![
                "campaign:read",
                "campaign:write",
                "billing:read",
                "billing:write",
            ],
        ),
    ];

    // This test targets a disposable PostgreSQL database: start from a clean
    // campaign schema so migration changes are always validated from scratch.
    sqlx::any::install_default_drivers();
    let reset_pool = sqlx::any::AnyPoolOptions::new()
        .max_connections(1)
        .connect(&config.database_url)
        .await
        .must();
    for table in [
        "campaign_script_version",
        "campaign_script",
        "campaign_flow_version",
        "campaign_flow",
        "campaign_target",
        "campaign_call_event",
        "campaign_call_summary",
        "campaign_call",
        "campaign_webhook_event",
        "campaign_dnc",
        "campaign_pacing_event",
        "campaign",
        "billing_rate_rule",
        "billing_quota",
        "billing_cdr",
        "billing_webhook_outbox",
        "billing_webhook_delivery",
        "billing_webhook_subscription",
        "_sqlx_migrations",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP TABLE IF EXISTS {table} CASCADE"
        )))
        .execute(&reset_pool)
        .await
        .must();
    }
    reset_pool.close().await;

    let billing_state = CampaignState::connect(config.clone()).must();
    let app = router(config);

    let (status, me) = call(&app, "GET", "/admin/me", Some(&platform_token), None).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(me["platform"], true);
    assert_eq!(me["tenant_id"], 1);

    // Script + campaign + target flow through the AnyPool helpers.
    let (status, script) = call(
        &app,
        "POST",
        "/scripts",
        Some(&t2_token),
        Some(script_body()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{script}");
    let script_id = script["id"].as_str().must();
    let (status, detail) = call(
        &app,
        "GET",
        &format!("/scripts/{script_id}"),
        Some(&t2_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let version_id = detail["versions"][0]["id"].as_str().must();

    let (status, campaign) = call(
        &app,
        "POST",
        "/campaigns",
        Some(&t2_token),
        Some(json!({
            "name": "pg campaign",
            "script_version_id": version_id,
            "max_concurrent": 2
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{campaign}");
    let campaign_id = campaign["id"].as_str().must();

    let (status, imported) = call(
        &app,
        "POST",
        &format!("/campaigns/{campaign_id}/targets"),
        Some(&t2_token),
        Some(json!([
            { "phone": "13800000000", "display_name": "A", "vars": {} },
            { "phone": "13800000000", "display_name": "dup", "vars": {} },
            { "phone": "13800000001", "display_name": "B", "vars": {} }
        ])),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{imported}");
    assert_eq!(imported["inserted"], 2);

    let (status, targets) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/targets"),
        Some(&t2_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{targets}");
    assert_eq!(targets.as_array().must().len(), 2);

    let (status, dnc) = call(
        &app,
        "POST",
        "/dnc",
        Some(&t2_token),
        Some(json!({ "phone": "13800000001", "reason": "asked" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{dnc}");
    let (status, dnc_list) = call(&app, "GET", "/dnc", Some(&t2_token), None).await;
    assert_eq!(status, StatusCode::OK, "{dnc_list}");
    assert!(!dnc_list.as_array().must().is_empty());

    let (status, stats) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/stats"),
        Some(&t2_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{stats}");
    assert_eq!(stats["total_targets"], 2);

    let (status, timeseries) = call(
        &app,
        "GET",
        &format!("/campaigns/{campaign_id}/timeseries?bucket_ms=60000"),
        Some(&t2_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{timeseries}");

    let (status, script_version) = call(
        &app,
        "POST",
        &format!("/scripts/{script_id}/versions"),
        Some(&t2_token),
        Some(json!({ "content": script_body()["content"] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{script_version}");
    assert_eq!(script_version["version"], 2);

    let flow_content = json!({
        "schema": "flow.v1",
        "engine": "realtime",
        "preset": "sales_realtime",
        "overrides": { "voice": "alloy" },
        "instructions_template": "请联系{{contact}}"
    });
    let (status, flow) = call(
        &app,
        "POST",
        "/flows",
        Some(&t2_token),
        Some(json!({ "name": "pg flow", "content": flow_content })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{flow}");
    let flow_id = flow["id"].as_str().must();
    let (status, flow_version) = call(
        &app,
        "POST",
        &format!("/flows/{flow_id}/versions"),
        Some(&t2_token),
        Some(json!({ "content": flow_content })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{flow_version}");
    assert_eq!(flow_version["version"], 2);

    for suffix_path in [
        "calls",
        "events",
        "frequency",
        "alerts",
        "pacing",
        "summaries",
        "export",
    ] {
        let (status, body) = call(
            &app,
            "GET",
            &format!("/campaigns/{campaign_id}/{suffix_path}"),
            Some(&t2_token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{suffix_path}: {body}");
    }

    // Billing rules/windows/tiers and reservation arithmetic on PostgreSQL.
    let (status, rule) = call(
        &app,
        "POST",
        "/billing/rate-rules",
        Some(&t2_token),
        Some(json!({
            "trunk": "carrier-pg",
            "called_prefix": "1380",
            "rate_per_minute_micros": 1_000_000,
            "connection_fee_micros": 100_000,
            "billing_increment_secs": 60,
            "timezone_offset_minutes": 480,
            "time_windows": [{
                "start_minute": 540,
                "end_minute": 1260,
                "rate_per_minute_micros": 2_000_000,
                "connection_fee_micros": 200_000
            }],
            "tiers": [
                { "from_secs": 0, "rate_per_minute_micros": 1_000_000 },
                { "from_secs": 120, "rate_per_minute_micros": 500_000 }
            ]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{rule}");
    assert_eq!(rule["time_windows"][0]["start_minute"], 540);
    assert_eq!(rule["tiers"][1]["from_secs"], 120);

    let (status, quota) = call(
        &app,
        "PUT",
        "/billing/quota",
        Some(&t2_token),
        Some(json!({ "limit_micros": 10_000_000 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{quota}");
    assert_eq!(quota["reserved_micros"], 0);

    sqlx::any::install_default_drivers();
    let pool = sqlx::any::AnyPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .must();
    assert!(billing::reserve_quota(&pool, 2, 4_000_000).await.must());
    assert!(billing::reserve_quota(&pool, 2, 4_000_000).await.must());
    assert!(!billing::reserve_quota(&pool, 2, 4_000_000).await.must());
    billing::release_quota(&pool, 2, 4_000_000).await.must();
    assert!(billing::reserve_quota(&pool, 2, 4_000_000).await.must());
    billing::release_quota(&pool, 2, 4_000_000).await.must();
    let stored = billing::get_quota(&pool, 2)
        .await
        .must()
        .must();
    assert_eq!(stored.reserved_micros, 4_000_000);
    pool.close().await;

    // Settlement on PostgreSQL: campaign + main PBX CDR share the ledger,
    // freeze immutable rows, charge quota and remain idempotent.
    billing_state.ensure_migrated().await.must();
    let campaign_cdr = billing::settle_answered_call(
        &billing_state,
        billing::SettleCall {
            tenant_id: 2,
            campaign_id: "pg-camp",
            campaign_call_id: "pg-call-1",
            rustpbx_call_id: Some("pg-wire-1"),
            trunk: "carrier-pg",
            called_number: "13800000000",
            started_at_ms: 37_799_000,
            answered_at_ms: 37_800_000,
            ended_at_ms: 37_860_000,
            duration_secs: 60,
        },
    )
    .await
    .must();
    assert_eq!(campaign_cdr.source, "campaign");
    assert_eq!(campaign_cdr.amount_micros, 1_200_000);
    let pbx_cdr = billing::settle_pbx_call(
        &billing_state,
        billing::PbxSettleCall {
            tenant_id: 2,
            call_key: "pg-pbx-1:37800000",
            rustpbx_call_id: Some("pg-pbx-1"),
            trunk: "carrier-pg",
            called_number: "13800000001",
            started_at_ms: 37_799_000,
            answered_at_ms: 37_800_000,
            ended_at_ms: 37_860_000,
            duration_secs: 60,
        },
    )
    .await
    .must();
    assert_eq!(pbx_cdr.source, "pbx");
    assert_eq!(pbx_cdr.campaign_call_id, "pbx:pg-pbx-1:37800000");
    assert_eq!(pbx_cdr.amount_micros, 1_200_000);
    let replay = billing::settle_pbx_call(
        &billing_state,
        billing::PbxSettleCall {
            tenant_id: 2,
            call_key: "pg-pbx-1:37800000",
            rustpbx_call_id: Some("pg-pbx-1"),
            trunk: "carrier-pg",
            called_number: "13800000001",
            started_at_ms: 37_799_000,
            answered_at_ms: 37_800_000,
            ended_at_ms: 37_860_000,
            duration_secs: 60,
        },
    )
    .await
    .must();
    assert_eq!(replay.id, pbx_cdr.id);
    let settled_quota = billing::get_quota(&billing_state.pool, 2)
        .await
        .must()
        .must();
    assert_eq!(settled_quota.used_micros, 2_400_000);
    let frozen = billing::list_cdrs(&billing_state.pool, 2, None, 10)
        .await
        .must();
    assert_eq!(frozen.len(), 2);
    assert!(
        billing::list_cdrs(&billing_state.pool, 2, Some("pbx"), 10)
            .await
            .must()
            .len()
            == 1
    );

    let (status, report) = call(
        &app,
        "GET",
        "/billing/reports/usage?group_by=day",
        Some(&t2_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["total_calls"], 2);
    assert_eq!(report["total_amount_micros"], 2_400_000);
    let (status, exported) = call(
        &app,
        "GET",
        "/billing/mediation/export?format=json",
        Some(&t2_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{exported}");
    assert!(exported["cdrs"].is_array());

    let (status, paused) = call(
        &app,
        "POST",
        &format!("/campaigns/{campaign_id}/pause"),
        Some(&t2_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{paused}");
    let (status, cancelled) = call(
        &app,
        "POST",
        &format!("/campaigns/{campaign_id}/cancel"),
        Some(&t2_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");

    // Admin tenant/token lifecycle on PostgreSQL.
    let (status, created) = call(
        &app,
        "POST",
        "/admin/tenants",
        Some(&platform_token),
        Some(json!({ "name": format!("pg-org-{suffix}") })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let tenant_id = created["tenant"]["id"].as_i64().must();

    let (status, issued) = call(
        &app,
        "POST",
        &format!("/admin/tenants/{tenant_id}/tokens"),
        Some(&platform_token),
        Some(json!({ "name": "readonly", "scopes": ["campaign:read"] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{issued}");
    let readonly = issued["token"].as_str().must().to_string();
    let token_id = issued["id"].as_str().must().to_string();
    let (status, _) = call(&app, "GET", "/scripts", Some(&readonly), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &app,
        "POST",
        "/scripts",
        Some(&readonly),
        Some(script_body()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &app,
        "DELETE",
        &format!("/admin/tenants/{tenant_id}/tokens/{token_id}"),
        Some(&platform_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "GET", "/scripts", Some(&readonly), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, audit) = call(
        &app,
        "GET",
        "/admin/audit?limit=20",
        Some(&platform_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{audit}");
}
