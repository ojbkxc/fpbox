//! The session table, its state transitions, and the REST handlers.
//!
//! The state machine mirrors `relay-protocol`'s [`SessionMachine`]. The relay
//! is the only writer: hosts report what their browser is doing, and the relay
//! decides what the desktop may see. `cdp_ready` is only ever set from a host
//! report, and `live` — the client's signal that a CDP socket will connect — is
//! announced once the host's data plane is at the relay. The controller's
//! socket is deliberately NOT part of that gate: the desktop opens it only
//! AFTER it sees `live` (its `is_drivable = live && cdp_ready`), so requiring
//! both ends first would deadlock every attach. Pairing on the controller side
//! is enforced where the bytes are — see `relay_ws`.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use relay_protocol::session::{RemoteSessionState, SessionKind, SessionMachine, SessionState};
use relay_protocol::{CdpDescriptor, SseFrame, paths};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

use crate::auth::Device;
use crate::db::Db;
use crate::{ApiError, AppState, now_rfc3339, now_secs, websocket_base};

/// The start request, field for field what the desktop posts.
#[derive(Debug, Clone, Deserialize)]
pub struct StartRequest {
  pub profile_id: String,
  pub platform: String,
  #[serde(default)]
  pub url: Option<String>,
  #[serde(default)]
  pub idempotency_key: Option<String>,
  /// Test and operator affordance: pin one host instead of selecting the
  /// least-loaded match. The desktop never sends it.
  #[serde(default)]
  pub host_id: Option<String>,
}

impl StartRequest {
  pub fn validate(&self) -> Result<(), ApiError> {
    if self.profile_id.trim().is_empty() {
      return Err(ApiError::bad_request(
        "REMOTE_SESSION_REFUSED",
        "profile_id is required",
      ));
    }
    if self.platform.trim().is_empty() {
      return Err(ApiError::bad_request(
        "REMOTE_SESSION_REFUSED",
        "platform is required",
      ));
    }
    if let Some(url) = &self.url {
      let lowered = url.trim().to_ascii_lowercase();
      if !(lowered.starts_with("http://") || lowered.starts_with("https://")) {
        return Err(ApiError::bad_request(
          "REMOTE_SESSION_REFUSED",
          "url must be http(s)",
        ));
      }
    }
    Ok(())
  }
}

/// What the desktop's `RemoteSessionOutcome` decodes.
#[derive(Debug, Serialize)]
pub struct StartOutcome {
  pub session_id: String,
  pub platform: String,
  pub status: String,
}

/// What a stop returns; `billed_seconds` is always zero locally.
#[derive(Debug, Serialize)]
pub struct EndOutcome {
  pub session_id: String,
  pub status: String,
  pub billed_seconds: u64,
}

#[derive(Debug, Serialize)]
pub struct SessionList {
  pub sessions: Vec<RemoteSessionState>,
}

#[derive(Debug, Deserialize)]
pub struct LimitQuery {
  #[serde(default)]
  limit: Option<usize>,
}

/// One broadcast frame, addressed to the controller that owns the session.
#[derive(Debug, Clone)]
pub struct SessionEvent {
  pub owner: String,
  pub frame: SseFrame,
}

struct Record {
  data: RemoteSessionState,
  owner: String,
  host_id: String,
  machine: SessionMachine,
  idempotency_key: Option<String>,
}

pub struct SessionManager {
  records: Mutex<HashMap<String, Record>>,
  db: Arc<Db>,
  tx: broadcast::Sender<SessionEvent>,
}

