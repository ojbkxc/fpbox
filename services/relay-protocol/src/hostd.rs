//! The host control channel: `hostd/1`.
//!
//! The desktop's MCP bridge has a wire contract (`donut-mcp-bridge/1`) and the
//! session data plane has another (`cdp-relay/1`, opaque frames). This is the
//! third, small one: the host daemon dials out to the relay, says who it is,
//! and the relay tells it which sessions to run.
//!
//! The host never listens. Every frame travels down a WebSocket the host
//! opened, which is the same security argument the MCP bridge makes: no inbound
//! firewall hole and no credential parked on a reachable port.

use crate::session::SessionState;
use serde::{Deserialize, Serialize};

/// The host-control protocol version.
pub const HOSTD_PROTOCOL: &str = "hostd/1";

/// Relay to host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum RelayToHost {
  /// First frame on a new socket, once the credential is accepted.
  Hello { protocol: String },
  /// Start a browser for this session.
  Start {
    session_id: String,
    profile_id: String,
    /// The OS the session asked for, so a misrouted assignment is visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    platform: Option<String>,
    /// A page to open once the browser is up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
  },
  /// Stop the session's browser. Idempotent.
  Stop { session_id: String },
  /// Liveness probe; answered with [`HostToRelay::Pong`].
  Ping,
}

/// Host to relay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum HostToRelay {
  /// Registration: who this daemon is and what it can serve.
  Hello {
    protocol: String,
    instance_id: String,
    platform: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host_name: Option<String>,
    /// How many sessions this host will run at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capacity: Option<u32>,
  },
  /// A session transition. `cdp_ready` is only ever set by the host, because
  /// only the host knows whether its CDP socket is up.
  State {
    session_id: String,
    state: SessionState,
    #[serde(default)]
    cdp_ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    close_reason: Option<String>,
    /// A stable machine code for `error` reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<String>,
  },
  Pong,
}

impl HostToRelay {
  /// A convenience constructor for one state report.
  pub fn state(session_id: impl Into<String>, state: SessionState, cdp_ready: bool) -> Self {
    Self::State {
      session_id: session_id.into(),
      state,
      cdp_ready,
      close_reason: None,
      code: None,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_host_hello_names_the_protocol_platform_and_capacity() {
    let hello = HostToRelay::Hello {
      protocol: HOSTD_PROTOCOL.to_string(),
      instance_id: "i-1".into(),
      platform: "windows".into(),
      host_name: Some("desk".into()),
      capacity: Some(1),
    };
    let value = serde_json::to_value(&hello).unwrap();
    assert_eq!(value["t"], "hello");
    assert_eq!(value["protocol"], "hostd/1");
    assert_eq!(value["instanceId"], "i-1");
    assert_eq!(value["platform"], "windows");
    assert_eq!(value["capacity"], 1);
  }

  #[test]
  fn an_assignment_round_trips() {
    let start: RelayToHost = serde_json::from_str(
      r#"{"t":"start","sessionId":"s1","profileId":"p1","platform":"windows","url":"https://example.com"}"#,
    )
    .unwrap();
    assert_eq!(
      start,
      RelayToHost::Start {
        session_id: "s1".into(),
        profile_id: "p1".into(),
        platform: Some("windows".into()),
        url: Some("https://example.com".into())
      }
    );
    let stop: RelayToHost = serde_json::from_str(r#"{"t":"stop","sessionId":"s1"}"#).unwrap();
    assert_eq!(
      stop,
      RelayToHost::Stop {
        session_id: "s1".into()
      }
    );
  }

  #[test]
  fn a_state_report_carries_the_session_state_vocabulary() {
    let report = HostToRelay::state("s1", SessionState::Ready, false);
    let value = serde_json::to_value(&report).unwrap();
    assert_eq!(value["t"], "state");
    assert_eq!(value["sessionId"], "s1");
    assert_eq!(value["state"], "ready");
    assert_eq!(value["cdpReady"], false);
    let failure: HostToRelay = serde_json::from_str(
      r#"{"t":"state","sessionId":"s1","state":"error","cdpReady":false,"closeReason":"launch_failed","code":"LOCAL_BROWSER_UNAVAILABLE"}"#,
    )
    .unwrap();
    assert_eq!(
      failure,
      HostToRelay::State {
        session_id: "s1".into(),
        state: SessionState::Error,
        cdp_ready: false,
        close_reason: Some("launch_failed".into()),
        code: Some("LOCAL_BROWSER_UNAVAILABLE".into())
      }
    );
  }

  #[test]
  fn a_ping_answers_a_pong() {
    assert_eq!(
      serde_json::from_str::<RelayToHost>(r#"{"t":"ping"}"#).unwrap(),
      RelayToHost::Ping
    );
    assert_eq!(
      serde_json::to_value(HostToRelay::Pong).unwrap()["t"],
      "pong"
    );
  }
}
