//! The event-stream frames the desktop consumes.
//!
//! The discriminator lives INSIDE the JSON (`{"type":"state",…}`), not on an
//! SSE `event:` line: the official server sends no event name for these, and
//! the desktop's router keys on the JSON first. Frames serialize back to the
//! exact bytes the relay should write, and the vectors in
//! `tests/contract_vectors.rs` pin them against the samples in
//! `src-tauri/src/remote_session.rs`.

use crate::session::RemoteSessionState;
use serde::{Deserialize, Serialize};

/// One frame of the session event stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SseFrame {
  /// Everything the caller owns, sent once when the stream connects.
  ///
  /// The desktop treats this as authoritative: it replaces its index, so a
  /// reconnect cannot leave a session it missed for ever "running".
  Snapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<String>,
    sessions: Vec<RemoteSessionState>,
  },
  /// A transition.
  State {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<String>,
    session: RemoteSessionState,
  },
  /// Progress within a state (browser launching, profile unpacking).
  Progress {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<String>,
    session: RemoteSessionState,
  },
  /// The session is over. Carries the same session object the one-shot reads
  /// return, with `close_reason` and `ended_at` set.
  Closed {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<String>,
    session: RemoteSessionState,
  },
  /// Keep-alive. The desktop ignores it; it exists so a proxy does not cut a
  /// quiet stream.
  Ping,
}

impl SseFrame {
  /// The SSE `event:` name, if the frame carries one.
  ///
  /// Only the keep-alive does, following the official server: the state frames
  /// are distinguished by their JSON discriminator alone.
  pub fn event_name(&self) -> Option<&'static str> {
    match self {
      Self::Ping => Some("ping"),
      _ => None,
    }
  }

  /// The frame's `data:` payload, already JSON-encoded.
  pub fn data(&self) -> String {
    match self {
      Self::Ping => "{}".to_string(),
      _ => serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string()),
    }
  }

  /// The complete wire text of this frame, ready to write to a stream.
  pub fn wire(&self) -> String {
    match self.event_name() {
      Some(name) => format!("event: {name}\ndata: {}\n\n", self.data()),
      None => format!("data: {}\n\n", self.data()),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::session::SessionState;

  fn live_session() -> RemoteSessionState {
    let mut session = RemoteSessionState::new("sess-1", "p1");
    session.state = SessionState::Live;
    session.cdp_ready = true;
    session
  }

  #[test]
  fn a_snapshot_carries_its_sessions_under_the_type_tag() {
    let frame = SseFrame::Snapshot {
      at: Some("2026-08-03T00:00:00.000Z".into()),
      sessions: vec![live_session()],
    };
    let value: serde_json::Value = serde_json::from_str(&frame.data()).unwrap();
    assert_eq!(value["type"], "snapshot");
    assert_eq!(value["at"], "2026-08-03T00:00:00.000Z");
    assert_eq!(value["sessions"][0]["session_id"], "sess-1");
    assert!(frame.event_name().is_none());
  }

  #[test]
  fn transitions_keep_the_three_kinds_the_desktop_routes() {
    for (frame, kind) in [
      (
        SseFrame::State {
          at: None,
          session: live_session(),
        },
        "state",
      ),
      (
        SseFrame::Progress {
          at: None,
          session: live_session(),
        },
        "progress",
      ),
      (
        SseFrame::Closed {
          at: None,
          session: live_session(),
        },
        "closed",
      ),
    ] {
      let value: serde_json::Value = serde_json::from_str(&frame.data()).unwrap();
      assert_eq!(value["type"], kind);
      assert_eq!(value["session"]["profile_id"], "p1");
      // `at` is optional and absent when unset, so frames stay small.
      assert!(value.get("at").is_none());
    }
  }

  #[test]
  fn a_ping_is_a_named_event_the_desktop_ignores() {
    let ping = SseFrame::Ping;
    assert_eq!(ping.wire(), "event: ping\ndata: {}\n\n");
  }

  #[test]
  fn a_plain_frame_has_no_event_line() {
    let frame = SseFrame::State {
      at: None,
      session: live_session(),
    };
    assert!(frame.wire().starts_with("data: {"));
    assert!(frame.wire().ends_with("\n\n"));
  }
}
