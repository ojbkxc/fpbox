//! The local routine library: the routines a community install keeps, the
//! runs they make, and the rows their reports land in.
//!
//! The cloud used to own all of this — the routines, their schedule, the run
//! records and the next fire of each. Here they share the agent's SQLite
//! store (`local_agent::store`): the JSON blob is the routine as the commands
//! speak it, and three indexed columns answer the only queries that matter —
//! which routines are due, what a run's state is, and which profile's run
//! lease is held.
//!
//! Reliability rules follow the local Cookie Bot's scheduler: one run per
//! profile enforced by the `active_runs` lease; a fire less than an hour late
//! runs late; a fire later than that is recorded as `missed`; and every lease
//! left on disk at startup belonged to a process that is gone, so its run is
//! marked `failed`/`interrupted` and the lease is released.

use crate::agent_tasks::{
  Fire, Routine, RoutineDraft, RoutineRun, RoutineSchedule, StartedBatch, StartedRun,
};
use crate::local_agent::{cron, store};
use chrono::{DateTime, Utc};
use rusqlite::params;
use serde_json::{Map, Value};

/// A fire later than this is not dispatched: the moment it belonged to is
/// over, and a task started now would act on stale intent.
const MAX_LATENESS_SECS: i64 = 3600;

/// Statuses that ended a run; the run's lease is released when one lands.
const FINAL: [&str; 7] = [
  "done",
  "failed",
  "stopped",
  "no_credits",
  "budget",
  "missed",
  "skipped",
];

fn missing() -> String {
  crate::backend_error("AGENT_ROUTINE_NOT_FOUND")
}

/// The schedule's cron as this install can run it, or the refusal the save
/// answers with.
fn parsed_cron(schedule: &RoutineSchedule) -> Result<cron::Cron, String> {
  schedule
    .timezone
    .trim()
    .parse::<chrono_tz::Tz>()
    .map_err(|_| crate::backend_error("AGENT_SCHEDULE_INVALID"))?;
  cron::parse(&schedule.cron)
}

