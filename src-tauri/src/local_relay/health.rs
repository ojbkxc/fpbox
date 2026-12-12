//! What the install knows about its relay, kept out of the settings read.
//!
//! The capability snapshot is computed synchronously and is read on every
//! settings page (and by every gate). A probe therefore never performs a
//! network call: it reads a cached answer that a bounded refresh keeps fresh.
//! The refresh is triggered by `current()`, the explicit "check now" command
//! and a successful pairing — never by a hot read path beyond its 300 s window.
//!
//! Three answers, like the local agent's model health: unknown is not broken
//! (a switch that was just turned on must not read as a failure), reachable is
//! not authorised (the bearer can still be refused), and a relay that cannot be
//! reached is a state the person can act on.

use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::RwLock;
use std::time::Duration;

use super::binding::{self, normalize_relay_url, RelayBinding};
use crate::local_capabilities::Probe;
use crate::settings_manager::SettingsManager;

/// How long a cached health answer is trusted.
const HEALTH_EVERY: u64 = 300;
/// The whole refresh, both requests included, may not outlive this.
const REFRESH_TIMEOUT: Duration = Duration::from_millis(2_500);

/// What one refresh learned. Stored as a whole so a reader never sees a
/// half-updated answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayHealth {
  /// Unix seconds this answer was taken.
  pub checked_at: u64,
  /// `/health` answered.
  pub reachable: bool,
  /// The bearer was accepted by the session hosts read; `None` when unknown.
  pub authorized: Option<bool>,
  /// Status of the `/health` request.
  pub http_status: Option<u16>,
  /// Status of the authenticated hosts request.
  pub hosts_status: Option<u16>,
  /// The protocol the relay announced on `/health`, for display.
  pub protocol: Option<String>,
  /// Hosts registered for this controller; `None` when the read could not say.
  pub hosts: Option<usize>,
  /// Last error as a `{"code":…}` envelope the UI translates.
  pub last_error: Option<String>,
}

impl RelayHealth {
  fn unknown(now: u64) -> Self {
    Self {
      checked_at: now,
      reachable: false,
      authorized: None,
      http_status: None,
      hosts_status: None,
      protocol: None,
      hosts: None,
      last_error: Some(crate::backend_error("LOCAL_RELAY_UNREACHABLE")),
    }
  }
}

static HEALTH: RwLock<Option<RelayHealth>> = RwLock::new(None);
static REFRESHING: AtomicBool = AtomicBool::new(false);

/// The last bridge outcome: 0 unknown, 1 connected, 2 unauthorised, 3 failed.
///
/// The remote-control bridge lives in `mcp_remote` and records its handshake
/// here, so the capability probe can answer without a socket of its own.
static BRIDGE: AtomicU8 = AtomicU8::new(0);

/// The state one handshake outcome records: 0 unknown, 1 connected,
/// 2 unauthorised, 3 failed.
///
/// A stop and a graceful close arrive with no error code and leave the answer
/// unknown rather than failed: the bridge was deliberately ended, and a
/// capability that reads that as a broken relay would degrade a plane the
/// person just switched off themselves.
fn bridge_state(connected: bool, error_code: Option<&str>) -> u8 {
  if connected {
    return 1;
  }
  match error_code {
    Some("MCP_REMOTE_UNAUTHORIZED" | "LOCAL_RELAY_UNAUTHORIZED") => 2,
    Some(_) => 3,
    None => 0,
  }
}

/// Record how the last remote-control handshake ended. `connected` is the
/// relay's `hello`; an error code of `MCP_REMOTE_UNAUTHORIZED` or
/// `LOCAL_RELAY_UNAUTHORIZED` marks the pair as refused rather than merely
/// unreachable, because the two ask the person to do different things.
///
/// The bridge records through this in the remote-control slice; the probe
/// already consumes the answer, so an install that never starts the bridge
/// simply reads "unknown".
pub fn note_bridge_state(connected: bool, error_code: Option<&str>) {
  BRIDGE.store(bridge_state(connected, error_code), Ordering::SeqCst);
}

