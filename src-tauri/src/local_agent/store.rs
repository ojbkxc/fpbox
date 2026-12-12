//! The local agent's SQLite store.
//!
//! One file under the data directory keeps what the runtime has to remember
//! across restarts: the task and step history, the daily action counters the
//! caps enforce, and (from W4.2) routines and their leases. The shape follows
//! `local_cookie_bot::store`: a JSON blob per row for the parts that grow, a
//! couple of indexed columns for the queries that matter, and no ORM.

use crate::agent_tasks::options::{ActionUsage, SiteActions};
use rusqlite::{params, Connection};
use std::path::PathBuf;
use std::time::Duration;

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

fn database_path() -> PathBuf {
  crate::app_dirs::data_dir()
    .join("agent")
    .join("local_agent.sqlite3")
}

pub(super) fn connect() -> Result<Connection, String> {
  let path = database_path();
  if let Some(parent) = path.parent() {
    std::fs::create_dir_all(parent).map_err(|e| format!("create agent data dir: {e}"))?;
  }
  let connection = Connection::open(&path).map_err(|e| format!("open local agent store: {e}"))?;
  connection
    .busy_timeout(BUSY_TIMEOUT)
    .map_err(|e| format!("configure local agent store: {e}"))?;
  ensure_schema(&connection)?;
  Ok(connection)
}

fn ensure_schema(connection: &Connection) -> Result<(), String> {
  connection
    .execute_batch(
      "CREATE TABLE IF NOT EXISTS tasks (
         id TEXT PRIMARY KEY,
         profile_id TEXT NOT NULL,
         batch_id TEXT,
         routine_id TEXT,
         prompt TEXT NOT NULL,
         status TEXT NOT NULL,
         error TEXT,
         result TEXT,
         created_at TEXT NOT NULL,
         started_at TEXT,
         finished_at TEXT
       );
       CREATE TABLE IF NOT EXISTS steps (
         task_id TEXT NOT NULL,
         seq INTEGER NOT NULL,
         kind TEXT NOT NULL,
         text TEXT NOT NULL,
         url TEXT,
         tool TEXT,
         at INTEGER NOT NULL,
         PRIMARY KEY (task_id, seq)
       );
       CREATE TABLE IF NOT EXISTS action_usage (
         profile_id TEXT NOT NULL,
         day TEXT NOT NULL,
         site TEXT NOT NULL,
         actions INTEGER NOT NULL,
         PRIMARY KEY (profile_id, day, site)
       );
       CREATE TABLE IF NOT EXISTS routines (
         id TEXT PRIMARY KEY,
         data_json TEXT NOT NULL,
         enabled INTEGER NOT NULL,
         next_run_at TEXT,
         updated_at TEXT NOT NULL
       );
       CREATE TABLE IF NOT EXISTS routine_runs (
         id TEXT PRIMARY KEY,
         routine_id TEXT NOT NULL,
         batch_id TEXT,
         profile_id TEXT,
         status TEXT NOT NULL,
         summary TEXT,
         error TEXT,
         data_json TEXT,
         created_at TEXT NOT NULL,
         finished_at TEXT
       );
       CREATE TABLE IF NOT EXISTS active_runs (
         profile_id TEXT PRIMARY KEY,
         run_id TEXT NOT NULL,
         created_at TEXT NOT NULL
       );",
    )
    .map_err(|e| format!("create local agent schema: {e}"))
}

/// Take a profile's run lease for `run_id`. False means another run holds it.
/// The lease is claimed under the run's own id, so the final report (or the
/// startup sweep) releases exactly the row it made.
pub fn claim_active(profile_id: &str, run_id: &str) -> Result<bool, String> {
  let connection = connect()?;
  let inserted = connection
    .execute(
      "INSERT INTO active_runs (profile_id, run_id, created_at)
       VALUES (?1, ?2, ?3)
       ON CONFLICT(profile_id) DO NOTHING",
      params![profile_id, run_id, now()],
    )
    .map_err(|e| format!("claim local run slot: {e}"))?;
  Ok(inserted == 1)
}

/// Free the profile's lease, if it is this run's.
pub fn release_active(profile_id: &str, run_id: &str) -> Result<(), String> {
  let connection = connect()?;
  connection
    .execute(
      "DELETE FROM active_runs WHERE profile_id = ?1 AND run_id = ?2",
      params![profile_id, run_id],
    )
    .map_err(|e| format!("release local run slot: {e}"))?;
  Ok(())
}

