//! Wayfern font packs: which pack directories an OS needs, the slim marker, and
//! the status behind the Wayfern font pack management screen.
//!
//! Wayfern loads system fonts only from `wayfern_fonts/<pack>` and silently
//! misbehaves when the expected pack is missing: a missing directory leaves
//! every text measurement at zero, and a directory holding only another OS's
//! pack is loaded in its place. A slim install must therefore be enforced here
//! before a profile launches, never left to the browser.
//!
//! Only `windows -> win11` has been verified against the real browser
//! (Wayfern 158.0.8127.39: full packs and the win11 pack alone produce
//! identical font metrics and canvas hashes on a Windows host). Every other OS
//! mapping is unverified, so a version or OS without a verified mapping never
//! loses packs.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// The Wayfern build whose font pack mapping was verified by experiment.
pub const VERIFIED_WAYFERN_VERSION: &str = "158.0.8127.39";

/// OS -> pack directories verified for [`VERIFIED_WAYFERN_VERSION`].
pub const VERIFIED_OS_PACKS: &[(&str, &[&str])] = &[("windows", &["win11"])];

/// Marker written into `wayfern_fonts/` by a slim install.
pub const SLIM_MARKER_FILE: &str = ".slim.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FontPacksError {
  pub code: String,
  pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FontPackInfo {
  pub id: String,
  pub label: String,
  pub bytes: u64,
  pub host: bool,
  pub in_use: bool,
  pub installed: bool,
  pub removable: bool,
  pub profile_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WayfernFontPacksStatus {
  pub installed: bool,
  pub version: Option<String>,
  pub mode: String,
  pub total_bytes: u64,
  pub required_bytes: u64,
  pub reclaimable_bytes: u64,
  pub reclaimed_bytes: u64,
  pub can_slim: bool,
  pub slim_blocked_reason: Option<String>,
  pub packs: Vec<FontPackInfo>,
  pub error: Option<FontPacksError>,
  pub checked_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct SlimMarker {
  version: String,
  mode: String,
  kept: Vec<String>,
  mapping_version: Option<String>,
  updated_at: u64,
  reclaimed_bytes: u64,
}

/// One Wayfern profile as far as font packs are concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfilePackUse {
  pub id: String,
  pub os: String,
  pub running: bool,
}

/// The host OS, the profiles and the install the automatic slim judges. The
/// desktop path fills this from settings and the running app; tests build it
/// directly.
pub struct AutoSlimInput<'a> {
  pub enabled: bool,
  pub host_os: &'a str,
  pub profiles: &'a [ProfilePackUse],
  pub latest: Option<(&'a str, &'a Path)>,
}

/// What the desktop would decide with `input`, without reading settings or
/// the real app state. Same reasons as [`auto_slim_wayfern_font_packs`].
pub fn auto_slim_decision(input: &AutoSlimInput) -> AutoSlim {
  if !input.enabled {
    return AutoSlim::Disabled;
  }
  if input.host_os != "windows" {
    return AutoSlim::NotWindows;
  }
  if input.profiles.iter().any(|profile| profile.running) {
    return AutoSlim::Blocked("wayfern_running".to_string());
  }
  match input.latest {
    Some((version, fonts_dir)) => auto_slim_one(version, fonts_dir, input.host_os, input.profiles),
    None => AutoSlim::AlreadySlim,
  }
}

fn now_secs() -> u64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|d| d.as_secs())
    .unwrap_or(0)
}

/// The pack directories verified for `os` on `version`, or `None` when there is
/// no verified mapping (unknown version, unknown OS, or an OS we have not run
/// the experiment for). Callers must treat `None` as "do not remove anything".
pub fn verified_packs_for_os(version: &str, os: &str) -> Option<Vec<String>> {
  if version != VERIFIED_WAYFERN_VERSION {
    return None;
  }
  VERIFIED_OS_PACKS
    .iter()
    .find(|(name, _)| *name == os)
    .map(|(_, packs)| packs.iter().map(|p| p.to_string()).collect())
}

/// Where `wayfern_fonts` lives for an executable: beside it on Windows and
/// Linux, inside the framework bundle on macOS.
pub fn find_fonts_dir(executable: &Path) -> Option<PathBuf> {
  let dir = executable.parent()?;
  if cfg!(target_os = "macos") {
    let contents = dir.parent()?;
    let frameworks = std::fs::read_dir(contents.join("Frameworks")).ok()?;
    for framework in frameworks.flatten() {
      if let Ok(versions) = std::fs::read_dir(framework.path().join("Versions")) {
        for version in versions.flatten() {
          let fonts = version.path().join("Resources").join("wayfern_fonts");
          if fonts.is_dir() {
            return Some(fonts);
          }
        }
      }
    }
    return Some(contents.join("Frameworks").join("wayfern_fonts"));
  }
  Some(dir.join("wayfern_fonts"))
}

/// True when the fonts directory holds something the browser can use: any
/// entry at all. The slim marker and a single kept pack satisfy this, so a slim
/// install still counts as downloaded and is never re-downloaded by mistake.
pub fn fonts_dir_usable(fonts_dir: &Path) -> bool {
  std::fs::read_dir(fonts_dir).is_ok_and(|mut entries| entries.next().is_some())
}

fn dir_bytes(dir: &Path) -> u64 {
  let mut total = 0u64;
  if let Ok(entries) = std::fs::read_dir(dir) {
    for entry in entries.flatten() {
      let path = entry.path();
      if path.is_dir() {
        total = total.saturating_add(dir_bytes(&path));
      } else if let Ok(meta) = entry.metadata() {
        total = total.saturating_add(meta.len());
      }
    }
  }
  total
}

fn pack_dirs(fonts_dir: &Path) -> Vec<(String, u64)> {
  let mut dirs: Vec<(String, u64)> = std::fs::read_dir(fonts_dir)
    .into_iter()
    .flatten()
    .flatten()
    .filter_map(|entry| {
      let name = entry.file_name().to_string_lossy().to_string();
      if name.starts_with('.') || !entry.path().is_dir() {
        return None;
      }
      Some((name, dir_bytes(&entry.path())))
    })
    .collect();
  dirs.sort_by(|a, b| a.0.cmp(&b.0));
  dirs
}

pub fn pack_label(id: &str) -> String {
  match id {
    "win11" => "Windows 11".to_string(),
    "macos" => "macOS".to_string(),
    "macos15" => "macOS 15".to_string(),
    "macos27" => "macOS 27".to_string(),
    "ubuntu" => "Ubuntu".to_string(),
    "ubuntu083" => "Ubuntu 0.83".to_string(),
    "android" => "Android".to_string(),
    other if other.starts_with("android-") => {
      format!("Android ({})", &other["android-".len()..])
    }
    other => other.to_string(),
  }
}

