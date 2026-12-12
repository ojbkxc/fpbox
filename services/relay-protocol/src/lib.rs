//! The wire contract shared by the self-hosted relay and its hosts.
//!
//! Both ends of the community remote path link this crate, so a field name
//! cannot drift between them: `services/relay` serves these frames and
//! `services/hostd` speaks them. The official desktop client is the third
//! consumer and is deliberately NOT linked here — its types are the contract
//! of record (`src-tauri/src/remote_session.rs`, `src-tauri/src/mcp_remote.rs`,
//! `src-tauri/src/cdp_target.rs`), so every name in this crate was copied from
//! it and is pinned by the vectors in `tests/contract_vectors.rs`.
//!
//! Pure types and constants: no sockets, no runtime, no filesystem.

pub mod cdp;
pub mod hostd;
pub mod mcp;
pub mod pairing;
pub mod session;
pub mod sse;

pub use cdp::{CDP_RELAY_AUTH_BEARER, CDP_RELAY_PROTOCOL, CdpDescriptor, MAX_RELAY_FRAME_BYTES};
pub use hostd::{HOSTD_PROTOCOL, HostToRelay, RelayToHost};
pub use mcp::{
  BridgeStatus, DesktopFrame, MAX_MCP_IN_FLIGHT, MAX_MCP_RESULT_BYTES, MCP_BRIDGE_PROTOCOL,
  MCP_IDLE_TIMEOUT_SECS, RelayFrame,
};
pub use pairing::{
  DeviceRole, PAIRING_CODE_LEN, PAIRING_CODE_TTL_SECS, PAIRING_MAX_ATTEMPTS, PairingCodeRequest,
  PairingCodeResponse, PairingRedeemRequest, PairingRedeemResponse, TOKEN_BYTES, normalize_code,
};
pub use session::{RemoteSessionState, SessionKind, SessionMachine, SessionState, TransitionError};
pub use sse::SseFrame;

/// The HTTP paths this contract is served on.
///
/// Absolute rather than derived, and identical to the paths the desktop client
/// already calls (`src-tauri/src/remote_session.rs`), so switching the client
/// from the cloud to a relay changes only the base URL.
pub mod paths {
  pub const HEALTH: &str = "/health";
  pub const PAIRING_CODES: &str = "/api/pairing/codes";
  pub const PAIRING_REDEEM: &str = "/api/pairing/redeem";
  pub const SESSIONS: &str = "/api/remote-sessions";
  pub const SESSION_EVENTS: &str = "/api/remote-sessions/events";
  pub const SESSION_HOSTS: &str = "/api/remote-sessions/hosts";
  pub const SESSION_QUOTA: &str = "/api/remote-sessions/quota";
  /// Data plane: `?session_id=<id>&role=controller|host`.
  pub const RELAY: &str = "/api/relay";
  /// Host control plane (register, assignment, heartbeat).
  pub const HOSTD: &str = "/api/hostd";
  pub const MCP_BRIDGE: &str = "/api/mcp-bridge";
  pub const MCP: &str = "/api/mcp";
  pub const MCP_STATUS: &str = "/api/mcp/status";
  pub const MCP_KEYS: &str = "/api/mcp/keys";
  pub const HOSTS: &str = "/api/hosts";
  pub const CONTROLLERS: &str = "/api/controllers";
}

/// Header the bearer credential travels in, on HTTP and on the WebSocket
/// upgrade alike. The client already states the rule this follows: a URL that
/// grants control of a live browser must never reach a proxy access log.
pub const AUTHORIZATION_HEADER: &str = "authorization";

/// The quota answer a local relay gives: no billing, no hour ceiling.
///
/// Shape copied from what the desktop asks the cloud for; the values are the
/// local truth, not a claim about the cloud.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Quota {
  pub source: String,
  pub unlimited: bool,
  pub hours_remaining: Option<u64>,
}

impl Quota {
  pub fn local() -> Self {
    Self {
      source: "local".to_string(),
      unlimited: true,
      hours_remaining: None,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_quota_answer_is_the_local_one() {
    let quota = Quota::local();
    let value = serde_json::to_value(&quota).unwrap();
    assert_eq!(value["source"], "local");
    assert_eq!(value["unlimited"], true);
    assert_eq!(value["hours_remaining"], serde_json::Value::Null);
  }

  #[test]
  fn the_paths_are_the_ones_the_desktop_already_calls() {
    // Pinned against `src-tauri/src/remote_session.rs`; a rename here without
    // one there would leave the client talking to a 404.
    assert_eq!(paths::SESSIONS, "/api/remote-sessions");
    assert_eq!(paths::SESSION_EVENTS, "/api/remote-sessions/events");
    assert_eq!(paths::SESSION_HOSTS, "/api/remote-sessions/hosts");
    assert_eq!(paths::SESSION_QUOTA, "/api/remote-sessions/quota");
    assert_eq!(paths::RELAY, "/api/relay");
    assert_eq!(paths::MCP_BRIDGE, "/api/mcp-bridge");
    assert_eq!(paths::MCP, "/api/mcp");
  }
}
