//! The session state vocabulary and its transition rules.
//!
//! The five state names, and every field of [`RemoteSessionState`], are copied
//! verbatim from `src-tauri/src/remote_session.rs`: the desktop already
//! deserializes this shape from the cloud and will read the relay's frames with
//! the same type. One wrong field name turns every session into
//! `CLOUD_UNREACHABLE`, which is what the client's comment on `state` records.

use serde::{Deserialize, Serialize};

/// Where a session is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
  Provisioning,
  Ready,
  Live,
  Closed,
  Error,
}

impl SessionState {
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Provisioning => "provisioning",
      Self::Ready => "ready",
      Self::Live => "live",
      Self::Closed => "closed",
      Self::Error => "error",
    }
  }

  /// Whether nothing may move the session out of this state.
  pub const fn is_terminal(self) -> bool {
    matches!(self, Self::Closed | Self::Error)
  }

  /// The client drives a session only when it is both live and CDP-ready.
  pub const fn is_drivable(self, cdp_ready: bool) -> bool {
    matches!(self, Self::Live) && cdp_ready
  }
}

impl std::fmt::Display for SessionState {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

impl std::str::FromStr for SessionState {
  type Err = String;

  fn from_str(text: &str) -> Result<Self, Self::Err> {
    match text {
      "provisioning" => Ok(Self::Provisioning),
      "ready" => Ok(Self::Ready),
      "live" => Ok(Self::Live),
      "closed" => Ok(Self::Closed),
      "error" => Ok(Self::Error),
      other => Err(format!("unknown session state {other:?}")),
    }
  }
}

/// What opened the session. The client models this as a plain string; the two
/// values it knows are pinned here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
  Interactive,
  CookieBot,
}

impl SessionKind {
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Interactive => "interactive",
      Self::CookieBot => "cookie_bot",
    }
  }
}

/// One session, as every surface serializes it.
///
/// Field names, optionality and the `state`/`status` alias match
/// `RemoteSessionState` in the desktop byte for byte. `Option` fields are
/// skipped when absent so frames stay small; the desktop defaults them back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSessionState {
  pub session_id: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub profile_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub platform: Option<String>,
  /// The cloud called this `status` before it was reconciled; the alias keeps
  /// the launch reply decodable through the same type.
  #[serde(rename = "state", alias = "status")]
  pub state: SessionState,
  #[serde(default)]
  pub cdp_ready: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub kind: Option<SessionKind>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub run_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub team_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub started_at: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub ended_at: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub close_reason: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub billed_seconds: Option<u64>,
}

impl RemoteSessionState {
  /// A session in its first state, with everything else unset.
  pub fn new(session_id: impl Into<String>, profile_id: impl Into<String>) -> Self {
    Self {
      session_id: session_id.into(),
      profile_id: Some(profile_id.into()),
      platform: None,
      state: SessionState::Provisioning,
      cdp_ready: false,
      kind: Some(SessionKind::Interactive),
      run_id: None,
      team_id: None,
      started_at: None,
      ended_at: None,
      close_reason: None,
      billed_seconds: None,
    }
  }
}

/// A refused transition, with both ends named so the caller can log why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionError {
  Illegal {
    from: SessionState,
    to: SessionState,
  },
  /// The relay asked to announce `live` before the host's data plane exists.
  ///
  /// `live` is the client's signal that a CDP socket will connect, so it may
  /// only be announced once something is listening on the host side. The
  /// controller's own socket cannot be the requirement: the desktop opens it
  /// only AFTER it sees `live` (its `is_drivable` gate), so requiring both ends
  /// first would deadlock the feature. Pairing on the controller side is still
  /// required before a single byte is forwarded — that is enforced where the
  /// bytes are, in the relay's data plane.
  LiveWithoutHostLink,
}

impl std::fmt::Display for TransitionError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Illegal { from, to } => {
        write!(f, "illegal session transition {from} -> {to}")
      }
      Self::LiveWithoutHostLink => f.write_str("cannot announce live before the host data plane"),
    }
  }
}

impl std::error::Error for TransitionError {}

/// The transition guard a session owner (the relay) holds per session.
///
/// It owns no timers and no sockets, which is what makes every rule testable
/// without one. `cdp_ready` is deliberately NOT here: it is a host report
/// (`cdp_ready 仅 host 上报后置真`) that the relay stores next to this machine,
/// and [`SessionMachine::mark_live`] requires the host data plane instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMachine {
  state: SessionState,
  host_data_paired: bool,
}

impl Default for SessionMachine {
  fn default() -> Self {
    Self::new()
  }
}

impl SessionMachine {
  pub fn new() -> Self {
    Self {
      state: SessionState::Provisioning,
      host_data_paired: false,
    }
  }

  pub fn state(&self) -> SessionState {
    self.state
  }

  pub fn host_data_paired(&self) -> bool {
    self.host_data_paired
  }

  /// The host's browser is up. Idempotent, so a replayed report is harmless.
  pub fn mark_ready(&mut self) -> Result<SessionState, TransitionError> {
    match self.state {
      SessionState::Provisioning | SessionState::Ready => {
        self.state = SessionState::Ready;
        Ok(self.state)
      }
      from => Err(TransitionError::Illegal {
        from,
        to: SessionState::Ready,
      }),
    }
  }

  /// The host's data-plane socket reached the relay.
  pub fn mark_host_data_paired(&mut self) {
    self.host_data_paired = true;
  }

