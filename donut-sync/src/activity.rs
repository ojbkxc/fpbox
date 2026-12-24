//! The team activity log: what members and the server did in the team.
//!
//! Every report is one object under `_team/activity/{teamId}/`, named
//! `{inv(seq):013}-{uuid8}.json`, so an ascending key listing is newest first.
//! `seq` is the item's numeric id: milliseconds, raised by one when the clock
//! does not move. A page reads keys from the cursor on and filters items.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::jsval::Field;
use crate::local_team::{code_error, create_json, list_page, read_json, storage_error};
use crate::store::{ListInput, Store};
use crate::time;

pub const PRUNE_COMMAND: &str = "prune-activity";
pub const RETENTION_ENV: &str = "SYNC_ACTIVITY_RETENTION_DAYS";
/// How often the server prunes the activity log when retention is enabled.
pub const RETENTION_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// 10^13 - 1: every millisecond timestamp has 13 digits.
pub const REVERSE_BASE: i64 = 9_999_999_999_999;
const PREFIX: &str = "_team/activity/";
const MAX_BODY_EVENTS: usize = 50;
const MAX_ACTION: usize = 64;
const MAX_TARGET_ID: usize = 128;
const MAX_TARGET_NAME: usize = 200;
const MAX_ACTOR_ID: usize = 128;
const MAX_CURSOR_LEN: usize = 15;
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;
/// Upper bound for a retention period or `--days` value (100 years). Keeps the
/// millisecond cutoff far from i64 arithmetic limits.
pub const MAX_RETENTION_DAYS: u64 = 36_500;

/// The target types activity can name (and filters accept).
pub const TARGET_TYPES: [&str; 9] = [
  "profile",
  "proxy",
  "group",
  "vpn",
  "extension",
  "template",
  "status",
  "member",
  "invitation",
];

/// What a member may report from the client. Team membership events
/// (`member.*`, `invitation.*`) are recorded only by the server, so a member
/// cannot forge audit entries for them.
pub const CLIENT_TARGET_TYPES: [&str; 7] = [
  "profile",
  "proxy",
  "group",
  "vpn",
  "extension",
  "template",
  "status",
];

