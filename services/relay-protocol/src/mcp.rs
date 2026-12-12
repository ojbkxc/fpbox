//! The `donut-mcp-bridge/1` envelope, both directions.
//!
//! Copied from the wire comment at the top of `src-tauri/src/mcp_remote.rs`.
//! The desktop is the client here: it dials out, the relay greets it, and each
//! `rpc` is answered by exactly one `result` correlated by `cid`. The relay
//! turns each result status into the HTTP status a streamable-HTTP MCP client
//! expects ([`BridgeStatus::http_status`]).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The bridge protocol version. Bumped only for a change a current desktop
/// could not understand.
pub const MCP_BRIDGE_PROTOCOL: &str = "donut-mcp-bridge/1";

/// The maximum a single `result` frame may be. A screenshot is base64 and
/// genuinely large, so this is generous; it exists so a runaway tool cannot
/// push an unbounded frame through a socket whose far end will drop it.
pub const MAX_MCP_RESULT_BYTES: usize = 8 * 1024 * 1024;

/// How many tool calls one desktop may have in flight. Past this the desktop
/// itself answers `busy`; the relay does not queue.
pub const MAX_MCP_IN_FLIGHT: usize = 8;

/// Silence that means the socket is gone. The relay pings; the desktop pongs.
pub const MCP_IDLE_TIMEOUT_SECS: u64 = 90;

/// Relay to desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum RelayFrame {
  /// First frame on a new socket, once the credential is accepted.
  Hello {
    protocol: String,
    #[serde(default)]
    instance_id: Option<String>,
  },
  /// One JSON-RPC request, to be answered by a `result` with the same `cid`.
  Rpc {
    cid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    /// The JSON-RPC document itself. Kept as a `Value` because the relay's
    /// only job is to move it; nothing here inspects the method.
    payload: Value,
    /// The toolsets the agent connected with, as the relay received them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    toolsets: Option<Vec<String>>,
  },
  /// The MCP session is over; the desktop forgets its per-session state.
  EndSession { session_id: String },
}

/// Desktop to relay. One `result` per `rpc`, correlated by `cid`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum DesktopFrame {
  Result {
    cid: String,
    status: BridgeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    payload: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retry_after: Option<u64>,
  },
}

/// The seven outcomes a relayed call can have.
///
/// The first five come from the tool engine; `busy` and `tooLarge` are the
/// transport's own answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeStatus {
  Ok,
  /// A JSON-RPC notification: delivered, no answer expected.
  Accepted,
  UnknownSession,
  BadRequest,
  RateLimited,
  /// The desktop's in-flight cap is spent; retry later.
  Busy,
  /// The answer exceeded [`MAX_MCP_RESULT_BYTES`].
  TooLarge,
}

impl BridgeStatus {
  /// The HTTP status a streamable-HTTP MCP client should see.
  pub const fn http_status(self) -> u16 {
    match self {
      Self::Ok | Self::Accepted => 200,
      Self::BadRequest => 400,
      Self::UnknownSession => 404,
      Self::TooLarge => 413,
      Self::RateLimited => 429,
      Self::Busy => 503,
    }
  }

  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Ok => "ok",
      Self::Accepted => "accepted",
      Self::UnknownSession => "unknownSession",
      Self::BadRequest => "badRequest",
      Self::RateLimited => "rateLimited",
      Self::Busy => "busy",
      Self::TooLarge => "tooLarge",
    }
  }
}

impl std::fmt::Display for BridgeStatus {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_server_frames_are_the_ones_the_desktop_parses() {
    // Shapes copied from the wire comment in mcp_remote.rs.
    let hello: RelayFrame =
      serde_json::from_str(r#"{"t":"hello","protocol":"donut-mcp-bridge/1","instanceId":"i-1"}"#)
        .unwrap();
    assert_eq!(
      hello,
      RelayFrame::Hello {
        protocol: MCP_BRIDGE_PROTOCOL.to_string(),
        instance_id: Some("i-1".into())
      }
    );

    let rpc: RelayFrame = serde_json::from_str(
      r#"{"t":"rpc","cid":"c1","sessionId":"s1","payload":{"jsonrpc":"2.0","id":7,"method":"tools/list"}}"#,
    )
    .unwrap();
    assert_eq!(
      rpc,
      RelayFrame::Rpc {
        cid: "c1".into(),
        session_id: Some("s1".into()),
        payload: serde_json::json!({"jsonrpc":"2.0","id":7,"method":"tools/list"}),
        toolsets: None
      }
    );

    let end: RelayFrame = serde_json::from_str(r#"{"t":"endSession","sessionId":"s1"}"#).unwrap();
    assert_eq!(
      end,
      RelayFrame::EndSession {
        session_id: "s1".into()
      }
    );
  }

  #[test]
  fn serializing_a_server_frame_keeps_the_camel_case_fields() {
    let frame = RelayFrame::Rpc {
      cid: "c1".into(),
      session_id: Some("s9".into()),
      payload: serde_json::json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
      toolsets: Some(vec!["browser".into()]),
    };
    let value = serde_json::to_value(&frame).unwrap();
    assert_eq!(value["t"], "rpc");
    assert_eq!(value["sessionId"], "s9");
    assert_eq!(value["payload"]["method"], "ping");
    assert_eq!(value["toolsets"][0], "browser");
    assert!(value.get("instanceId").is_none());
  }

  #[test]
  fn every_result_status_round_trips_and_maps_to_http() {
    for (status, name, http) in [
      (BridgeStatus::Ok, "ok", 200),
      (BridgeStatus::Accepted, "accepted", 200),
      (BridgeStatus::UnknownSession, "unknownSession", 404),
      (BridgeStatus::BadRequest, "badRequest", 400),
      (BridgeStatus::RateLimited, "rateLimited", 429),
      (BridgeStatus::Busy, "busy", 503),
      (BridgeStatus::TooLarge, "tooLarge", 413),
    ] {
      assert_eq!(status.as_str(), name);
      assert_eq!(status.http_status(), http);
      let frame: DesktopFrame =
        serde_json::from_str(&format!(r#"{{"t":"result","cid":"c1","status":"{name}"}}"#)).unwrap();
      assert_eq!(
        frame,
        DesktopFrame::Result {
          cid: "c1".into(),
          status,
          session_id: None,
          payload: None,
          retry_after: None
        }
      );
    }
  }

  #[test]
  fn a_result_carries_an_optional_payload_and_retry_hint() {
    let frame: DesktopFrame = serde_json::from_str(
      r#"{"t":"result","cid":"c2","status":"rateLimited","sessionId":"s1","retryAfter":42,"payload":{"error":"slow down"}}"#,
    )
    .unwrap();
    let DesktopFrame::Result {
      status,
      retry_after,
      payload,
      session_id,
      ..
    } = frame;
    assert_eq!(status, BridgeStatus::RateLimited);
    assert_eq!(retry_after, Some(42));
    assert_eq!(payload.unwrap()["error"], "slow down");
    assert_eq!(session_id.as_deref(), Some("s1"));
  }

  #[test]
  fn the_limits_are_pinned() {
    assert_eq!(MCP_BRIDGE_PROTOCOL, "donut-mcp-bridge/1");
    assert_eq!(MAX_MCP_RESULT_BYTES, 8 * 1024 * 1024);
    assert_eq!(MAX_MCP_IN_FLIGHT, 8);
    assert_eq!(MCP_IDLE_TIMEOUT_SECS, 90);
  }
}
