//! The host registry and the `hostd/1` control channel.
//!
//! A host daemon dials OUT and registers here; nothing listens for hosts. The
//! registry is the only place that knows which machines are online, what they
//! can serve, and how to push an assignment to them. When a host's socket
//! closes, every session it was serving is failed and its data-plane sockets
//! are dropped — `host 断线→error` is decided here.

use axum::Json;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use relay_protocol::session::SessionState;
use relay_protocol::{DeviceRole, HOSTD_PROTOCOL, HostToRelay, RelayToHost};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::mpsc;

use crate::auth::{Device, may_revoke};
use crate::{ApiError, AppState, now_secs};

/// Control frames are small. A megabyte is already generous; the data plane
/// has its own 16 MiB ceiling.
const CONTROL_MAX_BYTES: usize = 256 * 1024;

struct HostHandle {
  conn_id: String,
  tx: mpsc::Sender<RelayToHost>,
  platform: String,
  capacity: u32,
  name: Option<String>,
  instance_id: Option<String>,
  registered: bool,
  connected_at: Instant,
}

/// One online host, as selection and the hosts endpoint see it.
#[derive(Debug, Clone)]
pub struct HostSnapshot {
  pub host_id: String,
  pub platform: String,
  pub capacity: u32,
  pub name: Option<String>,
  pub connected_at: Instant,
}

#[derive(Default)]
pub struct HostRegistry {
  hosts: Mutex<HashMap<String, HostHandle>>,
}

impl HostRegistry {
  pub fn new() -> Self {
    Self::default()
  }

  fn guard(&self) -> std::sync::MutexGuard<'_, HashMap<String, HostHandle>> {
    self
      .hosts
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  /// A fresh socket, not yet selectable: selection starts at `hello`.
  pub fn insert(&self, host_id: String, conn_id: String, tx: mpsc::Sender<RelayToHost>) {
    self.guard().insert(
      host_id,
      HostHandle {
        conn_id,
        tx,
        platform: String::new(),
        capacity: 1,
        name: None,
        instance_id: None,
        registered: false,
        connected_at: Instant::now(),
      },
    );
  }

  /// The hello arrived: this host may now be selected. False when the caller
  /// no longer owns the slot (a reconnect replaced it).
  #[allow(clippy::too_many_arguments)]
  pub fn register(
    &self,
    host_id: &str,
    conn_id: &str,
    platform: &str,
    capacity: u32,
    name: Option<String>,
    instance_id: Option<String>,
  ) -> bool {
    let mut hosts = self.guard();
    let Some(handle) = hosts.get_mut(host_id) else {
      return false;
    };
    if handle.conn_id != conn_id {
      return false;
    }
    handle.platform = platform.to_string();
    handle.capacity = capacity;
    handle.name = name;
    handle.instance_id = instance_id;
    handle.registered = true;
    true
  }

  /// Remove only if this connection still owns the slot.
  pub fn remove(&self, host_id: &str, conn_id: &str) {
    let mut hosts = self.guard();
    if hosts
      .get(host_id)
      .is_some_and(|handle| handle.conn_id == conn_id)
    {
      hosts.remove(host_id);
    }
  }

  pub fn remove_any(&self, host_id: &str) {
    self.guard().remove(host_id);
  }

  /// Push a frame to a registered host. False when it is gone.
  pub fn send(&self, host_id: &str, frame: RelayToHost) -> bool {
    let hosts = self.guard();
    let Some(handle) = hosts.get(host_id) else {
      return false;
    };
    if !handle.registered {
      return false;
    }
    handle.tx.try_send(frame).is_ok()
  }

  pub fn online(&self) -> Vec<HostSnapshot> {
    let mut online: Vec<HostSnapshot> = self
      .guard()
      .iter()
      .filter(|(_, handle)| handle.registered)
      .map(|(host_id, handle)| HostSnapshot {
        host_id: host_id.clone(),
        platform: handle.platform.clone(),
        capacity: handle.capacity,
        name: handle.name.clone(),
        connected_at: handle.connected_at,
      })
      .collect();
    online.sort_by_key(|host| host.connected_at);
    online
  }

