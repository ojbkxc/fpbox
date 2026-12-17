//! This computer's share of the team activity log: what a member changed
//! here (profiles, proxies, groups, VPNs, extensions, templates, statuses).
//! The cloud records sign-ins, membership changes and profile launches itself.
//!
//! Only a team seat whose plan includes team collaboration reports. Events
//! wait in memory, never on disk, and leave in batches. A batch that fails is
//! tried again a few times, then dropped: the log is a record, not a sync.
//! Names leave this computer only when the team's data is not end-to-end
//! encrypted, because the cloud then holds those names already; otherwise the
//! log carries ids, and a viewer shows its own local names for them.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};

use crate::cloud_auth::CloudUser;
use crate::cloud_errors::FailureCodes;
use crate::community_identity::{LocalUser, TeamRoute};
use crate::log_streak::Streak;

/// The cloud's limits: events per report, and the longest id and name.
const BATCH: usize = 50;
const MAX_ID_CHARS: usize = 128;
const MAX_NAME_CHARS: usize = 200;
/// Events kept while the cloud cannot be reached. Older ones drop first.
const MAX_QUEUED: usize = 500;
const ATTEMPTS: u8 = 3;
const SETTLE: Duration = Duration::from_secs(5);
const RETRY_AFTER: Duration = Duration::from_secs(60);

const ACTIVITY_CODES: FailureCodes = FailureCodes {
  bad_request: "TEAM_ACTIVITY_INVALID",
  forbidden: "TEAM_ACTIVITY_FORBIDDEN",
  not_found: "TEAM_ACTIVITY_FORBIDDEN",
  conflict: "TEAM_ACTIVITY_INVALID",
};

/// Which seat the queue belongs to. Events recorded under one seat must never
/// be sent to another seat's service, so a change of source or team drops what
/// is waiting. Re-observing the same seat (a token refresh, a restart) keeps
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Observer {
  Official { team_id: String },
  Local { team_id: String },
}

struct QueueState {
  observer: Option<Observer>,
  events: VecDeque<Value>,
}

static FLUSHING: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<QueueState> = Mutex::new(QueueState {
  observer: None,
  events: VecDeque::new(),
});
static REPORT: Streak = Streak::new(module_path!(), "Team activity report");

fn state() -> std::sync::MutexGuard<'static, QueueState> {
  STATE
    .lock()
    .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn set_observer(next: Option<Observer>) {
  let mut state = state();
  if state.observer != next {
    state.events.clear();
    state.observer = next;
  }
}

/// Record the signed-in account, or `None` once signed out.
pub fn observe(user: Option<&CloudUser>) {
  let next = user.and_then(|user| {
    let team_id = user.team_id.clone()?;
    user
      .entitlements()
      .team_collaboration
      .then_some(Observer::Official { team_id })
  });
  set_observer(next);
}

/// Record the signed-in local identity account, or `None` once signed out.
/// The local identity service has no plan gate: any team seat reports.
pub fn observe_local(user: Option<&LocalUser>) {
  let next = user.and_then(|user| {
    (!user.team_id.is_empty()).then(|| Observer::Local {
      team_id: user.team_id.clone(),
    })
  });
  set_observer(next);
}

fn clip(value: &str, max: usize) -> String {
  value.chars().take(max).collect()
}

/// One event, as the cloud takes it. `action` is `<target type>.<verb>`.
fn event(action: &str, id: &str, name: Option<&str>, detail: Option<Value>, names: bool) -> Value {
  let target_type = action.split('.').next().unwrap_or_default();
  let mut event = json!({
    "action": action,
    "targetType": target_type,
    "targetId": clip(id, MAX_ID_CHARS),
  });
  if let Some(name) = name.filter(|name| names && !name.trim().is_empty()) {
    event["targetName"] = json!(clip(name.trim(), MAX_NAME_CHARS));
  }
  if let Some(detail) = detail.filter(|detail| detail.as_object().is_some_and(|o| !o.is_empty())) {
    event["detail"] = detail;
  }
  event
}

/// Note that the person changed `id`. Free when this seat does not report.
pub fn record(action: &str, id: &str, name: Option<&str>, detail: Option<Value>) {
  let names = !crate::sync::encryption::has_e2e_password();
  let event = event(action, id, name, detail, names);
  let start = {
    let mut state = state();
    if state.observer.is_none() {
      return;
    }
    if state.events.len() >= MAX_QUEUED {
      state.events.pop_front();
    }
    state.events.push_back(event);
    !FLUSHING.swap(true, Ordering::AcqRel)
  };
  if start {
    tauri::async_runtime::spawn(flush());
  }
}