static LAST_SEQ: AtomicI64 = AtomicI64::new(0);

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Actor {
  pub user_id: Option<String>,
  #[serde(default)]
  pub email: Option<String>,
  pub kind: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Target {
  #[serde(rename = "type")]
  pub kind: Option<String>,
  pub id: Option<String>,
  #[serde(default)]
  pub name: Option<String>,
}

impl Target {
  pub fn new(kind: &str, id: &str, name: Option<&str>) -> Self {
    Self {
      kind: Some(kind.to_string()),
      id: Some(id.to_string()),
      name: name.map(str::to_string),
    }
  }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ActivityItem {
  pub id: i64,
  pub at: String,
  pub actor: Actor,
  pub action: String,
  pub target: Target,
  #[serde(default)]
  pub detail: Option<Value>,
  pub source: String,
}

#[derive(Serialize, Deserialize)]
struct Batch {
  events: Vec<ActivityItem>,
}

#[derive(Default, Clone, Debug)]
pub struct Filter {
  pub action: Option<String>,
  pub actor_user_id: Option<String>,
  pub target_type: Option<String>,
  pub since_ms: Option<i64>,
}

impl Filter {
  fn matches(&self, item: &ActivityItem) -> bool {
    if let Some(action) = &self.action {
      let matched = match action.strip_suffix(".*") {
        Some(kind) => item.action.split('.').next() == Some(kind),
        None => item.action == *action,
      };
      if !matched {
        return false;
      }
    }
    if let Some(actor) = &self.actor_user_id
      && item.actor.user_id.as_deref() != Some(actor.as_str())
    {
      return false;
    }
    if let Some(target_type) = &self.target_type
      && item.target.kind.as_deref() != Some(target_type.as_str())
    {
      return false;
    }
    if let Some(since) = self.since_ms {
      let at = time::parse_rfc3339_ms(&item.at).unwrap_or(i64::MIN);
      if at < since {
        return false;
      }
    }
    true
  }
}

#[derive(Debug, Clone)]
pub struct Query {
  pub cursor: Option<i64>,
  pub limit: usize,
  pub filter: Filter,
}

fn invalid(message: &str) -> ApiError {
  code_error(400, "TEAM_ACTIVITY_INVALID", message)
}

fn word(text: &str) -> bool {
  !text.is_empty()
    && text
      .bytes()
      .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
}

fn action_valid(action: &str, allow_wildcard: bool) -> bool {
  action.len() <= MAX_ACTION
    && action
      .split_once('.')
      .is_some_and(|(kind, verb)| word(kind) && ((verb == "*" && allow_wildcard) || word(verb)))
}

pub fn parse_query(query: &str) -> Result<Query, ApiError> {
  let mut cursor_raw = None;
  let mut limit_raw = None;
  let mut action = None;
  let mut actor = None;
  let mut target_type = None;
  let mut since = None;
  for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
    let value = value.into_owned();
    match name.as_ref() {
      "cursor" if cursor_raw.is_none() => cursor_raw = Some(value),
      "limit" if limit_raw.is_none() => limit_raw = Some(value),
      "action" if action.is_none() => action = Some(value),
      "actorUserId" if actor.is_none() => actor = Some(value),
      "targetType" if target_type.is_none() => target_type = Some(value),
      "since" if since.is_none() => since = Some(value),
      _ => {}
    }
  }
  let cursor = match cursor_raw.filter(|value| !value.is_empty()) {
    None => None,
    Some(raw) => {
      if raw.len() > MAX_CURSOR_LEN || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid("invalid cursor"));
      }
      Some(raw.parse::<i64>().map_err(|_| invalid("invalid cursor"))?)
    }
  };
  let limit = match limit_raw.filter(|value| !value.is_empty()) {
    None => DEFAULT_LIMIT,
    Some(raw) => {
      let parsed = raw.parse::<usize>().map_err(|_| invalid("invalid limit"))?;
      if !(1..=MAX_LIMIT).contains(&parsed) {
        return Err(invalid("invalid limit"));
      }
      parsed
    }
  };
  let action = match action.filter(|value| !value.is_empty()) {
    None => None,
    Some(value) => {
      if !action_valid(&value, true) {
        return Err(invalid("invalid action filter"));
      }
      Some(value)
    }
  };
  let actor_user_id = match actor.filter(|value| !value.is_empty()) {
    None => None,
    Some(value) => {
      if value.len() > MAX_ACTOR_ID
        || !value
          .bytes()
          .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
      {
        return Err(invalid("invalid actorUserId filter"));
      }
      Some(value)
    }
  };
  let target_type = match target_type.filter(|value| !value.is_empty()) {
    None => None,
    Some(value) => {
      if !TARGET_TYPES.contains(&value.as_str()) {
        return Err(invalid("invalid targetType filter"));
      }
      Some(value)
    }
  };
  let since_ms = match since.filter(|value| !value.is_empty()) {
    None => None,
    Some(value) => {
      Some(time::parse_rfc3339_ms(&value).ok_or_else(|| invalid("invalid since filter"))?)
    }
  };
  Ok(Query {
    cursor,
    limit,
    filter: Filter {
      action,
      actor_user_id,
      target_type,
      since_ms,
    },
  })
}

pub fn activity_prefix(team_id: &str) -> String {
  format!("{PREFIX}{team_id}/")
}

fn reverse(seq: i64) -> i64 {
  REVERSE_BASE.saturating_sub(seq)
}

fn batch_key(team_id: &str, min_seq: i64) -> String {
  let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
  format!(
    "{}{:013}-{suffix}.json",
    activity_prefix(team_id),
    reverse(min_seq)
  )
}

fn reserve_seq(count: usize) -> i64 {
  let now = time::now_ms();
  let mut last = LAST_SEQ.load(Ordering::Relaxed);
  loop {
    let start = now.max(last.saturating_add(1));
    let end = start.saturating_add(count as i64 - 1);
    match LAST_SEQ.compare_exchange_weak(last, end, Ordering::AcqRel, Ordering::Relaxed) {
      Ok(_) => return start,
      Err(current) => last = current,
    }
  }
}

