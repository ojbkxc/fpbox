//! Pairing endpoints and controller revocation.
//!
//! The admin mints a short code; a device redeems it once for a long token.
//! Five wrong redemptions burn a code, so the eight-character secret is not an
//! unlimited guess. Every failure answers the same shape, whether the code was
//! unknown, expired, already used, or minted for the other role.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use relay_protocol::pairing::{
  DeviceRole, PAIRING_CODE_ALPHABET, PAIRING_CODE_LEN, PAIRING_CODE_TTL_SECS, PAIRING_MAX_ATTEMPTS,
  PairingCodeRequest, PairingCodeResponse, PairingRedeemRequest, PairingRedeemResponse,
  TOKEN_BYTES, normalize_code,
};
use std::sync::Arc;

use crate::auth::{hash_token, is_admin, may_revoke};
use crate::{ApiError, AppState, now_secs};

fn generate_code() -> String {
  (0..PAIRING_CODE_LEN)
    .map(|_| {
      let index = rand::random_range(0..PAIRING_CODE_ALPHABET.len());
      PAIRING_CODE_ALPHABET[index] as char
    })
    .collect()
}

fn generate_token(role: DeviceRole) -> String {
  let mut token = String::with_capacity(role.token_prefix().len() + TOKEN_BYTES * 2);
  token.push_str(role.token_prefix());
  for _ in 0..TOKEN_BYTES {
    token.push_str(&format!("{:02x}", rand::random::<u8>()));
  }
  token
}

/// Count a failed redemption and answer indistinguishably.
fn invalid(state: &AppState, code: &str, detail: &str) -> ApiError {
  if let Err(e) = state.db.bump_attempt(code, PAIRING_MAX_ATTEMPTS) {
    tracing::warn!(error = %e, "pairing attempt bookkeeping failed");
  }
  ApiError::bad_request("PAIRING_CODE_INVALID", detail)
}

/// `POST /api/pairing/codes` — admin only.
pub async fn mint(
  State(state): State<Arc<AppState>>,
  headers: HeaderMap,
  Json(request): Json<PairingCodeRequest>,
) -> Result<Json<PairingCodeResponse>, ApiError> {
  if state.config.admin_token.is_none() {
    return Err(ApiError::unavailable(
      "ADMIN_NOT_CONFIGURED",
      "FPBOX_ADMIN_TOKEN is not set; pairing codes cannot be minted",
    ));
  }
  if !is_admin(&state, &headers) {
    return Err(ApiError::unauthorized("the admin token is required"));
  }
  let code = generate_code();
  let expires_at = now_secs() + PAIRING_CODE_TTL_SECS;
  state
    .db
    .insert_code(&code, request.role.as_str(), expires_at)?;
  Ok(Json(PairingCodeResponse {
    code,
    role: request.role,
    expires_at,
  }))
}

/// `POST /api/pairing/redeem` — no authentication; the code IS the credential.
///
/// Answers a plain JSON object rather than the contract enum: the controller
/// answer carries two display-only extras (`protocol`, and `relay_name` when
/// the operator named the relay) that the desktop reads into its settings
/// card. The host answer keeps the contract shape byte for byte, because
/// `hostd` decodes it through `PairingRedeemResponse`.
pub async fn redeem(
  State(state): State<Arc<AppState>>,
  Json(request): Json<PairingRedeemRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
  let Some(code) = normalize_code(&request.code) else {
    return Err(ApiError::bad_request(
      "PAIRING_CODE_INVALID",
      "that is not a pairing code",
    ));
  };
  let Some(row) = state.db.code(&code)? else {
    return Err(ApiError::bad_request(
      "PAIRING_CODE_INVALID",
      "unknown or expired pairing code",
    ));
  };
  if row.used {
    return Err(invalid(&state, &code, "this pairing code has been used"));
  }
  if row.expires_at <= now_secs() {
    return Err(invalid(&state, &code, "this pairing code has expired"));
  }
  if row.role != request.role.as_str() {
    return Err(invalid(
      &state,
      &code,
      "this pairing code was minted for another role",
    ));
  }

  state.db.mark_code_used(&code)?;
  let trimmed = request.name.trim();
  let name = if trimmed.is_empty() {
    request.role.as_str().to_string()
  } else {
    trimmed.to_string()
  };
  let id = uuid::Uuid::new_v4().to_string();
  let token = generate_token(request.role);
  let hash = hash_token(&token);
  let now = now_secs();
  match request.role {
    DeviceRole::Controller => {
      state.db.insert_controller(&id, &name, &hash, now)?;
      tracing::info!(controller = %id, name = %name, "controller paired");
      let mut answer = serde_json::Map::new();
      answer.insert("controller_id".to_string(), id.into());
      answer.insert("access_token".to_string(), token.into());
      answer.insert("protocol".to_string(), crate::RELAY_PROTOCOL.into());
      // Only a relay the operator named names itself; the desktop shows the
      // field when present and a nameless relay otherwise.
      if let Some(relay_name) = &state.config.relay_name {
        answer.insert("relay_name".to_string(), relay_name.clone().into());
      }
      Ok(Json(serde_json::Value::Object(answer)))
    }
    DeviceRole::Host => {
      let platform = request.platform.unwrap_or_default();
      let capacity = request.capacity.unwrap_or(1).clamp(1, 16);
      state
        .db
        .insert_host(&id, &name, &platform, capacity, &hash, now)?;
      tracing::info!(host = %id, name = %name, platform = %platform, "host paired");
      let answer = serde_json::to_value(PairingRedeemResponse::Host {
        host_id: id,
        device_token: token,
      })
      .map_err(|error| ApiError::internal(format!("pairing answer: {error}")))?;
      Ok(Json(answer))
    }
  }
}

