//! Error envelope matching `octop.api.app` exception handlers:
//! `{"error": {"code", "message", "details"}}` with the localized message.

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use octop_core::errors::OctopError;
use octop_core::locale::{self, Locale};
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub body: Value,
}

pub fn locale_from_headers(headers: &HeaderMap) -> Locale {
    locale::resolve_request_locale(headers.get("accept-language").and_then(|v| v.to_str().ok()))
}

impl ApiError {
    /// `OctopError` rendered with the request's locale (like `to_envelope(locale=...)`).
    pub fn octop(err: &OctopError, headers: &HeaderMap) -> Self {
        Self::octop_with_locale(err, locale_from_headers(headers))
    }

    pub fn octop_with_locale(err: &OctopError, locale: Locale) -> Self {
        let status = StatusCode::from_u16(err.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        ApiError {
            status,
            body: err.to_envelope(Some(locale.as_str())),
        }
    }

    pub fn plain(status: u16, body: Value) -> Self {
        ApiError {
            status: StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            body,
        }
    }

    /// FastAPI-style request validation failure (`{"detail": [...]}`).
    pub fn validation(msg: impl Into<String>) -> Self {
        ApiError::plain(
            422,
            json!({"detail": [{"loc": ["body"], "msg": msg.into(), "type": "value_error"}]}),
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

/// Convert an `OctopError` inside a handler that already resolved the locale.
pub fn err_with(err: OctopError, headers: &HeaderMap) -> ApiError {
    ApiError::octop(&err, headers)
}
