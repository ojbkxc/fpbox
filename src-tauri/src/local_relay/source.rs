//! Which server the remote planes talk to, and with whose credential.
//!
//! Selection is the same shape as the local Cookie Bot and local agent:
//! community mode on, the per-capability switch on, and nobody signed in. A
//! signed-in account always resolves through Donut cloud, and community mode
//! off restores upstream behaviour exactly.
//!
//! The single decision point is here rather than at each endpoint, so the REST
//! calls, the SSE stream, the CDP attach and the MCP bridge cannot disagree
//! about where "remote" is.

use crate::settings_manager::SettingsManager;

use super::binding::{self, normalize_relay_url, RelayBinding};

/// Where one remote plane runs.
#[derive(Debug, Clone, PartialEq)]
pub enum RelaySource {
  /// Donut cloud, exactly as upstream.
  Official,
  /// This install's own relay.
  Local(RelayBinding),
}

// The URL/token helpers below are read by the session plane today and by the
// remote-control plane in its own slice; keeping them on the source type is
// what stops the two planes deriving their bases differently later.
#[allow(dead_code)]
impl RelaySource {
  pub fn is_local(&self) -> bool {
    matches!(self, Self::Local(_))
  }

  /// The HTTP base every `/api/...` path is appended to.
  pub fn http_base(&self) -> String {
    match self {
      Self::Official => crate::cloud_auth::CLOUD_API_URL.to_string(),
      Self::Local(binding) => binding.relay_url.clone(),
    }
  }

  /// The WebSocket base for `/api/mcp-bridge`.
  pub fn ws_base(&self) -> String {
    binding::ws_base(&self.http_base())
  }

  /// The bearer this source's calls present.
  pub fn token(&self) -> Result<String, String> {
    match self {
      Self::Official => official_access_token(),
      Self::Local(binding) => Ok(binding.token.clone()),
    }
  }

  /// Where an MCP client drives this installation's tools.
  pub fn mcp_url(&self) -> String {
    format!("{}/api/mcp", self.http_base())
  }
}

/// The cloud access token, the same one every official call carries.
///
/// Kept in one place so the credential a WebSocket carries is provably the same
/// one every REST call already carries.
pub fn official_access_token() -> Result<String, String> {
  crate::cloud_auth::CloudAuthManager::load_access_token()?
    .filter(|token| !token.is_empty())
    .ok_or_else(|| "not signed in to Donut cloud".to_string())
}

/// The relay URL the settings name, normalised. A blank or invalid value is
/// "not configured", never "the official server".
fn configured_relay() -> Option<String> {
  SettingsManager::instance()
    .load_settings()
    .ok()
    .and_then(|settings| settings.community_services.relay_url)
    .as_deref()
    .and_then(normalize_relay_url)
}

fn settings_state() -> (bool, crate::settings_manager::CommunityServices) {
  SettingsManager::instance()
    .load_settings()
    .map(|settings| (settings.community_mode, settings.community_services))
    .unwrap_or_default()
}

/// The selection rule itself, split out so every arm is testable without a
/// settings file or an account: community mode on, the switch on, nobody
/// signed in.
fn chosen(community: bool, switch: bool, signed_in: bool) -> bool {
  community && switch && !signed_in
}

/// The synchronous selection: settings plus the always-loaded session state.
///
/// Used where the API has to stay synchronous (URL derivation, the shared
/// `cloud_run_refusal` gate). The command paths use the async forms below,
/// which ask the auth manager itself.
pub fn selected_control_now() -> bool {
  let (community, services) = settings_state();
  chosen(
    community,
    services.remote_control_local,
    crate::cloud_auth::CLOUD_AUTH.signed_in_now(),
  )
}

pub fn selected_session_now() -> bool {
  let (community, services) = settings_state();
  chosen(
    community,
    services.remote_session_local,
    crate::cloud_auth::CLOUD_AUTH.signed_in_now(),
  )
}

pub async fn selected_control() -> bool {
  let (community, services) = settings_state();
  chosen(
    community,
    services.remote_control_local,
    crate::cloud_auth::CLOUD_AUTH.is_logged_in().await,
  )
}

pub async fn selected_session() -> bool {
  let (community, services) = settings_state();
  chosen(
    community,
    services.remote_session_local,
    crate::cloud_auth::CLOUD_AUTH.is_logged_in().await,
  )
}

/// The binding for the currently configured relay, when this install acts
/// locally. `None` covers "official" and "local but not paired"; callers that
/// act on it use the `Result` forms so "not paired" cannot silently become an
/// official request.
fn binding_now(selected: bool) -> Result<Option<RelayBinding>, String> {
  pick_binding(selected, configured_relay(), binding::load())
}

/// The binding decision without the process state around it: every "selected
/// but not usable" arm answers a local code, never an official fallback.
fn pick_binding(
  selected: bool,
  configured: Option<String>,
  stored: Option<RelayBinding>,
) -> Result<Option<RelayBinding>, String> {
  if !selected {
    return Ok(None);
  }
  let relay = configured.ok_or_else(|| crate::backend_error("LOCAL_RELAY_NOT_CONFIGURED"))?;
  let binding = stored
    .filter(|binding| binding.relay_url == relay)
    .ok_or_else(|| crate::backend_error("LOCAL_RELAY_NOT_PAIRED"))?;
  Ok(Some(binding))
}