async fn store_items(
  store: &dyn Store,
  team_id: &str,
  items: &[ActivityItem],
) -> Result<(), ApiError> {
  if items.is_empty() {
    return Ok(());
  }
  let min = items.iter().map(|item| item.id).min().unwrap_or(0);
  let key = batch_key(team_id, min);
  let mut events = items.to_vec();
  events.sort_by_key(|item| std::cmp::Reverse(item.id));
  create_json(store, &key, &Batch { events })
    .await
    .map_err(storage_error)
}

/// Validates and appends client-reported events from one report.
pub async fn record_client(
  store: &dyn Store,
  team_id: &str,
  actor_user_id: &str,
  actor_email: &str,
  events: Field<'_>,
) -> Result<usize, ApiError> {
  let Some(list) = events.as_array() else {
    return Err(invalid("events must be a list"));
  };
  if list.len() > MAX_BODY_EVENTS {
    return Err(invalid("too many events (at most 50)"));
  }
  if list.is_empty() {
    return Ok(0);
  }
  let at = time::iso_from_ms(time::now_ms());
  let mut parsed = Vec::with_capacity(list.len());
  for event in list {
    let object = event
      .as_object()
      .ok_or_else(|| invalid("event must be an object"))?;
    let action = object
      .get("action")
      .and_then(Value::as_str)
      .filter(|action| action_valid(action, false))
      .ok_or_else(|| invalid("invalid event action"))?;
    let target_type = object
      .get("targetType")
      .and_then(Value::as_str)
      .filter(|target| CLIENT_TARGET_TYPES.contains(target))
      .ok_or_else(|| invalid("invalid event targetType"))?;
    if action.split('.').next() != Some(target_type) {
      return Err(invalid("event action does not match targetType"));
    }
    let target_id = object
      .get("targetId")
      .and_then(Value::as_str)
      .filter(|id| !id.is_empty() && id.chars().count() <= MAX_TARGET_ID)
      .ok_or_else(|| invalid("invalid event targetId"))?;
    let target_name = match object.get("targetName") {
      None | Some(Value::Null) => None,
      Some(Value::String(name)) if name.chars().count() <= MAX_TARGET_NAME => Some(name.clone()),
      _ => return Err(invalid("invalid event targetName")),
    };
    let detail = match object.get("detail") {
      None | Some(Value::Null) => None,
      Some(value @ Value::Object(_)) => Some(value.clone()),
      _ => return Err(invalid("invalid event detail")),
    };
    parsed.push((
      action.to_string(),
      target_type.to_string(),
      target_id.to_string(),
      target_name,
      detail,
    ));
  }
  let start = reserve_seq(parsed.len());
  let items = parsed
    .into_iter()
    .enumerate()
    .map(
      |(index, (action, target_type, target_id, target_name, detail))| ActivityItem {
        id: start + index as i64,
        at: at.clone(),
        actor: Actor {
          user_id: Some(actor_user_id.to_string()),
          email: Some(actor_email.to_string()),
          kind: "desktop".to_string(),
        },
        action,
        target: Target {
          kind: Some(target_type),
          id: Some(target_id),
          name: target_name,
        },
        detail,
        source: "client".to_string(),
      },
    )
    .collect::<Vec<_>>();
  store_items(store, team_id, &items).await?;
  Ok(items.len())
}

/// Appends one server-side event (`source: "server"`, `actor.kind: "service"`).
pub async fn record_server(
  store: &dyn Store,
  team_id: &str,
  actor_user_id: Option<&str>,
  actor_email: Option<&str>,
  action: &str,
  target: Target,
  detail: Option<Value>,
) -> Result<(), ApiError> {
  let item = ActivityItem {
    id: reserve_seq(1),
    at: time::iso_from_ms(time::now_ms()),
    actor: Actor {
      user_id: actor_user_id.map(str::to_string),
      email: actor_email.map(str::to_string),
      kind: "service".to_string(),
    },
    action: action.to_string(),
    target,
    detail,
    source: "server".to_string(),
  };
  store_items(store, team_id, &[item]).await
}

async fn read_batch(store: &dyn Store, key: &str) -> Result<Option<Batch>, ApiError> {
  match read_json::<Batch>(store, key).await {
    Ok(Some(stored)) => Ok(Some(stored.value)),
    Ok(None) => Ok(None),
    Err(error) => Err(storage_error(error)),
  }
}

