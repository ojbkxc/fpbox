//! The server's own identity: accounts, sessions and the single team.
//!
//! Enabled by `SYNC_AUTH_MODE=local`. Nothing here talks to Donut's API: the
//! access tokens are RS256 JWTs this server signs, the passwords are Argon2
//! hashes, and every record lives in the bucket under `_team/` (sealed at rest
//! like every other object when `SYNC_AT_REST_KEY` is set).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use serde_json::{Map, Value, json};

use crate::auth::{AuthError, Mode, TeamRole, UserContext, safe_equal};
use crate::config::Config;
use crate::error::ApiError;
use crate::jwt::{PublicKey, SigningKey, token_header, verify_key_from_pem, verify_rs256};
use crate::local_team::{
  EmailIndex, InviteRecord, InviteTokenIndex, InviteView, LocalUser, MemberRecord, RefreshIndex,
  SessionRecord, TeamInfo, clean_groups, clean_name, code_error, create_json, delete_key,
  email_key, invite_key, invite_token_key, invites_prefix, is_precondition, list_json, list_keys,
  member_key, members_prefix, normalize_email, random_token, read_json, refresh_key, session_key,
  storage_error, token_hash, update_json, user_key,
};
use crate::log;
use crate::store::{Store, StoreError};
use crate::time;

const CONTEXT: &str = "LocalAuth";
/// The shortest password the server accepts.
pub const MIN_PASSWORD_CHARS: usize = 12;
const MAX_PASSWORD_CHARS: usize = 1024;
const DEFAULT_ACCESS_TTL_SECS: u64 = 900;
const DEFAULT_REFRESH_TTL_DAYS: u64 = 30;
const DEFAULT_CACHE_SECS: u64 = 30;
/// A rotated refresh token still works for this long, for concurrent refreshes.
const REFRESH_GRACE_MS: i64 = 30_000;
/// Failed sign-ins allowed per e-mail + IP within the window.
const LOGIN_FAILURE_LIMIT: usize = 10;
/// Failed sign-ins allowed for one e-mail across all addresses within the
/// window, so rotating source addresses does not allow unlimited guessing.
const EMAIL_FAILURE_LIMIT: usize = 30;
const LOGIN_FAILURE_WINDOW: Duration = Duration::from_secs(300);
/// Expired/revoked sessions and older refresh indexes are swept this often.
pub const SESSION_CLEANUP_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const DEFAULT_INVITE_DAYS: u64 = 7;
const MAX_INVITE_DAYS: u64 = 90;
const MAX_CACHE_ENTRIES: usize = 4096;
const AUDIENCE: &str = "donut-sync";

pub fn hash_password(password: &str) -> Result<String, String> {
  let mut salt = [0u8; 16];
  for byte in &mut salt {
    *byte = rand::random();
  }
  let salt = SaltString::encode_b64(&salt).map_err(|e| e.to_string())?;
  Argon2::default()
    .hash_password(password.as_bytes(), &salt)
    .map(|hash| hash.to_string())
    .map_err(|e| e.to_string())
}

pub fn verify_password(hash: &str, password: &str) -> bool {
  match PasswordHash::new(hash) {
    Ok(parsed) => Argon2::default()
      .verify_password(password.as_bytes(), &parsed)
      .is_ok(),
    Err(_) => false,
  }
}

async fn hash_password_blocking(password: &str) -> Result<String, ApiError> {
  let password = password.to_string();
  tokio::task::spawn_blocking(move || hash_password(&password))
    .await
    .map_err(|e| ApiError::Internal(format!("password hashing task: {e}")))?
    .map_err(|e| ApiError::Internal(format!("password hashing: {e}")))
}

async fn verify_password_blocking(hash: &str, password: &str) -> bool {
  let (hash, password) = (hash.to_string(), password.to_string());
  tokio::task::spawn_blocking(move || verify_password(&hash, &password))
    .await
    .unwrap_or(false)
}

fn check_password(password: &str) -> Result<(), ApiError> {
  let length = password.chars().count();
  if length < MIN_PASSWORD_CHARS {
    return Err(code_error(
      400,
      "VALIDATION_ERROR",
      format!("password must be at least {MIN_PASSWORD_CHARS} characters"),
    ));
  }
  if length > MAX_PASSWORD_CHARS {
    return Err(code_error(400, "VALIDATION_ERROR", "password is too long"));
  }
  Ok(())
}

pub fn role_name(role: TeamRole) -> &'static str {
  match role {
    TeamRole::Owner => "owner",
    TeamRole::Admin => "admin",
    TeamRole::Member => "member",
    TeamRole::Launcher => "launcher",
  }
}

fn role_of(name: &str) -> Option<TeamRole> {
  match name {
    "owner" => Some(TeamRole::Owner),
    "admin" => Some(TeamRole::Admin),
    "member" => Some(TeamRole::Member),
    "launcher" => Some(TeamRole::Launcher),
    _ => None,
  }
}

/// A role an invitation or a role change may assign (never `owner`).
fn assignable_role(raw: &str) -> Result<TeamRole, ApiError> {
  match role_of(raw) {
    Some(role @ (TeamRole::Admin | TeamRole::Member | TeamRole::Launcher)) => Ok(role),
    _ => Err(code_error(
      400,
      "VALIDATION_ERROR",
      "role must be admin, member or launcher",
    )),
  }
}

fn parse_positive(name: &str, value: Option<&str>) -> Result<Option<u64>, String> {
  let Some(value) = value else {
    return Ok(None);
  };
  let number: u64 = value
    .trim()
    .parse()
    .map_err(|_| format!("{name} must be a whole number"))?;
  if number == 0 {
    return Err(format!("{name} must be greater than 0"));
  }
  Ok(Some(number))
}

fn parse_non_negative(name: &str, value: Option<&str>) -> Result<Option<u64>, String> {
  let Some(value) = value else {
    return Ok(None);
  };
  value
    .trim()
    .parse()
    .map(Some)
    .map_err(|_| format!("{name} must be a whole number"))
}

/// The PEM blocks of `text`, however many and separated by anything (newlines,
/// commas, escaped `\n` already turned into newlines).
fn split_pems(text: &str) -> Vec<String> {
  let mut pems = Vec::new();
  let mut rest = text;
  while let Some(start) = rest.find("-----BEGIN ") {
    let block = &rest[start..];
    let Some(end_word) = block.find("-----END ") else {
      break;
    };
    let Some(tail) = block[end_word + "-----END ".len()..].find("-----") else {
      break;
    };
    let end = end_word + "-----END ".len() + tail + "-----".len();
    pems.push(block[..end].to_string());
    rest = &block[end..];
  }
  pems
}

/// The signing key from `SYNC_JWT_PRIVATE_KEY` (inline PEM, `\n` escaped) or
/// `SYNC_JWT_PRIVATE_KEY_PATH` (a file). At least 2048 bits.
pub fn load_private_key(config: &Config) -> Result<SigningKey, String> {
  let pem = if let Some(inline) = &config.sync_jwt_private_key {
    inline.replace("\\n", "\n")
  } else if let Some(path) = &config.sync_jwt_private_key_path {
    std::fs::read_to_string(path)
      .map_err(|e| format!("Could not read SYNC_JWT_PRIVATE_KEY_PATH {path}: {e}"))?
  } else {
    return Err(
      "SYNC_AUTH_MODE=local requires SYNC_JWT_PRIVATE_KEY or SYNC_JWT_PRIVATE_KEY_PATH".to_string(),
    );
  };
  let key = SigningKey::from_pem(&pem)
    .map_err(|e| format!("SYNC_JWT_PRIVATE_KEY is not a usable RSA private key: {e}"))?;
  if key.modulus_bits() < 2048 {
    return Err("SYNC_JWT_PRIVATE_KEY must be an RSA key of at least 2048 bits".to_string());
  }
  Ok(key)
}

fn previous_key_pems(config: &Config) -> Result<Vec<String>, String> {
  let Some(previous) = &config.sync_jwt_previous_keys else {
    return Ok(Vec::new());
  };
  let text = previous.replace("\\n", "\n");
  let pems = split_pems(&text);
  if pems.is_empty() && !text.trim().is_empty() {
    return Err("SYNC_JWT_PREVIOUS_KEYS does not contain a PEM key".to_string());
  }
  Ok(pems)
}

/// The checks `validate_env` runs in local mode: the public URL and private
/// key parse, the previous keys parse, and the numeric settings are numbers.
pub fn validate_local_config(config: &Config) -> Result<(), String> {
  if config
    .sync_public_url
    .as_deref()
    .and_then(crate::accounts::normalize_sync_server_url)
    .is_none()
  {
    return Err(
      "SYNC_AUTH_MODE=local requires SYNC_PUBLIC_URL, e.g. https://sync.example.com".to_string(),
    );
  }
  load_private_key(config)?;
  for pem in previous_key_pems(config)? {
    let (_, _, kid) = verify_key_from_pem(&pem)
      .map_err(|e| format!("SYNC_JWT_PREVIOUS_KEYS has an unusable key: {e}"))?;
    let _ = kid;
  }
  parse_positive(
    "SYNC_ACCESS_TTL_SECS",
    config.sync_access_ttl_secs.as_deref(),
  )?;
  parse_positive(
    "SYNC_REFRESH_TTL_DAYS",
    config.sync_refresh_ttl_days.as_deref(),
  )?;
  parse_non_negative(
    "SYNC_AUTH_CACHE_SECS",
    config.sync_auth_cache_secs.as_deref(),
  )?;
  Ok(())
}

/// The verified claims of an access token.
struct AccessClaims {
  sub: String,
  sid: String,
  tv: u64,
}

#[derive(Clone)]
struct CachedCaller {
  expires: Instant,
  token_version: u64,
  session_id: String,
  caller: LocalCaller,
}

