//! Community stub for the official Donut cloud client.
//!
//! fpbox builds with the `official-cloud` feature off: the official cloud
//! account/API client (`cloud_auth.rs`) is not compiled into the binary. Every
//! caller keeps the same interface, answered as a signed-out community
//! install: there is no session, the entitlement set is the community set,
//! and official-cloud-only commands answer `OFFICIAL_CLOUD_DISABLED`.
//!
//! Enable `--features official-cloud` to compile the real client instead.

use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const CLOUD_API_URL: &str = "https://api.donutbrowser.com";
pub const CLOUD_SYNC_URL: &str = "https://sync.donutbrowser.com";

/// Default per-hour cap on local automation API / MCP requests, the same
/// value the community entitlement set carries in `cloud_auth.rs`.
const DEFAULT_REQUESTS_PER_HOUR: i64 = 100;
const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(60);
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60 * 60);

/// A failure string `cloud_errors::classify_message` maps back to the coded
/// `OFFICIAL_CLOUD_DISABLED` error the frontend receives.
fn disabled_message() -> String {
  format!(
    "(403) {}",
    crate::backend_error(crate::OFFICIAL_CLOUD_DISABLED)
  )
}

pub(crate) fn parse_retry_after(
  value: &str,
  now: chrono::DateTime<chrono::Utc>,
) -> Option<Duration> {
  let value = value.trim();
  if let Ok(seconds) = value.parse::<u64>() {
    return Some(Duration::from_secs(seconds).min(MAX_RETRY_AFTER));
  }
  let at = chrono::DateTime::parse_from_rfc2822(value).ok()?;
  let seconds = u64::try_from((at.with_timezone(&chrono::Utc) - now).num_seconds()).unwrap_or(0);
  Some(Duration::from_secs(seconds).min(MAX_RETRY_AFTER))
}

pub(crate) fn retry_after(headers: &reqwest::header::HeaderMap) -> Duration {
  headers
    .get(reqwest::header::RETRY_AFTER)
    .and_then(|value| value.to_str().ok())
    .and_then(|value| parse_retry_after(value, chrono::Utc::now()))
    .unwrap_or(DEFAULT_RETRY_AFTER)
}

#[derive(Debug)]
#[allow(dead_code)]
pub(crate) enum AuthorizedError {
  SignedOut,
  RateLimited(Duration),
  Transport(String),
}

impl std::fmt::Display for AuthorizedError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::SignedOut => write!(f, "not signed in"),
      Self::RateLimited(wait) => write!(f, "rate limited for {}s", wait.as_secs()),
      Self::Transport(error) => write!(f, "{error}"),
    }
  }
}

/// Capability + limit set the account is entitled to, derived from its plan.
/// Kept identical to `cloud_auth.rs` so every consumer deserializes the same
/// shape whether the official client is compiled in or not.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entitlements {
  #[serde(default)]
  pub active: bool,
  #[serde(rename = "browserAutomation", default)]
  pub browser_automation: bool,
  #[serde(rename = "crossOsFingerprints", default)]
  pub cross_os_fingerprints: bool,
  #[serde(rename = "cloudBackup", default)]
  pub cloud_backup: bool,
  #[serde(rename = "teamCollaboration", default)]
  pub team_collaboration: bool,
  #[serde(rename = "cookieBot", default)]
  pub cookie_bot: bool,
  #[serde(rename = "remoteInteractive", default)]
  pub remote_interactive: bool,
  #[serde(rename = "remoteControl", default)]
  pub remote_control: bool,
  #[serde(rename = "scheduledAutomation", default)]
  pub scheduled_automation: bool,
  #[serde(default)]
  pub agent: bool,
  #[serde(rename = "agentIntegrations", default)]
  pub agent_integrations: bool,
  #[serde(rename = "profileLimit", default)]
  pub profile_limit: i64,
  #[serde(rename = "requestsPerHour", default)]
  pub requests_per_hour: i64,
  #[serde(rename = "remoteBrowserHours", default)]
  pub remote_browser_hours: i64,
}