fn stamp(at: DateTime<Utc>) -> String {
  at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// The routine's next fire after `after`, or the refusal a save answers with.
fn next_fire(routine: &Routine, after: DateTime<Utc>) -> Result<Option<String>, String> {
  let Some(schedule) = &routine.schedule else {
    return Ok(None);
  };
  if !routine.enabled {
    return Ok(None);
  }
  let parsed = parsed_cron(schedule)?;
  let tz = crate::local_cookie_bot::scheduler::timezone(&schedule.timezone);
  parsed
    .next_after(tz, after)
    .map(|at| Some(stamp(at)))
    .ok_or_else(|| {
      crate::backend_error_with_detail("LOCAL_CRON_UNSUPPORTED", "the schedule never fires")
    })
}

fn insert_routine_row(routine: &Routine) -> Result<(), String> {
  let connection = store::connect()?;
  let data = serde_json::to_string(routine).map_err(|e| format!("serialize local routine: {e}"))?;
  connection
    .execute(
      "INSERT INTO routines (id, data_json, enabled, next_run_at, updated_at)
       VALUES (?1, ?2, ?3, ?4, ?5)
       ON CONFLICT(id) DO UPDATE SET
         data_json = excluded.data_json,
         enabled = excluded.enabled,
         next_run_at = excluded.next_run_at,
         updated_at = excluded.updated_at",
      params![
        routine.id,
        data,
        i64::from(routine.enabled),
        routine.next_run_at,
        routine.updated_at,
      ],
    )
    .map_err(|e| format!("save local routine: {e}"))?;
  Ok(())
}

/// Create (no `id`) or replace a routine. The next fire is computed here the
/// same way the scheduler advances it.
pub fn save(id: Option<&str>, draft: RoutineDraft) -> Result<Routine, String> {
  let existing = match id {
    Some(id) => Some(get(id)?),
    None => None,
  };
  let now = store::now();
  let mut routine = Routine {
    id: existing
      .as_ref()
      .map(|routine| routine.id.clone())
      .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
    name: draft.name,
    prompt: draft.prompt,
    start_url: draft.start_url,
    profile_ids: draft.profile_ids,
    schedule: draft.schedule,
    max_credits_per_run: draft.max_credits_per_run,
    concurrency: draft.concurrency,
    enabled: draft.enabled,
    effort: draft.effort,
    pace: draft.pace,
    caps: draft.caps,
    output: draft.output,
    playbook_ids: draft.playbook_ids,
    // Webhooks are a cloud surface; a local routine never carries one.
    hook: existing.as_ref().and_then(|routine| routine.hook.clone()),
    next_run_at: None,
    created_at: existing
      .as_ref()
      .and_then(|routine| routine.created_at.clone())
      .or_else(|| Some(now.clone())),
    updated_at: Some(now),
  };
  routine.next_run_at = next_fire(&routine, Utc::now())?;
  insert_routine_row(&routine)?;
  Ok(routine)
}

pub fn list() -> Result<Vec<Routine>, String> {
  let connection = store::connect()?;
  let mut statement = connection
    .prepare("SELECT data_json FROM routines ORDER BY updated_at DESC")
    .map_err(|e| format!("read local routines: {e}"))?;
  let rows = statement
    .query_map([], |row| row.get::<_, String>(0))
    .map_err(|e| format!("read local routines: {e}"))?;
  let mut routines = Vec::new();
  for row in rows {
    let json = row.map_err(|e| format!("read local routine: {e}"))?;
    match serde_json::from_str::<Routine>(&json) {
      Ok(routine) => routines.push(routine),
      Err(e) => log::warn!("Local routine skipped unreadable err=\"{e}\""),
    }
  }
  Ok(routines)
}

pub fn get(id: &str) -> Result<Routine, String> {
  let connection = store::connect()?;
  let json: Option<String> = connection
    .query_row(
      "SELECT data_json FROM routines WHERE id = ?1",
      params![id],
      |row| row.get(0),
    )
    .ok();
  json
    .and_then(|json| serde_json::from_str::<Routine>(&json).ok())
    .ok_or_else(missing)
}

pub fn delete(id: &str) -> Result<(), String> {
  let connection = store::connect()?;
  let removed = connection
    .execute("DELETE FROM routines WHERE id = ?1", params![id])
    .map_err(|e| format!("delete local routine: {e}"))?;
  if removed == 0 {
    return Err(missing());
  }
  connection
    .execute(
      "DELETE FROM routine_runs WHERE routine_id = ?1",
      params![id],
    )
    .map_err(|e| format!("delete local routine runs: {e}"))?;
  Ok(())
}

#[allow(clippy::too_many_arguments)] // one INSERT's columns, in their order
fn insert_run_row(
  run_id: &str,
  routine_id: &str,
  batch_id: Option<&str>,
  profile_id: Option<&str>,
  status: &str,
  error: Option<&str>,
  created_at: &str,
  finished_at: Option<&str>,
) -> Result<(), String> {
  let connection = store::connect()?;
  connection
    .execute(
      "INSERT OR REPLACE INTO routine_runs
         (id, routine_id, batch_id, profile_id, status, summary, error, data_json, created_at, finished_at)
       VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, NULL, ?7, ?8)",
      params![
        run_id,
        routine_id,
        batch_id,
        profile_id,
        status,
        error,
        created_at,
        finished_at,
      ],
    )
    .map_err(|e| format!("save local routine run: {e}"))?;
  Ok(())
}

fn runs_of_batch(routine_id: &str, batch_id: &str) -> Result<Vec<StartedRun>, String> {
  let connection = store::connect()?;
  let mut statement = connection
    .prepare(
      "SELECT id, profile_id FROM routine_runs
       WHERE routine_id = ?1 AND batch_id = ?2 AND profile_id IS NOT NULL
       ORDER BY created_at ASC, id ASC",
    )
    .map_err(|e| format!("read local routine runs: {e}"))?;
  let rows = statement
    .query_map(params![routine_id, batch_id], |row| {
      Ok(StartedRun {
        run_id: row.get::<_, String>(0)?,
        profile_id: row.get::<_, String>(1)?,
      })
    })
    .map_err(|e| format!("read local routine runs: {e}"))?;
  let mut runs = Vec::new();
  for row in rows {
    runs.push(row.map_err(|e| format!("read local routine run: {e}"))?);
  }
  Ok(runs)
}

