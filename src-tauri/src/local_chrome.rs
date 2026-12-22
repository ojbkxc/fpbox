//! The Google Chrome installed on this computer: detection, version checks and
//! the status the engine picker and About screen show.
//!
//! Chrome is a host engine: fpbox does not download it, does not ship it and
//! never patches it. Every profile runs the same installed binary with its own
//! `--user-data-dir`, so the profile keeps Chrome's real fingerprint.
//!
//! Detection is cached for 60 seconds; `force` bypasses the cache. Under the
//! `e2e` feature build the `DONUT_E2E_CHROME_*` variables replace detection so
//! tests can present a machine with or without Chrome. Production builds do
//! not read them.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};
#[cfg(not(feature = "e2e"))]
use std::time::Instant;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The oldest Chrome major version with `--headless=new`.
pub const MIN_CHROME_MAJOR: u32 = 112;
/// The minimum version as shown in status and errors.
pub const MIN_CHROME_VERSION: &str = "112";
/// The window a Chrome profile opens at when the display leaves room, fitted
/// to the work area at launch.
pub const DEFAULT_WINDOW_SIZE: (u32, u32) = (1280, 900);
/// How long a launch waits for the DevTools endpoint to answer.
pub const CDP_READY_LIMIT: Duration = Duration::from_secs(30);
/// The process id a launch stub records under the e2e feature. Never a real
/// process: the instance table is what reports it alive.
pub const E2E_STUB_PID: u32 = 0xE2E0_0001;
#[cfg(not(feature = "e2e"))]
const CACHE_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChromeChannel {
  GoogleChrome,
  Chromium,
  ChromeForTesting,
}

impl ChromeChannel {
  pub fn display_name(self) -> &'static str {
    match self {
      ChromeChannel::GoogleChrome => "Google Chrome",
      ChromeChannel::Chromium => "Chromium",
      ChromeChannel::ChromeForTesting => "Google Chrome for Testing",
    }
  }

  #[cfg_attr(not(any(test, feature = "e2e")), allow(dead_code))]
  pub fn parse(value: &str) -> Option<Self> {
    match value.trim().to_ascii_lowercase().as_str() {
      "google-chrome" | "google_chrome" | "chrome" => Some(ChromeChannel::GoogleChrome),
      "chromium" => Some(ChromeChannel::Chromium),
      "chrome-for-testing" | "chrome_for_testing" | "cft" => Some(ChromeChannel::ChromeForTesting),
      _ => None,
    }
  }

  /// The channel's wire id (`google-chrome`, `chromium`, `chrome-for-testing`).
  pub fn id(self) -> &'static str {
    match self {
      ChromeChannel::GoogleChrome => "google-chrome",
      ChromeChannel::Chromium => "chromium",
      ChromeChannel::ChromeForTesting => "chrome-for-testing",
    }
  }

  /// Whether `--load-extension` still loads unpacked extensions on `major`.
  /// Brand Google Chrome from 137 ignores the switch; Chromium and Chrome for
  /// Testing keep it. Read by the Chrome launch path in W8.2.
  pub fn supports_load_extension(self, major: u32) -> bool {
    match self {
      ChromeChannel::GoogleChrome => major < 137,
      ChromeChannel::Chromium | ChromeChannel::ChromeForTesting => true,
    }
  }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LocalChromeError {
  pub code: String,
  pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LocalChromeStatus {
  pub available: bool,
  pub name: String,
  pub version: Option<String>,
  pub executable: Option<String>,
  pub channel: Option<ChromeChannel>,
  pub min_version: String,
  pub error: Option<LocalChromeError>,
  pub checked_at: u64,
}

/// What a launch needs from the detected browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedChrome {
  pub executable: PathBuf,
  pub version: String,
  pub channel: ChromeChannel,
}

struct Probe {
  executable: PathBuf,
  version: String,
  channel: ChromeChannel,
}

fn now_secs() -> u64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|d| d.as_secs())
    .unwrap_or(0)
}

fn not_installed(detail: &str) -> LocalChromeError {
  LocalChromeError {
    code: "LOCAL_CHROME_NOT_INSTALLED".to_string(),
    detail: detail.to_string(),
  }
}

// ---------------------------------------------------------------------------
// Pure parsing helpers (tested on every platform).
// ---------------------------------------------------------------------------

/// The major version number of a dotted version string.
pub fn major_version(version: &str) -> Option<u32> {
  let first = version.trim().split('.').next()?;
  if first.is_empty() || !first.chars().all(|c| c.is_ascii_digit()) {
    return None;
  }
  first.parse::<u32>().ok()
}

/// Whether `version` meets the minimum supported Chrome version.
pub fn version_is_supported(version: &str) -> bool {
  major_version(version).is_some_and(|major| major >= MIN_CHROME_MAJOR)
}

/// Chrome's installed layout puts the executable in
/// `...\Application\<version>\chrome.exe`; the folder name is the version.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn version_from_parent_dir(path: &Path) -> Option<String> {
  let name = path.parent()?.file_name()?.to_string_lossy().to_string();
  let parts: Vec<&str> = name.split('.').collect();
  if parts.len() < 3
    || !parts
      .iter()
      .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
  {
    return None;
  }
  Some(name)
}

/// The channel a path points at, when its text names one.
pub fn channel_from_path(path: &Path) -> Option<ChromeChannel> {
  let text = path.to_string_lossy().to_lowercase();
  if text.contains("chrome for testing") || text.contains("chrome-for-testing") {
    Some(ChromeChannel::ChromeForTesting)
  } else if text.contains("chromium") {
    Some(ChromeChannel::Chromium)
  } else if text.contains("chrome") {
    Some(ChromeChannel::GoogleChrome)
  } else {
    None
  }
}

