//! The local Cookie Bot's own store.
//!
//! A community install has no server to hold a schedule or a run history, so
//! this SQLite database is the single source of truth: enrolments, run
//! records, the user's saved site lists, and the per-profile lease that keeps
//! two runs (a scheduled one and a manual `run now`) from warming the same
//! profile at once.
//!
//! The JSON blob columns are deliberate. The wire types in `cookie_bot.rs`
//! already own the field set and the wire names; mirroring every column here
//! would create a second schema to keep in sync, and a field added to the
//! type would silently vanish on the way back out. Only the columns the
//! scheduler and the pages actually query are real columns.

use crate::cookie_bot::{
  CookieBotRun, CookieBotRunPage, CookieBotSchedule, CookieBotUsage, CookieBotUsageMember,
  CookieBotUsageProfile, CookieBotUserTemplate,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::PathBuf;
use std::time::Duration;

/// How long a connection waits for a writer. One process owns the file, so a
/// wait means a scheduler tick is finishing a write, not contention.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

fn database_path() -> PathBuf {
  crate::app_dirs::data_dir()
    .join("cookie_bot")
    .join("local_cookie_bot.sqlite3")
}

fn now() -> String {
  chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn connect() -> Result<Connection, String> {
  let path = database_path();
  if let Some(parent) = path.parent() {
    std::fs::create_dir_all(parent).map_err(|e| format!("create cookie-bot data dir: {e}"))?;
  }
  let connection =
    Connection::open(&path).map_err(|e| format!("open local cookie-bot store: {e}"))?;
  connection
    .busy_timeout(BUSY_TIMEOUT)
    .map_err(|e| format!("configure local cookie-bot store: {e}"))?;
  ensure_schema(&connection)?;
  Ok(connection)
}

fn ensure_schema(connection: &Connection) -> Result<(), String> {
  connection
    .execute_batch(
      "PRAGMA journal_mode = WAL;
       CREATE TABLE IF NOT EXISTS schedules (
         profile_id TEXT PRIMARY KEY,
         enabled INTEGER NOT NULL,
         next_run_at TEXT,
         data_json TEXT NOT NULL,
         updated_at TEXT NOT NULL
       );
       CREATE TABLE IF NOT EXISTS runs (
         id TEXT PRIMARY KEY,
         profile_id TEXT NOT NULL,
         status TEXT NOT NULL,
         created_at TEXT NOT NULL,
         data_json TEXT NOT NULL
       );
       CREATE INDEX IF NOT EXISTS runs_by_profile
         ON runs (profile_id, created_at DESC);
       CREATE TABLE IF NOT EXISTS user_templates (
         id TEXT PRIMARY KEY,
         name TEXT NOT NULL,
         data_json TEXT NOT NULL,
         updated_at TEXT NOT NULL
       );
       CREATE TABLE IF NOT EXISTS active_runs (
         profile_id TEXT PRIMARY KEY,
         run_id TEXT NOT NULL,
         started_at TEXT NOT NULL
       );",
    )
    .map_err(|e| format!("initialize local cookie-bot store: {e}"))
}

/// Create the store and prove it answers. The capability probe uses this so a
/// read-only data directory reads as a failed probe instead of a broken run at
/// 02:00.
pub fn storage_ready() -> Result<(), String> {
  let connection = connect()?;
  connection
    .query_row("SELECT 1", [], |row| row.get::<_, i64>(0))
    .map(|_| ())
    .map_err(|e| format!("local cookie-bot store is not readable: {e}"))
}

fn decode<T: serde::de::DeserializeOwned>(json: &str, what: &str) -> Result<T, String> {
  serde_json::from_str(json).map_err(|e| format!("decode stored {what}: {e}"))
}

pub fn load_schedules() -> Result<Vec<CookieBotSchedule>, String> {
  let connection = connect()?;
  let mut statement = connection
    .prepare("SELECT data_json FROM schedules ORDER BY updated_at DESC")
    .map_err(|e| format!("read schedules: {e}"))?;
  let rows = statement
    .query_map([], |row| row.get::<_, String>(0))
    .map_err(|e| format!("read schedules: {e}"))?;
  let mut schedules = Vec::new();
  for row in rows {
    let json = row.map_err(|e| format!("read schedules: {e}"))?;
    schedules.push(decode(&json, "schedule")?);
  }
  Ok(schedules)
}

pub fn get_schedule(profile_id: &str) -> Result<Option<CookieBotSchedule>, String> {
  let connection = connect()?;
  let json: Option<String> = connection
    .query_row(
      "SELECT data_json FROM schedules WHERE profile_id = ?1",
      params![profile_id],
      |row| row.get(0),
    )
    .optional()
    .map_err(|e| format!("read schedule: {e}"))?;
  json.map(|json| decode(&json, "schedule")).transpose()
}

pub fn save_schedule(schedule: &CookieBotSchedule) -> Result<(), String> {
  let connection = connect()?;
  let json = serde_json::to_string(schedule).map_err(|e| format!("encode schedule: {e}"))?;
  connection
    .execute(
      "INSERT INTO schedules (profile_id, enabled, next_run_at, data_json, updated_at)
       VALUES (?1, ?2, ?3, ?4, ?5)
       ON CONFLICT(profile_id) DO UPDATE SET
         enabled = excluded.enabled,
         next_run_at = excluded.next_run_at,
         data_json = excluded.data_json,
         updated_at = excluded.updated_at",
      params![
        schedule.profile_id,
        i64::from(schedule.enabled),
        schedule.next_run_at,
        json,
        now()
      ],
    )
    .map_err(|e| format!("save schedule: {e}"))?;
  Ok(())
}

pub fn delete_schedule(profile_id: &str) -> Result<bool, String> {
  let connection = connect()?;
  let removed = connection
    .execute(
      "DELETE FROM schedules WHERE profile_id = ?1",
      params![profile_id],
    )
    .map_err(|e| format!("delete schedule: {e}"))?;
  Ok(removed > 0)
}

pub fn insert_run(run: &CookieBotRun) -> Result<(), String> {
  let connection = connect()?;
  let json = serde_json::to_string(run).map_err(|e| format!("encode run: {e}"))?;
  connection
    .execute(
      "INSERT INTO runs (id, profile_id, status, created_at, data_json)
       VALUES (?1, ?2, ?3, ?4, ?5)",
      params![run.id, run.profile_id, run.status, now(), json],
    )
    .map_err(|e| format!("save run: {e}"))?;
  Ok(())
}

pub fn update_run(run: &CookieBotRun) -> Result<(), String> {
  let connection = connect()?;
  let json = serde_json::to_string(run).map_err(|e| format!("encode run: {e}"))?;
  connection
    .execute(
      "UPDATE runs SET status = ?2, data_json = ?3 WHERE id = ?1",
      params![run.id, run.status, json],
    )
    .map_err(|e| format!("save run: {e}"))?;
  Ok(())
}

pub fn get_run(run_id: &str) -> Result<Option<CookieBotRun>, String> {
  let connection = connect()?;
  let json: Option<String> = connection
    .query_row(
      "SELECT data_json FROM runs WHERE id = ?1",
      params![run_id],
      |row| row.get(0),
    )
    .optional()
    .map_err(|e| format!("read run: {e}"))?;
  json.map(|json| decode(&json, "run")).transpose()
}

/// One page of run history, newest first. `before` is the `created_at` cursor
/// of the previous page's last row.
pub fn list_runs(
  profile_id: Option<&str>,
  limit: u32,
  before: Option<&str>,
) -> Result<CookieBotRunPage, String> {
  let limit = limit.clamp(1, 200) as i64;
  let connection = connect()?;
  let mut sql = String::from("SELECT data_json, created_at FROM runs");
  let mut conditions = Vec::new();
  if profile_id.is_some() {
    conditions.push("profile_id = ?1");
  }
  if before.is_some() {
    conditions.push(if profile_id.is_some() {
      "created_at < ?2"
    } else {
      "created_at < ?1"
    });
  }
  if !conditions.is_empty() {
    sql.push_str(" WHERE ");
    sql.push_str(&conditions.join(" AND "));
  }
  sql.push_str(" ORDER BY created_at DESC LIMIT ?");
  sql.push_str(if profile_id.is_some() && before.is_some() {
    "3"
  } else if profile_id.is_some() || before.is_some() {
    "2"
  } else {
    "1"
  });

  let mut rows = Vec::new();
  let mut created_at = Vec::new();
  let mut statement = connection
    .prepare(&sql)
    .map_err(|e| format!("read runs: {e}"))?;
  let mut values: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
  if let Some(profile_id) = profile_id {
    values.push(Box::new(profile_id.to_string()));
  }
  if let Some(before) = before {
    values.push(Box::new(before.to_string()));
  }
  values.push(Box::new(limit));
  let refs: Vec<&dyn rusqlite::ToSql> = values.iter().map(|value| value.as_ref()).collect();
  let mapped = statement
    .query_map(refs.as_slice(), |row| {
      Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })
    .map_err(|e| format!("read runs: {e}"))?;
  for row in mapped {
    let (json, at) = row.map_err(|e| format!("read runs: {e}"))?;
    rows.push(decode(&json, "run")?);
    created_at.push(at);
  }
  // A full page means another page may exist; the cursor is the last row's
  // creation time, which no later insert can move backwards.
  let next_before = if rows.len() as i64 == limit {
    created_at.last().cloned()
  } else {
    None
  };
  Ok(CookieBotRunPage {
    runs: rows,
    next_before,
  })
}

/// Take the one run slot for a profile. False means another run owns it.
pub fn claim_active(profile_id: &str, run_id: &str) -> Result<bool, String> {
  let connection = connect()?;
  let inserted = connection
    .execute(
      "INSERT INTO active_runs (profile_id, run_id, started_at)
       VALUES (?1, ?2, ?3)
       ON CONFLICT(profile_id) DO NOTHING",
      params![profile_id, run_id, now()],
    )
    .map_err(|e| format!("claim profile run slot: {e}"))?;
  Ok(inserted == 1)
}

pub fn release_active(profile_id: &str, run_id: &str) -> Result<(), String> {
  let connection = connect()?;
  connection
    .execute(
      "DELETE FROM active_runs WHERE profile_id = ?1 AND run_id = ?2",
      params![profile_id, run_id],
    )
    .map_err(|e| format!("release profile run slot: {e}"))?;
  Ok(())
}

/// Every lease still on disk at startup belongs to a process that is gone
/// (the app is single-instance). Returns them and clears the table so the same
/// lease cannot block tonight's run.
pub fn take_stale_active() -> Result<Vec<(String, String)>, String> {
  let mut connection = connect()?;
  let transaction = connection
    .transaction()
    .map_err(|e| format!("recover stale run slots: {e}"))?;
  let mut stale = Vec::new();
  {
    let mut statement = transaction
      .prepare("SELECT profile_id, run_id FROM active_runs")
      .map_err(|e| format!("recover stale run slots: {e}"))?;
    let rows = statement
      .query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
      })
      .map_err(|e| format!("recover stale run slots: {e}"))?;
    for row in rows {
      stale.push(row.map_err(|e| format!("recover stale run slots: {e}"))?);
    }
  }
  transaction
    .execute("DELETE FROM active_runs", [])
    .map_err(|e| format!("recover stale run slots: {e}"))?;
  transaction
    .commit()
    .map_err(|e| format!("recover stale run slots: {e}"))?;
  Ok(stale)
}