impl SessionManager {
  /// Load persisted sessions and sweep anything a previous process left open.
  ///
  /// The relay is single-instance, so a non-terminal row at startup means the
  /// process died mid-session. Its browser died with it; reporting anything
  /// else would leave a controller waiting for a host that is gone.
  pub fn new(db: Arc<Db>) -> Self {
    let (tx, _) = broadcast::channel(256);
    let manager = Self {
      records: Mutex::new(HashMap::new()),
      db,
      tx,
    };
    let rows = manager.db.load_sessions().unwrap_or_default();
    let mut records = HashMap::new();
    for row in rows {
      let Ok(mut data) = serde_json::from_str::<RemoteSessionState>(&row.data) else {
        continue;
      };
      let mut machine = SessionMachine::new();
      let state = row
        .state
        .parse::<SessionState>()
        .unwrap_or(SessionState::Error);
      if state != SessionState::Closed && state != SessionState::Error {
        let _ = machine.fail();
        data.state = SessionState::Error;
        data.cdp_ready = false;
        data.close_reason = Some("relay_restarted".to_string());
        data.ended_at = Some(now_rfc3339());
        let _ = manager.db.update_session(
          &row.id,
          data.state.as_str(),
          &serde_json::to_string(&data).unwrap_or_else(|_| "{}".to_string()),
          now_secs(),
        );
      }
      records.insert(
        row.id.clone(),
        Record {
          data,
          owner: row.owner,
          host_id: row.host_id,
          machine,
          idempotency_key: row.idempotency_key,
        },
      );
    }
    *manager
      .records
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner) = records;
    manager
  }

  pub fn subscribe(&self) -> broadcast::Receiver<SessionEvent> {
    self.tx.subscribe()
  }

  fn send(&self, owner: &str, frame: SseFrame) {
    let _ = self.tx.send(SessionEvent {
      owner: owner.to_string(),
      frame,
    });
  }

  fn persist(&self, record: &Record) {
    let data = serde_json::to_string(&record.data).unwrap_or_else(|_| "{}".to_string());
    if let Err(e) = self.db.update_session(
      &record.data.session_id,
      record.data.state.as_str(),
      &data,
      now_secs(),
    ) {
      tracing::warn!(error = %e, session = %record.data.session_id, "session persist failed");
    }
  }

  /// Create one session. A repeated idempotency key returns the live one.
  pub fn start(
    &self,
    owner: &str,
    host_id: &str,
    request: &StartRequest,
  ) -> Result<RemoteSessionState, ApiError> {
    let mut records = self
      .records
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(key) = &request.idempotency_key
      && let Some(existing) = records.values().find(|record| {
        record.owner == owner
          && record.idempotency_key.as_deref() == Some(key.as_str())
          && !record.data.state.is_terminal()
      })
    {
      return Ok(existing.data.clone());
    }
    let session_id = uuid::Uuid::new_v4().to_string();
    let mut data = RemoteSessionState::new(session_id.clone(), request.profile_id.clone());
    data.platform = Some(request.platform.clone());
    data.kind = Some(SessionKind::Interactive);
    data.started_at = Some(now_rfc3339());
    let record = Record {
      data: data.clone(),
      owner: owner.to_string(),
      host_id: host_id.to_string(),
      machine: SessionMachine::new(),
      idempotency_key: request.idempotency_key.clone(),
    };
    records.insert(session_id.clone(), record);
    drop(records);
    let _ = self.db.insert_session(
      &session_id,
      owner,
      host_id,
      request.idempotency_key.as_deref(),
      data.state.as_str(),
      &serde_json::to_string(&data).unwrap_or_else(|_| "{}".to_string()),
      now_secs(),
    );
    self.send(
      owner,
      SseFrame::State {
        at: Some(now_rfc3339()),
        session: data.clone(),
      },
    );
    Ok(data)
  }

  pub fn get_owned(&self, session_id: &str, owner: &str) -> Option<RemoteSessionState> {
    let records = self
      .records
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    records
      .get(session_id)
      .filter(|record| record.owner == owner)
      .map(|record| record.data.clone())
  }

  pub fn list_owned(&self, owner: &str, limit: usize) -> Vec<RemoteSessionState> {
    let records = self
      .records
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut running: Vec<&Record> = records
      .values()
      .filter(|record| record.owner == owner && !record.data.state.is_terminal())
      .collect();
    running.sort_by(|left, right| right.data.started_at.cmp(&left.data.started_at));
    // Finished sessions are part of the snapshot too: the desktop uses them to
    // catch up on work it missed, exactly as it does against the cloud.
    let mut finished: Vec<&Record> = records
      .values()
      .filter(|record| record.owner == owner && record.data.state.is_terminal())
      .collect();
    finished.sort_by(|left, right| right.data.ended_at.cmp(&left.data.ended_at));
    running.extend(finished);
    running
      .into_iter()
      .take(limit)
      .map(|record| record.data.clone())
      .collect()
  }

  pub fn snapshot_owned(&self, owner: &str) -> Vec<RemoteSessionState> {
    self.list_owned(owner, 100)
  }

  pub fn host_of(&self, session_id: &str) -> Option<String> {
    let records = self
      .records
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    records.get(session_id).map(|record| record.host_id.clone())
  }

  pub fn owner_of(&self, session_id: &str) -> Option<String> {
    let records = self
      .records
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    records.get(session_id).map(|record| record.owner.clone())
  }

  pub fn state_of(&self, session_id: &str) -> Option<SessionState> {
    let records = self
      .records
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    records.get(session_id).map(|record| record.data.state)
  }

  pub fn active_by_host(&self) -> HashMap<String, usize> {
    let records = self
      .records
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut counts = HashMap::new();
    for record in records.values() {
      if !record.data.state.is_terminal() {
        *counts.entry(record.host_id.clone()).or_insert(0) += 1;
      }
    }
    counts
  }

  /// The host's browser reached a new state.
  pub fn on_host_state(
    &self,
    host_id: &str,
    session_id: &str,
    state: SessionState,
    cdp_ready: bool,
    close_reason: Option<String>,
    code: Option<String>,
  ) -> bool {
    let mut records = self
      .records
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(record) = records.get_mut(session_id) else {
      return false;
    };
    if record.host_id != host_id {
      tracing::warn!(host = %host_id, session = %session_id, "state report from a host that does not own the session");
      return false;
    }
    if record.data.state.is_terminal() {
      // A replay after a crash or a late frame; the stream already said so.
      return true;
    }
    match state {
      SessionState::Closed | SessionState::Error => {
        let _ = if state == SessionState::Error {
          record.machine.fail()
        } else {
          record.machine.close()
        };
        record.data.state = state;
        record.data.cdp_ready = false;
        record.data.close_reason = close_reason.or(code);
        record.data.ended_at = Some(now_rfc3339());
        self.persist(record);
        let frame = SseFrame::Closed {
          at: Some(now_rfc3339()),
          session: record.data.clone(),
        };
        let owner = record.owner.clone();
        drop(records);
        self.send(&owner, frame);
        true
      }
      _ => {
        record.data.cdp_ready = cdp_ready;
        if matches!(state, SessionState::Ready | SessionState::Live) {
          let _ = record.machine.mark_ready();
        }
        if record.data.cdp_ready {
          let _ = record.machine.mark_live();
        }
        record.data.state = record.machine.state();
        self.persist(record);
        let frame = SseFrame::State {
          at: Some(now_rfc3339()),
          session: record.data.clone(),
        };
        let owner = record.owner.clone();
        drop(records);
        self.send(&owner, frame);
        true
      }
    }
  }

  /// The host's data-plane socket reached the relay.
  pub fn host_data_paired(&self, session_id: &str) {
    let mut records = self
      .records
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(record) = records.get_mut(session_id) else {
      return;
    };
    if record.data.state.is_terminal() {
      return;
    }
    record.machine.mark_host_data_paired();
    if record.data.cdp_ready && record.machine.mark_live().is_ok() {
      record.data.state = SessionState::Live;
      self.persist(record);
      let frame = SseFrame::State {
        at: Some(now_rfc3339()),
        session: record.data.clone(),
      };
      let owner = record.owner.clone();
      drop(records);
      self.send(&owner, frame);
    }
  }

  /// Stop a session the caller owns. Idempotent once terminal.
  pub fn close(
    &self,
    session_id: &str,
    owner: &str,
    reason: &str,
  ) -> Result<RemoteSessionState, ApiError> {
    let mut records = self
      .records
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(record) = records.get_mut(session_id) else {
      return Err(ApiError::not_found(
        "REMOTE_SESSION_NOT_FOUND",
        "no such session",
      ));
    };
    if record.owner != owner {
      return Err(ApiError::not_found(
        "REMOTE_SESSION_NOT_FOUND",
        "no such session",
      ));
    }
    if record.data.state.is_terminal() {
      return Ok(record.data.clone());
    }
    let _ = record.machine.close();
    record.data.state = SessionState::Closed;
    record.data.cdp_ready = false;
    record.data.close_reason = Some(reason.to_string());
    record.data.ended_at = Some(now_rfc3339());
    self.persist(record);
    let data = record.data.clone();
    let frame = SseFrame::Closed {
      at: Some(now_rfc3339()),
      session: data.clone(),
    };
    drop(records);
    self.send(owner, frame);
    Ok(data)
  }

  /// Fail one session after its host's link dropped.
  pub fn link_lost(&self, session_id: &str, reason: &str) {
    let mut records = self
      .records
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(record) = records.get_mut(session_id) else {
      return;
    };
    if record.data.state.is_terminal() {
      return;
    }
    let _ = record.machine.fail();
    record.data.state = SessionState::Error;
    record.data.cdp_ready = false;
    record.data.close_reason = Some(reason.to_string());
    record.data.ended_at = Some(now_rfc3339());
    self.persist(record);
    let frame = SseFrame::Closed {
      at: Some(now_rfc3339()),
      session: record.data.clone(),
    };
    let owner = record.owner.clone();
    drop(records);
    self.send(&owner, frame);
  }

  /// Fail every running session a host served. Returns their ids.
  pub fn host_disconnected(&self, host_id: &str, reason: &str) -> Vec<String> {
    let affected: Vec<String> = {
      let records = self
        .records
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      records
        .values()
        .filter(|record| record.host_id == host_id && !record.data.state.is_terminal())
        .map(|record| record.data.session_id.clone())
        .collect()
    };
    for session_id in &affected {
      self.link_lost(session_id, reason);
    }
    affected
  }

  /// Fail every running session a controller owns. Returns their ids.
  pub fn fail_owned(&self, owner: &str, reason: &str) -> Vec<String> {
    let affected: Vec<String> = {
      let records = self
        .records
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      records
        .values()
        .filter(|record| record.owner == owner && !record.data.state.is_terminal())
        .map(|record| record.data.session_id.clone())
        .collect()
    };
    for session_id in &affected {
      self.link_lost(session_id, reason);
    }
    affected
  }
}

