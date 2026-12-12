//! Pairing this desktop with its own relay.
//!
//! The admin mints a short code on the relay (Crockford base32, ten minutes,
//! five attempts); the person types it once here and the desktop exchanges it
//! for an opaque controller bearer. The token is sealed by [`super::binding`],
//! never written into the settings JSON, and never placed in a URL.
//!
//! The relay's own contract lives in `services/relay-protocol`:
//! `POST /api/pairing/redeem {code, role:"controller", name}` answers
//! `{controller_id, access_token}`.

use serde::Serialize;
use serde_json::json;
use std::time::Duration;

use super::binding::{self, normalize_relay_url, RelayBinding};
use super::health;
use crate::settings_manager::SettingsManager;

/// A redeem is a person pressing a button, not a hot path: a slow answer is
/// worth waiting for, a hung one is not.
const PAIR_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// What the settings card shows about this install's pairing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayPairingStatus {
  /// A relay URL is stored in the community settings.
  pub configured: bool,
  /// A binding for that exact relay is on disk.
  pub bound: bool,
  pub relay_url: Option<String>,
  pub relay_name: Option<String>,
  pub device_name: Option<String>,
  pub device_id: Option<String>,
  pub role: Option<String>,
  pub protocol: Option<String>,
  pub paired_at: Option<u64>,
  /// The cached health answer, if a refresh has landed.
  pub health: Option<health::RelayHealth>,
}

/// What the explicit connection test answered.
///
/// Separate from [`RelayPairingStatus`] because a test is a receipt for one
/// moment: it names both request statuses and never outlives the click.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayTest {
  pub configured: bool,
  pub bound: bool,
  pub reachable: bool,
  pub authorized: Option<bool>,
  pub http_status: Option<u16>,
  pub hosts_status: Option<u16>,
  pub protocol: Option<String>,
  pub hosts: Option<usize>,
  pub relay_name: Option<String>,
  pub checked_at: u64,
  pub ms: u64,
  /// Last failure as the `{"code":…}` envelope the UI translates.
  pub error: Option<String>,
}

fn configured_relay() -> Option<String> {
  SettingsManager::instance()
    .load_settings()
    .ok()
    .and_then(|settings| settings.community_services.relay_url)
    .as_deref()
    .and_then(normalize_relay_url)
}

fn binding_for(relay: &str) -> Option<RelayBinding> {
  binding::load().filter(|binding| binding.relay_url == relay)
}

/// The device name the relay records for this pairing.
fn device_name(requested: Option<&str>) -> String {
  requested
    .map(str::trim)
    .filter(|name| !name.is_empty())
    .map(str::to_string)
    .or_else(|| {
      sysinfo::System::host_name()
        .ok()
        .map(|host| host.trim().to_string())
        .filter(|host| !host.is_empty())
    })
    .unwrap_or_else(|| "this computer".to_string())
}

pub fn status() -> RelayPairingStatus {
  let configured = configured_relay();
  let binding = configured.as_deref().and_then(binding_for);
  RelayPairingStatus {
    configured: configured.is_some(),
    bound: binding.is_some(),
    relay_url: configured,
    relay_name: binding.as_ref().and_then(|b| b.relay_name.clone()),
    device_name: binding.as_ref().and_then(|b| b.device_name.clone()),
    device_id: binding.as_ref().and_then(|b| b.device_id.clone()),
    role: binding.as_ref().map(|b| b.role.clone()),
    protocol: binding.as_ref().and_then(|b| b.protocol.clone()),
    paired_at: binding.as_ref().map(|b| b.paired_at).filter(|at| *at > 0),
    health: health::health(),
  }
}