pub fn list_templates() -> Result<Vec<CookieBotUserTemplate>, String> {
  let connection = connect()?;
  let mut statement = connection
    .prepare("SELECT data_json FROM user_templates ORDER BY updated_at DESC")
    .map_err(|e| format!("read site lists: {e}"))?;
  let rows = statement
    .query_map([], |row| row.get::<_, String>(0))
    .map_err(|e| format!("read site lists: {e}"))?;
  let mut templates = Vec::new();
  for row in rows {
    let json = row.map_err(|e| format!("read site lists: {e}"))?;
    templates.push(decode(&json, "site list")?);
  }
  Ok(templates)
}

pub fn get_template(id: &str) -> Result<Option<CookieBotUserTemplate>, String> {
  let connection = connect()?;
  let json: Option<String> = connection
    .query_row(
      "SELECT data_json FROM user_templates WHERE id = ?1",
      params![id],
      |row| row.get(0),
    )
    .optional()
    .map_err(|e| format!("read site list: {e}"))?;
  json.map(|json| decode(&json, "site list")).transpose()
}

pub fn save_template(template: &CookieBotUserTemplate) -> Result<(), String> {
  let connection = connect()?;
  let json = serde_json::to_string(template).map_err(|e| format!("encode site list: {e}"))?;
  connection
    .execute(
      "INSERT INTO user_templates (id, name, data_json, updated_at)
       VALUES (?1, ?2, ?3, ?4)
       ON CONFLICT(id) DO UPDATE SET
         name = excluded.name,
         data_json = excluded.data_json,
         updated_at = excluded.updated_at",
      params![template.id, template.name, json, now()],
    )
    .map_err(|e| format!("save site list: {e}"))?;
  Ok(())
}

