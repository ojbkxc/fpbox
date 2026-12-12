//! The one error shape every endpoint returns.
//!
//! `{"code": "…", "detail": "…"}` — the desktop's `cloud_errors` classifier
//! reads the `code` out of a body, so the machine string reaches the UI's
//! locale table instead of raw English. Statuses follow what the client maps:
//! 401/403 credential, 404 gone, 409 not drivable, 429 too many attachments,
//! 503 no capacity.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

#[derive(Debug, Clone)]
pub struct ApiError {
  pub status: StatusCode,
  pub code: &'static str,
  pub detail: String,
}

#[derive(Serialize)]
struct Body<'a> {
  code: &'a str,
  detail: &'a str,
}

impl ApiError {
  pub fn new(status: StatusCode, code: &'static str, detail: impl Into<String>) -> Self {
    Self {
      status,
      code,
      detail: detail.into(),
    }
  }

  pub fn unauthorized(detail: impl Into<String>) -> Self {
    Self::new(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", detail)
  }

  pub fn forbidden(detail: impl Into<String>) -> Self {
    Self::new(StatusCode::FORBIDDEN, "FORBIDDEN", detail)
  }

  pub fn not_found(code: &'static str, detail: impl Into<String>) -> Self {
    Self::new(StatusCode::NOT_FOUND, code, detail)
  }

  pub fn conflict(code: &'static str, detail: impl Into<String>) -> Self {
    Self::new(StatusCode::CONFLICT, code, detail)
  }

  pub fn bad_request(code: &'static str, detail: impl Into<String>) -> Self {
    Self::new(StatusCode::BAD_REQUEST, code, detail)
  }

  pub fn too_many(code: &'static str, detail: impl Into<String>) -> Self {
    Self::new(StatusCode::TOO_MANY_REQUESTS, code, detail)
  }

  pub fn unavailable(code: &'static str, detail: impl Into<String>) -> Self {
    Self::new(StatusCode::SERVICE_UNAVAILABLE, code, detail)
  }

  pub fn internal(detail: impl Into<String>) -> Self {
    Self::new(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR", detail)
  }
}

impl std::fmt::Display for ApiError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{} ({}): {}", self.status, self.code, self.detail)
  }
}

impl std::error::Error for ApiError {}

impl IntoResponse for ApiError {
  fn into_response(self) -> Response {
    (
      self.status,
      Json(Body {
        code: self.code,
        detail: &self.detail,
      }),
    )
      .into_response()
  }
}

impl From<rusqlite::Error> for ApiError {
  fn from(value: rusqlite::Error) -> Self {
    Self::internal(format!("sqlite: {value}"))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_body_carries_the_machine_code_the_desktop_classifies() {
    let error = ApiError::conflict("REMOTE_SESSION_NOT_DRIVABLE", "still provisioning");
    assert_eq!(error.status, StatusCode::CONFLICT);
    assert_eq!(error.code, "REMOTE_SESSION_NOT_DRIVABLE");
    assert!(error.to_string().contains("still provisioning"));
  }
}
