//! The session data plane: `WS /api/relay?session_id=…&role=…`.
//!
//! Two sockets per session — one from the host daemon, one from the desktop —
//! paired here and pumped verbatim. The relay understands no CDP: a client
//! speaking a newer protocol must keep working without a relay release, which
//! is the same rule the desktop's own proxy follows.
//!
//! Pairing is asymmetric on purpose. The host's socket stays parked between
//! controllers, exactly as a leased browser stays open between attaches: when
//! a controller disconnects, only its socket is dropped. When the HOST's socket
//! dies the session is over, because there is no longer a browser to drive.

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use relay_protocol::session::SessionState;
use relay_protocol::{DeviceRole, MAX_RELAY_FRAME_BYTES};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::auth::Device;
use crate::{ApiError, AppState};

#[derive(Debug, Deserialize)]
pub struct RelayQuery {
  pub session_id: String,
  pub role: String,
}

#[derive(Default)]
struct Slot {
  host: Option<WebSocket>,
  controller: Option<WebSocket>,
  busy: bool,
}

/// Sockets waiting for, or in the middle of, one session's pairing.
#[derive(Default)]
pub struct DataPlane {
  slots: Mutex<HashMap<String, Slot>>,
}

enum Attach {
  /// Both ends are here; pump them until one leaves.
  Paired(Box<(WebSocket, WebSocket)>),
  /// Parked until the other end arrives.
  Waiting,
  /// A socket for this role is already attached; handed back to be closed.
  Busy(Box<WebSocket>),
}

impl DataPlane {
  fn guard(&self) -> std::sync::MutexGuard<'_, HashMap<String, Slot>> {
    self
      .slots
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  fn attach(&self, session_id: &str, role: DeviceRole, socket: WebSocket) -> Attach {
    let mut slots = self.guard();
    let slot = slots.entry(session_id.to_string()).or_default();
    match role {
      DeviceRole::Host => {
        if slot.busy || slot.host.is_some() {
          return Attach::Busy(Box::new(socket));
        }
        slot.host = Some(socket);
        if let Some(controller) = slot.controller.take() {
          let host = slot.host.take().expect("just stored");
          slot.busy = true;
          Attach::Paired(Box::new((host, controller)))
        } else {
          Attach::Waiting
        }
      }
      DeviceRole::Controller => {
        if slot.busy || slot.controller.is_some() {
          return Attach::Busy(Box::new(socket));
        }
        slot.controller = Some(socket);
        if let Some(host) = slot.host.take() {
          let controller = slot.controller.take().expect("just stored");
          slot.busy = true;
          Attach::Paired(Box::new((host, controller)))
        } else {
          Attach::Waiting
        }
      }
    }
  }

  /// The controller left; keep the host socket for the next one. Returns the
  /// new pair when a controller was already waiting.
  fn release_host(&self, session_id: &str, host: WebSocket) -> Option<(WebSocket, WebSocket)> {
    let mut slots = self.guard();
    let slot = slots.entry(session_id.to_string()).or_default();
    slot.busy = false;
    match slot.controller.take() {
      Some(controller) => {
        slot.busy = true;
        Some((host, controller))
      }
      None => {
        slot.host = Some(host);
        None
      }
    }
  }

  pub fn drop_session(&self, session_id: &str) {
    self.guard().remove(session_id);
  }
}

/// `WS /api/relay` — the CDP socket the descriptor points at.
pub async fn relay(
  State(state): State<Arc<AppState>>,
  device: Device,
  Query(query): Query<RelayQuery>,
  ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
  let role = query
    .role
    .parse::<DeviceRole>()
    .map_err(|_| ApiError::bad_request("RELAY_ROLE_INVALID", "role must be host or controller"))?;
  let session_id = query.session_id;
  match role {
    DeviceRole::Controller => {
      device.require_role(DeviceRole::Controller)?;
      let session = state
        .sessions
        .get_owned(&session_id, &device.id)
        .ok_or_else(|| ApiError::not_found("REMOTE_SESSION_NOT_FOUND", "no such session"))?;
      if session.state.is_terminal() {
        return Err(ApiError::not_found(
          "REMOTE_SESSION_NOT_FOUND",
          "the session is over",
        ));
      }
      if !(session.state == SessionState::Live && session.cdp_ready) {
        // The desktop waits for `live` in the stream before dialling; a
        // client that ignores that gets the same refusal its handshake
        // classifier already understands (409 -> not drivable, retry).
        return Err(ApiError::conflict(
          "REMOTE_SESSION_NOT_DRIVABLE",
          "the session is not attachable yet",
        ));
      }
    }
    DeviceRole::Host => {
      device.require_role(DeviceRole::Host)?;
      if state.sessions.host_of(&session_id).as_deref() != Some(device.id.as_str()) {
        return Err(ApiError::not_found(
          "REMOTE_SESSION_NOT_FOUND",
          "no such session on this host",
        ));
      }
      if state
        .sessions
        .state_of(&session_id)
        .is_none_or(|state| state.is_terminal())
      {
        return Err(ApiError::not_found(
          "REMOTE_SESSION_NOT_FOUND",
          "the session is over",
        ));
      }
    }
  }

  let state_after = Arc::clone(&state);
  Ok(
    ws.max_message_size(MAX_RELAY_FRAME_BYTES)
      .max_frame_size(MAX_RELAY_FRAME_BYTES)
      .on_upgrade(move |socket| async move {
        let attach = state_after.plane.attach(&session_id, role, socket);
        match attach {
          Attach::Paired(pair) => {
            let (host, controller) = *pair;
            if role == DeviceRole::Host {
              state_after.sessions.host_data_paired(&session_id);
            }
            drive(state_after, session_id, host, controller).await;
          }
          Attach::Waiting => {
            if role == DeviceRole::Host {
              state_after.sessions.host_data_paired(&session_id);
            }
          }
          Attach::Busy(socket) => {
            let mut socket = *socket;
            let _ = socket
              .send(Message::Close(Some(axum::extract::ws::CloseFrame {
                code: 1013,
                reason: "another attachment holds this role".into(),
              })))
              .await;
          }
        }
      }),
  )
}