/// `DELETE /api/controllers/{id}` — revoke a controller credential.
pub async fn revoke_controller(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
  may_revoke(&state, &headers, DeviceRole::Controller, &id)?;
  if !state.db.revoke_controller(&id, now_secs())? {
    return Err(ApiError::not_found(
      "CONTROLLER_NOT_FOUND",
      "no live controller with that id",
    ));
  }
  let failed = state.sessions.fail_owned(&id, "controller_revoked");
  for session_id in failed {
    if let Some(host) = state.sessions.host_of(&session_id) {
      let _ = state.hosts.send(
        &host,
        relay_protocol::RelayToHost::Stop {
          session_id: session_id.clone(),
        },
      );
    }
    state.plane.drop_session(&session_id);
  }
  Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn test_state() -> Arc<AppState> {
    test_state_named(None)
  }

  fn test_state_named(relay_name: Option<&str>) -> Arc<AppState> {
    let config = crate::Config {
      bind: "127.0.0.1".into(),
      port: 0,
      public_url: None,
      db_path: ":memory:".into(),
      admin_token: Some("admin".into()),
      relay_name: relay_name.map(str::to_string),
      ping_interval: std::time::Duration::from_secs(5),
      host_idle_timeout: std::time::Duration::from_secs(60),
      session_idle_timeout: std::time::Duration::from_secs(1800),
    };
    Arc::new(AppState::new(
      config,
      Arc::new(crate::db::Db::open_memory().unwrap()),
    ))
  }

  fn redeem_request(code: &str, role: DeviceRole) -> PairingRedeemRequest {
    PairingRedeemRequest {
      code: code.into(),
      role,
      name: "test".into(),
      platform: None,
      capacity: None,
    }
  }

  #[test]
  fn a_code_is_eight_crockford_characters_and_tokens_are_prefixed() {
    for _ in 0..32 {
      let code = generate_code();
      assert_eq!(code.len(), PAIRING_CODE_LEN);
      assert!(
        code
          .bytes()
          .all(|byte| PAIRING_CODE_ALPHABET.contains(&byte))
      );
      assert!(normalize_code(&code).is_some());
    }
    let controller = generate_token(DeviceRole::Controller);
    assert!(controller.starts_with(relay_protocol::pairing::TOKEN_PREFIX_CONTROLLER));
    assert_eq!(
      controller.len(),
      relay_protocol::pairing::TOKEN_PREFIX_CONTROLLER.len() + TOKEN_BYTES * 2
    );
    let host = generate_token(DeviceRole::Host);
    assert!(host.starts_with(relay_protocol::pairing::TOKEN_PREFIX_HOST));
    assert_ne!(controller, generate_token(DeviceRole::Controller));
  }

  /// The desktop reads `protocol` for the settings card and shows
  /// `relay_name` only when the operator named the relay.
  #[tokio::test]
  async fn a_controller_answer_names_the_protocol_and_only_names_a_named_relay() {
    let anonymous = test_state();
    anonymous
      .db
      .insert_code("ABCD2345", "controller", now_secs() + 600)
      .unwrap();
    let answer = redeem(
      State(Arc::clone(&anonymous)),
      Json(redeem_request("ABCD2345", DeviceRole::Controller)),
    )
    .await
    .expect("a fresh code pairs")
    .0;
    assert_eq!(answer["protocol"], crate::RELAY_PROTOCOL);
    assert!(
      answer["access_token"]
        .as_str()
        .is_some_and(|t| !t.is_empty())
    );
    assert!(answer.get("relay_name").is_none());

    let named = test_state_named(Some("home box"));
    named
      .db
      .insert_code("WXYZ2345", "controller", now_secs() + 600)
      .unwrap();
    let answer = redeem(
      State(Arc::clone(&named)),
      Json(redeem_request("WXYZ2345", DeviceRole::Controller)),
    )
    .await
    .expect("a fresh code pairs")
    .0;
    assert_eq!(answer["relay_name"], "home box");
  }

  #[tokio::test]
  async fn five_wrong_role_attempts_burn_the_code_and_an_expired_code_is_refused() {
    let state = test_state();
    state
      .db
      .insert_code("ABCD2345", "host", now_secs() + 600)
      .unwrap();
    for attempt in 0..PAIRING_MAX_ATTEMPTS {
      let result = redeem(
        State(Arc::clone(&state)),
        Json(redeem_request("ABCD2345", DeviceRole::Controller)),
      )
      .await;
      assert!(result.is_err(), "wrong role attempt {attempt}");
    }
    let burned = redeem(
      State(Arc::clone(&state)),
      Json(redeem_request("ABCD2345", DeviceRole::Host)),
    )
    .await;
    assert!(
      burned.is_err(),
      "the correct role must not resurrect a burned code"
    );

    state
      .db
      .insert_code("WXYZ2345", "host", now_secs() - 1)
      .unwrap();
    let expired = redeem(
      State(Arc::clone(&state)),
      Json(redeem_request("WXYZ2345", DeviceRole::Host)),
    )
    .await;
    assert!(expired.is_err(), "an expired code must be refused");

    state
      .db
      .insert_code("QRST2345", "host", now_secs() + 600)
      .unwrap();
    let paired = redeem(
      State(Arc::clone(&state)),
      Json(redeem_request("QRST2345", DeviceRole::Host)),
    )
    .await;
    assert!(paired.is_ok(), "a fresh code still pairs");
  }
}