// --- REST handlers ---------------------------------------------------------

pub async fn start(
  State(state): State<Arc<AppState>>,
  device: Device,
  Json(request): Json<StartRequest>,
) -> Result<(StatusCode, Json<StartOutcome>), ApiError> {
  device.require_role(relay_protocol::DeviceRole::Controller)?;
  request.validate()?;

  if let Some(key) = &request.idempotency_key
    && let Some(existing) = state
      .db
      .find_live_by_idempotency(&device.id, key)?
      .and_then(|row| state.sessions.get_owned(&row.id, &device.id))
  {
    return Ok((
      StatusCode::OK,
      Json(StartOutcome {
        session_id: existing.session_id,
        platform: existing.platform.unwrap_or_default(),
        status: existing.state.as_str().to_string(),
      }),
    ));
  }

  let host = select_host(&state, &request)?;
  let session = state.sessions.start(&device.id, &host, &request)?;
  if !state.hosts.send(
    &host,
    relay_protocol::RelayToHost::Start {
      session_id: session.session_id.clone(),
      profile_id: request.profile_id.clone(),
      platform: Some(request.platform.clone()),
      url: request.url.clone(),
    },
  ) {
    state
      .sessions
      .link_lost(&session.session_id, "host_disconnected");
    return Err(ApiError::unavailable(
      "REMOTE_NO_CAPACITY",
      "the selected host went offline",
    ));
  }
  tracing::info!(
    session = %session.session_id,
    host = %host,
    profile = %request.profile_id,
    "remote session accepted"
  );
  Ok((
    StatusCode::ACCEPTED,
    Json(StartOutcome {
      session_id: session.session_id,
      platform: request.platform,
      status: session.state.as_str().to_string(),
    }),
  ))
}