/// Redeem a code and seal the binding it answers.
///
/// A failed redeem leaves any previous binding untouched: a person re-pairing
/// a working relay with a mistyped code still has the working relay.
pub async fn pair(code: &str, name: Option<&str>) -> Result<RelayPairingStatus, String> {
  let code = code.trim();
  if code.is_empty() {
    return Err(crate::backend_error("LOCAL_RELAY_PAIRING_REFUSED"));
  }
  let relay =
    configured_relay().ok_or_else(|| crate::backend_error("LOCAL_RELAY_NOT_CONFIGURED"))?;
  let name = device_name(name);
  let client = reqwest::Client::builder()
    .connect_timeout(CONNECT_TIMEOUT)
    .timeout(PAIR_TIMEOUT)
    .build()
    .map_err(|error| crate::backend_error_with_detail("INTERNAL_ERROR", error.to_string()))?;

  let response = client
    .post(format!("{relay}/api/pairing/redeem"))
    .json(&json!({
      "code": code,
      "role": "controller",
      "name": name,
    }))
    .send()
    .await
    .map_err(|_| crate::backend_error("LOCAL_RELAY_UNREACHABLE"))?;

  let http_status = response.status().as_u16();
  let body = response.text().await.unwrap_or_default();
  if !(200..300).contains(&http_status) {
    log::warn!("Relay pairing refused status={http_status}");
    return Err(crate::backend_error("LOCAL_RELAY_PAIRING_REFUSED"));
  }
  let parsed: serde_json::Value = serde_json::from_str(body.trim()).map_err(|error| {
    log::warn!("Relay pairing answer did not parse err=\"{error}\"");
    crate::backend_error("LOCAL_RELAY_PROTOCOL")
  })?;

  // The controller answer is flat: `{controller_id, access_token}`. The token
  // is the only required half; a relay that names no controller id still
  // paired, and losing the display id is not worth refusing a working token.
  let token = parsed
    .get("access_token")
    .and_then(serde_json::Value::as_str)
    .map(str::trim)
    .filter(|token| !token.is_empty())
    .ok_or_else(|| crate::backend_error("LOCAL_RELAY_PROTOCOL"))?;

  let binding = RelayBinding {
    relay_url: relay,
    token: token.to_string(),
    relay_name: parsed
      .get("relay_name")
      .and_then(serde_json::Value::as_str)
      .map(str::to_string),
    device_name: Some(name),
    device_id: parsed
      .get("controller_id")
      .and_then(serde_json::Value::as_str)
      .map(str::to_string),
    role: "controller".to_string(),
    protocol: parsed
      .get("protocol")
      .and_then(serde_json::Value::as_str)
      .map(str::to_string),
    paired_at: crate::proxy_manager::now_secs(),
  };
  binding::save(&binding)?;
  health::clear();
  // Pairing succeeded; a relay that is still starting must not turn the pairing
  // into an error. The cached answer only decides readiness.
  health::refresh_health_now().await;
  log::info!(
    "Relay paired relay=\"{}\" controller={}",
    binding.relay_url,
    binding.device_id.as_deref().unwrap_or("unknown")
  );
  Ok(status())
}

/// Forget the local half of the pairing.
pub fn unpair() -> Result<RelayPairingStatus, String> {
  binding::clear()?;
  health::clear();
  crate::local_capabilities::notify_changed();
  Ok(status())
}

/// Probe the relay once and answer a receipt, refreshing the readiness cache
/// when a binding lets it authenticate.
pub async fn test() -> Result<RelayTest, String> {
  let started = std::time::Instant::now();
  let Some(relay) = configured_relay() else {
    return Ok(RelayTest {
      configured: false,
      bound: false,
      reachable: false,
      authorized: None,
      http_status: None,
      hosts_status: None,
      protocol: None,
      hosts: None,
      relay_name: None,
      checked_at: crate::proxy_manager::now_secs(),
      ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
      error: Some(crate::backend_error("LOCAL_RELAY_NOT_CONFIGURED")),
    });
  };
  let binding = binding_for(&relay);

  let answer = match &binding {
    Some(_binding) => {
      health::refresh_health_now().await;
      health::health().unwrap_or_else(|| health::RelayHealth {
        checked_at: crate::proxy_manager::now_secs(),
        reachable: false,
        authorized: None,
        http_status: None,
        hosts_status: None,
        protocol: None,
        hosts: None,
        last_error: Some(crate::backend_error("LOCAL_RELAY_UNREACHABLE")),
      })
    }
    // Unpaired still tests what can be tested: `/health` needs no credential,
    // and "the relay is up, now pair" is a useful answer.
    None => {
      let answer = health::probe_relay(&relay, None).await;
      crate::local_capabilities::notify_changed();
      answer
    }
  };

  Ok(RelayTest {
    configured: true,
    bound: binding.is_some(),
    reachable: answer.reachable,
    authorized: answer.authorized,
    http_status: answer.http_status,
    hosts_status: answer.hosts_status,
    protocol: answer.protocol,
    hosts: answer.hosts,
    relay_name: binding.as_ref().and_then(|b| b.relay_name.clone()),
    checked_at: answer.checked_at,
    ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    error: answer.last_error,
  })
}

/// Small local pipe helper: testing an unbound relay has one side effect, and
/// it should be next to the call rather than in a temporary binding.
#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  #[serial_test::serial]
  fn a_status_without_a_relay_says_it_is_not_configured() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    let status = status();
    assert!(!status.configured);
    assert!(!status.bound);
    assert!(status.relay_url.is_none());
    assert!(status.health.is_none());
  }

  #[test]
  #[serial_test::serial]
  fn a_binding_for_a_different_relay_is_not_bound() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    let binding = RelayBinding {
      relay_url: "http://relay.old:8088".to_string(),
      token: "fprc_old".to_string(),
      relay_name: None,
      device_name: None,
      device_id: None,
      role: "controller".to_string(),
      protocol: None,
      paired_at: 1,
    };
    binding::save(&binding).unwrap();

    // The settings still name no relay, so the stored binding is not paired
    // with anything the app is configured for.
    assert!(!status().configured);
    assert!(!status().bound);
  }
}