/// The refresh token a rotation just answered with, kept for a grace window
/// so a retry with the token it replaced gets the same answer instead of
/// rotating again and invalidating the first response.
struct GraceEntry {
  refresh_token: String,
  token_hash: String,
  expires: Instant,
}

/// What an update of a session during refresh decided.
#[derive(Clone, Copy, PartialEq)]
enum RefreshStep {
  Rotate,
  Grace,
  Replay,
}

/// The profile id named by a lease key relative to the owner's lock root:
/// `profiles/{id}/lease.json` or `teams/{team}/profiles/{id}/lease.json`.
fn lease_profile_id(relative: &str) -> String {
  relative
    .strip_suffix("/lease.json")
    .and_then(|rest| rest.rsplit_once("profiles/").map(|(_, id)| id))
    .unwrap_or(relative)
    .to_string()
}

/// A profile's group from its metadata object, the same rule as the sync
/// service's group access: `Some(Some(id))` named, `Some(None)` unnamed,
/// `None` when the metadata object does not exist.
async fn profile_group_id(
  store: &dyn Store,
  metadata_key: &str,
) -> Result<Option<Option<String>>, ApiError> {
  match store.head_object(metadata_key).await {
    Ok(head) => Ok(Some(
      head
        .metadata_value("group-id")
        .filter(|id| crate::auth::group_id_valid(id))
        .map(str::to_string),
    )),
    Err(StoreError::NotFound) => Ok(None),
    Err(error) => Err(storage_error(error)),
  }
}

/// Who a local token belongs to, with everything the routes need.
#[derive(Clone)]
pub struct LocalCaller {
  pub context: UserContext,
  pub user_id: String,
  pub email: String,
  pub name: Option<String>,
  pub role: TeamRole,
  pub group_ids: Option<Vec<String>>,
  pub session_id: String,
  pub team: TeamInfo,
  pub token_version: u64,
}

pub struct BootstrapInput<'a> {
  pub email: &'a str,
  pub password: &'a str,
  pub name: Option<&'a str>,
  pub team_name: Option<&'a str>,
  pub setup_token: Option<&'a str>,
  pub loopback: bool,
  pub ip: String,
  pub device_name: Option<&'a str>,
}

pub struct LocalAuth {
  store: Arc<dyn Store>,
  signing: SigningKey,
  verifiers: HashMap<String, PublicKey>,
  jwks: Value,
  issuer: String,
  access_ttl_secs: u64,
  refresh_ttl_ms: i64,
  cache_secs: u64,
  cache: Mutex<HashMap<String, CachedCaller>>,
  grace: Mutex<HashMap<String, GraceEntry>>,
  failures: Mutex<HashMap<String, Vec<Instant>>>,
  bootstrap_token: Option<String>,
  dummy_hash: String,
}

impl LocalAuth {
  pub fn from_config(store: Arc<dyn Store>, config: &Config) -> Result<Arc<Self>, String> {
    validate_local_config(config)?;
    let signing = load_private_key(config)?;
    let mut verifiers = HashMap::new();
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    let current_kid = signing.kid().to_string();
    seen.insert(current_kid.clone());
    verifiers.insert(current_kid, signing.verifier());
    keys.push(signing.jwk());
    for pem in previous_key_pems(config)? {
      let (verifier, jwk, kid) = verify_key_from_pem(&pem)
        .map_err(|e| format!("SYNC_JWT_PREVIOUS_KEYS has an unusable key: {e}"))?;
      if seen.insert(kid.clone()) {
        verifiers.insert(kid, verifier);
        keys.push(jwk);
      }
    }
    let issuer = config
      .sync_public_url
      .as_deref()
      .and_then(crate::accounts::normalize_sync_server_url)
      .ok_or("SYNC_AUTH_MODE=local requires SYNC_PUBLIC_URL")?;
    let access_ttl_secs = parse_positive(
      "SYNC_ACCESS_TTL_SECS",
      config.sync_access_ttl_secs.as_deref(),
    )?
    .unwrap_or(DEFAULT_ACCESS_TTL_SECS);
    let refresh_days = parse_positive(
      "SYNC_REFRESH_TTL_DAYS",
      config.sync_refresh_ttl_days.as_deref(),
    )?
    .unwrap_or(DEFAULT_REFRESH_TTL_DAYS);
    let cache_secs = parse_non_negative(
      "SYNC_AUTH_CACHE_SECS",
      config.sync_auth_cache_secs.as_deref(),
    )?
    .unwrap_or(DEFAULT_CACHE_SECS);
    let dummy_hash = hash_password("not-a-real-password-for-timing-only")?;
    log::log(
      CONTEXT,
      &format!(
        "Local identity mode: signing key kid={} keys={} access_ttl={}s refresh_ttl={}d cache={}s",
        signing.kid(),
        keys.len(),
        access_ttl_secs,
        refresh_days,
        cache_secs
      ),
    );
    Ok(Arc::new(Self {
      store,
      signing,
      verifiers,
      jwks: json!({ "keys": keys }),
      issuer,
      access_ttl_secs,
      refresh_ttl_ms: (refresh_days as i64).saturating_mul(86_400_000),
      cache_secs,
      cache: Mutex::new(HashMap::new()),
      grace: Mutex::new(HashMap::new()),
      failures: Mutex::new(HashMap::new()),
      bootstrap_token: config.sync_bootstrap_token.clone(),
      dummy_hash,
    }))
  }

  pub fn jwks(&self) -> &Value {
    &self.jwks
  }

  fn issue_access(&self, user: &LocalUser, session_id: &str) -> Result<String, ApiError> {
    let now = time::now_ms() / 1000;
    let mut claims = Map::new();
    claims.insert("iss".to_string(), Value::String(self.issuer.clone()));
    claims.insert("aud".to_string(), Value::String(AUDIENCE.to_string()));
    claims.insert("sub".to_string(), Value::String(user.id.clone()));
    claims.insert("scope".to_string(), Value::String("sync".to_string()));
    claims.insert("tv".to_string(), json!(user.token_version));
    claims.insert("sid".to_string(), Value::String(session_id.to_string()));
    claims.insert("iat".to_string(), json!(now));
    claims.insert("exp".to_string(), json!(now + self.access_ttl_secs as i64));
    claims.insert(
      "jti".to_string(),
      Value::String(uuid::Uuid::new_v4().simple().to_string()),
    );
    self
      .signing
      .sign(&claims)
      .map_err(|e| ApiError::Internal(format!("access token signing: {e}")))
  }

  fn login_body(
    &self,
    user: &LocalUser,
    team: &TeamInfo,
    member: &MemberRecord,
    session_id: &str,
    refresh_token: &str,
  ) -> Result<Value, ApiError> {
    let access = self.issue_access(user, session_id)?;
    let role = role_of(&member.role).unwrap_or(TeamRole::Member);
    Ok(json!({
      "accessToken": access,
      "refreshToken": refresh_token,
      "tokenType": "Bearer",
      "expiresIn": self.access_ttl_secs,
      "user": {
        "id": user.id.clone(),
        "email": user.email.clone(),
        "name": user.name.clone(),
      },
      "team": {
        "id": team.id.clone(),
        "name": team.name.clone(),
        "ownerId": team.owner_id.clone(),
        "role": role_name(role),
        "groupIds": member.group_ids.clone(),
      },
    }))
  }

  fn verify_access(&self, token: &str) -> Result<AccessClaims, AuthError> {
    let reject = |reason: &str| {
      log::warn(CONTEXT, &format!("Local token refused: {reason}"));
      AuthError::Unauthorized("Invalid or expired access token")
    };
    let header = token_header(token).map_err(|_| reject("malformed header"))?;
    let kid = header
      .get("kid")
      .and_then(Value::as_str)
      .filter(|kid| !kid.is_empty())
      .ok_or_else(|| reject("no kid"))?;
    let key = self
      .verifiers
      .get(kid)
      .ok_or_else(|| reject("unknown kid"))?;
    let claims = verify_rs256(token, key).map_err(|e| reject(&e))?;
    if claims.get("iss").and_then(Value::as_str) != Some(self.issuer.as_str()) {
      return Err(reject("iss"));
    }
    if claims.get("aud").and_then(Value::as_str) != Some(AUDIENCE) {
      return Err(reject("aud"));
    }
    if claims.get("scope").and_then(Value::as_str) != Some("sync") {
      return Err(reject("scope"));
    }
    if claims.get("exp").and_then(Value::as_f64).is_none() {
      return Err(reject("no exp"));
    }
    let sub = claims
      .get("sub")
      .and_then(Value::as_str)
      .filter(|id| crate::local_team::path_id_valid(id))
      .ok_or_else(|| reject("sub"))?
      .to_string();
    let sid = claims
      .get("sid")
      .and_then(Value::as_str)
      .filter(|id| crate::local_team::path_id_valid(id))
      .ok_or_else(|| reject("sid"))?
      .to_string();
    let tv = claims
      .get("tv")
      .and_then(Value::as_u64)
      .ok_or_else(|| reject("tv"))?;
    Ok(AccessClaims { sub, sid, tv })
  }