async fn scan(
  store: &dyn Store,
  team_id: &str,
  cursor: Option<i64>,
  filter: &Filter,
  limit: Option<usize>,
) -> Result<(Vec<ActivityItem>, bool), ApiError> {
  let prefix = activity_prefix(team_id);
  let mut items = Vec::new();
  let mut more = false;
  let mut token: Option<String> = None;
  let mut first = true;
  'pages: loop {
    let start_after = if first {
      cursor.map(|seq| format!("{:013}-", reverse(seq)))
    } else {
      None
    };
    first = false;
    let page = list_page(
      store,
      &ListInput {
        prefix: Some(prefix.clone()),
        max_keys: Some("1000".to_string()),
        continuation_token: token.clone(),
        delimiter: None,
        start_after,
      },
    )
    .await
    .map_err(storage_error)?;
    for object in &page.contents {
      let Some(batch) = read_batch(store, &object.key).await? else {
        continue;
      };
      let mut events = batch.events;
      events.sort_by_key(|item| std::cmp::Reverse(item.id));
      for item in events {
        if cursor.is_some_and(|seq| item.id >= seq) {
          continue;
        }
        if !filter.matches(&item) {
          continue;
        }
        if let Some(limit) = limit
          && items.len() >= limit
        {
          more = true;
          break 'pages;
        }
        items.push(item);
      }
    }
    token = page.next_continuation_token;
    if token.is_none() {
      break;
    }
  }
  Ok((items, more))
}

pub async fn list(store: &dyn Store, team_id: &str, query: &Query) -> Result<Value, ApiError> {
  let (items, more) = scan(
    store,
    team_id,
    query.cursor,
    &query.filter,
    Some(query.limit),
  )
  .await?;
  let next_cursor = if more {
    items.last().map(|item| item.id.to_string())
  } else {
    None
  };
  Ok(json!({ "items": items, "nextCursor": next_cursor }))
}

fn csv_field(value: &str) -> String {
  // Keep spreadsheet apps from treating a user-controlled field (a profile
  // name, a target name) as a formula.
  let guarded = match value.chars().next() {
    Some('=' | '+' | '-' | '@' | '\t' | '\r') => format!("'{value}"),
    _ => value.to_string(),
  };
  if guarded
    .chars()
    .any(|c| matches!(c, ',' | '"' | '\n' | '\r'))
  {
    format!("\"{}\"", guarded.replace('"', "\"\""))
  } else {
    guarded
  }
}

pub async fn csv(store: &dyn Store, team_id: &str, query: &Query) -> Result<String, ApiError> {
  let (items, _) = scan(store, team_id, None, &query.filter, None).await?;
  let mut out =
    String::from("at,actorEmail,actorKind,action,targetType,targetId,targetName,detail\n");
  for item in items {
    let row = [
      item.at,
      item.actor.email.unwrap_or_default(),
      item.actor.kind,
      item.action,
      item.target.kind.unwrap_or_default(),
      item.target.id.unwrap_or_default(),
      item.target.name.unwrap_or_default(),
      item
        .detail
        .map(|detail| detail.to_string())
        .unwrap_or_default(),
    ];
    let line: Vec<String> = row.iter().map(|field| csv_field(field)).collect();
    out.push_str(&line.join(","));
    out.push('\n');
  }
  Ok(out)
}

// --- prune -----------------------------------------------------------------

fn usage() -> &'static str {
  "Usage: donut-sync prune-activity --days N\nDeletes activity batches older than N days (1..=36500)."
}

fn parse_days(args: &[String]) -> Result<u64, String> {
  let mut days = None;
  let mut iter = args.iter();
  while let Some(arg) = iter.next() {
    let value = iter
      .next()
      .ok_or_else(|| format!("Unknown argument {arg}"))?;
    match arg.as_str() {
      "--days" => {
        let parsed = value
          .parse::<u64>()
          .map_err(|_| format!("--days must be a whole number from 1 to {MAX_RETENTION_DAYS}"))?;
        if !(1..=MAX_RETENTION_DAYS).contains(&parsed) {
          return Err(format!(
            "--days must be a whole number from 1 to {MAX_RETENTION_DAYS}"
          ));
        }
        days = Some(parsed);
      }
      _ => return Err(format!("Unknown argument {arg}")),
    }
  }
  days.ok_or_else(|| "--days is required".to_string())
}

