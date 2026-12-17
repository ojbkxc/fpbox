//! The local capability layer of a community install.
//!
//! This is a **second, explicitly separate layer** beside
//! [`crate::cloud_auth::Entitlements`]. The official entitlement contract and
//! its resolution chain are not touched: nothing here writes into
//! `Entitlements`, `CloudUser`, or the community entitlement set. What this
//! module adds is:
//!
//! - the per-capability switches in [`crate::settings_manager::CommunityServices`];
//! - a health state per capability (`off`, `needs_setup`, `ready`,
//!   `degraded`, `unreachable`) the UI can render;
//! - one snapshot command and one change event.
//!
//! The layer is active only when community mode is on and no Donut account is
//! signed in — the same boundary the self-hosted sync source already uses. A
//! signed-in account always resolves through the server, and community mode
//! off restores upstream behavior exactly.
//!
//! A switch being on does **not** open a feature. Only `ready` does, and
//! readiness comes from the implementation probes below. This build ships no
//! local implementation yet, so every enabled capability honestly reports
//! `degraded` with [`UNAVAILABLE`]; consumers that OR this layer against the
//! official answer stay closed. Later waves register their probe in [`PROBES`]
//! (one entry each) and the state machine here does not change.

use crate::settings_manager::{CommunityServiceMode, CommunityServices, SettingsManager};
use serde::{Deserialize, Serialize};

/// Emitted whenever the snapshot may have changed (a settings save, a manual
/// check, sign-in or sign-out). The frontend re-reads the command.
pub const EVENT_LOCAL_CAPABILITIES: &str = "local-capabilities-changed";

/// An enabled capability whose local implementation is not in this build.
pub const UNAVAILABLE: &str = "LOCAL_CAPABILITY_UNAVAILABLE";

/// The capabilities this layer governs. Serialized names match the
/// [`LocalCapabilities`] fields the frontend reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalCapability {
  CookieBot,
  Agent,
  Scheduler,
  RemoteControl,
  RemoteSession,
  Team,
}

/// What a local implementation's readiness probe answers.
///
/// This is the registration seam later capability waves use. `Unavailable` is
/// what a capability with no registered probe reports; `NeedsSetup` lets an
/// implementation that IS present name what the person still has to provide
/// (a browser, a directory) without pretending the feature is broken.
#[allow(dead_code)]
pub enum Probe {
  /// The implementation is present and usable, with nothing left to set up.
  Ready,
  /// This build does not contain the implementation.
  Unavailable,
  /// The implementation is present, but something must be set up first.
  NeedsSetup { missing: Vec<String> },
  /// The implementation is present but its service is not usable right now.
  Failed { code: &'static str, detail: String },
}

type ProbeFn = fn() -> Probe;

/// Implementations register their readiness probe here. A capability with no
/// entry reports `Unavailable`; each capability wave appends one
/// `(LocalCapability::…, module::probe)` entry and nothing else here changes.
static PROBES: &[(LocalCapability, ProbeFn)] = &[
  (LocalCapability::CookieBot, crate::local_cookie_bot::probe),
  (LocalCapability::Agent, crate::local_agent::probe),
  (
    LocalCapability::Scheduler,
    crate::local_agent::scheduler_probe,
  ),
  (
    LocalCapability::RemoteControl,
    crate::local_relay::probe_control,
  ),
  (
    LocalCapability::RemoteSession,
    crate::local_relay::probe_session,
  ),
  (LocalCapability::Team, crate::community_identity::probe_team),
];

fn probe(capability: LocalCapability) -> Probe {
  PROBES
    .iter()
    .find(|(name, _)| *name == capability)
    .map_or(Probe::Unavailable, |(_, probe)| probe())
}

/// One capability's state, as the frontend reads it. The tag keeps the wire
/// shape stable: `{"state":"needsSetup","missing":[…]}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum CapabilityState {
  Off,
  Ready {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
  },
  NeedsSetup {
    missing: Vec<String>,
  },
  Degraded {
    code: String,
    detail: String,
  },
  Unreachable {
    detail: String,
  },
}

/// The whole layer, as one snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalCapabilities {
  /// Whether the layer participates at all: community mode on, signed out.
  pub active: bool,
  pub mode: CommunityServiceMode,
  pub cookie_bot: CapabilityState,
  pub agent: CapabilityState,
  pub scheduler: CapabilityState,
  pub remote_control: CapabilityState,
  pub remote_session: CapabilityState,
  pub team: CapabilityState,
  /// Unix seconds this snapshot was computed.
  pub checked_at: u64,
}

fn configured(value: &Option<String>) -> bool {
  value.as_deref().is_some_and(|text| !text.trim().is_empty())
}