enum PumpEnd {
  /// The host's CDP link ended: the session is over.
  HostLost,
  /// The controller left; the host socket is handed back for the next one.
  ControllerLeft(Box<WebSocket>),
}

async fn drive(state: Arc<AppState>, session_id: String, host: WebSocket, controller: WebSocket) {
  let mut pair = Some((host, controller));
  while let Some((host, controller)) = pair.take() {
    match pump_once(host, controller).await {
      PumpEnd::HostLost => {
        state.sessions.link_lost(&session_id, "host_link_lost");
        state.plane.drop_session(&session_id);
        break;
      }
      PumpEnd::ControllerLeft(host) => {
        pair = state.plane.release_host(&session_id, *host);
      }
    }
  }
}

/// Copy frames between the two ends until one leaves.
async fn pump_once(host: WebSocket, controller: WebSocket) -> PumpEnd {
  let (mut host_sink, mut host_stream) = host.split();
  let (mut controller_sink, mut controller_stream) = controller.split();
  let mut host_lost = false;
  loop {
    tokio::select! {
      from_host = host_stream.next() => match from_host {
        Some(Ok(Message::Text(text))) => {
          if controller_sink.send(Message::Text(text)).await.is_err() {
            break;
          }
        }
        Some(Ok(Message::Binary(bytes))) => {
          if controller_sink.send(Message::Binary(bytes)).await.is_err() {
            break;
          }
        }
        Some(Ok(Message::Ping(payload))) => {
          // Answer on the side that asked; a CDP relay never needs to pass
          // protocol pings through, and forwarding them would confuse the
          // far end's own keep-alive accounting.
          if host_sink.send(Message::Pong(payload)).await.is_err() {
            host_lost = true;
            break;
          }
        }
        Some(Ok(Message::Pong(_))) => {}
        // A Close from the browser means the CDP link is gone.
        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
          host_lost = true;
          break;
        }
      },
      from_controller = controller_stream.next() => match from_controller {
        Some(Ok(Message::Text(text))) => {
          if host_sink.send(Message::Text(text)).await.is_err() {
            host_lost = true;
            break;
          }
        }
        Some(Ok(Message::Binary(bytes))) => {
          if host_sink.send(Message::Binary(bytes)).await.is_err() {
            host_lost = true;
            break;
          }
        }
        Some(Ok(Message::Ping(payload))) => {
          if controller_sink.send(Message::Pong(payload)).await.is_err() {
            break;
          }
        }
        Some(Ok(Message::Pong(_))) => {}
        // The controller's Close is NOT forwarded: the host's CDP link must
        // outlive any one attachment.
        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
      },
    }
  }

  if host_lost {
    let _ = controller_sink
      .send(Message::Close(Some(axum::extract::ws::CloseFrame {
        code: 1011,
        reason: "the host link ended".into(),
      })))
      .await;
    return PumpEnd::HostLost;
  }
  match host_sink.reunite(host_stream) {
    Ok(host) => PumpEnd::ControllerLeft(Box::new(host)),
    // A socket that cannot be put back together is unusable; the session
    // loses its host link rather than pretending it still has one.
    Err(_) => PumpEnd::HostLost,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_snapshot_of_a_fresh_plane_is_empty_and_dropping_is_idempotent() {
    let plane = DataPlane::default();
    plane.drop_session("nope");
    plane.drop_session("nope");
    assert!(plane.guard().is_empty());
  }
}