pub fn clear_bridge_state() {
  BRIDGE.store(0, Ordering::SeqCst);
}

pub fn health() -> Option<RelayHealth> {
  HEALTH
    .read()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .clone()
}

fn store(health: RelayHealth) {
  *HEALTH
    .write()
    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(health);
}

pub fn clear() {
  *HEALTH
    .write()
    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
  REFRESHING.store(false, Ordering::SeqCst);
  clear_bridge_state();
}

fn now() -> u64 {
  crate::proxy_manager::now_secs()
}

fn stale() -> bool {
  health().is_none_or(|health| now().saturating_sub(health.checked_at) >= HEALTH_EVERY)
}

/// The relay this install is configured for and paired with, if any.
///
/// The settings URL and the binding must agree: a person who points the app at
/// a different relay while a binding from the old one is still on disk is not
/// paired with the new one yet.
fn bound_relay() -> Option<(String, RelayBinding)> {
  let settings = SettingsManager::instance().load_settings().ok()?;
  let configured = settings
    .community_services
    .relay_url
    .as_deref()
    .and_then(normalize_relay_url)?;
  let binding = binding::load().filter(|binding| binding.relay_url == configured)?;
  Some((configured, binding))
}

/// Refresh the cached answer when it has aged out. Returns at once when the
/// install has no relay or no binding, and never propagates a network error.
pub async fn refresh_health_if_stale() {
  if !stale() {
    return;
  }
  refresh_health(false).await;
}

/// Force a fresh answer. Used by the explicit connection test and by pairing.
pub async fn refresh_health_now() {
  refresh_health(true).await;
}

async fn refresh_health(force: bool) {
  if !force && !stale() {
    return;
  }
  let Some((relay, binding)) = bound_relay() else {
    clear();
    return;
  };
  // One refresh at a time: the settings page, the event listener and the test
  // button can all ask within the same tick, and a relay must not receive
  // three probes because of it.
  if REFRESHING.swap(true, Ordering::SeqCst) {
    return;
  }
  let answer =
    match tokio::time::timeout(REFRESH_TIMEOUT, probe_relay(&relay, Some(&binding))).await {
      Ok(answer) => answer,
      Err(_) => RelayHealth::unknown(now()),
    };
  REFRESHING.store(false, Ordering::SeqCst);
  let changed = health().as_ref() != Some(&answer);
  store(answer);
  if changed {
    crate::local_capabilities::notify_changed();
  }
}

/// One probe of one relay, with or without a credential.
///
/// `refresh_health` stores the answer; the explicit pairing test also uses it
/// for an unpaired relay, where `/health` alone still says whether the address
/// is right.
pub(crate) async fn probe_relay(relay: &str, binding: Option<&RelayBinding>) -> RelayHealth {
  probe_once(relay, binding).await
}

async fn probe_once(relay: &str, binding: Option<&RelayBinding>) -> RelayHealth {
  let client = match reqwest::Client::builder()
    .connect_timeout(Duration::from_secs(1))
    .timeout(Duration::from_secs(2))
    .build()
  {
    Ok(client) => client,
    Err(_) => return RelayHealth::unknown(now()),
  };

  let mut health = RelayHealth {
    checked_at: now(),
    reachable: false,
    authorized: None,
    http_status: None,
    hosts_status: None,
    protocol: None,
    hosts: None,
    last_error: None,
  };

  match client.get(format!("{relay}/health")).send().await {
    Ok(response) => {
      health.reachable = true;
      health.http_status = Some(response.status().as_u16());
      if let Ok(body) = response.text().await {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&body) {
          health.protocol = value
            .get("protocol")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        }
      }
    }
    Err(_) => {
      health.last_error = Some(crate::backend_error("LOCAL_RELAY_UNREACHABLE"));
      return health;
    }
  }

  // The authenticated read does double duty: it proves the bearer is accepted
  // and it counts the hosts this controller may schedule onto. Without a
  // binding there is nothing to authenticate with; the health answer stands.
  let Some(binding) = binding else {
    return health;
  };

  match client
    .get(format!("{relay}/api/remote-sessions/hosts"))
    .bearer_auth(&binding.token)
    .send()
    .await
  {
    Ok(response) => {
      let status = response.status().as_u16();
      health.hosts_status = Some(status);
      if (200..300).contains(&status) {
        health.authorized = Some(true);
        if let Ok(body) = response.text().await {
          health.hosts = parse_host_count(&body);
        }
      } else if matches!(status, 401 | 403) {
        health.authorized = Some(false);
        health.last_error = Some(crate::backend_error("LOCAL_RELAY_UNAUTHORIZED"));
      } else if status == 404 {
        // A relay that does not publish a host list is not a relay with no
        // hosts; leave the count unknown and let the start request answer.
        health.authorized = Some(true);
      } else {
        health.last_error = Some(crate::backend_error("LOCAL_RELAY_UNREACHABLE"));
      }
    }
    Err(_) => {
      health.last_error = Some(crate::backend_error("LOCAL_RELAY_UNREACHABLE"));
    }
  }
  health
}

