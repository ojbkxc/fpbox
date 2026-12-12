//! The `donut-mcp-bridge/1` server and the streamable-HTTP MCP surface.
//!
//! A desktop with remote control enabled dials OUT to `/api/mcp-bridge`,
//! presents its device token, and holds the one slot for its controller. The
//! relay forwards JSON-RPC down that socket and hands the desktop's answer to
//! an HTTP MCP client that authenticated with a local `dmk_` key.
//!
//! The wire contract is the client's, not ours: `/api/mcp-bridge` frames, the
//! seven result statuses and their HTTP meanings are pinned in
//! `relay-protocol::mcp`, copied from `src-tauri/src/mcp_remote.rs`. The relay
//! adds no frame an old desktop would not understand; liveness uses protocol
//! pings, because a JSON frame an MCP client did not ask for is a frame it has
//! to be taught to ignore.

use axum::Json;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::stream::{self, Stream};
use futures_util::{SinkExt, StreamExt};
use relay_protocol::DeviceRole;
use relay_protocol::mcp::{
  BridgeStatus, DesktopFrame, MAX_MCP_IN_FLIGHT, MAX_MCP_RESULT_BYTES, MCP_BRIDGE_PROTOCOL,
  MCP_IDLE_TIMEOUT_SECS, RelayFrame,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

use crate::auth::{Device, bearer_token, hash_token};
use crate::{ApiError, AppState, now_rfc3339, now_secs};

/// How long a relayed call may take. A tool call may launch a browser; a
/// client that is still waiting after this is told so rather than held.
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// Protocol pings keep the desktop's own idle budget fed and give the relay a
/// liveness signal.
const PING_INTERVAL: Duration = Duration::from_secs(30);
const IDLE_TIMEOUT: Duration = Duration::from_secs(MCP_IDLE_TIMEOUT_SECS);
/// The prefix of a local MCP key, matching the cloud's display convention.
const KEY_PREFIX: &str = "dmk_";
/// How many characters identify a key on screen.
const KEY_DISPLAY_CHARS: usize = 12;
const HEADER_INSTANCE: &str = "x-donut-instance";
const HEADER_PROTOCOL: &str = "x-donut-protocol";
const HEADER_SESSION: &str = "mcp-session-id";

type Pending = Arc<Mutex<HashMap<String, oneshot::Sender<BridgeResult>>>>;

enum Outbound {
  Frame(RelayFrame),
  Ping,
  Pong(Vec<u8>),
  Close { code: u16, reason: String },
}

struct BridgeConn {
  instance_id: String,
  tx: mpsc::Sender<Outbound>,
  connected_at_rfc: String,
  in_flight: Arc<AtomicUsize>,
  pending: Pending,
}

/// What one relayed call ended with.
pub struct BridgeResult {
  pub status: BridgeStatus,
  pub payload: Option<Value>,
  pub retry_after: Option<u64>,
}

#[derive(Default)]
pub struct McpBridges {
  slots: Mutex<HashMap<String, BridgeConn>>,
}

enum Claim {
  Granted,
  SlotTaken,
}

impl McpBridges {
  fn guard(&self) -> std::sync::MutexGuard<'_, HashMap<String, BridgeConn>> {
    self
      .slots
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  /// Take the slot for `owner`. The same instance replaces its older socket
  /// (a reconnect), a different instance is told the slot is taken.
  fn claim(&self, owner: &str, instance_id: &str, tx: mpsc::Sender<Outbound>) -> Claim {
    let mut slots = self.guard();
    if let Some(existing) = slots.get(owner) {
      if existing.instance_id == instance_id {
        let _ = existing.tx.try_send(Outbound::Close {
          code: 1000,
          reason: "replaced by a newer connection".to_string(),
        });
      } else {
        return Claim::SlotTaken;
      }
    }
    slots.insert(
      owner.to_string(),
      BridgeConn {
        instance_id: instance_id.to_string(),
        tx,
        connected_at_rfc: now_rfc3339(),
        in_flight: Arc::new(AtomicUsize::new(0)),
        pending: Arc::new(Mutex::new(HashMap::new())),
      },
    );
    Claim::Granted
  }

  fn release(&self, owner: &str, instance_id: &str) {
    let mut slots = self.guard();
    if slots
      .get(owner)
      .is_some_and(|conn| conn.instance_id == instance_id)
    {
      slots.remove(owner);
    }
  }

  /// One relayed JSON-RPC call.
  pub async fn call(
    &self,
    owner: &str,
    payload: Value,
    session_id: Option<String>,
    toolsets: Option<Vec<String>>,
  ) -> Result<BridgeResult, ApiError> {
    let (tx, pending, in_flight) = {
      let slots = self.guard();
      let Some(conn) = slots.get(owner) else {
        return Err(ApiError::unavailable(
          "MCP_REMOTE_OFFLINE",
          "no desktop is connected for this key",
        ));
      };
      if conn.in_flight.load(Ordering::SeqCst) >= MAX_MCP_IN_FLIGHT {
        return Err(ApiError::unavailable(
          "MCP_REMOTE_BUSY",
          "the desktop is already running as many calls as it accepts",
        ));
      }
      (
        conn.tx.clone(),
        Arc::clone(&conn.pending),
        Arc::clone(&conn.in_flight),
      )
    };
    let cid = uuid::Uuid::new_v4().to_string();
    let (result_tx, result_rx) = oneshot::channel();
    pending.lock().unwrap().insert(cid.clone(), result_tx);
    in_flight.fetch_add(1, Ordering::SeqCst);
    let sent = tx
      .try_send(Outbound::Frame(RelayFrame::Rpc {
        cid: cid.clone(),
        session_id,
        payload,
        toolsets,
      }))
      .is_ok();
    if !sent {
      pending.lock().unwrap().remove(&cid);
      let _ = in_flight.try_update(Ordering::SeqCst, Ordering::SeqCst, |value| {
        Some(value.saturating_sub(1))
      });
      return Err(ApiError::unavailable(
        "MCP_REMOTE_OFFLINE",
        "the desktop bridge is not accepting frames",
      ));
    }
    match tokio::time::timeout(CALL_TIMEOUT, result_rx).await {
      Ok(Ok(result)) => Ok(result),
      Ok(Err(_)) => Err(ApiError::unavailable(
        "MCP_REMOTE_OFFLINE",
        "the desktop bridge disconnected before answering",
      )),
      Err(_) => {
        pending.lock().unwrap().remove(&cid);
        let _ = in_flight.try_update(Ordering::SeqCst, Ordering::SeqCst, |value| {
          Some(value.saturating_sub(1))
        });
        Err(ApiError::new(
          StatusCode::GATEWAY_TIMEOUT,
          "MCP_TIMEOUT",
          "the desktop did not answer in time",
        ))
      }
    }
  }

  /// Tell the desktop an MCP session is over. False when nothing is attached.
  pub fn end_session(&self, owner: &str, session_id: String) -> bool {
    let slots = self.guard();
    let Some(conn) = slots.get(owner) else {
      return false;
    };
    conn
      .tx
      .try_send(Outbound::Frame(RelayFrame::EndSession { session_id }))
      .is_ok()
  }

  pub fn status(&self, owner: &str) -> McpStatus {
    let slots = self.guard();
    match slots.get(owner) {
      Some(conn) => McpStatus {
        connected: true,
        instance_id: Some(conn.instance_id.clone()),
        connected_at: Some(conn.connected_at_rfc.clone()),
        in_flight: conn.in_flight.load(Ordering::SeqCst),
        protocol: MCP_BRIDGE_PROTOCOL,
      },
      None => McpStatus {
        connected: false,
        instance_id: None,
        connected_at: None,
        in_flight: 0,
        protocol: MCP_BRIDGE_PROTOCOL,
      },
    }
  }
}

/// `WS /api/mcp-bridge` — the desktop's outbound control socket.
pub async fn bridge(
  State(state): State<Arc<AppState>>,
  device: Device,
  headers: HeaderMap,
  ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
  device.require_role(DeviceRole::Controller)?;
  let instance = headers
    .get(HEADER_INSTANCE)
    .and_then(|value| value.to_str().ok())
    .unwrap_or("")
    .trim()
    .to_string();
  let protocol = headers
    .get(HEADER_PROTOCOL)
    .and_then(|value| value.to_str().ok())
    .map(str::to_string);
  Ok(
    ws.max_message_size(MAX_MCP_RESULT_BYTES)
      .max_frame_size(MAX_MCP_RESULT_BYTES)
      .on_upgrade(move |socket| run(state, device.id, instance, protocol, socket)),
  )
}

fn text(frame: &RelayFrame) -> Option<Message> {
  serde_json::to_string(frame)
    .ok()
    .map(|json| Message::Text(json.into()))
}

async fn run(
  state: Arc<AppState>,
  owner: String,
  instance: String,
  protocol: Option<String>,
  socket: WebSocket,
) {
  let (mut sink, mut stream) = socket.split();
  let close_with = |code: u16, reason: &str| {
    Message::Close(Some(CloseFrame {
      code,
      reason: reason.to_string().into(),
    }))
  };
  if instance.is_empty() || instance.len() > 128 {
    let _ = sink
      .send(close_with(1008, "an instance id is required"))
      .await;
    return;
  }
  if let Some(protocol) = protocol
    && protocol != MCP_BRIDGE_PROTOCOL
  {
    let reason = format!("unsupported protocol {protocol:?}");
    let _ = sink.send(close_with(1008, &reason)).await;
    return;
  }

  let (tx, mut rx) = mpsc::channel::<Outbound>(64);
  if matches!(
    state.mcp.claim(&owner, &instance, tx.clone()),
    Claim::SlotTaken
  ) {
    let _ = sink
      .send(close_with(
        1008,
        "another instance holds the remote-control slot",
      ))
      .await;
    return;
  }
  let pending = {
    let slots = state.mcp.guard();
    slots
      .get(&owner)
      .map(|conn| Arc::clone(&conn.pending))
      .unwrap_or_default()
  };
  let in_flight = {
    let slots = state.mcp.guard();
    slots
      .get(&owner)
      .map(|conn| Arc::clone(&conn.in_flight))
      .unwrap_or_default()
  };

  let _ = tx
    .send(Outbound::Frame(RelayFrame::Hello {
      protocol: MCP_BRIDGE_PROTOCOL.to_string(),
      instance_id: Some(instance.clone()),
    }))
    .await;
  tracing::info!(instance = %instance, "mcp bridge connected");

  let writer = tokio::spawn(async move {
    while let Some(outbound) = rx.recv().await {
      match outbound {
        Outbound::Frame(frame) => {
          let Some(message) = text(&frame) else {
            continue;
          };
          if sink.send(message).await.is_err() {
            break;
          }
        }
        Outbound::Ping => {
          if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
            break;
          }
        }
        Outbound::Pong(payload) => {
          if sink.send(Message::Pong(payload.into())).await.is_err() {
            break;
          }
        }
        Outbound::Close { code, reason } => {
          let _ = sink.send(close_with(code, &reason)).await;
          break;
        }
      }
    }
    let _ = sink.close().await;
  });

  let mut ticker = tokio::time::interval(PING_INTERVAL);
  ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  ticker.tick().await;
  let mut last_inbound = Instant::now();
  loop {
    tokio::select! {
      _ = ticker.tick() => {
        if last_inbound.elapsed() > IDLE_TIMEOUT {
          tracing::info!(instance = %instance, "mcp bridge went silent");
          break;
        }
        if tx.send(Outbound::Ping).await.is_err() {
          break;
        }
      }
      incoming = stream.next() => match incoming {
        Some(Ok(Message::Text(text))) => {
          last_inbound = Instant::now();
          let Ok(DesktopFrame::Result {
            cid,
            status,
            payload,
            retry_after,
            ..
          }) = serde_json::from_str::<DesktopFrame>(text.as_str())
          else {
            // Forward compatibility: a newer desktop may say things this
            // build has never heard of.
            continue;
          };
          if let Some(sender) = pending.lock().unwrap().remove(&cid) {
            let _ = in_flight.try_update(Ordering::SeqCst, Ordering::SeqCst, |value| {
              Some(value.saturating_sub(1))
            });
            let _ = sender.send(BridgeResult {
              status,
              payload,
              retry_after,
            });
          }
        }
        Some(Ok(Message::Ping(payload))) => {
          last_inbound = Instant::now();
          if tx.send(Outbound::Pong(payload.to_vec())).await.is_err() {
            break;
          }
        }
        Some(Ok(Message::Pong(_))) => last_inbound = Instant::now(),
        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
        Some(Ok(_)) => {}
      }
    }
  }

  state.mcp.release(&owner, &instance);
  // Dropping the senders tells every waiting caller the desktop is gone.
  pending.lock().unwrap().clear();
  writer.abort();
  tracing::info!(instance = %instance, "mcp bridge disconnected");
}