/// The state of one capability: a switch nobody turned on is `off`, an
/// enabled one must name its missing settings before a probe is asked, and an
/// implementation that is absent or failing never reads as `ready`.
///
/// The probe is a thunk so a switched-off or under-configured capability never
/// runs it. Probes touch real resources (the local Cookie Bot probe opens its
/// store), and asking one for a capability nobody enabled wrote files on every
/// settings read.
fn state_from_probe(
  switch: bool,
  missing: &[&str],
  result: impl FnOnce() -> Probe,
) -> CapabilityState {
  if !switch {
    return CapabilityState::Off;
  }
  if !missing.is_empty() {
    return CapabilityState::NeedsSetup {
      missing: missing.iter().map(|field| (*field).to_string()).collect(),
    };
  }
  match result() {
    Probe::Ready => CapabilityState::Ready { detail: None },
    Probe::Unavailable => CapabilityState::Degraded {
      code: UNAVAILABLE.to_string(),
      detail: "This build does not include the local implementation yet.".to_string(),
    },
    Probe::NeedsSetup { missing } => CapabilityState::NeedsSetup { missing },
    Probe::Failed { code, detail } => CapabilityState::Degraded {
      code: code.to_string(),
      detail,
    },
  }
}

fn state_for(switch: bool, missing: &[&str], capability: LocalCapability) -> CapabilityState {
  state_from_probe(switch, missing, || probe(capability))
}

fn off_snapshot(mode: CommunityServiceMode, active: bool, now: u64) -> LocalCapabilities {
  LocalCapabilities {
    active,
    mode,
    cookie_bot: CapabilityState::Off,
    agent: CapabilityState::Off,
    scheduler: CapabilityState::Off,
    remote_control: CapabilityState::Off,
    remote_session: CapabilityState::Off,
    team: CapabilityState::Off,
    checked_at: now,
  }
}

/// The snapshot for one settings read and login state. Pure, so every branch
/// is testable without the filesystem or an account.
fn compute(
  community_mode: bool,
  signed_in: bool,
  services: &CommunityServices,
  now: u64,
) -> LocalCapabilities {
  let active = community_mode && !signed_in;
  if !active {
    return off_snapshot(services.mode, false, now);
  }

  let mut agent_missing = Vec::new();
  if !configured(&services.agent_llm_base_url) {
    agent_missing.push("agentLlmBaseUrl");
  }
  if !configured(&services.agent_llm_model) {
    agent_missing.push("agentLlmModel");
  }
  let relay_missing: &[&str] = if configured(&services.relay_url) {
    &[]
  } else {
    &["relayUrl"]
  };

  LocalCapabilities {
    active,
    mode: services.mode,
    cookie_bot: state_for(services.cookie_bot_local, &[], LocalCapability::CookieBot),
    agent: state_for(services.agent_local, &agent_missing, LocalCapability::Agent),
    scheduler: state_for(services.scheduler_local, &[], LocalCapability::Scheduler),
    remote_control: state_for(
      services.remote_control_local,
      relay_missing,
      LocalCapability::RemoteControl,
    ),
    remote_session: state_for(
      services.remote_session_local,
      relay_missing,
      LocalCapability::RemoteSession,
    ),
    // `auth_base` also accepts the self-hosted sync server as the identity
    // base, so the probe decides what an empty `auth_url` means. Checking
    // `auth_url` here first would hide the sign-in form on an install that
    // only configured `sync_server_url`.
    team: state_for(services.team_local, &[], LocalCapability::Team),
    checked_at: now,
  }
}

/// Read the current settings and login state, then compute the snapshot.
///
/// The relay's readiness is cached and refreshed here, bounded by a timeout:
/// a settings read may cost one probe when the answer has aged out, and never
/// fails because the relay did not answer. Every other probe is local.
pub async fn current() -> LocalCapabilities {
  tokio::join!(
    crate::local_relay::refresh_health_if_stale(),
    crate::community_identity::refresh_health_if_stale()
  );
  compute_current().await
}

/// The snapshot without touching the relay cache. Used by the forced check,
/// which refreshes the cache itself.
async fn compute_current() -> LocalCapabilities {
  let settings = SettingsManager::instance()
    .load_settings()
    .unwrap_or_default();
  let signed_in = crate::cloud_auth::CLOUD_AUTH.is_logged_in().await;
  compute(
    settings.community_mode,
    signed_in,
    &settings.community_services,
    crate::proxy_manager::now_secs(),
  )
}

/// Tell open surfaces the snapshot may have changed.
pub fn notify_changed() {
  let _ = crate::events::emit_empty(EVENT_LOCAL_CAPABILITIES);
}