/// Count the hosts in the shape the contract names, tolerating the two spellings
/// a relay can reasonably send (`{"hosts":[…]}` and a bare array). Anything
/// else is "unknown", not "zero": zero opens a degraded state, and inventing it
/// from an unreadable body would hide a working relay behind a false error.
pub fn parse_host_count(body: &str) -> Option<usize> {
  let value: serde_json::Value = serde_json::from_str(body.trim()).ok()?;
  if let Some(hosts) = value.get("hosts").and_then(serde_json::Value::as_array) {
    return Some(hosts.len());
  }
  if let Some(count) = value.get("count").and_then(serde_json::Value::as_u64) {
    return Some(usize::try_from(count).unwrap_or(usize::MAX));
  }
  value.as_array().map(Vec::len)
}

/// The readiness probe the capability layer registers. Synchronous by design:
/// it reads the cached answer above and nothing else.
pub fn probe_control() -> Probe {
  map_probe(
    false,
    bound_relay().is_some(),
    health().as_ref(),
    BRIDGE.load(Ordering::SeqCst),
  )
}

pub fn probe_session() -> Probe {
  map_probe(
    true,
    bound_relay().is_some(),
    health().as_ref(),
    BRIDGE.load(Ordering::SeqCst),
  )
}

fn map_probe(session: bool, bound: bool, health: Option<&RelayHealth>, bridge: u8) -> Probe {
  if !bound {
    return Probe::NeedsSetup {
      missing: vec!["relayPairing".to_string()],
    };
  }
  let Some(health) = health else {
    // Unknown is not broken: pairing is followed by a refresh, and a switch
    // turned on a second ago must not claim a failure it has not seen.
    return Probe::Ready;
  };
  if !health.reachable {
    return Probe::Failed {
      code: "LOCAL_RELAY_UNREACHABLE",
      detail: health
        .last_error
        .clone()
        .unwrap_or_else(|| "The relay did not answer.".to_string()),
    };
  }
  if health.authorized == Some(false) {
    return Probe::Failed {
      code: "LOCAL_RELAY_UNAUTHORIZED",
      detail: "The relay refused this install's pairing token.".to_string(),
    };
  }
  if session {
    if health.hosts == Some(0) {
      return Probe::Failed {
        code: "LOCAL_RELAY_NO_HOST",
        detail: "No host is registered on the relay yet.".to_string(),
      };
    }
  } else if bridge >= 2 {
    let code = if bridge == 2 {
      "LOCAL_RELAY_UNAUTHORIZED"
    } else {
      "LOCAL_RELAY_UNREACHABLE"
    };
    return Probe::Failed {
      code,
      detail: "The last remote-control handshake did not succeed.".to_string(),
    };
  }
  Probe::Ready
}

#[cfg(test)]
mod tests {
  use super::*;

  fn healthy() -> RelayHealth {
    RelayHealth {
      checked_at: 1,
      reachable: true,
      authorized: Some(true),
      http_status: Some(200),
      hosts_status: Some(200),
      protocol: Some("fpbox-relay/1".to_string()),
      hosts: Some(1),
      last_error: None,
    }
  }

