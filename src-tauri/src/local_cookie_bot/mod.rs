//! The local Cookie Bot host of a community install.
//!
//! The official Cookie Bot is a wire client: schedules, presets and the actual
//! warming live in Donut cloud. A community install has none of that, so this
//! module is the local replacement: a SQLite store, a scheduler, and a runner
//! that drives this machine's own Wayfern over CDP. `cookie_bot.rs` keeps the
//! official wire byte-for-byte and delegates to this module whenever the local
//! capability is selected, so the Tauri commands, the REST API and the MCP
//! tools all share one dispatch point.
//!
//! Selection and readiness are deliberately different:
//! - **selected** means the user opted in (community mode, signed out, switch
//!   on). Once selected, nothing here falls back to the official cloud — a
//!   half-configured local install answers a local error, never a silent
//!   upload.
//! - **ready** means the probe found a usable store and browser. Only that
//!   opens consumer gates (`cookie_bot::available`).
//!
//! Single-user by design: team scope, conflicts and pooled remote hours have no
//! local meaning, so they answer empty/zero rather than pretending.

pub(crate) mod presets;
pub(crate) mod runner;
pub(crate) mod scheduler;
pub(crate) mod store;

use crate::cookie_bot::{
  CookieBotConflictCheck, CookieBotError, CookieBotPresetList, CookieBotRun, CookieBotRunPage,
  CookieBotRunStarted, CookieBotSchedule, CookieBotScheduleDeleted, CookieBotScheduleInput,
  CookieBotScheduleList, CookieBotScheduleSaved, CookieBotSlot, CookieBotUsage,
  CookieBotUserTemplate, RemoteHoursQuota,
};
use crate::local_capabilities::Probe;
use crate::profile::types::BrowserProfile;
use crate::settings_manager::SettingsManager;
use rand::RngExt;
use std::sync::OnceLock;

/// Emitted whenever a run changes state. The pages re-read the store on it.
pub const EVENT_RUN_CHANGED: &str = "cookie-bot-run-changed";

/// The app handle, for the one entry point that starts a run from a command.
static APP: OnceLock<tauri::AppHandle> = OnceLock::new();

/// Wire limits mirrored from the official schedule routes, so the same form
/// values are accepted locally.
const MAX_SITES: usize = 50;
/// Most start times one local enrolment may carry. The preset catalogue
/// advertises this number, and `schedule_slots` enforces it, so the form and
/// the backend cannot disagree about what was saved.
const MAX_SLOTS: usize = 6;
const MIN_MINUTES: u32 = 1;
const MAX_MINUTES: u32 = 180;
const MAX_JITTER_SECS: u32 = 3600;
const MAX_TEMPLATE_NAME_CHARS: usize = 80;

/// Called once at startup: create the store and start the scheduler.
pub fn init(app: tauri::AppHandle) {
  let _ = APP.set(app.clone());
  if let Err(e) = store::storage_ready() {
    log::warn!("Local cookie-bot store not ready err=\"{e}\"");
  }
  scheduler::start(app);
}

/// The user opted into a local bot on this install. No network, cheap.
pub async fn selected() -> bool {
  let settings = SettingsManager::instance()
    .load_settings()
    .unwrap_or_default();
  settings.community_mode
    && settings.community_services.cookie_bot_local
    && !crate::cloud_auth::CLOUD_AUTH.is_logged_in().await
}

/// Selected AND usable right now. Consumer gates OR this with the official
/// entitlement; only `ready` opens anything.
pub async fn ready() -> bool {
  selected().await && matches!(probe(), Probe::Ready)
}

