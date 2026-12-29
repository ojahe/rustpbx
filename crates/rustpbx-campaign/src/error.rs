use axum::{
    Json,
    extract::{FromRequest, Request},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::de::DeserializeOwned;
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("unauthorized")]
    Unauthorized,
    #[error("forbidden")]
    Forbidden,
    #[error("not found")]
    NotFound,
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("tenant billing quota exceeded")]
    QuotaExceeded,
    #[error("internal error: {0}")]
    Internal(String),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Anyhow(#[from] anyhow::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "missing or invalid API token".to_string(),
            ),
            Self::Forbidden => (
                StatusCode::FORBIDDEN,
                "forbidden",
                "operation is not allowed for this tenant".to_string(),
            ),
            Self::NotFound => (
                StatusCode::NOT_FOUND,
                "not_found",
                "resource not found in this tenant".to_string(),
            ),
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, "bad_request", message),
            Self::Conflict(message) => (StatusCode::CONFLICT, "conflict", message),
            Self::QuotaExceeded => (
                StatusCode::PAYMENT_REQUIRED,
                "quota_exceeded",
                "tenant billing quota is exhausted".to_string(),
            ),
            Self::Internal(message) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "internal_error", message)
            }
            Self::Sqlx(error) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "database_error",
                error.to_string(),
            ),
            Self::Anyhow(error) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                error.to_string(),
            ),
            Self::Io(error) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "io_error",
                error.to_string(),
            ),
        };

        (
            status,
            Json(json!({
                "error": {
                    "code": code,
                    "message": message,
                }
            })),
        )
            .into_response()
    }
}

impl From<rustpbx_tenant::TenantError> for ApiError {
    fn from(error: rustpbx_tenant::TenantError) -> Self {
        use rustpbx_tenant::TenantError;
        match error {
            TenantError::Validation(message) => Self::BadRequest(message),
            TenantError::TenantNotFound | TenantError::TokenNotFound => Self::NotFound,
            TenantError::PlatformTenantProtected => Self::BadRequest(error.to_string()),
            TenantError::Sqlx(error) => Self::Sqlx(error),
        }
    }
}

pub type ApiResult<T> = std::result::Result<T, ApiError>;

/// JSON extractor that maps axum's plain-text rejections into the campaign
/// error envelope. Request structs use `deny_unknown_fields`, so a body that
/// carries `tenant_id` is rejected here with a JSON 400.
#[derive(Debug, Clone)]
pub struct JsonBody<T>(pub T);

impl<S, T> FromRequest<S> for JsonBody<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) => Err(ApiError::BadRequest(rejection.body_text())),
        }
    }
}