/// `Google Chrome 142.0.7444.60`, `Chromium 120.0.6099.109` and
/// `Google Chrome for Testing 142.0.7444.60` from `<exe> --version`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_version_output(output: &str) -> Option<String> {
  output.split_whitespace().find_map(|token| {
    let trimmed = token.trim_end_matches(',');
    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.len() >= 3
      && parts
        .iter()
        .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
    {
      Some(trimmed.to_string())
    } else {
      None
    }
  })
}

/// The channel named by `<exe> --version`, if any.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn channel_from_version_output(output: &str) -> Option<ChromeChannel> {
  let lower = output.to_lowercase();
  if lower.contains("chrome for testing") {
    Some(ChromeChannel::ChromeForTesting)
  } else if lower.contains("chromium") {
    Some(ChromeChannel::Chromium)
  } else if lower.contains("google chrome") {
    Some(ChromeChannel::GoogleChrome)
  } else {
    None
  }
}

/// `CFBundleShortVersionString` from an XML `Info.plist`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn parse_plist_version(plist: &str) -> Option<String> {
  let key = plist.find("<key>CFBundleShortVersionString</key>")?;
  let after = &plist[key..];
  let start = after.find("<string>")? + "<string>".len();
  let end = after[start..].find("</string>")? + start;
  let version = after[start..end].trim();
  if version.is_empty() {
    None
  } else {
    Some(version.to_string())
  }
}

// ---------------------------------------------------------------------------
// Platform probes.
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
fn windows_file_version(path: &Path) -> Option<String> {
  use std::os::windows::ffi::OsStrExt;
  use windows::core::PCWSTR;
  use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
  };
  let wide: Vec<u16> = path
    .as_os_str()
    .encode_wide()
    .chain(std::iter::once(0))
    .collect();
  let root: Vec<u16> = "\\".encode_utf16().chain(std::iter::once(0)).collect();
  unsafe {
    let size = GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), None);
    if size == 0 {
      return None;
    }
    let mut buffer = vec![0u8; size as usize];
    GetFileVersionInfoW(
      PCWSTR(wide.as_ptr()),
      None,
      size,
      buffer.as_mut_ptr().cast(),
    )
    .ok()?;
    let mut info_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut len: u32 = 0;
    if !VerQueryValueW(
      buffer.as_ptr().cast(),
      PCWSTR(root.as_ptr()),
      &mut info_ptr,
      &mut len,
    )
    .as_bool()
    {
      return None;
    }
    if info_ptr.is_null() || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
      return None;
    }
    let info = &*(info_ptr as *const VS_FIXEDFILEINFO);
    if info.dwSignature != 0xFEEF04BD {
      return None;
    }
    Some(format!(
      "{}.{}.{}.{}",
      info.dwFileVersionMS >> 16,
      info.dwFileVersionMS & 0xFFFF,
      info.dwFileVersionLS >> 16,
      info.dwFileVersionLS & 0xFFFF
    ))
  }
}

#[cfg(target_os = "windows")]
fn probe_host() -> Result<Probe, LocalChromeError> {
  use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
  use winreg::RegKey;

  const APP_PATHS: &str = r"Software\Microsoft\Windows\CurrentVersion\App Paths";

  let mut candidates: Vec<(PathBuf, ChromeChannel)> = Vec::new();
  for (hive, name, channel) in [
    (HKEY_CURRENT_USER, "chrome.exe", ChromeChannel::GoogleChrome),
    (
      HKEY_LOCAL_MACHINE,
      "chrome.exe",
      ChromeChannel::GoogleChrome,
    ),
    (HKEY_CURRENT_USER, "chromium.exe", ChromeChannel::Chromium),
    (HKEY_LOCAL_MACHINE, "chromium.exe", ChromeChannel::Chromium),
  ] {
    if let Ok(key) = RegKey::predef(hive).open_subkey(format!(r"{APP_PATHS}\{name}")) {
      if let Ok(value) = key.get_value::<String, _>("") {
        let path = value.trim().trim_matches('"');
        if !path.is_empty() {
          candidates.push((PathBuf::from(path), channel));
        }
      }
    }
  }
  if let Ok(program_files) = std::env::var("ProgramFiles") {
    candidates.push((
      PathBuf::from(program_files).join(r"Google\Chrome\Application\chrome.exe"),
      ChromeChannel::GoogleChrome,
    ));
  }
  if let Ok(program_files_x86) = std::env::var("ProgramFiles(x86)") {
    candidates.push((
      PathBuf::from(program_files_x86).join(r"Google\Chrome\Application\chrome.exe"),
      ChromeChannel::GoogleChrome,
    ));
  }
  if let Ok(local) = std::env::var("LOCALAPPDATA") {
    candidates.push((
      PathBuf::from(&local).join(r"Google\Chrome\Application\chrome.exe"),
      ChromeChannel::GoogleChrome,
    ));
    candidates.push((
      PathBuf::from(&local).join(r"Chromium\Application\chrome.exe"),
      ChromeChannel::Chromium,
    ));
  }

  for (path, fallback_channel) in candidates {
    if !path.is_file() {
      continue;
    }
    let Some(version) = version_from_parent_dir(&path).or_else(|| windows_file_version(&path))
    else {
      continue;
    };
    let channel = channel_from_path(&path).unwrap_or(fallback_channel);
    return Ok(Probe {
      executable: path,
      version,
      channel,
    });
  }
  Err(not_installed(
    "Google Chrome was not found on this computer",
  ))
}