/// The readiness probe W0's capability layer calls. `NeedsSetup` names the
/// missing pieces so the UI can list them; `Failed` means the implementation
/// is present but broken.
pub fn probe() -> Probe {
  if let Err(detail) = store::storage_ready() {
    return Probe::Failed {
      code: "cookie_bot_store_unavailable",
      detail,
    };
  }
  let mut missing = Vec::new();
  let downloaded = crate::downloaded_browsers_registry::DownloadedBrowsersRegistry::instance()
    .get_downloaded_versions("wayfern");
  if downloaded.is_empty() {
    missing.push("cookieBotBrowser".to_string());
  }
  if missing.is_empty() {
    Probe::Ready
  } else {
    Probe::NeedsSetup { missing }
  }
}

fn now() -> String {
  chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn failure(code: &str, params: &[(&str, &str)]) -> CookieBotError {
  CookieBotError(crate::cloud_errors::classify_message(
    &crate::cookie_bot::error(code, params),
    crate::cookie_bot::SCHEDULE_CODES,
  ))
}

fn storage_failure(error: String) -> CookieBotError {
  failure("LOCAL_COOKIE_BOT_STORE_UNAVAILABLE", &[("detail", &error)])
}

fn not_ready() -> CookieBotError {
  match probe() {
    Probe::NeedsSetup { missing } => failure(
      "LOCAL_COOKIE_BOT_NOT_READY",
      &[("missing", &missing.join(","))],
    ),
    Probe::Failed { code, detail } => failure(code, &[("detail", &detail)]),
    Probe::Ready | Probe::Unavailable => failure("LOCAL_COOKIE_BOT_NOT_READY", &[]),
  }
}

async fn ensure_ready() -> Result<(), CookieBotError> {
  if matches!(probe(), Probe::Ready) {
    Ok(())
  } else {
    Err(not_ready())
  }
}

/// Reads and schedule edits only need a usable store: a person whose browser
/// is still downloading must still be able to see and edit what is enrolled.
async fn ensure_store() -> Result<(), CookieBotError> {
  store::storage_ready()
    .map_err(|detail| failure("LOCAL_COOKIE_BOT_STORE_UNAVAILABLE", &[("detail", &detail)]))
}

/// Whether this profile could run locally: only Wayfern is drivable over CDP,
/// and a profile with no exit would warm from this machine's own address.
/// Platform checks belong to the remote fleet; a local run is always on this
/// host's OS.
pub fn local_precondition(profile: &BrowserProfile) -> Result<(), String> {
  if profile.browser != "wayfern" {
    return Err(crate::cookie_bot::error(
      "COOKIE_BOT_LOCAL_REQUIRES_WAYFERN",
      &[],
    ));
  }
  if profile.proxy_id.is_none() && profile.vpn_id.is_none() {
    return Err(crate::cookie_bot::error(
      "COOKIE_BOT_REQUIRES_EXIT_NODE",
      &[],
    ));
  }
  Ok(())
}

fn profile_for(profile_id: &str) -> Result<BrowserProfile, CookieBotError> {
  crate::profile::ProfileManager::instance()
    .list_profiles()
    .ok()
    .and_then(|profiles| {
      profiles
        .into_iter()
        .find(|profile| profile.id.to_string() == profile_id)
    })
    .ok_or_else(|| failure("PROFILE_NOT_FOUND", &[]))
}

fn web_url(url: &str) -> bool {
  url::Url::parse(url.trim())
    .is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some())
}

fn validated_sites(sites: &[String]) -> Result<Vec<String>, CookieBotError> {
  let mut kept: Vec<String> = Vec::new();
  for site in sites {
    let site = site.trim();
    if site.is_empty() {
      continue;
    }
    if !web_url(site) {
      return Err(failure(
        "COOKIE_BOT_INVALID_SCHEDULE",
        &[("field", "sites")],
      ));
    }
    if !kept.iter().any(|seen| seen == site) {
      kept.push(site.to_string());
    }
  }
  if kept.is_empty() {
    return Err(failure(
      "COOKIE_BOT_INVALID_SCHEDULE",
      &[("field", "sites")],
    ));
  }
  if kept.len() > MAX_SITES {
    return Err(failure(
      "COOKIE_BOT_INVALID_SCHEDULE",
      &[("field", "sites")],
    ));
  }
  Ok(kept)
}

