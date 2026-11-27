//! Error type for the viewer API. Every failure surfaces as a JSON body with a
//! stable `code` so the static viewer can render an actionable message.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use px_core::error::PxError;

#[derive(Debug, thiserror::Error)]
pub enum ViewError {
    #[error("{0}")]
    BadRequest(String),
    #[error("authentication required")]
    Unauthorized,
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Upstream(String),
    #[error("{0}")]
    Unavailable(String),
}

impl ViewError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Forbidden(_) => StatusCode::FORBIDDEN,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::Upstream(_) => StatusCode::BAD_GATEWAY,
            Self::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::BadRequest(_) => "BAD_REQUEST",
            Self::Unauthorized => "UNAUTHORIZED",
            Self::Forbidden(_) => "FORBIDDEN",
            Self::NotFound(_) => "NOT_FOUND",
            Self::Upstream(_) => "UPSTREAM_ERROR",
            Self::Unavailable(_) => "UNAVAILABLE",
        }
    }
}

impl From<PxError> for ViewError {
    fn from(error: PxError) -> Self {
        match error {
            PxError::PermissionDenied(message) => Self::Forbidden(message),
            PxError::RefNotFound(message) => Self::NotFound(message),
            PxError::ManifestNotFound(path) => Self::NotFound(format!("not found: {path}")),
            other => Self::Upstream(other.to_string()),
        }
    }
}

impl IntoResponse for ViewError {
    fn into_response(self) -> Response {
        if matches!(self, Self::Upstream(_) | Self::Unavailable(_)) {
            tracing::warn!(code = self.code(), error = %self, "viewer request failed");
        } else {
            tracing::debug!(code = self.code(), error = %self, "viewer request rejected");
        }
        (
            self.status(),
            Json(serde_json::json!({ "error": self.to_string(), "code": self.code() })),
        )
            .into_response()
    }
}