// --- The streamable-HTTP MCP surface ---------------------------------------

#[derive(Debug, Serialize)]
pub struct McpStatus {
  pub connected: bool,
  pub instance_id: Option<String>,
  pub connected_at: Option<String>,
  pub in_flight: usize,
  pub protocol: &'static str,
}

/// Resolve an `x` API key to the controller that owns it.
fn key_owner(state: &AppState, headers: &HeaderMap) -> Result<String, ApiError> {
  let token = bearer_token(headers).ok_or_else(|| {
    ApiError::unauthorized("an MCP key is required (Authorization: Bearer dmk_…)")
  })?;
  let hash = hash_token(token);
  state
    .db
    .mcp_key_by_hash(&hash)?
    .map(|(_, owner)| owner)
    .ok_or_else(|| ApiError::unauthorized("the MCP key is unknown or revoked"))
}

#[derive(Debug, Deserialize)]
pub struct KeyRequest {
  #[serde(default)]
  pub name: String,
}

#[derive(Debug, Serialize)]
pub struct KeyResponse {
  pub id: String,
  pub key: String,
  /// The display half of `key`, spelled as the desktop's `McpKeyGrant` reads
  /// it: a minted cloud answer names this field `token_prefix`, and the
  /// desktop decodes both with the same type.
  pub token_prefix: String,
}