fn schedule_sites(input: &CookieBotScheduleInput) -> Result<Vec<String>, CookieBotError> {
  match input.template_id.as_deref() {
    // A built-in template's site pool is server-owned and never sent to a
    // client; a local install has no such pool.
    Some(id) if !id.starts_with("user:") => Err(failure(
      "COOKIE_BOT_LOCAL_TEMPLATE_UNSUPPORTED",
      &[("template", id)],
    )),
    Some(id) => {
      if input.sites.is_empty() {
        let template = store::get_template(id)
          .map_err(storage_failure)?
          .ok_or_else(|| failure("COOKIE_BOT_INVALID_SCHEDULE", &[("field", "template_id")]))?;
        validated_sites(&template.sites)
      } else {
        validated_sites(&input.sites)
      }
    }
    None => validated_sites(&input.sites),
  }
}

fn schedule_slots(input: &CookieBotScheduleInput) -> Result<Vec<CookieBotSlot>, CookieBotError> {
  let slots = input
    .slots
    .clone()
    .filter(|slots| !slots.is_empty())
    .unwrap_or_else(|| {
      vec![CookieBotSlot {
        days_mask: input.days_mask,
        run_at_minute: input.run_at_minute,
      }]
    });
  let mut valid = Vec::new();
  for slot in slots {
    if slot.days_mask == 0 || slot.run_at_minute >= 1440 {
      return Err(failure(
        "COOKIE_BOT_INVALID_SCHEDULE",
        &[("field", "slots")],
      ));
    }
    if !valid.contains(&slot) {
      valid.push(slot);
    }
  }
  if valid.is_empty() {
    return Err(failure(
      "COOKIE_BOT_INVALID_SCHEDULE",
      &[("field", "slots")],
    ));
  }
  if valid.len() > MAX_SLOTS {
    return Err(failure(
      "COOKIE_BOT_INVALID_SCHEDULE",
      &[("field", "slots")],
    ));
  }
  Ok(valid)
}

fn build_schedule(
  profile: &BrowserProfile,
  input: &CookieBotScheduleInput,
  existing: Option<&CookieBotSchedule>,
) -> Result<CookieBotSchedule, CookieBotError> {
  if !presets::is_known(input.preset.trim()) {
    return Err(failure(
      "COOKIE_BOT_INVALID_SCHEDULE",
      &[("field", "preset")],
    ));
  }
  let timezone = if input.timezone.trim().is_empty() {
    "UTC".to_string()
  } else {
    input.timezone.trim().to_string()
  };
  if timezone.parse::<chrono_tz::Tz>().is_err() {
    return Err(failure(
      "COOKIE_BOT_INVALID_SCHEDULE",
      &[("field", "timezone")],
    ));
  }
  let slots = schedule_slots(input)?;
  let sites = schedule_sites(input)?;
  let first = slots[0];
  let state = crate::cookie_bot::profile_state(profile);
  let timestamp = now();

  let mut schedule = CookieBotSchedule {
    profile_id: profile.id.to_string(),
    profile_name: if input.profile_name.trim().is_empty() {
      profile.name.clone()
    } else {
      input.profile_name.trim().to_string()
    },
    platform: crate::profile::types::get_host_os().to_string(),
    enabled: input.enabled,
    run_at_minute: first.run_at_minute,
    days_mask: first.days_mask,
    slots,
    timezone,
    preset: input.preset.trim().to_string(),
    template_id: input.template_id.clone(),
    max_minutes: input.max_minutes.clamp(MIN_MINUTES, MAX_MINUTES),
    sites,
    jitter_seconds: input
      .jitter_seconds
      .unwrap_or_else(|| {
        let preset = presets::get(input.preset.trim());
        rand::rng().random_range(preset.jitter_secs.0..=preset.jitter_secs.1)
      })
      .min(MAX_JITTER_SECS),
    sync_enabled: state.sync_enabled,
    encrypted_sync: state.encrypted_sync,
    has_proxy: state.has_proxy,
    proxy_remote_reachable: state.proxy_remote_reachable,
    touch_fingerprint: state.touch_fingerprint,
    sticky_exit: state.sticky_exit,
    profile_state_at: Some(timestamp.clone()),
    exit_check: None,
    blocked_by: None,
    next_run_at: None,
    last_run_at: existing.and_then(|schedule| schedule.last_run_at.clone()),
    last_run_id: existing.and_then(|schedule| schedule.last_run_id.clone()),
    owner_user_id: None,
    owner_email: None,
    updated_at: Some(timestamp),
  };
  schedule.next_run_at = scheduler::next_run_at(&schedule, chrono::Utc::now());
  Ok(schedule)
}

