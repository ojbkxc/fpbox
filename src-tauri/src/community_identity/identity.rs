//! Who this install is acting as right now: official first, then local.
//!
//! Official sign-in always wins. A sealed local session stays on disk while an
//! official account is signed in (dormant, untouched); once the official
//! session ends and the local plane is still selected, the same session is
//! active again and its observers are restored.

use crate::settings_manager::{AppSettings, SettingsManager};

use super::session::{self, LocalIdentitySession};
use super::types::{auth_base, local_selected, Identity, TeamContext};

fn selected_session_for(
  settings: &AppSettings,
  official_signed_in: bool,
) -> Option<LocalIdentitySession> {
  if !local_selected(settings, official_signed_in) {
    return None;
  }
  let base = auth_base(settings)?;
  session::load().filter(|session| session.base_url == base)
}

/// The sealed local session when the local plane is selected and signed in.
/// `None` while an official account is signed in.
pub fn selected_local_session() -> Option<LocalIdentitySession> {
  let settings = SettingsManager::instance().load_settings().ok()?;
  let official_signed_in = crate::cloud_auth::CLOUD_AUTH.signed_in_now();
  selected_session_for(&settings, official_signed_in)
}

/// The normalized base URL of the selected local identity session, or `None`
/// when the plane is off, official sign-in is active, or there is no matching
/// sealed session.
pub fn selected_base_for(settings: &AppSettings, official_signed_in: bool) -> Option<String> {
  selected_session_for(settings, official_signed_in).map(|session| session.base_url)
}

/// Whether this install has an active local identity session right now.
pub fn logged_in_now() -> bool {
  selected_local_session().is_some()
}

/// Who this install is acting as right now.
pub async fn current_identity() -> Identity {
  if let Some(auth) = crate::cloud_auth::CLOUD_AUTH.get_user().await {
    return Identity::Official(auth.user);
  }
  match selected_local_session() {
    Some(session) => Identity::Local(session.user),
    None => Identity::None,
  }
}

/// The team data of the current identity, official first.
pub async fn current_team_context() -> Option<TeamContext> {
  current_identity().await.team_context()
}

/// The team id of the current identity, when it holds a team seat.
pub async fn current_team_id() -> Option<String> {
  current_team_context()
    .await
    .map(|context| context.team_id)
    .filter(|team_id| !team_id.is_empty())
}

/// Re-apply the local seat's observers after the official account ended.
///
/// Reads the saved settings and sealed session only and never touches
/// `CLOUD_AUTH`, so the cloud auth initializer and sign-out path can call it.
/// Returns whether a local session was observed.
pub fn observe_local_plane() -> bool {
  let Ok(settings) = SettingsManager::instance().load_settings() else {
    return false;
  };
  let Some(session) = selected_session_for(&settings, false) else {
    return false;
  };
  crate::team_roles::observe_local(Some(&session.user));
  crate::team_activity::observe_local(Some(&session.user));
  true
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::community_identity::types::{LocalTeam, LocalUser};

  fn settings(community: bool, team_local: bool, auth_url: Option<&str>) -> AppSettings {
    AppSettings {
      community_mode: community,
      community_services: crate::settings_manager::CommunityServices {
        team_local,
        auth_url: auth_url.map(str::to_string),
        ..Default::default()
      },
      ..Default::default()
    }
  }

  fn session(base: &str, role: &str) -> LocalIdentitySession {
    LocalIdentitySession {
      base_url: base.to_string(),
      access_token: "access".to_string(),
      refresh_token: "refresh".to_string(),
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
        team_name: "Local Team".to_string(),
        team_role: role.to_string(),
        group_ids: None,
        is_owner: role == "owner",
      },
      team: LocalTeam {
        id: "t1".to_string(),
        name: "Local Team".to_string(),
        owner_id: "u1".to_string(),
        role: Some(role.to_string()),
        group_ids: None,
        member_count: Some(1),
      },
    }
  }

  #[test]
  #[serial_test::serial]
  fn a_local_session_is_only_selected_while_the_local_plane_is_active() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    let configured = settings(true, true, Some("http://sync.lan:8080"));

    assert_eq!(selected_base_for(&configured, false), None);
    crate::community_identity::session::save(&session("http://sync.lan:8080", "launcher")).unwrap();
    assert_eq!(
      selected_base_for(&configured, false).as_deref(),
      Some("http://sync.lan:8080")
    );
    // Official sign-in wins and leaves the sealed session dormant on disk.
    assert_eq!(selected_base_for(&configured, true), None);
    assert!(crate::community_identity::session::load().is_some());
    // A different base or a disabled switch is not this session.
    let other = settings(true, true, Some("http://other.lan:8080"));
    assert_eq!(selected_base_for(&other, false), None);
    assert_eq!(
      selected_base_for(&settings(true, false, Some("http://sync.lan:8080")), false),
      None
    );

    crate::settings_manager::SettingsManager::instance()
      .save_settings(&configured)
      .unwrap();
    assert!(observe_local_plane());
    crate::team_roles::observe_local(None);
    crate::team_activity::observe_local(None);

    crate::community_identity::session::clear().unwrap();
    assert_eq!(selected_base_for(&configured, false), None);
    assert!(!observe_local_plane());
  }
}
