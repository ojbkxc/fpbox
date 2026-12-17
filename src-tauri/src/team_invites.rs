//! The team's invitations on this install's own identity service: list the
//! pending ones, create one and cancel one. An official account has no local
//! invitations, so every command refuses it with `LOCAL_TEAM_NOT_CONFIGURED`
//! instead of falling through to the cloud.

use serde_json::{json, Value};

use crate::cloud_errors::FailureCodes;
use crate::community_identity::TeamRoute;

const INVITE_CODES: FailureCodes = FailureCodes {
  bad_request: "VALIDATION_ERROR",
  forbidden: "TEAM_ACCESS_FORBIDDEN",
  not_found: "INVITE_INVALID",
  conflict: "TEAM_CONFLICT",
};

const ROLES: [&str; 3] = ["admin", "member", "launcher"];
const MIN_EXPIRES_DAYS: u32 = 1;
const MAX_EXPIRES_DAYS: u32 = 90;

fn failure(action: &str, err: crate::cloud_errors::BackendFailure) -> String {
  log::warn!(
    "Team invite request failed action={action} code={} status={}",
    err.code,
    err.status
  );
  err.to_error_json()
}

/// The selected local service's base. The official route has no local invites.
fn local_route() -> Result<String, String> {
  match crate::community_identity::current_route()? {
    TeamRoute::Local { base } => Ok(base),
    TeamRoute::Official => Err(crate::backend_error("LOCAL_TEAM_NOT_CONFIGURED")),
  }
}

fn is_invite_id(id: &str) -> bool {
  (1..=128).contains(&id.len())
    && id
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The role an invite grants: blank means `member`. An owner invite is not
/// something the service accepts.
fn invite_role(role: Option<&str>) -> Result<String, String> {
  let role = role
    .map(str::trim)
    .filter(|role| !role.is_empty())
    .unwrap_or("member");
  if ROLES.contains(&role) {
    Ok(role.to_string())
  } else {
    Err(crate::backend_error("VALIDATION_ERROR"))
  }
}

fn checked_expires(days: Option<u32>) -> Result<Option<u32>, String> {
  match days {
    None => Ok(None),
    Some(days) if (MIN_EXPIRES_DAYS..=MAX_EXPIRES_DAYS).contains(&days) => Ok(Some(days)),
    Some(_) => Err(crate::backend_error("VALIDATION_ERROR")),
  }
}

fn create_invite_body(
  email: &str,
  role: Option<&str>,
  groups: Option<Vec<String>>,
  expires_in_days: Option<u32>,
) -> Result<Value, String> {
  let email = email.trim();
  if email.is_empty() {
    return Err(crate::backend_error("VALIDATION_ERROR"));
  }
  let role = invite_role(role)?;
  let groups = crate::team_members::checked_groups(groups)?;
  let expires_in_days = checked_expires(expires_in_days)?;
  let mut body = json!({ "email": email, "role": role });
  if let Some(groups) = groups {
    body["groups"] = json!(groups);
  }
  if let Some(days) = expires_in_days {
    body["expiresInDays"] = json!(days);
  }
  Ok(body)
}

#[tauri::command]
pub async fn list_team_invites() -> Result<Value, String> {
  let base = local_route()?;
  crate::community_identity::api::local_json::<Value>(
    &base,
    reqwest::Method::GET,
    "/v1/team/invites",
    None,
    INVITE_CODES,
  )
  .await
  .map_err(|e| failure("list", e))
}

#[tauri::command]
pub async fn create_team_invite(
  email: String,
  role: Option<String>,
  groups: Option<Vec<String>>,
  expires_in_days: Option<u32>,
) -> Result<Value, String> {
  let base = local_route()?;
  let body = create_invite_body(&email, role.as_deref(), groups, expires_in_days)?;
  crate::community_identity::api::local_json::<Value>(
    &base,
    reqwest::Method::POST,
    "/v1/team/invites",
    Some(body),
    INVITE_CODES,
  )
  .await
  .map_err(|e| failure("create", e))
}

#[tauri::command]
pub async fn cancel_team_invite(invite_id: String) -> Result<(), String> {
  let base = local_route()?;
  let invite_id = invite_id.trim();
  if !is_invite_id(invite_id) {
    return Err(crate::backend_error("INVITE_INVALID"));
  }
  let path = format!("/v1/team/invites/{}", urlencoding::encode(invite_id));
  crate::community_identity::api::local_empty(
    &base,
    reqwest::Method::DELETE,
    &path,
    None,
    INVITE_CODES,
  )
  .await
  .map_err(|e| failure("cancel", e))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_invite_defaults_to_member_and_trims_its_email() {
    assert_eq!(
      create_invite_body(" new@example.com ", None, None, None).unwrap(),
      json!({ "email": "new@example.com", "role": "member" })
    );
    assert_eq!(
      create_invite_body("new@example.com", Some("  "), None, None).unwrap()["role"],
      "member"
    );
    assert_eq!(
      create_invite_body("new@example.com", Some(" admin "), None, None).unwrap()["role"],
      "admin"
    );
    assert_eq!(
      create_invite_body("new@example.com", Some("launcher"), None, None).unwrap()["role"],
      "launcher"
    );
  }

  #[test]
  fn an_invite_carries_clean_groups_and_a_bounded_expiry_only_when_given() {
    let body = create_invite_body(
      "new@example.com",
      Some("member"),
      Some(vec!["g1".into(), " g1 ".into(), "g2".into()]),
      Some(14),
    )
    .unwrap();
    assert_eq!(
      body,
      json!({
        "email": "new@example.com",
        "role": "member",
        "groups": ["g1", "g2"],
        "expiresInDays": 14
      })
    );
    let minimal = create_invite_body("new@example.com", None, Some(vec![]), None).unwrap();
    assert_eq!(
      minimal,
      json!({ "email": "new@example.com", "role": "member", "groups": [] })
    );
    assert!(minimal.get("expiresInDays").is_none());
  }

  #[test]
  fn an_invalid_invite_is_refused_before_it_reaches_the_service() {
    for invalid in [None, Some(""), Some("  ")] {
      assert_eq!(
        create_invite_body(invalid.unwrap_or(""), None, None, None),
        Err(crate::backend_error("VALIDATION_ERROR"))
      );
    }
    assert_eq!(
      create_invite_body("new@example.com", Some("owner"), None, None),
      Err(crate::backend_error("VALIDATION_ERROR"))
    );
    assert_eq!(
      create_invite_body("new@example.com", Some("root"), None, None),
      Err(crate::backend_error("VALIDATION_ERROR"))
    );
    assert_eq!(
      create_invite_body("new@example.com", None, Some(vec!["bad id".into()]), None),
      Err(crate::backend_error("TEAM_ACCESS_INVALID"))
    );
    assert_eq!(
      create_invite_body("new@example.com", None, None, Some(0)),
      Err(crate::backend_error("VALIDATION_ERROR"))
    );
    assert_eq!(
      create_invite_body("new@example.com", None, None, Some(91)),
      Err(crate::backend_error("VALIDATION_ERROR"))
    );
    assert!(create_invite_body("new@example.com", None, None, Some(1)).is_ok());
    assert!(create_invite_body("new@example.com", None, None, Some(90)).is_ok());
  }

  #[test]
  fn an_invite_id_is_one_path_segment() {
    assert!(is_invite_id("inv-1_abc"));
    assert!(!is_invite_id(""));
    assert!(!is_invite_id("../other"));
    assert!(!is_invite_id("a/b"));
    assert!(!is_invite_id(&"x".repeat(129)));
  }
}