/// The cached-or-computed snapshot for the settings page and gates. Cheap:
/// one settings read and an in-process login check; no network.
#[tauri::command]
pub async fn get_local_capabilities() -> Result<LocalCapabilities, String> {
  Ok(current().await)
}

/// Force a fresh read and tell every surface. The relay's cached answer is
/// refreshed first (bounded), so the "check now" button re-tests the service
/// rather than reprinting the previous verdict.
#[tauri::command]
pub async fn check_local_capabilities() -> Result<LocalCapabilities, String> {
  tokio::join!(
    crate::local_relay::refresh_health_now(),
    crate::community_identity::refresh_health_now()
  );
  let capabilities = compute_current().await;
  let _ = crate::events::emit(EVENT_LOCAL_CAPABILITIES, &capabilities);
  Ok(capabilities)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn services() -> CommunityServices {
    CommunityServices::default()
  }

  #[test]
  fn community_mode_off_or_a_signed_in_account_turns_the_layer_off() {
    let mut services = services();
    services.cookie_bot_local = true;
    services.agent_llm_base_url = Some("http://127.0.0.1:11434/v1".into());
    services.agent_llm_model = Some("llama3".into());

    let community_off = compute(false, false, &services, 1);
    assert!(!community_off.active);
    assert_eq!(community_off.cookie_bot, CapabilityState::Off);
    assert_eq!(community_off.agent, CapabilityState::Off);

    let signed_in = compute(true, true, &services, 1);
    assert!(!signed_in.active);
    assert_eq!(signed_in.cookie_bot, CapabilityState::Off);
    assert_eq!(signed_in.agent, CapabilityState::Off);
  }

  #[test]
  fn a_switch_that_is_off_stays_off() {
    let capabilities = compute(true, false, &services(), 1);
    assert!(capabilities.active);
    for state in [
      &capabilities.cookie_bot,
      &capabilities.agent,
      &capabilities.scheduler,
      &capabilities.remote_control,
      &capabilities.remote_session,
      &capabilities.team,
    ] {
      assert_eq!(*state, CapabilityState::Off);
    }
  }

  #[test]
  #[serial_test::serial]
  fn an_enabled_capability_names_what_it_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    crate::settings_manager::SettingsManager::instance()
      .save_settings(&crate::settings_manager::AppSettings::default())
      .unwrap();
    let mut services = services();
    services.agent_local = true;
    services.remote_control_local = true;
    services.remote_session_local = true;
    services.team_local = true;

    let capabilities = compute(true, false, &services, 1);
    assert_eq!(
      capabilities.agent,
      CapabilityState::NeedsSetup {
        missing: vec!["agentLlmBaseUrl".into(), "agentLlmModel".into()]
      }
    );
    assert_eq!(
      capabilities.remote_control,
      CapabilityState::NeedsSetup {
        missing: vec!["relayUrl".into()]
      }
    );
    assert_eq!(
      capabilities.remote_session,
      CapabilityState::NeedsSetup {
        missing: vec!["relayUrl".into()]
      }
    );
    assert_eq!(
      capabilities.team,
      CapabilityState::NeedsSetup {
        missing: vec!["authUrl".into()]
      }
    );
  }

  #[test]
  #[serial_test::serial]
  fn the_team_capability_falls_back_to_the_sync_server_address() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    let saved = crate::settings_manager::AppSettings {
      community_mode: true,
      sync_server_url: Some("http://sync.lan:8080".to_string()),
      community_services: crate::settings_manager::CommunityServices {
        team_local: true,
        auth_url: None,
        ..Default::default()
      },
      ..Default::default()
    };
    crate::settings_manager::SettingsManager::instance()
      .save_settings(&saved)
      .unwrap();
    // No `auth_url`, but the configured sync server is the identity base:
    // the probe runs instead of short-circuiting on "authUrl".
    let capabilities = compute(true, false, &saved.community_services, 1);
    assert_eq!(
      capabilities.team,
      CapabilityState::NeedsSetup {
        missing: vec!["localLogin".to_string()]
      }
    );
  }

  #[test]
  fn a_blank_endpoint_counts_as_missing() {
    let mut services = services();
    services.remote_control_local = true;
    services.relay_url = Some("   ".into());
    let capabilities = compute(true, false, &services, 1);
    assert_eq!(
      capabilities.remote_control,
      CapabilityState::NeedsSetup {
        missing: vec!["relayUrl".into()]
      }
    );
  }

  #[test]
  fn a_configured_capability_without_an_implementation_is_degraded_not_ready() {
    // Until a wave registers its probe, an enabled and configured capability
    // must never read as ready: consumer gates would open a feature that does
    // not exist. The state stays honest (`degraded` + a stable code).
    //
    // Cookie Bot and the agent graduated when W3 and W4.1 registered their
    // probes; their own answers are covered by their module tests, which
    // control the environment the probes read. The scheduler now has a probe
    // of its own, but it refuses to be ready before the agent is.
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    crate::settings_manager::SettingsManager::instance()
      .save_settings(&crate::settings_manager::AppSettings::default())
      .unwrap();
    let mut services = services();
    services.scheduler_local = true;

    let capabilities = compute(true, false, &services, 1);
    assert_eq!(
      capabilities.scheduler,
      CapabilityState::Degraded {
        code: "LOCAL_SCHEDULER_NOT_READY".to_string(),
        detail: "The local agent must be ready before its schedules can run.".to_string(),
      }
    );
  }

  #[test]
  #[serial_test::serial]
  fn the_registered_probes_open_their_capabilities() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    let settings = crate::settings_manager::AppSettings {
      community_mode: true,
      community_services: crate::settings_manager::CommunityServices {
        agent_local: true,
        scheduler_local: true,
        agent_llm_base_url: Some("http://127.0.0.1:9/v1".to_string()),
        agent_llm_model: Some("test-model".to_string()),
        ..Default::default()
      },
      ..Default::default()
    };
    crate::settings_manager::SettingsManager::instance()
      .save_settings(&settings)
      .unwrap();
    let capabilities = compute(true, false, &settings.community_services, 1);
    assert_eq!(capabilities.agent, CapabilityState::Ready { detail: None });
    assert_eq!(
      capabilities.scheduler,
      CapabilityState::Ready { detail: None }
    );
  }

  #[test]
  #[serial_test::serial]
  fn the_registered_team_probe_names_the_local_login() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    let settings = crate::settings_manager::AppSettings {
      community_mode: true,
      community_services: crate::settings_manager::CommunityServices {
        team_local: true,
        auth_url: Some("http://127.0.0.1:9".to_string()),
        ..Default::default()
      },
      ..Default::default()
    };
    crate::settings_manager::SettingsManager::instance()
      .save_settings(&settings)
      .unwrap();
    let capabilities = compute(true, false, &settings.community_services, 1);
    assert_eq!(
      capabilities.team,
      CapabilityState::NeedsSetup {
        missing: vec!["localLogin".to_string()]
      }
    );
  }

  #[test]
  fn the_probe_seam_maps_every_answer_without_a_second_parser() {
    // This is the seam later waves plug into (`PROBES`): a Ready probe is the
    // only answer that opens a gate; a failing one keeps its own code.
    assert_eq!(
      state_from_probe(true, &[], || Probe::Ready),
      CapabilityState::Ready { detail: None }
    );
    assert_eq!(
      state_from_probe(true, &[], || Probe::Unavailable),
      CapabilityState::Degraded {
        code: UNAVAILABLE.to_string(),
        detail: "This build does not include the local implementation yet.".to_string(),
      }
    );
    assert_eq!(
      state_from_probe(true, &[], || Probe::Failed {
        code: "LOCAL_COOKIE_BOT_UNAVAILABLE",
        detail: "store not writable".into(),
      }),
      CapabilityState::Degraded {
        code: "LOCAL_COOKIE_BOT_UNAVAILABLE".to_string(),
        detail: "store not writable".to_string(),
      }
    );
    // A missing setting is reported before the probe is consulted.
    assert_eq!(
      state_from_probe(true, &["relayUrl"], || Probe::Ready),
      CapabilityState::NeedsSetup {
        missing: vec!["relayUrl".into()]
      }
    );
    // And a switched-off capability never runs its probe at all: probes touch
    // real stores, so asking one for a feature nobody enabled wrote files.
    let called = std::cell::Cell::new(false);
    assert_eq!(
      state_from_probe(false, &[], || {
        called.set(true);
        Probe::Ready
      }),
      CapabilityState::Off
    );
    assert!(!called.get(), "a probe ran for a switched-off capability");
  }

  #[test]
  fn the_wire_shape_is_the_frontend_contract() {
    let capabilities = compute(true, false, &services(), 7);
    let value = serde_json::to_value(&capabilities).expect("snapshot serializes");
    assert_eq!(value["active"], true);
    assert_eq!(value["mode"], "official");
    assert_eq!(value["checkedAt"], 7);
    assert_eq!(value["cookieBot"]["state"], "off");
    assert_eq!(value["remoteControl"]["state"], "off");

    let missing = serde_json::to_value(CapabilityState::NeedsSetup {
      missing: vec!["relayUrl".into()],
    })
    .unwrap();
    assert_eq!(missing["state"], "needsSetup");
    assert_eq!(missing["missing"], serde_json::json!(["relayUrl"]));
  }
}
