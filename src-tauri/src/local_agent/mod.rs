//! The local agent runtime of a community install.
//!
//! The official agent plane runs its model loop inside the browser engine;
//! this module is the replacement host for an install that opted into running
//! the agent itself (see `docs/community/selfhosted-services-design.md`). It
//! implements the same `Wayfern.agent*` method surface the drivers already
//! speak, so chats, batches, steps and events keep working unchanged, while
//! the loop, its model calls and its tool calls stay on this machine.
//!
//! Selection is separate from readiness, exactly as on the local Cookie Bot:
//! once a person opts in, every agent entry answers locally or with a local
//! error — no command falls through to Donut cloud.

pub mod cron;
pub mod engine;
pub mod llm;
pub mod routines;
mod runner;
mod scheduler;
pub mod store;
mod tools;

use crate::agent_tasks::options::RunOptions;
use crate::local_capabilities::Probe;
use crate::settings_manager::SettingsManager;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{LazyLock, Mutex};

/// How often the reachability cache is refreshed while the local agent is on.
/// The probe itself stays synchronous (the capability layer computes without
/// awaiting), so endpoint health is a cached answer refreshed here.
const HEALTH_EVERY: std::time::Duration = std::time::Duration::from_secs(300);

/// Unknown, reachable, unreachable.
static HEALTH: AtomicU8 = AtomicU8::new(0);

/// The user opted into a local agent on this install. No network, cheap.
pub async fn selected() -> bool {
  let settings = SettingsManager::instance()
    .load_settings()
    .unwrap_or_default();
  settings.community_mode
    && settings.community_services.agent_local
    && !crate::cloud_auth::CLOUD_AUTH.is_logged_in().await
}

/// Selected AND usable right now. Consumer gates OR this with the official
/// entitlement; only a ready capability opens anything. (The chat and routine
/// gates that read it land with their UI slices; `ensure_ready` is the gate
/// every command already passes.)
#[allow(dead_code)]
pub async fn ready() -> bool {
  if !selected().await {
    return false;
  }
  matches!(probe(), Probe::Ready)
}

/// The gate every agent entry passes when the local agent is selected: ready,
/// or a local error naming why not. Nothing falls through to Donut cloud.
pub fn ensure_ready() -> Result<(), String> {
  match probe() {
    Probe::Ready => Ok(()),
    Probe::NeedsSetup { .. } => Err(crate::backend_error("LOCAL_AGENT_NOT_READY")),
    Probe::Failed { code, detail } => Err(crate::backend_error_with_detail(code, detail)),
    Probe::Unavailable => Err(crate::backend_error("LOCAL_AGENT_NOT_READY")),
  }
}

/// The effort, pace and caps of a task, kept beside the loop: the cloud
/// gateway used to hold them per task id, and the local runtime reads them
/// from here instead. Written by `agent_tasks::options::send` and read by the
/// runner when the task starts (and again on each follow-up).
static OPTIONS: LazyLock<Mutex<HashMap<String, RunOptions>>> =
  LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn remember_options(task_id: &str, options: RunOptions) {
  OPTIONS
    .lock()
    .unwrap_or_else(|p| p.into_inner())
    .insert(task_id.to_string(), options);
}

pub fn options_for(task_id: &str) -> RunOptions {
  OPTIONS
    .lock()
    .unwrap_or_else(|p| p.into_inner())
    .get(task_id)
    .copied()
    .unwrap_or_default()
}

/// The local agent's settings carry the endpoint and the model; the API key is
/// optional and never part of the answer.
fn endpoint_configured() -> (bool, Vec<String>) {
  let settings = SettingsManager::instance()
    .load_settings()
    .unwrap_or_default();
  let configured = |value: &Option<String>| value.as_deref().is_some_and(|v| !v.trim().is_empty());
  let mut missing = Vec::new();
  if !configured(&settings.community_services.agent_llm_base_url) {
    missing.push("agentLlmBaseUrl".to_string());
  }
  if !configured(&settings.community_services.agent_llm_model) {
    missing.push("agentLlmModel".to_string());
  }
  (missing.is_empty(), missing)
}