#[derive(Debug, Serialize)]
pub struct KeyList {
  pub keys: Vec<KeyEntry>,
}

#[derive(Debug, Serialize)]
pub struct KeyEntry {
  pub id: String,
  pub name: String,
  /// Same spelling as [`KeyResponse::token_prefix`], so one decoder reads
  /// both the mint and the list.
  pub token_prefix: String,
  pub created_at: u64,
}

fn mint_key_token() -> String {
  let mut token = String::with_capacity(KEY_PREFIX.len() + 64);
  token.push_str(KEY_PREFIX);
  for _ in 0..32 {
    token.push_str(&format!("{:02x}", rand::random::<u8>()));
  }
  token
}

/// `POST /api/mcp/keys` — a controller mints a key for an agent.
pub async fn mint_key(
  State(state): State<Arc<AppState>>,
  device: Device,
  Json(request): Json<KeyRequest>,
) -> Result<(StatusCode, Json<KeyResponse>), ApiError> {
  device.require_role(DeviceRole::Controller)?;
  let token = mint_key_token();
  let id = uuid::Uuid::new_v4().to_string();
  let prefix: String = token.chars().take(KEY_DISPLAY_CHARS).collect();
  let name = if request.name.trim().is_empty() {
    "agent".to_string()
  } else {
    request.name.trim().to_string()
  };
  state.db.insert_mcp_key(
    &id,
    &device.id,
    &name,
    &hash_token(&token),
    &prefix,
    now_secs(),
  )?;
  Ok((
    StatusCode::CREATED,
    Json(KeyResponse {
      id,
      key: token,
      token_prefix: prefix,
    }),
  ))
}