  async fn load_caller(&self, claims: &AccessClaims) -> Result<LocalCaller, AuthError> {
    let unavailable = |e: StoreError| {
      log::warn(CONTEXT, &format!("Identity store unavailable: {e}"));
      AuthError::Unavailable("The identity store could not be reached")
    };
    let unauthorized = |reason: &str| {
      log::warn(CONTEXT, &format!("Local token refused: {reason}"));
      AuthError::Unauthorized("Invalid or expired access token")
    };
    let session = read_json::<SessionRecord>(self.store.as_ref(), &session_key(&claims.sid))
      .await
      .map_err(unavailable)?
      .ok_or_else(|| unauthorized("unknown session"))?
      .value;
    if session.user_id != claims.sub {
      return Err(unauthorized("session owner"));
    }
    if session.revoked_at.is_some() || time::now_ms() > session.expires_at_ms {
      return Err(unauthorized("session revoked or expired"));
    }
    let user = read_json::<LocalUser>(self.store.as_ref(), &user_key(&claims.sub))
      .await
      .map_err(unavailable)?
      .ok_or_else(|| unauthorized("unknown user"))?
      .value;
    if user.disabled {
      return Err(unauthorized("user disabled"));
    }
    if user.token_version != claims.tv {
      return Err(unauthorized("token version"));
    }
    let team = read_json::<TeamInfo>(self.store.as_ref(), crate::local_team::TEAM_KEY)
      .await
      .map_err(unavailable)?
      .ok_or_else(|| unauthorized("no team"))?
      .value;
    let member = read_json::<MemberRecord>(self.store.as_ref(), &member_key(&team.id, &user.id))
      .await
      .map_err(unavailable)?
      .ok_or_else(|| unauthorized("not a member"))?
      .value;
    let role = role_of(&member.role).unwrap_or(TeamRole::Member);
    let context = UserContext {
      mode: Mode::Local,
      prefix: format!("users/{}/", team.owner_id),
      profile_limit: 0.0,
      sub: Some(user.id.clone()),
      team_role: Some(role),
      group_ids: member.group_ids.clone(),
    };
    Ok(LocalCaller {
      context,
      user_id: user.id,
      email: user.email,
      name: user.name,
      role,
      group_ids: member.group_ids,
      session_id: claims.sid.clone(),
      team,
      token_version: user.token_version,
    })
  }

  pub async fn authenticate_token(
    &self,
    authorization: Option<&str>,
  ) -> Result<LocalCaller, AuthError> {
    let Some(token) = authorization.and_then(|header| header.strip_prefix("Bearer ")) else {
      return Err(AuthError::Unauthorized(
        "Missing or invalid authorization header",
      ));
    };
    let claims = self.verify_access(token)?;
    let key = format!("{}:{}", claims.sub, claims.sid);
    let now = Instant::now();
    if self.cache_secs > 0 {
      let cache = self.cache.lock().unwrap();
      if let Some(cached) = cache.get(&key)
        && cached.expires > now
        && cached.token_version == claims.tv
        && cached.session_id == claims.sid
      {
        return Ok(cached.caller.clone());
      }
    }
    let caller = self.load_caller(&claims).await?;
    if self.cache_secs > 0 {
      let expires = Instant::now() + Duration::from_secs(self.cache_secs);
      let mut cache = self.cache.lock().unwrap();
      if cache.len() >= MAX_CACHE_ENTRIES {
        cache.clear();
      }
      cache.insert(
        key,
        CachedCaller {
          expires,
          token_version: claims.tv,
          session_id: claims.sid,
          caller: caller.clone(),
        },
      );
    }
    Ok(caller)
  }

  fn invalidate_user(&self, user_id: &str) {
    let prefix = format!("{user_id}:");
    self
      .cache
      .lock()
      .unwrap()
      .retain(|key, _| !key.starts_with(&prefix));
  }

  fn invalidate_all(&self) {
    self.cache.lock().unwrap().clear();
  }

  fn remember_grace(&self, presented_hash: &str, token_hash: &str, refresh_token: &str) {
    let now = Instant::now();
    let mut grace = self.grace.lock().unwrap();
    if grace.len() >= MAX_CACHE_ENTRIES {
      grace.retain(|_, entry| entry.expires > now);
      if grace.len() >= MAX_CACHE_ENTRIES {
        grace.clear();
      }
    }
    grace.insert(
      presented_hash.to_string(),
      GraceEntry {
        refresh_token: refresh_token.to_string(),
        token_hash: token_hash.to_string(),
        expires: now + Duration::from_millis(REFRESH_GRACE_MS as u64),
      },
    );
  }

  fn graced_refresh_token(&self, presented_hash: &str, current_hash: &str) -> Option<String> {
    let now = Instant::now();
    let mut grace = self.grace.lock().unwrap();
    match grace.get(presented_hash) {
      Some(entry) if entry.expires > now && entry.token_hash == current_hash => {
        Some(entry.refresh_token.clone())
      }
      Some(entry) if entry.expires <= now => {
        grace.remove(presented_hash);
        None
      }
      _ => None,
    }
  }

  fn forget_grace(&self, presented_hash: &str) {
    self.grace.lock().unwrap().remove(presented_hash);
  }

  // --- rate limiting ---------------------------------------------------------

  fn failure_count(&self, key: &str) -> usize {
    let now = Instant::now();
    let mut map = self.failures.lock().unwrap();
    let Some(times) = map.get_mut(key) else {
      return 0;
    };
    times.retain(|at| now.duration_since(*at) < LOGIN_FAILURE_WINDOW);
    let count = times.len();
    if count == 0 {
      map.remove(key);
    }
    count
  }

  fn record_failure(&self, key: &str) {
    let now = Instant::now();
    let mut map = self.failures.lock().unwrap();
    if map.len() >= 10_000 && !map.contains_key(key) {
      map.retain(|_, times| {
        times
          .iter()
          .any(|at| now.duration_since(*at) < LOGIN_FAILURE_WINDOW)
      });
    }
    let times = map.entry(key.to_string()).or_default();
    times.retain(|at| now.duration_since(*at) < LOGIN_FAILURE_WINDOW);
    times.push(now);
  }

  fn clear_failures(&self, key: &str) {
    self.failures.lock().unwrap().remove(key);
  }

  // --- sessions --------------------------------------------------------------

  async fn start_session(
    &self,
    user: &LocalUser,
    device_name: Option<&str>,
  ) -> Result<(String, String), ApiError> {
    let now_ms = time::now_ms();
    let now = time::iso_from_ms(now_ms);
    let session_id = uuid::Uuid::new_v4().simple().to_string();
    let refresh_token = random_token("rt_", 32);
    let hash = token_hash(&refresh_token);
    let record = SessionRecord {
      session_id: session_id.clone(),
      user_id: user.id.clone(),
      device_name: clean_name(device_name, 100),
      created_at: now.clone(),
      expires_at_ms: now_ms.saturating_add(self.refresh_ttl_ms),
      last_used_at: now,
      token_hash: hash.clone(),
      previous_hash: None,
      previous_valid_until_ms: None,
      revoked_at: None,
    };
    let key = session_key(&session_id);
    create_json(self.store.as_ref(), &key, &record)
      .await
      .map_err(storage_error)?;
    if let Err(error) = create_json(
      self.store.as_ref(),
      &refresh_key(&hash),
      &RefreshIndex {
        session_id: session_id.clone(),
        user_id: user.id.clone(),
      },
    )
    .await
    {
      let _ = delete_key(self.store.as_ref(), &key).await;
      return Err(storage_error(error));
    }
    Ok((session_id, refresh_token))
  }

  async fn revoke_user_sessions(&self, user_id: &str) -> Result<(), ApiError> {
    let keys = list_keys(self.store.as_ref(), "_team/sessions/")
      .await
      .map_err(storage_error)?;
    let now = time::iso_from_ms(time::now_ms());
    for key in keys {
      let Some(stored) = read_json::<SessionRecord>(self.store.as_ref(), &key)
        .await
        .map_err(storage_error)?
      else {
        continue;
      };
      if stored.value.user_id != user_id || stored.value.revoked_at.is_some() {
        continue;
      }
      let result = update_json::<SessionRecord, _>(self.store.as_ref(), &key, |current| {
        let mut next = current.clone();
        if next.revoked_at.is_none() {
          next.revoked_at = Some(now.clone());
        }
        Ok(next)
      })
      .await;
      match result {
        Ok(updated) => {
          self.forget_grace(&updated.token_hash);
          let _ = delete_key(self.store.as_ref(), &refresh_key(&updated.token_hash)).await;
          if let Some(previous) = updated.previous_hash.as_deref() {
            self.forget_grace(previous);
            let _ = delete_key(self.store.as_ref(), &refresh_key(previous)).await;
          }
        }
        Err(error) if error.code().as_deref() == Some("TEAM_CONFLICT") => {}
        Err(error) => return Err(error),
      }
    }
    Ok(())
  }

  // --- auth endpoints --------------------------------------------------------

  pub async fn bootstrap(&self, input: BootstrapInput<'_>) -> Result<Value, ApiError> {
    let BootstrapInput {
      email,
      password,
      name,
      team_name,
      setup_token,
      loopback,
      ip,
      device_name,
    } = input;
    let rate_key = format!("bootstrap:{ip}");
    if self.failure_count(&rate_key) >= LOGIN_FAILURE_LIMIT {
      return Err(code_error(
        429,
        "RATE_LIMITED",
        "too many failed setup attempts; try again later",
      ));
    }
    match &self.bootstrap_token {
      Some(expected) => {
        if !setup_token.is_some_and(|token| safe_equal(token, expected)) {
          self.record_failure(&rate_key);
          return Err(code_error(
            403,
            "BOOTSTRAP_FORBIDDEN",
            "a valid setup token is required to bootstrap this server",
          ));
        }
      }
      None if !loopback => {
        self.record_failure(&rate_key);
        return Err(code_error(
          403,
          "BOOTSTRAP_REQUIRES_TOKEN",
          "set SYNC_BOOTSTRAP_TOKEN and send it as setupToken to bootstrap from a non-loopback address",
        ));
      }
      None => {}
    }
    if read_json::<TeamInfo>(self.store.as_ref(), crate::local_team::TEAM_KEY)
      .await
      .map_err(storage_error)?
      .is_some()
    {
      return Err(code_error(
        409,
        "ALREADY_BOOTSTRAPPED",
        "this server already has an owner",
      ));
    }
    if normalize_email(email).is_none() {
      return Err(code_error(400, "VALIDATION_ERROR", "invalid email"));
    }
    check_password(password)?;
    let hash = hash_password_blocking(password).await?;
    let (user, team, member) =
      crate::local_team::bootstrap_owner(&self.store, email, &hash, name, team_name).await?;
    self.clear_failures(&rate_key);
    let (session_id, refresh_token) = self.start_session(&user, device_name).await?;
    self.login_body(&user, &team, &member, &session_id, &refresh_token)
  }

