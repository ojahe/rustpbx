//! Operations Copilot: answers operator questions using the tenant's
//! configured LLM provider (server default when unset) with a small
//! tenant-scoped metrics summary as context. Read-only: never executes
//! actions, never returns credentials.

use crate::ai::{chat_completion, load_tenant_selection};
use crate::console::config_helpers::json_error;
use crate::console::middleware::AuthRequired;
use crate::console::tenant;
use crate::console::ConsoleState;
use crate::models::call_record::{Column as CallRecordColumn, Entity as CallRecordEntity};
use crate::models::extension::{Column as ExtensionColumn, Entity as ExtensionEntity};
use crate::models::routing::{Column as RouteColumn, Entity as RouteEntity};
use crate::models::sip_trunk::{Column as TrunkColumn, Entity as TrunkEntity};
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use chrono::{Duration as ChronoDuration, Utc};
use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use tracing::warn;

const COPILOT_QUESTION_MAX_CHARS: usize = 1000;
const COPILOT_MAX_RESPONSE_TOKENS: u32 = 500;
const COPILOT_MAX_CONTEXT_CALLS_WINDOW_HOURS: i64 = 24;

pub fn urls() -> Router<Arc<ConsoleState>> {
    Router::new().route("/copilot/ask", post(ask_copilot))
}

pub fn api_urls() -> Router<Arc<ConsoleState>> {
    Router::new().route("/copilot/ask", post(ask_copilot))
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CopilotAskPayload {
    #[serde(default)]
    pub question: String,
}

fn bad_request(message: impl Into<String>) -> Response {
    json_error(StatusCode::BAD_REQUEST, message)
}

#[derive(Debug, Clone, Default, serde::Serialize)]
struct CopilotContext {
    tenant_id: i64,
    extensions: u64,
    active_trunks: u64,
    active_routes: u64,
    calls_last_24h: u64,
    calls_by_status: Vec<(String, i64)>,
}

async fn build_context(
    state: &ConsoleState,
    tenant_id: i64,
) -> Result<CopilotContext, Response> {
    let db_error = |err: sea_orm::DbErr| {
        warn!("copilot context query failed: {}", err);
        json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to load copilot context",
        )
    };
    let extensions = ExtensionEntity::find()
        .filter(ExtensionColumn::TenantId.eq(tenant_id))
        .count(state.db())
        .await
        .map_err(db_error)?;
    let active_trunks = TrunkEntity::find()
        .filter(TrunkColumn::TenantId.eq(tenant_id))
        .filter(TrunkColumn::IsActive.eq(true))
        .count(state.db())
        .await
        .map_err(db_error)?;
    let active_routes = RouteEntity::find()
        .filter(RouteColumn::TenantId.eq(tenant_id))
        .filter(RouteColumn::IsActive.eq(true))
        .count(state.db())
        .await
        .map_err(db_error)?;
    let since = Utc::now() - ChronoDuration::hours(COPILOT_MAX_CONTEXT_CALLS_WINDOW_HOURS);
    let calls_last_24h = CallRecordEntity::find()
        .filter(CallRecordColumn::TenantId.eq(tenant_id))
        .filter(CallRecordColumn::StartedAt.gte(since))
        .count(state.db())
        .await
        .map_err(db_error)?;
    let calls_by_status = CallRecordEntity::find()
        .filter(CallRecordColumn::TenantId.eq(tenant_id))
        .filter(CallRecordColumn::StartedAt.gte(since))
        .select_only()
        .column(CallRecordColumn::Status)
        .column_as(CallRecordColumn::Id.count(), "count")
        .group_by(CallRecordColumn::Status)
        .into_tuple::<(String, i64)>()
        .all(state.db())
        .await
        .map_err(db_error)?;
    Ok(CopilotContext {
        tenant_id,
        extensions,
        active_trunks,
        active_routes,
        calls_last_24h,
        calls_by_status,
    })
}

