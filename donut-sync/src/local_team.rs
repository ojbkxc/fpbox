//! The records of the local identity mode, kept in the server's own store.
//!
//! Everything the team needs lives under the reserved `_team/` prefix at the
//! bucket root — outside every `users/…/` namespace, so no object route can
//! reach it, and inside the store the rest of the server already seals at
//! rest. Writes that change an existing record read its ETag and send it back
//! as `If-Match`; records whose key is the uniqueness check are created with
//! `If-None-Match: *`. A 412 means someone else wrote first: updates re-read
//! and retry, creations answer the conflict.

use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::ApiError;
use crate::store::{ListInput, Store, StoreError, Upload, once};
use crate::time;

/// How many times a read-modify-write races before answering a conflict.
const UPDATE_ATTEMPTS: usize = 5;
/// Reads are safe to repeat: a storage connection that dropped mid-body (the
/// S3 test server does this now and then) gets another try.
const READ_ATTEMPTS: usize = 3;
/// Attempts for a conditional create when the store answers with rclone's
/// transient rename error.
const CREATE_ATTEMPTS: usize = 3;
const CONTENT_TYPE: &str = "application/json";

pub const TEAM_ROOT: &str = "_team/";
pub const TEAM_KEY: &str = "_team/team.json";

pub fn sha256_hex(bytes: &[u8]) -> String {
  hex::encode(Sha256::digest(bytes))
}

pub fn email_key(email_lower: &str) -> String {
  format!("_team/emails/{}.json", sha256_hex(email_lower.as_bytes()))
}

pub fn user_key(id: &str) -> String {
  format!("_team/users/{id}.json")
}

pub fn session_key(id: &str) -> String {
  format!("_team/sessions/{id}.json")
}

pub fn refresh_key(token_hash: &str) -> String {
  format!("_team/refresh/{token_hash}.json")
}

pub fn member_key(team_id: &str, user_id: &str) -> String {
  format!("_team/teams/{team_id}/members/{user_id}.json")
}

pub fn members_prefix(team_id: &str) -> String {
  format!("_team/teams/{team_id}/members/")
}

pub fn invite_key(team_id: &str, invite_id: &str) -> String {
  format!("_team/teams/{team_id}/invites/{invite_id}.json")
}

pub fn invites_prefix(team_id: &str) -> String {
  format!("_team/teams/{team_id}/invites/")
}

pub fn invite_token_key(token_hash: &str) -> String {
  format!("_team/invite-tokens/{token_hash}.json")
}

/// A refusal with a `{code, message}` body, the shape the local endpoints use.
pub fn code_error(status: u16, code: &'static str, message: impl Into<String>) -> ApiError {
  ApiError::Http {
    status,
    body: serde_json::json!({ "code": code, "message": message.into() }),
  }
}

pub fn storage_error(error: StoreError) -> ApiError {
  ApiError::Internal(format!("identity storage: {error}"))
}