/// The control-plane binding, synchronous, for URL derivation.
///
/// A selected-but-unpaired install answers `None` here, which keeps URL
/// derivation on the official value; the commands that could act on it call
/// [`ensure_control_ready`] first and refuse with the pairing code.
pub fn control_binding_now() -> Option<RelayBinding> {
  binding_now(selected_control_now()).ok().flatten()
}

/// The session-plane binding, synchronous, for the CDP token.
pub fn session_binding_now() -> Result<Option<RelayBinding>, String> {
  binding_now(selected_session_now())
}

/// The session-plane binding, asked of the auth manager rather than a cached
/// flag. Every session entry point uses this.
pub async fn session_binding() -> Result<Option<RelayBinding>, String> {
  match session_source().await? {
    RelaySource::Official => Ok(None),
    RelaySource::Local(binding) => Ok(Some(binding)),
  }
}

/// The control plane's source. The remote-control slice reads the token
/// through [`control_token`], which is built on this.
pub async fn control_source() -> Result<RelaySource, String> {
  if !selected_control().await {
    return Ok(RelaySource::Official);
  }
  Ok(RelaySource::Local(binding_now(true)?.ok_or_else(|| {
    crate::backend_error("LOCAL_RELAY_NOT_PAIRED")
  })?))
}

/// The control plane's bearer.
///
/// Separate from the session plane's accessor on purpose: the two switches are
/// independent, and a bridge that followed the session switch would dial the
/// relay with a session token (or the cloud with a relay token) the moment
/// only one of them is on. The bridge URL and this token therefore derive from
/// the control selection alone.
pub async fn control_token() -> Result<String, String> {
  control_source().await?.token()
}

pub async fn session_source() -> Result<RelaySource, String> {
  if !selected_session().await {
    return Ok(RelaySource::Official);
  }
  Ok(RelaySource::Local(binding_now(true)?.ok_or_else(|| {
    crate::backend_error("LOCAL_RELAY_NOT_PAIRED")
  })?))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn local_binding() -> RelayBinding {
    RelayBinding {
      relay_url: "http://relay.lan:8088".to_string(),
      token: "token".to_string(),
      relay_name: None,
      device_name: None,
      device_id: None,
      role: "controller".to_string(),
      protocol: None,
      paired_at: 0,
    }
  }

  #[test]
  fn only_community_mode_a_switch_and_no_account_select_the_local_plane() {
    let cases = [
      (true, true, false, true),
      (true, false, false, false),
      (false, true, false, false),
      (true, true, true, false),
      (false, false, true, false),
    ];
    for (community, switch, signed_in, expected) in cases {
      assert_eq!(
        chosen(community, switch, signed_in),
        expected,
        "community={community} switch={switch} signed_in={signed_in}"
      );
    }
  }

  #[test]
  fn a_selected_install_that_is_not_paired_answers_a_local_code_not_the_cloud() {
    let binding = local_binding();
    assert_eq!(pick_binding(false, None, None), Ok(None));
    assert_eq!(
      pick_binding(true, None, None),
      Err(crate::backend_error("LOCAL_RELAY_NOT_CONFIGURED"))
    );
    assert_eq!(
      pick_binding(true, Some("http://relay.lan:8088".into()), None),
      Err(crate::backend_error("LOCAL_RELAY_NOT_PAIRED"))
    );
    // A binding from a relay the settings no longer name is stale, not usable.
    let mut other = binding.clone();
    other.relay_url = "http://relay.old:8088".to_string();
    assert_eq!(
      pick_binding(true, Some("http://relay.lan:8088".into()), Some(other)),
      Err(crate::backend_error("LOCAL_RELAY_NOT_PAIRED"))
    );
    assert_eq!(
      pick_binding(
        true,
        Some("http://relay.lan:8088".into()),
        Some(binding.clone())
      ),
      Ok(Some(binding))
    );
  }

  #[test]
  fn the_base_urls_and_the_mcp_endpoint_follow_the_source() {
    let local = RelaySource::Local(local_binding());
    assert_eq!(local.http_base(), "http://relay.lan:8088");
    assert_eq!(local.ws_base(), "ws://relay.lan:8088");
    assert_eq!(local.mcp_url(), "http://relay.lan:8088/api/mcp");
    assert_eq!(local.token().unwrap(), "token");

    let official = RelaySource::Official;
    assert_eq!(official.http_base(), crate::cloud_auth::CLOUD_API_URL);
    assert_eq!(
      official.ws_base(),
      binding::ws_base(crate::cloud_auth::CLOUD_API_URL)
    );
    assert_eq!(
      official.mcp_url(),
      format!("{}/api/mcp", crate::cloud_auth::CLOUD_API_URL)
    );
  }
}