pub async fn ask_copilot(
    State(state): State<Arc<ConsoleState>>,
    AuthRequired(user): AuthRequired,
    axum::extract::Json(payload): axum::extract::Json<CopilotAskPayload>,
) -> Response {
    if let Err(resp) = state.require_permission(&user, "dashboard", "read").await {
        return resp;
    }
    let question = payload.question.trim();
    if question.is_empty() {
        return bad_request("question is required");
    }
    if question.chars().count() > COPILOT_QUESTION_MAX_CHARS {
        return bad_request(format!(
            "question must be at most {COPILOT_QUESTION_MAX_CHARS} characters"
        ));
    }
    let tenant_id = tenant::user_tenant_id(&user);
    let context = match build_context(&state, tenant_id).await {
        Ok(context) => context,
        Err(resp) => return resp,
    };
    let selection = match load_tenant_selection(state.db(), tenant_id).await {
        Ok(selection) => selection.unwrap_or_default(),
        Err(err) => {
            warn!("failed to load tenant AI settings: {}", err);
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to load AI settings",
            );
        }
    };
    let context_json = serde_json::to_string(&context).unwrap_or_else(|_| "{}".to_string());
    let system = format!(
        "You are the RustPBX console operations copilot for tenant {tenant_id}. \
         Answer concisely and only from the tenant-scoped metrics below. \
         Never reveal credentials, API keys or secrets. \
         Tenant metrics: {context_json}"
    );
    let ai = state.ai_config();
    match chat_completion(
        &ai,
        selection.llm_provider.as_deref(),
        selection.llm_model.as_deref(),
        &system,
        question,
        COPILOT_MAX_RESPONSE_TOKENS,
    )
    .await
    {
        Ok(output) => axum::Json(json!({
            "answer": output.content,
            "provider": output.provider,
            "model": output.model,
            "context": context,
        }))
        .into_response(),
        Err(crate::ai::AiCallError::NotConfigured { .. }) => json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "No LLM provider is configured",
        ),
        Err(error) => {
            warn!(tenant_id, error = %error, "copilot request failed");
            json_error(StatusCode::BAD_GATEWAY, "Copilot request failed")
        }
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
    use serde_json::Value;
    use crate::config::{AiConfig, LlmProviderConfig};
    use crate::console::handlers::test_helpers::{setup_state, superuser, unprivileged_user};
    use crate::models::extension::ActiveModel as ExtensionActiveModel;
    use axum::routing::post;
    use sea_orm::ActiveModelTrait;
    use sea_orm::ActiveValue::Set;

    async fn spawn_mock(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.must();
        let addr = listener.local_addr().must();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    fn llm_config(base_url: &str, default_url: Option<&str>) -> AiConfig {
        let provider = |name: &str, url: &str, key: &str| LlmProviderConfig {
            name: name.to_string(),
            kind: "openai_compatible".to_string(),
            base_url: url.to_string(),
            api_key: Some(key.to_string()),
            model: "gpt-4o-mini".to_string(),
            timeout_ms: 5000,
        };
        AiConfig {
            default_llm: Some(
                default_url
                    .map(|_| "llm-default".to_string())
                    .unwrap_or_else(|| "llm-tenant".to_string()),
            ),
            default_stt: None,
            default_tts: None,
            allow_tenant_selection: true,
            llm_providers: {
                let mut providers = vec![provider("llm-tenant", base_url, "sk-copilot-secret")];
                if let Some(url) = default_url {
                    providers.push(provider("llm-default", url, "sk-default-secret"));
                }
                providers
            },
            stt_providers: Vec::new(),
            tts_providers: Vec::new(),
        }
    }

    async fn response_json(response: Response) -> (StatusCode, String, Value) {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .must();
        let text = String::from_utf8_lossy(&bytes).to_string();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, text, value)
    }

    #[tokio::test]
    async fn copilot_answers_with_tenant_context_and_hides_secrets() {
        let state = setup_state().await;
        let llm_ok = spawn_mock(Router::new().route(
            "/v1/chat/completions",
            post(|headers: axum::http::HeaderMap| async move {
                let authorized = matches!(
                    headers
                        .get("authorization")
                        .and_then(|value| value.to_str().ok()),
                    Some("Bearer sk-copilot-secret") | Some("Bearer sk-default-secret")
                );
                axum::Json(json!({
                    "choices": [{
                        "message": {
                            "content": if authorized { "You have 1 extension." } else { "missing auth" }
                        }
                    }]
                }))
            }),
        ))
        .await;
        state.set_ai_config(llm_config(&format!("{llm_ok}/v1"), None));
        ExtensionActiveModel {
            tenant_id: Set(1),
            extension: Set("1001".to_string()),
            ..Default::default()
        }
        .insert(state.db())
        .await
        .must();

        let response = ask_copilot(
            State(state.clone()),
            AuthRequired(superuser()),
            axum::extract::Json(CopilotAskPayload {
                question: "How many extensions do we have?".to_string(),
            }),
        )
        .await;
        let (status, raw, body) = response_json(response).await;
        assert_eq!(status, StatusCode::OK, "body: {raw}");
        assert_eq!(body["answer"], "You have 1 extension.");
        assert_eq!(body["provider"], "llm-tenant");
        assert_eq!(body["model"], "gpt-4o-mini");
        assert_eq!(body["context"]["extensions"], 1);
        assert_eq!(body["context"]["calls_last_24h"], 0);
        assert!(!raw.contains("sk-copilot-secret"));

        // Validation and permission denial.
        let response = ask_copilot(
            State(state.clone()),
            AuthRequired(superuser()),
            axum::extract::Json(CopilotAskPayload {
                question: "   ".to_string(),
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let response = ask_copilot(
            State(state.clone()),
            AuthRequired(superuser()),
            axum::extract::Json(CopilotAskPayload {
                question: "x".repeat(COPILOT_QUESTION_MAX_CHARS + 1),
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let response = ask_copilot(
            State(state.clone()),
            AuthRequired(unprivileged_user()),
            axum::extract::Json(CopilotAskPayload {
                question: "hello".to_string(),
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        // Tenant-selected provider failure falls back to the server default.
        let llm_fail = spawn_mock(Router::new().route(
            "/v1/chat/completions",
            post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "upstream error") }),
        ))
        .await;
        let mut config = llm_config(&format!("{llm_fail}/v1"), Some(&format!("{llm_ok}/v1")));
        config.llm_providers.push(LlmProviderConfig {
            name: "unused".to_string(),
            kind: "local_gpu".to_string(),
            base_url: "http://127.0.0.1:9/v1".to_string(),
            api_key: None,
            model: "local".to_string(),
            timeout_ms: 1000,
        });
        state.set_ai_config(config);
        let response = ask_copilot(
            State(state.clone()),
            AuthRequired(superuser()),
            axum::extract::Json(CopilotAskPayload {
                question: "hello".to_string(),
            }),
        )
        .await;
        let (status, _, body) = response_json(response).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["provider"], "llm-default");
        assert_eq!(body["answer"], "You have 1 extension.");

        // All providers failing → 502 without leaking anything.
        let mut failing = llm_config(&format!("{llm_fail}/v1"), Some(&format!("{llm_fail}/v1")));
        failing.default_llm = Some("llm-default".to_string());
        state.set_ai_config(failing);
        let response = ask_copilot(
            State(state.clone()),
            AuthRequired(superuser()),
            axum::extract::Json(CopilotAskPayload {
                question: "hello".to_string(),
            }),
        )
        .await;
        let (status, raw, _) = response_json(response).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(!raw.contains("sk-"));

        // No provider configured → 503.
        state.set_ai_config(AiConfig::default());
        let response = ask_copilot(
            State(state),
            AuthRequired(superuser()),
            axum::extract::Json(CopilotAskPayload {
                question: "hello".to_string(),
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
