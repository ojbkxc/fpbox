//! The sealed record of this install's pairing with its own relay.
//!
//! A controller presents one opaque bearer token to the relay: the bridge, the
//! session REST/SSE calls and the CDP attach all carry it. The token is a
//! secret, so it lives in its own file sealed exactly like the cloud session
//! and the MCP credential — never in `app_settings.json`, never in a URL.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Header of the sealed file. A foreign or damaged file never opens.
const BINDING_MAGIC: &[u8; 6] = b"DBRPA\0";
const BINDING_FILE: &str = "relay_pairing.dat";

/// What a redeemed pairing code left on this machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelayBinding {
  /// Normalised relay base (`https://relay.example[:port][/path]`).
  pub relay_url: String,
  /// The opaque bearer every relay call presents.
  pub token: String,
  /// How the relay names itself, for the UI.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub relay_name: Option<String>,
  /// The device name sent with the redeem request.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub device_name: Option<String>,
  /// The relay's id for this controller, when it named one.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub device_id: Option<String>,
  /// `controller` today; kept on disk so a later role does not need a migration.
  #[serde(default)]
  pub role: String,
  /// The protocol the relay announced, kept for the status card.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub protocol: Option<String>,
  /// Unix seconds the code was redeemed.
  #[serde(default)]
  pub paired_at: u64,
}

fn binding_path() -> PathBuf {
  crate::app_dirs::settings_dir().join(BINDING_FILE)
}

/// The one spelling a relay URL is stored and compared in: scheme and host as
/// the parser writes them, no trailing slash, no query, no fragment, no
/// credentials. Two settings that differ only in a trailing slash are the same
/// relay, and a binding must not look stale because of it.
pub fn normalize_relay_url(raw: &str) -> Option<String> {
  let raw = raw.trim();
  if raw.is_empty() || raw.len() > 2048 {
    return None;
  }
  let url = url::Url::parse(raw).ok()?;
  if !matches!(url.scheme(), "http" | "https") {
    return None;
  }
  if url.host_str().is_none_or(str::is_empty) {
    return None;
  }
  if !url.username().is_empty() || url.password().is_some() {
    return None;
  }
  if url.query().is_some_and(|q| !q.is_empty()) || url.fragment().is_some_and(|f| !f.is_empty()) {
    return None;
  }
  Some(format!(
    "{}://{}{}{}",
    url.scheme(),
    url.host_str().unwrap_or_default(),
    url
      .port()
      .map(|port| format!(":{port}"))
      .unwrap_or_default(),
    url.path().trim_end_matches('/')
  ))
}

/// The WebSocket base of an HTTP(S) base. `https` becomes `wss`, `http`
/// becomes `ws`; an address that already speaks WebSocket is left alone.
///
/// The official bridge derived its URL with a bare `replacen("https://",
/// "wss://")`, which turns a self-hosted `http://relay.lan:8088` into an
/// invalid `http://…` URL the WebSocket client refuses. A LAN relay is
/// exactly the deployment the local mode exists for.
pub fn ws_base(raw: &str) -> String {
  if let Some(rest) = raw.strip_prefix("https://") {
    return format!("wss://{rest}");
  }
  if let Some(rest) = raw.strip_prefix("http://") {
    return format!("ws://{rest}");
  }
  raw.to_string()
}

/// The stored binding, or `None` when there is none or it cannot be opened.
///
/// A missing file, a foreign header or a layout this version does not know all
/// read as "not paired" rather than an error: the person simply pairs again.
pub fn load() -> Option<RelayBinding> {
  let secret = crate::vault::open(&binding_path(), BINDING_MAGIC).ok()??;
  let parsed: RelayBinding = serde_json::from_str(secret.trim().trim_matches('\u{0}')).ok()?;
  if parsed.token.is_empty() || parsed.relay_url.is_empty() {
    return None;
  }
  Some(parsed)
}

/// Seal a binding, replacing any previous one. The relay URL is stored in its
/// normalised spelling so later comparisons cannot fail on a slash.
pub fn save(binding: &RelayBinding) -> Result<(), String> {
  let relay_url = normalize_relay_url(&binding.relay_url)
    .ok_or_else(|| crate::backend_error("LOCAL_RELAY_NOT_CONFIGURED"))?;
  let mut stored = binding.clone();
  stored.relay_url = relay_url;
  let json = serde_json::to_string(&stored)
    .map_err(|error| crate::backend_error_with_detail("INTERNAL_ERROR", error.to_string()))?;
  if let Some(parent) = binding_path().parent() {
    std::fs::create_dir_all(parent)
      .map_err(|error| crate::backend_error_with_detail("INTERNAL_ERROR", error.to_string()))?;
  }
  crate::vault::seal(&binding_path(), BINDING_MAGIC, &json)
}

/// Forget the local binding. The relay's own copy may still be live until the
/// admin revokes it; nothing here can revoke without a token.
pub fn clear() -> Result<(), String> {
  match std::fs::remove_file(binding_path()) {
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

  #[test]
  fn relay_urls_are_stored_without_a_trailing_slash_or_credentials() {
    assert_eq!(
      normalize_relay_url(" https://relay.example.com:8443/ "),
      Some("https://relay.example.com:8443".to_string())
    );
    assert_eq!(
      normalize_relay_url("http://192.168.1.10:8088/base/"),
      Some("http://192.168.1.10:8088/base".to_string())
    );
    assert_eq!(normalize_relay_url("ws://relay.example"), None);
    assert_eq!(normalize_relay_url("https://relay.example?token=x"), None);
    assert_eq!(normalize_relay_url("https://user:pw@relay.example"), None);
    assert_eq!(normalize_relay_url("   "), None);
  }

  #[test]
  fn a_lan_relay_gets_the_websocket_scheme_that_matches_its_http_scheme() {
    assert_eq!(
      ws_base("http://127.0.0.1:8088"),
      "ws://127.0.0.1:8088".to_string()
    );
    assert_eq!(
      ws_base("https://relay.example.com"),
      "wss://relay.example.com".to_string()
    );
    assert_eq!(ws_base("wss://relay.example"), "wss://relay.example");
  }

  #[test]
  #[serial_test::serial]
  fn a_binding_round_trips_through_the_vault_and_a_foreign_file_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    let binding = RelayBinding {
      relay_url: "http://relay.lan:8088/".to_string(),
      token: "opaque-token".to_string(),
      relay_name: Some("Workshop relay".to_string()),
      device_name: Some("desk".to_string()),
      device_id: Some("c1".to_string()),
      role: "controller".to_string(),
      protocol: Some("fpbox-relay/1".to_string()),
      paired_at: 7,
    };
    save(&binding).unwrap();
    let loaded = load().expect("a saved binding opens");
    assert_eq!(loaded.relay_url, "http://relay.lan:8088");
    assert_eq!(loaded.token, "opaque-token");

    // A file that is not ours must read as "not paired", never as an error.
    std::fs::write(binding_path(), b"not a sealed binding").unwrap();
    assert!(load().is_none());

    save(&binding).unwrap();
    clear().unwrap();
    assert!(load().is_none());
    clear().unwrap();
  }
}
