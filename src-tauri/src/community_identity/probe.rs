//! Cached readiness of this install's local identity service.
//!
//! The capability snapshot is synchronous and read on every settings page, so
//! the probe never performs a network call: it reads the cached answer below,
//! refreshed with a bounded timeout by `current()`, the explicit check and a
//! successful login. Unknown is not broken, matching the relay's health cache.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;
use std::time::Duration;

use super::types::{auth_base, local_selected, LocalIdentityHealth};
use crate::local_capabilities::Probe;
use crate::settings_manager::SettingsManager;

/// How long a cached answer is trusted.
const HEALTH_EVERY: u64 = 300;
/// One probe, both the request and its connect, stays within this.
const REFRESH_TIMEOUT: Duration = Duration::from_millis(2_500);

#[derive(Debug, Clone, PartialEq, Eq)]
struct CachedHealth {
  base_url: String,
  health: LocalIdentityHealth,
}

static HEALTH: RwLock<Option<CachedHealth>> = RwLock::new(None);
static REFRESHING: AtomicBool = AtomicBool::new(false);

fn now() -> u64 {
  crate::proxy_manager::now_secs()
}

fn unreachable(checked_at: u64) -> LocalIdentityHealth {
  LocalIdentityHealth {
    checked_at,
    reachable: false,
    authorized: None,
    last_error: Some(crate::backend_error("LOCAL_TEAM_UNREACHABLE")),
  }
}

/// The cached answer for the given, normalized identity base.
pub fn health_for(base_url: &str) -> Option<LocalIdentityHealth> {
  HEALTH
    .read()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .as_ref()
    .filter(|cached| cached.base_url == base_url)
    .map(|cached| cached.health.clone())
}

/// Record an answer the caller just established (a successful login, an
/// explicit connection test).
pub fn record_health(base_url: &str, health: LocalIdentityHealth) {
  let Some(base_url) = crate::sync::account_server::normalize_server_url(base_url) else {
    return;
  };
  *HEALTH
    .write()
    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(CachedHealth { base_url, health });
}

pub fn clear_health() {
  *HEALTH
    .write()
    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
  REFRESHING.store(false, Ordering::SeqCst);
}

/// The readiness probe `local_capabilities` registers. Synchronous: it reads
/// the stored session and the cached health answer, never the network.
pub fn probe_team() -> Probe {
  let settings = SettingsManager::instance()
    .load_settings()
    .unwrap_or_default();
  let Some(base) = auth_base(&settings) else {
    return Probe::NeedsSetup {
      missing: vec!["authUrl".to_string()],
    };
  };
  if !local_selected(&settings, crate::cloud_auth::CLOUD_AUTH.signed_in_now()) {
    return Probe::Unavailable;
  }
  let Some(session) = super::session::load().filter(|session| session.base_url == base) else {
    return Probe::NeedsSetup {
      missing: vec!["localLogin".to_string()],
    };
  };
  let _ = session;
  map_probe(health_for(&base).as_ref())
}

/// Map a cached answer to a probe result. Split out so every branch is
/// testable without a session file or a server.
pub(crate) fn map_probe(health: Option<&LocalIdentityHealth>) -> Probe {
  let Some(health) = health else {
    // Unknown is not broken: a login is followed by a health refresh, and a
    // switch turned on a second ago must not claim a failure it has not seen.
    return Probe::Ready;
  };
  if !health.reachable {
    return Probe::Failed {
      code: "LOCAL_TEAM_UNREACHABLE",
      detail: health
        .last_error
        .clone()
        .unwrap_or_else(|| "The identity service did not answer.".to_string()),
    };
  }
  if health.authorized == Some(false) {
    return Probe::NeedsSetup {
      missing: vec!["localLogin".to_string()],
    };
  }
  Probe::Ready
}

fn stale(base: &str) -> bool {
  health_for(base).is_none_or(|health| now().saturating_sub(health.checked_at) >= HEALTH_EVERY)
}

/// Refresh the cached answer when it has aged out. Never propagates a network
/// error and does nothing when the install has no local identity session.
pub async fn refresh_health_if_stale() {
  refresh_health(false).await;
}

/// Force a fresh answer. Used by the explicit "check now" and after login.
pub async fn refresh_health_now() {
  refresh_health(true).await;
}

