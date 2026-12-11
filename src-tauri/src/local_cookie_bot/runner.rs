//! The local Cookie Bot runner: one profile's night, on this machine.
//!
//! This is the piece the official service used to own. It launches the
//! profile's own Wayfern (the same binary a manual launch uses, with the same
//! proxy/VPN and the same cookie jar), drives it over CDP, and writes the run
//! record back to the local store. There is no fleet, no quota and no billing:
//! `billed_seconds` is measured wall-clock time.
//!
//! Only Wayfern profiles are accepted. `cdp_target::resolve` refuses every
//! other browser type, and silently falling back to "pretend it ran" would be
//! worse than saying so; the precondition names the refusal.
//!
//! One run per profile is enforced by the store's `active_runs` lease, which
//! the scheduler and a manual `run now` both take before this module starts.

use crate::browser_runner::{self, LaunchOptions};
use crate::cdp_target::{self, CdpTarget};
use crate::cookie_bot::CookieBotRun;
use rand::RngExt;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// How many seconds a launched browser may take to answer over CDP.
const CONNECT_PATIENCE: Duration = Duration::from_secs(60);
/// A navigation that takes longer than this counts as a failed site.
const NAVIGATE_TIMEOUT_SECS: u64 = 45;
/// One retry per site, inside the night's budget.
const SITE_RETRY_WAIT: Duration = Duration::from_secs(5);

static CANCELS: LazyLock<Mutex<HashMap<String, Arc<AtomicBool>>>> =
  LazyLock::new(|| Mutex::new(HashMap::new()));

/// Start one run on the async runtime. Returns immediately; the run's state
/// is observed through the store and `EVENT_RUN_CHANGED`.
pub fn spawn(app: tauri::AppHandle, run_id: String, profile_id: String) {
  let cancel = Arc::new(AtomicBool::new(false));
  if let Ok(mut cancels) = CANCELS.lock() {
    cancels.insert(run_id.clone(), cancel.clone());
  }
  tauri::async_runtime::spawn(async move {
    if let Err(e) = run(&app, &run_id, &profile_id, &cancel).await {
      log::warn!("Local cookie-bot run failed run={run_id} err=\"{e}\"");
    }
    if let Ok(mut cancels) = CANCELS.lock() {
      cancels.remove(&run_id);
    }
  });
}

/// Ask a run to stop. False means it had already finished.
pub fn cancel(run_id: &str) -> bool {
  CANCELS
    .lock()
    .ok()
    .and_then(|cancels| cancels.get(run_id).cloned())
    .is_some_and(|cancel| {
      cancel.store(true, Ordering::SeqCst);
      true
    })
}