  /// The session may be driven: host data plane is up and the browser is up.
  ///
  /// See [`TransitionError::LiveWithoutHostLink`] for why the controller side
  /// is not part of this gate.
  pub fn mark_live(&mut self) -> Result<SessionState, TransitionError> {
    if !self.host_data_paired {
      return Err(TransitionError::LiveWithoutHostLink);
    }
    match self.state {
      SessionState::Ready | SessionState::Live => {
        self.state = SessionState::Live;
        Ok(self.state)
      }
      from => Err(TransitionError::Illegal {
        from,
        to: SessionState::Live,
      }),
    }
  }

  /// The session ended. Allowed from every non-terminal state, and repeated
  /// closes are idempotent because the stream may deliver the frame twice.
  pub fn close(&mut self) -> Result<SessionState, TransitionError> {
    if self.state == SessionState::Closed || self.state == SessionState::Error {
      return Ok(self.state);
    }
    self.state = SessionState::Closed;
    Ok(self.state)
  }

  /// The session failed, whatever state it was in.
  pub fn fail(&mut self) -> Result<SessionState, TransitionError> {
    if self.state == SessionState::Error || self.state == SessionState::Closed {
      return Ok(self.state);
    }
    self.state = SessionState::Error;
    Ok(self.state)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_five_states_round_trip_through_their_wire_names() {
    for (state, name) in [
      (SessionState::Provisioning, "provisioning"),
      (SessionState::Ready, "ready"),
      (SessionState::Live, "live"),
      (SessionState::Closed, "closed"),
      (SessionState::Error, "error"),
    ] {
      assert_eq!(state.as_str(), name);
      assert_eq!(name.parse::<SessionState>().unwrap(), state);
      assert_eq!(
        serde_json::to_string(&state).unwrap(),
        format!("\"{name}\"")
      );
    }
    assert!("drivable".parse::<SessionState>().is_err());
  }

  #[test]
  fn only_live_and_cdp_ready_is_drivable() {
    assert!(SessionState::Live.is_drivable(true));
    assert!(!SessionState::Live.is_drivable(false));
    assert!(!SessionState::Ready.is_drivable(true));
    assert!(!SessionState::Closed.is_drivable(true));
  }

  #[test]
  fn a_session_walks_provisioning_ready_live_closed() {
    let mut machine = SessionMachine::new();
    assert_eq!(machine.state(), SessionState::Provisioning);
    assert_eq!(machine.mark_ready().unwrap(), SessionState::Ready);
    // No host link yet: live is refused, and the refusal names why.
    assert_eq!(
      machine.mark_live().unwrap_err(),
      TransitionError::LiveWithoutHostLink
    );
    machine.mark_host_data_paired();
    assert_eq!(machine.mark_live().unwrap(), SessionState::Live);
    assert_eq!(machine.close().unwrap(), SessionState::Closed);
    // A repeated closed frame is the normal case, not an error.
    assert_eq!(machine.close().unwrap(), SessionState::Closed);
  }

  #[test]
  fn illegal_moves_are_refused_with_both_ends() {
    let mut machine = SessionMachine::new();
    machine.mark_host_data_paired();
    assert_eq!(
      machine.mark_live().unwrap_err(),
      TransitionError::Illegal {
        from: SessionState::Provisioning,
        to: SessionState::Live
      }
    );
    machine.mark_ready().unwrap();
    machine.mark_live().unwrap();
    assert_eq!(
      machine.mark_ready().unwrap_err(),
      TransitionError::Illegal {
        from: SessionState::Live,
        to: SessionState::Ready
      }
    );
    machine.close().unwrap();
    assert!(machine.mark_ready().is_err());
    assert!(machine.mark_live().is_err());
  }

  #[test]
  fn a_failure_is_terminal_and_repeated_failures_are_idempotent() {
    let mut machine = SessionMachine::new();
    machine.mark_ready().unwrap();
    assert_eq!(machine.fail().unwrap(), SessionState::Error);
    assert_eq!(machine.fail().unwrap(), SessionState::Error);
    assert_eq!(machine.close().unwrap(), SessionState::Error);
    assert!(machine.mark_ready().is_err());
  }

  #[test]
  fn error_and_closed_are_the_only_terminal_states() {
    assert!(!SessionState::Provisioning.is_terminal());
    assert!(!SessionState::Ready.is_terminal());
    assert!(!SessionState::Live.is_terminal());
    assert!(SessionState::Closed.is_terminal());
    assert!(SessionState::Error.is_terminal());
  }

  #[test]
  fn the_state_field_also_reads_the_legacy_status_name() {
    let session: RemoteSessionState =
      serde_json::from_str(r#"{"session_id":"s1","status":"provisioning"}"#).unwrap();
    assert_eq!(session.state, SessionState::Provisioning);
    let session: RemoteSessionState =
      serde_json::from_str(r#"{"session_id":"s1","state":"error","close_reason":"agent_lost"}"#)
        .unwrap();
    assert_eq!(session.state, SessionState::Error);
    assert_eq!(session.close_reason.as_deref(), Some("agent_lost"));
  }

  #[test]
  fn a_new_session_serializes_with_the_fields_the_desktop_reads() {
    let session = RemoteSessionState::new("sess-1", "p1");
    let value = serde_json::to_value(&session).unwrap();
    assert_eq!(value["session_id"], "sess-1");
    assert_eq!(value["profile_id"], "p1");
    assert_eq!(value["state"], "provisioning");
    assert_eq!(value["cdp_ready"], false);
    assert_eq!(value["kind"], "interactive");
    assert!(value.get("run_id").is_none());
    assert!(value.get("close_reason").is_none());
  }
}
