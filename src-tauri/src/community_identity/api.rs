//! The team API source: Donut cloud, or this install's own donut-sync.
//!
//! The official route keeps calling the existing cloud helpers unchanged. The
//! local route only exists when the local identity plane is selected and has a
//! session; a selected-but-signed-out install answers a local code rather than
//! silently falling through to the official API.

use super::types::{auth_base, local_selected};
use crate::settings_manager::SettingsManager;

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
}
