//! The local routines' scheduler: a 30-second tick that turns a due routine
//! into a batch.
//!
//! The cloud used to decide every fire and the desktops only claimed what was
//! due. A local install has no service, so this loop is both halves: it asks
//! the store which routines are due (`routines::claim_fires` makes their runs
//! and advances their next fire), and starts each fire through the same
//! `run_scheduled_fire` path a cloud fire took — the local agent's attach
//! then opens the profile's browser and runs the task.
//!
//! Startup first marks whatever a previous process left running as
//! interrupted, so a crash mid-run never blocks a profile forever.

use crate::local_agent::routines;
use crate::local_capabilities::Probe;
use std::time::Duration;

/// How often a due routine is looked for. A minute's worth of lateness is
/// invisible against a schedule a person reads in hours.
const TICK: Duration = Duration::from_secs(30);

/// Start the local scheduler loop. Called once at startup.
pub fn start() {
  tauri::async_runtime::spawn(async {
    if let Err(e) = routines::recover_stale() {
      log::warn!("Local agent lease recovery failed err=\"{e}\"");
    }
    loop {
      tick().await;
      tokio::time::sleep(TICK).await;
    }
  });
}

async fn tick() {
  // The opt-in and the readiness decide whether anything may start. Re-check
  // before claiming: a person may have switched the local agent off (or
  // signed in) since the loop began.
  if !crate::local_agent::selected().await {
    return;
  }
  if !matches!(crate::local_agent::scheduler_probe(), Probe::Ready) {
    return;
  }
  let fires = match routines::claim_fires() {
    Ok(fires) => fires,
    Err(e) => {
      log::warn!("Local routine fires not claimed err=\"{e}\"");
      return;
    }
  };
  for fire in fires {
    log::info!(
      "Local routine fired routine={} batch={}",
      fire.routine_id,
      fire.batch_id
    );
    tokio::spawn(async move {
      let _ = crate::agent_tasks::run_scheduled_fire(
        &fire.routine_id,
        &fire.batch_id,
        fire.input.as_deref(),
      )
      .await;
    });
  }
}