#[cfg(target_os = "macos")]
fn probe_host() -> Result<Probe, LocalChromeError> {
  let mut candidates: Vec<PathBuf> = vec![
    PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
    PathBuf::from("/Applications/Chromium.app/Contents/MacOS/Chromium"),
    PathBuf::from(
      "/Applications/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
    ),
  ];
  if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
    let apps = home.join("Applications");
    candidates.push(apps.join("Google Chrome.app/Contents/MacOS/Google Chrome"));
    candidates.push(apps.join("Chromium.app/Contents/MacOS/Chromium"));
    candidates
      .push(apps.join("Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"));
  }
  for executable in candidates {
    if !executable.is_file() {
      continue;
    }
    let Some(contents) = executable.parent().and_then(Path::parent) else {
      continue;
    };
    let plist = std::fs::read_to_string(contents.join("Info.plist")).unwrap_or_default();
    let Some(version) = parse_plist_version(&plist) else {
      continue;
    };
    let channel = channel_from_path(&executable).unwrap_or(ChromeChannel::GoogleChrome);
    return Ok(Probe {
      executable,
      version,
      channel,
    });
  }
  Err(not_installed(
    "Google Chrome was not found on this computer",
  ))
}

#[cfg(target_os = "linux")]
fn probe_host() -> Result<Probe, LocalChromeError> {
  let names: [(&str, ChromeChannel); 4] = [
    ("google-chrome", ChromeChannel::GoogleChrome),
    ("google-chrome-stable", ChromeChannel::GoogleChrome),
    ("chromium", ChromeChannel::Chromium),
    ("chromium-browser", ChromeChannel::Chromium),
  ];
  let path_var = std::env::var_os("PATH").unwrap_or_default();
  for dir in std::env::split_paths(&path_var) {
    for (name, fallback_channel) in names {
      let candidate = dir.join(name);
      if !candidate.is_file() {
        continue;
      }
      let output = std::process::Command::new(&candidate)
        .arg("--version")
        .output();
      let Ok(output) = output else {
        continue;
      };
      let text = format!(
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
      );
      let Some(version) = parse_version_output(&text) else {
        continue;
      };
      let channel = channel_from_version_output(&text)
        .or_else(|| channel_from_path(&candidate))
        .unwrap_or(fallback_channel);
      return Ok(Probe {
        executable: candidate,
        version,
        channel,
      });
    }
  }
  Err(not_installed(
    "Google Chrome was not found on this computer",
  ))
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn probe_host() -> Result<Probe, LocalChromeError> {
  Err(not_installed(
    "Google Chrome detection is not supported on this platform",
  ))
}

/// Test-only override, compiled in only with the `e2e` feature.
#[cfg(feature = "e2e")]
fn probe_e2e() -> Option<Result<Probe, LocalChromeError>> {
  let raw = std::env::var_os("DONUT_E2E_CHROME_PATH")?;
  let path = raw.to_string_lossy().trim().to_string();
  if path.is_empty() {
    return Some(Err(not_installed(
      "Google Chrome was not found on this computer",
    )));
  }
  let version = std::env::var("DONUT_E2E_CHROME_VERSION")
    .ok()
    .map(|v| v.trim().to_string())
    .filter(|v| !v.is_empty())
    .unwrap_or_else(|| "142.0.0.0".to_string());
  let channel = std::env::var("DONUT_E2E_CHROME_CHANNEL")
    .ok()
    .and_then(|v| ChromeChannel::parse(&v))
    .unwrap_or(ChromeChannel::GoogleChrome);
  Some(Ok(Probe {
    executable: PathBuf::from(path),
    version,
    channel,
  }))
}

#[cfg(not(feature = "e2e"))]
fn probe_e2e() -> Option<Result<Probe, LocalChromeError>> {
  None
}

fn probe_status() -> LocalChromeStatus {
  let checked_at = now_secs();
  let probe = probe_e2e().unwrap_or_else(probe_host);
  match probe {
    Ok(probe) => {
      let channel = probe.channel;
      let name = channel.display_name().to_string();
      let executable = Some(probe.executable.to_string_lossy().to_string());
      if version_is_supported(&probe.version) {
        LocalChromeStatus {
          available: true,
          name,
          version: Some(probe.version),
          executable,
          channel: Some(channel),
          min_version: MIN_CHROME_VERSION.to_string(),
          error: None,
          checked_at,
        }
      } else {
        LocalChromeStatus {
          available: false,
          name,
          version: Some(probe.version.clone()),
          executable,
          channel: Some(channel),
          min_version: MIN_CHROME_VERSION.to_string(),
          error: Some(LocalChromeError {
            code: "LOCAL_CHROME_UNSUPPORTED_VERSION".to_string(),
            detail: format!(
              "Google Chrome {} is older than the minimum supported version {MIN_CHROME_VERSION}",
              probe.version
            ),
          }),
          checked_at,
        }
      }
    }
    Err(error) => LocalChromeStatus {
      available: false,
      name: "Google Chrome".to_string(),
      version: None,
      executable: None,
      channel: None,
      min_version: MIN_CHROME_VERSION.to_string(),
      error: Some(error),
      checked_at,
    },
  }
}

#[cfg(not(feature = "e2e"))]
static CACHE: std::sync::OnceLock<RwLock<Option<(Instant, LocalChromeStatus)>>> =
  std::sync::OnceLock::new();

/// The Chrome on this computer. Cached for 60 seconds unless `force` is set.
pub fn detect(force: bool) -> LocalChromeStatus {
  #[cfg(feature = "e2e")]
  {
    let _ = force;
    probe_status()
  }
  #[cfg(not(feature = "e2e"))]
  {
    let cache = CACHE.get_or_init(|| RwLock::new(None));
    if !force {
      if let Ok(guard) = cache.read() {
        if let Some((at, status)) = guard.as_ref() {
          if at.elapsed() < CACHE_TTL {
            return status.clone();
          }
        }
      }
    }
    let status = probe_status();
    if let Ok(mut guard) = cache.write() {
      *guard = Some((Instant::now(), status.clone()));
    }
    status
  }
}

/// The structured error string for a status that is not available.
pub fn error_for_status(status: &LocalChromeStatus) -> String {
  match status.error.as_ref() {
    Some(error) if error.code == "LOCAL_CHROME_UNSUPPORTED_VERSION" => {
      crate::backend_error_with_params(
        "LOCAL_CHROME_UNSUPPORTED_VERSION",
        serde_json::json!({
          "version": status.version.clone().unwrap_or_default(),
          "min": MIN_CHROME_VERSION,
        }),
      )
    }
    Some(error) => {
      crate::backend_error_with_params(&error.code, serde_json::json!({ "detail": error.detail }))
    }
    None => crate::backend_error("LOCAL_CHROME_NOT_INSTALLED"),
  }
}

/// The executable a launch should start, after a fresh probe.
pub fn executable_for_launch() -> Result<ResolvedChrome, String> {
  let status = detect(true);
  if !status.available {
    return Err(error_for_status(&status));
  }
  let (Some(executable), Some(version)) = (
    status.executable.as_ref().map(PathBuf::from),
    status.version.clone(),
  ) else {
    return Err(error_for_status(&status));
  };
  Ok(ResolvedChrome {
    executable,
    version,
    channel: status.channel.unwrap_or(ChromeChannel::GoogleChrome),
  })
}

/// The version a new or updated Chrome profile records. Only an omitted,
/// empty, `latest`, `host` or the currently detected version is accepted: a
/// Chrome profile always runs the Chrome installed on this computer.
pub fn resolve_create_version(requested: &str) -> Result<String, String> {
  let status = detect(true);
  if !status.available {
    return Err(error_for_status(&status));
  }
  let detected = status.version.clone().unwrap_or_default();
  let requested = requested.trim();
  if requested.is_empty()
    || requested.eq_ignore_ascii_case("latest")
    || requested.eq_ignore_ascii_case("host")
    || requested == detected
  {
    Ok(detected)
  } else {
    Err(crate::engines::option_unsupported("version"))
  }
}

/// The status behind `get_local_chrome_status`.
#[tauri::command]
pub fn get_local_chrome_status(force: Option<bool>) -> LocalChromeStatus {
  detect(force.unwrap_or(false))
}

// ---------------------------------------------------------------------------
// Running instances and launch support (W8.2).
// ---------------------------------------------------------------------------

/// The Chrome process a profile is running here. Kept in memory and rebuilt
/// from the process table (matching `--user-data-dir=`) after an app restart.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChromeInstance {
  pub profile_id: String,
  pub pid: u32,
  pub port: u16,
  pub profile_path: String,
  pub executable: String,
  pub version: String,
  pub channel: ChromeChannel,
  pub started_at: u64,
}