fn read_marker(fonts_dir: &Path) -> Option<SlimMarker> {
  let text = std::fs::read_to_string(fonts_dir.join(SLIM_MARKER_FILE)).ok()?;
  serde_json::from_str::<SlimMarker>(&text).ok()
}

fn marker_mode(fonts_dir: &Path) -> Option<String> {
  read_marker(fonts_dir).map(|m| m.mode)
}

fn pack_dir_present(fonts_dir: &Path, pack: &str) -> bool {
  let dir = fonts_dir.join(pack);
  dir.is_dir() && std::fs::read_dir(&dir).is_ok_and(|mut e| e.next().is_some())
}

/// Whether `os` is covered by the packs currently present. Returns the missing
/// pack names when it is not. `None` means the version has no verified mapping
/// and nothing can be concluded.
fn missing_packs_for_os(
  fonts_dir: &Path,
  version: &str,
  os: &str,
  pack_dirs_present: &[String],
) -> Option<Vec<String>> {
  if !fonts_dir.is_dir() {
    // No fonts directory at all: every OS is missing its packs.
    return Some(verified_packs_for_os(version, os).unwrap_or_else(|| vec![os.to_string()]));
  }
  let marker_mode = marker_mode(fonts_dir);
  let slimmed =
    marker_mode.as_deref() == Some("slim") || pack_dirs_present.iter().all(|dir| dir == "win11");

  match verified_packs_for_os(version, os) {
    Some(required) => {
      let missing: Vec<String> = required
        .into_iter()
        .filter(|pack| !pack_dir_present(fonts_dir, pack))
        .collect();
      if missing.is_empty() {
        None
      } else {
        Some(missing)
      }
    }
    None => {
      if version != VERIFIED_WAYFERN_VERSION {
        // Unknown build layout: assume the full set is present.
        return None;
      }
      if pack_dirs_present.is_empty() && marker_mode.is_none() {
        // A directory with no packs and no marker is a test fixture (the e2e
        // stub writes a single file); leave it alone.
        return None;
      }
      if slimmed {
        // A slim Windows-only install cannot serve any other OS; the browser
        // would fall back to the win11 pack or render nothing.
        Some(vec![os.to_string()])
      } else {
        None
      }
    }
  }
}

fn missing_error(os: &str, version: &str, missing: &[String], profile_id: Option<&str>) -> String {
  let mut params = serde_json::json!({
    "os": os,
    "packs": missing,
    "version": version,
  });
  if let Some(id) = profile_id {
    params["profile_id"] = serde_json::json!(id);
  }
  serde_json::json!({ "code": "WAYFERN_FONT_PACK_MISSING", "params": params }).to_string()
}

/// Refuse to launch a profile whose claimed OS has no font packs on disk.
/// Unknown Wayfern versions are left alone: their mapping was never verified.
pub fn ensure_packs_for_os(
  version: &str,
  os: &str,
  executable: &Path,
  profile_id: Option<&str>,
) -> Result<(), String> {
  if version != VERIFIED_WAYFERN_VERSION {
    return Ok(());
  }
  let Some(fonts_dir) = find_fonts_dir(executable) else {
    return Err(missing_error(os, version, &[os.to_string()], profile_id));
  };
  let present: Vec<String> = pack_dirs(&fonts_dir).into_iter().map(|(n, _)| n).collect();
  match missing_packs_for_os(&fonts_dir, version, os, &present) {
    Some(missing) => Err(missing_error(os, version, &missing, profile_id)),
    None => Ok(()),
  }
}

/// Refuse to create or edit a profile to claim an OS whose packs a slim install
/// no longer carries.
pub fn ensure_packs_for_os_without_executable(
  version: &str,
  os: &str,
  profile_id: Option<&str>,
) -> Result<(), String> {
  if version != VERIFIED_WAYFERN_VERSION {
    return Ok(());
  }
  use crate::browser::Browser;
  let install = crate::app_dirs::binaries_dir()
    .join("wayfern")
    .join(version);
  match crate::browser::WayfernBrowser::new().get_executable_path(&install) {
    Ok(executable) => ensure_packs_for_os(version, os, &executable, profile_id),
    Err(_) => {
      // No executable (the build is absent or incomplete): judge only a fonts
      // directory that is actually there. A missing build is reported by the
      // download and launch gates, not here.
      let fonts_dir = install.join("wayfern_fonts");
      if !fonts_dir.is_dir() {
        return Ok(());
      }
      let present: Vec<String> = pack_dirs(&fonts_dir)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
      match missing_packs_for_os(&fonts_dir, version, os, &present) {
        Some(missing) => Err(missing_error(os, version, &missing, profile_id)),
        None => Ok(()),
      }
    }
  }
}

/// The OS a profile's fonts are chosen for: the fingerprint's OS when set,
/// otherwise the OS the profile was created on.
pub fn profile_os(profile: &crate::profile::types::BrowserProfile) -> String {
  profile
    .wayfern_config
    .as_ref()
    .and_then(|config| config.os.as_deref())
    .map(str::trim)
    .filter(|os| !os.is_empty())
    .map(str::to_string)
    .unwrap_or_else(|| profile.native_os())
}