  pub async fn register(
    &self,
    invite_token: &str,
    email: &str,
    password: &str,
    name: Option<&str>,
    device_name: Option<&str>,
  ) -> Result<Value, ApiError> {
    let invite_invalid = || {
      code_error(
        400,
        "INVITE_INVALID",
        "the invite is invalid, expired or already used",
      )
    };
    if invite_token.is_empty() {
      return Err(invite_invalid());
    }
    let hash = token_hash(invite_token);
    let index = read_json::<InviteTokenIndex>(self.store.as_ref(), &invite_token_key(&hash))
      .await
      .map_err(storage_error)?
      .ok_or_else(invite_invalid)?
      .value;
    let team = read_json::<TeamInfo>(self.store.as_ref(), crate::local_team::TEAM_KEY)
      .await
      .map_err(storage_error)?
      .ok_or_else(invite_invalid)?
      .value;
    let invite =
      read_json::<InviteRecord>(self.store.as_ref(), &invite_key(&team.id, &index.invite_id))
        .await
        .map_err(storage_error)?
        .ok_or_else(invite_invalid)?
        .value;
    if invite.accepted_at.is_some()
      || invite.expires_at_ms <= time::now_ms()
      || invite.token_hash != hash
    {
      return Err(invite_invalid());
    }
    let Some(normalized) = normalize_email(email) else {
      return Err(code_error(400, "VALIDATION_ERROR", "invalid email"));
    };
    if normalize_email(&invite.email).as_deref() != Some(normalized.as_str()) {
      return Err(code_error(
        400,
        "INVITE_INVALID",
        "this invite is for another email address",
      ));
    }
    check_password(password)?;
    let password_hash = hash_password_blocking(password).await?;
    let now_ms = time::now_ms();
    let now = time::iso_from_ms(now_ms);
    let user_id = uuid::Uuid::new_v4().simple().to_string();
    let display_name = clean_name(name, 80);
    let user = LocalUser {
      id: user_id.clone(),
      email: email.trim().to_string(),
      email_lower: normalized.clone(),
      password_hash,
      name: display_name.clone(),
      is_owner: false,
      disabled: false,
      token_version: 0,
      created_at: now.clone(),
      updated_at: now.clone(),
    };
    let ukey = user_key(&user_id);
    create_json(self.store.as_ref(), &ukey, &user)
      .await
      .map_err(storage_error)?;
    let ekey = email_key(&normalized);
    match create_json(
      self.store.as_ref(),
      &ekey,
      &EmailIndex {
        user_id: user_id.clone(),
      },
    )
    .await
    {
      Ok(()) => {}
      Err(error) if is_precondition(&error) => {
        let _ = delete_key(self.store.as_ref(), &ukey).await;
        return Err(code_error(
          409,
          "EMAIL_TAKEN",
          "an account with this email exists",
        ));
      }
      Err(error) => {
        let _ = delete_key(self.store.as_ref(), &ukey).await;
        return Err(storage_error(error));
      }
    }
    let role = role_of(&invite.role).unwrap_or(TeamRole::Member);
    let mkey = member_key(&team.id, &user_id);
    let member = MemberRecord {
      user_id: user_id.clone(),
      email: user.email.clone(),
      name: display_name,
      role: role_name(role).to_string(),
      group_ids: invite.group_ids.clone(),
      joined_at: now.clone(),
      updated_at: now.clone(),
      updated_by: Some(invite.created_by.clone()),
    };
    if let Err(error) = create_json(self.store.as_ref(), &mkey, &member).await {
      let _ = delete_key(self.store.as_ref(), &ekey).await;
      let _ = delete_key(self.store.as_ref(), &ukey).await;
      return Err(storage_error(error));
    }
    let ikey = invite_key(&team.id, &invite.id);
    let claim = update_json::<InviteRecord, _>(self.store.as_ref(), &ikey, |current| {
      if current.accepted_at.is_some()
        || current.expires_at_ms <= time::now_ms()
        || current.token_hash != hash
      {
        return Err(invite_invalid());
      }
      let mut next = current.clone();
      next.accepted_at = Some(time::iso_from_ms(time::now_ms()));
      next.accepted_by = Some(user_id.clone());
      Ok(next)
    })
    .await;
    if let Err(error) = claim {
      let _ = delete_key(self.store.as_ref(), &mkey).await;
      let _ = delete_key(self.store.as_ref(), &ekey).await;
      let _ = delete_key(self.store.as_ref(), &ukey).await;
      return Err(error);
    }
    let (session_id, refresh_token) = match self.start_session(&user, device_name).await {
      Ok(pair) => pair,
      Err(error) => {
        // Leave no stale account behind when the session could not start:
        // the invite becomes usable again and the records are removed.
        let _ = delete_key(self.store.as_ref(), &mkey).await;
        let _ = delete_key(self.store.as_ref(), &ekey).await;
        let _ = delete_key(self.store.as_ref(), &ukey).await;
        let _ = update_json::<InviteRecord, _>(self.store.as_ref(), &ikey, |current| {
          let mut next = current.clone();
          next.accepted_at = None;
          next.accepted_by = None;
          Ok(next)
        })
        .await;
        return Err(error);
      }
    };
    self
      .record_event(
        &team.id,
        Some(&user.id),
        Some(&user.email),
        "member.join",
        crate::activity::Target::new("member", &user.id, Some(&user.email)),
        None,
      )
      .await;
    self.login_body(&user, &team, &member, &session_id, &refresh_token)
  }

  pub async fn login(
    &self,
    email: &str,
    password: &str,
    device_name: Option<&str>,
    ip: &str,
  ) -> Result<Value, ApiError> {
    let email_lower = email.trim().to_ascii_lowercase();
    let ip_key = format!("login-ip:{email_lower}|{ip}");
    let email_rate_key = format!("login-email:{email_lower}");
    if self.failure_count(&ip_key) >= LOGIN_FAILURE_LIMIT
      || self.failure_count(&email_rate_key) >= EMAIL_FAILURE_LIMIT
    {
      return Err(code_error(
        429,
        "RATE_LIMITED",
        "too many failed sign-in attempts; try again later",
      ));
    }
    let invalid = || code_error(401, "AUTH_INVALID_CREDENTIALS", "invalid email or password");
    let user = match normalize_email(email) {
      Some(normalized) => {
        let index = read_json::<EmailIndex>(self.store.as_ref(), &email_key(&normalized))
          .await
          .map_err(storage_error)?
          .map(|stored| stored.value);
        match index {
          Some(index) => read_json::<LocalUser>(self.store.as_ref(), &user_key(&index.user_id))
            .await
            .map_err(storage_error)?
            .map(|stored| stored.value),
          None => None,
        }
      }
      None => None,
    };
    let verified = match &user {
      Some(user) if !user.disabled => verify_password_blocking(&user.password_hash, password).await,
      _ => {
        let _ = verify_password_blocking(&self.dummy_hash, password).await;
        false
      }
    };
    let Some(user) = user.filter(|_| verified) else {
      self.record_failure(&ip_key);
      self.record_failure(&email_rate_key);
      return Err(invalid());
    };
    let team = read_json::<TeamInfo>(self.store.as_ref(), crate::local_team::TEAM_KEY)
      .await
      .map_err(storage_error)?
      .map(|stored| stored.value);
    let Some(team) = team else {
      return Err(code_error(
        403,
        "TEAM_ACCESS_FORBIDDEN",
        "this account is not a member of the team",
      ));
    };
    let member = read_json::<MemberRecord>(self.store.as_ref(), &member_key(&team.id, &user.id))
      .await
      .map_err(storage_error)?
      .map(|stored| stored.value);
    let Some(member) = member else {
      return Err(code_error(
        403,
        "TEAM_ACCESS_FORBIDDEN",
        "this account is not a member of the team",
      ));
    };
    self.clear_failures(&ip_key);
    self.clear_failures(&email_rate_key);
    let (session_id, refresh_token) = self.start_session(&user, device_name).await?;
    self
      .record_event(
        &team.id,
        Some(&user.id),
        Some(&user.email),
        "member.login",
        crate::activity::Target::new("member", &user.id, Some(&user.email)),
        None,
      )
      .await;
    self.login_body(&user, &team, &member, &session_id, &refresh_token)
  }