/// The fields an edit changed, as the detail the log shows.
pub fn fields(fields: &[&str]) -> Option<Value> {
  (!fields.is_empty()).then(|| json!({ "fields": fields }))
}

fn refused(code: &str) -> crate::cloud_errors::BackendFailure {
  crate::cloud_errors::BackendFailure {
    status: 403,
    code: code.to_string(),
    params: std::collections::BTreeMap::new(),
  }
}

/// Send one batch to the service of the seat it was recorded under. The
/// route is not taken from the current login state: if the identity changed
/// since the batch was queued, sending it under the new route would deliver
/// one seat's events to another seat's service.
async fn send_batch(
  observer: &Observer,
  batch: &[Value],
) -> Result<(), crate::cloud_errors::BackendFailure> {
  match observer {
    Observer::Official { team_id } => {
      let signed_in = crate::cloud_auth::CLOUD_AUTH
        .get_user()
        .await
        .and_then(|auth| auth.user.team_id);
      if signed_in.as_deref() != Some(team_id.as_str()) {
        return Err(refused("TEAM_ACTIVITY_FORBIDDEN"));
      }
      let url = format!("{}/api/teams/activity", crate::cloud_auth::CLOUD_API_URL);
      crate::cloud_api::call::<Option<Value>>(
        reqwest::Method::POST,
        url,
        Some(json!({ "events": batch })),
        ACTIVITY_CODES,
      )
      .await
      .map(|_| ())
    }
    Observer::Local { team_id } => {
      let base = match crate::community_identity::current_route() {
        Ok(TeamRoute::Local { base }) => base,
        _ => return Err(refused("LOCAL_TEAM_NOT_LOGGED_IN")),
      };
      let session_team =
        crate::community_identity::selected_local_session().map(|session| session.user.team_id);
      if session_team.as_deref() != Some(team_id.as_str()) {
        return Err(refused("LOCAL_TEAM_NOT_LOGGED_IN"));
      }
      crate::community_identity::api::local_json::<Value>(
        &base,
        reqwest::Method::POST,
        "/v1/team/activity",
        Some(json!({ "events": batch })),
        ACTIVITY_CODES,
      )
      .await
      .map(|_| ())
    }
  }
}

/// Sending this batch again changes nothing: a refusal, or a session that is
/// no longer signed in to a local identity service.
fn batch_is_final(err: &crate::cloud_errors::BackendFailure) -> bool {
  err.status == 400
    || err.status == 403
    || matches!(
      err.code.as_str(),
      "LOCAL_TEAM_NOT_LOGGED_IN"
        | "LOCAL_TEAM_NOT_CONFIGURED"
        | "AUTH_REFRESH_INVALID"
        | "REFRESH_REPLAYED"
        | "AUTH_INVALID_TOKEN"
        | "TEAM_ACCESS_FORBIDDEN"
    )
}

async fn flush() {
  tokio::time::sleep(SETTLE).await;
  let mut attempts = 0u8;
  loop {
    let (observer, batch) = {
      let mut state = state();
      let take = state.events.len().min(BATCH);
      let batch: Vec<Value> = state.events.drain(..take).collect();
      (state.observer.clone(), batch)
    };
    if batch.is_empty() {
      FLUSHING.store(false, Ordering::Release);
      // An event recorded between the drain and the flag store would wait for
      // the next one; take it now instead.
      if state().events.is_empty() || FLUSHING.swap(true, Ordering::AcqRel) {
        return;
      }
      continue;
    }
    let count = batch.len();
    let still_current = observer
      .as_ref()
      .is_some_and(|current| state().observer.as_ref() == Some(current));
    let sent = match (observer.clone(), still_current) {
      (Some(current), true) => send_batch(&current, &batch).await,
      // The identity changed between draining and sending: the batch belongs
      // to a seat that is no longer current, so it is dropped.
      _ => Err(refused("TEAM_ACTIVITY_FORBIDDEN")),
    };
    match sent {
      Ok(()) => {
        REPORT.succeeded();
        attempts = 0;
        log::debug!("Team activity reported events={count}");
      }
      Err(err) if batch_is_final(&err) => {
        // Not entitled any more, or events this build cannot shape: sending
        // them again changes nothing.
        log::warn!(
          "Team activity dropped events={count} code={} status={}",
          err.code,
          err.status
        );
      }
      Err(err) => {
        REPORT.failed(format!("code={} status={}", err.code, err.status));
        attempts += 1;
        if attempts >= ATTEMPTS {
          log::warn!("Team activity dropped events={count} attempts={attempts}");
          attempts = 0;
        } else {
          // Only the seat that queued them may still hold them.
          let mut state = state();
          if observer.is_some() && state.observer.as_ref() == observer.as_ref() {
            for event in batch.into_iter().rev() {
              state.events.push_front(event);
            }
            state.events.truncate(MAX_QUEUED);
          }
          drop(state);
        }
        tokio::time::sleep(RETRY_AFTER).await;
      }
    }
  }
}