  pub fn online_count(&self) -> usize {
    self
      .guard()
      .values()
      .filter(|handle| handle.registered)
      .count()
  }
}

fn text(frame: &RelayToHost) -> Message {
  match serde_json::to_string(frame) {
    Ok(json) => Message::Text(json.into()),
    Err(_) => Message::Text("{}".into()),
  }
}

/// `WS /api/hostd` — host registration, assignments and heartbeats.
pub async fn control(
  State(state): State<Arc<AppState>>,
  device: Device,
  ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
  device.require_role(DeviceRole::Host)?;
  Ok(
    ws.max_message_size(CONTROL_MAX_BYTES)
      .max_frame_size(CONTROL_MAX_BYTES)
      .on_upgrade(move |socket| run(state, device.id, socket)),
  )
}

async fn run(state: Arc<AppState>, host_id: String, socket: WebSocket) {
  let conn_id = uuid::Uuid::new_v4().to_string();
  let (tx, mut rx) = mpsc::channel(64);
  state.hosts.insert(host_id.clone(), conn_id.clone(), tx);
  let (mut sink, mut stream) = socket.split();
  if sink
    .send(text(&RelayToHost::Hello {
      protocol: HOSTD_PROTOCOL.to_string(),
    }))
    .await
    .is_err()
  {
    state.hosts.remove(&host_id, &conn_id);
    return;
  }
  let mut ticker = tokio::time::interval(state.config.ping_interval);
  ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  // The first tick of a tokio interval is immediate; consume it so a fresh
  // socket is not greeted by a ping before its hello.
  ticker.tick().await;
  let mut last_seen = Instant::now();
  loop {
    tokio::select! {
      _ = ticker.tick() => {
        if last_seen.elapsed() > state.config.host_idle_timeout {
          tracing::warn!(host = %host_id, "host control socket went silent");
          break;
        }
        if sink.send(text(&RelayToHost::Ping)).await.is_err() {
          break;
        }
      }
      outgoing = rx.recv() => match outgoing {
        Some(frame) => {
          if sink.send(text(&frame)).await.is_err() {
            break;
          }
        }
        None => break,
      },
      incoming = stream.next() => match incoming {
        Some(Ok(Message::Text(text))) => {
          last_seen = Instant::now();
          let Ok(frame) = serde_json::from_str::<HostToRelay>(text.as_str()) else {
            // Forward compatibility: a newer host may say things this build
            // has never heard of, and one unknown frame must not hang up.
            continue;
          };
          match frame {
            HostToRelay::Hello {
              protocol,
              instance_id,
              platform,
              host_name,
              capacity,
            } => {
              if protocol != HOSTD_PROTOCOL {
                tracing::warn!(host = %host_id, found = %protocol, "host protocol mismatch");
                break;
              }
              let capacity = capacity.unwrap_or(1).clamp(1, 16);
              if !state.hosts.register(
                &host_id,
                &conn_id,
                &platform,
                capacity,
                host_name,
                Some(instance_id),
              ) {
                break;
              }
              if let Err(e) = state
                .db
                .update_host_registration(&host_id, &platform, capacity)
              {
                tracing::warn!(host = %host_id, error = %e, "host registration persist failed");
              }
              tracing::info!(host = %host_id, platform = %platform, capacity, "host registered");
            }
            HostToRelay::State {
              session_id,
              state: session_state,
              cdp_ready,
              close_reason,
              code,
            } => {
              let terminal = matches!(
                session_state,
                SessionState::Closed | SessionState::Error
              );
              state.sessions.on_host_state(
                &host_id,
                &session_id,
                session_state,
                cdp_ready,
                close_reason,
                code,
              );
              if terminal {
                state.plane.drop_session(&session_id);
              }
            }
            HostToRelay::Pong => {}
          }
        }
        Some(Ok(Message::Ping(payload))) => {
          last_seen = Instant::now();
          let _ = sink.send(Message::Pong(payload)).await;
        }
        Some(Ok(Message::Pong(_))) => last_seen = Instant::now(),
        Some(Ok(Message::Close(_))) | None => break,
        Some(Ok(_)) => {}
        Some(Err(_)) => break,
      }
    }
  }
  state.hosts.remove(&host_id, &conn_id);
  let failed = state
    .sessions
    .host_disconnected(&host_id, "host_disconnected");
  for session_id in failed {
    state.plane.drop_session(&session_id);
  }
  let _ = sink.close().await;
  tracing::info!(host = %host_id, "host disconnected");
}