  pub async fn refresh(&self, refresh_token: &str) -> Result<Value, ApiError> {
    let invalid = || {
      code_error(
        401,
        "AUTH_REFRESH_INVALID",
        "the refresh token is invalid, expired or revoked",
      )
    };
    if refresh_token.is_empty() {
      return Err(invalid());
    }
    let presented = token_hash(refresh_token);
    let index = read_json::<RefreshIndex>(self.store.as_ref(), &refresh_key(&presented))
      .await
      .map_err(storage_error)?
      .ok_or_else(invalid)?
      .value;
    let skey = session_key(&index.session_id);
    let session = read_json::<SessionRecord>(self.store.as_ref(), &skey)
      .await
      .map_err(storage_error)?
      .ok_or_else(invalid)?
      .value;
    if session.user_id != index.user_id {
      return Err(invalid());
    }
    let now_ms = time::now_ms();
    if session.revoked_at.is_some() || now_ms > session.expires_at_ms {
      return Err(invalid());
    }
    let user = read_json::<LocalUser>(self.store.as_ref(), &user_key(&session.user_id))
      .await
      .map_err(storage_error)?
      .map(|stored| stored.value)
      .filter(|user| !user.disabled)
      .ok_or_else(invalid)?;
    let team = read_json::<TeamInfo>(self.store.as_ref(), crate::local_team::TEAM_KEY)
      .await
      .map_err(storage_error)?
      .map(|stored| stored.value);
    let Some(team) = team else {
      return Err(code_error(
        403,
        "TEAM_ACCESS_FORBIDDEN",
        "this account is not a member of the team",
      ));
    };
    let member = read_json::<MemberRecord>(self.store.as_ref(), &member_key(&team.id, &user.id))
      .await
      .map_err(storage_error)?
      .map(|stored| stored.value);
    let Some(member) = member else {
      return Err(code_error(
        403,
        "TEAM_ACCESS_FORBIDDEN",
        "this account is not a member of the team",
      ));
    };
    let new_refresh = random_token("rt_", 32);
    let new_hash = token_hash(&new_refresh);
    let now = time::iso_from_ms(now_ms);
    let step = Mutex::new(RefreshStep::Rotate);
    let next = update_json::<SessionRecord, _>(self.store.as_ref(), &skey, |current| {
      if current.revoked_at.is_some() || now_ms > current.expires_at_ms {
        return Err(invalid());
      }
      if current.token_hash == presented {
        *step.lock().unwrap() = RefreshStep::Rotate;
        let mut next = current.clone();
        next.token_hash = new_hash.clone();
        next.previous_hash = Some(presented.clone());
        next.previous_valid_until_ms = Some(now_ms.saturating_add(REFRESH_GRACE_MS));
        next.last_used_at = now.clone();
        return Ok(next);
      }
      if current.previous_hash.as_deref() == Some(presented.as_str()) {
        if current
          .previous_valid_until_ms
          .is_none_or(|until| now_ms > until)
        {
          *step.lock().unwrap() = RefreshStep::Replay;
          let mut next = current.clone();
          next.revoked_at = Some(now.clone());
          return Ok(next);
        }
        *step.lock().unwrap() = RefreshStep::Grace;
        return Ok(current.clone());
      }
      Err(invalid())
    })
    .await?;
    let step_value = *step.lock().unwrap();
    match step_value {
      RefreshStep::Replay => {
        self.invalidate_user(&user.id);
        self.forget_grace(&presented);
        let _ = delete_key(self.store.as_ref(), &refresh_key(&presented)).await;
        return Err(code_error(
          400,
          "REFRESH_REPLAYED",
          "refresh token reuse detected; the session was revoked",
        ));
      }
      RefreshStep::Grace => {
        // A concurrent request already rotated this token. Answer with the
        // same new token while we remember it; never rotate again, which
        // would invalidate the first response's token.
        return match self.graced_refresh_token(&presented, &next.token_hash) {
          Some(token) => self.login_body(&user, &team, &member, &index.session_id, &token),
          None => Err(invalid()),
        };
      }
      RefreshStep::Rotate => {}
    }
    create_json(
      self.store.as_ref(),
      &refresh_key(&new_hash),
      &RefreshIndex {
        session_id: index.session_id.clone(),
        user_id: user.id.clone(),
      },
    )
    .await
    .map_err(storage_error)?;
    self.remember_grace(&presented, &new_hash, &new_refresh);
    // Drop the refresh index of a grace token whose window has ended.
    if session.token_hash == presented
      && let Some(old) = session.previous_hash.as_deref()
      && old != presented
      && session
        .previous_valid_until_ms
        .is_none_or(|until| now_ms > until)
    {
      let _ = delete_key(self.store.as_ref(), &refresh_key(old)).await;
    }
    self.login_body(&user, &team, &member, &index.session_id, &new_refresh)
  }

  pub async fn logout(&self, caller: &LocalCaller) -> Result<(), ApiError> {
    let key = session_key(&caller.session_id);
    let now = time::iso_from_ms(time::now_ms());
    let result = update_json::<SessionRecord, _>(self.store.as_ref(), &key, |current| {
      let mut next = current.clone();
      if next.revoked_at.is_none() {
        next.revoked_at = Some(now.clone());
      }
      Ok(next)
    })
    .await;
    match result {
      Ok(updated) => {
        self.forget_grace(&updated.token_hash);
        let _ = delete_key(self.store.as_ref(), &refresh_key(&updated.token_hash)).await;
        if let Some(previous) = updated.previous_hash.as_deref() {
          self.forget_grace(previous);
          let _ = delete_key(self.store.as_ref(), &refresh_key(previous)).await;
        }
      }
      Err(error) if error.code().as_deref() == Some("TEAM_CONFLICT") => {}
      Err(error) => return Err(error),
    }
    self.invalidate_user(&caller.user_id);
    Ok(())
  }

  pub async fn change_password(
    &self,
    caller: &LocalCaller,
    current_password: &str,
    new_password: &str,
  ) -> Result<(), ApiError> {
    check_password(new_password)?;
    let ukey = user_key(&caller.user_id);
    let stored = read_json::<LocalUser>(self.store.as_ref(), &ukey)
      .await
      .map_err(storage_error)?
      .ok_or_else(|| code_error(401, "AUTH_INVALID_CREDENTIALS", "invalid credentials"))?;
    if stored.value.disabled {
      return Err(code_error(
        401,
        "AUTH_INVALID_CREDENTIALS",
        "invalid credentials",
      ));
    }
    let verified_hash = stored.value.password_hash.clone();
    if !verify_password_blocking(&verified_hash, current_password).await {
      return Err(code_error(
        401,
        "AUTH_INVALID_CREDENTIALS",
        "invalid current password",
      ));
    }
    let new_hash = hash_password_blocking(new_password).await?;
    let expected_tv = caller.token_version;
    let now = time::iso_from_ms(time::now_ms());
    let updated = update_json::<LocalUser, _>(self.store.as_ref(), &ukey, |current| {
      if current.password_hash != verified_hash
        || current.token_version != expected_tv
        || current.disabled
      {
        return Err(code_error(
          409,
          "TEAM_CONFLICT",
          "the account changed while the password was being updated",
        ));
      }
      let mut next = current.clone();
      next.password_hash = new_hash.clone();
      next.token_version = current.token_version.saturating_add(1);
      next.updated_at = now.clone();
      Ok(next)
    })
    .await?;
    self.revoke_user_sessions(&updated.id).await?;
    self.invalidate_user(&updated.id);
    Ok(())
  }

  pub async fn me(&self, caller: &LocalCaller) -> Result<Value, ApiError> {
    let member_count = self.member_count(&caller.team.id).await?;
    Ok(json!({
      "user": {
        "id": caller.user_id.clone(),
        "email": caller.email.clone(),
        "name": caller.name.clone(),
        "teamId": caller.team.id.clone(),
        "role": role_name(caller.role),
        "groupIds": caller.group_ids.clone(),
      },
      "team": {
        "id": caller.team.id.clone(),
        "name": caller.team.name.clone(),
        "ownerId": caller.team.owner_id.clone(),
        "memberCount": member_count,
      },
    }))
  }

  // --- team endpoints --------------------------------------------------------

  async fn member_count(&self, team_id: &str) -> Result<usize, ApiError> {
    let keys = list_keys(self.store.as_ref(), &members_prefix(team_id))
      .await
      .map_err(storage_error)?;
    Ok(keys.iter().filter(|key| key.ends_with(".json")).count())
  }

  async fn team_info_value(
    &self,
    team: &TeamInfo,
    role: TeamRole,
    group_ids: &Option<Vec<String>>,
  ) -> Result<Value, ApiError> {
    let member_count = self.member_count(&team.id).await?;
    Ok(json!({
      "id": team.id.clone(),
      "name": team.name.clone(),
      "ownerId": team.owner_id.clone(),
      "memberCount": member_count,
      "createdAt": team.created_at.clone(),
      "role": role_name(role),
      "groupIds": group_ids.clone(),
    }))
  }

  pub async fn team_info(&self, caller: &LocalCaller) -> Result<Value, ApiError> {
    self
      .team_info_value(&caller.team, caller.role, &caller.group_ids)
      .await
  }

  pub async fn rename_team(
    &self,
    caller: &LocalCaller,
    name: Option<&str>,
  ) -> Result<Value, ApiError> {
    match caller.role {
      TeamRole::Owner => {}
      TeamRole::Launcher => {
        return Err(code_error(
          403,
          "TEAM_ROLE_READ_ONLY",
          "this team role can run profiles but not change the team",
        ));
      }
      _ => {
        return Err(code_error(
          403,
          "TEAM_ACCESS_FORBIDDEN",
          "only the team owner can rename the team",
        ));
      }
    }
    let Some(name) = clean_name(name, 100) else {
      return Err(code_error(400, "VALIDATION_ERROR", "team name is required"));
    };
    let updated = update_json::<TeamInfo, _>(
      self.store.as_ref(),
      crate::local_team::TEAM_KEY,
      |current| {
        let mut next = current.clone();
        next.name = name.clone();
        Ok(next)
      },
    )
    .await?;
    self.invalidate_all();
    self
      .team_info_value(&updated, caller.role, &caller.group_ids)
      .await
  }

  fn member_json(member: &MemberRecord) -> Value {
    json!({
      "userId": member.user_id.clone(),
      "email": member.email.clone(),
      "role": member.role.clone(),
      "groupAccess": member.group_ids.clone(),
    })
  }

  fn require_manager(&self, caller: &LocalCaller, action: &str) -> Result<(), ApiError> {
    if matches!(caller.role, TeamRole::Owner | TeamRole::Admin) {
      return Ok(());
    }
    Err(code_error(
      403,
      "TEAM_ACCESS_FORBIDDEN",
      format!("only the owner or an admin can {action}"),
    ))
  }

