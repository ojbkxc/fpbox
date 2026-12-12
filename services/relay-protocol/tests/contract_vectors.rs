//! Contract vectors copied from the shipped desktop client.
//!
//! Every literal below appears in `src-tauri` as a sample the desktop already
//! decodes — SSE frames in `remote_session.rs`'s tests, the CDP descriptor
//! pinned against a real backend reply, and the bridge envelopes documented in
//! `mcp_remote.rs`'s header. They exist so a rename in this crate cannot ship:
//! the client would reject the frame, the session would read as `CLOUD_UNREACHABLE`,
//! and nothing would say why.

use relay_protocol::{
  CDP_RELAY_AUTH_BEARER, CDP_RELAY_PROTOCOL, CdpDescriptor, DesktopFrame, DeviceRole,
  HOSTD_PROTOCOL, HostToRelay, MAX_RELAY_FRAME_BYTES, MCP_BRIDGE_PROTOCOL, PairingRedeemResponse,
  RelayFrame, RelayToHost, RemoteSessionState, SessionKind, SessionMachine, SessionState, SseFrame,
};

/// `src-tauri/src/remote_session.rs:1804` — the opening snapshot.
const SNAPSHOT_WIRE: &str = "data: {\"type\":\"snapshot\",\"at\":\"2026-08-03T00:00:00.000Z\",\"sessions\":[{\"session_id\":\"s1\",\"profile_id\":\"p1\",\"state\":\"live\"}]}\n\n";

/// `src-tauri/src/remote_session.rs:1817` — one transition, for each kind.
fn transition_wire(kind: &str) -> String {
  format!(
    "data: {{\"type\":\"{kind}\",\"at\":\"2026-08-03T00:00:00.000Z\",\"session\":{{\"session_id\":\"s1\",\"profile_id\":\"p1\",\"state\":\"live\",\"cdp_ready\":true}}}}\n\n"
  )
}

/// `src-tauri/src/remote_session.rs:2150` — pinned against a real
/// `GET /api/remote-sessions/:id/cdp` response.
const DESCRIPTOR_WIRE: &str = r#"{"session_id":"sess-1",
          "ws_url":"wss://api.donutbrowser.com/api/remote-sessions/cdp?session_id=sess-1",
          "protocol":"cdp-relay/1","auth":"bearer"}"#;

fn data_of(wire: &str) -> String {
  wire
    .trim_end()
    .strip_prefix("data: ")
    .expect("the vector is a data frame")
    .to_string()
}

#[test]
fn the_opening_snapshot_decodes_and_re_encodes_to_the_same_contract() {
  let frame: SseFrame = serde_json::from_str(&data_of(SNAPSHOT_WIRE)).expect("snapshot decodes");
  let SseFrame::Snapshot { at, sessions } = &frame else {
    panic!("the vector is a snapshot");
  };
  assert_eq!(at.as_deref(), Some("2026-08-03T00:00:00.000Z"));
  assert_eq!(sessions[0].session_id, "s1");
  assert_eq!(sessions[0].profile_id.as_deref(), Some("p1"));
  assert_eq!(sessions[0].state, SessionState::Live);

  let encoded: serde_json::Value = serde_json::from_str(&frame.data()).unwrap();
  assert_eq!(encoded["type"], "snapshot");
  assert_eq!(encoded["sessions"][0]["session_id"], "s1");
  assert_eq!(encoded["sessions"][0]["profile_id"], "p1");
  assert_eq!(encoded["sessions"][0]["state"], "live");
  // Round trip through the same type the desktop uses.
  let decoded: RemoteSessionState =
    serde_json::from_value(encoded["sessions"][0].clone()).expect("one session");
  assert_eq!(decoded, sessions[0].clone());
}

#[test]
fn every_transition_kind_is_the_envelope_the_desktop_unwraps() {
  for kind in ["state", "progress", "closed"] {
    let frame: SseFrame =
      serde_json::from_str(&data_of(&transition_wire(kind))).expect("transition decodes");
    let session = match &frame {
      SseFrame::State { session, .. }
      | SseFrame::Progress { session, .. }
      | SseFrame::Closed { session, .. } => session,
      other => panic!("{kind} decoded as {other:?}"),
    };
    assert_eq!(session.session_id, "s1");
    assert_eq!(session.profile_id.as_deref(), Some("p1"));
    assert!(session.cdp_ready);
    let encoded: serde_json::Value = serde_json::from_str(&frame.data()).unwrap();
    assert_eq!(encoded["type"], kind);
    assert_eq!(
      encoded["session"]["profile_id"], "p1",
      "must stay unwrapped"
    );
  }
}