/// Local fallback mirror of the backend plan -> capability matrix, for a
/// `CloudUser` decoded from a payload without an entitlements object.
fn derive_entitlements(
  plan: &str,
  plan_period: Option<&str>,
  subscription_status: &str,
  profile_limit: i64,
) -> Entitlements {
  let active =
    plan != "free" && (subscription_status == "active" || plan_period == Some("lifetime"));
  if !active {
    return Entitlements {
      active: false,
      browser_automation: false,
      cross_os_fingerprints: false,
      cloud_backup: false,
      team_collaboration: false,
      cookie_bot: false,
      remote_interactive: false,
      remote_control: false,
      scheduled_automation: false,
      agent: false,
      agent_integrations: false,
      profile_limit: 0,
      requests_per_hour: 0,
      remote_browser_hours: 0,
    };
  }
  let (
    browser_automation,
    cross_os_fingerprints,
    cloud_backup,
    team_collaboration,
    cookie_bot,
    remote_interactive,
    remote_control,
  ) = match plan {
    "solo" => (false, false, true, false, true, false, true),
    "enterprise" => (true, true, true, true, true, true, true),
    "team" => (true, true, true, true, true, true, true),
    "pro" => (true, true, true, false, true, true, true),
    _ => (true, true, true, false, true, true, false),
  };
  Entitlements {
    active,
    browser_automation,
    cross_os_fingerprints,
    cloud_backup,
    team_collaboration,
    cookie_bot,
    remote_interactive,
    remote_control,
    scheduled_automation: matches!(plan, "solo" | "pro" | "team" | "enterprise"),
    agent: false,
    agent_integrations: false,
    profile_limit,
    requests_per_hour: if browser_automation {
      DEFAULT_REQUESTS_PER_HOUR
    } else {
      0
    },
    remote_browser_hours: 0,
  }
}

