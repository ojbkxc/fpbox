//! The identity values of a community install's own team.
//!
//! Official and local identities are kept as two separate shapes on purpose:
//! a `CloudUser` is never rewritten to look local, and a `LocalUser` carries
//! only what the install's own donut-sync answered. Consumers that need team
//! data ask for a [`TeamContext`] instead of reading either shape directly.

use serde::{Deserialize, Serialize};

use crate::settings_manager::AppSettings;

/// A local account as its server's `/v1/auth/me` describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalUser {
  pub user_id: String,
  pub email: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  pub team_id: String,
  pub team_name: String,
  #[serde(default)]
  pub team_role: String,
  #[serde(default)]
  pub group_ids: Option<Vec<String>>,
  #[serde(default)]
  pub is_owner: bool,
}

impl LocalUser {
  pub fn is_launcher(&self) -> bool {
    !self.team_id.is_empty() && self.team_role == "launcher"
  }

  pub fn is_owner(&self) -> bool {
    self.is_owner || self.team_role == "owner"
  }

  pub fn can_manage_team(&self) -> bool {
    matches!(self.team_role.as_str(), "owner" | "admin")
  }

  pub fn team_context(&self) -> TeamContext {
    TeamContext {
      team_id: self.team_id.clone(),
      team_name: self.team_name.clone(),
      role: self.team_role.clone(),
      group_ids: self.group_ids.clone(),
      is_local: true,
    }
  }
}

/// The team record the local identity service owns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalTeam {
  pub id: String,
  pub name: String,
  #[serde(default)]
  pub owner_id: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub role: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub group_ids: Option<Vec<String>>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub member_count: Option<u64>,
}

/// The team data shared by both identity sources.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamContext {
  pub team_id: String,
  pub team_name: String,
  pub role: String,
  #[serde(default)]
  pub group_ids: Option<Vec<String>>,
  pub is_local: bool,
}

impl TeamContext {
  pub fn is_team_seat(&self) -> bool {
    !self.team_id.is_empty()
  }

  pub fn is_launcher(&self) -> bool {
    self.role == "launcher"
  }

  /// The key prefix team profiles live under. The sync server scopes every
  /// request to its own user namespace, so the same prefix serves both modes.
  pub fn key_prefix(&self) -> String {
    format!("teams/{}/", self.team_id)
  }
}

/// Who this install is acting as right now.
#[derive(Debug, Clone)]
pub enum Identity {
  None,
  Official(crate::cloud_auth::CloudUser),
  Local(LocalUser),
}

impl Identity {
  pub fn is_local(&self) -> bool {
    matches!(self, Self::Local(_))
  }

  pub fn team_context(&self) -> Option<TeamContext> {
    match self {
      Self::None => None,
      Self::Official(user) => {
        let team_id = user.team_id.clone()?;
        Some(TeamContext {
          team_id,
          team_name: user.team_name.clone().unwrap_or_default(),
          role: user.team_role.clone().unwrap_or_default(),
          group_ids: None,
          is_local: false,
        })
      }
      Self::Local(user) => Some(user.team_context()),
    }
  }

  pub fn local_user(&self) -> Option<&LocalUser> {
    match self {
      Self::Local(user) => Some(user),
      _ => None,
    }
  }
}

/// The health answer of one local identity check, cached by `probe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalIdentityHealth {
  /// Unix seconds this answer was taken.
  pub checked_at: u64,
  /// The identity service answered.
  pub reachable: bool,
  /// The access token was accepted; `None` when it could not be judged.
  pub authorized: Option<bool>,
  /// Last failure as the `{"code":…}` envelope the UI translates.
  pub last_error: Option<String>,
}

/// What the account dialog reads for the local identity row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalIdentityStatus {
  pub configured: bool,
  pub base_url: Option<String>,
  pub logged_in: bool,
  pub user: Option<LocalUser>,
  pub expires_at: Option<i64>,
  pub health: Option<LocalIdentityHealth>,
}

/// The normalized base URL of the local identity service, `auth_url` first
/// and the configured self-hosted sync server as the fallback: one donut-sync
/// serves identity, objects and locks.
pub fn auth_base_from(auth_url: Option<&str>, sync_server_url: Option<&str>) -> Option<String> {
  auth_url
    .and_then(crate::sync::account_server::normalize_server_url)
    .or_else(|| sync_server_url.and_then(crate::sync::account_server::normalize_server_url))
}