#[test]
fn the_cdp_descriptor_is_the_one_the_client_accepts() {
  let descriptor: CdpDescriptor =
    serde_json::from_str(DESCRIPTOR_WIRE).expect("the backend's descriptor must deserialize");
  assert_eq!(descriptor.session_id, "sess-1");
  assert_eq!(descriptor.protocol, CDP_RELAY_PROTOCOL);
  assert_eq!(descriptor.auth, CDP_RELAY_AUTH_BEARER);
  assert!(descriptor.is_supported());

  // And a relay-built descriptor has the same shape.
  let built = CdpDescriptor::bearer(
    "sess-1",
    "ws://127.0.0.1:8788/api/relay?session_id=sess-1&role=controller",
  );
  let value = serde_json::to_value(&built).unwrap();
  assert_eq!(value["protocol"], "cdp-relay/1");
  assert_eq!(value["auth"], "bearer");
}

#[test]
fn an_error_session_carries_its_close_reason_like_the_client_expects() {
  // The desktop's own sample: :1722.
  let session: RemoteSessionState =
    serde_json::from_str(r#"{"session_id":"s1","state":"error","close_reason":"agent_lost"}"#)
      .expect("an error payload must deserialize");
  assert_eq!(session.state, SessionState::Error);
  assert_eq!(session.close_reason.as_deref(), Some("agent_lost"));
  let encoded = serde_json::to_value(&session).unwrap();
  assert_eq!(encoded["state"], "error");
  assert_eq!(encoded["close_reason"], "agent_lost");
}

#[test]
fn the_bridge_envelopes_are_the_documented_ones() {
  let hello: RelayFrame =
    serde_json::from_str(r#"{"t":"hello","protocol":"donut-mcp-bridge/1","instanceId":"…"}"#)
      .expect("hello");
  assert_eq!(
    hello,
    RelayFrame::Hello {
      protocol: MCP_BRIDGE_PROTOCOL.to_string(),
      instance_id: Some("…".to_string())
    }
  );

  let rpc: RelayFrame = serde_json::from_str(
    r#"{"t":"rpc","cid":"…","sessionId":null,"payload":{"jsonrpc":"2.0","id":1,"method":"tools/list"}}"#,
  )
  .expect("rpc");
  assert!(matches!(
    rpc,
    RelayFrame::Rpc {
      session_id: None,
      ..
    }
  ));

  for status in [
    "ok",
    "accepted",
    "unknownSession",
    "badRequest",
    "rateLimited",
    "busy",
    "tooLarge",
  ] {
    let frame: DesktopFrame = serde_json::from_str(&format!(
      r#"{{"t":"result","cid":"…","status":"{status}"}}"#
    ))
    .unwrap_or_else(|e| panic!("status {status}: {e}"));
    assert!(matches!(frame, DesktopFrame::Result { .. }));
  }
}

#[test]
fn the_host_control_channel_speaks_hostd_1() {
  let hello = HostToRelay::Hello {
    protocol: HOSTD_PROTOCOL.to_string(),
    instance_id: "i".into(),
    platform: "windows".into(),
    host_name: None,
    capacity: Some(1),
  };
  let value = serde_json::to_value(&hello).unwrap();
  assert_eq!(value["protocol"], "hostd/1");
  assert_eq!(value["t"], "hello");
  let start: RelayToHost =
    serde_json::from_str(r#"{"t":"start","sessionId":"s","profileId":"p"}"#).unwrap();
  assert!(matches!(start, RelayToHost::Start { .. }));
}

#[test]
fn the_pairing_wire_is_the_flat_one_the_tools_read() {
  let redeem: PairingRedeemResponse =
    serde_json::from_str(r#"{"controller_id":"c1","access_token":"fprc_00"}"#).unwrap();
  assert!(matches!(redeem, PairingRedeemResponse::Controller { .. }));
  let code = relay_protocol::PairingCodeResponse {
    code: "ABCD2345".to_string(),
    role: DeviceRole::Host,
    expires_at: 1_700_000_000,
  };
  let value = serde_json::to_value(&code).unwrap();
  assert_eq!(value["code"], "ABCD2345");
  assert_eq!(value["role"], "host");
  assert_eq!(value["expires_at"], 1_700_000_000_u64);
}

#[test]
fn the_limits_match_the_client_constants_they_were_copied_from() {
  // src-tauri/src/cdp_target.rs: REMOTE_MAX_MESSAGE_BYTES.
  assert_eq!(MAX_RELAY_FRAME_BYTES, 16 * 1024 * 1024);
  assert_eq!(CDP_RELAY_PROTOCOL, "cdp-relay/1");
  assert_eq!(MCP_BRIDGE_PROTOCOL, "donut-mcp-bridge/1");
  assert_eq!(SessionKind::CookieBot.as_str(), "cookie_bot");
}

#[test]
fn the_session_machine_is_the_guard_the_relay_uses() {
  let mut machine = SessionMachine::new();
  machine.mark_ready().unwrap();
  assert!(machine.mark_live().is_err(), "no host data plane yet");
  machine.mark_host_data_paired();
  machine.mark_live().unwrap();
  machine.close().unwrap();
  assert!(machine.mark_ready().is_err(), "closed is terminal");
}