/// Build the status for one installed Wayfern version's fonts directory.
pub fn build_status(
  version: &str,
  fonts_dir: &Path,
  installed: bool,
  host_os: &str,
  profiles: &[ProfilePackUse],
) -> WayfernFontPacksStatus {
  let checked_at = now_secs();
  if !installed || !fonts_dir.is_dir() {
    return WayfernFontPacksStatus {
      installed: false,
      version: Some(version.to_string()),
      mode: "unknown".to_string(),
      total_bytes: 0,
      required_bytes: 0,
      reclaimable_bytes: 0,
      reclaimed_bytes: 0,
      can_slim: false,
      slim_blocked_reason: Some("wayfern_not_installed".to_string()),
      packs: Vec::new(),
      error: Some(FontPacksError {
        code: "WAYFERN_FONT_PACKS_NOT_INSTALLED".to_string(),
        detail: format!("No Wayfern font packs found at {}", fonts_dir.display()),
      }),
      checked_at,
    };
  }

  let dirs = pack_dirs(fonts_dir);
  let total_bytes: u64 = dirs.iter().map(|(_, bytes)| *bytes).sum();
  let marker = read_marker(fonts_dir);
  let mode = match marker.as_ref().map(|m| m.mode.as_str()) {
    Some("slim") => "slim",
    _ => "full",
  }
  .to_string();

  // Why a slim would be refused, in order of precedence.
  let mut blocked: Option<&'static str> = None;
  if profiles.iter().any(|profile| profile.running) {
    blocked = Some("wayfern_running");
  }
  if blocked.is_none() && version != VERIFIED_WAYFERN_VERSION {
    blocked = Some("version_unverified");
  }
  if blocked.is_none() && verified_packs_for_os(version, host_os).is_none() {
    blocked = Some("host_unverified");
  }
  let host_packs = verified_packs_for_os(version, host_os);
  let mut profile_pack_counts: std::collections::HashMap<String, u32> =
    std::collections::HashMap::new();
  let mut unverified_os_in_use = false;
  for profile in profiles {
    match verified_packs_for_os(version, &profile.os) {
      Some(packs) => {
        for pack in packs {
          *profile_pack_counts.entry(pack).or_insert(0) += 1;
        }
      }
      None => unverified_os_in_use = true,
    }
  }
  if blocked.is_none() && unverified_os_in_use {
    blocked = Some("unverified_os_in_use");
  }
  // Every pack that is required by the host or by a profile must be present
  // before anything may be removed: a slim run on an install that already
  // lost its host pack would delete the rest and leave nothing behind.
  let dir_names: Vec<&str> = dirs.iter().map(|(name, _)| name.as_str()).collect();
  let required_present = host_packs
    .iter()
    .flatten()
    .chain(profile_pack_counts.keys())
    .all(|pack| dir_names.contains(&pack.as_str()));
  if blocked.is_none() && !required_present {
    blocked = Some("required_pack_missing");
  }
  let can_slim = blocked.is_none();

  let host_set: std::collections::HashSet<String> =
    host_packs.clone().unwrap_or_default().into_iter().collect();
  let bytes_by_id: std::collections::HashMap<&str, u64> = dirs
    .iter()
    .map(|(name, bytes)| (name.as_str(), *bytes))
    .collect();
  // List packs a host OS or a profile needs even when their directory is gone,
  // so the UI can show the missing pack and point at restoring it.
  let mut pack_ids: Vec<String> = dirs.iter().map(|(name, _)| name.clone()).collect();
  for pack in profile_pack_counts
    .keys()
    .chain(host_set.iter())
    .filter(|pack| !bytes_by_id.contains_key(pack.as_str()))
  {
    if !pack_ids.contains(pack) {
      pack_ids.push(pack.clone());
    }
  }
  pack_ids.sort();
  let packs: Vec<FontPackInfo> = pack_ids
    .iter()
    .map(|name| {
      let present = bytes_by_id.get(name.as_str()).copied();
      let host = host_set.contains(name);
      let profile_count = *profile_pack_counts.get(name).unwrap_or(&0);
      let in_use = profile_count > 0;
      FontPackInfo {
        id: name.clone(),
        label: pack_label(name),
        bytes: present.unwrap_or(0),
        host,
        in_use,
        installed: present.is_some(),
        removable: can_slim && present.is_some() && !host && !in_use,
        profile_count,
      }
    })
    .collect();

  let required_bytes: u64 = if can_slim {
    packs
      .iter()
      .filter(|pack| pack.host || pack.in_use)
      .map(|pack| pack.bytes)
      .sum()
  } else {
    total_bytes
  };
  let reclaimable_bytes: u64 = if can_slim {
    packs
      .iter()
      .filter(|pack| pack.removable)
      .map(|pack| pack.bytes)
      .sum()
  } else {
    0
  };

  WayfernFontPacksStatus {
    installed: true,
    version: Some(version.to_string()),
    mode,
    total_bytes,
    required_bytes,
    reclaimable_bytes,
    reclaimed_bytes: 0,
    can_slim,
    slim_blocked_reason: blocked.map(str::to_string),
    packs,
    error: None,
    checked_at,
  }
}

#[derive(Debug)]
struct SlimOutcome {
  status: WayfernFontPacksStatus,
  freed: u64,
}

fn slim_in(
  version: &str,
  fonts_dir: &Path,
  host_os: &str,
  profiles: &[ProfilePackUse],
) -> Result<SlimOutcome, String> {
  if !fonts_dir.is_dir() {
    return Err(backend_error_with_params(
      "WAYFERN_FONT_PACKS_NOT_INSTALLED",
      serde_json::json!({}),
    ));
  }
  // If the installed pack layout no longer matches the verified mapping, the
  // verified record does not apply: keep everything.
  let verified_layout = version == VERIFIED_WAYFERN_VERSION;
  let status = build_status(version, fonts_dir, true, host_os, profiles);
  if !verified_layout {
    return Err(backend_error_with_params(
      "WAYFERN_FONT_PACKS_SLIM_BLOCKED",
      serde_json::json!({ "reason": "version_unverified" }),
    ));
  }
  if let Some(reason) = &status.slim_blocked_reason {
    return Err(backend_error_with_params(
      "WAYFERN_FONT_PACKS_SLIM_BLOCKED",
      serde_json::json!({ "reason": reason }),
    ));
  }

  let keep: Vec<String> = status
    .packs
    .iter()
    .filter(|pack| pack.host || pack.in_use)
    .map(|pack| pack.id.clone())
    .collect();
  let mut freed = 0u64;
  for pack in status.packs.iter().filter(|pack| pack.removable) {
    let dir = fonts_dir.join(&pack.id);
    match std::fs::remove_dir_all(&dir) {
      Ok(()) => freed = freed.saturating_add(pack.bytes),
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
      Err(e) => {
        return Err(backend_error_with_params(
          "WAYFERN_FONT_PACKS_SLIM_FAILED",
          serde_json::json!({ "detail": format!("could not remove {}: {e}", pack.id) }),
        ));
      }
    }
  }
  let marker = SlimMarker {
    version: version.to_string(),
    mode: "slim".to_string(),
    kept: keep,
    mapping_version: Some(VERIFIED_WAYFERN_VERSION.to_string()),
    updated_at: now_secs(),
    reclaimed_bytes: freed,
  };
  let body = serde_json::to_vec_pretty(&marker).map_err(|e| {
    backend_error_with_params(
      "WAYFERN_FONT_PACKS_SLIM_FAILED",
      serde_json::json!({ "detail": format!("could not encode marker: {e}") }),
    )
  })?;
  std::fs::write(fonts_dir.join(SLIM_MARKER_FILE), body).map_err(|e| {
    backend_error_with_params(
      "WAYFERN_FONT_PACKS_SLIM_FAILED",
      serde_json::json!({ "detail": format!("could not write marker: {e}") }),
    )
  })?;
  let mut fresh = build_status(version, fonts_dir, true, host_os, profiles);
  fresh.reclaimed_bytes = freed;
  Ok(SlimOutcome {
    status: fresh,
    freed,
  })
}