/// Readiness the capability probe can ask without touching the network.
pub fn storage_ready() -> Result<(), String> {
  connect().map(|_| ())
}

pub(super) fn now() -> String {
  chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// The UTC day action counters are kept by.
pub fn today() -> String {
  chrono::Utc::now().format("%Y-%m-%d").to_string()
}

/// One task as it starts. `batch_id`/`routine_id` are set by the callers that
/// know them; a chat turn leaves both empty.
pub struct TaskRecord {
  pub id: String,
  pub profile_id: String,
  pub batch_id: Option<String>,
  pub routine_id: Option<String>,
  pub prompt: String,
}

pub fn start_task(record: &TaskRecord) -> Result<(), String> {
  let connection = connect()?;
  connection
    .execute(
      "INSERT INTO tasks (id, profile_id, batch_id, routine_id, prompt, status, created_at, started_at)
       VALUES (?1, ?2, ?3, ?4, ?5, 'running', ?6, ?6)",
      params![
        record.id,
        record.profile_id,
        record.batch_id,
        record.routine_id,
        record.prompt,
        now(),
      ],
    )
    .map_err(|e| format!("start local agent task: {e}"))?;
  Ok(())
}

pub fn finish_task(
  id: &str,
  status: &str,
  error: Option<&str>,
  result: Option<&str>,
) -> Result<(), String> {
  let connection = connect()?;
  connection
    .execute(
      "UPDATE tasks SET status = ?2, error = ?3, result = ?4, finished_at = ?5 WHERE id = ?1",
      params![id, status, error, result, now()],
    )
    .map_err(|e| format!("finish local agent task: {e}"))?;
  Ok(())
}

/// One observed step. `seq` is the runtime's own counter, so two steps that
/// land in the same millisecond keep their order.
pub fn append_step(
  task_id: &str,
  seq: u64,
  kind: &str,
  text: &str,
  url: Option<&str>,
  tool: Option<&str>,
  at_ms: u64,
) -> Result<(), String> {
  let connection = connect()?;
  connection
    .execute(
      "INSERT OR REPLACE INTO steps (task_id, seq, kind, text, url, tool, at)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
      params![task_id, seq as i64, kind, text, url, tool, at_ms as i64],
    )
    .map_err(|e| format!("save local agent step: {e}"))?;
  Ok(())
}

/// A task's steps, oldest first, as `(kind, text, tool)`.
#[allow(dead_code)] // read back by the local routine run records (W4.2)
pub fn steps(task_id: &str) -> Result<Vec<(String, String, Option<String>)>, String> {
  let connection = connect()?;
  let mut statement = connection
    .prepare("SELECT kind, text, tool FROM steps WHERE task_id = ?1 ORDER BY seq ASC")
    .map_err(|e| format!("read local agent steps: {e}"))?;
  let rows = statement
    .query_map(params![task_id], |row| {
      Ok((
        row.get::<_, String>(0)?,
        row.get::<_, String>(1)?,
        row.get(2)?,
      ))
    })
    .map_err(|e| format!("read local agent steps: {e}"))?;
  let mut out = Vec::new();
  for row in rows {
    out.push(row.map_err(|e| format!("read local agent step: {e}"))?);
  }
  Ok(out)
}

/// Count one action against the profile, in total and on the site it touched.
/// `site` is the page's host, or `-` when the loop could not name one.
pub fn record_action(profile_id: &str, day: &str, site: &str, count: u64) -> Result<(), String> {
  let connection = connect()?;
  connection
    .execute(
      "INSERT INTO action_usage (profile_id, day, site, actions) VALUES (?1, ?2, ?3, ?4)
       ON CONFLICT(profile_id, day, site) DO UPDATE SET actions = actions + excluded.actions",
      params![profile_id, day, site, count as i64],
    )
    .map_err(|e| format!("count local agent action: {e}"))?;
  Ok(())
}

/// Actions this profile took today, in all.
pub fn actions_today(profile_id: &str, day: &str) -> Result<u64, String> {
  let connection = connect()?;
  let total: i64 = connection
    .query_row(
      "SELECT COALESCE(SUM(actions), 0) FROM action_usage WHERE profile_id = ?1 AND day = ?2",
      params![profile_id, day],
      |row| row.get(0),
    )
    .map_err(|e| format!("read local agent usage: {e}"))?;
  Ok(total.max(0) as u64)
}

/// Actions this profile took today on one site.
pub fn actions_today_on(profile_id: &str, day: &str, site: &str) -> Result<u64, String> {
  let connection = connect()?;
  let total: i64 = connection
    .query_row(
      "SELECT COALESCE(SUM(actions), 0) FROM action_usage
       WHERE profile_id = ?1 AND day = ?2 AND site = ?3",
      params![profile_id, day, site],
      |row| row.get(0),
    )
    .map_err(|e| format!("read local agent usage: {e}"))?;
  Ok(total.max(0) as u64)
}

/// A profile's usage today, in the shape `get_agent_action_usage` answers.
pub fn usage(profile_id: &str, day: &str) -> Result<ActionUsage, String> {
  let connection = connect()?;
  let mut statement = connection
    .prepare(
      "SELECT site, actions FROM action_usage
       WHERE profile_id = ?1 AND day = ?2
       ORDER BY actions DESC, site ASC",
    )
    .map_err(|e| format!("read local agent usage: {e}"))?;
  let rows = statement
    .query_map(params![profile_id, day], |row| {
      Ok(SiteActions {
        host: row.get::<_, String>(0)?,
        actions: row.get::<_, i64>(1)?.max(0) as u64,
      })
    })
    .map_err(|e| format!("read local agent usage: {e}"))?;
  let mut usage = ActionUsage {
    day: day.to_string(),
    ..Default::default()
  };
  for row in rows {
    let site = row.map_err(|e| format!("read local agent usage: {e}"))?;
    usage.actions = usage.actions.saturating_add(site.actions);
    usage.sites.push(site);
  }
  Ok(usage)
}

#[cfg(test)]
mod tests {
  use super::*;
  use serial_test::serial;

  fn test_store() -> (tempfile::TempDir, crate::app_dirs::TestDirGuard) {
    let dir = tempfile::tempdir().unwrap();
    let guard = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    storage_ready().unwrap();
    (dir, guard)
  }

  #[test]
  #[serial]
  fn a_task_and_its_steps_round_trip() {
    let (_dir, _data) = test_store();
    start_task(&TaskRecord {
      id: "task-1".to_string(),
      profile_id: "profile-a".to_string(),
      batch_id: Some("batch-1".to_string()),
      routine_id: None,
      prompt: "Read the inbox".to_string(),
    })
    .unwrap();
    append_step("task-1", 1, "think", "looking", None, None, 10).unwrap();
    append_step(
      "task-1",
      2,
      "act",
      "open the site",
      Some("https://example.com"),
      Some("navigate"),
      20,
    )
    .unwrap();
    let steps = steps("task-1").unwrap();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[1].0, "act");
    assert_eq!(steps[1].2.as_deref(), Some("navigate"));
    finish_task("task-1", "done", None, Some("all good")).unwrap();
  }

  #[test]
  #[serial]
  fn action_counters_add_up_per_day_and_site() {
    let (_dir, _data) = test_store();
    record_action("profile-a", "2026-12-12", "example.com", 2).unwrap();
    record_action("profile-a", "2026-12-12", "example.com", 3).unwrap();
    record_action("profile-a", "2026-12-12", "other.example", 1).unwrap();
    record_action("profile-a", "2026-12-13", "example.com", 9).unwrap();
    record_action("profile-b", "2026-12-12", "example.com", 4).unwrap();

    assert_eq!(actions_today("profile-a", "2026-12-12").unwrap(), 6);
    assert_eq!(
      actions_today_on("profile-a", "2026-12-12", "example.com").unwrap(),
      5
    );
    let usage = usage("profile-a", "2026-12-12").unwrap();
    assert_eq!(usage.day, "2026-12-12");
    assert_eq!(usage.actions, 6);
    assert_eq!(usage.sites[0].host, "example.com");
    assert_eq!(usage.sites[0].actions, 5);
  }

  #[test]
  #[serial]
  fn an_unopened_store_is_created_by_the_readiness_check() {
    let (_dir, _data) = test_store();
    assert!(database_path().exists());
    assert_eq!(actions_today("profile-a", "2026-12-12").unwrap(), 0);
  }
}