static INSTANCES: LazyLock<RwLock<HashMap<String, ChromeInstance>>> =
  LazyLock::new(|| RwLock::new(HashMap::new()));

fn instances_read() -> std::sync::RwLockReadGuard<'static, HashMap<String, ChromeInstance>> {
  INSTANCES.read().unwrap_or_else(|e| e.into_inner())
}

fn instances_write() -> std::sync::RwLockWriteGuard<'static, HashMap<String, ChromeInstance>> {
  INSTANCES.write().unwrap_or_else(|e| e.into_inner())
}

/// Whether launches run the e2e stub (skip spawning a real process and waiting
/// for DevTools). Only the `e2e` feature build reads the variable.
pub fn launch_stub_enabled() -> bool {
  #[cfg(feature = "e2e")]
  {
    std::env::var("DONUT_E2E_CHROME_LAUNCH_STUB").is_ok_and(|value| value == "1")
  }
  #[cfg(not(feature = "e2e"))]
  {
    false
  }
}

pub fn register_instance(instance: ChromeInstance) {
  instances_write().insert(instance.profile_id.clone(), instance);
}

pub fn unregister_instance(profile_id: &str) -> Option<ChromeInstance> {
  instances_write().remove(profile_id)
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn active_instances() -> Vec<ChromeInstance> {
  instances_read().values().cloned().collect()
}

fn instance_alive(instance: &ChromeInstance) -> bool {
  if instance.pid == E2E_STUB_PID {
    return launch_stub_enabled();
  }
  instance.pid != 0 && crate::proxy_storage::is_process_running(instance.pid)
}

fn effective_profile_path(profile: &crate::profile::BrowserProfile) -> PathBuf {
  let profiles_dir = crate::profile::ProfileManager::instance().get_profiles_dir();
  crate::ephemeral_dirs::get_effective_profile_path(profile, &profiles_dir)
}

/// Scan the process table for the main Chrome process started on `profile_path`.
/// Only the exact `--user-data-dir=<path>` flag matches, and child processes
/// (`--type=`) are skipped; Wayfern processes are never adopted as Chrome.
pub fn find_process_by_profile_path(profile_path: &Path) -> Option<(u32, Option<u16>)> {
  use sysinfo::{ProcessRefreshKind, RefreshKind, UpdateKind};

  let system = crate::proxy_storage::process_table(
    RefreshKind::nothing().with_processes(
      ProcessRefreshKind::nothing()
        .with_cmd(UpdateKind::OnlyIfNotSet)
        .without_tasks(),
    ),
  );
  let target = profile_path
    .canonicalize()
    .unwrap_or_else(|_| profile_path.to_path_buf());

  for (pid, process) in system.processes() {
    let cmd = process.cmd();
    if cmd.is_empty() {
      continue;
    }
    let exe_name = process.name().to_string_lossy().to_lowercase();
    if exe_name.contains("wayfern")
      || !(exe_name.contains("chrome") || exe_name.contains("chromium"))
    {
      continue;
    }
    if cmd
      .iter()
      .any(|arg| arg.to_str().is_some_and(|s| s.starts_with("--type=")))
    {
      continue;
    }
    let mut matched = false;
    let mut port: Option<u16> = None;
    for arg in cmd.iter() {
      let Some(arg_str) = arg.to_str() else {
        continue;
      };
      if let Some(dir_val) = arg_str.strip_prefix("--user-data-dir=") {
        let cmd_path = Path::new(dir_val)
          .canonicalize()
          .unwrap_or_else(|_| PathBuf::from(dir_val));
        if cmd_path == target {
          matched = true;
        }
      }
      if let Some(port_val) = arg_str.strip_prefix("--remote-debugging-port=") {
        port = port_val.parse().ok();
      }
    }
    if matched {
      return Some((pid.as_u32(), port));
    }
  }
  None
}

/// The running Chrome instance of a profile, if any. Checks the in-memory
/// table first, then adopts a live process from the process table (the app
/// restarted while Chrome kept running). A dead table entry is removed.
pub fn find_running_for_profile(
  profile: &crate::profile::BrowserProfile,
) -> Option<ChromeInstance> {
  let profile_id = profile.id.to_string();
  if let Some(instance) = instances_read().get(&profile_id).cloned() {
    if instance_alive(&instance) {
      return Some(instance);
    }
    instances_write().remove(&profile_id);
    log::info!("Chrome exited profile={} pid={}", profile_id, instance.pid);
  }

  let path = effective_profile_path(profile);
  let (pid, port) = find_process_by_profile_path(&path)?;
  let status = detect(false);
  let instance = ChromeInstance {
    profile_id,
    pid,
    port: port.unwrap_or(0),
    profile_path: path.to_string_lossy().to_string(),
    executable: status.executable.clone().unwrap_or_default(),
    version: status.version.clone().unwrap_or_default(),
    channel: status.channel.unwrap_or(ChromeChannel::GoogleChrome),
    started_at: now_secs(),
  };
  log::info!(
    "Chrome instance adopted from a running process profile={} pid={pid} cdp_port={port:?}",
    profile.id
  );
  register_instance(instance.clone());
  Some(instance)
}

/// The DevTools port of a profile's running Chrome, when it has one.
pub fn cdp_port_for_profile(profile: &crate::profile::BrowserProfile) -> Option<u16> {
  find_running_for_profile(profile)
    .map(|instance| instance.port)
    .filter(|port| *port != 0)
}

/// The structured error for a launch that could not start Chrome.
pub fn launch_failed(detail: impl std::fmt::Display) -> String {
  crate::backend_error_with_params(
    "LOCAL_CHROME_LAUNCH_FAILED",
    serde_json::json!({ "detail": detail.to_string() }),
  )
}

/// The PAC data URL that sends every request to the local proxy worker, the
/// same directive Wayfern gets: SOCKS5 carries TCP and WebRTC UDP, no QUIC.
///
/// The script is percent-encoded: brand Chrome 121 was measured to ignore a
/// raw `data:` PAC (the same script unencoded in `file://` or `--proxy-server`
/// form was not routed through it), while the encoded data URL was honoured.
pub fn proxy_pac_url(proxy_url: &str) -> String {
  let (pac_directive, host_port) = if let Some(rest) = proxy_url.strip_prefix("socks5://") {
    ("SOCKS5", rest)
  } else {
    (
      "PROXY",
      proxy_url
        .trim_start_matches("http://")
        .trim_start_matches("https://"),
    )
  };
  let script =
    format!("function FindProxyForURL(url,host){{return \"{pac_directive} {host_port}\";}}");
  format!(
    "data:application/x-ns-proxy-autoconfig,{}",
    urlencoding::encode(&script)
  )
}

/// The command line for a Chrome launch. Pages come last, as Chrome reads
/// positional URLs in order; no Wayfern switch ever appears here.
#[allow(clippy::too_many_arguments)]
pub fn launch_args(
  port: u16,
  profile_path: &str,
  headless: bool,
  window: Option<(u32, u32, i32, i32)>,
  ephemeral: bool,
  extension_paths: &[String],
  proxy_url: Option<&str>,
  restore_session: bool,
  pages: &[&str],
) -> Vec<String> {
  let mut args = vec![
    format!("--remote-debugging-port={port}"),
    format!("--user-data-dir={profile_path}"),
    "--no-first-run".to_string(),
    "--no-default-browser-check".to_string(),
  ];
  if headless {
    args.push("--headless=new".to_string());
  } else if let Some((width, height, x, y)) = window {
    args.push(format!("--window-size={width},{height}"));
    args.push(format!("--window-position={x},{y}"));
  }
  #[cfg(target_os = "linux")]
  {
    args.push("--no-sandbox".to_string());
    args.push("--disable-dev-shm-usage".to_string());
  }
  if ephemeral {
    args.push("--disk-cache-size=1".to_string());
  }
  if !extension_paths.is_empty() {
    args.push(format!("--load-extension={}", extension_paths.join(",")));
  }
  if let Some(proxy_url) = proxy_url {
    args.push(format!("--proxy-pac-url={}", proxy_pac_url(proxy_url)));
  }
  if restore_session {
    args.push("--restore-last-session".to_string());
  }
  args.extend(pages.iter().map(|page| page.to_string()));
  args
}

/// Wait until the freshly spawned Chrome answers DevTools on `port`, failing
/// early if the process exits first.
pub async fn wait_for_cdp_ready(
  port: u16,
  child: &mut tokio::process::Child,
  limit: Duration,
) -> Result<(), String> {
  let client = reqwest::Client::builder()
    .no_proxy()
    .timeout(Duration::from_secs(2))
    .build()
    .map_err(|e| format!("CDP client build failed: {e}"))?;
  let url = format!("http://127.0.0.1:{port}/json/version");
  let deadline = std::time::Instant::now() + limit;
  let mut last_error = String::from("no attempts completed");
  while std::time::Instant::now() < deadline {
    if let Ok(Some(status)) = child.try_wait() {
      return Err(format!(
        "Chrome exited before DevTools was ready ({status})"
      ));
    }
    match client.get(&url).send().await {
      Ok(response) if response.status().is_success() => return Ok(()),
      Ok(response) => last_error = format!("HTTP {} from {url}", response.status()),
      Err(e) => last_error = format!("request failed: {e}"),
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
  Err(format!(
    "DevTools did not answer on port {port} within {}s: {last_error}",
    limit.as_secs()
  ))
}

/// Kill a Chrome process and its children. Returns whether it is gone.
pub async fn kill_process_tree(pid: u32, profile_path: &str) -> bool {
  let _ = profile_path;
  if pid == 0 || pid == E2E_STUB_PID {
    return true;
  }
  #[cfg(target_os = "windows")]
  {
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let _ = tokio::process::Command::new("taskkill")
      .args(["/PID", &pid.to_string(), "/T", "/F"])
      .creation_flags(CREATE_NO_WINDOW)
      .output()
      .await;
  }
  #[cfg(target_os = "macos")]
  {
    if let Err(e) =
      crate::platform_browser::macos::kill_browser_process_impl(pid, Some(profile_path)).await
    {
      log::warn!("Chrome process tree kill failed pid={pid} err=\"{e}\"");
    }
  }
  #[cfg(target_os = "linux")]
  {
    if let Err(e) =
      crate::platform_browser::linux::kill_browser_process_impl(pid, Some(profile_path)).await
    {
      log::warn!("Chrome process tree kill failed pid={pid} err=\"{e}\"");
    }
  }
  let deadline = std::time::Instant::now() + Duration::from_secs(5);
  while std::time::Instant::now() < deadline {
    if !crate::proxy_storage::is_process_running(pid) {
      return true;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
  !crate::proxy_storage::is_process_running(pid)
}

/// Stop a running Chrome: ask it to close over CDP so it commits its session
/// and cookie jar, then kill the process tree. Returns whether it is gone.
pub async fn stop_instance(instance: &ChromeInstance) -> bool {
  if instance.pid == E2E_STUB_PID {
    return launch_stub_enabled();
  }
  if instance.pid == 0 || !crate::proxy_storage::is_process_running(instance.pid) {
    return true;
  }
  let port = (instance.port != 0).then_some(instance.port);
  let outcome = crate::wayfern_manager::WayfernManager::instance()
    .stop_browser_process(instance.pid, port)
    .await;
  if outcome != crate::wayfern_manager::StopOutcome::StillRunning
    && !crate::proxy_storage::is_process_running(instance.pid)
  {
    return true;
  }
  log::warn!(
    "Chrome still running after graceful stop, killing process tree profile={} pid={}",
    instance.profile_id,
    instance.pid
  );
  kill_process_tree(instance.pid, &instance.profile_path).await
}

/// Open `url` in a new tab of the Chrome listening on `port`. Uses the CDP
/// HTTP `/json/new` endpoint first, falling back to `Target.createTarget` over
/// the browser socket.
pub async fn open_url_in_tab(port: u16, url: &str) -> Result<(), String> {
  let client = reqwest::Client::builder()
    .no_proxy()
    .timeout(Duration::from_secs(5))
    .build()
    .map_err(|e| format!("CDP client build failed: {e}"))?;
  let new_tab_url = format!(
    "http://127.0.0.1:{port}/json/new?{}",
    urlencoding::encode(url)
  );
  match client.put(&new_tab_url).send().await {
    Ok(response) if response.status().is_success() => return Ok(()),
    Ok(response) => log::debug!(
      "CDP /json/new refused, falling back to Target.createTarget cdp_port={port} status={}",
      response.status()
    ),
    Err(e) => log::debug!(
      "CDP /json/new failed, falling back to Target.createTarget cdp_port={port} err=\"{e}\""
    ),
  }
  create_target_over_ws(port, url).await
}

async fn create_target_over_ws(port: u16, url: &str) -> Result<(), String> {
  use futures_util::sink::SinkExt;
  use futures_util::stream::StreamExt;
  use tokio_tungstenite::tungstenite::Message;

  let client = reqwest::Client::builder()
    .no_proxy()
    .timeout(Duration::from_secs(5))
    .build()
    .map_err(|e| format!("CDP client build failed: {e}"))?;
  let version: serde_json::Value = client
    .get(format!("http://127.0.0.1:{port}/json/version"))
    .send()
    .await
    .map_err(|e| format!("Failed to open new tab: {e}"))?
    .json()
    .await
    .map_err(|e| format!("Failed to read DevTools version: {e}"))?;
  let ws_url = version
    .get("webSocketDebuggerUrl")
    .and_then(|v| v.as_str())
    .ok_or("the browser reported no webSocketDebuggerUrl")?
    .to_string();
  let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url)
    .await
    .map_err(|e| format!("Failed to connect to the browser socket: {e}"))?;
  let request = serde_json::json!({
    "id": 1,
    "method": "Target.createTarget",
    "params": { "url": url },
  });
  ws.send(Message::Text(request.to_string().into()))
    .await
    .map_err(|e| format!("Failed to open new tab: {e}"))?;
  let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
  loop {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if remaining.is_zero() {
      return Err("Target.createTarget got no answer".into());
    }
    match tokio::time::timeout(remaining, ws.next()).await {
      Ok(Some(Ok(Message::Text(text)))) => {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(text.as_str()) else {
          continue;
        };
        if value.get("id").and_then(|id| id.as_u64()) != Some(1) {
          continue;
        }
        if let Some(error) = value.get("error") {
          return Err(format!("CDP /json/new returned {error}"));
        }
        return Ok(());
      }
      Ok(Some(Ok(_))) => continue,
      Ok(Some(Err(e))) => return Err(format!("Failed to open new tab: {e}")),
      Ok(None) => return Err("Failed to open new tab: browser socket closed".into()),
      Err(_) => return Err("Target.createTarget got no answer".into()),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn version_output_is_read_from_the_browsers_own_text() {
    assert_eq!(
      parse_version_output("Google Chrome 142.0.7444.60 \n"),
      Some("142.0.7444.60".to_string())
    );
    assert_eq!(
      parse_version_output("Chromium 120.0.6099.109"),
      Some("120.0.6099.109".to_string())
    );
    assert_eq!(parse_version_output("not a version"), None);
    assert_eq!(parse_version_output(""), None);
    assert_eq!(
      channel_from_version_output("Google Chrome 142.0.7444.60"),
      Some(ChromeChannel::GoogleChrome)
    );
    assert_eq!(
      channel_from_version_output("Chromium 120.0.6099.109"),
      Some(ChromeChannel::Chromium)
    );
    assert_eq!(
      channel_from_version_output("Google Chrome for Testing 142.0.7444.60"),
      Some(ChromeChannel::ChromeForTesting)
    );
  }

  #[test]
  fn the_parent_folder_names_the_installed_version() {
    assert_eq!(
      version_from_parent_dir(Path::new(
        r"C:\Program Files\Google\Chrome\Application\142.0.7444.60\chrome.exe"
      )),
      Some("142.0.7444.60".to_string())
    );
    assert_eq!(
      version_from_parent_dir(Path::new(
        r"C:\Program Files\Google\Chrome\Application\chrome.exe"
      )),
      None
    );
  }

  #[test]
  fn channels_are_recognised_from_paths_and_ids() {
    assert_eq!(
      channel_from_path(Path::new(
        r"C:\Users\me\AppData\Local\Chromium\Application\chrome.exe"
      )),
      Some(ChromeChannel::Chromium)
    );
    assert_eq!(
      channel_from_path(Path::new(r"C:\chrome-for-testing\chrome-win64\chrome.exe")),
      Some(ChromeChannel::ChromeForTesting)
    );
    assert_eq!(
      channel_from_path(Path::new(
        r"C:\Program Files\Google\Chrome\Application\chrome.exe"
      )),
      Some(ChromeChannel::GoogleChrome)
    );
    assert_eq!(
      ChromeChannel::parse("google-chrome"),
      Some(ChromeChannel::GoogleChrome)
    );
    assert_eq!(
      ChromeChannel::parse("chromium"),
      Some(ChromeChannel::Chromium)
    );
    assert_eq!(
      ChromeChannel::parse("chrome-for-testing"),
      Some(ChromeChannel::ChromeForTesting)
    );
    assert_eq!(ChromeChannel::parse("firefox"), None);
  }

  #[test]
  fn the_macos_plist_version_is_read() {
    let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleShortVersionString</key>
<string>142.0.7444.60</string>
<key>CFBundleVersion</key>
<string>7444.60</string>
</dict></plist>"#;
    assert_eq!(
      parse_plist_version(plist),
      Some("142.0.7444.60".to_string())
    );
    assert_eq!(parse_plist_version("<plist></plist>"), None);
  }

  #[test]
  fn channels_serialize_as_their_wire_ids() {
    assert_eq!(
      serde_json::to_value(ChromeChannel::GoogleChrome).unwrap(),
      serde_json::json!("google-chrome")
    );
    assert_eq!(
      serde_json::to_value(ChromeChannel::Chromium).unwrap(),
      serde_json::json!("chromium")
    );
    assert_eq!(
      serde_json::to_value(ChromeChannel::ChromeForTesting).unwrap(),
      serde_json::json!("chrome-for-testing")
    );
  }

  #[test]
  fn the_minimum_version_is_112() {
    assert_eq!(major_version("142.0.7444.60"), Some(142));
    assert_eq!(major_version("not-a-version"), None);
    assert!(!version_is_supported("111.0.5563.110"));
    assert!(version_is_supported("112.0.5615.49"));
    assert!(version_is_supported("142.0.7444.60"));
  }

  #[test]
  fn brand_chrome_137_drops_load_extension_but_chromium_keeps_it() {
    assert!(ChromeChannel::GoogleChrome.supports_load_extension(136));
    assert!(!ChromeChannel::GoogleChrome.supports_load_extension(137));
    assert!(ChromeChannel::Chromium.supports_load_extension(137));
    assert!(ChromeChannel::ChromeForTesting.supports_load_extension(150));
  }

  #[test]
  fn status_reports_not_installed_and_unsupported_versions_with_codes() {
    let not_found = LocalChromeStatus {
      available: false,
      name: "Google Chrome".to_string(),
      version: None,
      executable: None,
      channel: None,
      min_version: MIN_CHROME_VERSION.to_string(),
      error: Some(not_installed("Google Chrome was not found")),
      checked_at: 0,
    };
    let value: serde_json::Value = serde_json::from_str(&error_for_status(&not_found)).unwrap();
    assert_eq!(value["code"], "LOCAL_CHROME_NOT_INSTALLED");
    let wire = serde_json::to_value(&not_found).unwrap();
    assert_eq!(wire["available"], false);
    assert_eq!(wire["minVersion"], "112");
    assert_eq!(wire["error"]["code"], "LOCAL_CHROME_NOT_INSTALLED");

    let old = LocalChromeStatus {
      available: false,
      name: "Google Chrome".to_string(),
      version: Some("111.0.5563.110".to_string()),
      executable: Some("/usr/bin/google-chrome".to_string()),
      channel: Some(ChromeChannel::GoogleChrome),
      min_version: MIN_CHROME_VERSION.to_string(),
      error: Some(LocalChromeError {
        code: "LOCAL_CHROME_UNSUPPORTED_VERSION".to_string(),
        detail: "too old".to_string(),
      }),
      checked_at: 0,
    };
    let value: serde_json::Value = serde_json::from_str(&error_for_status(&old)).unwrap();
    assert_eq!(value["code"], "LOCAL_CHROME_UNSUPPORTED_VERSION");
    assert_eq!(value["params"]["version"], "111.0.5563.110");
    assert_eq!(value["params"]["min"], "112");
  }

  #[cfg(feature = "e2e")]
  #[test]
  fn the_e2e_seam_presents_an_installed_or_missing_chrome() {
    let key = "DONUT_E2E_CHROME_PATH";
    // SAFETY: this test is the only one reading the variable at a time.
    unsafe { std::env::set_var(key, "") };
    let missing = detect(true);
    assert!(!missing.available);
    assert_eq!(
      missing.error.as_ref().map(|e| e.code.as_str()),
      Some("LOCAL_CHROME_NOT_INSTALLED")
    );
    unsafe { std::env::set_var(key, "/opt/e2e/chrome") };
    let found = detect(true);
    assert!(found.available);
    assert_eq!(found.version.as_deref(), Some("142.0.0.0"));
    assert_eq!(found.channel, Some(ChromeChannel::GoogleChrome));
    assert_eq!(found.executable.as_deref(), Some("/opt/e2e/chrome"));
    unsafe { std::env::remove_var(key) };
  }

  #[test]
  fn launch_args_carry_the_chrome_switches_and_nothing_wayfern() {
    let extensions = vec!["/tmp/ext-a".to_string(), "/tmp/ext-b".to_string()];
    let args = launch_args(
      9222,
      "/tmp/profile",
      false,
      Some((1280, 900, 10, 20)),
      true,
      &extensions,
      Some("socks5://127.0.0.1:4567"),
      false,
      &["https://example.com"],
    );
    assert!(args.contains(&"--remote-debugging-port=9222".to_string()));
    assert!(args.contains(&"--user-data-dir=/tmp/profile".to_string()));
    assert!(args.contains(&"--no-first-run".to_string()));
    assert!(args.contains(&"--no-default-browser-check".to_string()));
    assert!(args.contains(&"--window-size=1280,900".to_string()));
    assert!(args.contains(&"--window-position=10,20".to_string()));
    assert!(args.contains(&"--disk-cache-size=1".to_string()));
    assert!(args.contains(&"--load-extension=/tmp/ext-a,/tmp/ext-b".to_string()));
    assert!(args
      .iter()
      .any(|a| a.starts_with("--proxy-pac-url=data:application/x-ns-proxy-autoconfig,")));
    assert!(!args.iter().any(|a| a.starts_with("--headless")));
    assert!(!args.iter().any(|a| a.starts_with("--wayfern")));
    assert_eq!(args.last().map(String::as_str), Some("https://example.com"));
  }

  #[test]
  fn headless_and_restore_switches_replace_the_window() {
    let args = launch_args(
      9222,
      "/p",
      true,
      Some((800, 600, 0, 0)),
      false,
      &[],
      None,
      true,
      &[],
    );
    assert!(args.contains(&"--headless=new".to_string()));
    assert!(!args.iter().any(|a| a.starts_with("--window-size")));
    assert!(args.contains(&"--restore-last-session".to_string()));
    assert!(!args.iter().any(|a| a.starts_with("--proxy")));
  }

  #[test]
  fn the_pac_url_points_at_the_local_worker() {
    let socks = proxy_pac_url("socks5://127.0.0.1:4567");
    assert!(socks.starts_with("data:application/x-ns-proxy-autoconfig,"));
    assert!(!socks.contains(' ') && !socks.contains('"'));
    assert_eq!(
      urlencoding::decode(socks.split_once(',').unwrap().1).unwrap(),
      "function FindProxyForURL(url,host){return \"SOCKS5 127.0.0.1:4567\";}"
    );
    let http = proxy_pac_url("http://127.0.0.1:8080");
    assert!(urlencoding::decode(http.split_once(',').unwrap().1)
      .unwrap()
      .contains("return \"PROXY 127.0.0.1:8080\";"));
  }

  #[test]
  fn instances_are_tracked_by_profile_id() {
    let id = format!("chrome-test-{}", uuid::Uuid::new_v4());
    let instance = ChromeInstance {
      profile_id: id.clone(),
      pid: 4242,
      port: 9333,
      profile_path: "/tmp/p".into(),
      executable: "/usr/bin/google-chrome".into(),
      version: "142.0.0.0".into(),
      channel: ChromeChannel::GoogleChrome,
      started_at: 1,
    };
    register_instance(instance.clone());
    assert!(active_instances().iter().any(|i| i.profile_id == id));
    assert_eq!(unregister_instance(&id), Some(instance));
    assert_eq!(unregister_instance(&id), None);
  }

  #[test]
  fn a_wayfern_process_is_never_adopted_as_chrome() {
    // find_process_by_profile_path filters on the executable name; a Wayfern
    // binary sharing the data dir must not be mistaken for the host Chrome.
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(find_process_by_profile_path(dir.path()), None);
  }
}