/// The capability set a signed-out install works with in community mode:
/// exactly what this app implements locally, and nothing that needs Donut's
/// own infrastructure. Identical to `community_entitlements()` in
/// `cloud_auth.rs`.
fn community_entitlements() -> Entitlements {
  Entitlements {
    active: true,
    browser_automation: true,
    cross_os_fingerprints: false,
    cloud_backup: false,
    team_collaboration: false,
    cookie_bot: false,
    remote_interactive: false,
    remote_control: false,
    scheduled_automation: false,
    agent: false,
    agent_integrations: false,
    profile_limit: 0,
    requests_per_hour: DEFAULT_REQUESTS_PER_HOUR,
    remote_browser_hours: 0,
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudUser {
  pub id: String,
  pub email: String,
  pub plan: String,
  #[serde(rename = "planPeriod")]
  pub plan_period: Option<String>,
  #[serde(rename = "subscriptionStatus")]
  pub subscription_status: String,
  #[serde(rename = "profileLimit")]
  pub profile_limit: i64,
  #[serde(rename = "cloudProfilesUsed")]
  pub cloud_profiles_used: i64,
  #[serde(rename = "proxyBandwidthLimitMb")]
  pub proxy_bandwidth_limit_mb: i64,
  #[serde(rename = "proxyBandwidthUsedMb")]
  pub proxy_bandwidth_used_mb: i64,
  #[serde(rename = "proxyBandwidthExtraMb", default)]
  pub proxy_bandwidth_extra_mb: i64,
  #[serde(rename = "teamId", default)]
  pub team_id: Option<String>,
  #[serde(rename = "teamName", default)]
  pub team_name: Option<String>,
  #[serde(rename = "teamRole", default)]
  pub team_role: Option<String>,
  #[serde(rename = "effectivePlan", default)]
  pub effective_plan: Option<String>,
  #[serde(rename = "deviceOrdinal", default)]
  pub device_ordinal: Option<i64>,
  #[serde(rename = "deviceCount", default)]
  pub device_count: Option<i64>,
  #[serde(rename = "isPrimaryDevice", default)]
  pub is_primary_device: Option<bool>,
  #[serde(default)]
  pub entitlements: Option<Entitlements>,
}

impl CloudUser {
  pub fn effective_plan(&self) -> &str {
    self.effective_plan.as_deref().unwrap_or(&self.plan)
  }

  pub fn entitlements(&self) -> Entitlements {
    if let Some(e) = &self.entitlements {
      return e.clone();
    }
    derive_entitlements(
      &self.plan,
      self.plan_period.as_deref(),
      &self.subscription_status,
      self.profile_limit,
    )
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudAuthState {
  pub user: CloudUser,
  pub logged_in_at: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpKeyGrant {
  pub id: String,
  pub token_prefix: String,
  pub key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocationItem {
  pub code: String,
  pub name: String,
}

#[derive(Debug, Serialize)]
pub struct CloudProxyUsage {
  pub used_mb: i64,
  pub limit_mb: i64,
  pub remaining_mb: i64,
  pub recurring_limit_mb: i64,
  pub extra_limit_mb: i64,
}

/// The official cloud client, compiled out. The type exists so callers can
/// keep naming the singleton; there is no session to hold.
pub struct CloudAuthManager {
  _private: (),
}

pub static CLOUD_AUTH: std::sync::LazyLock<CloudAuthManager> =
  std::sync::LazyLock::new(|| CloudAuthManager { _private: () });

impl CloudAuthManager {
  pub(crate) fn load_access_token() -> Result<Option<String>, String> {
    Ok(None)
  }

  pub(crate) fn discard_cloud_sync_token(_refused: &str) {}

  pub(crate) fn discard_server_sync_token(_refused: &str) {}

  pub async fn start_sync_token_refresh_loop(_app_handle: tauri::AppHandle) {}

  pub async fn is_logged_in(&self) -> bool {
    false
  }

  pub fn signed_in_now(&self) -> bool {
    false
  }

  pub async fn get_user(&self) -> Option<CloudAuthState> {
    None
  }

  pub async fn entitlements(&self) -> Option<Entitlements> {
    Some(community_entitlements())
  }

  pub async fn has_active_paid_subscription(&self) -> bool {
    true
  }

  pub fn has_active_paid_subscription_sync(&self) -> bool {
    false
  }

  pub async fn is_entitled_to_wayfern_token(&self) -> bool {
    false
  }

  pub async fn can_use_cookie_bot(&self) -> bool {
    false
  }

  pub async fn can_use_browser_automation(&self) -> bool {
    true
  }

  pub async fn can_use_cross_os_fingerprints(&self) -> bool {
    #[cfg(feature = "e2e")]
    if crate::e2e_automation_enabled()
      && std::env::var_os("WAYFERN_TEST_TOKEN").is_some_and(|token| !token.is_empty())
    {
      return true;
    }
    false
  }

  pub async fn can_use_cloud_backup(&self) -> bool {
    false
  }

  pub fn can_use_cloud_backup_sync(&self) -> bool {
    false
  }

  pub async fn automation_rate_limit(&self) -> Option<(String, u64)> {
    #[cfg(feature = "e2e")]
    if crate::e2e_automation_enabled() {
      if let Ok(limit) = std::env::var("DONUT_E2E_REQUESTS_PER_HOUR") {
        if let Ok(limit) = limit.parse::<u64>() {
          if limit > 0 {
            return Some(("e2e-automation".to_string(), limit));
          }
        }
      }
    }
    Some(("community".to_string(), DEFAULT_REQUESTS_PER_HOUR as u64))
  }

  pub async fn is_fingerprint_os_allowed(&self, fingerprint_os: Option<&str>) -> bool {
    let host_os = crate::profile::types::get_host_os();
    match fingerprint_os {
      None => true,
      Some(os) if os == host_os => true,
      Some(_) => self.can_use_cross_os_fingerprints().await,
    }
  }

  pub async fn is_on_team_plan(&self) -> bool {
    false
  }

  pub async fn fetch_remote_control_entitlement(&self) -> Result<bool, String> {
    Err(crate::backend_error(crate::OFFICIAL_CLOUD_DISABLED))
  }

  pub async fn refresh_access_token(&self) -> Result<(), String> {
    Err(crate::backend_error(crate::OFFICIAL_CLOUD_DISABLED))
  }

  pub async fn get_or_refresh_sync_token(&self) -> Result<Option<String>, String> {
    Ok(None)
  }

  pub async fn server_sync_token(&self, _server: &str) -> Result<String, String> {
    Err(crate::backend_error("ACCOUNT_SYNC_SIGN_IN_REQUIRED"))
  }

  pub async fn create_mcp_key(&self, _label: &str) -> Result<McpKeyGrant, String> {
    Err(crate::backend_error(crate::OFFICIAL_CLOUD_DISABLED))
  }

  pub async fn revoke_mcp_key(&self, _key_id: &str) -> Result<(), String> {
    Err(crate::backend_error(crate::OFFICIAL_CLOUD_DISABLED))
  }

  pub async fn sync_cloud_proxy(&self) {}

  pub async fn report_sync_profile_count(&self, _count: i64) -> Result<(), String> {
    Ok(())
  }

  pub async fn request_wayfern_token(&self) -> Result<(), String> {
    Ok(())
  }

  pub async fn get_wayfern_token(&self) -> Option<String> {
    #[cfg(feature = "e2e")]
    if crate::e2e_automation_enabled() {
      if let Some(token) = std::env::var_os("WAYFERN_TEST_TOKEN")
        .filter(|token| !token.is_empty())
        .and_then(|token| token.into_string().ok())
      {
        return Some(token);
      }
    }
    None
  }

  pub async fn renew_refused_wayfern_token(&self, _refused: &str) {}

  pub async fn wayfern_token_after_refusal(&self, _refused: Option<&str>) -> Option<String> {
    None
  }

  pub fn wayfern_device_refusal(&self) -> Option<String> {
    None
  }

  pub async fn api_call_with_retry<F, Fut, T>(&self, _make_request: F) -> Result<T, String>
  where
    F: Fn(String) -> Fut + Send,
    Fut: std::future::Future<Output = Result<T, String>> + Send,
  {
    Err(disabled_message())
  }

  pub(crate) async fn authorized_request<F>(
    &self,
    _build: F,
  ) -> Result<reqwest::Response, AuthorizedError>
  where
    F: Fn(&reqwest::Client, &str) -> reqwest::RequestBuilder + Send,
  {
    Err(AuthorizedError::SignedOut)
  }
}

/// Open the remote-control bridge if the user asked for it and its plane is
/// available. Same body as `cloud_auth.rs`: the local relay plane still works
/// with the official cloud compiled out.
pub(crate) async fn ensure_remote_bridge(app_handle: &tauri::AppHandle) {
  if crate::mcp_remote::is_running() {
    return;
  }
  if !crate::wayfern_terms::WayfernTermsManager::instance().is_terms_accepted() {
    return;
  }
  if crate::local_relay::ensure_control_available()
    .await
    .is_err()
  {
    return;
  }
  let enabled = crate::settings_manager::SettingsManager::instance()
    .load_settings()
    .map(|settings| settings.mcp_remote_enabled)
    .unwrap_or(false);
  if enabled {
    log::info!("Remote control bridge opening: enabled and its plane is available");
    crate::mcp_remote::start(app_handle.clone());
  }
}

// --- Tauri commands ---

#[tauri::command]
pub async fn cloud_exchange_device_code(
  _app_handle: tauri::AppHandle,
  _code: String,
) -> Result<CloudAuthState, String> {
  Err(crate::backend_error(crate::OFFICIAL_CLOUD_DISABLED))
}

#[tauri::command]
pub async fn cloud_get_user() -> Result<Option<CloudAuthState>, String> {
  Ok(None)
}

#[tauri::command]
pub async fn cloud_refresh_profile() -> Result<CloudUser, String> {
  Err(crate::backend_error(crate::OFFICIAL_CLOUD_DISABLED))
}

#[tauri::command]
pub async fn cloud_logout(_app_handle: tauri::AppHandle) -> Result<(), String> {
  Ok(())
}

#[tauri::command]
pub async fn cloud_get_wayfern_token() -> Result<Option<String>, String> {
  Ok(CLOUD_AUTH.get_wayfern_token().await)
}

#[tauri::command]
pub async fn cloud_refresh_wayfern_token() -> Result<Option<String>, String> {
  CLOUD_AUTH.request_wayfern_token().await?;
  Ok(CLOUD_AUTH.get_wayfern_token().await)
}

#[tauri::command]
pub async fn cloud_get_countries() -> Result<Vec<LocationItem>, String> {
  Err(crate::backend_error(crate::OFFICIAL_CLOUD_DISABLED))
}

#[tauri::command]
pub async fn create_cloud_location_proxy(
  _name: String,
  _country: String,
  _region: Option<String>,
  _city: Option<String>,
  _isp: Option<String>,
) -> Result<crate::proxy_manager::StoredProxy, String> {
  Err(crate::backend_error(crate::OFFICIAL_CLOUD_DISABLED))
}

#[tauri::command]
pub async fn cloud_get_proxy_usage() -> Result<Option<CloudProxyUsage>, String> {
  Ok(None)
}

#[tauri::command]
pub async fn restart_sync_service(app_handle: tauri::AppHandle) -> Result<(), String> {
  // Rebuilding the pipeline reaches the network, so do it off the command and
  // let the caller's dialog close. Same as `cloud_auth.rs`: the self-hosted
  // and local-identity sync sources still work with the official cloud off.
  tauri::async_runtime::spawn(async move {
    crate::sync::start_pipeline(app_handle).await;
  });

  Ok(())
}