fn now() -> String {
  chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn profile_for(profile_id: &str) -> Option<crate::profile::BrowserProfile> {
  crate::profile::ProfileManager::instance()
    .list_profiles()
    .ok()
    .and_then(|profiles| {
      profiles
        .into_iter()
        .find(|profile| profile.id.to_string() == profile_id)
    })
}

/// Sleep in one-second steps so a cancel is noticed promptly.
/// Returns true when the run was cancelled while waiting.
async fn wait_cancellable(seconds: u64, cancel: &AtomicBool) -> bool {
  let mut left = seconds;
  while left > 0 {
    if cancel.load(Ordering::SeqCst) {
      return true;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    left -= 1;
  }
  cancel.load(Ordering::SeqCst)
}

#[derive(Default)]
struct Tally {
  visited: u32,
  failed: u32,
  consent_dismissed: u32,
  cancelled: bool,
  budget_exhausted: bool,
}

struct Verdict {
  status: &'static str,
  outcome: Option<&'static str>,
}

fn verdict(tally: &Tally) -> Verdict {
  if tally.cancelled {
    return Verdict {
      status: "cancelled",
      // The shared outcome sentence for a hand-stopped run already exists, so
      // the local host reuses the cloud vocabulary here instead of growing a
      // second word for the same event.
      outcome: Some("cancelled_by_user"),
    };
  }
  if tally.visited == 0 {
    return Verdict {
      status: "failed",
      outcome: Some("all_sites_failed"),
    };
  }
  if tally.budget_exhausted {
    return Verdict {
      status: "partial",
      outcome: Some("max_minutes"),
    };
  }
  if tally.failed > 0 {
    return Verdict {
      status: "partial",
      outcome: Some("some_sites_failed"),
    };
  }
  Verdict {
    status: "succeeded",
    outcome: None,
  }
}

async fn open_target(profile_id: &str) -> Option<CdpTarget> {
  let deadline = Instant::now() + CONNECT_PATIENCE;
  while Instant::now() < deadline {
    let fresh = profile_for(profile_id)?;
    if let Ok(target) = cdp_target::resolve(&fresh).await {
      return Some(target);
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
  }
  None
}

/// Dismiss an obvious consent banner. Returns whether one was clicked. The
/// list is intentionally small and fixed: a site that needs a bespoke flow is
/// a site the user can visit without the bot.
async fn dismiss_consent(target: &CdpTarget) -> bool {
  const SCRIPT: &str = r#"(() => {
    const selectors = [
      '#onetrust-accept-btn-handler',
      'button[aria-label*="accept" i]',
      'button[aria-label*="agree" i]',
      'button[id*="accept" i]',
      'button[class*="consent" i]'
    ];
    for (const selector of selectors) {
      const button = document.querySelector(selector);
      if (button && !button.disabled) { button.click(); return true; }
    }
    return false;
  })()"#;
  let result = cdp_target::run_command(
    target,
    "Runtime.evaluate",
    serde_json::json!({ "expression": SCRIPT, "returnByValue": true }),
  )
  .await;
  result
    .ok()
    .and_then(|value| {
      value
        .get("result")
        .and_then(|result| result.get("value"))
        .and_then(serde_json::Value::as_bool)
    })
    .unwrap_or(false)
}

async fn scroll(target: &CdpTarget, pixels: i64) {
  let expression = format!("window.scrollBy({{ top: {pixels}, behavior: 'smooth' }});");
  let _ = cdp_target::run_command(
    target,
    "Runtime.evaluate",
    serde_json::json!({ "expression": expression }),
  )
  .await;
}

async fn finish(
  app: &tauri::AppHandle,
  run: &mut CookieBotRun,
  profile_id: &str,
  tally: &Tally,
  launched: bool,
  started: Instant,
  launch_error: Option<&'static str>,
) {
  let secs = started.elapsed().as_secs();
  runtime_fields(run, tally, secs);
  if let Some(code) = launch_error {
    run.status = "failed".to_string();
    run.outcome_code = Some(code.to_string());
  } else {
    let verdict = verdict(tally);
    run.status = verdict.status.to_string();
    run.outcome_code = verdict.outcome.map(str::to_string);
  }
  run.ended_at = Some(now());

  if let Some(mut schedule) = super::store::get_schedule(profile_id).ok().flatten() {
    schedule.last_run_at = run
      .started_at
      .clone()
      .or_else(|| Some(run.scheduled_for.clone()));
    schedule.last_run_id = Some(run.id.clone());
    if let Err(e) = super::store::save_schedule(&schedule) {
      log::warn!("Local cookie-bot schedule not updated err=\"{e}\"");
    }
  }

  let run_id = run.id.clone();
  if let Err(e) = super::store::update_run(run) {
    log::error!("Local cookie-bot run not saved run={run_id} err=\"{e}\"");
  }
  let _ = crate::events::emit(super::EVENT_RUN_CHANGED, run);
  let _ = super::store::release_active(profile_id, &run_id);

  if launched {
    if let Some(fresh) = profile_for(profile_id) {
      if let Err(e) = browser_runner::kill_browser_profile(app.clone(), fresh).await {
        log::warn!("Local cookie-bot browser did not stop profile={profile_id} err=\"{e}\"");
      }
    }
  }
}

fn runtime_fields(run: &mut CookieBotRun, tally: &Tally, billed_seconds: u64) {
  run.sites_visited = tally.visited;
  run.sites_failed = tally.failed;
  run.consent_dismissed = tally.consent_dismissed;
  run.billed_seconds = billed_seconds;
}

async fn run(
  app: &tauri::AppHandle,
  run_id: &str,
  profile_id: &str,
  cancel: &AtomicBool,
) -> Result<(), String> {
  let Some(mut run) = super::store::get_run(run_id)? else {
    return Ok(());
  };
  let started = Instant::now();
  run.status = "running".to_string();
  run.started_at = Some(now());
  super::store::update_run(&run)?;
  let _ = crate::events::emit(super::EVENT_RUN_CHANGED, &run);

  let Some(profile) = profile_for(profile_id) else {
    let tally = Tally::default();
    finish(
      app,
      &mut run,
      profile_id,
      &tally,
      false,
      started,
      Some("profile_missing"),
    )
    .await;
    return Ok(());
  };

  if profile.proxy_id.is_none() && profile.vpn_id.is_none() {
    let tally = Tally::default();
    finish(
      app,
      &mut run,
      profile_id,
      &tally,
      false,
      started,
      Some("exit_missing"),
    )
    .await;
    return Ok(());
  }

  if browser_runner::browser_is_running_for(profile_id) {
    let tally = Tally::default();
    let _ = finish(
      app,
      &mut run,
      profile_id,
      &tally,
      false,
      started,
      Some("profile_locked"),
    )
    .await;
    return Ok(());
  }

  let data_dir = crate::profile::ProfileManager::instance()
    .get_profiles_dir()
    .join(profile_id)
    .join("profile");
  crate::cookie_health::log_before_launch(profile_id, &data_dir);

  let headless = crate::settings_manager::SettingsManager::instance()
    .load_settings()
    .map(|settings| settings.community_services.cookie_bot_headless)
    .unwrap_or(true);
  let budget_minutes = run.max_minutes.max(1);
  let schedule = super::store::get_schedule(profile_id).ok().flatten();
  let first_site = schedule
    .as_ref()
    .and_then(|schedule| schedule.sites.first().cloned());
  let launched = match browser_runner::launch_browser_profile_impl(
    app.clone(),
    profile.clone(),
    first_site,
    LaunchOptions::automation(None, headless),
  )
  .await
  {
    Ok(_) => true,
    Err(e) => {
      let code = if e.contains("not installed") || e.contains("missing") || e.contains("download") {
        "browser_missing"
      } else {
        "launch_failed"
      };
      let tally = Tally::default();
      finish(
        app,
        &mut run,
        profile_id,
        &tally,
        false,
        started,
        Some(code),
      )
      .await;
      return Ok(());
    }
  };

  let Some(target) = open_target(profile_id).await else {
    let tally = Tally::default();
    finish(
      app,
      &mut run,
      profile_id,
      &tally,
      launched,
      started,
      Some("cdp_unreachable"),
    )
    .await;
    return Ok(());
  };

  let sites = schedule
    .as_ref()
    .map(|schedule| schedule.sites.clone())
    .unwrap_or_default();
  if sites.is_empty() {
    let tally = Tally::default();
    finish(
      app,
      &mut run,
      profile_id,
      &tally,
      launched,
      started,
      Some("no_sites"),
    )
    .await;
    return Ok(());
  }

  let preset_id = schedule
    .as_ref()
    .map(|schedule| schedule.preset.clone())
    .unwrap_or_else(|| super::presets::DEFAULT_PRESET.to_string());
  let preset = super::presets::get(&preset_id);
  let mut tally = Tally::default();
  let deadline = started + Duration::from_secs(u64::from(budget_minutes) * 60);

  for site in &sites {
    if cancel.load(Ordering::SeqCst) {
      tally.cancelled = true;
      break;
    }
    if Instant::now() >= deadline {
      tally.budget_exhausted = true;
      break;
    }

    let mut navigated = cdp_target::navigate(&target, site, NAVIGATE_TIMEOUT_SECS)
      .await
      .is_ok();
    if !navigated && !wait_cancellable(SITE_RETRY_WAIT.as_secs(), cancel).await {
      navigated = cdp_target::navigate(&target, site, NAVIGATE_TIMEOUT_SECS)
        .await
        .is_ok();
    }
    if cancel.load(Ordering::SeqCst) {
      tally.cancelled = true;
      break;
    }
    if !navigated {
      tally.failed += 1;
      continue;
    }
    tally.visited += 1;

    if dismiss_consent(&target).await {
      tally.consent_dismissed += 1;
    }
    let scrolls = {
      // `ThreadRng` is not `Send`; draw each value and let the generator drop
      // before the next await point.
      rand::rng().random_range(preset.scrolls.0..=preset.scrolls.1)
    };
    for _ in 0..scrolls {
      if Instant::now() >= deadline {
        tally.budget_exhausted = true;
        break;
      }
      let pixels = { rand::rng().random_range(300..=900) };
      scroll(&target, i64::from(pixels)).await;
      if wait_cancellable(2, cancel).await {
        tally.cancelled = true;
        break;
      }
    }

    let dwell = { rand::rng().random_range(preset.dwell_secs.0..=preset.dwell_secs.1) };
    let remaining = deadline.saturating_duration_since(Instant::now()).as_secs();
    if wait_cancellable(dwell.min(remaining), cancel).await {
      tally.cancelled = true;
      break;
    }
    if Instant::now() >= deadline {
      tally.budget_exhausted = true;
      break;
    }
    let rest = { rand::rng().random_range(preset.rest_secs.0..=preset.rest_secs.1) };
    let remaining = deadline.saturating_duration_since(Instant::now()).as_secs();
    if wait_cancellable(rest.min(remaining), cancel).await {
      tally.cancelled = true;
      break;
    }
  }

  finish(app, &mut run, profile_id, &tally, launched, started, None).await;
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_cancelled_night_is_cancelled() {
    let mut tally = Tally {
      visited: 2,
      ..Default::default()
    };
    tally.cancelled = true;
    let verdict = verdict(&tally);
    assert_eq!(verdict.status, "cancelled");
    assert_eq!(verdict.outcome, Some("cancelled_by_user"));
  }

  #[test]
  fn no_visited_site_is_a_failure() {
    let verdict = verdict(&Tally::default());
    assert_eq!(verdict.status, "failed");
    assert_eq!(verdict.outcome, Some("all_sites_failed"));
  }

  #[test]
  fn a_partial_night_names_why() {
    let tally = Tally {
      visited: 1,
      failed: 1,
      ..Default::default()
    };
    let partial = verdict(&tally);
    assert_eq!(partial.status, "partial");
    assert_eq!(partial.outcome, Some("some_sites_failed"));

    let timeout = Tally {
      visited: 1,
      budget_exhausted: true,
      ..Default::default()
    };
    assert_eq!(verdict(&timeout).outcome, Some("max_minutes"));
  }

  #[test]
  fn a_clean_night_succeeds_without_an_outcome_code() {
    let tally = Tally {
      visited: 3,
      ..Default::default()
    };
    let verdict = verdict(&tally);
    assert_eq!(verdict.status, "succeeded");
    assert!(verdict.outcome.is_none());
  }
}