/// The readiness probe the capability layer registers (`local_capabilities.rs`).
/// Deliberately synchronous: the layer computes every state without awaiting.
pub fn probe() -> Probe {
  let (configured, missing) = endpoint_configured();
  if !configured {
    return Probe::NeedsSetup { missing };
  }
  if let Err(detail) = store::storage_ready() {
    return Probe::Failed {
      code: "LOCAL_AGENT_STORE_UNAVAILABLE",
      detail,
    };
  }
  if HEALTH.load(Ordering::SeqCst) == 2 {
    return Probe::Failed {
      code: "LOCAL_LLM_UNREACHABLE",
      detail: "The configured model endpoint did not answer the last health check.".to_string(),
    };
  }
  Probe::Ready
}

/// The scheduler capability is only meaningful on top of a ready agent, and it
/// shares the agent's store. Registered as the Scheduler probe now that the
/// local routine library exists.
pub fn scheduler_probe() -> Probe {
  match probe() {
    Probe::Ready => match store::storage_ready() {
      Ok(()) => Probe::Ready,
      Err(detail) => Probe::Failed {
        code: "LOCAL_AGENT_STORE_UNAVAILABLE",
        detail,
      },
    },
    _ => Probe::Failed {
      code: "LOCAL_SCHEDULER_NOT_READY",
      detail: "The local agent must be ready before its schedules can run.".to_string(),
    },
  }
}

/// Whether the local scheduler may run right now. `can_schedule` in
/// `agent_tasks` asks this instead of the cloud's plan check.
pub fn scheduler_ready() -> bool {
  matches!(scheduler_probe(), Probe::Ready)
}

/// Start the cached health check and the local scheduler. The health check
/// pings only while the local agent is selected, and a change revises the
/// capability snapshot the UI reads.
pub fn init(_app: &tauri::AppHandle) {
  tauri::async_runtime::spawn(async {
    loop {
      tokio::time::sleep(HEALTH_EVERY).await;
      if !selected().await {
        continue;
      }
      let reachable = llm::reachable().await;
      let next = if reachable { 1 } else { 2 };
      if HEALTH.swap(next, Ordering::SeqCst) != next {
        crate::local_capabilities::notify_changed();
      }
    }
  });
  scheduler::start();
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::app_dirs::TestDirGuard;
  use crate::settings_manager::{AppSettings, CommunityServices};
  use serial_test::serial;

  fn test_dir() -> (tempfile::TempDir, TestDirGuard) {
    let dir = tempfile::tempdir().unwrap();
    let guard = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    (dir, guard)
  }

  fn save(community_mode: bool, agent_local: bool, endpoint: bool) {
    let settings = AppSettings {
      community_mode,
      community_services: CommunityServices {
        agent_local,
        agent_llm_base_url: endpoint.then(|| "http://127.0.0.1:9/v1".to_string()),
        agent_llm_model: endpoint.then(|| "test-model".to_string()),
        ..Default::default()
      },
      ..Default::default()
    };
    SettingsManager::instance()
      .save_settings(&settings)
      .unwrap();
  }

  #[test]
  fn a_missing_endpoint_names_the_settings_that_are_missing() {
    let (_dir, _data) = test_dir();
    let (configured, missing) = endpoint_configured();
    assert!(!configured);
    assert_eq!(missing, vec!["agentLlmBaseUrl", "agentLlmModel"]);
  }

  #[tokio::test]
  #[serial]
  async fn selection_needs_community_mode_the_switch_and_a_configured_endpoint() {
    let (_dir, _data) = test_dir();

    save(false, true, true);
    assert!(!selected().await, "community mode off selects nothing");

    save(true, false, true);
    assert!(!selected().await, "a switch that is off selects nothing");

    save(true, true, false);
    assert!(selected().await, "an opted-in install is selected");
    assert!(
      ensure_ready()
        .unwrap_err()
        .contains("LOCAL_AGENT_NOT_READY"),
      "a selected install without an endpoint answers a local error"
    );
    assert!(
      matches!(
        probe(),
        Probe::NeedsSetup { ref missing }
          if missing == &["agentLlmBaseUrl".to_string(), "agentLlmModel".to_string()]
      ),
      "the missing settings are named before the store is asked"
    );

    save(true, true, true);
    assert!(selected().await);
    ensure_ready().unwrap();
    assert!(ready().await);
    assert!(matches!(scheduler_probe(), Probe::Ready));
  }

  #[test]
  fn the_task_settings_round_trip_beside_the_loop() {
    let options = RunOptions {
      effort: crate::agent_tasks::options::Effort::Thorough,
      pace: crate::agent_tasks::options::Pace::Fast,
      caps: None,
    };
    remember_options("task-options", options);
    assert_eq!(options_for("task-options"), options);
    assert_eq!(options_for("task-other"), RunOptions::default());
  }
}