/// Pick the least-loaded registered host whose platform matches.
fn select_host(state: &AppState, request: &StartRequest) -> Result<String, ApiError> {
  let active = state.sessions.active_by_host();
  let requested = request.platform.trim().to_ascii_lowercase();
  let mut candidates: Vec<_> = state
    .hosts
    .online()
    .into_iter()
    .filter(|host| {
      request
        .host_id
        .as_deref()
        .is_none_or(|wanted| wanted == host.host_id)
    })
    .filter(|host| host.platform.trim().to_ascii_lowercase() == requested)
    .filter(|host| active.get(&host.host_id).copied().unwrap_or(0) < host.capacity.max(1) as usize)
    .collect();
  candidates.sort_by_key(|host| {
    (
      active.get(&host.host_id).copied().unwrap_or(0),
      host.connected_at,
    )
  });
  candidates
    .first()
    .map(|host| host.host_id.clone())
    .ok_or_else(|| {
      ApiError::unavailable(
        "REMOTE_NO_CAPACITY",
        format!("no online host serves platform {requested:?}"),
      )
    })
}

pub async fn list(
  State(state): State<Arc<AppState>>,
  device: Device,
  Query(query): Query<LimitQuery>,
) -> Result<Json<SessionList>, ApiError> {
  device.require_role(relay_protocol::DeviceRole::Controller)?;
  let limit = query.limit.unwrap_or(100).clamp(1, 100);
  Ok(Json(SessionList {
    sessions: state.sessions.list_owned(&device.id, limit),
  }))
}