fn backend_error_with_params(code: &str, params: serde_json::Value) -> String {
  serde_json::json!({ "code": code, "params": params }).to_string()
}

// ---------------------------------------------------------------------------
// Automatic slim: keep only the host OS's verified pack on a Windows host
// once the install can serve it, unless the user turned it off. Runs at the
// safe points (startup, the font pack screen, after a download); never while
// Wayfern is running, never on an unverified build, host or OS in use, and
// never when a required pack is missing.
// ---------------------------------------------------------------------------

/// Serializes the auto slim against a launch's pre-start check so a slim never
/// removes a pack between that check and the browser start. Also held by the
/// font pack tests, so a slim in flight never deletes packs they are reading.
pub(crate) static PACKS_GATE: Mutex<()> = Mutex::new(());
/// Latched once this desktop chose not to auto slim (off switch or not
/// Windows), so the font pack screen does not recompute it every time.
static SKIPPED: LazyLock<Mutex<bool>> = LazyLock::new(|| Mutex::new(false));

/// Take the packs gate from a synchronous caller.
pub(crate) fn hold_packs_gate() -> std::sync::MutexGuard<'static, ()> {
  PACKS_GATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The outcome of one automatic slim, for the log and the tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoSlim {
  /// Auto slim is turned off in settings.
  Disabled,
  /// Auto slim only runs on a Windows host.
  NotWindows,
  /// A required pack was already missing: nothing is removed.
  RequiredPackMissing,
  /// Wayfern is installed but runs a build whose font mapping was not verified.
  VersionUnverified,
  /// The slim was refused for another reason (e.g. an OS in use without a mapping).
  Blocked(String),
  /// The install was already slim, or never had packs to remove.
  AlreadySlim,
  /// Packs were removed.
  Slimmed { freed: u64 },
}

impl AutoSlim {
  fn is_terminal(&self) -> bool {
    matches!(self, AutoSlim::Disabled | AutoSlim::NotWindows)
  }
}
fn auto_slim_enabled() -> bool {
  match crate::settings_manager::SettingsManager::instance().load_settings() {
    Ok(settings) => settings.wayfern_auto_slim,
    Err(e) => {
      log::warn!("Reading settings for the font pack auto slim failed err=\"{e}\"");
      true
    }
  }
}

/// Decide what the auto slim would do for one version's install, and do it
/// when it may. Does not read settings or touch [`SKIPPED`], so the tests can
/// drive each reason with plain directories.
fn auto_slim_one(
  version: &str,
  fonts_dir: &Path,
  host_os: &str,
  profiles: &[ProfilePackUse],
) -> AutoSlim {
  let status = build_status(version, fonts_dir, fonts_dir.is_dir(), host_os, profiles);
  if !status.installed {
    return AutoSlim::AlreadySlim;
  }
  if status.mode == "slim" {
    return AutoSlim::AlreadySlim;
  }
  // Let `slim_in` judge it, so the reported reason matches the one the manual
  // slim would give (required pack missing, unverified build, an OS in use).
  match slim_in(version, fonts_dir, host_os, profiles) {
    Ok(outcome) if outcome.freed == 0 => AutoSlim::AlreadySlim,
    Ok(outcome) => AutoSlim::Slimmed {
      freed: outcome.freed,
    },
    // A blocked reason that is a "never remove" case reads as such; anything
    // else is reported with its reason and changes nothing.
    Err(e) => match blocked_reason(&e).as_deref() {
      Some("required_pack_missing") => AutoSlim::RequiredPackMissing,
      Some("version_unverified") => AutoSlim::VersionUnverified,
      Some(reason) => AutoSlim::Blocked(reason.to_string()),
      None => AutoSlim::Blocked("unknown".to_string()),
    },
  }
}

/// The `reason` a `WAYFERN_FONT_PACKS_SLIM_BLOCKED` error carries, if it is one.
fn blocked_reason(error: &str) -> Option<String> {
  let value: serde_json::Value = serde_json::from_str(error).ok()?;
  if value.get("code")?.as_str()? != "WAYFERN_FONT_PACKS_SLIM_BLOCKED" {
    return None;
  }
  value
    .get("params")?
    .get("reason")?
    .as_str()
    .map(str::to_string)
}

/// The decision the desktop app takes at its safe points. Reads the settings
/// switch, the host OS and the real profiles, then the same rules as
/// [`auto_slim_decision`]. Off or a non-Windows host latches, so the font pack
/// screen does not read the settings again on every open.
pub fn auto_slim_wayfern_font_packs() -> AutoSlim {
  let _gate = hold_packs_gate();
  if SKIPPED.lock().map(|skipped| *skipped).unwrap_or(false) {
    return AutoSlim::Disabled;
  }
  let enabled = auto_slim_enabled();
  let host_os = crate::profile::types::get_host_os();
  let profiles = current_profiles();
  let latest = latest_installed_wayfern();
  let fonts_dir = latest.as_deref().map(fonts_dir_for_version);
  let input = AutoSlimInput {
    enabled,
    host_os: &host_os,
    profiles: &profiles,
    latest: latest.as_deref().zip(fonts_dir.as_deref()),
  };
  let result = auto_slim_decision(&input);
  if result.is_terminal() {
    if let Ok(mut skipped) = SKIPPED.lock() {
      *skipped = true;
    }
  }
  match &result {
    AutoSlim::Slimmed { freed } => {
      let version = latest.as_deref().unwrap_or("");
      log::info!("Wayfern font packs auto-slimmed version={version} reclaimed_bytes={freed}")
    }
    AutoSlim::Blocked(reason) => {
      log::info!("Wayfern font packs auto slim kept the packs reason={reason}")
    }
    _ => {}
  }
  result
}

/// Startup hook. Runs once from the app setup: a single decision, off the
/// launch path. A non-Windows host or a saved "off" latches the skip, so later
/// checks (the font pack screen) cost nothing.
pub fn start_auto_slim() {
  tauri::async_runtime::spawn_blocking(|| {
    auto_slim_wayfern_font_packs();
  });
}