  #[test]
  fn an_unpaired_install_names_the_pairing_it_needs() {
    assert!(matches!(
      map_probe(false, false, None, 0),
      Probe::NeedsSetup { missing } if missing == vec!["relayPairing".to_string()]
    ));
  }

  #[test]
  fn an_unanswered_relay_is_degraded_not_silently_ready() {
    let mut health = healthy();
    health.reachable = false;
    health.last_error = Some(crate::backend_error("LOCAL_RELAY_UNREACHABLE"));
    assert!(matches!(
      map_probe(false, true, Some(&health), 0),
      Probe::Failed {
        code: "LOCAL_RELAY_UNREACHABLE",
        ..
      }
    ));
    assert!(matches!(
      map_probe(true, true, Some(&health), 0),
      Probe::Failed {
        code: "LOCAL_RELAY_UNREACHABLE",
        ..
      }
    ));
  }

  #[test]
  fn a_refused_token_and_an_empty_host_list_read_as_the_codes_that_name_them() {
    let mut refused = healthy();
    refused.authorized = Some(false);
    assert!(matches!(
      map_probe(false, true, Some(&refused), 0),
      Probe::Failed {
        code: "LOCAL_RELAY_UNAUTHORIZED",
        ..
      }
    ));

    let mut empty = healthy();
    empty.hosts = Some(0);
    assert!(matches!(
      map_probe(true, true, Some(&empty), 0),
      Probe::Failed {
        code: "LOCAL_RELAY_NO_HOST",
        ..
      }
    ));
    // The same relay is still a usable control plane: a host is only needed by
    // the interactive session half.
    assert!(matches!(
      map_probe(false, true, Some(&empty), 0),
      Probe::Ready
    ));
  }

  #[test]
  fn an_unknown_host_count_is_not_a_relay_with_no_hosts() {
    let mut unknown = healthy();
    unknown.hosts = None;
    assert!(matches!(
      map_probe(true, true, Some(&unknown), 0),
      Probe::Ready
    ));
  }

  #[test]
  fn a_failed_handshake_only_closes_the_control_half() {
    let health = healthy();
    assert!(matches!(
      map_probe(false, true, Some(&health), 2),
      Probe::Failed {
        code: "LOCAL_RELAY_UNAUTHORIZED",
        ..
      }
    ));
    assert!(matches!(
      map_probe(false, true, Some(&health), 3),
      Probe::Failed {
        code: "LOCAL_RELAY_UNREACHABLE",
        ..
      }
    ));
    assert!(matches!(
      map_probe(true, true, Some(&health), 3),
      Probe::Ready
    ));
  }

  #[test]
  fn host_lists_are_counted_from_both_spellings_and_unknown_stays_unknown() {
    assert_eq!(
      parse_host_count(r#"{"hosts":[{"id":"a"},{"id":"b"}]}"#),
      Some(2)
    );
    assert_eq!(parse_host_count(r#"[{"id":"a"}]"#), Some(1));
    assert_eq!(parse_host_count(r#"{"count":3}"#), Some(3));
    assert_eq!(parse_host_count(r#"{"hosts":[]}"#), Some(0));
    assert_eq!(parse_host_count("not json"), None);
    assert_eq!(parse_host_count(r#"{"ok":true}"#), None);
  }

  #[test]
  fn a_stopped_bridge_is_unknown_but_a_refused_one_is_failed() {
    assert_eq!(bridge_state(true, None), 1);
    // Deliberate stop or graceful close: nothing to fix, so nothing failed.
    assert_eq!(bridge_state(false, None), 0);
    assert_eq!(bridge_state(false, Some("MCP_REMOTE_UNAUTHORIZED")), 2);
    assert_eq!(bridge_state(false, Some("LOCAL_RELAY_UNAUTHORIZED")), 2);
    assert_eq!(bridge_state(false, Some("MCP_REMOTE_UNREACHABLE")), 3);
  }
}