// --- records ---------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LocalUser {
  pub id: String,
  pub email: String,
  pub email_lower: String,
  pub password_hash: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  #[serde(default)]
  pub is_owner: bool,
  #[serde(default)]
  pub disabled: bool,
  #[serde(default)]
  pub token_version: u64,
  pub created_at: String,
  pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TeamInfo {
  pub id: String,
  pub name: String,
  pub owner_id: String,
  pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MemberRecord {
  pub user_id: String,
  pub email: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  pub role: String,
  #[serde(default)]
  pub group_ids: Option<Vec<String>>,
  pub joined_at: String,
  pub updated_at: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub updated_by: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionRecord {
  pub session_id: String,
  pub user_id: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub device_name: Option<String>,
  pub created_at: String,
  pub expires_at_ms: i64,
  pub last_used_at: String,
  pub token_hash: String,
  #[serde(default)]
  pub previous_hash: Option<String>,
  #[serde(default)]
  pub previous_valid_until_ms: Option<i64>,
  #[serde(default)]
  pub revoked_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RefreshIndex {
  pub session_id: String,
  pub user_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EmailIndex {
  pub user_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InviteRecord {
  pub id: String,
  pub email: String,
  pub role: String,
  #[serde(default)]
  pub group_ids: Option<Vec<String>>,
  pub expires_at_ms: i64,
  pub created_by: String,
  pub created_by_email: String,
  pub created_at: String,
  /// SHA-256 of the one-time token; the token itself is never stored.
  pub token_hash: String,
  #[serde(default)]
  pub accepted_at: Option<String>,
  #[serde(default)]
  pub accepted_by: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InviteTokenIndex {
  pub invite_id: String,
}

/// The wire shape of an invite: no token hash, `expiresAt` as a timestamp.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteView {
  pub id: String,
  pub email: String,
  pub role: String,
  pub group_ids: Option<Vec<String>>,
  pub expires_at: String,
  pub created_at: String,
  pub created_by: String,
  pub created_by_email: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub accepted_at: Option<String>,
}

impl From<&InviteRecord> for InviteView {
  fn from(record: &InviteRecord) -> Self {
    Self {
      id: record.id.clone(),
      email: record.email.clone(),
      role: record.role.clone(),
      group_ids: record.group_ids.clone(),
      expires_at: time::iso_from_ms(record.expires_at_ms),
      created_at: record.created_at.clone(),
      created_by: record.created_by.clone(),
      created_by_email: record.created_by_email.clone(),
      accepted_at: record.accepted_at.clone(),
    }
  }
}

// --- storage primitives ----------------------------------------------------

/// A record as read, with the ETag a conditional write needs.
pub struct Stored<T> {
  pub value: T,
  pub etag: Option<String>,
}

fn is_transient(error: &StoreError) -> bool {
  match error {
    StoreError::Transport(_) => true,
    StoreError::Service { status, .. } => matches!(status, 408 | 429 | 500 | 502 | 503 | 504),
    _ => false,
  }
}

async fn read_json_once<T: DeserializeOwned>(
  store: &dyn Store,
  key: &str,
) -> Result<Option<Stored<T>>, StoreError> {
  match store.get_object(key).await {
    Ok(download) => {
      let etag = download.head.etag.clone();
      let body = crate::store::collect(download.body).await?;
      let value = serde_json::from_slice::<T>(&body)
        .map_err(|e| StoreError::Corrupt(format!("{key}: {e}")))?;
      Ok(Some(Stored { value, etag }))
    }
    Err(StoreError::NotFound) => Ok(None),
    Err(error) => Err(error),
  }
}

pub async fn read_json<T: DeserializeOwned>(
  store: &dyn Store,
  key: &str,
) -> Result<Option<Stored<T>>, StoreError> {
  let mut attempt = 1;
  loop {
    match read_json_once::<T>(store, key).await {
      Err(error) if is_transient(&error) && attempt < READ_ATTEMPTS => {
        tokio::time::sleep(std::time::Duration::from_millis(20 * attempt as u64)).await;
        attempt += 1;
      }
      result => return result,
    }
  }
}

pub fn is_precondition(error: &StoreError) -> bool {
  matches!(error, StoreError::Service { status: 412, .. })
}

fn body_of<T: Serialize>(value: &T) -> Result<Vec<u8>, StoreError> {
  serde_json::to_vec(value).map_err(|e| StoreError::Transport(format!("record: {e}")))
}

/// rclone's `serve s3` on Windows can answer a conditional create in a
/// directory it is creating under concurrent load with 500 `InternalError`
/// (`Dir.Rename error: file does not exist`) and leave no object behind.
/// Only that exact answer is retried, and only for an `If-None-Match: *`
/// create; any other 500, or this one once retries run out, is still a 500.
fn is_rclone_create_race(error: &StoreError) -> bool {
  matches!(
    error,
    StoreError::Service { status: 500, code, message }
      if code == "InternalError" && message == "Internal Error"
  )
}

async fn put_raw(
  store: &dyn Store,
  key: &str,
  body: Vec<u8>,
  if_match: Option<&str>,
  if_none_match: bool,
) -> Result<(), StoreError> {
  let length = body.len() as u64;
  let mut attempt = 1;
  let mut after_transient = false;
  loop {
    let result = store
      .put_object_stream(
        key,
        once(body.clone()),
        Upload {
          length,
          content_type: Some(CONTENT_TYPE),
          metadata: &[],
          if_match,
          if_none_match,
        },
      )
      .await;
    match result {
      Err(error)
        if if_none_match
          && attempt < CREATE_ATTEMPTS
          && (is_rclone_create_race(&error) || matches!(error, StoreError::Transport(_))) =>
      {
        after_transient = true;
        tokio::time::sleep(std::time::Duration::from_millis(20 * attempt as u64)).await;
        attempt += 1;
      }
      // rclone can also answer `If-None-Match: *` with 412 for a key it never
      // wrote. Check: a missing object is retried; the same bytes after a
      // transient retry mean the first write landed; different bytes are a
      // real conflict and stay a 412. The landed check also runs on the last
      // attempt, where a retry is no longer possible.
      Err(error) if if_none_match && is_precondition(&error) => {
        match store.get_object_text(key).await {
          Ok(existing) if after_transient && existing.as_bytes() == body.as_slice() => {
            return Ok(());
          }
          Err(StoreError::NotFound) if attempt < CREATE_ATTEMPTS => {
            tokio::time::sleep(std::time::Duration::from_millis(20 * attempt as u64)).await;
            attempt += 1;
          }
          _ => return Err(error),
        }
      }
      result => return result,
    }
  }
}

/// Create a record only when its key is free; 412 when it exists.
pub async fn create_json<T: Serialize>(
  store: &dyn Store,
  key: &str,
  value: &T,
) -> Result<(), StoreError> {
  let body = body_of(value)?;
  put_raw(store, key, body, None, true).await
}

/// Replace a record only while it is still at `etag`; 412 when someone wrote.
pub async fn replace_json<T: Serialize>(
  store: &dyn Store,
  key: &str,
  value: &T,
  etag: Option<&str>,
) -> Result<(), StoreError> {
  let body = body_of(value)?;
  put_raw(store, key, body, etag, etag.is_none()).await
}

/// Read-modify-write a record until it sticks. The closure sees the value it
/// would be changing and answers the next value, or the refusal to return.
pub async fn update_json<T, F>(store: &dyn Store, key: &str, mutate: F) -> Result<T, ApiError>
where
  T: Serialize + DeserializeOwned,
  F: Fn(&T) -> Result<T, ApiError>,
{
  for _ in 0..UPDATE_ATTEMPTS {
    let Some(stored) = read_json::<T>(store, key).await.map_err(storage_error)? else {
      return Err(code_error(409, "TEAM_CONFLICT", "the record disappeared"));
    };
    let next = mutate(&stored.value)?;
    let body = body_of(&next).map_err(storage_error)?;
    match put_raw(store, key, body, stored.etag.as_deref(), false).await {
      Ok(()) => return Ok(next),
      Err(error) if is_precondition(&error) => continue,
      Err(error) => return Err(storage_error(error)),
    }
  }
  Err(code_error(
    409,
    "TEAM_CONFLICT",
    "the record kept changing while it was being updated",
  ))
}

pub async fn delete_key(store: &dyn Store, key: &str) -> Result<(), StoreError> {
  match store.delete_object(key).await {
    Ok(_) | Err(StoreError::NotFound) => Ok(()),
    Err(error) => Err(error),
  }
}

pub(crate) async fn list_page(
  store: &dyn Store,
  input: &ListInput,
) -> Result<crate::store::ListOutput, StoreError> {
  let mut attempt = 1;
  loop {
    match store.list_objects_v2(input).await {
      Err(error) if is_transient(&error) && attempt < READ_ATTEMPTS => {
        tokio::time::sleep(std::time::Duration::from_millis(20 * attempt as u64)).await;
        attempt += 1;
      }
      result => return result,
    }
  }
}

pub async fn list_keys(store: &dyn Store, prefix: &str) -> Result<Vec<String>, StoreError> {
  let mut keys = Vec::new();
  let mut token: Option<String> = None;
  loop {
    let page = list_page(
      store,
      &ListInput {
        prefix: Some(prefix.to_string()),
        max_keys: Some("1000".to_string()),
        continuation_token: token.clone(),
        delimiter: None,
        start_after: None,
      },
    )
    .await?;
    for object in page.contents {
      keys.push(object.key);
    }
    token = page.next_continuation_token;
    if token.is_none() {
      break;
    }
  }
  Ok(keys)
}

pub async fn list_json<T: DeserializeOwned>(
  store: &dyn Store,
  prefix: &str,
) -> Result<Vec<T>, StoreError> {
  let mut items = Vec::new();
  for key in list_keys(store, prefix).await? {
    if let Some(stored) = read_json::<T>(store, &key).await? {
      items.push(stored.value);
    }
  }
  Ok(items)
}

// --- identity values -------------------------------------------------------

/// The canonical form of an e-mail address, or `None` when it cannot be one.
pub fn normalize_email(raw: &str) -> Option<String> {
  let trimmed = raw.trim();
  if trimmed.len() < 3 || trimmed.len() > 254 {
    return None;
  }
  if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
    return None;
  }
  let (local, domain) = trimmed.split_once('@')?;
  if local.is_empty() || domain.is_empty() || domain.contains('@') || !domain.contains('.') {
    return None;
  }
  Some(trimmed.to_ascii_lowercase())
}

/// A short readable name from a request, without control characters.
pub fn clean_name(raw: Option<&str>, max: usize) -> Option<String> {
  let name: String = raw?.chars().filter(|c| !c.is_control()).take(max).collect();
  let name = name.trim();
  (!name.is_empty()).then(|| name.to_string())
}

/// A fresh random token of `bytes` bytes, base64url without padding.
pub fn random_token(prefix: &str, bytes: usize) -> String {
  let mut raw = vec![0u8; bytes];
  for byte in &mut raw {
    *byte = rand::random();
  }
  format!(
    "{prefix}{}",
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, raw)
  )
}

/// The hash a refresh or invite token is stored under.
pub fn token_hash(token: &str) -> String {
  sha256_hex(token.as_bytes())
}

/// Whether `id` can be one path segment / group id (same rule as the client
/// and `auth::group_id_valid`).
pub fn path_id_valid(id: &str) -> bool {
  (1..=128).contains(&id.len())
    && id
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Checked group access: `None` is every group; a list is deduplicated and
/// every id must be valid, at most 500 of them.
pub fn clean_groups(groups: Option<Vec<String>>) -> Result<Option<Vec<String>>, ApiError> {
  let Some(groups) = groups else {
    return Ok(None);
  };
  let mut seen = std::collections::HashSet::new();
  let groups: Vec<String> = groups
    .into_iter()
    .map(|id| id.trim().to_string())
    .filter(|id| seen.insert(id.clone()))
    .collect();
  if groups.len() > 500 || !groups.iter().all(|id| path_id_valid(id)) {
    return Err(code_error(
      400,
      "TEAM_ACCESS_INVALID",
      "groupAccess must be a list of valid group ids",
    ));
  }
  Ok(Some(groups))
}

/// The first owner and the team they own, created together. The team record
/// is written last with `If-None-Match: *`: that one creation is the race
/// that decides who bootstrapped the server, and a loser undoes its records.
pub async fn bootstrap_owner(
  store: &Arc<dyn Store>,
  email: &str,
  password_hash: &str,
  name: Option<&str>,
  team_name: Option<&str>,
) -> Result<(LocalUser, TeamInfo, MemberRecord), ApiError> {
  let Some(email_lower) = normalize_email(email) else {
    return Err(code_error(400, "VALIDATION_ERROR", "invalid email"));
  };
  let now = time::iso_from_ms(time::now_ms());
  let user_id = uuid::Uuid::new_v4().simple().to_string();
  let team_id = uuid::Uuid::new_v4().simple().to_string();
  let display_name = clean_name(name, 80);
  let user = LocalUser {
    id: user_id.clone(),
    email: email.trim().to_string(),
    email_lower: email_lower.clone(),
    password_hash: password_hash.to_string(),
    name: display_name.clone(),
    is_owner: true,
    disabled: false,
    token_version: 0,
    created_at: now.clone(),
    updated_at: now.clone(),
  };
  let default_team = match &display_name {
    Some(name) => format!("{name}'s team"),
    None => format!("{}'s team", email_lower.split('@').next().unwrap_or("Team")),
  };
  let team = TeamInfo {
    id: team_id.clone(),
    name: clean_name(team_name, 100).unwrap_or(default_team),
    owner_id: user_id.clone(),
    created_at: now.clone(),
  };
  let member = MemberRecord {
    user_id: user_id.clone(),
    email: user.email.clone(),
    name: display_name,
    role: "owner".to_string(),
    group_ids: None,
    joined_at: now.clone(),
    updated_at: now,
    updated_by: None,
  };

  let ekey = email_key(&email_lower);
  create_json(store.as_ref(), &user_key(&user_id), &user)
    .await
    .map_err(storage_error)?;
  match create_json(
    store.as_ref(),
    &ekey,
    &EmailIndex {
      user_id: user_id.clone(),
    },
  )
  .await
  {
    Ok(()) => {}
    Err(error) if is_precondition(&error) => {
      let _ = delete_key(store.as_ref(), &user_key(&user_id)).await;
      return Err(code_error(
        409,
        "EMAIL_TAKEN",
        "an account with this email exists",
      ));
    }
    Err(error) => {
      let _ = delete_key(store.as_ref(), &user_key(&user_id)).await;
      return Err(storage_error(error));
    }
  }
  let mkey = member_key(&team_id, &user_id);
  if let Err(error) = create_json(store.as_ref(), &mkey, &member).await {
    let _ = delete_key(store.as_ref(), &ekey).await;
    let _ = delete_key(store.as_ref(), &user_key(&user_id)).await;
    return Err(storage_error(error));
  }
  match create_json(store.as_ref(), TEAM_KEY, &team).await {
    Ok(()) => Ok((user, team, member)),
    Err(error) if is_precondition(&error) => {
      // Someone else created the team first; leave no half account behind.
      let _ = delete_key(store.as_ref(), &mkey).await;
      let _ = delete_key(store.as_ref(), &ekey).await;
      let _ = delete_key(store.as_ref(), &user_key(&user_id)).await;
      Err(code_error(
        409,
        "ALREADY_BOOTSTRAPPED",
        "this server already has an owner",
      ))
    }
    Err(error) => {
      let _ = delete_key(store.as_ref(), &mkey).await;
      let _ = delete_key(store.as_ref(), &ekey).await;
      let _ = delete_key(store.as_ref(), &user_key(&user_id)).await;
      Err(storage_error(error))
    }
  }
}

// --- create-owner command --------------------------------------------------

pub const CREATE_OWNER_COMMAND: &str = "create-owner";

fn arg_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
  let position = args.iter().position(|arg| arg == name)?;
  args.get(position + 1).map(String::as_str)
}

fn usage() -> &'static str {
  "Usage: donut-sync create-owner --email EMAIL [--name NAME] [--team-name NAME]\nThe password is read from SYNC_OWNER_PASSWORD or one line on stdin (at least 12 characters)."
}

/// `donut-sync create-owner`: the operator's way to create the first owner
/// without exposing bootstrap to the network. Uses the same storage records
/// and the same store (sealed when `SYNC_AT_REST_KEY` is set).
pub async fn run_create_owner(config: &crate::config::Config, args: &[String]) -> i32 {
  if !config.local_identity() {
    eprintln!("SYNC_AUTH_MODE=local is required for create-owner");
    return 1;
  }
  let Some(email) = arg_value(args, "--email") else {
    eprintln!("{}", usage());
    return 1;
  };
  if normalize_email(email).is_none() {
    eprintln!("Not a valid email address: {email}");
    return 1;
  }
  let name = arg_value(args, "--name");
  let team_name = arg_value(args, "--team-name");
  let password = match std::env::var("SYNC_OWNER_PASSWORD") {
    Ok(value) if !value.is_empty() => value,
    _ => {
      eprintln!("Enter the owner's password (at least 12 characters):");
      let mut line = String::new();
      if std::io::stdin().read_line(&mut line).is_err() {
        eprintln!("Could not read the password from stdin");
        return 1;
      }
      line.trim_end_matches(['\r', '\n']).to_string()
    }
  };
  if password.chars().count() < crate::local_auth::MIN_PASSWORD_CHARS {
    eprintln!(
      "The password must be at least {} characters",
      crate::local_auth::MIN_PASSWORD_CHARS
    );
    return 1;
  }
  let raw = match crate::raw_store(config) {
    Ok(store) => store,
    Err(message) => {
      eprintln!("{message}");
      return 1;
    }
  };
  if matches!(raw.head_bucket().await, Err(StoreError::NotFound))
    && let Err(error) = raw.create_bucket().await
  {
    eprintln!("Could not create the bucket: {error}");
    return 1;
  }
  let keyring = match config
    .at_rest_key
    .as_deref()
    .map(crate::at_rest::Keyring::parse)
    .transpose()
  {
    Ok(keyring) => keyring.map(Arc::new),
    Err(message) => {
      eprintln!("{message}");
      return 1;
    }
  };
  let store: Arc<dyn Store> = crate::served_store(Arc::new(raw), keyring.as_ref());
  let hash = match crate::local_auth::hash_password(&password) {
    Ok(hash) => hash,
    Err(message) => {
      eprintln!("Could not hash the password: {message}");
      return 1;
    }
  };
  match bootstrap_owner(&store, email, &hash, name, team_name).await {
    Ok((user, team, _)) => {
      println!(
        "Created owner {} (user {}, team {} \"{}\")",
        user.email, user.id, team.id, team.name
      );
      0
    }
    Err(error) => {
      eprintln!("{}", error.describe());
      1
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::atomic::{AtomicUsize, Ordering};

  #[test]
  fn emails_are_normalized_and_checked() {
    assert_eq!(
      normalize_email("  Owner@Example.COM "),
      Some("owner@example.com".to_string())
    );
    for bad in [
      "",
      "a",
      "no-at.example.com",
      "@example.com",
      "a@",
      "a@b",
      "a@b@c.com",
      "a b@c.com",
      "a@b .com",
    ] {
      assert_eq!(normalize_email(bad), None, "{bad}");
    }
  }

  #[test]
  fn group_access_is_cleaned_and_validated() {
    assert_eq!(clean_groups(None).unwrap(), None);
    assert_eq!(
      clean_groups(Some(vec![
        "g1".to_string(),
        "g1".to_string(),
        "__ungrouped__".to_string(),
      ]))
      .unwrap(),
      Some(vec!["g1".to_string(), "__ungrouped__".to_string()])
    );
    assert!(clean_groups(Some(vec!["bad/id".to_string()])).is_err());
    assert!(clean_groups(Some(vec![String::new()])).is_err());
    let many: Vec<String> = (0..501).map(|i| format!("g{i}")).collect();
    assert!(clean_groups(Some(many)).is_err());
    assert!(path_id_valid("a-b_1"));
    assert!(!path_id_valid(""));
    assert!(!path_id_valid("a.b"));
  }

  #[test]
  fn tokens_and_names() {
    let token = random_token("rt_", 32);
    assert!(token.starts_with("rt_"));
    assert_eq!(token.len(), 3 + 43);
    assert_ne!(token, random_token("rt_", 32));
    assert_eq!(token_hash("abc").len(), 64);
    assert_eq!(
      clean_name(Some("  A\u{0007}lice  "), 80),
      Some("Alice".to_string())
    );
    assert_eq!(clean_name(Some("   "), 80), None);
    assert_eq!(clean_name(Some("abcdef"), 3), Some("abc".to_string()));
  }

  #[test]
  fn only_rclones_transient_create_race_is_recognised() {
    let rclone = StoreError::Service {
      status: 500,
      code: "InternalError".to_string(),
      message: "Internal Error".to_string(),
    };
    assert!(is_rclone_create_race(&rclone));
    for other in [
      StoreError::Service {
        status: 500,
        code: "InternalError".to_string(),
        message: "We encountered an internal error. Please try again.".to_string(),
      },
      StoreError::Service {
        status: 500,
        code: "something_else".to_string(),
        message: "Internal Error".to_string(),
      },
      StoreError::Service {
        status: 503,
        code: "InternalError".to_string(),
        message: "Internal Error".to_string(),
      },
      StoreError::Service {
        status: 412,
        code: "PreconditionFailed".to_string(),
        message: "At least one of the pre-conditions you specified did not hold".to_string(),
      },
      StoreError::Transport("connection reset".to_string()),
      StoreError::NotFound,
    ] {
      assert!(!is_rclone_create_race(&other), "{other:?}");
    }
  }

  fn rclone_internal_error() -> StoreError {
    StoreError::Service {
      status: 500,
      code: "InternalError".to_string(),
      message: "Internal Error".to_string(),
    }
  }

  fn precondition() -> StoreError {
    StoreError::Service {
      status: 412,
      code: "PreconditionFailed".to_string(),
      message: String::new(),
    }
  }

  fn fail_first(store: &crate::memory_store::MemoryStore, error: StoreError) -> Arc<AtomicUsize> {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let error = std::sync::Mutex::new(Some(error));
    store.put_hook.lock().unwrap().replace(Box::new(move |_| {
      counted.fetch_add(1, Ordering::SeqCst);
      error.lock().unwrap().take()
    }));
    calls
  }

  #[tokio::test]
  async fn a_false_precondition_on_a_missing_create_is_retried() {
    let store = crate::memory_store::MemoryStore::default();
    let calls = fail_first(&store, precondition());
    let body = serde_json::json!({ "user_id": "u1" });
    let result = create_json(&store, "_team/emails/x.json", &body).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 2, "one retry");
    assert_eq!(
      store.get_object_text("_team/emails/x.json").await.unwrap(),
      "{\"user_id\":\"u1\"}"
    );
  }

  #[tokio::test]
  async fn a_precondition_for_different_content_stays_a_conflict() {
    let store = crate::memory_store::MemoryStore::default();
    store
      .put_object(
        "_team/emails/x.json",
        b"{\"user_id\":\"other\"}".to_vec(),
        "application/json",
        &[],
      )
      .await
      .unwrap();
    let result = create_json(
      &store,
      "_team/emails/x.json",
      &serde_json::json!({"user_id": "me"}),
    )
    .await;
    let error = result.unwrap_err();
    assert!(is_precondition(&error), "{error:?}");
    assert_eq!(
      store.get_object_text("_team/emails/x.json").await.unwrap(),
      "{\"user_id\":\"other\"}"
    );
  }

  #[tokio::test]
  async fn a_transient_500_that_landed_is_not_a_conflict_after_retry() {
    let store = crate::memory_store::MemoryStore::default();
    let body = serde_json::json!({ "user_id": "u1" });
    create_json(&store, "_team/emails/x.json", &body)
      .await
      .unwrap();
    let calls = fail_first(&store, rclone_internal_error());
    let result = create_json(&store, "_team/emails/x.json", &body).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 2, "retry sees its own bytes");
  }

  #[tokio::test]
  async fn a_persistent_500_is_still_returned_after_the_bounded_retries() {
    let store = crate::memory_store::MemoryStore::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    store.put_hook.lock().unwrap().replace(Box::new(move |_| {
      counted.fetch_add(1, Ordering::SeqCst);
      Some(rclone_internal_error())
    }));
    let result = create_json(&store, "_team/emails/x.json", &serde_json::json!({"u": 1})).await;
    let error = result.unwrap_err();
    assert!(is_rclone_create_race(&error), "{error:?}");
    assert_eq!(calls.load(Ordering::SeqCst), CREATE_ATTEMPTS);
  }

  #[tokio::test]
  async fn a_transport_error_on_a_create_is_retried() {
    let store = crate::memory_store::MemoryStore::default();
    let calls = fail_first(
      &store,
      StoreError::Transport("connection reset by peer".to_string()),
    );
    let body = serde_json::json!({ "user_id": "u1" });
    let result = create_json(&store, "_team/emails/t.json", &body).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 2, "one retry");
    assert_eq!(
      store.get_object_text("_team/emails/t.json").await.unwrap(),
      "{\"user_id\":\"u1\"}"
    );
  }

  #[tokio::test]
  async fn a_transport_error_after_the_write_landed_is_confirmed_on_retry() {
    let store = crate::memory_store::MemoryStore::default();
    store.put_lands_on_error.store(true, Ordering::SeqCst);
    let calls = fail_first(
      &store,
      StoreError::Transport("connection closed before the answer".to_string()),
    );
    let body = serde_json::json!({ "user_id": "u1" });
    let result = create_json(&store, "_team/emails/t.json", &body).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 2, "retry sees its own bytes");
    assert_eq!(
      store.get_object_text("_team/emails/t.json").await.unwrap(),
      "{\"user_id\":\"u1\"}"
    );
  }

  #[tokio::test]
  async fn a_landed_write_on_the_last_attempt_is_still_confirmed() {
    let store = crate::memory_store::MemoryStore::default();
    store.put_lands_on_error.store(true, Ordering::SeqCst);
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    // Two transient errors that both landed, then the third attempt finds the
    // object already there (412) - the landed check must still accept our
    // own bytes.
    store.put_hook.lock().unwrap().replace(Box::new(move |_| {
      let call = counted.fetch_add(1, Ordering::SeqCst) + 1;
      (call <= 2).then(|| StoreError::Transport("reset".to_string()))
    }));
    let body = serde_json::json!({ "user_id": "u1" });
    let result = create_json(&store, "_team/emails/t.json", &body).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(calls.load(Ordering::SeqCst), CREATE_ATTEMPTS);
  }

  #[test]
  fn invite_wire_shape_hides_the_token_hash() {
    let record = InviteRecord {
      id: "i1".to_string(),
      email: "a@example.test".to_string(),
      role: "member".to_string(),
      group_ids: None,
      expires_at_ms: 0,
      created_by: "u1".to_string(),
      created_by_email: "o@example.test".to_string(),
      created_at: "2026-01-01T00:00:00.000Z".to_string(),
      token_hash: "secret".to_string(),
      accepted_at: None,
      accepted_by: None,
    };
    let view = serde_json::to_value(InviteView::from(&record)).unwrap();
    assert_eq!(view["expiresAt"], "1970-01-01T00:00:00.000Z");
    assert!(view["groupIds"].is_null());
    assert!(view.get("tokenHash").is_none());
  }
}
