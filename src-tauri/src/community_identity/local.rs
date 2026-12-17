//! Signing in to this install's own team service and keeping its session.
//!
//! The official account always wins: every command here refuses while a Donut
//! account is signed in (`LOCAL_TEAM_NOT_CONFIGURED`), and official sign-in
//! never touches the sealed local session. All session mutations (login,
//! bootstrap, invite redemption, refresh rotation, logout) are serialized so a
//! rotating refresh token is never presented twice — the server revokes the
//! session on replay.
//!
//! Tokens are sealed by [`super::session`], never logged, never put in a URL
//! and never written into `app_settings.json`. The password is sent once to the
//! identity service and never stored anywhere.

use std::sync::LazyLock;
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

use super::session::{self, LocalIdentitySession};
use super::types::{
  auth_base, local_selected, LocalIdentityHealth, LocalIdentityStatus, LocalTeam, LocalUser,
};
use crate::settings_manager::{AppSettings, SettingsManager};

/// Sign-in hashes the password (Argon2), so it gets a generous answer window;
/// refresh and logout are ordinary requests.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(30);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(15);
const ME_TIMEOUT: Duration = Duration::from_secs(5);
const LOGOUT_TIMEOUT: Duration = Duration::from_secs(5);
const TEST_TIMEOUT: Duration = Duration::from_millis(2_500);
/// Refresh this long before the access token expires.
const REFRESH_MARGIN_SECS: i64 = 120;

/// Serializes every mutation of the sealed local session.
static SESSION_LOCK: LazyLock<tokio::sync::Mutex<()>> =
  LazyLock::new(|| tokio::sync::Mutex::new(()));

/// The business codes the identity service may answer. Anything else in a
/// response body is treated as an unknown shape and mapped by HTTP status.
const KNOWN_SERVER_CODES: &[&str] = &[
  "VALIDATION_ERROR",
  "AUTH_REQUIRED",
  "AUTH_INVALID_TOKEN",
  "AUTH_INVALID_CREDENTIALS",
  "AUTH_REFRESH_INVALID",
  "REFRESH_REPLAYED",
  "RATE_LIMITED",
  "EMAIL_TAKEN",
  "INVITE_INVALID",
  "ALREADY_BOOTSTRAPPED",
  "BOOTSTRAP_FORBIDDEN",
  "BOOTSTRAP_REQUIRES_TOKEN",
  "TEAM_ACCESS_FORBIDDEN",
  "TEAM_ACCESS_INVALID",
  "TEAM_MEMBER_NOT_FOUND",
  "MEMBER_NOT_FOUND",
  "TEAM_CONFLICT",
  "SERVICE_UNAVAILABLE",
  "TEAM_ROLE_READ_ONLY",
  "TEAM_ACTIVITY_INVALID",
  "TEAM_ACTIVITY_FORBIDDEN",
];

/// What the explicit local identity connection test answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalIdentityTest {
  pub configured: bool,
  pub logged_in: bool,
  pub reachable: bool,
  pub authorized: Option<bool>,
  pub checked_at: u64,
  pub ms: u64,
  /// Last failure as the `{"code":…}` envelope the UI translates.
  pub error: Option<String>,
}

fn bad_reply() -> String {
  crate::backend_error("LOCAL_TEAM_UNREACHABLE")
}

fn now_secs() -> u64 {
  crate::proxy_manager::now_secs()
}

fn settings_snapshot() -> Result<AppSettings, String> {
  SettingsManager::instance()
    .load_settings()
    .map_err(|error| crate::backend_error_with_detail("INTERNAL_ERROR", error))
}

/// The normalized base of the selected local identity plane, or the local
/// `LOCAL_TEAM_NOT_CONFIGURED` when the plane is off or dormant.
fn configured_base(settings: &AppSettings) -> Result<String, String> {
  let base =
    auth_base(settings).ok_or_else(|| crate::backend_error("LOCAL_TEAM_NOT_CONFIGURED"))?;
  if !local_selected(settings, crate::cloud_auth::CLOUD_AUTH.signed_in_now()) {
    return Err(crate::backend_error("LOCAL_TEAM_NOT_CONFIGURED"));
  }
  Ok(base)
}

fn matching_session(base: &str) -> Option<LocalIdentitySession> {
  session::load().filter(|session| session.base_url == base)
}

fn client(timeout: Duration) -> Result<reqwest::Client, String> {
  reqwest::Client::builder()
    .connect_timeout(CONNECT_TIMEOUT)
    .timeout(timeout)
    .build()
    .map_err(|_| crate::backend_error("LOCAL_TEAM_UNREACHABLE"))
}

fn envelope_code(error: &str) -> Option<String> {
  let value: Value = serde_json::from_str(error).ok()?;
  value
    .get("code")
    .and_then(Value::as_str)
    .filter(|code| !code.is_empty())
    .map(str::to_string)
}

/// The `{"code":…}` envelope for a non-2xx answer. A known server code is
/// kept as-is; an unknown code or an empty body falls back by HTTP status.
pub fn server_error_envelope(status: u16, body: &str, unauthorized_code: &str) -> String {
  let server = serde_json::from_str::<Value>(body)
    .ok()
    .and_then(|value| {
      value
        .get("code")
        .and_then(Value::as_str)
        .map(str::to_string)
    })
    .filter(|code| KNOWN_SERVER_CODES.contains(&code.as_str()));
  if let Some(code) = server {
    return crate::backend_error(&code);
  }
  let fallback = match status {
    400 => "VALIDATION_ERROR",
    401 => unauthorized_code,
    403 => "TEAM_ACCESS_FORBIDDEN",
    404 => "TEAM_MEMBER_NOT_FOUND",
    409 => "TEAM_CONFLICT",
    429 => "RATE_LIMITED",
    500..=599 => "SERVICE_UNAVAILABLE",
    _ => "LOCAL_TEAM_UNREACHABLE",
  };
  crate::backend_error(fallback)
}

fn refresh_rejected(code: &str) -> bool {
  matches!(
    code,
    "AUTH_REFRESH_INVALID" | "REFRESH_REPLAYED" | "AUTH_INVALID_TOKEN" | "TEAM_ACCESS_FORBIDDEN"
  )
}