fn seq_of_key(key: &str) -> Option<i64> {
  let file = key.rsplit('/').next()?;
  let (reverse, _) = file.split_once('-')?;
  if reverse.len() != 13 || !reverse.bytes().all(|byte| byte.is_ascii_digit()) {
    return None;
  }
  let reverse: i64 = reverse.parse().ok()?;
  Some(REVERSE_BASE - reverse)
}

/// Reads `SYNC_ACTIVITY_RETENTION_DAYS`: unset, empty or 0 turns the scheduled
/// prune off; a positive whole number up to 36500 is the age in days to keep.
pub fn retention_days_from(value: Option<&str>) -> Result<Option<u64>, String> {
  let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
    return Ok(None);
  };
  let days: u64 = value.parse().map_err(|_| {
    format!("{RETENTION_ENV} must be a whole number from 1 to {MAX_RETENTION_DAYS}, or 0 to turn pruning off")
  })?;
  if days > MAX_RETENTION_DAYS {
    return Err(format!(
      "{RETENTION_ENV} must be a whole number from 1 to {MAX_RETENTION_DAYS}, or 0 to turn pruning off"
    ));
  }
  Ok((days > 0).then_some(days))
}

/// Removes activity batches whose sequence is older than `days` before
/// `now_ms`. Shared by the `prune-activity` command and the server's timer.
pub async fn prune_older_than(store: &dyn Store, days: u64, now_ms: i64) -> Result<usize, String> {
  // A value too large for i64 milliseconds keeps every batch instead of
  // wrapping into the past and deleting everything.
  let span_ms = i64::try_from(days)
    .ok()
    .and_then(|days| days.checked_mul(86_400_000))
    .unwrap_or(i64::MAX);
  let cutoff = now_ms.saturating_sub(span_ms);
  let keys = crate::local_team::list_keys(store, PREFIX)
    .await
    .map_err(|error| error.to_string())?;
  let stale: Vec<String> = keys
    .into_iter()
    .filter(|key| seq_of_key(key).is_some_and(|seq| seq < cutoff))
    .collect();
  let mut removed = 0;
  for chunk in stale.chunks(1000) {
    store
      .delete_objects(chunk)
      .await
      .map_err(|error| error.to_string())?;
    removed += chunk.len();
  }
  Ok(removed)
}

async fn prune_and_log(store: &dyn Store, days: u64) {
  match prune_older_than(store, days, time::now_ms()).await {
    Ok(count) => crate::log::log(
      "Activity",
      &format!("Pruned {count} activity batches older than {days} days"),
    ),
    Err(message) => crate::log::warn("Activity", &format!("Activity prune failed: {message}")),
  }
}

async fn retention_loop(store: Arc<dyn Store>, days: u64, interval: Duration) {
  let mut ticker = tokio::time::interval(interval);
  ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
  loop {
    ticker.tick().await;
    prune_and_log(store.as_ref(), days).await;
  }
}

/// Starts the server's activity retention timer: one prune as soon as the
/// runtime starts it, then one every 24 hours. Errors are logged and the
/// timer keeps running.
pub fn spawn_retention(store: Arc<dyn Store>, days: u64) {
  tokio::spawn(retention_loop(store, days, RETENTION_INTERVAL));
}