  /// Team-changing calls: a launcher's role is read-only, like for objects.
  fn require_writer(&self, caller: &LocalCaller, action: &str) -> Result<(), ApiError> {
    match caller.role {
      TeamRole::Owner | TeamRole::Admin => Ok(()),
      TeamRole::Launcher => Err(code_error(
        403,
        "TEAM_ROLE_READ_ONLY",
        "this team role can run profiles but not change the team",
      )),
      TeamRole::Member => Err(code_error(
        403,
        "TEAM_ACCESS_FORBIDDEN",
        format!("only the owner or an admin can {action}"),
      )),
    }
  }

  pub async fn list_members(&self, caller: &LocalCaller) -> Result<Value, ApiError> {
    self.require_manager(caller, "list members")?;
    let mut members =
      list_json::<MemberRecord>(self.store.as_ref(), &members_prefix(&caller.team.id))
        .await
        .map_err(storage_error)?;
    members.sort_by(|a, b| {
      a.joined_at
        .cmp(&b.joined_at)
        .then_with(|| a.user_id.cmp(&b.user_id))
    });
    Ok(Value::Array(
      members.iter().map(Self::member_json).collect(),
    ))
  }

  fn target_key(team_id: &str, user_id: &str) -> Result<String, ApiError> {
    if !crate::local_team::path_id_valid(user_id) {
      return Err(code_error(404, "TEAM_MEMBER_NOT_FOUND", "member not found"));
    }
    Ok(member_key(team_id, user_id))
  }

  pub async fn set_member_access(
    &self,
    caller: &LocalCaller,
    target_id: &str,
    groups: Option<Vec<String>>,
  ) -> Result<Value, ApiError> {
    self.require_writer(caller, "change member access")?;
    let groups = clean_groups(groups)?;
    if target_id == caller.team.owner_id {
      return Err(code_error(
        403,
        "TEAM_ACCESS_FORBIDDEN",
        "the team owner's access cannot be changed",
      ));
    }
    let key = Self::target_key(&caller.team.id, target_id)?;
    if read_json::<MemberRecord>(self.store.as_ref(), &key)
      .await
      .map_err(storage_error)?
      .is_none()
    {
      return Err(code_error(404, "TEAM_MEMBER_NOT_FOUND", "member not found"));
    }
    let now = time::iso_from_ms(time::now_ms());
    let caller_role = caller.role;
    let caller_id = caller.user_id.clone();
    let updated = update_json::<MemberRecord, _>(self.store.as_ref(), &key, |current| {
      if current.role == "owner" {
        return Err(code_error(
          403,
          "TEAM_ACCESS_FORBIDDEN",
          "the team owner's access cannot be changed",
        ));
      }
      if caller_role == TeamRole::Admin && !matches!(current.role.as_str(), "member" | "launcher") {
        return Err(code_error(
          403,
          "TEAM_ACCESS_FORBIDDEN",
          "an admin can only change the access of members and launchers",
        ));
      }
      let mut next = current.clone();
      next.group_ids = groups.clone();
      next.updated_at = now.clone();
      next.updated_by = Some(caller_id.clone());
      Ok(next)
    })
    .await?;
    self.invalidate_user(target_id);
    let groups_detail = match &updated.group_ids {
      None => json!("all"),
      Some(groups) => json!(groups.len()),
    };
    self
      .record_event(
        &caller.team.id,
        Some(&caller.user_id),
        Some(&caller.email),
        "member.access_change",
        crate::activity::Target::new("member", &updated.user_id, Some(&updated.email)),
        Some(json!({ "groups": groups_detail })),
      )
      .await;
    Ok(Self::member_json(&updated))
  }

  async fn bump_token_version(&self, user_id: &str) -> Result<(), ApiError> {
    let key = user_key(user_id);
    let now = time::iso_from_ms(time::now_ms());
    let result = update_json::<LocalUser, _>(self.store.as_ref(), &key, |current| {
      let mut next = current.clone();
      next.token_version = current.token_version.saturating_add(1);
      next.updated_at = now.clone();
      Ok(next)
    })
    .await;
    match result {
      Ok(_) => Ok(()),
      Err(error) if error.code().as_deref() == Some("TEAM_CONFLICT") => Ok(()),
      Err(error) => Err(error),
    }
  }

  pub async fn set_member_role(
    &self,
    caller: &LocalCaller,
    target_id: &str,
    role_raw: &str,
  ) -> Result<Value, ApiError> {
    self.require_writer(caller, "change member roles")?;
    let new_role = assignable_role(role_raw)?;
    if target_id == caller.team.owner_id {
      return Err(code_error(
        403,
        "TEAM_ACCESS_FORBIDDEN",
        "the team owner's role cannot be changed",
      ));
    }
    let key = Self::target_key(&caller.team.id, target_id)?;
    let existing = read_json::<MemberRecord>(self.store.as_ref(), &key)
      .await
      .map_err(storage_error)?
      .ok_or_else(|| code_error(404, "TEAM_MEMBER_NOT_FOUND", "member not found"))?;
    let previous_role = existing.value.role;
    let now = time::iso_from_ms(time::now_ms());
    let caller_role = caller.role;
    let caller_id = caller.user_id.clone();
    let updated = update_json::<MemberRecord, _>(self.store.as_ref(), &key, |current| {
      if current.role == "owner" {
        return Err(code_error(
          403,
          "TEAM_ACCESS_FORBIDDEN",
          "the team owner's role cannot be changed",
        ));
      }
      if caller_role == TeamRole::Admin
        && (new_role == TeamRole::Admin || !matches!(current.role.as_str(), "member" | "launcher"))
      {
        return Err(code_error(
          403,
          "TEAM_ACCESS_FORBIDDEN",
          "an admin can only switch members and launchers",
        ));
      }
      let mut next = current.clone();
      next.role = role_name(new_role).to_string();
      next.updated_at = now.clone();
      next.updated_by = Some(caller_id.clone());
      Ok(next)
    })
    .await?;
    self.bump_token_version(target_id).await?;
    self.invalidate_user(target_id);
    self
      .record_event(
        &caller.team.id,
        Some(&caller.user_id),
        Some(&caller.email),
        "member.role_change",
        crate::activity::Target::new("member", &updated.user_id, Some(&updated.email)),
        Some(json!({
          "from": previous_role,
          "to": role_name(new_role),
        })),
      )
      .await;
    Ok(Self::member_json(&updated))
  }

  pub async fn remove_member(&self, caller: &LocalCaller, target_id: &str) -> Result<(), ApiError> {
    self.require_writer(caller, "remove members")?;
    if target_id == caller.team.owner_id {
      return Err(code_error(
        403,
        "TEAM_ACCESS_FORBIDDEN",
        "the team owner cannot be removed",
      ));
    }
    let key = Self::target_key(&caller.team.id, target_id)?;
    let target = read_json::<MemberRecord>(self.store.as_ref(), &key)
      .await
      .map_err(storage_error)?
      .ok_or_else(|| code_error(404, "TEAM_MEMBER_NOT_FOUND", "member not found"))?
      .value;
    if target.role == "owner" || (caller.role == TeamRole::Admin && target.role == "admin") {
      return Err(code_error(
        403,
        "TEAM_ACCESS_FORBIDDEN",
        "this member cannot be removed by you",
      ));
    }
    delete_key(self.store.as_ref(), &key)
      .await
      .map_err(storage_error)?;
    self.bump_token_version(target_id).await?;
    self.revoke_user_sessions(target_id).await?;
    self.invalidate_user(target_id);
    // Free the address so the person can be invited again: the account stays
    // for the audit records, but the uniqueness index no longer points at it.
    if let Some(email_lower) = normalize_email(&target.email) {
      let ekey = email_key(&email_lower);
      let points_to_target = read_json::<EmailIndex>(self.store.as_ref(), &ekey)
        .await
        .map_err(storage_error)?
        .is_some_and(|stored| stored.value.user_id == target.user_id);
      if points_to_target {
        delete_key(self.store.as_ref(), &ekey)
          .await
          .map_err(storage_error)?;
      }
    }
    self
      .record_event(
        &caller.team.id,
        Some(&caller.user_id),
        Some(&caller.email),
        "member.remove",
        crate::activity::Target::new("member", &target.user_id, Some(&target.email)),
        None,
      )
      .await;
    Ok(())
  }