/// Whether a refusal is about the access token itself, so rotating it once is
/// worth a retry. A wrong current password is not: it must be shown as-is.
fn access_refused(error: &str) -> bool {
  matches!(
    envelope_code(error).as_deref(),
    Some("AUTH_INVALID_TOKEN" | "AUTH_REQUIRED")
  )
}

/// Decode a JWT payload without verifying the signature. The access token is
/// checked by the server on every call; the client only reads `exp`, `tv` and
/// `sid` to schedule a refresh.
pub fn jwt_claims(token: &str) -> Option<Value> {
  let mut parts = token.split('.');
  let _header = parts.next()?;
  let payload = parts.next()?;
  parts.next()?;
  if parts.next().is_some() {
    return None;
  }
  use base64::{engine::general_purpose, Engine as _};
  let bytes = general_purpose::URL_SAFE_NO_PAD
    .decode(payload)
    .or_else(|_| general_purpose::STANDARD.decode(payload))
    .ok()?;
  serde_json::from_slice(&bytes).ok()
}

/// Whether the access token is close enough to expiry that it should be
/// rotated before use. No known expiry means no proactive refresh; a 401 will
/// force one instead.
pub fn session_needs_refresh(expires_at: Option<i64>, access_token: &str, now_secs: u64) -> bool {
  let expiry = expires_at.or_else(|| {
    jwt_claims(access_token).and_then(|claims| claims.get("exp").and_then(Value::as_i64))
  });
  expiry.is_some_and(|expiry| expiry <= (now_secs as i64).saturating_add(REFRESH_MARGIN_SECS))
}

fn field_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
  value
    .get(key)
    .and_then(Value::as_str)
    .filter(|text| !text.is_empty())
}

fn group_ids(value: Option<&Value>) -> Option<Vec<String>> {
  let items = value?.as_array()?;
  Some(
    items
      .iter()
      .filter_map(Value::as_str)
      .map(str::to_string)
      .collect(),
  )
}

/// The normalized local session an auth reply (login, bootstrap, invite
/// redemption or refresh) describes.
pub fn parse_auth_reply(
  base_url: &str,
  body: &str,
  now_secs: u64,
) -> Result<LocalIdentitySession, String> {
  let base_url = crate::sync::account_server::normalize_server_url(base_url)
    .ok_or_else(|| crate::backend_error("LOCAL_TEAM_NOT_CONFIGURED"))?;
  let value: Value = serde_json::from_str(body).map_err(|_| bad_reply())?;
  let access_token = field_str(&value, "accessToken")
    .ok_or_else(bad_reply)?
    .to_string();
  let refresh_token = field_str(&value, "refreshToken")
    .ok_or_else(bad_reply)?
    .to_string();
  let token_type = field_str(&value, "tokenType").map(str::to_string);
  let user = value
    .get("user")
    .filter(|user| user.is_object())
    .ok_or_else(bad_reply)?;
  let team = value
    .get("team")
    .filter(|team| team.is_object())
    .ok_or_else(bad_reply)?;
  let user_id = field_str(user, "id").ok_or_else(bad_reply)?.to_string();
  let team_id = field_str(team, "id").ok_or_else(bad_reply)?.to_string();
  let team_name = team
    .get("name")
    .and_then(Value::as_str)
    .unwrap_or_default()
    .to_string();
  let role = field_str(team, "role")
    .or_else(|| field_str(user, "role"))
    .unwrap_or("member")
    .to_string();
  let group_ids = group_ids(team.get("groupIds")).or_else(|| group_ids(user.get("groupIds")));

  let claims = jwt_claims(&access_token);
  let expires_at = value
    .get("expiresIn")
    .and_then(Value::as_i64)
    .filter(|secs| *secs > 0)
    .map(|secs| (now_secs as i64).saturating_add(secs))
    .or_else(|| {
      claims
        .as_ref()
        .and_then(|claims| claims.get("exp"))
        .and_then(Value::as_i64)
    });
  let session_id = claims
    .as_ref()
    .and_then(|claims| field_str(claims, "sid"))
    .or_else(|| field_str(&value, "sessionId"))
    .map(str::to_string);
  let token_version = claims
    .as_ref()
    .and_then(|claims| claims.get("tv"))
    .and_then(Value::as_u64);

  let user = LocalUser {
    user_id,
    email: user
      .get("email")
      .and_then(Value::as_str)
      .unwrap_or_default()
      .to_string(),
    name: user.get("name").and_then(Value::as_str).map(str::to_string),
    team_id: team_id.clone(),
    team_name: team_name.clone(),
    team_role: role.clone(),
    group_ids: group_ids.clone(),
    is_owner: role == "owner",
  };
  let team = LocalTeam {
    id: team_id,
    name: team_name,
    owner_id: team
      .get("ownerId")
      .and_then(Value::as_str)
      .unwrap_or_default()
      .to_string(),
    role: Some(role),
    group_ids,
    member_count: team.get("memberCount").and_then(Value::as_u64),
  };
  let session = LocalIdentitySession {
    base_url,
    access_token,
    refresh_token,
    token_type,
    expires_at,
    session_id,
    token_version,
    logged_in_at: now_secs,
    user,
    team,
  };
  if !session.is_complete() {
    return Err(bad_reply());
  }
  Ok(session)
}