pub fn auth_base(settings: &AppSettings) -> Option<String> {
  auth_base_from(
    settings.community_services.auth_url.as_deref(),
    settings.sync_server_url.as_deref(),
  )
}

/// Whether the local identity plane is selected. Official sign-in always wins;
/// a signed-in account never resolves to the local plane, and the mode label
/// is only display (the same rule the other local capabilities follow).
pub fn chosen(
  community_mode: bool,
  team_local: bool,
  auth_base: Option<&str>,
  official_signed_in: bool,
) -> bool {
  community_mode && team_local && auth_base.is_some() && !official_signed_in
}

pub fn local_selected(settings: &AppSettings, official_signed_in: bool) -> bool {
  chosen(
    settings.community_mode,
    settings.community_services.team_local,
    auth_base(settings).as_deref(),
    official_signed_in,
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  fn settings(
    community_mode: bool,
    team_local: bool,
    auth_url: Option<&str>,
    sync_server_url: Option<&str>,
  ) -> AppSettings {
    AppSettings {
      community_mode,
      sync_server_url: sync_server_url.map(str::to_string),
      community_services: crate::settings_manager::CommunityServices {
        team_local,
        auth_url: auth_url.map(str::to_string),
        ..Default::default()
      },
      ..Default::default()
    }
  }

  #[test]
  fn local_identity_needs_community_mode_switch_base_and_no_official_login() {
    let cases = [
      (true, true, Some("http://sync.lan:8080"), false, true),
      (true, true, Some("http://sync.lan:8080"), true, false),
      (false, true, Some("http://sync.lan:8080"), false, false),
      (true, false, Some("http://sync.lan:8080"), false, false),
      (true, true, None, false, false),
    ];
    for (community, switch, base, signed_in, expected) in cases {
      assert_eq!(
        chosen(community, switch, base, signed_in),
        expected,
        "community={community} switch={switch} base={base:?} signed_in={signed_in}"
      );
    }
  }

  #[test]
  fn auth_url_wins_over_the_sync_server_and_http_is_allowed() {
    assert_eq!(
      auth_base_from(Some("http://sync.lan:8080/"), Some("https://other.example")),
      Some("http://sync.lan:8080".to_string())
    );
    assert_eq!(
      auth_base_from(None, Some("https://other.example/")),
      Some("https://other.example".to_string())
    );
    assert_eq!(auth_base_from(Some("   "), None), None);
    assert_eq!(auth_base_from(Some("ws://sync.lan"), None), None);
  }

  #[test]
  fn a_local_user_is_launcher_and_owner_only_by_team_role() {
    let user = |role: &str| LocalUser {
      user_id: "u1".into(),
      email: "a@example.com".into(),
      name: None,
      team_id: "t1".into(),
      team_name: "Team".into(),
      team_role: role.into(),
      group_ids: None,
      is_owner: false,
    };
    assert!(user("launcher").is_launcher());
    assert!(!user("member").is_launcher());
    assert!(user("owner").is_owner());
    assert!(user("admin").can_manage_team());
    assert!(!user("launcher").can_manage_team());
    assert_eq!(
      LocalUser::team_context(&user("member")).key_prefix(),
      "teams/t1/"
    );
  }

  #[test]
  fn official_identity_keeps_its_team_context_shape() {
    let user: crate::cloud_auth::CloudUser = serde_json::from_value(serde_json::json!({
      "id": "u1",
      "email": "owner@example.com",
      "plan": "team",
      "subscriptionStatus": "active",
      "profileLimit": 0,
      "cloudProfilesUsed": 0,
      "proxyBandwidthLimitMb": 0,
      "proxyBandwidthUsedMb": 0,
      "teamId": "t9",
      "teamName": "Cloud team",
      "teamRole": "owner",
    }))
    .unwrap();
    let context = Identity::Official(user).team_context().unwrap();
    assert_eq!(context.team_id, "t9");
    assert_eq!(context.role, "owner");
    assert!(!context.is_local);
    assert!(Identity::None.team_context().is_none());
  }

  #[test]
  fn selection_reads_the_saved_settings() {
    assert!(local_selected(
      &settings(true, true, Some("http://sync.lan:8080"), None),
      false
    ));
    assert!(local_selected(
      &settings(true, true, None, Some("http://sync.lan:8080")),
      false
    ));
    assert!(!local_selected(
      &settings(true, true, Some("http://sync.lan:8080"), None),
      true
    ));
  }
}