pub async fn get(
  State(state): State<Arc<AppState>>,
  device: Device,
  Path(id): Path<String>,
) -> Result<Json<RemoteSessionState>, ApiError> {
  device.require_role(relay_protocol::DeviceRole::Controller)?;
  state
    .sessions
    .get_owned(&id, &device.id)
    .map(Json)
    .ok_or_else(|| ApiError::not_found("REMOTE_SESSION_NOT_FOUND", "no such session"))
}

pub async fn stop(
  State(state): State<Arc<AppState>>,
  device: Device,
  Path(id): Path<String>,
) -> Result<Json<EndOutcome>, ApiError> {
  device.require_role(relay_protocol::DeviceRole::Controller)?;
  let host = state.sessions.host_of(&id);
  let session = state.sessions.close(&id, &device.id, "stopped_by_user")?;
  if session.state == SessionState::Closed
    && let Some(host) = host
  {
    let _ = state.hosts.send(
      &host,
      relay_protocol::RelayToHost::Stop {
        session_id: id.clone(),
      },
    );
  }
  state.plane.drop_session(&id);
  Ok(Json(EndOutcome {
    session_id: id,
    status: session.state.as_str().to_string(),
    billed_seconds: 0,
  }))
}

pub async fn cdp(
  State(state): State<Arc<AppState>>,
  device: Device,
  Path(id): Path<String>,
  headers: HeaderMap,
) -> Result<Json<CdpDescriptor>, ApiError> {
  device.require_role(relay_protocol::DeviceRole::Controller)?;
  let session = state
    .sessions
    .get_owned(&id, &device.id)
    .ok_or_else(|| ApiError::not_found("REMOTE_SESSION_NOT_FOUND", "no such session"))?;
  match session.state {
    SessionState::Live if session.cdp_ready => {}
    // Live but not attachable is the same answer as "not yet": the client's
    // handshake classifier retries a 409 and gives up on a 404.
    SessionState::Provisioning | SessionState::Ready | SessionState::Live => {
      return Err(ApiError::conflict(
        "REMOTE_SESSION_NOT_DRIVABLE",
        "the session is not attachable yet",
      ));
    }
    _ => {
      return Err(ApiError::not_found(
        "REMOTE_SESSION_NOT_FOUND",
        "the session is over",
      ));
    }
  }
  let host_header = headers
    .get(header::HOST)
    .and_then(|value| value.to_str().ok());
  let base = state.config.descriptor_base(host_header);
  let ws_url = format!(
    "{}{}?session_id={}&role=controller",
    websocket_base(&base),
    paths::RELAY,
    id
  );
  Ok(Json(CdpDescriptor::bearer(id, ws_url)))
}