/// The user and team `/v1/auth/me` describes. The role and group access live
/// on `user` here (the auth reply carries them on `team`).
pub fn parse_me_reply(body: &str) -> Result<(LocalUser, LocalTeam), String> {
  let value: Value = serde_json::from_str(body).map_err(|_| bad_reply())?;
  let user = value
    .get("user")
    .filter(|user| user.is_object())
    .ok_or_else(bad_reply)?;
  let team = value
    .get("team")
    .filter(|team| team.is_object())
    .ok_or_else(bad_reply)?;
  let user_id = field_str(user, "id").ok_or_else(bad_reply)?.to_string();
  let team_id = field_str(team, "id")
    .or_else(|| field_str(user, "teamId"))
    .ok_or_else(bad_reply)?
    .to_string();
  let team_name = team
    .get("name")
    .and_then(Value::as_str)
    .unwrap_or_default()
    .to_string();
  let role = field_str(user, "role").unwrap_or("member").to_string();
  let group_ids = group_ids(user.get("groupIds"));
  let local_user = LocalUser {
    user_id,
    email: user
      .get("email")
      .and_then(Value::as_str)
      .unwrap_or_default()
      .to_string(),
    name: user.get("name").and_then(Value::as_str).map(str::to_string),
    team_id: team_id.clone(),
    team_name: team_name.clone(),
    team_role: role.clone(),
    group_ids: group_ids.clone(),
    is_owner: role == "owner",
  };
  let local_team = LocalTeam {
    id: team_id,
    name: team_name,
    owner_id: team
      .get("ownerId")
      .and_then(Value::as_str)
      .unwrap_or_default()
      .to_string(),
    role: Some(role),
    group_ids,
    member_count: team.get("memberCount").and_then(Value::as_u64),
  };
  Ok((local_user, local_team))
}

/// The status of the local identity plane from its inputs, without I/O.
pub fn status_from(
  settings: &AppSettings,
  official_signed_in: bool,
  session: Option<&LocalIdentitySession>,
  health: Option<LocalIdentityHealth>,
) -> LocalIdentityStatus {
  let base = auth_base(settings);
  let selected = local_selected(settings, official_signed_in);
  let matching = session.filter(|session| Some(&session.base_url) == base.as_ref());
  let logged_in = selected && matching.is_some();
  LocalIdentityStatus {
    configured: base.is_some(),
    base_url: base,
    logged_in,
    user: if logged_in {
      matching.map(|session| session.user.clone())
    } else {
      None
    },
    expires_at: if logged_in {
      matching.and_then(|session| session.expires_at)
    } else {
      None
    },
    health,
  }
}

/// The status the account dialog reads. Reads the filesystem and the cached
/// health answer, never the network.
pub async fn identity_status() -> Result<LocalIdentityStatus, String> {
  let settings = settings_snapshot()?;
  let official_signed_in = crate::cloud_auth::CLOUD_AUTH.get_user().await.is_some();
  let base = auth_base(&settings);
  let session = session::load();
  let health = base.as_deref().and_then(super::health_for);
  Ok(status_from(
    &settings,
    official_signed_in,
    session.as_ref(),
    health,
  ))
}

async fn post_json(
  base: &str,
  path: &str,
  body: &Value,
  timeout: Duration,
  unauthorized_code: &str,
) -> Result<String, String> {
  let client = client(timeout)?;
  let response = client
    .post(format!("{base}{path}"))
    .json(body)
    .send()
    .await
    .map_err(|_| crate::backend_error("LOCAL_TEAM_UNREACHABLE"))?;
  let status = response.status().as_u16();
  let text = response
    .text()
    .await
    .map_err(|_| crate::backend_error("LOCAL_TEAM_UNREACHABLE"))?;
  if (200..300).contains(&status) {
    Ok(text)
  } else {
    Err(server_error_envelope(status, &text, unauthorized_code))
  }
}

/// Change the signed-in account's password. The service hashes it (Argon2), so
/// it gets the sign-in window; success is an empty 204.
async fn post_password(base: &str, access_token: &str, body: &Value) -> Result<(), String> {
  let client = client(LOGIN_TIMEOUT)?;
  let response = client
    .post(format!("{base}/v1/auth/password"))
    .bearer_auth(access_token)
    .json(body)
    .send()
    .await
    .map_err(|_| crate::backend_error("LOCAL_TEAM_UNREACHABLE"))?;
  let status = response.status().as_u16();
  let text = response.text().await.unwrap_or_default();
  if (200..300).contains(&status) {
    Ok(())
  } else {
    Err(server_error_envelope(status, &text, "AUTH_INVALID_TOKEN"))
  }
}

async fn fetch_me(base: &str, access_token: &str) -> Result<(LocalUser, LocalTeam), String> {
  let client = client(ME_TIMEOUT)?;
  let response = client
    .get(format!("{base}/v1/auth/me"))
    .bearer_auth(access_token)
    .send()
    .await
    .map_err(|_| crate::backend_error("LOCAL_TEAM_UNREACHABLE"))?;
  let status = response.status().as_u16();
  let text = response.text().await.unwrap_or_default();
  if (200..300).contains(&status) {
    parse_me_reply(&text)
  } else {
    Err(server_error_envelope(status, &text, "AUTH_INVALID_TOKEN"))
  }
}

/// Best-effort profile enrichment. A failed `/v1/auth/me` keeps the fields
/// the auth reply already carried; it never fails a signed-in session.
async fn enrich_with_me(session: &mut LocalIdentitySession, base: &str) {
  match fetch_me(base, &session.access_token).await {
    Ok((user, team)) => {
      session.user = user;
      session.team = team;
    }
    Err(error) => {
      log::warn!(
        "Local identity profile refresh failed code={}",
        envelope_code(&error).unwrap_or_else(|| "UNKNOWN".to_string())
      );
    }
  }
}

fn observe_session(session: Option<&LocalIdentitySession>) {
  if crate::cloud_auth::CLOUD_AUTH.signed_in_now() {
    return;
  }
  let user = session.map(|session| &session.user);
  crate::team_roles::observe_local(user);
  crate::team_activity::observe_local(user);
}

fn announce_session(session: Option<&LocalIdentitySession>) {
  observe_session(session);
  super::notify_changed();
  crate::local_capabilities::notify_changed();
}

async fn establish_session(base: &str, reply: &str) -> Result<LocalIdentitySession, String> {
  let mut session = parse_auth_reply(base, reply, now_secs())?;
  enrich_with_me(&mut session, base).await;
  session::save(&session)?;
  let health = LocalIdentityHealth {
    checked_at: now_secs(),
    reachable: true,
    authorized: Some(true),
    last_error: None,
  };
  super::record_health(base, health);
  announce_session(Some(&session));
  Ok(session)
}