pub fn delete_template(id: &str) -> Result<bool, String> {
  let connection = connect()?;
  let removed = connection
    .execute("DELETE FROM user_templates WHERE id = ?1", params![id])
    .map_err(|e| format!("delete site list: {e}"))?;
  Ok(removed > 0)
}

/// The local spend report for a calendar month (`YYYY-MM`, UTC), aggregated
/// from the run history. There is no billing here: `billed_seconds` is the
/// measured run time and nothing else.
pub fn usage(period: Option<&str>) -> Result<CookieBotUsage, String> {
  let period = period
    .map(str::to_string)
    .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m").to_string());
  let connection = connect()?;
  let mut statement = connection
    .prepare("SELECT data_json FROM runs WHERE created_at LIKE ?1 ORDER BY created_at ASC")
    .map_err(|e| format!("read local usage: {e}"))?;
  let rows = statement
    .query_map(params![format!("{period}%")], |row| row.get::<_, String>(0))
    .map_err(|e| format!("read local usage: {e}"))?;

  let mut runs = Vec::new();
  for row in rows {
    let json = row.map_err(|e| format!("read local usage: {e}"))?;
    runs.push(decode::<CookieBotRun>(&json, "run")?);
  }

  let used_seconds: u64 = runs.iter().map(|run| run.billed_seconds).sum();
  let failed = runs
    .iter()
    .filter(|run| run.status == "failed" || run.status == "cancelled")
    .count();
  let mut profiles: Vec<CookieBotUsageProfile> = Vec::new();
  for run in &runs {
    match profiles
      .iter_mut()
      .find(|profile| profile.profile_id == run.profile_id)
    {
      Some(profile) => {
        profile.runs += 1;
        profile.bot_hours += run.billed_seconds as f64 / 3600.0;
        if run.status == "failed" || run.status == "cancelled" {
          profile.runs_failed += 1;
        }
        profile.last_run_at = run
          .ended_at
          .clone()
          .or_else(|| run.started_at.clone())
          .or_else(|| Some(run.scheduled_for.clone()));
        profile.last_status = Some(run.status.clone());
      }
      None => profiles.push(CookieBotUsageProfile {
        profile_id: run.profile_id.clone(),
        profile_name: run.profile_name.clone(),
        owner_email: None,
        bot_hours: run.billed_seconds as f64 / 3600.0,
        runs: 1,
        runs_failed: usize::from(run.status == "failed" || run.status == "cancelled") as u32,
        last_run_at: run
          .ended_at
          .clone()
          .or_else(|| run.started_at.clone())
          .or_else(|| Some(run.scheduled_for.clone())),
        last_status: Some(run.status.clone()),
      }),
    }
  }
  profiles.sort_by_key(|a| std::cmp::Reverse(a.runs));

  Ok(CookieBotUsage {
    period,
    period_start: None,
    period_end: None,
    team_id: None,
    seats: 1,
    granted_hours: 0.0,
    used_hours: used_seconds as f64 / 3600.0,
    remaining_hours: 0.0,
    members: vec![CookieBotUsageMember {
      user_id: "local".to_string(),
      email: "local".to_string(),
      role: None,
      interactive_hours: 0.0,
      bot_hours: used_seconds as f64 / 3600.0,
      used_hours: used_seconds as f64 / 3600.0,
      sessions: 0,
      bot_runs: runs.len() as u32,
      bot_runs_failed: failed as u32,
    }],
    profiles,
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::cookie_bot::{CookieBotRun, CookieBotSchedule, CookieBotUserTemplate};
  use serial_test::serial;

  fn run(id: &str, profile_id: &str, status: &str, billed_seconds: u64) -> CookieBotRun {
    CookieBotRun {
      id: id.to_string(),
      profile_id: profile_id.to_string(),
      profile_name: Some("Profile".to_string()),
      user_id: None,
      email: None,
      team_id: None,
      trigger: "manual".to_string(),
      status: status.to_string(),
      scheduled_for: now(),
      dispatch_after: None,
      started_at: Some(now()),
      ended_at: Some(now()),
      max_minutes: 20,
      chunks_total: 1,
      chunk_index: 0,
      sites_total: 2,
      sites_visited: 2,
      sites_failed: 0,
      consent_dismissed: 0,
      billed_seconds,
      outcome_code: None,
      session_id: None,
    }
  }

  fn schedule(profile_id: &str) -> CookieBotSchedule {
    CookieBotSchedule {
      profile_id: profile_id.to_string(),
      profile_name: "Profile".to_string(),
      platform: "windows".to_string(),
      enabled: true,
      run_at_minute: 120,
      days_mask: 0b111_1111,
      slots: Vec::new(),
      timezone: "UTC".to_string(),
      preset: "balanced".to_string(),
      template_id: None,
      max_minutes: 45,
      sites: vec!["https://example.com".to_string()],
      jitter_seconds: 300,
      sync_enabled: false,
      encrypted_sync: false,
      has_proxy: true,
      proxy_remote_reachable: false,
      touch_fingerprint: false,
      sticky_exit: false,
      profile_state_at: None,
      exit_check: None,
      blocked_by: None,
      next_run_at: None,
      last_run_at: None,
      last_run_id: None,
      owner_user_id: None,
      owner_email: None,
      updated_at: None,
    }
  }

  #[test]
  #[serial]
  fn schedules_round_trip_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    storage_ready().unwrap();
    assert!(load_schedules().unwrap().is_empty());

    let mut saved = schedule("profile-a");
    saved.next_run_at = Some("2026-12-13T02:00:00Z".to_string());
    save_schedule(&saved).unwrap();

    let loaded = get_schedule("profile-a").unwrap().expect("stored schedule");
    assert_eq!(loaded.profile_id, "profile-a");
    assert_eq!(loaded.max_minutes, 45);
    assert_eq!(loaded.next_run_at.as_deref(), Some("2026-12-13T02:00:00Z"));

    assert_eq!(load_schedules().unwrap().len(), 1);
    assert!(delete_schedule("profile-a").unwrap());
    assert!(!delete_schedule("profile-a").unwrap());
    assert!(get_schedule("profile-a").unwrap().is_none());
  }

  #[test]
  #[serial]
  fn runs_page_backwards_and_aggregate_usage() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    storage_ready().unwrap();
    insert_run(&run("run-1", "profile-a", "succeeded", 600)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    insert_run(&run("run-2", "profile-a", "failed", 300)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    insert_run(&run("run-3", "profile-b", "succeeded", 120)).unwrap();

    let page = list_runs(Some("profile-a"), 1, None).unwrap();
    assert_eq!(page.runs.len(), 1);
    assert_eq!(page.runs[0].id, "run-2");
    let cursor = page.next_before.expect("more rows");
    // With room for the rest of the page, the answer is the last one and the
    // cursor is empty.
    let next = list_runs(Some("profile-a"), 10, Some(&cursor)).unwrap();
    assert_eq!(next.runs.len(), 1);
    assert_eq!(next.runs[0].id, "run-1");
    assert!(next.next_before.is_none());

    let usage = usage(None).unwrap();
    assert_eq!(usage.members[0].bot_runs, 3);
    assert_eq!(usage.members[0].bot_runs_failed, 1);
    assert!((usage.used_hours - (1020.0 / 3600.0)).abs() < 1e-9);
    assert_eq!(usage.profiles.len(), 2);
    assert_eq!(usage.profiles[0].profile_id, "profile-a");
    assert_eq!(usage.profiles[0].runs, 2);
  }

  #[test]
  #[serial]
  fn a_profile_has_one_run_slot_and_stale_slots_are_recoverable() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    storage_ready().unwrap();

    assert!(claim_active("profile-a", "run-1").unwrap());
    assert!(!claim_active("profile-a", "run-2").unwrap());
    assert!(claim_active("profile-b", "run-3").unwrap());
    release_active("profile-a", "run-1").unwrap();
    assert!(claim_active("profile-a", "run-4").unwrap());

    let stale = take_stale_active().unwrap();
    assert_eq!(stale.len(), 2);
    assert!(take_stale_active().unwrap().is_empty());
  }

  #[test]
  #[serial]
  fn user_templates_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    storage_ready().unwrap();
    let template = CookieBotUserTemplate {
      id: "user:one".to_string(),
      name: "Shops".to_string(),
      sites: vec!["https://example.com".to_string()],
      updated_at: Some(now()),
    };
    save_template(&template).unwrap();
    let listed = list_templates().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "Shops");
    assert_eq!(get_template("user:one").unwrap().unwrap().sites.len(), 1);
    assert!(delete_template("user:one").unwrap());
    assert!(!delete_template("user:one").unwrap());
  }
}