pub(crate) fn new_run(
  schedule: &CookieBotSchedule,
  trigger: &str,
  status: &str,
  scheduled_for: String,
  max_minutes: u32,
) -> CookieBotRun {
  CookieBotRun {
    id: uuid::Uuid::new_v4().to_string(),
    profile_id: schedule.profile_id.clone(),
    profile_name: Some(schedule.profile_name.clone()),
    user_id: None,
    email: None,
    team_id: None,
    trigger: trigger.to_string(),
    status: status.to_string(),
    scheduled_for,
    dispatch_after: None,
    started_at: None,
    ended_at: None,
    max_minutes,
    chunks_total: 1,
    chunk_index: 0,
    sites_total: schedule.sites.len() as u32,
    sites_visited: 0,
    sites_failed: 0,
    consent_dismissed: 0,
    billed_seconds: 0,
    outcome_code: None,
    session_id: None,
  }
}

// --- The dispatch surface `cookie_bot.rs` calls -----------------------------

pub async fn list_schedules(scope: Option<&str>) -> Result<CookieBotScheduleList, CookieBotError> {
  ensure_store().await?;
  let schedules = if scope == Some("team") {
    Vec::new()
  } else {
    store::load_schedules().map_err(storage_failure)?
  };
  Ok(CookieBotScheduleList {
    schedules,
    team_id: None,
    scope: scope.map(str::to_string),
  })
}

pub async fn get_schedule(profile_id: &str) -> Result<Option<CookieBotSchedule>, CookieBotError> {
  ensure_store().await?;
  store::get_schedule(profile_id).map_err(storage_failure)
}

pub async fn save_schedule(
  profile_id: &str,
  input: &CookieBotScheduleInput,
  _acknowledge_conflict: bool,
) -> Result<CookieBotScheduleSaved, CookieBotError> {
  ensure_store().await?;
  let profile = profile_for(profile_id)?;
  local_precondition(&profile).map_err(|message| {
    CookieBotError(crate::cloud_errors::classify_message(
      &message,
      crate::cookie_bot::SCHEDULE_CODES,
    ))
  })?;
  let existing = store::get_schedule(profile_id).map_err(storage_failure)?;
  let schedule = build_schedule(&profile, input, existing.as_ref())?;
  store::save_schedule(&schedule).map_err(storage_failure)?;
  Ok(CookieBotScheduleSaved {
    schedule,
    conflicts: Vec::new(),
  })
}

pub async fn delete_schedule(profile_id: &str) -> Result<CookieBotScheduleDeleted, CookieBotError> {
  ensure_store().await?;
  let deleted = store::delete_schedule(profile_id).map_err(storage_failure)?;
  Ok(CookieBotScheduleDeleted {
    profile_id: profile_id.to_string(),
    deleted,
  })
}

pub async fn check_conflicts(
  profile_id: &str,
  _run_at_minute: Option<u16>,
  _timezone: Option<&str>,
  _days_mask: Option<u8>,
) -> Result<CookieBotConflictCheck, CookieBotError> {
  ensure_store().await?;
  Ok(CookieBotConflictCheck {
    profile_id: profile_id.to_string(),
    conflicts: Vec::new(),
  })
}

