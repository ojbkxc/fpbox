//! The team API source: Donut cloud, or this install's own donut-sync.
//!
//! The official route keeps calling the existing cloud helpers unchanged. The
//! local route only exists when the local identity plane is selected and has a
//! session; a selected-but-signed-out install answers a local code rather than
//! silently falling through to the official API.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::Value;

use super::types::{auth_base, local_selected};
use crate::cloud_errors::{self, BackendFailure, FailureCodes};
use crate::settings_manager::SettingsManager;

const LOCAL_TIMEOUT: Duration = Duration::from_secs(30);
const LOCAL_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Which service the team endpoints answer from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeamRoute {
  Official,
  Local { base: String },
}

/// The route decision itself, without the process state around it.
pub fn route_for(
  official_signed_in: bool,
  local_selected: bool,
  local_base: Option<&str>,
) -> Result<TeamRoute, String> {
  if official_signed_in {
    return Ok(TeamRoute::Official);
  }
  if local_selected {
    return local_base
      .map(|base| TeamRoute::Local {
        base: base.to_string(),
      })
      .ok_or_else(|| crate::backend_error("LOCAL_TEAM_NOT_LOGGED_IN"));
  }
  Ok(TeamRoute::Official)
}

/// The route for the process' current settings, login state and session.
pub fn current_route() -> Result<TeamRoute, String> {
  let settings = SettingsManager::instance()
    .load_settings()
    .map_err(|error| crate::backend_error_with_detail("INTERNAL_ERROR", error.to_string()))?;
  let official_signed_in = crate::cloud_auth::CLOUD_AUTH.signed_in_now();
  let selected = local_selected(&settings, official_signed_in);
  let session = if selected {
    super::session::load()
      .filter(|session| Some(&session.base_url) == auth_base(&settings).as_ref())
  } else {
    None
  };
  route_for(
    official_signed_in,
    selected,
    session.as_ref().map(|session| session.base_url.as_str()),
  )
}

fn local_http() -> &'static reqwest::Client {
  static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
  CLIENT.get_or_init(|| {
    reqwest::Client::builder()
      .timeout(LOCAL_TIMEOUT)
      .connect_timeout(LOCAL_CONNECT_TIMEOUT)
      .build()
      .unwrap_or_default()
  })
}

fn unreachable_failure() -> BackendFailure {
  BackendFailure {
    status: 0,
    code: "LOCAL_TEAM_UNREACHABLE".to_string(),
    params: BTreeMap::new(),
  }
}

/// A route/config/session failure rendered as the same failure shape a
/// service answer becomes, so callers handle both alike.
pub fn envelope_failure(error: &str) -> BackendFailure {
  let Some(value) = serde_json::from_str::<Value>(error).ok() else {
    return unreachable_failure();
  };
  let Some(code) = value
    .get("code")
    .and_then(Value::as_str)
    .filter(|code| !code.is_empty())
  else {
    return unreachable_failure();
  };
  let mut params = BTreeMap::new();
  if let Some(map) = value.get("params").and_then(Value::as_object) {
    for (key, item) in map {
      if let Some(text) = item.as_str() {
        params.insert(key.clone(), text.to_string());
      } else if let Some(number) = item.as_i64() {
        params.insert(key.clone(), number.to_string());
      } else if let Some(flag) = item.as_bool() {
        params.insert(key.clone(), flag.to_string());
      }
    }
  }
  BackendFailure {
    status: 0,
    code: code.to_string(),
    params,
  }
}

/// A non-2xx answer from the local service: the server's own code when it sent
/// one, else the route's fallback code for that status.
fn local_failure(status: u16, body: &str, codes: FailureCodes) -> BackendFailure {
  if cloud_errors::carries_code(body) {
    return cloud_errors::classify(status, body, codes);
  }
  let code = match status {
    400 | 422 => codes.bad_request,
    401 => "AUTH_INVALID_TOKEN",
    402 | 403 => codes.forbidden,
    404 => codes.not_found,
    409 => codes.conflict,
    429 => "RATE_LIMITED",
    500..=599 => "SERVICE_UNAVAILABLE",
    _ => "LOCAL_TEAM_UNREACHABLE",
  };
  BackendFailure {
    status,
    code: code.to_string(),
    params: BTreeMap::new(),
  }
}

async fn send_local(
  url: &str,
  method: &reqwest::Method,
  token: &str,
  body: Option<&Value>,
) -> Result<reqwest::Response, BackendFailure> {
  let mut request = local_http().request(method.clone(), url).bearer_auth(token);
  if let Some(body) = body {
    request = request.json(body);
  }
  request.send().await.map_err(|error| {
    log::warn!("Local team request unreachable method={method} err=\"{error}\"");
    unreachable_failure()
  })
}

