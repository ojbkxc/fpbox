//! fpbox-relay: the self-hosted control plane for community remote sessions.
//!
//! It serves the paths the desktop already calls against the cloud
//! (`/api/remote-sessions…`), pairs its own devices, and relays opaque CDP
//! frames between a controller and a host the host daemon dialled out from.
//! Nothing here talks to a Donut domain, and nothing accepts inbound
//! connections from a host: `hostd` always dials out.

pub mod auth;
pub mod config;
pub mod db;
pub mod error;
pub mod events;
pub mod hosts;
pub mod mcp_bridge;
pub mod pairing;
pub mod relay_ws;
pub mod sessions;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::routing::{delete, get, post};
use relay_protocol::paths;
use serde::Serialize;
use std::sync::Arc;

pub use auth::Device;
pub use config::Config;
pub use db::Db;
pub use error::ApiError;
pub use hosts::HostRegistry;
pub use mcp_bridge::McpBridges;
pub use relay_ws::DataPlane;
pub use sessions::SessionManager;

pub use config::websocket_base;

/// Everything a handler needs. Constructed once at startup.
pub struct AppState {
  pub config: Config,
  pub db: Arc<Db>,
  pub sessions: SessionManager,
  pub hosts: HostRegistry,
  pub plane: DataPlane,
  pub mcp: McpBridges,
}

impl AppState {
  pub fn new(config: Config, db: Arc<Db>) -> Self {
    let sessions = SessionManager::new(Arc::clone(&db));
    Self {
      config,
      db,
      sessions,
      hosts: HostRegistry::new(),
      plane: DataPlane::default(),
      mcp: McpBridges::default(),
    }
  }
}

pub fn now_secs() -> u64 {
  std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map(|duration| duration.as_secs())
    .unwrap_or(0)
}

pub fn now_rfc3339() -> String {
  chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[derive(Serialize)]
struct Health {
  status: &'static str,
  version: &'static str,
  /// What this service speaks, announced for the desktop's settings card.
  protocol: &'static str,
  hosts_online: usize,
}

/// The protocol a relay names itself by, on `/health` and in a pairing answer.
///
/// The desktop reads it only for display; it is pinned here so both surfaces
/// say the same thing.
pub const RELAY_PROTOCOL: &str = "fpbox-relay/1";

/// `GET /health` — unauthenticated, for a probe and for a person.
async fn health(State(state): State<Arc<AppState>>) -> Json<Health> {
  Json(Health {
    status: "ok",
    version: env!("CARGO_PKG_VERSION"),
    protocol: RELAY_PROTOCOL,
    hosts_online: state.hosts.online_count(),
  })
}

/// The whole service as one router, so tests can serve the real surface.
pub fn router(state: Arc<AppState>) -> Router {
  Router::new()
    .route(paths::HEALTH, get(health))
    .route(paths::PAIRING_CODES, post(pairing::mint))
    .route(paths::PAIRING_REDEEM, post(pairing::redeem))
    .route(paths::SESSIONS, get(sessions::list).post(sessions::start))
    .route(paths::SESSION_EVENTS, get(events::stream))
    .route(paths::SESSION_HOSTS, get(hosts::list))
    .route(paths::SESSION_QUOTA, get(sessions::quota))
    .route(
      "/api/remote-sessions/{id}",
      get(sessions::get).delete(sessions::stop),
    )
    .route("/api/remote-sessions/{id}/cdp", get(sessions::cdp))
    .route(paths::RELAY, get(relay_ws::relay))
    .route(paths::HOSTD, get(hosts::control))
    .route("/api/hosts/{id}", delete(hosts::revoke))
    .route("/api/controllers/{id}", delete(pairing::revoke_controller))
    .route(paths::MCP_BRIDGE, get(mcp_bridge::bridge))
    .route(
      paths::MCP,
      get(mcp_bridge::events)
        .post(mcp_bridge::post)
        .delete(mcp_bridge::end_session),
    )
    .route(paths::MCP_STATUS, get(mcp_bridge::status))
    .route(
      paths::MCP_KEYS,
      get(mcp_bridge::list_keys).post(mcp_bridge::mint_key),
    )
    .route("/api/mcp/keys/{id}", delete(mcp_bridge::revoke_key))
    .with_state(state)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn timestamps_are_unix_seconds_and_rfc3339() {
    let now = now_secs();
    assert!(now > 1_700_000_000);
    let stamp = now_rfc3339();
    assert!(stamp.ends_with('Z'), "{stamp}");
    assert!(stamp.contains('T'), "{stamp}");
  }

  #[test]
  fn a_state_can_be_built_without_a_socket() {
    let db = Arc::new(Db::open_memory().unwrap());
    let config = Config::from_env();
    let state = AppState::new(config, db);
    assert_eq!(state.hosts.online_count(), 0);
  }
}