/// A batch's runs: the ones a claimed fire already made, or new pending rows
/// for each profile, each with the profile's run lease claimed best-effort.
pub fn start_runs(
  routine_id: &str,
  profile_ids: &[String],
  batch_id: Option<&str>,
) -> Result<StartedBatch, String> {
  get(routine_id)?;
  if let Some(batch_id) = batch_id {
    let made = runs_of_batch(routine_id, batch_id)?;
    if !made.is_empty() {
      return Ok(StartedBatch {
        batch_id: batch_id.to_string(),
        runs: made,
      });
    }
  }
  let batch_id = batch_id
    .map(str::to_string)
    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
  let now = store::now();
  let mut runs = Vec::with_capacity(profile_ids.len());
  for profile_id in profile_ids {
    let run_id = uuid::Uuid::new_v4().to_string();
    insert_run_row(
      &run_id,
      routine_id,
      Some(&batch_id),
      Some(profile_id),
      "pending",
      None,
      &now,
      None,
    )?;
    // A leased profile still gets its row; the batch's start is what refuses
    // it (AGENT_BUSY), and its report lands normally without a lease to free.
    if let Err(e) = store::claim_active(profile_id, &run_id) {
      log::warn!("Local routine run lease not claimed profile={profile_id} err=\"{e}\"");
    }
    runs.push(StartedRun {
      run_id,
      profile_id: profile_id.clone(),
    });
  }
  Ok(StartedBatch { batch_id, runs })
}

/// Every routine whose next fire is due, as a fresh batch each. Late fires
/// under an hour run late; later ones are recorded as missed and the routine
/// moves on.
pub fn claim_fires() -> Result<Vec<Fire>, String> {
  let due = {
    let connection = store::connect()?;
    let now = store::now();
    let mut statement = connection
      .prepare(
        "SELECT data_json FROM routines
         WHERE enabled = 1 AND next_run_at IS NOT NULL AND next_run_at <= ?1
         ORDER BY next_run_at ASC",
      )
      .map_err(|e| format!("read due local routines: {e}"))?;
    let rows = statement
      .query_map(params![now], |row| row.get::<_, String>(0))
      .map_err(|e| format!("read due local routines: {e}"))?;
    let mut due = Vec::new();
    for row in rows {
      let json = row.map_err(|e| format!("read due local routine: {e}"))?;
      match serde_json::from_str::<Routine>(&json) {
        Ok(routine) => due.push(routine),
        Err(e) => log::warn!("Local routine skipped unreadable err=\"{e}\""),
      }
    }
    due
  };

  let now = Utc::now();
  let mut fires = Vec::new();
  for mut routine in due {
    let Some(schedule) = routine.schedule.clone() else {
      continue;
    };
    let Ok(parsed) = cron::parse(&schedule.cron) else {
      // A stored schedule this build cannot parse never fires; it will be
      // rewritten by the next save.
      continue;
    };
    let tz = crate::local_cookie_bot::scheduler::timezone(&schedule.timezone);
    let due_at = routine
      .next_run_at
      .as_deref()
      .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
      .map(|at| at.with_timezone(&Utc));
    let late = due_at.map(|at| (now - at).num_seconds()).unwrap_or(0);
    let batch_id = uuid::Uuid::new_v4().to_string();
    if late > MAX_LATENESS_SECS {
      log::info!(
        "Local routine fire missed routine={} late_secs={late}",
        routine.id
      );
      let created = store::now();
      for profile_id in &routine.profile_ids {
        let run_id = uuid::Uuid::new_v4().to_string();
        insert_run_row(
          &run_id,
          &routine.id,
          Some(&batch_id),
          Some(profile_id),
          "missed",
          Some("DESKTOP_OFFLINE"),
          &created,
          Some(&created),
        )?;
      }
    } else {
      let started = start_runs(&routine.id, &routine.profile_ids, Some(&batch_id))?;
      fires.push(Fire {
        routine_id: routine.id.clone(),
        batch_id: started.batch_id,
        trigger: Some("schedule".to_string()),
        input: None,
      });
    }
    routine.next_run_at = parsed.next_after(tz, now).map(stamp);
    if let Err(e) = insert_routine_row(&routine) {
      log::warn!(
        "Local routine next fire not advanced routine={} err=\"{e}\"",
        routine.id
      );
    }
  }
  Ok(fires)
}

