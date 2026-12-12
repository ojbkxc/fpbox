//! Bearer authentication for devices and the admin.
//!
//! One header, never a query parameter: a URL that grants control of a live
//! browser must never reach a proxy access log. Device tokens are looked up by
//! SHA-256 so the stored value cannot be replayed; the admin token is compared
//! without early exit.

use axum::extract::FromRequestParts;
use axum::http::HeaderMap;
use axum::http::request::Parts;
use relay_protocol::DeviceRole;
use sha2::{Digest, Sha256};
use std::sync::Arc;

use crate::{ApiError, AppState};

/// The token in `Authorization: Bearer …`, if there is one.
pub fn bearer_token(headers: &HeaderMap) -> Option<&str> {
  let value = headers
    .get(axum::http::header::AUTHORIZATION)?
    .to_str()
    .ok()?;
  let value = value.trim();
  value
    .strip_prefix("Bearer ")
    .or_else(|| value.strip_prefix("bearer "))
    .map(str::trim)
    .filter(|token| !token.is_empty())
}

pub fn hash_token(token: &str) -> String {
  hex::encode(Sha256::digest(token.as_bytes()))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
  if a.len() != b.len() {
    return false;
  }
  a.iter()
    .zip(b)
    .fold(0u8, |acc, (left, right)| acc | (left ^ right))
    == 0
}

/// The authenticated device behind a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
  pub role: DeviceRole,
  pub id: String,
}

impl Device {
  pub fn require_role(&self, role: DeviceRole) -> Result<(), ApiError> {
    if self.role == role {
      Ok(())
    } else {
      Err(ApiError::forbidden(format!(
        "this endpoint needs a {role} token, not a {} token",
        self.role
      )))
    }
  }
}

/// Resolve a bearer token to a live device row.
pub fn device_for_token(state: &AppState, token: &str) -> Result<Option<Device>, ApiError> {
  let hash = hash_token(token);
  if let Some(id) = state.db.controller_by_hash(&hash)? {
    return Ok(Some(Device {
      role: DeviceRole::Controller,
      id,
    }));
  }
  if let Some(host) = state.db.host_by_hash(&hash)? {
    return Ok(Some(Device {
      role: DeviceRole::Host,
      id: host.id,
    }));
  }
  Ok(None)
}

impl FromRequestParts<Arc<AppState>> for Device {
  type Rejection = ApiError;

  async fn from_request_parts(
    parts: &mut Parts,
    state: &Arc<AppState>,
  ) -> Result<Self, Self::Rejection> {
    let token = bearer_token(&parts.headers)
      .ok_or_else(|| ApiError::unauthorized("a Bearer token is required"))?;
    device_for_token(state, token)?
      .ok_or_else(|| ApiError::unauthorized("the token is unknown or revoked"))
  }
}

/// Whether the request carries the admin token.
pub fn is_admin(state: &AppState, headers: &HeaderMap) -> bool {
  let Some(expected) = state.config.admin_token.as_deref() else {
    return false;
  };
  bearer_token(headers).is_some_and(|token| constant_time_eq(token.as_bytes(), expected.as_bytes()))
}

/// Admin, or the device revoking itself.
pub fn may_revoke(
  state: &AppState,
  headers: &HeaderMap,
  role: DeviceRole,
  id: &str,
) -> Result<(), ApiError> {
  if is_admin(state, headers) {
    return Ok(());
  }
  let token =
    bearer_token(headers).ok_or_else(|| ApiError::unauthorized("a Bearer token is required"))?;
  let device = device_for_token(state, token)?
    .ok_or_else(|| ApiError::unauthorized("the token is unknown or revoked"))?;
  if device.role == role && device.id == id {
    Ok(())
  } else {
    Err(ApiError::forbidden(
      "only the admin or the device itself may revoke this credential",
    ))
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use axum::http::HeaderValue;

  #[test]
  fn the_bearer_prefix_is_read_and_a_bare_token_is_not() {
    let mut headers = HeaderMap::new();
    headers.insert(
      axum::http::header::AUTHORIZATION,
      HeaderValue::from_static("Bearer abc"),
    );
    assert_eq!(bearer_token(&headers), Some("abc"));
    headers.insert(
      axum::http::header::AUTHORIZATION,
      HeaderValue::from_static("bearer abc"),
    );
    assert_eq!(bearer_token(&headers), Some("abc"));
    headers.insert(
      axum::http::header::AUTHORIZATION,
      HeaderValue::from_static("abc"),
    );
    assert_eq!(bearer_token(&headers), None);
    assert_eq!(bearer_token(&HeaderMap::new()), None);
  }

  #[test]
  fn a_hash_is_stable_and_does_not_equal_its_input() {
    let hash = hash_token("fprc_secret");
    assert_eq!(hash.len(), 64);
    assert_eq!(hash, hash_token("fprc_secret"));
    assert_ne!(hash, hash_token("fprc_secret2"));
    assert!(!hash.contains("secret"));
  }

  #[test]
  fn constant_time_comparison_is_still_a_comparison() {
    assert!(constant_time_eq(b"abc", b"abc"));
    assert!(!constant_time_eq(b"abc", b"abz"));
    assert!(!constant_time_eq(b"abc", b"ab"));
  }
}
