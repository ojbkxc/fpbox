//! The sealed record of this install's local identity session.
//!
//! The access and refresh tokens are secrets, so they live in their own file
//! sealed like the cloud session and the relay binding — never in
//! `app_settings.json`, never in a URL, never logged. The password is never
//! written anywhere.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::types::{LocalTeam, LocalUser};

/// Header of the sealed file. A foreign or damaged file never opens.
pub const SESSION_MAGIC: &[u8; 6] = b"DBLID\0";
const SESSION_FILE: &str = "local_identity_session.dat";

/// What a successful login left on this machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalIdentitySession {
  /// Normalized base URL of the identity service this session belongs to.
  pub base_url: String,
  pub access_token: String,
  pub refresh_token: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub token_type: Option<String>,
  /// Unix seconds the access token expires; `None` when the server did not say.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub expires_at: Option<i64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub session_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub token_version: Option<u64>,
  #[serde(default)]
  pub logged_in_at: u64,
  pub user: LocalUser,
  pub team: LocalTeam,
}

impl LocalIdentitySession {
  pub fn is_complete(&self) -> bool {
    !self.base_url.is_empty()
      && !self.access_token.is_empty()
      && !self.refresh_token.is_empty()
      && !self.user.user_id.is_empty()
      && !self.user.team_id.is_empty()
  }
}

fn session_path() -> PathBuf {
  crate::app_dirs::settings_dir().join(SESSION_FILE)
}

/// The stored session, or `None` when there is none or it cannot be opened.
pub fn load() -> Option<LocalIdentitySession> {
  let secret = crate::vault::open(&session_path(), SESSION_MAGIC).ok()??;
  let parsed: LocalIdentitySession =
    serde_json::from_str(secret.trim().trim_matches('\u{0}')).ok()?;
  parsed.is_complete().then_some(parsed)
}

/// Seal a session, replacing any previous one. The base URL is stored in its
/// normalized spelling so later comparisons cannot fail on a slash.
pub fn save(session: &LocalIdentitySession) -> Result<(), String> {
  if !session.is_complete() {
    return Err(crate::backend_error("LOCAL_TEAM_NOT_LOGGED_IN"));
  }
  let mut stored = session.clone();
  stored.base_url = crate::sync::account_server::normalize_server_url(&session.base_url)
    .ok_or_else(|| crate::backend_error("LOCAL_TEAM_NOT_CONFIGURED"))?;
  let json = serde_json::to_string(&stored)
    .map_err(|error| crate::backend_error_with_detail("INTERNAL_ERROR", error.to_string()))?;
  crate::vault::seal(&session_path(), SESSION_MAGIC, &json)
}

/// Forget the local session. Missing is already forgotten.
pub fn clear() -> Result<(), String> {
  match std::fs::remove_file(session_path()) {
    Ok(()) => Ok(()),
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
    Err(error) => Err(crate::backend_error_with_detail(
      "INTERNAL_ERROR",
      error.to_string(),
    )),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn session(base: &str) -> LocalIdentitySession {
    LocalIdentitySession {
      base_url: base.to_string(),
      access_token: "access".to_string(),
      refresh_token: "rt_refresh".to_string(),
      token_type: Some("Bearer".to_string()),
      expires_at: Some(1_800_000_000),
      session_id: Some("sid".to_string()),
      token_version: Some(0),
      logged_in_at: 1,
      user: LocalUser {
        user_id: "u1".to_string(),
        email: "owner@example.com".to_string(),
        name: Some("Owner".to_string()),
        team_id: "t1".to_string(),
        team_name: "Team".to_string(),
        team_role: "owner".to_string(),
        group_ids: None,
        is_owner: true,
      },
      team: LocalTeam {
        id: "t1".to_string(),
        name: "Team".to_string(),
        owner_id: "u1".to_string(),
        role: Some("owner".to_string()),
        group_ids: None,
        member_count: Some(1),
      },
    }
  }

  #[test]
  #[serial_test::serial]
  fn a_session_round_trips_through_the_vault_and_normalizes_the_base() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    assert!(load().is_none());
    assert!(clear().is_ok());

    save(&session("https://sync.example.com/")).unwrap();
    let loaded = load().expect("saved session opens");
    assert_eq!(loaded.base_url, "https://sync.example.com");
    assert_eq!(loaded.refresh_token, "rt_refresh");
    assert_eq!(loaded.user.team_role, "owner");

    clear().unwrap();
    assert!(load().is_none());
  }

  #[test]
  #[serial_test::serial]
  fn an_incomplete_or_foreign_file_never_opens() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());

    let mut incomplete = session("https://sync.example.com");
    incomplete.refresh_token.clear();
    assert!(save(&incomplete).is_err());
    assert!(load().is_none());

    std::fs::create_dir_all(session_path().parent().unwrap()).unwrap();
    std::fs::write(session_path(), b"not a sealed identity file").unwrap();
    assert!(load().is_none());
  }
}