fn optional_text(value: Option<&str>) -> Option<&str> {
  value.map(str::trim).filter(|value| !value.is_empty())
}

fn login_body(email: &str, password: &str, device_name: Option<&str>) -> Value {
  let mut body = json!({ "email": email.trim(), "password": password });
  if let Some(device_name) = optional_text(device_name) {
    body["deviceName"] = json!(device_name);
  }
  body
}

fn change_password_body(current_password: &str, new_password: &str) -> Value {
  // Passwords are taken verbatim: trimming would silently change what the
  // person typed.
  json!({ "currentPassword": current_password, "newPassword": new_password })
}

fn bootstrap_body(
  email: &str,
  password: &str,
  name: Option<&str>,
  team_name: Option<&str>,
  setup_token: Option<&str>,
  device_name: Option<&str>,
) -> Value {
  let mut body = json!({ "email": email.trim(), "password": password });
  if let Some(name) = optional_text(name) {
    body["name"] = json!(name);
  }
  if let Some(team_name) = optional_text(team_name) {
    body["teamName"] = json!(team_name);
  }
  if let Some(setup_token) = optional_text(setup_token) {
    body["setupToken"] = json!(setup_token);
  }
  if let Some(device_name) = optional_text(device_name) {
    body["deviceName"] = json!(device_name);
  }
  body
}

fn accept_invite_body(
  invite_token: &str,
  email: &str,
  password: &str,
  name: Option<&str>,
  device_name: Option<&str>,
) -> Value {
  let mut body = json!({
    "inviteToken": invite_token.trim(),
    "email": email.trim(),
    "password": password,
  });
  if let Some(name) = optional_text(name) {
    body["name"] = json!(name);
  }
  if let Some(device_name) = optional_text(device_name) {
    body["deviceName"] = json!(device_name);
  }
  body
}

/// Refresh the stored session. The caller holds [`SESSION_LOCK`].
async fn refresh_session_locked() -> Result<LocalIdentitySession, String> {
  let settings = settings_snapshot()?;
  let base = configured_base(&settings)?;
  let Some(session) = matching_session(&base) else {
    return Err(crate::backend_error("LOCAL_TEAM_NOT_LOGGED_IN"));
  };
  let body = json!({ "refreshToken": session.refresh_token });
  match post_json(
    &base,
    "/v1/auth/refresh",
    &body,
    REFRESH_TIMEOUT,
    "AUTH_REFRESH_INVALID",
  )
  .await
  {
    Ok(text) => {
      let mut next = parse_auth_reply(&base, &text, now_secs())?;
      enrich_with_me(&mut next, &base).await;
      session::save(&next)?;
      let health = LocalIdentityHealth {
        checked_at: now_secs(),
        reachable: true,
        authorized: Some(true),
        last_error: None,
      };
      super::record_health(&base, health);
      announce_session(Some(&next));
      log::info!(
        "Local identity session refreshed user_id={}",
        next.user.user_id
      );
      Ok(next)
    }
    Err(error) => {
      let code = envelope_code(&error).unwrap_or_default();
      if refresh_rejected(&code) {
        if let Err(clear_error) = session::clear() {
          log::warn!(
            "Local identity session clear failed code={}",
            envelope_code(&clear_error).unwrap_or_else(|| "UNKNOWN".to_string())
          );
        }
        super::clear_health();
        observe_session(None);
        super::notify_expired();
        crate::local_capabilities::notify_changed();
        log::warn!("Local identity session rejected code={code}");
      }
      Err(error)
    }
  }
}

/// Force a refresh rotation and return the new session. Used by the explicit
/// refresh command and by callers retrying a 401 once.
pub async fn refresh_session() -> Result<LocalIdentitySession, String> {
  let _guard = SESSION_LOCK.lock().await;
  refresh_session_locked().await
}

/// The current access token for the selected local identity session,
/// refreshing first when it is close to expiry. Not logged in (or the plane
/// not selected) answers `LOCAL_TEAM_NOT_LOGGED_IN` / `LOCAL_TEAM_NOT_CONFIGURED`.
pub async fn current_access_token() -> Result<String, String> {
  let _guard = SESSION_LOCK.lock().await;
  let settings = settings_snapshot()?;
  let base = configured_base(&settings)?;
  let Some(session) = matching_session(&base) else {
    return Err(crate::backend_error("LOCAL_TEAM_NOT_LOGGED_IN"));
  };
  if session_needs_refresh(session.expires_at, &session.access_token, now_secs()) {
    let refreshed = refresh_session_locked().await?;
    return Ok(refreshed.access_token);
  }
  Ok(session.access_token)
}

async fn post_logout(base: &str, access_token: &str) -> Option<u16> {
  let client = client(LOGOUT_TIMEOUT).ok()?;
  let response = client
    .post(format!("{base}/v1/auth/logout"))
    .bearer_auth(access_token)
    .send()
    .await
    .ok()?;
  let status = response.status().as_u16();
  let _ = response.bytes().await;
  Some(status)
}

async fn refresh_access_token_only(base: &str, refresh_token: &str) -> Option<String> {
  let body = json!({ "refreshToken": refresh_token });
  let text = post_json(
    base,
    "/v1/auth/refresh",
    &body,
    LOGOUT_TIMEOUT,
    "AUTH_REFRESH_INVALID",
  )
  .await
  .ok()?;
  let value: Value = serde_json::from_str(&text).ok()?;
  field_str(&value, "accessToken").map(str::to_string)
}

/// Best-effort server-side logout. The local session is cleared regardless of
/// what this returns. An expired access token is rotated once so the session
/// can still be revoked.
async fn best_effort_logout(base: &str, session: &LocalIdentitySession) {
  match post_logout(base, &session.access_token).await {
    Some(status) if (200..300).contains(&status) => {}
    Some(401) => {
      if let Some(access) = refresh_access_token_only(base, &session.refresh_token).await {
        let _ = post_logout(base, &access).await;
      }
    }
    _ => {}
  }
}