/// `GET /api/mcp/keys`
pub async fn list_keys(
  State(state): State<Arc<AppState>>,
  device: Device,
) -> Result<Json<KeyList>, ApiError> {
  device.require_role(DeviceRole::Controller)?;
  Ok(Json(KeyList {
    keys: state
      .db
      .list_mcp_keys(&device.id)?
      .into_iter()
      .map(|row| KeyEntry {
        id: row.id,
        name: row.name,
        token_prefix: row.prefix,
        created_at: row.created_at,
      })
      .collect(),
  }))
}

/// `DELETE /api/mcp/keys/{id}`
pub async fn revoke_key(
  State(state): State<Arc<AppState>>,
  device: Device,
  Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
  device.require_role(DeviceRole::Controller)?;
  if !state.db.revoke_mcp_key(&device.id, &id, now_secs())? {
    return Err(ApiError::not_found(
      "MCP_KEY_NOT_FOUND",
      "no live key with that id",
    ));
  }
  Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/mcp/status`
pub async fn status(
  State(state): State<Arc<AppState>>,
  device: Device,
) -> Result<Json<McpStatus>, ApiError> {
  device.require_role(DeviceRole::Controller)?;
  Ok(Json(state.mcp.status(&device.id)))
}

/// `DELETE /api/mcp` — close one MCP session on the desktop.
///
/// The streamable-HTTP transport ends a session with a DELETE and an
/// `Mcp-Session-Id`; the desktop hears about it as `endSession`, the one frame
/// in the protocol nothing else produces.
pub async fn end_session(
  State(state): State<Arc<AppState>>,
  headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
  let owner = key_owner(&state, &headers)?;
  if let Some(session_id) = headers
    .get(HEADER_SESSION)
    .and_then(|value| value.to_str().ok())
    .filter(|value| !value.is_empty())
  {
    state.mcp.end_session(&owner, session_id.to_string());
  }
  Ok(StatusCode::NO_CONTENT)
}

/// What an MCP client may pin in the endpoint URL.
///
/// The desktop's installer writes `?toolsets=core,web` into the agent configs;
/// the cloud forwards the named groups with every relayed call, and the
/// desktop filters the tool list it serves by them. The local relay has to say
/// the same thing or every client gets the unrestricted set.
#[derive(Debug, Deserialize)]
pub struct McpQuery {
  #[serde(default)]
  toolsets: Option<String>,
}

/// `?toolsets=core, web` → `["core", "web"]`. Blank names and an empty list
/// mean "no restriction" rather than "no tools".
fn parse_toolsets(raw: Option<&str>) -> Option<Vec<String>> {
  let names: Vec<String> = raw?
    .split(',')
    .map(str::trim)
    .filter(|name| !name.is_empty())
    .map(str::to_string)
    .collect();
  (!names.is_empty()).then_some(names)
}

/// `POST /api/mcp` — one JSON-RPC request or notification.
pub async fn post(
  State(state): State<Arc<AppState>>,
  Query(query): Query<McpQuery>,
  headers: HeaderMap,
  body: axum::body::Bytes,
) -> Result<Response, ApiError> {
  let owner = key_owner(&state, &headers)?;
  let payload: Value = serde_json::from_slice(&body)
    .map_err(|e| ApiError::bad_request("MCP_BAD_REQUEST", format!("not JSON: {e}")))?;
  let session_id = headers
    .get(HEADER_SESSION)
    .and_then(|value| value.to_str().ok())
    .map(str::to_string);
  let notification = payload.get("id").is_none();
  let result = state
    .mcp
    .call(
      &owner,
      payload,
      session_id,
      parse_toolsets(query.toolsets.as_deref()),
    )
    .await?;

  if notification {
    return Ok(StatusCode::ACCEPTED.into_response());
  }
  let status = match result.status {
    BridgeStatus::Ok | BridgeStatus::Accepted => StatusCode::OK,
    BridgeStatus::BadRequest => StatusCode::BAD_REQUEST,
    BridgeStatus::UnknownSession => StatusCode::NOT_FOUND,
    BridgeStatus::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
    BridgeStatus::RateLimited => StatusCode::TOO_MANY_REQUESTS,
    BridgeStatus::Busy => StatusCode::SERVICE_UNAVAILABLE,
  };
  let body = match result.status {
    BridgeStatus::Ok | BridgeStatus::Accepted => result
      .payload
      .unwrap_or_else(|| serde_json::json!({"jsonrpc": "2.0", "result": {}})),
    other => serde_json::json!({
      "code": format!("MCP_{}", other.as_str().to_uppercase()),
      "detail": format!("the desktop answered {other}"),
    }),
  };
  let mut response = (status, Json(body)).into_response();
  if result.status == BridgeStatus::RateLimited
    && let Some(seconds) = result.retry_after
    && let Ok(value) = axum::http::HeaderValue::from_str(&seconds.to_string())
  {
    response
      .headers_mut()
      .insert(axum::http::header::RETRY_AFTER, value);
  }
  Ok(response)
}

/// `GET /api/mcp` — the streamable-HTTP event channel.
///
/// The desktop's tool engine is request/answer only, so this stream carries
/// no server-initiated notifications: it exists because the transport
/// defines it, and it keeps proxies and clients from treating the endpoint as
/// broken. It ends when the desktop's bridge does.
pub async fn events(
  State(state): State<Arc<AppState>>,
  headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>>, ApiError> {
  let owner = key_owner(&state, &headers)?;
  let initial = (state, owner, tokio::time::interval(Duration::from_secs(15)));
  let stream = stream::unfold(initial, |(state, owner, mut ticker)| async move {
    ticker.tick().await;
    if !state.mcp.status(&owner).connected {
      return None;
    }
    Some((
      Ok(Event::default().event("ping").data("{}")),
      (state, owner, ticker),
    ))
  });
  Ok(Sse::new(stream))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_key_has_the_display_prefix_and_the_full_secret_is_long() {
    let token = mint_key_token();
    assert!(token.starts_with(KEY_PREFIX));
    assert_eq!(token.len(), KEY_PREFIX.len() + 64);
    let prefix: String = token.chars().take(KEY_DISPLAY_CHARS).collect();
    assert_eq!(prefix.len(), KEY_DISPLAY_CHARS);
    assert!(hash_token(&token).len() == 64);
    assert_ne!(token, mint_key_token());
  }

  #[test]
  fn the_status_of_an_empty_slot_says_offline() {
    let bridges = McpBridges::default();
    let status = bridges.status("c1");
    assert!(!status.connected);
    assert_eq!(status.in_flight, 0);
    assert_eq!(status.protocol, MCP_BRIDGE_PROTOCOL);
  }

  #[test]
  fn a_toolsets_query_is_split_on_commas_trimmed_and_empties_dropped() {
    assert_eq!(
      parse_toolsets(Some("core,web")),
      Some(vec!["core".to_string(), "web".to_string()])
    );
    assert_eq!(
      parse_toolsets(Some(" core , ,web ")),
      Some(vec!["core".to_string(), "web".to_string()])
    );
    assert_eq!(parse_toolsets(Some("")), None);
    assert_eq!(parse_toolsets(Some(" , ")), None);
    assert_eq!(parse_toolsets(None), None);
  }
}
