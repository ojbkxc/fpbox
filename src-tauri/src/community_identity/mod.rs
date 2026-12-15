//! This install's own identity for team collaboration.
//!
//! A community install can point its team plane at a donut-sync server running
//! its local identity mode instead of Donut cloud. Official sign-in always takes
//! priority; the local session is a separate, sealed record and never rewrites
//! `CloudUser` or the official entitlement set.
//!
//! Selection follows the same rule as the other local capabilities: community
//! mode on, the `team_local` switch on, no official account signed in, and a
//! normalized `auth_url` (falling back to the self-hosted sync URL).

pub mod api;
pub mod identity;
pub mod local;
pub mod probe;
pub mod session;
pub mod types;

pub use api::{current_route, route_for, TeamRoute};
pub use identity::{
  current_identity, current_team_context, current_team_id, logged_in_now, observe_local_plane,
  selected_base_for, selected_local_session,
};
pub use local::{current_access_token, identity_status, refresh_session, LocalIdentityTest};
pub use probe::{
  clear_health, health_for, probe_once, probe_team, record_health, refresh_health_if_stale,
  refresh_health_now,
};
pub use session::LocalIdentitySession;
pub use types::{
  auth_base, chosen, local_selected, Identity, LocalIdentityHealth, LocalIdentityStatus, LocalTeam,
  LocalUser, TeamContext,
};

/// Emitted whenever the local identity session may have changed (login,
/// logout, refresh, expiry).
pub const EVENT_CHANGED: &str = "community-identity-changed";
/// Emitted when the session was refused or expired and the person must sign in
/// again. Listeners also re-read on this one.
pub const EVENT_EXPIRED: &str = "community-identity-expired";

/// Tell open surfaces the local identity may have changed.
pub fn notify_changed() {
  let _ = crate::events::emit_empty(EVENT_CHANGED);
}

/// Tell open surfaces the local session is gone and must be re-established.
pub fn notify_expired() {
  let _ = crate::events::emit_empty(EVENT_EXPIRED);
  notify_changed();
}

/// Rebuild the sync pipeline after a local identity sign-in or sign-out so the
/// scheduler's queue follows the new source. Runs off the command/task that
/// changed the session; `start_pipeline` retires the previous pipeline itself.
pub fn restart_sync_for_identity(app_handle: &tauri::AppHandle) {
  let app_handle = app_handle.clone();
  tauri::async_runtime::spawn(async move {
    crate::sync::start_pipeline(app_handle).await;
  });
}