pub async fn quota() -> Json<relay_protocol::Quota> {
  Json(relay_protocol::Quota::local())
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::db::Db;

  fn manager() -> (SessionManager, Arc<Db>) {
    let db = Arc::new(Db::open_memory().unwrap());
    (SessionManager::new(Arc::clone(&db)), db)
  }

  fn request(key: Option<&str>) -> StartRequest {
    StartRequest {
      profile_id: "p1".into(),
      platform: "windows".into(),
      url: None,
      idempotency_key: key.map(str::to_string),
      host_id: None,
    }
  }

  #[test]
  fn a_second_start_with_the_same_key_returns_the_same_session() {
    let (sessions, _db) = manager();
    let first = sessions.start("c1", "h1", &request(Some("run-1"))).unwrap();
    let second = sessions.start("c1", "h1", &request(Some("run-1"))).unwrap();
    assert_eq!(first.session_id, second.session_id);
    // A terminal session no longer absorbs the key.
    sessions
      .close(&first.session_id, "c1", "stopped_by_user")
      .unwrap();
    let third = sessions.start("c1", "h1", &request(Some("run-1"))).unwrap();
    assert_ne!(third.session_id, first.session_id);
  }

  #[test]
  fn live_needs_the_host_report_and_the_host_data_plane_but_not_the_controller() {
    // The desktop only attaches after seeing live, so requiring a controller
    // socket first would deadlock it. See the module comment.
    let (sessions, _db) = manager();
    let session = sessions.start("c1", "h1", &request(None)).unwrap();
    sessions.on_host_state(
      "h1",
      &session.session_id,
      SessionState::Ready,
      true,
      None,
      None,
    );
    assert_eq!(
      sessions.state_of(&session.session_id),
      Some(SessionState::Ready),
      "no host data plane yet"
    );
    sessions.host_data_paired(&session.session_id);
    assert_eq!(
      sessions.state_of(&session.session_id),
      Some(SessionState::Live)
    );
    let owned = sessions.get_owned(&session.session_id, "c1").unwrap();
    assert!(owned.cdp_ready);
  }

  #[test]
  fn cdp_ready_is_only_ever_what_the_host_said() {
    let (sessions, _db) = manager();
    let session = sessions.start("c1", "h1", &request(None)).unwrap();
    sessions.host_data_paired(&session.session_id);
    // Data plane alone is not readiness: the browser has not reported.
    assert_eq!(
      sessions.state_of(&session.session_id),
      Some(SessionState::Provisioning)
    );
    sessions.on_host_state(
      "h1",
      &session.session_id,
      SessionState::Ready,
      false,
      None,
      None,
    );
    let owned = sessions.get_owned(&session.session_id, "c1").unwrap();
    assert!(!owned.cdp_ready);
    assert_eq!(owned.state, SessionState::Ready);
  }

  #[test]
  fn a_report_from_the_wrong_host_is_ignored() {
    let (sessions, _db) = manager();
    let session = sessions.start("c1", "h1", &request(None)).unwrap();
    assert!(!sessions.on_host_state(
      "h2",
      &session.session_id,
      SessionState::Error,
      false,
      Some("nope".into()),
      None
    ));
    assert_eq!(
      sessions.state_of(&session.session_id),
      Some(SessionState::Provisioning)
    );
  }

  #[test]
  fn only_the_owner_can_read_or_stop_a_session() {
    let (sessions, _db) = manager();
    let session = sessions.start("c1", "h1", &request(None)).unwrap();
    assert!(sessions.get_owned(&session.session_id, "c2").is_none());
    assert!(sessions.close(&session.session_id, "c2", "x").is_err());
    assert_eq!(
      sessions.state_of(&session.session_id),
      Some(SessionState::Provisioning)
    );
  }

  #[test]
  fn closing_is_idempotent_and_terminal() {
    let (sessions, _db) = manager();
    let session = sessions.start("c1", "h1", &request(None)).unwrap();
    let first = sessions
      .close(&session.session_id, "c1", "stopped_by_user")
      .unwrap();
    assert_eq!(first.state, SessionState::Closed);
    assert_eq!(first.close_reason.as_deref(), Some("stopped_by_user"));
    let second = sessions
      .close(&session.session_id, "c1", "stopped_by_user")
      .unwrap();
    assert_eq!(second, first);
  }

  #[test]
  fn a_host_disconnect_fails_exactly_its_running_sessions() {
    let (sessions, _db) = manager();
    let one = sessions.start("c1", "h1", &request(None)).unwrap();
    let two = sessions.start("c2", "h2", &request(None)).unwrap();
    let failed = sessions.host_disconnected("h1", "host_disconnected");
    assert_eq!(failed, vec![one.session_id.clone()]);
    let owned = sessions.get_owned(&one.session_id, "c1").unwrap();
    assert_eq!(owned.state, SessionState::Error);
    assert_eq!(owned.close_reason.as_deref(), Some("host_disconnected"));
    assert_eq!(
      sessions.state_of(&two.session_id),
      Some(SessionState::Provisioning)
    );
  }

  #[test]
  fn the_snapshot_lists_running_work_first_and_caps_at_the_limit() {
    let (sessions, _db) = manager();
    let one = sessions.start("c1", "h1", &request(None)).unwrap();
    sessions
      .close(&one.session_id, "c1", "stopped_by_user")
      .unwrap();
    let two = sessions.start("c1", "h1", &request(None)).unwrap();
    let listed = sessions.list_owned("c1", 100);
    assert_eq!(
      listed.first().map(|s| s.session_id.clone()),
      Some(two.session_id)
    );
    assert_eq!(sessions.list_owned("c1", 1).len(), 1);
  }

  #[test]
  fn a_reopen_marks_work_the_previous_process_left_running_as_error() {
    let (sessions, db) = manager();
    let session = sessions.start("c1", "h1", &request(None)).unwrap();
    let restored = SessionManager::new(db);
    let owned = restored.get_owned(&session.session_id, "c1").unwrap();
    assert_eq!(owned.state, SessionState::Error);
    assert_eq!(owned.close_reason.as_deref(), Some("relay_restarted"));
  }
}