async fn local_bytes(
  base: &str,
  method: reqwest::Method,
  path: &str,
  body: Option<Value>,
  codes: FailureCodes,
) -> Result<Vec<u8>, BackendFailure> {
  let url = format!("{}{}", base.trim_end_matches('/'), path);
  let token = super::current_access_token()
    .await
    .map_err(|error| envelope_failure(&error))?;
  let response = send_local(&url, &method, &token, body.as_ref()).await?;
  // An expired access token is rotated once and the call retried once; a
  // refused refresh clears the session inside `refresh_session`.
  let response = if response.status().as_u16() == 401 {
    let refreshed = super::refresh_session()
      .await
      .map_err(|error| envelope_failure(&error))?;
    send_local(&url, &method, &refreshed.access_token, body.as_ref()).await?
  } else {
    response
  };
  let status = response.status().as_u16();
  if (200..300).contains(&status) {
    return response
      .bytes()
      .await
      .map(|bytes| bytes.to_vec())
      .map_err(|_| {
        log::warn!("Local team answer unreadable method={method} status={status}");
        unreachable_failure()
      });
  }
  let text = response.text().await.unwrap_or_default();
  let failure = local_failure(status, &text, codes);
  log::warn!(
    "Local team request failed method={method} code={} status={}",
    failure.code,
    failure.status
  );
  Err(failure)
}

/// One JSON call to the selected local identity service's team API.
pub async fn local_json<T: DeserializeOwned>(
  base: &str,
  method: reqwest::Method,
  path: &str,
  body: Option<Value>,
  codes: FailureCodes,
) -> Result<T, BackendFailure> {
  let bytes = local_bytes(base, method, path, body, codes).await?;
  crate::cloud_api::decode_body::<T>(&bytes).map_err(|error| {
    log::warn!("Local team answer unusable err=\"{error}\"");
    unreachable_failure()
  })
}

/// `local_json` for an answer that carries no body (a 204 delete).
pub async fn local_empty(
  base: &str,
  method: reqwest::Method,
  path: &str,
  body: Option<Value>,
  codes: FailureCodes,
) -> Result<(), BackendFailure> {
  local_bytes(base, method, path, body, codes)
    .await
    .map(|_| ())
}

/// `local_json` for an answer that is text (a CSV file), not JSON.
pub async fn local_text(
  base: &str,
  method: reqwest::Method,
  path: &str,
  codes: FailureCodes,
) -> Result<String, BackendFailure> {
  let bytes = local_bytes(base, method, path, None, codes).await?;
  String::from_utf8(bytes).map_err(|_| unreachable_failure())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn official_login_always_stays_on_the_official_route() {
    assert_eq!(
      route_for(true, true, Some("http://sync.lan:8080")),
      Ok(TeamRoute::Official)
    );
    assert_eq!(route_for(true, false, None), Ok(TeamRoute::Official));
  }

  #[test]
  fn a_selected_local_plane_never_falls_back_to_the_cloud() {
    assert_eq!(
      route_for(false, true, None),
      Err(crate::backend_error("LOCAL_TEAM_NOT_LOGGED_IN"))
    );
    assert_eq!(
      route_for(false, true, Some("http://sync.lan:8080")),
      Ok(TeamRoute::Local {
        base: "http://sync.lan:8080".to_string()
      })
    );
    // Not selected: the signed-out official path stays exactly as it was.
    assert_eq!(route_for(false, false, None), Ok(TeamRoute::Official));
  }

  const CODES: FailureCodes = FailureCodes {
    bad_request: "TEAM_ACCESS_INVALID",
    forbidden: "TEAM_ACCESS_FORBIDDEN",
    not_found: "TEAM_MEMBER_NOT_FOUND",
    conflict: "TEAM_CONFLICT",
  };

  #[test]
  fn local_failures_keep_the_servers_code_and_fall_back_by_status() {
    let coded = local_failure(
      404,
      r#"{"code":"TEAM_MEMBER_NOT_FOUND","message":"no"}"#,
      CODES,
    );
    assert_eq!(coded.status, 404);
    assert_eq!(coded.code, "TEAM_MEMBER_NOT_FOUND");

    assert_eq!(
      local_failure(404, "not found", CODES).code,
      "TEAM_MEMBER_NOT_FOUND"
    );
    assert_eq!(local_failure(401, "", CODES).code, "AUTH_INVALID_TOKEN");
    assert_eq!(local_failure(403, "", CODES).code, "TEAM_ACCESS_FORBIDDEN");
    assert_eq!(local_failure(400, "", CODES).code, "TEAM_ACCESS_INVALID");
    assert_eq!(local_failure(409, "", CODES).code, "TEAM_CONFLICT");
    assert_eq!(local_failure(429, "", CODES).code, "RATE_LIMITED");
    assert_eq!(local_failure(503, "", CODES).code, "SERVICE_UNAVAILABLE");
    assert_eq!(local_failure(500, "", CODES).code, "SERVICE_UNAVAILABLE");
    assert_eq!(local_failure(418, "", CODES).code, "LOCAL_TEAM_UNREACHABLE");
  }

  #[test]
  fn an_envelope_failure_keeps_the_local_code() {
    let failure = envelope_failure(&crate::backend_error("LOCAL_TEAM_NOT_LOGGED_IN"));
    assert_eq!(failure.code, "LOCAL_TEAM_NOT_LOGGED_IN");
    assert_eq!(
      envelope_failure(&crate::backend_error("LOCAL_TEAM_UNREACHABLE")).code,
      "LOCAL_TEAM_UNREACHABLE"
    );
    assert_eq!(
      envelope_failure("plain text").code,
      "LOCAL_TEAM_UNREACHABLE"
    );
  }
}