// ---------------------------------------------------------------------------
// Tauri command plumbing (thin wrappers over the tested functions above).
// ---------------------------------------------------------------------------

fn install_fonts_dir(install: &Path) -> PathBuf {
  if cfg!(target_os = "macos") {
    use crate::browser::Browser;
    if let Some(dir) = crate::browser::WayfernBrowser::new()
      .get_executable_path(install)
      .ok()
      .and_then(|exe| find_fonts_dir(&exe))
    {
      return dir;
    }
  }
  install.join("wayfern_fonts")
}

fn latest_installed_wayfern() -> Option<String> {
  let root = crate::app_dirs::binaries_dir().join("wayfern");
  let mut found: Vec<String> = std::fs::read_dir(&root)
    .into_iter()
    .flatten()
    .flatten()
    .filter_map(|entry| {
      let name = entry.file_name().to_string_lossy().to_string();
      let install = entry.path();
      if name.starts_with('.') || !install.is_dir() {
        return None;
      }
      // A build with no font pack directory was never whole; a slim install
      // keeps its host pack and the marker, so it is still found here.
      install_fonts_dir(&install).is_dir().then_some(name)
    })
    .collect();
  if found.is_empty() {
    found = crate::downloaded_browsers_registry::DownloadedBrowsersRegistry::instance()
      .get_downloaded_versions("wayfern")
      .into_iter()
      .filter(|version| install_fonts_dir(&root.join(version)).is_dir())
      .collect();
  }
  found.sort_by(|a, b| crate::api_client::compare_versions(b, a));
  found.into_iter().next()
}

fn current_profiles() -> Vec<ProfilePackUse> {
  crate::profile::ProfileManager::instance()
    .list_profiles()
    .unwrap_or_default()
    .into_iter()
    .filter(|profile| profile.browser == "wayfern")
    .map(|profile| ProfilePackUse {
      os: profile_os(&profile),
      running: profile
        .process_id
        .is_some_and(crate::proxy_storage::is_process_running),
      id: profile.id.to_string(),
    })
    .collect()
}

fn fonts_dir_for_version(version: &str) -> PathBuf {
  install_fonts_dir(
    &crate::app_dirs::binaries_dir()
      .join("wayfern")
      .join(version),
  )
}

fn status_now() -> WayfernFontPacksStatus {
  let host_os = crate::profile::types::get_host_os();
  match latest_installed_wayfern() {
    Some(version) => {
      let fonts_dir = fonts_dir_for_version(&version);
      let installed = fonts_dir.is_dir();
      build_status(
        &version,
        &fonts_dir,
        installed,
        &host_os,
        &current_profiles(),
      )
    }
    None => WayfernFontPacksStatus {
      installed: false,
      version: None,
      mode: "unknown".to_string(),
      total_bytes: 0,
      required_bytes: 0,
      reclaimable_bytes: 0,
      reclaimed_bytes: 0,
      can_slim: false,
      slim_blocked_reason: Some("wayfern_not_installed".to_string()),
      packs: Vec::new(),
      error: Some(FontPacksError {
        code: "WAYFERN_FONT_PACKS_NOT_INSTALLED".to_string(),
        detail: "Wayfern is not installed".to_string(),
      }),
      checked_at: now_secs(),
    },
  }
}

/// Current Wayfern font pack state. `force` is accepted for contract parity:
/// the status is computed from disk and the profile list on every call.
#[tauri::command]
pub fn get_wayfern_font_packs(force: Option<bool>) -> WayfernFontPacksStatus {
  let _ = force;
  auto_slim_wayfern_font_packs();
  status_now()
}

/// Delete every pack that is neither the host OS's nor used by a profile and
/// record the slim marker. Refuses when the mapping is unverified or Wayfern is
/// running.
#[tauri::command]
pub fn slim_wayfern_font_packs() -> Result<WayfernFontPacksStatus, String> {
  let host_os = crate::profile::types::get_host_os();
  let version = latest_installed_wayfern().ok_or_else(|| {
    backend_error_with_params("WAYFERN_FONT_PACKS_NOT_INSTALLED", serde_json::json!({}))
  })?;
  let fonts_dir = fonts_dir_for_version(&version);
  let outcome = slim_in(&version, &fonts_dir, &host_os, &current_profiles())?;
  log::info!(
    "Wayfern font packs slimmed version={} reclaimed_bytes={}",
    version,
    outcome.freed
  );
  Ok(outcome.status)
}