/// One host, as the desktop's probe and the settings page read it.
#[derive(Debug, Serialize)]
pub struct HostListEntry {
  pub host_id: String,
  pub name: Option<String>,
  pub platform: String,
  pub capacity: u32,
  pub active_sessions: usize,
  pub online: bool,
}

#[derive(Debug, Serialize)]
pub struct HostList {
  pub hosts: Vec<HostListEntry>,
}

/// `GET /api/remote-sessions/hosts` — the desktop uses an empty list to say
/// "degraded: no host" instead of waiting for a start to fail.
pub async fn list(
  State(state): State<Arc<AppState>>,
  device: Device,
) -> Result<Json<HostList>, ApiError> {
  device.require_role(DeviceRole::Controller)?;
  let active = state.sessions.active_by_host();
  Ok(Json(HostList {
    hosts: state
      .hosts
      .online()
      .into_iter()
      .map(|host| HostListEntry {
        active_sessions: active.get(&host.host_id).copied().unwrap_or(0),
        host_id: host.host_id,
        name: host.name,
        platform: host.platform,
        capacity: host.capacity,
        online: true,
      })
      .collect(),
  }))
}

/// `DELETE /api/hosts/{id}` — revoke a host credential.
pub async fn revoke(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
  may_revoke(&state, &headers, DeviceRole::Host, &id)?;
  if !state.db.revoke_host(&id, now_secs())? {
    return Err(ApiError::not_found(
      "HOST_NOT_FOUND",
      "no live host with that id",
    ));
  }
  state.hosts.remove_any(&id);
  let failed = state.sessions.host_disconnected(&id, "host_revoked");
  for session_id in failed {
    state.plane.drop_session(&session_id);
  }
  Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn channel() -> (mpsc::Sender<RelayToHost>, mpsc::Receiver<RelayToHost>) {
    mpsc::channel(4)
  }

  #[test]
  fn a_host_is_not_selectable_before_hello() {
    let registry = HostRegistry::new();
    let (tx, _rx) = channel();
    registry.insert("h1".into(), "conn-1".into(), tx);
    assert!(registry.online().is_empty());
    assert!(!registry.send(
      "h1",
      RelayToHost::Stop {
        session_id: "s".into()
      }
    ));
    assert!(registry.register(
      "h1",
      "conn-1",
      "windows",
      2,
      Some("desk".into()),
      Some("i-1".into())
    ));
    assert_eq!(registry.online_count(), 1);
    assert_eq!(registry.online()[0].platform, "windows");
  }

  #[test]
  fn a_replaced_connection_cannot_unregister_its_replacement() {
    let registry = HostRegistry::new();
    let (first, _first_rx) = channel();
    registry.insert("h1".into(), "conn-1".into(), first);
    let (second, _second_rx) = channel();
    registry.insert("h1".into(), "conn-2".into(), second);
    registry.remove("h1", "conn-1");
    assert_eq!(
      registry.guard().len(),
      1,
      "the old connection must not remove the new one"
    );
    assert!(!registry.register("h1", "conn-1", "windows", 1, None, None));
    assert!(registry.register("h1", "conn-2", "windows", 1, None, None));
  }

  #[test]
  fn a_full_send_channel_reports_failure_instead_of_blocking() {
    let registry = HostRegistry::new();
    let (tx, _rx) = channel();
    registry.insert("h1".into(), "conn".into(), tx);
    registry.register("h1", "conn", "linux", 1, None, None);
    for _ in 0..4 {
      assert!(registry.send("h1", RelayToHost::Ping));
    }
    assert!(!registry.send("h1", RelayToHost::Ping), "queue is capped");
  }
}