/// The local identity status, shared by the account and sync dialogs.
#[tauri::command]
pub async fn local_identity_status() -> Result<LocalIdentityStatus, String> {
  identity_status().await
}

/// Sign in with email and password.
#[tauri::command]
pub async fn local_identity_login(
  app_handle: tauri::AppHandle,
  email: String,
  password: String,
  device_name: Option<String>,
) -> Result<LocalIdentityStatus, String> {
  let _guard = SESSION_LOCK.lock().await;
  let settings = settings_snapshot()?;
  let base = configured_base(&settings)?;
  let body = login_body(&email, &password, device_name.as_deref());
  let reply = post_json(
    &base,
    "/v1/auth/login",
    &body,
    LOGIN_TIMEOUT,
    "AUTH_INVALID_CREDENTIALS",
  )
  .await?;
  let session = establish_session(&base, &reply).await?;
  log::info!(
    "Local identity signed in user_id={} team_id={} role={}",
    session.user.user_id,
    session.user.team_id,
    session.user.team_role
  );
  super::restart_sync_for_identity(&app_handle);
  drop(_guard);
  identity_status().await
}

/// Create the first owner and team on a fresh identity service.
#[tauri::command]
pub async fn local_identity_bootstrap(
  app_handle: tauri::AppHandle,
  email: String,
  password: String,
  name: Option<String>,
  team_name: Option<String>,
  setup_token: Option<String>,
  device_name: Option<String>,
) -> Result<LocalIdentityStatus, String> {
  let _guard = SESSION_LOCK.lock().await;
  let settings = settings_snapshot()?;
  let base = configured_base(&settings)?;
  let body = bootstrap_body(
    &email,
    &password,
    name.as_deref(),
    team_name.as_deref(),
    setup_token.as_deref(),
    device_name.as_deref(),
  );
  let reply = post_json(
    &base,
    "/v1/auth/bootstrap",
    &body,
    LOGIN_TIMEOUT,
    "AUTH_INVALID_CREDENTIALS",
  )
  .await?;
  let session = establish_session(&base, &reply).await?;
  log::info!(
    "Local identity bootstrapped user_id={} team_id={} role={}",
    session.user.user_id,
    session.user.team_id,
    session.user.team_role
  );
  super::restart_sync_for_identity(&app_handle);
  drop(_guard);
  identity_status().await
}

/// Redeem a team invite: creates the member account and signs it in.
#[tauri::command]
pub async fn local_identity_accept_invite(
  app_handle: tauri::AppHandle,
  invite_token: String,
  email: String,
  password: String,
  name: Option<String>,
  device_name: Option<String>,
) -> Result<LocalIdentityStatus, String> {
  let _guard = SESSION_LOCK.lock().await;
  let settings = settings_snapshot()?;
  let base = configured_base(&settings)?;
  let body = accept_invite_body(
    &invite_token,
    &email,
    &password,
    name.as_deref(),
    device_name.as_deref(),
  );
  let reply = post_json(
    &base,
    "/v1/auth/register",
    &body,
    LOGIN_TIMEOUT,
    "AUTH_INVALID_CREDENTIALS",
  )
  .await?;
  let session = establish_session(&base, &reply).await?;
  log::info!(
    "Local identity invite accepted user_id={} team_id={} role={}",
    session.user.user_id,
    session.user.team_id,
    session.user.team_role
  );
  super::restart_sync_for_identity(&app_handle);
  drop(_guard);
  identity_status().await
}

/// Rotate the session tokens now.
#[tauri::command]
pub async fn local_identity_refresh() -> Result<LocalIdentityStatus, String> {
  let guard = SESSION_LOCK.lock().await;
  refresh_session_locked().await?;
  drop(guard);
  identity_status().await
}

/// Change the signed-in account's password. The service revokes every session
/// of the account and bumps its token version, so this device signs straight
/// back in with the new password; if that sign-in fails the stale session is
/// cleared and the error is returned.
#[tauri::command]
pub async fn local_identity_change_password(
  app_handle: tauri::AppHandle,
  current_password: String,
  new_password: String,
) -> Result<LocalIdentityStatus, String> {
  let guard = SESSION_LOCK.lock().await;
  let settings = settings_snapshot()?;
  let base = configured_base(&settings)?;
  let Some(session) = matching_session(&base) else {
    return Err(crate::backend_error("LOCAL_TEAM_NOT_LOGGED_IN"));
  };
  let body = change_password_body(&current_password, &new_password);
  if let Err(error) = post_password(&base, &session.access_token, &body).await {
    if !access_refused(&error) {
      return Err(error);
    }
    let refreshed = refresh_session_locked().await?;
    post_password(&base, &refreshed.access_token, &body).await?;
  }
  let email = session.user.email.clone();
  let login = login_body(&email, &new_password, None);
  let reestablished = match post_json(
    &base,
    "/v1/auth/login",
    &login,
    LOGIN_TIMEOUT,
    "AUTH_INVALID_CREDENTIALS",
  )
  .await
  {
    Ok(reply) => establish_session(&base, &reply).await,
    Err(error) => Err(error),
  };
  match reestablished {
    Ok(next) => {
      log::info!(
        "Local identity password changed user_id={}",
        next.user.user_id
      );
      super::restart_sync_for_identity(&app_handle);
      drop(guard);
      identity_status().await
    }
    Err(error) => {
      // The password did change, so the old session is dead on the service.
      let cleared = session::clear();
      super::clear_health();
      observe_session(None);
      super::notify_expired();
      crate::local_capabilities::notify_changed();
      super::restart_sync_for_identity(&app_handle);
      drop(guard);
      if let Err(clear_error) = cleared {
        log::warn!(
          "Local identity session clear failed code={}",
          envelope_code(&clear_error).unwrap_or_else(|| "UNKNOWN".to_string())
        );
      }
      Err(error)
    }
  }
}