/// A routine's runs, newest first.
pub fn runs(routine_id: &str) -> Result<Vec<RoutineRun>, String> {
  let connection = store::connect()?;
  let mut statement = connection
    .prepare(
      "SELECT id, batch_id, profile_id, status, summary, error, data_json, created_at, finished_at
       FROM routine_runs WHERE routine_id = ?1
       ORDER BY created_at DESC, id DESC LIMIT 200",
    )
    .map_err(|e| format!("read local routine runs: {e}"))?;
  let rows = statement
    .query_map(params![routine_id], |row| {
      Ok(RoutineRun {
        run_id: row.get::<_, String>(0)?,
        batch_id: row.get(1)?,
        profile_id: row.get(2)?,
        status: row.get(3)?,
        summary: row.get(4)?,
        credits_used: None,
        error: row.get(5)?,
        created_at: row.get(7)?,
        finished_at: row.get(8)?,
        data: row
          .get::<_, Option<String>>(6)?
          .and_then(|json| serde_json::from_str::<Map<String, Value>>(&json).ok()),
      })
    })
    .map_err(|e| format!("read local routine runs: {e}"))?;
  let mut runs = Vec::new();
  for row in rows {
    runs.push(row.map_err(|e| format!("read local routine run: {e}"))?);
  }
  Ok(runs)
}

/// Write what a run reported into its row, and free the profile's lease when
/// the report is final.
pub fn record_report(run_id: &str, patch: &Value) -> Result<(), String> {
  let connection = store::connect()?;
  let row = connection
    .query_row(
      "SELECT profile_id, status, summary, error, data_json FROM routine_runs WHERE id = ?1",
      params![run_id],
      |row| {
        Ok((
          row.get::<_, Option<String>>(0)?,
          row.get::<_, String>(1)?,
          row.get::<_, Option<String>>(2)?,
          row.get::<_, Option<String>>(3)?,
          row.get::<_, Option<String>>(4)?,
        ))
      },
    )
    .ok();
  let Some((profile_id, mut status, mut summary, mut error, mut data)) = row else {
    // A report for a run this store never knew; nothing to keep.
    return Ok(());
  };
  if let Some(reported) = patch.get("status").and_then(Value::as_str) {
    status = reported.to_string();
  }
  if let Some(reported) = patch.get("summary").and_then(Value::as_str) {
    summary = Some(reported.to_string());
  }
  if let Some(reported) = patch.get("error").and_then(Value::as_str) {
    error = Some(reported.to_string());
  }
  if let Some(reported) = patch.get("data").filter(|data| data.is_object()) {
    data = serde_json::to_string(reported).ok();
  }
  let final_status = FINAL.contains(&status.as_str());
  let finished_at = final_status.then(store::now);
  connection
    .execute(
      "UPDATE routine_runs
       SET status = ?2, summary = ?3, error = ?4, data_json = ?5, finished_at = COALESCE(?6, finished_at)
       WHERE id = ?1",
      params![run_id, status, summary, error, data, finished_at],
    )
    .map_err(|e| format!("save local routine run report: {e}"))?;
  if final_status {
    if let Some(profile_id) = profile_id {
      if let Err(e) = store::release_active(&profile_id, run_id) {
        log::warn!("Local routine run lease not released profile={profile_id} err=\"{e}\"");
      }
    }
  }
  Ok(())
}