pub async fn list_runs(
  profile_id: Option<&str>,
  scope: Option<&str>,
  limit: Option<u32>,
  before: Option<&str>,
) -> Result<CookieBotRunPage, CookieBotError> {
  ensure_store().await?;
  if scope == Some("team") {
    return Ok(CookieBotRunPage {
      runs: Vec::new(),
      next_before: None,
    });
  }
  store::list_runs(profile_id, limit.unwrap_or(50), before).map_err(storage_failure)
}

pub async fn run_now(
  profile_id: &str,
  max_minutes: Option<u32>,
) -> Result<CookieBotRunStarted, CookieBotError> {
  ensure_ready().await?;
  let profile = profile_for(profile_id)?;
  local_precondition(&profile).map_err(|message| {
    CookieBotError(crate::cloud_errors::classify_message(
      &message,
      crate::cookie_bot::RUN_CODES,
    ))
  })?;
  let schedule = store::get_schedule(profile_id)
    .map_err(storage_failure)?
    .ok_or_else(|| failure("COOKIE_BOT_NOT_ENROLLED", &[]))?;
  let budget = max_minutes
    .unwrap_or(schedule.max_minutes)
    .clamp(MIN_MINUTES, MAX_MINUTES);
  let run = new_run(&schedule, "manual", "pending", now(), budget);
  if !store::claim_active(profile_id, &run.id).map_err(storage_failure)? {
    return Err(failure("COOKIE_BOT_RUN_IN_PROGRESS", &[]));
  }
  if let Err(e) = store::insert_run(&run) {
    let _ = store::release_active(profile_id, &run.id);
    return Err(storage_failure(e));
  }
  let app = APP
    .get()
    .cloned()
    .ok_or_else(|| failure("LOCAL_COOKIE_BOT_NOT_READY", &[]))?;
  runner::spawn(app, run.id.clone(), profile_id.to_string());
  Ok(CookieBotRunStarted {
    run,
    session_id: None,
  })
}

pub async fn cancel_run(run_id: &str) -> Result<CookieBotRun, CookieBotError> {
  let run = store::get_run(run_id)
    .map_err(storage_failure)?
    .ok_or_else(|| failure("COOKIE_BOT_RUN_NOT_FOUND", &[]))?;
  if run.status != "pending" && run.status != "running" {
    return Err(failure("COOKIE_BOT_RUN_NOT_FOUND", &[]));
  }
  runner::cancel(run_id);
  Ok(run)
}

pub async fn list_presets() -> Result<CookieBotPresetList, CookieBotError> {
  Ok(presets::list())
}

pub async fn list_user_templates() -> Result<Vec<CookieBotUserTemplate>, CookieBotError> {
  store::list_templates().map_err(storage_failure)
}

pub async fn create_user_template(
  name: &str,
  sites: &[String],
) -> Result<CookieBotUserTemplate, CookieBotError> {
  let name = name.trim();
  if name.is_empty() || name.chars().count() > MAX_TEMPLATE_NAME_CHARS {
    return Err(failure("COOKIE_BOT_INVALID_TEMPLATE", &[("field", "name")]));
  }
  let template = CookieBotUserTemplate {
    id: format!("user:{}", uuid::Uuid::new_v4()),
    name: name.to_string(),
    sites: validated_sites(sites)?,
    updated_at: Some(now()),
  };
  store::save_template(&template).map_err(storage_failure)?;
  Ok(template)
}

