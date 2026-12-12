//! The self-hosted relay of a community install.
//!
//! A community install can point its remote planes at its own relay instead of
//! Donut cloud: the remote-control bridge, the interactive remote sessions and
//! the MCP endpoint all take their base URL and bearer from here.
//!
//! Selection is the same shape as the local Cookie Bot and the local agent:
//! community mode on, the per-capability switch on, nobody signed in. Once
//! selected, a half-paired install answers a local error (`LOCAL_RELAY_*`) and
//! never silently falls through to Donut cloud.
//!
//! Readiness is separate from selection. The capability layer registers the two
//! probes below; only `ready` opens a consumer gate. The probe itself is
//! synchronous and reads a cache, because the capability snapshot is read on
//! every settings page while the relay may be on another machine.

pub mod binding;
pub mod health;
pub mod pair;
pub mod remote_control;
pub mod source;

pub use binding::{ws_base, RelayBinding};
pub use health::{probe_control, probe_session, refresh_health_if_stale, refresh_health_now};
pub use pair::{RelayPairingStatus, RelayTest};
pub use source::{
  control_binding_now, control_token, official_access_token, selected_control_now,
  selected_session, selected_session_now, session_binding, session_binding_now,
};

use crate::local_capabilities::Probe;

/// The gate every local remote-entry passes: ready, or a local error naming
/// why not. Mirrors `local_agent::ensure_ready`.
pub fn ensure_session_ready() -> Result<(), String> {
  match probe_session() {
    Probe::Ready => Ok(()),
    Probe::NeedsSetup { missing } => {
      let code = if missing.iter().any(|field| field == "relayUrl") {
        "LOCAL_RELAY_NOT_CONFIGURED"
      } else {
        "LOCAL_RELAY_NOT_PAIRED"
      };
      Err(crate::backend_error(code))
    }
    Probe::Failed { code, detail } => Err(crate::backend_error_with_detail(code, detail)),
    Probe::Unavailable => Err(crate::backend_error("LOCAL_RELAY_NOT_PAIRED")),
  }
}

/// The control-plane counterpart of [`ensure_session_ready`], used by the
/// bridge and credential commands. Wired into those commands by the remote
/// control slice; this slice ships the gate beside its session twin.
pub fn ensure_control_ready() -> Result<(), String> {
  match probe_control() {
    Probe::Ready => Ok(()),
    Probe::NeedsSetup { missing } => {
      let code = if missing.iter().any(|field| field == "relayUrl") {
        "LOCAL_RELAY_NOT_CONFIGURED"
      } else {
        "LOCAL_RELAY_NOT_PAIRED"
      };
      Err(crate::backend_error(code))
    }
    Probe::Failed { code, detail } => Err(crate::backend_error_with_detail(code, detail)),
    Probe::Unavailable => Err(crate::backend_error("LOCAL_RELAY_NOT_PAIRED")),
  }
}

/// Which server the remote-control plane should use, before asking whether it
/// is usable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlPlane {
  /// A signed-in account always resolves through Donut cloud.
  Official,
  /// Community mode, the control switch and no account select the relay.
  Local,
  /// No account and no local selection: remote control needs a sign-in.
  NeedsAccount,
}

/// The selection rule, split out so all four arms are testable without a
/// settings file or a session.
fn control_plane(signed_in: bool, selected: bool) -> ControlPlane {
  if signed_in {
    ControlPlane::Official
  } else if selected {
    ControlPlane::Local
  } else {
    ControlPlane::NeedsAccount
  }
}

/// The gate every remote-control entry passes: the official account, or a
/// local relay that is ready.
///
/// A selected-but-unusable relay answers its own code (unconfigured, not
/// paired, unreachable) rather than the cloud's "sign in", because the person
/// already chose a local plane and needs to fix that one.
pub async fn ensure_control_available() -> Result<(), String> {
  let plane = control_plane(
    crate::cloud_auth::CLOUD_AUTH.is_logged_in().await,
    source::selected_control().await,
  );
  match plane {
    ControlPlane::Official => Ok(()),
    ControlPlane::Local => ensure_control_ready(),
    ControlPlane::NeedsAccount => Err(crate::backend_error("MCP_REMOTE_REQUIRES_SIGN_IN")),
  }
}

/// Whether the relay is the control plane AND ready. `Ok(false)` means the
/// official plane is in charge; `Err` carries the local code that names what
/// a selected relay still needs, so the UI can translate it.
pub async fn control_local_ready() -> Result<bool, String> {
  let plane = control_plane(
    crate::cloud_auth::CLOUD_AUTH.is_logged_in().await,
    source::selected_control().await,
  );
  match plane {
    ControlPlane::Local => {
      ensure_control_ready()?;
      Ok(true)
    }
    _ => Ok(false),
  }
}

/// Pair this desktop with the relay named in the community settings.
#[tauri::command]
pub async fn local_relay_pair(
  code: String,
  name: Option<String>,
) -> Result<RelayPairingStatus, String> {
  pair::pair(&code, name.as_deref()).await
}

/// Forget the sealed binding and the answers taken against it.
#[tauri::command]
pub fn local_relay_unpair() -> Result<RelayPairingStatus, String> {
  pair::unpair()
}

/// What this install is paired with, plus the cached health answer.
#[tauri::command]
pub fn local_relay_status() -> RelayPairingStatus {
  pair::status()
}

/// Probe the relay once and answer a receipt.
#[tauri::command]
pub async fn local_relay_test() -> Result<RelayTest, String> {
  pair::test().await
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_signed_in_install_always_resolves_through_the_official_plane() {
    assert_eq!(control_plane(true, false), ControlPlane::Official);
    // Even with a local selection on disk, a signed-in account wins: the two
    // planes never split one install's credentials.
    assert_eq!(control_plane(true, true), ControlPlane::Official);
  }

  #[test]
  fn without_an_account_only_an_enabled_control_switch_selects_the_relay() {
    assert_eq!(control_plane(false, true), ControlPlane::Local);
    assert_eq!(control_plane(false, false), ControlPlane::NeedsAccount);
  }
}