  pub async fn create_invite(
    &self,
    caller: &LocalCaller,
    email: &str,
    role_raw: &str,
    group_ids: Option<Vec<String>>,
    expires_in_days: Option<f64>,
  ) -> Result<Value, ApiError> {
    self.require_writer(caller, "invite members")?;
    let role = assignable_role(role_raw)?;
    if caller.role == TeamRole::Admin && role == TeamRole::Admin {
      return Err(code_error(
        403,
        "TEAM_ACCESS_FORBIDDEN",
        "an admin can only invite members and launchers",
      ));
    }
    let Some(normalized) = normalize_email(email) else {
      return Err(code_error(400, "VALIDATION_ERROR", "invalid email"));
    };
    // An address that already has an account cannot redeem an invite (the
    // sign-up is refused with EMAIL_TAKEN), and a second pending invite for
    // the same address would just be a duplicate that can never be used.
    let index_key = email_key(&normalized);
    if read_json::<EmailIndex>(self.store.as_ref(), &index_key)
      .await
      .map_err(storage_error)?
      .is_some()
    {
      return Err(code_error(
        409,
        "EMAIL_TAKEN",
        "an account with this email already exists",
      ));
    }
    let now_ms = time::now_ms();
    let pending = list_json::<InviteRecord>(self.store.as_ref(), &invites_prefix(&caller.team.id))
      .await
      .map_err(storage_error)?;
    if pending.iter().any(|invite| {
      invite.accepted_at.is_none()
        && invite.expires_at_ms > now_ms
        && normalize_email(&invite.email).as_deref() == Some(normalized.as_str())
    }) {
      return Err(code_error(
        409,
        "TEAM_CONFLICT",
        "an invite for this email is already pending",
      ));
    }
    let group_ids = clean_groups(group_ids)?;
    let days = match expires_in_days {
      None => DEFAULT_INVITE_DAYS,
      Some(days)
        if days.is_finite()
          && days.fract() == 0.0
          && (1.0..=MAX_INVITE_DAYS as f64).contains(&days) =>
      {
        days as u64
      }
      Some(_) => {
        return Err(code_error(
          400,
          "VALIDATION_ERROR",
          "expiresInDays must be a whole number from 1 to 90",
        ));
      }
    };
    let token = random_token("", 32);
    let hash = token_hash(&token);
    let invite_id = uuid::Uuid::new_v4().simple().to_string();
    let record = InviteRecord {
      id: invite_id.clone(),
      email: email.trim().to_string(),
      role: role_name(role).to_string(),
      group_ids,
      expires_at_ms: now_ms.saturating_add((days as i64).saturating_mul(86_400_000)),
      created_by: caller.user_id.clone(),
      created_by_email: caller.email.clone(),
      created_at: time::iso_from_ms(now_ms),
      token_hash: hash.clone(),
      accepted_at: None,
      accepted_by: None,
    };
    let ikey = invite_key(&caller.team.id, &invite_id);
    create_json(self.store.as_ref(), &ikey, &record)
      .await
      .map_err(storage_error)?;
    if let Err(error) = create_json(
      self.store.as_ref(),
      &invite_token_key(&hash),
      &InviteTokenIndex {
        invite_id: invite_id.clone(),
      },
    )
    .await
    {
      let _ = delete_key(self.store.as_ref(), &ikey).await;
      return Err(storage_error(error));
    }
    self
      .record_event(
        &caller.team.id,
        Some(&caller.user_id),
        Some(&caller.email),
        "member.invite",
        crate::activity::Target::new("invitation", &invite_id, Some(&record.email)),
        None,
      )
      .await;
    Ok(json!({
      "invite": InviteView::from(&record),
      "token": token,
    }))
  }

  pub async fn list_invites(&self, caller: &LocalCaller) -> Result<Value, ApiError> {
    self.require_manager(caller, "list invites")?;
    let mut invites =
      list_json::<InviteRecord>(self.store.as_ref(), &invites_prefix(&caller.team.id))
        .await
        .map_err(storage_error)?;
    invites.sort_by(|a, b| {
      a.created_at
        .cmp(&b.created_at)
        .then_with(|| a.id.cmp(&b.id))
    });
    let views: Vec<InviteView> = invites.iter().map(InviteView::from).collect();
    Ok(json!({ "invites": views }))
  }

  pub async fn cancel_invite(&self, caller: &LocalCaller, invite_id: &str) -> Result<(), ApiError> {
    self.require_writer(caller, "cancel invites")?;
    if !crate::local_team::path_id_valid(invite_id) {
      return Err(code_error(404, "INVITE_INVALID", "invite not found"));
    }
    let key = invite_key(&caller.team.id, invite_id);
    let invite = read_json::<InviteRecord>(self.store.as_ref(), &key)
      .await
      .map_err(storage_error)?
      .ok_or_else(|| code_error(404, "INVITE_INVALID", "invite not found"))?
      .value;
    if invite.accepted_at.is_some() {
      return Err(code_error(
        400,
        "INVITE_INVALID",
        "invite has already been accepted",
      ));
    }
    if caller.role == TeamRole::Admin && invite.role == "admin" {
      return Err(code_error(
        403,
        "TEAM_ACCESS_FORBIDDEN",
        "an admin cannot cancel an admin invite",
      ));
    }
    delete_key(self.store.as_ref(), &key)
      .await
      .map_err(storage_error)?;
    delete_key(self.store.as_ref(), &invite_token_key(&invite.token_hash))
      .await
      .map_err(storage_error)?;
    self
      .record_event(
        &caller.team.id,
        Some(&caller.user_id),
        Some(&caller.email),
        "invitation.cancel",
        crate::activity::Target::new("invitation", &invite.id, Some(&invite.email)),
        None,
      )
      .await;
    Ok(())
  }

  // --- activity --------------------------------------------------------------

  async fn record_event(
    &self,
    team_id: &str,
    actor_user_id: Option<&str>,
    actor_email: Option<&str>,
    action: &str,
    target: crate::activity::Target,
    detail: Option<Value>,
  ) {
    if let Err(error) = crate::activity::record_server(
      self.store.as_ref(),
      team_id,
      actor_user_id,
      actor_email,
      action,
      target,
      detail,
    )
    .await
    {
      log::warn(
        CONTEXT,
        &format!(
          "Activity event not recorded action={action}: {}",
          error.describe()
        ),
      );
    }
  }

  fn require_activity_reader(&self, caller: &LocalCaller) -> Result<(), ApiError> {
    if matches!(caller.role, TeamRole::Owner | TeamRole::Admin) {
      return Ok(());
    }
    Err(code_error(
      403,
      "TEAM_ACTIVITY_FORBIDDEN",
      "only the team owner or an admin can view team activity",
    ))
  }

  pub async fn activity_page(&self, caller: &LocalCaller, query: &str) -> Result<Value, ApiError> {
    self.require_activity_reader(caller)?;
    let query = crate::activity::parse_query(query)?;
    crate::activity::list(self.store.as_ref(), &caller.team.id, &query).await
  }

  pub async fn activity_csv(&self, caller: &LocalCaller, query: &str) -> Result<String, ApiError> {
    self.require_activity_reader(caller)?;
    let query = crate::activity::parse_query(query)?;
    crate::activity::csv(self.store.as_ref(), &caller.team.id, &query).await
  }

  pub async fn activity_report(
    &self,
    caller: &LocalCaller,
    events: crate::jsval::Field<'_>,
  ) -> Result<Value, ApiError> {
    let accepted = crate::activity::record_client(
      self.store.as_ref(),
      &caller.team.id,
      &caller.user_id,
      &caller.email,
      events,
    )
    .await?;
    Ok(json!({ "accepted": accepted }))
  }

  // --- locks -----------------------------------------------------------------

  pub async fn active_locks(&self, caller: &LocalCaller) -> Result<Value, ApiError> {
    let prefix = format!(
      "{}users/{}/",
      crate::sync::locks::LEASE_ROOT,
      caller.team.owner_id
    );
    let keys = list_keys(self.store.as_ref(), &prefix)
      .await
      .map_err(storage_error)?;
    let now = time::now_ms();
    let limited_groups = caller.group_ids.as_deref();
    let user_prefix = format!("users/{}/", caller.team.owner_id);
    let mut emails: HashMap<String, String> = HashMap::new();
    let mut locks = Vec::new();
    for key in keys {
      let Some(stored) = read_json::<crate::sync::locks::Lease>(self.store.as_ref(), &key)
        .await
        .map_err(storage_error)?
      else {
        continue;
      };
      let lease = stored.value;
      if lease.expires_at_ms <= now {
        continue;
      }
      let relative = key.strip_prefix(&prefix).unwrap_or(&key);
      if let Some(groups) = limited_groups {
        let metadata_relative = relative.strip_suffix("lease.json").unwrap_or(relative);
        let metadata_key = format!("{user_prefix}{metadata_relative}metadata.json");
        let allowed = match profile_group_id(self.store.as_ref(), &metadata_key).await? {
          Some(Some(group)) => groups.iter().any(|allowed| allowed == &group),
          _ => false,
        };
        if !allowed {
          continue;
        }
      }
      let profile_id = lease_profile_id(relative);
      let user_id = lease.sub.clone().unwrap_or_default();
      let email = if let Some(email) = emails.get(&user_id) {
        email.clone()
      } else {
        let email = match read_json::<MemberRecord>(
          self.store.as_ref(),
          &member_key(&caller.team.id, &user_id),
        )
        .await
        .map_err(storage_error)?
        {
          Some(stored) => stored.value.email,
          None => read_json::<LocalUser>(self.store.as_ref(), &user_key(&user_id))
            .await
            .map_err(storage_error)?
            .map(|stored| stored.value.email)
            .unwrap_or_default(),
        };
        emails.insert(user_id.clone(), email.clone());
        email
      };
      locks.push(json!({
        "profileId": profile_id,
        "lockedBy": user_id,
        "lockedByEmail": email,
        "lockedAt": time::iso_from_ms(lease.acquired_at_ms),
        "expiresAt": time::iso_from_ms(lease.expires_at_ms),
        "userId": lease.sub.clone(),
        "email": email,
        "deviceId": lease.device_id,
        "deviceName": lease.device_name,
      }));
    }
    locks.sort_by(|a, b| a["profileId"].as_str().cmp(&b["profileId"].as_str()));
    Ok(Value::Array(locks))
  }
}

/// Deletes revoked or expired sessions, the refresh indexes they still
/// named, and any refresh index whose session no longer exists. Returns the
/// number of sessions removed.
pub async fn prune_expired_sessions(store: &dyn Store, now_ms: i64) -> Result<usize, ApiError> {
  let session_keys = list_keys(store, "_team/sessions/")
    .await
    .map_err(storage_error)?;
  let mut live: HashSet<String> = HashSet::new();
  let mut removed = 0;
  for key in session_keys {
    let Some(stored) = read_json::<SessionRecord>(store, &key)
      .await
      .map_err(storage_error)?
    else {
      continue;
    };
    let session = stored.value;
    let dead = session.revoked_at.is_some() || session.expires_at_ms <= now_ms;
    if !dead {
      live.insert(session.session_id);
      continue;
    }
    delete_key(store, &key).await.map_err(storage_error)?;
    let _ = delete_key(store, &refresh_key(&session.token_hash)).await;
    if let Some(previous) = session.previous_hash.as_deref() {
      let _ = delete_key(store, &refresh_key(previous)).await;
    }
    removed += 1;
  }
  let refresh_keys = list_keys(store, "_team/refresh/")
    .await
    .map_err(storage_error)?;
  for key in refresh_keys {
    let Some(stored) = read_json::<RefreshIndex>(store, &key)
      .await
      .map_err(storage_error)?
    else {
      continue;
    };
    if !live.contains(&stored.value.session_id) {
      let _ = delete_key(store, &key).await;
    }
  }
  Ok(removed)
}