pub async fn update_user_template(
  id: &str,
  name: Option<&str>,
  sites: Option<&[String]>,
) -> Result<CookieBotUserTemplate, CookieBotError> {
  let mut template = store::get_template(id)
    .map_err(storage_failure)?
    .ok_or_else(|| failure("COOKIE_BOT_TEMPLATE_NOT_FOUND", &[]))?;
  if let Some(name) = name {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_TEMPLATE_NAME_CHARS {
      return Err(failure("COOKIE_BOT_INVALID_TEMPLATE", &[("field", "name")]));
    }
    template.name = name.to_string();
  }
  if let Some(sites) = sites {
    template.sites = validated_sites(sites)?;
  }
  template.updated_at = Some(now());
  store::save_template(&template).map_err(storage_failure)?;
  Ok(template)
}

pub async fn delete_user_template(id: &str) -> Result<bool, CookieBotError> {
  store::delete_template(id).map_err(storage_failure)
}

pub async fn team_usage(period: Option<&str>) -> Result<CookieBotUsage, CookieBotError> {
  store::usage(period).map_err(storage_failure)
}

/// There is no remote-hour pool locally. The shape stays the same so the
/// wire contract does not fork; `source`/`unlimited` are what the UI reads to
/// say "local relay, no hourly limit" instead of printing a zero budget. The
/// same answer serves the local Cookie Bot and a local interactive relay —
/// neither bills.
pub async fn remote_hours_quota() -> Result<RemoteHoursQuota, CookieBotError> {
  Ok(RemoteHoursQuota {
    granted_hours: 0.0,
    remaining_hours: 0.0,
    used_hours: 0.0,
    period_start: None,
    period_end: None,
    scope: Some("user".to_string()),
    team_id: None,
    seats: 1,
    per_seat_hours: 0.0,
    breakdown: None,
    members: Vec::new(),
    source: Some("local".to_string()),
    unlimited: true,
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use serial_test::serial;

  fn profile() -> BrowserProfile {
    BrowserProfile {
      browser: "wayfern".to_string(),
      proxy_id: Some("proxy-1".to_string()),
      name: "Test".to_string(),
      ..Default::default()
    }
  }

  #[test]
  fn only_wayfern_with_an_exit_may_run_locally() {
    assert!(local_precondition(&profile()).is_ok());

    let no_exit = BrowserProfile {
      proxy_id: None,
      vpn_id: None,
      ..profile()
    };
    assert!(local_precondition(&no_exit).is_err());

    let chrome = BrowserProfile {
      browser: "chrome".to_string(),
      ..profile()
    };
    let error = local_precondition(&chrome).unwrap_err();
    assert!(error.contains("COOKIE_BOT_LOCAL_REQUIRES_WAYFERN"));
  }

  #[test]
  fn a_built_in_template_is_refused_and_a_user_list_is_kept() {
    let input = CookieBotScheduleInput {
      profile_name: "P".to_string(),
      platform: "windows".to_string(),
      enabled: true,
      run_at_minute: 120,
      days_mask: 0b111_1111,
      slots: None,
      timezone: "UTC".to_string(),
      preset: "balanced".to_string(),
      template_id: Some("low-intent-purchaser".to_string()),
      max_minutes: 45,
      sites: Vec::new(),
      jitter_seconds: None,
      ..Default::default()
    };
    let error = build_schedule(&profile(), &input, None).unwrap_err();
    assert!(error.0.code.contains("LOCAL_TEMPLATE_UNSUPPORTED"));

    let mut ok = input.clone();
    ok.template_id = None;
    ok.sites = vec![
      "https://example.com".to_string(),
      "https://example.com".to_string(),
      "https://second.example".to_string(),
    ];
    let schedule = build_schedule(&profile(), &ok, None).unwrap();
    assert_eq!(schedule.sites.len(), 2);
    assert_eq!(schedule.max_minutes, 45);
    assert_eq!(schedule.run_at_minute, 120);
    assert!(schedule.next_run_at.is_some());
  }

  #[test]
  fn invalid_values_are_refused_with_the_field_that_is_wrong() {
    let mut input = CookieBotScheduleInput {
      profile_name: "P".to_string(),
      platform: "windows".to_string(),
      enabled: true,
      run_at_minute: 120,
      days_mask: 0b111_1111,
      slots: None,
      timezone: "UTC".to_string(),
      preset: "balanced".to_string(),
      template_id: None,
      max_minutes: 45,
      sites: vec!["https://example.com".to_string()],
      jitter_seconds: None,
      ..Default::default()
    };
    assert!(build_schedule(&profile(), &input, None).is_ok());

    input.preset = "unknown".to_string();
    let error = build_schedule(&profile(), &input, None).unwrap_err();
    assert_eq!(
      error.0.params.get("field").map(String::as_str),
      Some("preset")
    );

    input.preset = "balanced".to_string();
    input.timezone = "not/a-zone".to_string();
    let error = build_schedule(&profile(), &input, None).unwrap_err();
    assert_eq!(
      error.0.params.get("field").map(String::as_str),
      Some("timezone")
    );

    input.timezone = "UTC".to_string();
    input.sites = vec!["ftp://example.com".to_string()];
    let error = build_schedule(&profile(), &input, None).unwrap_err();
    assert_eq!(
      error.0.params.get("field").map(String::as_str),
      Some("sites")
    );

    input.sites = Vec::new();
    let error = build_schedule(&profile(), &input, None).unwrap_err();
    assert_eq!(
      error.0.params.get("field").map(String::as_str),
      Some("sites")
    );

    input.sites = vec!["https://example.com".to_string()];
    input.slots = Some(vec![CookieBotSlot {
      days_mask: 0,
      run_at_minute: 60,
    }]);
    let error = build_schedule(&profile(), &input, None).unwrap_err();
    assert_eq!(
      error.0.params.get("field").map(String::as_str),
      Some("slots")
    );
  }

  fn local_settings() {
    let settings = crate::settings_manager::AppSettings {
      community_mode: true,
      community_services: crate::settings_manager::CommunityServices {
        cookie_bot_local: true,
        ..Default::default()
      },
      ..Default::default()
    };
    SettingsManager::instance()
      .save_settings(&settings)
      .unwrap();
  }

  #[tokio::test]
  #[serial]
  async fn the_switch_and_the_sign_in_state_decide_selection() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());

    // Community mode on, the local bot's switch off: the scheduler must stay
    // idle even when an enrolment's stored fire is already in the past.
    let off = crate::settings_manager::AppSettings {
      community_mode: true,
      ..Default::default()
    };
    SettingsManager::instance().save_settings(&off).unwrap();
    assert!(
      !selected().await,
      "a switch that is off must not select the host"
    );

    local_settings();
    assert!(
      selected().await,
      "an opted-in, signed-out install is selected"
    );
  }

  #[tokio::test]
  #[serial]
  async fn every_local_entry_answers_without_the_official_wire() {
    let dir = tempfile::tempdir().unwrap();
    let _data = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    local_settings();
    crate::cookie_bot::reset_wire_calls();

    // Every entry point is reachable and answers locally. Profiles that do not
    // exist answer a local error before any launch is attempted.
    assert!(list_schedules(None).await.is_ok());
    assert!(get_schedule("missing").await.unwrap().is_none());
    assert!(delete_schedule("missing").await.is_ok());
    assert!(check_conflicts("missing", None, None, None).await.is_ok());
    assert!(list_runs(None, None, Some(10), None).await.is_ok());
    assert!(run_now("missing", None).await.is_err());
    assert!(cancel_run("missing").await.is_err());
    assert!(list_presets().await.is_ok());
    assert!(list_user_templates().await.unwrap().is_empty());
    assert!(
      create_user_template("List", &["https://example.com".to_string()])
        .await
        .is_ok()
    );
    assert!(team_usage(None).await.is_ok());
    assert!(remote_hours_quota().await.is_ok());

    assert_eq!(crate::cookie_bot::wire_calls(), 0);
  }
}
