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
use std::path::{Path, PathBuf};
#[cfg(not(feature = "e2e"))]
use std::sync::RwLock;
#[cfg(not(feature = "e2e"))]
use std::time::{Duration, Instant};
use std::time::{SystemTime, UNIX_EPOCH};

/// The oldest Chrome major version with `--headless=new`.
pub const MIN_CHROME_MAJOR: u32 = 112;
/// The minimum version as shown in status and errors.
pub const MIN_CHROME_VERSION: &str = "112";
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

  pub fn parse(value: &str) -> Option<Self> {
    match value.trim().to_ascii_lowercase().as_str() {
      "google-chrome" | "google_chrome" | "chrome" => Some(ChromeChannel::GoogleChrome),
      "chromium" => Some(ChromeChannel::Chromium),
      "chrome-for-testing" | "chrome_for_testing" | "cft" => Some(ChromeChannel::ChromeForTesting),
      _ => None,
    }
  }

  /// Whether `--load-extension` still loads unpacked extensions on `major`.
  /// Brand Google Chrome from 137 ignores the switch; Chromium and Chrome for
  /// Testing keep it. Read by the Chrome launch path in W8.2.
  #[allow(dead_code)]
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
}