/// Starts the daily sweep of expired/revoked sessions (one pass right away).
pub fn spawn_session_cleanup(local: Arc<LocalAuth>) {
  tokio::spawn(async move {
    let mut ticker = tokio::time::interval(SESSION_CLEANUP_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
      ticker.tick().await;
      match prune_expired_sessions(local.store.as_ref(), time::now_ms()).await {
        Ok(0) => {}
        Ok(count) => log::log(
          CONTEXT,
          &format!("Pruned {count} expired or revoked sessions"),
        ),
        Err(error) => log::warn(
          CONTEXT,
          &format!("Session cleanup failed: {}", error.describe()),
        ),
      }
    }
  });
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn passwords_hash_with_argon2id_and_verify() {
    let hash = hash_password("correct horse battery staple").unwrap();
    assert!(hash.starts_with("$argon2id$"), "{hash}");
    assert!(verify_password(&hash, "correct horse battery staple"));
    assert!(!verify_password(&hash, "correct horse battery stapl"));
    assert!(!verify_password("not-a-phc-string", "anything"));
    let other = hash_password("correct horse battery staple").unwrap();
    assert_ne!(hash, other, "each hash gets its own salt");
  }

  #[test]
  fn password_length_is_checked() {
    assert!(check_password("short").is_err());
    assert!(check_password("twelve chars").is_ok());
    assert!(check_password(&"x".repeat(MIN_PASSWORD_CHARS)).is_ok());
    let long = "x".repeat(MAX_PASSWORD_CHARS + 1);
    assert!(check_password(&long).is_err());
  }

  #[test]
  fn previous_pems_split_on_any_separator() {
    let private = include_str!("../tests/fixtures/test-jwt-private.pem");
    let public = include_str!("../tests/fixtures/test-jwt-public.pem");
    let one = split_pems(private);
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].trim(), private.trim());
    let both = format!("{private}\n,{public}");
    let split = split_pems(&both);
    assert_eq!(split.len(), 2);
    assert!(split[0].starts_with("-----BEGIN PRIVATE KEY-----"));
    assert!(split[1].starts_with("-----BEGIN PUBLIC KEY-----"));
    assert!(split_pems("nope").is_empty());
  }

  #[test]
  fn roles_and_numeric_settings() {
    assert_eq!(assignable_role("admin").unwrap(), TeamRole::Admin);
    assert_eq!(assignable_role("member").unwrap(), TeamRole::Member);
    assert_eq!(assignable_role("launcher").unwrap(), TeamRole::Launcher);
    assert!(assignable_role("owner").is_err());
    assert!(assignable_role("root").is_err());
    assert_eq!(parse_positive("X", None).unwrap(), None);
    assert_eq!(parse_positive("X", Some("5")).unwrap(), Some(5));
    assert!(parse_positive("X", Some("0")).is_err());
    assert!(parse_positive("X", Some("abc")).is_err());
    assert_eq!(parse_non_negative("X", Some("0")).unwrap(), Some(0));
    assert!(parse_non_negative("X", Some("-1")).is_err());
  }

  #[test]
  fn lease_keys_name_their_profile_with_or_without_the_team_prefix() {
    assert_eq!(lease_profile_id("profiles/p1/lease.json"), "p1");
    assert_eq!(lease_profile_id("teams/t1/profiles/p2/lease.json"), "p2");
    assert_eq!(lease_profile_id("weird.json"), "weird.json");
  }

  #[tokio::test]
  async fn active_locks_filters_by_group_and_uses_plain_profile_ids() {
    use crate::auth::{Mode, TeamRole, UserContext};
    use crate::config::Config;
    use crate::store::Store;
    use crate::sync::locks::{LEASE_ROOT, Lease};
    let store = std::sync::Arc::new(crate::memory_store::MemoryStore::default());
    let config = Config {
      sync_public_url: Some("http://127.0.0.1:3929".to_string()),
      sync_jwt_private_key: Some(
        include_str!("../tests/fixtures/test-jwt-private.pem").to_string(),
      ),
      ..Config::default()
    };
    let local = LocalAuth::from_config(store.clone(), &config).unwrap();
    let now = time::now_ms();
    let lease = |device: &str| Lease {
      token: "t".to_string(),
      device_id: device.to_string(),
      device_name: Some(device.to_string()),
      sub: Some("u1".to_string()),
      acquired_at_ms: now,
      expires_at_ms: now + 60_000,
    };
    let raw = store.as_ref();
    for (path, group) in [
      ("profiles/p1/", "g1"),
      ("profiles/p2/", "g2"),
      ("teams/t1/profiles/p3/", "g1"),
    ] {
      let root = format!("{LEASE_ROOT}users/owner1/{path}");
      raw
        .put_object(
          &format!("{root}lease.json"),
          serde_json::to_vec(&lease("dev")).unwrap(),
          "application/json",
          &[],
        )
        .await
        .unwrap();
      raw
        .put_object(
          &format!("users/owner1/{path}metadata.json"),
          b"{}".to_vec(),
          "application/json",
          &[("group-id".to_string(), group.to_string())],
        )
        .await
        .unwrap();
    }
    let team = crate::local_team::TeamInfo {
      id: "t1".to_string(),
      name: "Team".to_string(),
      owner_id: "owner1".to_string(),
      created_at: time::iso_from_ms(now),
    };
    let caller = |groups: Option<Vec<String>>| LocalCaller {
      context: UserContext {
        mode: Mode::Local,
        prefix: "users/owner1/".to_string(),
        profile_limit: 0.0,
        sub: Some("u1".to_string()),
        team_role: Some(TeamRole::Member),
        group_ids: groups.clone(),
      },
      user_id: "u1".to_string(),
      email: "u1@example.test".to_string(),
      name: None,
      role: TeamRole::Member,
      group_ids: groups,
      session_id: "s1".to_string(),
      team: team.clone(),
      token_version: 0,
    };
    let ids_of = |value: &Value| -> Vec<String> {
      value
        .as_array()
        .unwrap()
        .iter()
        .map(|lock| lock["profileId"].as_str().unwrap().to_string())
        .collect()
    };
    let limited = local
      .active_locks(&caller(Some(vec!["g1".to_string()])))
      .await
      .unwrap();
    assert_eq!(ids_of(&limited), ["p1", "p3"]);
    let all = local.active_locks(&caller(None)).await.unwrap();
    assert_eq!(ids_of(&all), ["p1", "p2", "p3"]);
  }

  #[tokio::test]
  async fn sessions_and_refresh_indexes_of_expired_or_revoked_sessions_are_pruned() {
    use crate::local_team::{
      RefreshIndex, SessionRecord, create_json, refresh_key, session_key, token_hash,
    };
    let store = crate::memory_store::MemoryStore::default();
    let now = time::now_ms();
    let record =
      |id: &str, expires: i64, revoked: bool, token: &str, previous: Option<&str>| SessionRecord {
        session_id: id.to_string(),
        user_id: "u1".to_string(),
        device_name: None,
        created_at: time::iso_from_ms(now),
        expires_at_ms: expires,
        last_used_at: time::iso_from_ms(now),
        token_hash: token_hash(token),
        previous_hash: previous.map(token_hash),
        previous_valid_until_ms: None,
        revoked_at: revoked.then(|| time::iso_from_ms(now)),
      };
    let live = record("s-live", now + 60_000, false, "live", Some("live-prev"));
    let expired = record("s-expired", now - 1, false, "expired", Some("expired-prev"));
    let revoked = record("s-revoked", now + 60_000, true, "revoked", None);
    for session in [&live, &expired, &revoked] {
      create_json(&store, &session_key(&session.session_id), session)
        .await
        .unwrap();
    }
    for (token, session) in [
      ("live", "s-live"),
      ("live-prev", "s-live"),
      ("expired", "s-expired"),
      ("expired-prev", "s-expired"),
      ("revoked", "s-revoked"),
      ("orphan", "s-gone"),
    ] {
      create_json(
        &store,
        &refresh_key(&token_hash(token)),
        &RefreshIndex {
          session_id: session.to_string(),
          user_id: "u1".to_string(),
        },
      )
      .await
      .unwrap();
    }
    assert_eq!(prune_expired_sessions(&store, now).await.unwrap(), 2);
    assert!(
      read_json::<SessionRecord>(&store, &session_key("s-live"))
        .await
        .unwrap()
        .is_some()
    );
    for gone in ["s-expired", "s-revoked"] {
      assert!(
        read_json::<SessionRecord>(&store, &session_key(gone))
          .await
          .unwrap()
          .is_none(),
        "{gone}"
      );
    }
    for kept in ["live", "live-prev"] {
      assert!(
        read_json::<RefreshIndex>(&store, &refresh_key(&token_hash(kept)))
          .await
          .unwrap()
          .is_some(),
        "{kept}"
      );
    }
    for gone in ["expired", "expired-prev", "revoked", "orphan"] {
      assert!(
        read_json::<RefreshIndex>(&store, &refresh_key(&token_hash(gone)))
          .await
          .unwrap()
          .is_none(),
        "{gone}"
      );
    }
  }
}