/// What part of the team's log to read. Every field is optional.
#[derive(Debug, Default, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityFilter {
  /// An action (`profile.delete`) or every action of a kind (`profile.*`).
  pub action: Option<String>,
  pub actor_user_id: Option<String>,
  pub target_type: Option<String>,
  /// The oldest time to include, ISO 8601.
  pub since: Option<String>,
}

const TARGET_TYPES: &[&str] = &[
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

impl ActivityFilter {
  /// The query pairs this filter adds, or `TEAM_ACTIVITY_INVALID`.
  fn query(&self) -> Result<Vec<String>, String> {
    let invalid = || crate::backend_error("TEAM_ACTIVITY_INVALID");
    let present = |value: &Option<String>| value.clone().filter(|v| !v.is_empty());
    let mut query = Vec::new();
    if let Some(action) = present(&self.action) {
      let (kind, verb) = action.split_once('.').ok_or_else(invalid)?;
      let word = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
      if action.len() > 64 || !word(kind) || !(verb == "*" || word(verb)) {
        return Err(invalid());
      }
      query.push(format!("action={}", urlencoding::encode(&action)));
    }
    if let Some(actor) = present(&self.actor_user_id) {
      if actor.len() > 128
        || !actor
          .bytes()
          .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
      {
        return Err(invalid());
      }
      query.push(format!("actorUserId={actor}"));
    }
    if let Some(target_type) = present(&self.target_type) {
      if !TARGET_TYPES.contains(&target_type.as_str()) {
        return Err(invalid());
      }
      query.push(format!("targetType={target_type}"));
    }
    if let Some(since) = present(&self.since) {
      let at = chrono::DateTime::parse_from_rfc3339(&since).map_err(|_| invalid())?;
      query.push(format!(
        "since={}",
        urlencoding::encode(
          &at
            .to_utc()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        )
      ));
    }
    Ok(query)
  }
}

async fn signed_in_team() -> Result<String, String> {
  crate::cloud_auth::CLOUD_AUTH
    .get_user()
    .await
    .and_then(|auth| auth.user.team_id)
    .ok_or_else(|| crate::backend_error("TEAM_ACTIVITY_FORBIDDEN"))
}

fn activity_failure(err: crate::cloud_errors::BackendFailure) -> String {
  log::warn!(
    "Team activity request failed code={} status={}",
    err.code,
    err.status
  );
  err.to_error_json()
}

/// A page of the team's log, newest first. Owners and admins only; the cloud
/// checks the role and the plan, the local identity service checks the role.
#[tauri::command]
pub async fn list_team_activity(
  cursor: Option<String>,
  limit: Option<u32>,
  filter: Option<ActivityFilter>,
) -> Result<Value, String> {
  let filter = filter.unwrap_or_default();
  match crate::community_identity::current_route()? {
    TeamRoute::Official => {
      let team_id = signed_in_team().await?;
      let url = activity_url(&team_id, "activity", cursor.as_deref(), limit, &filter)?;
      crate::cloud_api::call::<Value>(reqwest::Method::GET, url, None, ACTIVITY_CODES)
        .await
        .map_err(activity_failure)
    }
    TeamRoute::Local { base } => {
      let path = local_activity_path("activity", cursor.as_deref(), limit, &filter)?;
      crate::community_identity::api::local_json::<Value>(
        &base,
        reqwest::Method::GET,
        &path,
        None,
        ACTIVITY_CODES,
      )
      .await
      .map_err(activity_failure)
    }
  }
}

/// The filtered log as a CSV file at `path`, which the person chose. Returns
/// how many rows it holds.
#[tauri::command]
pub async fn export_team_activity_csv(
  path: String,
  filter: Option<ActivityFilter>,
) -> Result<u64, String> {
  let filter = filter.unwrap_or_default();
  let csv = match crate::community_identity::current_route()? {
    TeamRoute::Official => {
      let team_id = signed_in_team().await?;
      let url = activity_url(&team_id, "activity.csv", None, None, &filter)?;
      crate::cloud_api::call_text(reqwest::Method::GET, url, ACTIVITY_CODES)
        .await
        .map_err(activity_failure)?
    }
    TeamRoute::Local { base } => {
      let path = local_activity_path("activity.csv", None, None, &filter)?;
      crate::community_identity::api::local_text(&base, reqwest::Method::GET, &path, ACTIVITY_CODES)
        .await
        .map_err(activity_failure)?
    }
  };
  std::fs::write(&path, csv.as_bytes())
    .map_err(|e| crate::backend_error_with_detail("TEAM_ACTIVITY_EXPORT_FAILED", e))?;
  let rows = csv.lines().count().saturating_sub(1) as u64;
  log::info!("Team activity exported rows={rows}");
  Ok(rows)
}

fn activity_query(
  cursor: Option<&str>,
  limit: Option<u32>,
  filter: &ActivityFilter,
) -> Result<String, String> {
  let mut query = Vec::new();
  if let Some(cursor) = cursor.filter(|cursor| !cursor.is_empty()) {
    if cursor.len() > 15 || !cursor.bytes().all(|b| b.is_ascii_digit()) {
      return Err(crate::backend_error("TEAM_ACTIVITY_INVALID"));
    }
    query.push(format!("cursor={cursor}"));
  }
  if let Some(limit) = limit {
    query.push(format!("limit={}", limit.clamp(1, 200)));
  }
  query.extend(filter.query()?);
  if query.is_empty() {
    Ok(String::new())
  } else {
    Ok(format!("?{}", query.join("&")))
  }
}

fn activity_url(
  team_id: &str,
  resource: &str,
  cursor: Option<&str>,
  limit: Option<u32>,
  filter: &ActivityFilter,
) -> Result<String, String> {
  let query = activity_query(cursor, limit, filter)?;
  Ok(format!(
    "{}/api/teams/{}/{resource}{query}",
    crate::cloud_auth::CLOUD_API_URL,
    urlencoding::encode(team_id)
  ))
}

fn local_activity_path(
  resource: &str,
  cursor: Option<&str>,
  limit: Option<u32>,
  filter: &ActivityFilter,
) -> Result<String, String> {
  Ok(format!(
    "/v1/team/{resource}{}",
    activity_query(cursor, limit, filter)?
  ))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::settings_manager::SettingsManager;

  #[test]
  fn an_event_names_its_target_only_when_allowed() {
    let named = event(
      "profile.rename",
      "p1",
      Some("  Shop  "),
      fields(&["name"]),
      true,
    );
    assert_eq!(named["targetType"], "profile");
    assert_eq!(named["targetName"], "Shop");
    assert_eq!(named["detail"], json!({ "fields": ["name"] }));

    let sealed = event("profile.rename", "p1", Some("Shop"), None, false);
    assert!(sealed.get("targetName").is_none());
    assert!(sealed.get("detail").is_none());
  }

  #[test]
  fn an_event_fits_the_cloud_limits() {
    let long = "x".repeat(300);
    let clipped = event("proxy.update", &long, Some(&long), None, true);
    assert_eq!(clipped["targetId"].as_str().unwrap().len(), MAX_ID_CHARS);
    assert_eq!(
      clipped["targetName"].as_str().unwrap().len(),
      MAX_NAME_CHARS
    );
  }

  fn official_user(team_id: Option<&str>, collaboration: bool) -> CloudUser {
    let mut user: CloudUser = serde_json::from_value(json!({
      "id": "u1",
      "email": "owner@example.com",
      "plan": "team",
      "subscriptionStatus": "active",
      "profileLimit": 50,
      "cloudProfilesUsed": 0,
      "proxyBandwidthLimitMb": 0,
      "proxyBandwidthUsedMb": 0,
      "teamId": team_id,
    }))
    .unwrap();
    let mut entitlements = user.entitlements();
    entitlements.team_collaboration = collaboration;
    user.entitlements = Some(entitlements);
    user
  }

  fn local_user(team_id: &str) -> LocalUser {
    LocalUser {
      user_id: "u1".into(),
      email: "owner@example.com".into(),
      name: None,
      team_id: team_id.into(),
      team_name: "Local Team".into(),
      team_role: "owner".into(),
      group_ids: None,
      is_owner: true,
    }
  }

  #[test]
  #[serial_test::serial]
  fn nothing_queues_for_a_seat_that_does_not_report() {
    observe(None);
    record("profile.delete", "p1", None, None);
    assert!(state().events.is_empty());
    observe_local(None);
    record("profile.delete", "p1", None, None);
    assert!(state().events.is_empty());
    observe(Some(&official_user(Some("t1"), false)));
    record("profile.delete", "p1", None, None);
    assert!(state().events.is_empty());
    observe(None);
  }

  #[test]
  #[serial_test::serial]
  fn a_seat_change_drops_queued_events_but_reobserving_the_same_seat_keeps_them() {
    let official = official_user(Some("t1"), true);
    observe(Some(&official));
    record("profile.delete", "p1", None, None);
    assert_eq!(state().events.len(), 1);
    // A token refresh re-observes the same account: nothing queued is lost.
    observe(Some(&official));
    assert_eq!(state().events.len(), 1);

    // Official -> local clears what the official seat queued.
    observe_local(Some(&local_user("t1")));
    assert_eq!(state().events.len(), 0);
    record("profile.delete", "p2", None, None);
    assert_eq!(state().events.len(), 1);
    // Local -> official clears what the local seat queued: those events must
    // never be posted to the Donut cloud.
    observe(Some(&official));
    assert_eq!(state().events.len(), 0);
    assert_eq!(
      state().observer,
      Some(Observer::Official {
        team_id: "t1".into()
      })
    );

    // A different team on the same source is a different seat too.
    record("profile.delete", "p3", None, None);
    assert_eq!(state().events.len(), 1);
    observe(Some(&official_user(Some("t2"), true)));
    assert_eq!(state().events.len(), 0);

    observe_local(Some(&local_user("t2")));
    record("profile.delete", "p4", None, None);
    observe_local(Some(&local_user("t3")));
    assert_eq!(state().events.len(), 0);

    observe(None);
    assert_eq!(state().observer, None);
  }

  #[tokio::test]
  #[serial_test::serial]
  async fn a_local_event_is_never_sent_under_the_official_route() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    SettingsManager::instance()
      .save_settings(&crate::settings_manager::AppSettings::default())
      .unwrap();
    observe_local(Some(&local_user("t1")));
    record("profile.delete", "p1", None, None);
    let local_batch: Vec<Value> = state().events.iter().cloned().collect();
    // The person signs in to the official team account: the seat changes and
    // the local batch is dropped instead of being handed to the cloud route.
    observe(Some(&official_user(Some("t1"), true)));
    assert!(state().events.is_empty());
    assert!(
      matches!(
        crate::community_identity::current_route(),
        Ok(TeamRoute::Official)
      ),
      "the process is on the official route now"
    );
    let failure = send_batch(
      &Observer::Local {
        team_id: "t1".into(),
      },
      &local_batch,
    )
    .await
    .unwrap_err();
    assert_eq!(failure.code, "LOCAL_TEAM_NOT_LOGGED_IN");
    assert!(batch_is_final(&failure));
    observe(None);
  }

  #[test]
  fn the_activity_url_keeps_the_team_id_one_segment() {
    let filter = ActivityFilter {
      action: Some("profile.*".into()),
      actor_user_id: Some("u-1".into()),
      target_type: Some("proxy".into()),
      since: Some("2026-10-01T12:00:00+02:00".into()),
    };
    let url = activity_url("a/b", "activity", Some("42"), Some(500), &filter).unwrap();
    assert!(url.contains("/api/teams/a%2Fb/activity?"), "{url}");
    assert!(url.contains("cursor=42"));
    assert!(url.contains("limit=200"));
    assert!(url.contains("action=profile.%2A"), "{url}");
    assert!(url.contains("actorUserId=u-1"));
    assert!(url.contains("targetType=proxy"));
    assert!(url.contains("since=2026-10-01T10%3A00%3A00Z"), "{url}");
    let plain = ActivityFilter::default();
    assert!(activity_url("t1", "activity.csv", None, None, &plain)
      .unwrap()
      .ends_with("/api/teams/t1/activity.csv"));
    assert!(activity_url("t1", "activity", Some("1;drop"), None, &plain).is_err());
    assert_eq!(
      local_activity_path("activity", Some("42"), Some(500), &filter).unwrap(),
      "/v1/team/activity?cursor=42&limit=200&action=profile.%2A&actorUserId=u-1&targetType=proxy&since=2026-10-01T10%3A00%3A00Z"
    );
    assert_eq!(
      local_activity_path("activity.csv", None, None, &plain).unwrap(),
      "/v1/team/activity.csv"
    );
  }

  #[test]
  fn a_filter_the_cloud_would_refuse_is_refused_here() {
    for filter in [
      ActivityFilter {
        action: Some("Profile.delete".into()),
        ..Default::default()
      },
      ActivityFilter {
        action: Some("profile".into()),
        ..Default::default()
      },
      ActivityFilter {
        actor_user_id: Some("a&b=c".into()),
        ..Default::default()
      },
      ActivityFilter {
        target_type: Some("planet".into()),
        ..Default::default()
      },
      ActivityFilter {
        since: Some("yesterday".into()),
        ..Default::default()
      },
    ] {
      assert!(filter.query().is_err(), "{filter:?}");
    }
  }
}