async fn refresh_health(force: bool) {
  let settings = SettingsManager::instance()
    .load_settings()
    .unwrap_or_default();
  let Some(base) = auth_base(&settings) else {
    clear_health();
    return;
  };
  if !local_selected(&settings, crate::cloud_auth::CLOUD_AUTH.signed_in_now()) {
    clear_health();
    return;
  }
  let Some(session) = super::session::load().filter(|session| session.base_url == base) else {
    clear_health();
    return;
  };
  if !force && !stale(&base) {
    return;
  }
  if REFRESHING.swap(true, Ordering::SeqCst) {
    return;
  }
  let answer = match tokio::time::timeout(
    REFRESH_TIMEOUT,
    probe_once(&base, Some(&session.access_token)),
  )
  .await
  {
    Ok(answer) => answer,
    Err(_) => unreachable(now()),
  };
  REFRESHING.store(false, Ordering::SeqCst);
  let changed = health_for(&base).as_ref() != Some(&answer);
  record_health(&base, answer);
  if changed {
    crate::local_capabilities::notify_changed();
  }
}

/// One probe of one identity service. `token` present asks `/v1/auth/me` so
/// the answer also proves the bearer is accepted; without one only `/health`
/// is asked, which still says whether the address is right.
pub async fn probe_once(base_url: &str, token: Option<&str>) -> LocalIdentityHealth {
  let checked_at = now();
  let client = match reqwest::Client::builder()
    .connect_timeout(Duration::from_secs(1))
    .timeout(Duration::from_secs(2))
    .build()
  {
    Ok(client) => client,
    Err(_) => return unreachable(checked_at),
  };
  let (path, authorized) = match token {
    Some(_) => ("/v1/auth/me", true),
    None => ("/health", false),
  };
  let mut request = client.get(format!("{base_url}{path}"));
  if let Some(token) = token {
    request = request.bearer_auth(token);
  }
  match request.send().await {
    Ok(response) => {
      let status = response.status().as_u16();
      if (200..300).contains(&status) {
        LocalIdentityHealth {
          checked_at,
          reachable: true,
          authorized: authorized.then_some(true),
          last_error: None,
        }
      } else if refused_status(status) && authorized {
        LocalIdentityHealth {
          checked_at,
          reachable: true,
          authorized: Some(false),
          last_error: Some(crate::backend_error("LOCAL_TEAM_NOT_LOGGED_IN")),
        }
      } else {
        unreachable(checked_at)
      }
    }
    Err(_) => unreachable(checked_at),
  }
}

/// The statuses a reachable identity service uses to refuse a bearer. A 401
/// is the usual answer; a proxy or front door in front of the service may turn
/// it into a 403.
fn refused_status(status: u16) -> bool {
  matches!(status, 401 | 403)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn healthy() -> LocalIdentityHealth {
    LocalIdentityHealth {
      checked_at: 1,
      reachable: true,
      authorized: Some(true),
      last_error: None,
    }
  }

  #[test]
  fn an_unknown_health_is_ready_not_a_failure() {
    assert!(matches!(map_probe(None), Probe::Ready));
    assert!(matches!(map_probe(Some(&healthy())), Probe::Ready));
  }

  #[test]
  fn an_unanswered_service_is_degraded_with_a_local_code() {
    let mut health = healthy();
    health.reachable = false;
    health.authorized = None;
    health.last_error = Some(crate::backend_error("LOCAL_TEAM_UNREACHABLE"));
    assert!(matches!(
      map_probe(Some(&health)),
      Probe::Failed {
        code: "LOCAL_TEAM_UNREACHABLE",
        ..
      }
    ));
  }

  #[test]
  fn a_refused_session_asks_the_person_to_sign_in_again() {
    let mut health = healthy();
    health.authorized = Some(false);
    assert!(matches!(
      map_probe(Some(&health)),
      Probe::NeedsSetup { missing } if missing == vec!["localLogin".to_string()]
    ));
  }

  #[test]
  fn both_refusal_statuses_count_as_the_service_answering() {
    // `(401 | 403) == status` is a bitwise or, which equals 403 and silently
    // maps every 401 to unreachable.
    assert!(refused_status(401));
    assert!(refused_status(403));
    assert!(!refused_status(400));
    assert!(!refused_status(500));
  }
}
