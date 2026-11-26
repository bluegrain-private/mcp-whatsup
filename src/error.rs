use axum::{
    Json,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct Error {
    pub status: StatusCode,
    pub message: String,
}
pub type Result<T> = std::result::Result<T, Error>;
impl Error {
    pub fn classification(&self) -> &'static str {
        match self.status.as_u16() {
            400 => "invalid_request",
            401 => "authentication",
            402 => "trial_expired",
            403 => "permission",
            404 => "missing",
            409 => "conflict",
            429 => "rate_limit",
            503 => "capacity",
            _ => "internal",
        }
    }
    pub fn bad(s: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: s.into(),
        }
    }
    pub fn conflict(s: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: s.into(),
        }
    }
    pub fn busy(s: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: s.into(),
        }
    }
    pub fn limited(s: impl Into<String>) -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            message: s.into(),
        }
    }
    pub fn trial_expired() -> Self {
        Self { status:StatusCode::PAYMENT_REQUIRED, message:"Your 7-day trial has ended. Sync and new activity are paused; open Trial & billing for details.".into() }
    }
    pub fn denied() -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            message: "access denied".into(),
        }
    }
    pub fn missing() -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: "not found".into(),
        }
    }
    pub fn unauthorized() -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            message: "authentication required".into(),
        }
    }
    pub fn internal() -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "operation failed".into(),
        }
    }
}
impl From<sqlx::Error> for Error {
    fn from(_: sqlx::Error) -> Self {
        tracing::error!(kind = "database", "operation failed");
        Self::internal()
    }
}
impl From<anyhow::Error> for Error {
    fn from(_: anyhow::Error) -> Self {
        Self::internal()
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let mut r = (
            self.status,
            Json(json!({"error":self.message,"code":self.classification()})),
        )
            .into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            r.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                "Bearer resource_metadata=\"/.well-known/oauth-protected-resource/mcp\""
                    .parse()
                    .unwrap(),
            );
        }
        if matches!(
            self.status,
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
        ) {
            r.headers_mut()
                .insert(header::RETRY_AFTER, "10".parse().unwrap());
        }
        r
    }
}