pub async fn run_prune(config: &crate::config::Config, args: &[String]) -> i32 {
  if args.iter().any(|arg| arg == "--help" || arg == "-h") {
    println!("{}", usage());
    return 0;
  }
  let days = match parse_days(args) {
    Ok(days) => days,
    Err(message) => {
      eprintln!("{message}\n\n{}", usage());
      return 2;
    }
  };
  let store = match crate::raw_store(config) {
    Ok(store) => store,
    Err(message) => {
      eprintln!("{message}");
      return 1;
    }
  };
  match prune_older_than(&store, days, time::now_ms()).await {
    Ok(count) => {
      println!("Pruned {count} activity batches older than {days} days");
      0
    }
    Err(message) => {
      eprintln!("{message}");
      1
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::memory_store::MemoryStore;

  fn batch_key_at(team: &str, seq: i64, suffix: &str) -> String {
    format!(
      "_team/activity/{team}/{:013}-{suffix}.json",
      REVERSE_BASE - seq
    )
  }

  #[test]
  fn retention_days_parse_rules() {
    for off in [None, Some(""), Some("  "), Some("0"), Some(" 0 ")] {
      assert_eq!(retention_days_from(off), Ok(None), "{off:?}");
    }
    assert_eq!(retention_days_from(Some("30")), Ok(Some(30)));
    assert_eq!(retention_days_from(Some("1")), Ok(Some(1)));
    assert_eq!(
      retention_days_from(Some(&MAX_RETENTION_DAYS.to_string())),
      Ok(Some(MAX_RETENTION_DAYS))
    );
    for bad in [
      "-1",
      "soon",
      "1.5",
      "30days",
      "36501",
      "18446744073709551615",
    ] {
      let err = retention_days_from(Some(bad)).unwrap_err();
      assert!(err.contains(RETENTION_ENV), "{err}");
    }
  }

  #[test]
  fn prune_command_days_are_bounded() {
    let args = |value: &str| vec!["--days".to_string(), value.to_string()];
    assert_eq!(parse_days(&args("1")), Ok(1));
    assert_eq!(parse_days(&args("30")), Ok(30));
    assert_eq!(parse_days(&args("36500")), Ok(36500));
    for bad in ["0", "-1", "36501", "18446744073709551615", "abc"] {
      assert!(parse_days(&args(bad)).is_err(), "{bad}");
    }
    assert!(parse_days(&[]).is_err());
  }

  #[tokio::test]
  async fn prune_older_than_removes_only_batches_past_the_cutoff() {
    let store = MemoryStore::default();
    let now = 1_800_000_000_000i64;
    let old = batch_key_at("t1", now - 40 * 86_400_000, "oldbatch");
    let fresh = batch_key_at("t1", now - 86_400_000, "freshbat");
    for key in [&old, &fresh] {
      store
        .put_object(key, b"{\"events\":[]}".to_vec(), "application/json", &[])
        .await
        .unwrap();
    }
    let removed = prune_older_than(&store, 30, now).await.unwrap();
    assert_eq!(removed, 1);
    assert!(store.head_object(&old).await.is_err());
    assert!(store.head_object(&fresh).await.is_ok());
  }

  #[tokio::test]
  async fn a_huge_day_count_prunes_nothing_instead_of_everything() {
    let store = MemoryStore::default();
    let now = 1_800_000_000_000i64;
    let fresh = batch_key_at("t1", now - 86_400_000, "freshbat");
    store
      .put_object(&fresh, b"{\"events\":[]}".to_vec(), "application/json", &[])
      .await
      .unwrap();
    assert_eq!(prune_older_than(&store, u64::MAX, now).await.unwrap(), 0);
    assert!(store.head_object(&fresh).await.is_ok());
  }

  #[tokio::test]
  async fn retention_days_at_the_extremes_delete_nothing_or_only_what_is_old() {
    let store = MemoryStore::default();
    let now = 1_800_000_000_000i64;
    let year_old = batch_key_at("t1", now - 400 * 86_400_000, "yearold");
    let fresh = batch_key_at("t1", now, "freshbat");
    for key in [&year_old, &fresh] {
      store
        .put_object(key, b"{\"events\":[]}".to_vec(), "application/json", &[])
        .await
        .unwrap();
    }
    // 1 day removes the one-year-old batch and keeps the fresh one.
    assert_eq!(prune_older_than(&store, 1, now).await.unwrap(), 1);
    assert!(store.head_object(&year_old).await.is_err());
    assert!(store.head_object(&fresh).await.is_ok());
    // The maximum keeps every batch; an overflowing count (u64::MAX) wraps to
    // i64::MAX instead of a negative span and still deletes nothing.
    assert_eq!(
      prune_older_than(&store, MAX_RETENTION_DAYS, now)
        .await
        .unwrap(),
      0
    );
    assert_eq!(prune_older_than(&store, u64::MAX, now).await.unwrap(), 0);
    assert!(store.head_object(&fresh).await.is_ok());
  }

  #[tokio::test]
  async fn scheduled_prune_runs_on_the_first_tick_and_repeats() {
    let store = Arc::new(MemoryStore::default());
    let now = time::now_ms();
    let old = batch_key_at("t1", now - 40 * 86_400_000, "oldbatch");
    let fresh = batch_key_at("t1", now, "freshbat");
    for key in [&old, &fresh] {
      store
        .put_object(key, b"{\"events\":[]}".to_vec(), "application/json", &[])
        .await
        .unwrap();
    }
    let shared: Arc<dyn Store> = store.clone();
    let handle = tokio::spawn(retention_loop(shared, 30, Duration::from_millis(10)));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while store.head_object(&old).await.is_ok() {
      assert!(
        tokio::time::Instant::now() < deadline,
        "the first tick did not prune"
      );
      tokio::time::sleep(Duration::from_millis(5)).await;
    }
    handle.abort();
    assert!(store.head_object(&fresh).await.is_ok());
  }

  #[test]
  fn query_rules_match_the_client_filter() {
    let parsed = parse_query(
      "cursor=42&limit=200&action=profile.%2A&actorUserId=u-1&targetType=proxy&since=2026-10-01T10%3A00%3A00Z",
    )
    .unwrap();
    assert_eq!(parsed.cursor, Some(42));
    assert_eq!(parsed.limit, 200);
    assert_eq!(parsed.filter.action.as_deref(), Some("profile.*"));
    assert_eq!(parsed.filter.actor_user_id.as_deref(), Some("u-1"));
    assert_eq!(parsed.filter.target_type.as_deref(), Some("proxy"));
    assert_eq!(
      parsed.filter.since_ms,
      Some(1_790_848_800_000),
      "RFC3339 to milliseconds"
    );
    let plain = parse_query("").unwrap();
    assert_eq!(plain.cursor, None);
    assert_eq!(plain.limit, DEFAULT_LIMIT);
    for bad in [
      "cursor=1;drop",
      "cursor=1234567890123456",
      "limit=0",
      "limit=201",
      "limit=x",
      "action=Profile.delete",
      "action=profile",
      "action=profile.delete.now",
      "actorUserId=a%26b",
      "targetType=planet",
      "since=yesterday",
    ] {
      assert!(parse_query(bad).is_err(), "{bad}");
    }
  }

  #[test]
  fn reverse_keys_sort_newest_first() {
    assert_eq!(activity_prefix("t1"), "_team/activity/t1/");
    let key = batch_key("t1", 1_700_000_000_000);
    let file = key.rsplit('/').next().unwrap();
    let (reverse, suffix) = file.split_once('-').unwrap();
    assert_eq!(reverse.len(), 13);
    assert_eq!(suffix.len(), 8 + ".json".len());
    assert_eq!(seq_of_key(&key), Some(1_700_000_000_000));
    let newer = batch_key("t1", 1_700_000_000_100);
    assert!(newer < key, "a newer batch sorts before an older one");
    assert!(seq_of_key("_team/activity/t1/bad.json").is_none());
  }

  #[test]
  fn filter_matches_and_csv_escapes() {
    let filter = Filter {
      action: Some("profile.*".to_string()),
      actor_user_id: Some("u1".to_string()),
      target_type: Some("profile".to_string()),
      since_ms: Some(1_790_848_800_000),
    };
    let item = ActivityItem {
      id: 1,
      at: "2026-10-01T10:00:00.000Z".to_string(),
      actor: Actor {
        user_id: Some("u1".to_string()),
        email: Some("u1@example.test".to_string()),
        kind: "desktop".to_string(),
      },
      action: "profile.rename".to_string(),
      target: Target::new("profile", "p1", Some("Shop, \"A\"")),
      detail: Some(json!({ "fields": ["name"] })),
      source: "client".to_string(),
    };
    assert!(filter.matches(&item));
    let mut other = filter.clone();
    other.target_type = Some("proxy".to_string());
    assert!(!other.matches(&item));
    assert_eq!(csv_field("Shop, \"A\""), "\"Shop, \"\"A\"\"\"");
    assert_eq!(csv_field("plain"), "plain");
    assert_eq!(csv_field("=SUM(A1:A9)"), "'=SUM(A1:A9)");
    assert_eq!(csv_field("+1+2"), "'+1+2");
    assert_eq!(csv_field("-cmd"), "'-cmd");
    assert_eq!(csv_field("@SUM"), "'@SUM");
    assert_eq!(csv_field("=1,2"), "\"'=1,2\"");
  }
}