/// Re-download and reinstall the installed Wayfern version so every font pack
/// is back (full install). The current install is renamed aside first and put
/// back if the download fails.
#[tauri::command]
pub async fn restore_wayfern_font_packs(
  app_handle: tauri::AppHandle,
) -> Result<WayfernFontPacksStatus, String> {
  let version = latest_installed_wayfern().ok_or_else(|| {
    backend_error_with_params("WAYFERN_FONT_PACKS_NOT_INSTALLED", serde_json::json!({}))
  })?;
  let profiles = current_profiles();
  if profiles.iter().any(|profile| profile.running) {
    return Err(backend_error_with_params(
      "WAYFERN_FONT_PACKS_SLIM_BLOCKED",
      serde_json::json!({ "reason": "wayfern_running" }),
    ));
  }

  let root = crate::app_dirs::binaries_dir().join("wayfern");
  let install = root.join(&version);
  let backup = root.join(format!(".{version}.restore-backup"));
  if backup.exists() {
    let _ = std::fs::remove_dir_all(&backup);
  }
  if install.exists() {
    std::fs::rename(&install, &backup).map_err(|e| {
      backend_error_with_params(
        "WAYFERN_FONT_PACKS_RESTORE_FAILED",
        serde_json::json!({ "detail": format!("could not set the install aside: {e}") }),
      )
    })?;
  }
  let registry = crate::downloaded_browsers_registry::DownloadedBrowsersRegistry::instance();
  registry.remove_browser("wayfern", &version);
  let _ = registry.save();

  let restored =
    crate::downloader::download_browser(app_handle, "wayfern".to_string(), version.clone()).await;
  match restored {
    Ok(_) => {
      if backup.exists() {
        if let Err(e) = std::fs::remove_dir_all(&backup) {
          log::warn!("Old Wayfern install backup removal failed version={version} err=\"{e}\"");
        }
      }
      log::info!("Wayfern font packs restored version={version}");
      Ok(status_now())
    }
    Err(error) => {
      // Put the previous install back so a failed download never leaves the
      // user without a browser.
      if install.exists() {
        let _ = std::fs::remove_dir_all(&install);
      }
      if backup.exists() {
        let _ = std::fs::rename(&backup, &install);
        let _ = registry.mark_download_completed("wayfern", &version, install.clone());
        let _ = registry.save();
      }
      Err(backend_error_with_params(
        "WAYFERN_FONT_PACKS_RESTORE_FAILED",
        serde_json::json!({ "detail": error }),
      ))
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tempfile::TempDir;

  fn seed_packs(dir: &Path, packs: &[(&str, usize)]) {
    std::fs::create_dir_all(dir).unwrap();
    for (name, bytes) in packs {
      let pack = dir.join(name);
      std::fs::create_dir_all(&pack).unwrap();
      std::fs::write(pack.join("font.ttf"), vec![0u8; *bytes]).unwrap();
    }
  }

  fn profiles(os_list: &[&str]) -> Vec<ProfilePackUse> {
    os_list
      .iter()
      .enumerate()
      .map(|(i, os)| ProfilePackUse {
        id: format!("p{i}"),
        os: (*os).to_string(),
        running: false,
      })
      .collect()
  }

  #[test]
  fn only_windows_on_the_verified_version_has_a_mapping() {
    assert_eq!(
      verified_packs_for_os(VERIFIED_WAYFERN_VERSION, "windows"),
      Some(vec!["win11".to_string()])
    );
    assert_eq!(
      verified_packs_for_os(VERIFIED_WAYFERN_VERSION, "macos"),
      None
    );
    assert_eq!(
      verified_packs_for_os(VERIFIED_WAYFERN_VERSION, "linux"),
      None
    );
    assert_eq!(
      verified_packs_for_os(VERIFIED_WAYFERN_VERSION, "android"),
      None
    );
    assert_eq!(verified_packs_for_os("159.0.0.0", "windows"), None);
  }

  #[test]
  fn windows_host_with_no_profiles_keeps_only_win11() {
    let tmp = TempDir::new().unwrap();
    seed_packs(
      tmp.path(),
      &[
        ("win11", 1000),
        ("macos", 2000),
        ("ubuntu", 500),
        ("android", 300),
      ],
    );
    let status = build_status(VERIFIED_WAYFERN_VERSION, tmp.path(), true, "windows", &[]);
    assert!(status.can_slim);
    assert_eq!(status.total_bytes, 3800);
    assert_eq!(status.required_bytes, 1000);
    assert_eq!(status.reclaimable_bytes, 2800);
    let win = status.packs.iter().find(|p| p.id == "win11").unwrap();
    assert!(win.host && !win.removable);
    let mac = status.packs.iter().find(|p| p.id == "macos").unwrap();
    assert!(!mac.host && mac.removable);
  }

  #[test]
  fn verified_os_profiles_keep_their_pack_and_count_once_each() {
    let tmp = TempDir::new().unwrap();
    seed_packs(tmp.path(), &[("win11", 1000), ("macos", 2000)]);
    let status = build_status(
      VERIFIED_WAYFERN_VERSION,
      tmp.path(),
      true,
      "windows",
      &profiles(&["windows", "windows"]),
    );
    assert!(status.can_slim);
    assert_eq!(status.reclaimable_bytes, 2000);
    let win = status.packs.iter().find(|p| p.id == "win11").unwrap();
    assert_eq!(win.profile_count, 2);
    assert!(win.in_use && win.host && !win.removable);
  }

  #[test]
  fn unverified_os_in_use_blocks_slimming_and_marks_nothing_removable() {
    let tmp = TempDir::new().unwrap();
    seed_packs(tmp.path(), &[("win11", 1000), ("macos", 2000)]);
    let status = build_status(
      VERIFIED_WAYFERN_VERSION,
      tmp.path(),
      true,
      "windows",
      &profiles(&["windows", "macos"]),
    );
    assert!(!status.can_slim);
    assert_eq!(
      status.slim_blocked_reason.as_deref(),
      Some("unverified_os_in_use")
    );
    assert_eq!(status.reclaimable_bytes, 0);
    assert_eq!(status.required_bytes, status.total_bytes);
    assert!(status.packs.iter().all(|p| !p.removable));
    let err = slim_in(
      VERIFIED_WAYFERN_VERSION,
      tmp.path(),
      "windows",
      &profiles(&["macos"]),
    )
    .unwrap_err();
    assert!(err.contains("WAYFERN_FONT_PACKS_SLIM_BLOCKED"), "{err}");
    assert!(tmp.path().join("macos").is_dir());
  }

  #[test]
  fn other_host_oses_and_unverified_versions_are_not_slimmed() {
    let tmp = TempDir::new().unwrap();
    seed_packs(tmp.path(), &[("ubuntu", 1000), ("win11", 2000)]);
    let status = build_status(VERIFIED_WAYFERN_VERSION, tmp.path(), true, "linux", &[]);
    assert!(!status.can_slim);
    assert_eq!(
      status.slim_blocked_reason.as_deref(),
      Some("host_unverified")
    );

    let status_new = build_status("159.0.0.0", tmp.path(), true, "windows", &[]);
    assert!(!status_new.can_slim);
    assert_eq!(
      status_new.slim_blocked_reason.as_deref(),
      Some("version_unverified")
    );
    let err = slim_in("159.0.0.0", tmp.path(), "windows", &[]).unwrap_err();
    assert!(err.contains("WAYFERN_FONT_PACKS_SLIM_BLOCKED"), "{err}");
    assert!(tmp.path().join("ubuntu").is_dir());
  }

  #[test]
  fn running_wayfern_blocks_slim() {
    let tmp = TempDir::new().unwrap();
    seed_packs(tmp.path(), &[("win11", 100), ("macos", 200)]);
    let mut list = profiles(&["windows"]);
    list[0].running = true;
    let status = build_status(VERIFIED_WAYFERN_VERSION, tmp.path(), true, "windows", &list);
    assert!(!status.can_slim);
    assert_eq!(
      status.slim_blocked_reason.as_deref(),
      Some("wayfern_running")
    );
  }

  #[test]
  fn slim_deletes_only_unused_packs_and_writes_the_marker() {
    let tmp = TempDir::new().unwrap();
    seed_packs(
      tmp.path(),
      &[("win11", 1000), ("macos", 2000), ("ubuntu", 500)],
    );
    let outcome = slim_in(
      VERIFIED_WAYFERN_VERSION,
      tmp.path(),
      "windows",
      &profiles(&["windows"]),
    )
    .unwrap();
    assert_eq!(outcome.freed, 2500);
    assert_eq!(outcome.status.reclaimed_bytes, 2500);
    assert_eq!(outcome.status.mode, "slim");
    assert_eq!(outcome.status.total_bytes, 1000);
    assert_eq!(outcome.status.reclaimable_bytes, 0);
    assert!(tmp.path().join("win11").is_dir());
    assert!(!tmp.path().join("macos").exists());
    assert!(!tmp.path().join("ubuntu").exists());
    let marker: SlimMarker =
      serde_json::from_str(&std::fs::read_to_string(tmp.path().join(SLIM_MARKER_FILE)).unwrap())
        .unwrap();
    assert_eq!(marker.mode, "slim");
    assert_eq!(marker.kept, vec!["win11".to_string()]);
    assert_eq!(
      marker.mapping_version.as_deref(),
      Some(VERIFIED_WAYFERN_VERSION)
    );

    // Idempotent: a second run frees nothing and keeps working.
    let again = slim_in(
      VERIFIED_WAYFERN_VERSION,
      tmp.path(),
      "windows",
      &profiles(&["windows"]),
    )
    .unwrap();
    assert_eq!(again.freed, 0);
    assert_eq!(again.status.mode, "slim");
  }

  #[test]
  fn fonts_dir_usable_accepts_slim_and_stub_but_not_missing_or_empty() {
    let tmp = TempDir::new().unwrap();
    let missing = tmp.path().join("nope");
    assert!(!fonts_dir_usable(&missing));
    let empty = tmp.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(!fonts_dir_usable(&empty));
    std::fs::write(empty.join("stub"), b"").unwrap();
    assert!(fonts_dir_usable(&empty));
    seed_packs(tmp.path(), &[("win11", 4)]);
    assert!(fonts_dir_usable(tmp.path()));
  }

  #[test]
  fn missing_packs_are_reported_for_windows_and_for_slimmed_other_os() {
    let tmp = TempDir::new().unwrap();
    // Full install: windows has win11.
    seed_packs(tmp.path(), &[("win11", 10), ("macos", 20)]);
    assert!(missing_packs_for_os(
      tmp.path(),
      VERIFIED_WAYFERN_VERSION,
      "windows",
      &["win11".into(), "macos".into()]
    )
    .is_none());
    // Ubuntu-only install is missing win11 (Wayfern would silently load ubuntu).
    let ubuntu_only = TempDir::new().unwrap();
    seed_packs(ubuntu_only.path(), &[("ubuntu", 10)]);
    assert_eq!(
      missing_packs_for_os(
        ubuntu_only.path(),
        VERIFIED_WAYFERN_VERSION,
        "windows",
        &["ubuntu".into()]
      ),
      Some(vec!["win11".to_string()])
    );
    // Slim install cannot serve another OS.
    let slim = TempDir::new().unwrap();
    seed_packs(slim.path(), &[("win11", 10)]);
    std::fs::write(
      slim.path().join(SLIM_MARKER_FILE),
      serde_json::to_vec(&SlimMarker {
        version: VERIFIED_WAYFERN_VERSION.to_string(),
        mode: "slim".to_string(),
        kept: vec!["win11".to_string()],
        mapping_version: Some(VERIFIED_WAYFERN_VERSION.to_string()),
        updated_at: 0,
        reclaimed_bytes: 0,
      })
      .unwrap(),
    )
    .unwrap();
    assert_eq!(
      missing_packs_for_os(
        slim.path(),
        VERIFIED_WAYFERN_VERSION,
        "macos",
        &["win11".into()]
      ),
      Some(vec!["macos".to_string()])
    );
    assert!(missing_packs_for_os(
      slim.path(),
      VERIFIED_WAYFERN_VERSION,
      "windows",
      &["win11".into()]
    )
    .is_none());
  }

  #[test]
  fn ensure_packs_returns_a_coded_error_when_the_pack_is_gone() {
    let tmp = TempDir::new().unwrap();
    let install = tmp.path();
    seed_packs(&install.join("wayfern_fonts"), &[("ubuntu", 10)]);
    let exe = install.join(if cfg!(target_os = "windows") {
      "wayfern.exe"
    } else {
      "wayfern"
    });
    let err = ensure_packs_for_os(VERIFIED_WAYFERN_VERSION, "windows", &exe, Some("profile-1"))
      .unwrap_err();
    let value: serde_json::Value = serde_json::from_str(&err).unwrap();
    assert_eq!(value["code"], "WAYFERN_FONT_PACK_MISSING");
    assert_eq!(value["params"]["os"], "windows");
    assert_eq!(value["params"]["packs"][0], "win11");
    assert_eq!(value["params"]["profile_id"], "profile-1");
    // Unknown versions are never refused by this check.
    assert!(ensure_packs_for_os("999.0.0.0", "macos", &exe, None).is_ok());
  }

  #[test]
  fn a_missing_required_pack_is_listed_and_blocks_slimming() {
    let tmp = TempDir::new().unwrap();
    // The host pack win11 is gone; only a foreign pack is left.
    seed_packs(tmp.path(), &[("macos", 2000)]);
    let status = build_status(
      VERIFIED_WAYFERN_VERSION,
      tmp.path(),
      true,
      "windows",
      &profiles(&["windows"]),
    );
    assert!(!status.can_slim);
    assert_eq!(
      status.slim_blocked_reason.as_deref(),
      Some("required_pack_missing")
    );
    assert_eq!(status.reclaimable_bytes, 0);
    let win = status.packs.iter().find(|p| p.id == "win11").unwrap();
    assert!(!win.installed);
    assert!(win.host && win.in_use);
    assert_eq!(win.bytes, 0);
    assert_eq!(win.profile_count, 1);
    assert!(!win.removable);
    assert!(tmp.path().join("macos").is_dir());
    let err = slim_in(
      VERIFIED_WAYFERN_VERSION,
      tmp.path(),
      "windows",
      &profiles(&["windows"]),
    )
    .unwrap_err();
    assert!(err.contains("required_pack_missing"), "{err}");
  }

  #[test]
  fn a_stub_fonts_directory_is_not_treated_as_missing_for_unverified_os() {
    let tmp = TempDir::new().unwrap();
    let fonts = tmp.path().join("wayfern_fonts");
    std::fs::create_dir_all(&fonts).unwrap();
    std::fs::write(fonts.join("stub"), b"").unwrap();
    let exe = tmp.path().join("wayfern");
    assert!(ensure_packs_for_os(VERIFIED_WAYFERN_VERSION, "macos", &exe, None).is_ok());
    // The verified Windows mapping still demands win11; a directory holding
    // only a stub file has no usable Windows font pack.
    assert!(ensure_packs_for_os(VERIFIED_WAYFERN_VERSION, "windows", &exe, None).is_err());
  }

  // --- automatic slim ------------------------------------------------------

  fn status_of(dir: &Path) -> WayfernFontPacksStatus {
    build_status(VERIFIED_WAYFERN_VERSION, dir, true, "windows", &[])
  }

  fn packs_on_disk(dir: &Path) -> Vec<String> {
    pack_dirs(dir).into_iter().map(|(name, _)| name).collect()
  }

  /// A full install (win11 + others) and the input to auto slim it.
  fn full_install() -> (TempDir, Vec<ProfilePackUse>) {
    let tmp = TempDir::new().unwrap();
    seed_packs(
      tmp.path(),
      &[("win11", 1000), ("macos", 2000), ("ubuntu", 500)],
    );
    (tmp, profiles(&["windows"]))
  }

  #[test]
  fn a_verified_windows_install_is_slimmed_automatically() {
    let (tmp, list) = full_install();
    let input = AutoSlimInput {
      enabled: true,
      host_os: "windows",
      profiles: &list,
      latest: Some((VERIFIED_WAYFERN_VERSION, tmp.path())),
    };
    assert_eq!(
      auto_slim_decision(&input),
      AutoSlim::Slimmed { freed: 2500 }
    );
    assert_eq!(packs_on_disk(tmp.path()), vec!["win11".to_string()]);
    assert_eq!(status_of(tmp.path()).mode, "slim");
  }

  #[test]
  fn turning_auto_slim_off_removes_nothing() {
    let (tmp, list) = full_install();
    let input = AutoSlimInput {
      enabled: false,
      host_os: "windows",
      profiles: &list,
      latest: Some((VERIFIED_WAYFERN_VERSION, tmp.path())),
    };
    assert_eq!(auto_slim_decision(&input), AutoSlim::Disabled);
    assert_eq!(
      packs_on_disk(tmp.path()),
      vec![
        "macos".to_string(),
        "ubuntu".to_string(),
        "win11".to_string()
      ]
    );
  }

  #[test]
  fn a_non_windows_host_removes_nothing() {
    let (tmp, list) = full_install();
    let input = AutoSlimInput {
      enabled: true,
      host_os: "linux",
      profiles: &list,
      latest: Some((VERIFIED_WAYFERN_VERSION, tmp.path())),
    };
    assert_eq!(auto_slim_decision(&input), AutoSlim::NotWindows);
    assert!(tmp.path().join("macos").is_dir() && tmp.path().join("ubuntu").is_dir());
  }

  #[test]
  fn running_wayfern_blocks_the_automatic_slim() {
    let (tmp, mut list) = full_install();
    list[0].running = true;
    let input = AutoSlimInput {
      enabled: true,
      host_os: "windows",
      profiles: &list,
      latest: Some((VERIFIED_WAYFERN_VERSION, tmp.path())),
    };
    assert_eq!(
      auto_slim_decision(&input),
      AutoSlim::Blocked("wayfern_running".to_string())
    );
    assert!(tmp.path().join("macos").is_dir(), "nothing is deleted");
  }

  #[test]
  fn an_unverified_os_in_use_blocks_the_automatic_slim() {
    let (tmp, _) = full_install();
    let list = profiles(&["macos"]);
    let input = AutoSlimInput {
      enabled: true,
      host_os: "windows",
      profiles: &list,
      latest: Some((VERIFIED_WAYFERN_VERSION, tmp.path())),
    };
    assert_eq!(
      auto_slim_decision(&input),
      AutoSlim::Blocked("unverified_os_in_use".to_string())
    );
    assert!(
      tmp.path().join("macos").is_dir(),
      "the pack stays for its profile"
    );
  }

  #[test]
  fn an_unverified_build_is_never_slimmed() {
    let (tmp, list) = full_install();
    let input = AutoSlimInput {
      enabled: true,
      host_os: "windows",
      profiles: &list,
      latest: Some(("159.0.0.0", tmp.path())),
    };
    assert_eq!(auto_slim_decision(&input), AutoSlim::VersionUnverified);
    assert!(tmp.path().join("macos").is_dir());
  }

  #[test]
  fn a_missing_required_pack_removes_nothing() {
    let tmp = TempDir::new().unwrap();
    // win11 (the Windows pack) is gone: a slim would delete the rest and leave
    // the install with no Windows font at all.
    seed_packs(tmp.path(), &[("macos", 2000), ("ubuntu", 500)]);
    let list = profiles(&["windows"]);
    let input = AutoSlimInput {
      enabled: true,
      host_os: "windows",
      profiles: &list,
      latest: Some((VERIFIED_WAYFERN_VERSION, tmp.path())),
    };
    assert_eq!(auto_slim_decision(&input), AutoSlim::RequiredPackMissing);
    assert!(tmp.path().join("macos").is_dir() && tmp.path().join("ubuntu").is_dir());
  }

  #[test]
  fn an_already_slim_install_is_left_alone() {
    let tmp = TempDir::new().unwrap();
    seed_packs(tmp.path(), &[("win11", 1000)]);
    let list = profiles(&["windows"]);
    let input = AutoSlimInput {
      enabled: true,
      host_os: "windows",
      profiles: &list,
      latest: Some((VERIFIED_WAYFERN_VERSION, tmp.path())),
    };
    assert_eq!(auto_slim_decision(&input), AutoSlim::AlreadySlim);
    assert!(tmp.path().join("win11").is_dir());

    // Running it again on the slimmed install is a harmless no-op.
    let full = TempDir::new().unwrap();
    seed_packs(full.path(), &[("win11", 10), ("macos", 20)]);
    let slim_input = AutoSlimInput {
      enabled: true,
      host_os: "windows",
      profiles: &list,
      latest: Some((VERIFIED_WAYFERN_VERSION, full.path())),
    };
    assert_eq!(
      auto_slim_decision(&slim_input),
      AutoSlim::Slimmed { freed: 20 }
    );
    assert_eq!(auto_slim_decision(&slim_input), AutoSlim::AlreadySlim);
  }

  #[test]
  fn no_installed_wayfern_does_nothing() {
    let list = profiles(&["windows"]);
    let input = AutoSlimInput {
      enabled: true,
      host_os: "windows",
      profiles: &list,
      latest: None,
    };
    assert_eq!(auto_slim_decision(&input), AutoSlim::AlreadySlim);
  }
}