/// Sign out and forget the sealed local session. The server-side revoke is
/// best-effort; the local session is always cleared.
#[tauri::command]
pub async fn local_identity_logout(
  app_handle: tauri::AppHandle,
) -> Result<LocalIdentityStatus, String> {
  let guard = SESSION_LOCK.lock().await;
  if let Ok(settings) = settings_snapshot() {
    if let Some(base) = auth_base(&settings) {
      if let Some(session) = matching_session(&base) {
        best_effort_logout(&base, &session).await;
      }
    }
  }
  let cleared = session::clear();
  super::clear_health();
  observe_session(None);
  super::notify_changed();
  crate::local_capabilities::notify_changed();
  super::restart_sync_for_identity(&app_handle);
  drop(guard);
  cleared?;
  identity_status().await
}

/// Probe the configured identity service once and answer a receipt.
#[tauri::command]
pub async fn local_identity_test() -> Result<LocalIdentityTest, String> {
  let settings = settings_snapshot()?;
  let checked_at = now_secs();
  let base = auth_base(&settings)
    .filter(|_| local_selected(&settings, crate::cloud_auth::CLOUD_AUTH.signed_in_now()));
  let Some(base) = base else {
    return Ok(LocalIdentityTest {
      configured: false,
      logged_in: false,
      reachable: false,
      authorized: None,
      checked_at,
      ms: 0,
      error: Some(crate::backend_error("LOCAL_TEAM_NOT_CONFIGURED")),
    });
  };
  let initial = matching_session(&base);
  // An access token near expiry is rotated before the probe: `/v1/auth/me`
  // would refuse it and the test would report a sign-out that is not real.
  // A bearer the service still refuses after that (or one that was fresh)
  // keeps its explicit `authorized: false` answer.
  let token = if initial.is_some() {
    match super::current_access_token().await {
      Ok(token) => Some(token),
      Err(_) => matching_session(&base).map(|session| session.access_token),
    }
  } else {
    None
  };
  let session = matching_session(&base);
  let started = std::time::Instant::now();
  let health = tokio::time::timeout(TEST_TIMEOUT, super::probe_once(&base, token.as_deref()))
    .await
    .unwrap_or_else(|_| LocalIdentityHealth {
      checked_at,
      reachable: false,
      authorized: None,
      last_error: Some(crate::backend_error("LOCAL_TEAM_UNREACHABLE")),
    });
  super::record_health(&base, health.clone());
  crate::local_capabilities::notify_changed();
  let error = if health.reachable && health.authorized != Some(false) {
    None
  } else {
    Some(
      health
        .last_error
        .clone()
        .unwrap_or_else(|| crate::backend_error("LOCAL_TEAM_UNREACHABLE")),
    )
  };
  Ok(LocalIdentityTest {
    configured: true,
    logged_in: session.is_some(),
    reachable: health.reachable,
    authorized: health.authorized,
    checked_at: health.checked_at,
    ms: started.elapsed().as_millis() as u64,
    error,
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn token(claims: Value) -> String {
    use base64::{engine::general_purpose, Engine as _};
    let header = general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"EdDSA"}"#);
    let payload = general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
    format!("{header}.{payload}.sig")
  }

  fn auth_reply(access: &str, refresh: &str, expires_in: Option<i64>) -> Value {
    let mut reply = json!({
      "accessToken": access,
      "refreshToken": refresh,
      "tokenType": "Bearer",
      "user": { "id": "u1", "email": "owner@example.com", "name": "Owner" },
      "team": {
        "id": "t1",
        "name": "Local Team",
        "ownerId": "u1",
        "role": "owner",
        "groupIds": ["g1"]
      }
    });
    if let Some(seconds) = expires_in {
      reply["expiresIn"] = json!(seconds);
    }
    reply
  }

  fn settings(community_mode: bool, team_local: bool, auth_url: Option<&str>) -> AppSettings {
    AppSettings {
      community_mode,
      community_services: crate::settings_manager::CommunityServices {
        team_local,
        auth_url: auth_url.map(str::to_string),
        ..Default::default()
      },
      ..Default::default()
    }
  }

  fn session_at(base: &str) -> LocalIdentitySession {
    LocalIdentitySession {
      base_url: base.to_string(),
      access_token: "access".to_string(),
      refresh_token: "refresh".to_string(),
      token_type: Some("Bearer".to_string()),
      expires_at: Some(1_800_000_000),
      session_id: Some("sid".to_string()),
      token_version: Some(0),
      logged_in_at: 1,
      user: LocalUser {
        user_id: "u1".to_string(),
        email: "owner@example.com".to_string(),
        name: Some("Owner".to_string()),
        team_id: "t1".to_string(),
        team_name: "Local Team".to_string(),
        team_role: "owner".to_string(),
        group_ids: Some(vec!["g1".to_string()]),
        is_owner: true,
      },
      team: LocalTeam {
        id: "t1".to_string(),
        name: "Local Team".to_string(),
        owner_id: "u1".to_string(),
        role: Some("owner".to_string()),
        group_ids: Some(vec!["g1".to_string()]),
        member_count: Some(2),
      },
    }
  }

  #[test]
  fn a_login_reply_becomes_a_session_with_the_jwt_claims() {
    let access = token(json!({ "exp": 1_600, "tv": 3, "sid": "sid-1" }));
    let reply = auth_reply(&access, "rt_1", Some(600)).to_string();
    let session = parse_auth_reply("http://sync.lan:8080/", &reply, 1_000).unwrap();
    assert_eq!(session.base_url, "http://sync.lan:8080");
    assert_eq!(session.access_token, access);
    assert_eq!(session.refresh_token, "rt_1");
    assert_eq!(session.token_type.as_deref(), Some("Bearer"));
    assert_eq!(session.expires_at, Some(1_600));
    assert_eq!(session.session_id.as_deref(), Some("sid-1"));
    assert_eq!(session.token_version, Some(3));
    assert_eq!(session.logged_in_at, 1_000);
    assert_eq!(session.user.user_id, "u1");
    assert_eq!(session.user.team_id, "t1");
    assert_eq!(session.user.team_name, "Local Team");
    assert_eq!(session.user.team_role, "owner");
    assert!(session.user.is_owner);
    assert_eq!(session.user.group_ids, Some(vec!["g1".to_string()]));
    assert_eq!(session.team.owner_id, "u1");
    assert_eq!(session.team.member_count, None);
    assert!(session.is_complete());
  }

  #[test]
  fn a_missing_expires_in_falls_back_to_the_jwt_exp() {
    let access = token(json!({ "exp": 9_999, "tv": 0, "sid": "s" }));
    let reply = auth_reply(&access, "rt", None).to_string();
    let session = parse_auth_reply("http://sync.lan:8080", &reply, 1).unwrap();
    assert_eq!(session.expires_at, Some(9_999));
    let opaque = auth_reply("opaque-access", "rt", None).to_string();
    let session = parse_auth_reply("http://sync.lan:8080", &opaque, 1).unwrap();
    assert_eq!(session.expires_at, None);
    assert_eq!(session.session_id, None);
    assert_eq!(session.token_version, None);
  }

  #[test]
  fn an_auth_reply_without_tokens_or_ids_is_refused() {
    let access = token(json!({ "exp": 1, "tv": 0, "sid": "s" }));
    let mut missing_refresh = auth_reply(&access, "rt", Some(60));
    missing_refresh["refreshToken"] = json!("");
    assert_eq!(
      parse_auth_reply("http://sync.lan:8080", &missing_refresh.to_string(), 1),
      Err(bad_reply())
    );
    let mut missing_team = auth_reply(&access, "rt", Some(60));
    missing_team["team"]["id"] = json!("");
    assert_eq!(
      parse_auth_reply("http://sync.lan:8080", &missing_team.to_string(), 1),
      Err(bad_reply())
    );
    assert_eq!(
      parse_auth_reply("http://sync.lan:8080", "not json", 1),
      Err(bad_reply())
    );
    assert_eq!(
      parse_auth_reply("not a url", "{}", 1),
      Err(crate::backend_error("LOCAL_TEAM_NOT_CONFIGURED"))
    );
  }

  #[test]
  fn a_me_reply_carries_the_role_on_the_user_and_the_count_on_the_team() {
    let body = json!({
      "user": {
        "id": "u2",
        "email": "member@example.com",
        "name": null,
        "teamId": "t1",
        "role": "launcher",
        "groupIds": null
      },
      "team": { "id": "t1", "name": "Local Team", "ownerId": "u1", "memberCount": 4 }
    })
    .to_string();
    let (user, team) = parse_me_reply(&body).unwrap();
    assert_eq!(user.user_id, "u2");
    assert_eq!(user.team_id, "t1");
    assert_eq!(user.team_role, "launcher");
    assert!(!user.is_owner);
    assert_eq!(user.group_ids, None);
    assert_eq!(team.member_count, Some(4));
    assert_eq!(team.owner_id, "u1");
    assert_eq!(team.role.as_deref(), Some("launcher"));
    assert_eq!(parse_me_reply("{}"), Err(bad_reply()));
  }

  #[test]
  fn server_errors_keep_known_codes_and_fall_back_by_status() {
    let inv = crate::backend_error("INVITE_INVALID");
    assert_eq!(
      server_error_envelope(
        400,
        r#"{"code":"INVITE_INVALID","message":"no"}"#,
        "AUTH_INVALID_CREDENTIALS"
      ),
      inv
    );
    assert_eq!(
      server_error_envelope(
        400,
        r#"{"code":"SOMETHING_ELSE"}"#,
        "AUTH_INVALID_CREDENTIALS"
      ),
      crate::backend_error("VALIDATION_ERROR")
    );
    assert_eq!(
      server_error_envelope(401, "", "AUTH_INVALID_CREDENTIALS"),
      crate::backend_error("AUTH_INVALID_CREDENTIALS")
    );
    assert_eq!(
      server_error_envelope(401, "{}", "AUTH_REFRESH_INVALID"),
      crate::backend_error("AUTH_REFRESH_INVALID")
    );
    assert_eq!(
      server_error_envelope(403, "", "AUTH_INVALID_CREDENTIALS"),
      crate::backend_error("TEAM_ACCESS_FORBIDDEN")
    );
    assert_eq!(
      server_error_envelope(409, "not json", "AUTH_INVALID_CREDENTIALS"),
      crate::backend_error("TEAM_CONFLICT")
    );
    assert_eq!(
      server_error_envelope(429, "", "AUTH_INVALID_CREDENTIALS"),
      crate::backend_error("RATE_LIMITED")
    );
    assert_eq!(
      server_error_envelope(503, "", "AUTH_INVALID_CREDENTIALS"),
      crate::backend_error("SERVICE_UNAVAILABLE")
    );
    assert_eq!(
      server_error_envelope(500, "", "AUTH_INVALID_CREDENTIALS"),
      crate::backend_error("SERVICE_UNAVAILABLE")
    );
    assert_eq!(
      server_error_envelope(418, "", "AUTH_INVALID_CREDENTIALS"),
      crate::backend_error("LOCAL_TEAM_UNREACHABLE")
    );
  }

  #[test]
  fn a_session_is_refreshed_shortly_before_it_expires() {
    assert!(session_needs_refresh(Some(1_100), "opaque", 1_000));
    assert!(!session_needs_refresh(Some(1_200), "opaque", 1_000));
    let access = token(json!({ "exp": 1_050 }));
    assert!(session_needs_refresh(None, &access, 1_000));
    assert!(!session_needs_refresh(None, "opaque", 1_000));
  }

  #[test]
  fn the_status_only_claims_a_login_when_the_local_plane_is_selected() {
    let configured = settings(true, true, Some("http://sync.lan:8080"));
    let session = session_at("http://sync.lan:8080");
    let logged_in = status_from(&configured, false, Some(&session), None);
    assert!(logged_in.configured);
    assert_eq!(logged_in.base_url.as_deref(), Some("http://sync.lan:8080"));
    assert!(logged_in.logged_in);
    assert_eq!(logged_in.user.as_ref().unwrap().user_id, "u1");
    assert_eq!(logged_in.expires_at, Some(1_800_000_000));

    let dormant = status_from(&configured, true, Some(&session), None);
    assert!(dormant.configured);
    assert!(!dormant.logged_in);
    assert!(dormant.user.is_none());
    assert!(dormant.expires_at.is_none());

    let other = session_at("http://other.lan:8080");
    assert!(!status_from(&configured, false, Some(&other), None).logged_in);

    let unselected = settings(true, false, Some("http://sync.lan:8080"));
    assert!(!status_from(&unselected, false, Some(&session), None).logged_in);

    let unconfigured = settings(true, true, None);
    let status = status_from(&unconfigured, false, Some(&session), None);
    assert!(!status.configured);
    assert!(!status.logged_in);
  }

  #[test]
  fn auth_bodies_only_carry_present_optional_fields() {
    assert_eq!(
      login_body(" owner@example.com ", "pw", Some("  ")),
      json!({ "email": "owner@example.com", "password": "pw" })
    );
    assert_eq!(
      login_body("owner@example.com", "pw", Some(" desk ")),
      json!({ "email": "owner@example.com", "password": "pw", "deviceName": "desk" })
    );
    assert_eq!(
      bootstrap_body(
        "owner@example.com",
        "pw",
        Some("Owner"),
        Some("Team"),
        Some("setup"),
        None
      ),
      json!({
        "email": "owner@example.com",
        "password": "pw",
        "name": "Owner",
        "teamName": "Team",
        "setupToken": "setup"
      })
    );
    assert_eq!(
      accept_invite_body(" tok ", "member@example.com", "pw", None, Some("laptop")),
      json!({
        "inviteToken": "tok",
        "email": "member@example.com",
        "password": "pw",
        "deviceName": "laptop"
      })
    );
  }

  #[test]
  fn a_password_change_keeps_both_passwords_exactly_as_typed() {
    assert_eq!(
      change_password_body(" old pw ", " new pw "),
      json!({ "currentPassword": " old pw ", "newPassword": " new pw " })
    );
  }

  #[test]
  fn only_an_access_token_refusal_earns_a_refresh_and_retry() {
    assert!(access_refused(&crate::backend_error("AUTH_INVALID_TOKEN")));
    assert!(access_refused(&crate::backend_error("AUTH_REQUIRED")));
    assert!(!access_refused(&crate::backend_error(
      "AUTH_INVALID_CREDENTIALS"
    )));
    assert!(!access_refused(&crate::backend_error("VALIDATION_ERROR")));
    assert!(!access_refused(&crate::backend_error(
      "LOCAL_TEAM_UNREACHABLE"
    )));
    assert!(!access_refused("plain text"));
  }

  fn me_answer() -> Value {
    json!({
      "user": {
        "id": "u1",
        "email": "owner@example.com",
        "name": "Owner",
        "teamId": "t1",
        "role": "owner",
        "groupIds": null
      },
      "team": { "id": "t1", "name": "Local Team", "ownerId": "u1", "memberCount": 1 }
    })
  }

  #[tokio::test]
  #[serial_test::serial]
  async fn the_connection_test_rotates_an_expiring_bearer_before_probing() {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    let server = MockServer::start().await;
    let fresh = token(json!({ "exp": 4_000_000_000u64, "tv": 1, "sid": "sid-2" }));
    let expired = token(json!({ "exp": 1, "tv": 1, "sid": "sid-1" }));
    Mock::given(method("POST"))
      .and(path("/v1/auth/refresh"))
      .respond_with(
        ResponseTemplate::new(200)
          .set_body_string(auth_reply(&fresh, "rt_2", Some(3600)).to_string()),
      )
      .expect(1)
      .mount(&server)
      .await;
    Mock::given(method("GET"))
      .and(path("/v1/auth/me"))
      .and(header("authorization", format!("Bearer {fresh}").as_str()))
      .respond_with(ResponseTemplate::new(200).set_body_json(me_answer()))
      // Once for the refresh's profile enrichment and once for the probe.
      .expect(2)
      .mount(&server)
      .await;

    SettingsManager::instance()
      .save_settings(&settings(true, true, Some(&server.uri())))
      .unwrap();
    let mut stored = session_at(&server.uri());
    stored.access_token = expired;
    stored.refresh_token = "rt_1".to_string();
    stored.expires_at = Some(1);
    session::save(&stored).unwrap();

    let receipt = local_identity_test().await.unwrap();
    assert!(receipt.logged_in);
    assert!(receipt.reachable);
    assert_eq!(receipt.authorized, Some(true));
    assert_eq!(receipt.error, None);
    let refreshed = session::load().unwrap();
    assert_eq!(refreshed.access_token, fresh);
    assert_eq!(refreshed.refresh_token, "rt_2");
  }

  #[tokio::test]
  #[serial_test::serial]
  async fn a_refused_fresh_bearer_stays_unauthorized_without_a_refresh() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    let server = MockServer::start().await;
    let fresh = token(json!({ "exp": 4_000_000_000u64, "tv": 1, "sid": "sid-1" }));
    Mock::given(method("GET"))
      .and(path("/v1/auth/me"))
      .respond_with(
        ResponseTemplate::new(401).set_body_json(json!({ "code": "AUTH_INVALID_TOKEN" })),
      )
      .expect(1)
      .mount(&server)
      .await;

    SettingsManager::instance()
      .save_settings(&settings(true, true, Some(&server.uri())))
      .unwrap();
    let mut stored = session_at(&server.uri());
    stored.access_token = fresh;
    stored.refresh_token = "rt_1".to_string();
    stored.expires_at = Some(4_000_000_000);
    session::save(&stored).unwrap();

    let receipt = local_identity_test().await.unwrap();
    assert!(receipt.logged_in);
    assert!(receipt.reachable);
    assert_eq!(receipt.authorized, Some(false));
    assert!(receipt
      .error
      .as_deref()
      .is_some_and(|error| error.contains("LOCAL_TEAM_NOT_LOGGED_IN")));
    let calls = server
      .received_requests()
      .await
      .unwrap()
      .into_iter()
      .filter(|request| request.url.path() == "/v1/auth/refresh")
      .count();
    assert_eq!(
      calls, 0,
      "a refused fresh bearer is not retried with a refresh"
    );
  }
}