/// Mark every run a previous process left in flight as interrupted, and free
/// the profile leases it held. Batches do not survive a restart, so a pending
/// or running row at startup belongs to a process that is gone — whether or
/// not it managed to take the profile's lease.
pub fn recover_stale() -> Result<(), String> {
  let mut connection = store::connect()?;
  let transaction = connection
    .transaction()
    .map_err(|e| format!("recover local agent leases: {e}"))?;
  let now = store::now();
  let interrupted = transaction
    .execute(
      "UPDATE routine_runs SET status = 'failed', error = 'interrupted', finished_at = ?1
       WHERE status IN ('pending', 'running')",
      params![now],
    )
    .map_err(|e| format!("mark interrupted local runs: {e}"))?;
  transaction
    .execute("DELETE FROM active_runs", [])
    .map_err(|e| format!("clear stale local leases: {e}"))?;
  transaction
    .commit()
    .map_err(|e| format!("recover local agent leases: {e}"))?;
  if interrupted > 0 {
    log::info!("Local agent runs interrupted at startup runs={interrupted}");
  }
  Ok(())
}

/// The batch's rows as a table, the newest batch when none is named.
pub fn table(
  routine_id: &str,
  batch_id: Option<&str>,
) -> Result<crate::agent_tasks::output::Table, String> {
  let routine = get(routine_id)?;
  let runs = runs(routine_id)?;
  let batch = batch_id
    .map(str::trim)
    .filter(|batch| !batch.is_empty())
    .map(str::to_string)
    .or_else(|| runs.first().and_then(|run| run.batch_id.clone()));
  Ok(crate::agent_tasks::output::Table {
    batch_id: batch.clone(),
    columns: routine.columns(),
    rows: runs
      .into_iter()
      .filter(|run| run.batch_id == batch)
      .map(|run| crate::agent_tasks::output::TableRow {
        run_id: run.run_id,
        profile_id: run.profile_id,
        status: run.status,
        finished_at: run.finished_at,
        data: run.data.unwrap_or_default(),
      })
      .collect(),
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::agent_tasks::options::{Effort, Pace};
  use serde_json::json;

  fn test_store() -> (tempfile::TempDir, crate::app_dirs::TestDirGuard) {
    let dir = tempfile::tempdir().unwrap();
    let guard = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    store::storage_ready().unwrap();
    (dir, guard)
  }

  fn draft(name: &str, cron_text: Option<&str>) -> RoutineDraft {
    RoutineDraft {
      name: name.to_string(),
      prompt: "Read the inbox".to_string(),
      start_url: None,
      profile_ids: vec!["p1".to_string()],
      schedule: cron_text.map(|cron| RoutineSchedule {
        cron: cron.to_string(),
        timezone: "UTC".to_string(),
      }),
      max_credits_per_run: None,
      concurrency: None,
      enabled: true,
      effort: Some(Effort::Standard),
      pace: Some(Pace::Human),
      caps: None,
      output: None,
      playbook_ids: Vec::new(),
    }
  }

  /// Move a routine's stored next fire into the past, as a clock that waited
  /// would find it.
  fn force_due(id: &str, secs_ago: i64) {
    let at = (Utc::now() - chrono::Duration::seconds(secs_ago)).to_rfc3339();
    let connection = store::connect().unwrap();
    let json: String = connection
      .query_row(
        "SELECT data_json FROM routines WHERE id = ?1",
        params![id],
        |row| row.get(0),
      )
      .unwrap();
    let mut routine: Routine = serde_json::from_str(&json).unwrap();
    routine.next_run_at = Some(at.clone());
    let data = serde_json::to_string(&routine).unwrap();
    connection
      .execute(
        "UPDATE routines SET data_json = ?2, next_run_at = ?3 WHERE id = ?1",
        params![id, data, at],
      )
      .unwrap();
  }

  #[test]
  #[serial_test::serial]
  fn a_routine_round_trips_with_its_next_fire() {
    let (_dir, _data) = test_store();
    let saved = save(None, draft("Morning check", Some("30 9 * * 1-5"))).unwrap();
    assert!(saved.next_run_at.is_some());
    let listed = list().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "Morning check");
    assert_eq!(listed[0].id, saved.id);

    let mut changed = draft("Morning check", Some("30 9 * * 1-5"));
    changed.enabled = false;
    let updated = save(Some(&saved.id), changed).unwrap();
    assert_eq!(updated.id, saved.id);
    assert_eq!(updated.created_at, saved.created_at, "created at keeps");
    assert!(
      updated.next_run_at.is_none(),
      "a switched-off routine has no fire"
    );
    assert!(!list().unwrap()[0].enabled);

    let mut on_again = draft("Morning check", Some("30 9 * * 1-5"));
    on_again.enabled = true;
    assert!(save(Some(&saved.id), on_again)
      .unwrap()
      .next_run_at
      .is_some());

    delete(&saved.id).unwrap();
    assert!(list().unwrap().is_empty());
    assert!(get(&saved.id)
      .unwrap_err()
      .contains("AGENT_ROUTINE_NOT_FOUND"));
  }

  #[test]
  #[serial_test::serial]
  fn an_unsupported_cron_or_zone_is_refused_on_save() {
    let (_dir, _data) = test_store();
    let error = save(None, draft("Weekdays", Some("0 9 * * MON"))).unwrap_err();
    assert!(error.contains("LOCAL_CRON_UNSUPPORTED"), "{error}");
    let mut zoned = draft("Weekdays", Some("0 9 * * 1-5"));
    zoned.schedule.as_mut().unwrap().timezone = "not/a-zone".to_string();
    let error = save(None, zoned).unwrap_err();
    assert!(error.contains("AGENT_SCHEDULE_INVALID"), "{error}");
    let never = save(None, draft("Never", Some("0 9 30 2 *"))).unwrap_err();
    assert!(never.contains("LOCAL_CRON_UNSUPPORTED"), "{never}");
    assert!(list().unwrap().is_empty(), "nothing was stored");
  }

  #[test]
  #[serial_test::serial]
  fn a_due_routine_makes_a_batch_and_advances_its_fire() {
    let (_dir, _data) = test_store();
    let routine = save(None, draft("Morning check", Some("30 9 * * 1-5"))).unwrap();
    force_due(&routine.id, 60);

    let fires = claim_fires().unwrap();
    assert_eq!(fires.len(), 1);
    assert_eq!(fires[0].routine_id, routine.id);
    assert_eq!(fires[0].trigger.as_deref(), Some("schedule"));
    let runs = runs(&routine.id).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, "pending");
    assert_eq!(
      runs[0].batch_id.as_deref(),
      Some(fires[0].batch_id.as_str())
    );
    // The fire advanced: the same routine is not due again.
    assert!(claim_fires().unwrap().is_empty());
  }

  #[test]
  #[serial_test::serial]
  fn a_fire_over_an_hour_late_is_recorded_missed_and_frees_nothing() {
    let (_dir, _data) = test_store();
    let routine = save(None, draft("Morning check", Some("30 9 * * 1-5"))).unwrap();
    force_due(&routine.id, 2 * 3600);

    assert!(claim_fires().unwrap().is_empty());
    let runs = runs(&routine.id).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, "missed");
    assert_eq!(runs[0].error.as_deref(), Some("DESKTOP_OFFLINE"));
    assert!(
      store::claim_active("p1", "probe").unwrap(),
      "a missed fire starts no browser"
    );
    store::release_active("p1", "probe").unwrap();
  }

  #[test]
  #[serial_test::serial]
  fn a_switched_off_or_unscheduled_routine_never_fires() {
    let (_dir, _data) = test_store();
    let mut off = draft("Off", Some("30 9 * * 1-5"));
    off.enabled = false;
    let off = save(None, off).unwrap();
    force_due(&off.id, 60);
    let plain = save(None, draft("No schedule", None)).unwrap();
    assert!(claim_fires().unwrap().is_empty());
    assert!(runs(&off.id).unwrap().is_empty());
    assert!(runs(&plain.id).unwrap().is_empty());
  }

  #[test]
  #[serial_test::serial]
  fn a_run_lease_is_freed_by_its_final_report_so_the_next_claim_works() {
    let (_dir, _data) = test_store();
    let routine = save(None, draft("Morning check", Some("30 9 * * 1-5"))).unwrap();
    let started = start_runs(&routine.id, &["p1".to_string()], None).unwrap();
    let run_id = started.runs[0].run_id.clone();
    assert!(
      !store::claim_active("p1", "someone-else").unwrap(),
      "the run's own id holds the lease"
    );

    record_report(&run_id, &json!({ "status": "running" })).unwrap();
    record_report(
      &run_id,
      &json!({ "status": "done", "summary": "3 orders", "data": { "Orders": 3 } }),
    )
    .unwrap();
    let back = runs(&routine.id).unwrap();
    assert_eq!(back[0].status, "done");
    assert_eq!(back[0].summary.as_deref(), Some("3 orders"));
    assert_eq!(back[0].data.as_ref().unwrap()["Orders"], 3);
    assert!(back[0].finished_at.is_some());

    assert!(
      store::claim_active("p1", "next-run").unwrap(),
      "the final report released the lease"
    );
    store::release_active("p1", "next-run").unwrap();
  }

  #[test]
  #[serial_test::serial]
  fn a_startup_sweep_marks_leased_runs_interrupted_and_frees_them() {
    let (_dir, _data) = test_store();
    let routine = save(None, draft("Morning check", Some("30 9 * * 1-5"))).unwrap();
    start_runs(&routine.id, &["p1".to_string()], None).unwrap();
    // A row whose profile was busy at claim time holds no lease, but a
    // restart killed it just the same; it must not linger as pending.
    insert_run_row(
      "unleased-run",
      &routine.id,
      Some("batch-x"),
      Some("p2"),
      "pending",
      None,
      &store::now(),
      None,
    )
    .unwrap();
    recover_stale().unwrap();
    let back = runs(&routine.id).unwrap();
    assert_eq!(back[0].status, "failed");
    assert_eq!(back[0].error.as_deref(), Some("interrupted"));
    let unleased = back
      .iter()
      .find(|run| run.run_id == "unleased-run")
      .expect("the unleased row is kept");
    assert_eq!(unleased.status, "failed");
    assert_eq!(unleased.error.as_deref(), Some("interrupted"));
    assert!(
      store::claim_active("p1", "probe").unwrap(),
      "the sweep freed the profile"
    );
    store::release_active("p1", "probe").unwrap();
  }

  #[test]
  #[serial_test::serial]
  fn the_table_shows_the_newest_batch_by_its_columns() {
    let (_dir, _data) = test_store();
    let mut with_output = draft("Orders", Some("30 9 * * 1-5"));
    with_output.output = Some(crate::agent_tasks::output::Output {
      columns: vec![crate::agent_tasks::output::Column {
        name: "Orders".to_string(),
        kind: crate::agent_tasks::output::ColumnKind::Number,
      }],
    });
    let routine = save(None, with_output).unwrap();
    let started = start_runs(&routine.id, &["p1".to_string()], None).unwrap();
    let run_id = started.runs[0].run_id.clone();
    record_report(
      &run_id,
      &json!({ "status": "done", "data": { "Orders": 3 } }),
    )
    .unwrap();

    let table = table(&routine.id, None).unwrap();
    assert_eq!(table.batch_id.as_deref(), Some(started.batch_id.as_str()));
    assert_eq!(table.columns[0].name, "Orders");
    assert_eq!(table.rows.len(), 1);
    assert_eq!(table.rows[0].run_id, run_id);
    assert_eq!(table.rows[0].data["Orders"], 3);
  }
}
