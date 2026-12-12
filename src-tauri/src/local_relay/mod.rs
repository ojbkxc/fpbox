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
pub mod source;

pub use binding::{ws_base, RelayBinding};
pub use health::{probe_control, probe_session, refresh_health_if_stale, refresh_health_now};
pub use pair::{RelayPairingStatus, RelayTest};
pub use source::{
  control_binding_now, official_access_token, selected_session, selected_session_now,
  session_binding, session_binding_now,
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
#[allow(dead_code)]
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
