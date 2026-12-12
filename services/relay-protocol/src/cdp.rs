//! The CDP descriptor and the relay's frame ceiling.
//!
//! The desktop treats the descriptor as opaque and server-decided: it switches
//! only on `auth` and `protocol`, which is what lets a relay hand out its own
//! endpoint without a client release. This crate keeps the same bargain — the
//! values below are the ones the shipped client accepts, and adding a scheme
//! here without teaching the client about it would be a lie.

use serde::{Deserialize, Serialize};

/// The one relay protocol the desktop speaks.
pub const CDP_RELAY_PROTOCOL: &str = "cdp-relay/1";

/// The one credential scheme the desktop can present. The relay reuses it for
/// its own device token rather than inventing a scheme the client refuses.
pub const CDP_RELAY_AUTH_BEARER: &str = "bearer";

/// Ceiling on one relayed CDP message.
///
/// Copied from `src-tauri/src/cdp_target.rs` (`REMOTE_MAX_MESSAGE_BYTES`),
/// which mirrors the cloud endpoint's frame cap. Lower drops a screenshot the
/// far end was willing to carry; higher buys nothing, because the frame never
/// crosses the network.
pub const MAX_RELAY_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Where to attach a CDP client for one session.
///
/// Field names match `CdpEndpoint` in `src-tauri/src/remote_session.rs`.
/// `session_id` is defaulted there, so a descriptor with only `ws_url` still
/// works; the relay always fills all four.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdpDescriptor {
  #[serde(default)]
  pub session_id: String,
  pub ws_url: String,
  #[serde(default)]
  pub protocol: String,
  #[serde(default)]
  pub auth: String,
}

impl CdpDescriptor {
  /// The descriptor the relay hands out: today's protocol, bearer auth.
  pub fn bearer(session_id: impl Into<String>, ws_url: impl Into<String>) -> Self {
    Self {
      session_id: session_id.into(),
      ws_url: ws_url.into(),
      protocol: CDP_RELAY_PROTOCOL.to_string(),
      auth: CDP_RELAY_AUTH_BEARER.to_string(),
    }
  }

  /// Whether a client built beside today's desktop can honour this descriptor.
  ///
  /// Mirrors `unsupported_descriptor`: an empty field means the server stated
  /// nothing and the historic behaviour applies.
  pub fn is_supported(&self) -> bool {
    (self.protocol.is_empty() || self.protocol == CDP_RELAY_PROTOCOL)
      && (self.auth.is_empty() || self.auth == CDP_RELAY_AUTH_BEARER)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_descriptor_round_trips_in_the_clients_field_names() {
    let descriptor = CdpDescriptor::bearer(
      "sess-1",
      "wss://relay.example/api/relay?session_id=sess-1&role=controller",
    );
    let value = serde_json::to_value(&descriptor).unwrap();
    assert_eq!(value["session_id"], "sess-1");
    assert_eq!(value["protocol"], "cdp-relay/1");
    assert_eq!(value["auth"], "bearer");
    assert!(descriptor.is_supported());
  }

  #[test]
  fn a_bare_url_descriptor_is_still_supported_like_an_old_server() {
    let descriptor: CdpDescriptor =
      serde_json::from_str(r#"{"ws_url":"wss://example/cdp"}"#).unwrap();
    assert!(descriptor.session_id.is_empty());
    assert!(descriptor.is_supported());
  }

  #[test]
  fn an_unknown_scheme_is_not_supported() {
    let mut descriptor = CdpDescriptor::bearer("s", "wss://example/cdp");
    descriptor.protocol = "cdp-relay/2".into();
    assert!(!descriptor.is_supported());
    descriptor.protocol = CDP_RELAY_PROTOCOL.into();
    descriptor.auth = "ticket".into();
    assert!(!descriptor.is_supported());
  }

  #[test]
  fn the_frame_ceiling_is_sixteen_mib() {
    assert_eq!(MAX_RELAY_FRAME_BYTES, 16 * 1024 * 1024);
  }
}
