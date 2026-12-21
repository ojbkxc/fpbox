//! Browser engine registry: one declaration per engine, shared by profile
//! validation, REST, MCP and the engine picker.
//!
//! `wayfern` is the bundled anti-detect Chromium whose fingerprint and cross-OS
//! abilities stay exactly as they were. `chrome` is the Google Chrome already
//! installed on this computer: it runs that binary unchanged with its own
//! profile directory, so it keeps Chrome's real fingerprint and offers no
//! spoofing, cross-OS or Wayfern-only features. Every capability is declared
//! explicitly here; callers ask `supports` / `require` instead of comparing the
//! browser string.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineSource {
  /// Shipped or downloaded by fpbox (Wayfern).
  Bundled,
  /// The browser installed on this computer (Google Chrome).
  Host,
}

/// A backend capability an engine may or may not offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
  Profile,
  IsolationDir,
  ProxyWorker,
  DnsBlocklist,
  Cdp,
  LocalRest,
  McpCdpTools,
  Agent,
  SyncMetadata,
  SyncBrowserFiles,
  TeamLock,
  Ephemeral,
  PasswordProtect,
  ClearOnClose,
  Headless,
  Extensions,
  Cookies,
  CookieBotLocal,
  RemoteSession,
  Fingerprint,
  CrossOs,
  LaunchArgs,
  ScreenSampler,
  SiteStorage,
  Templates,
  ImportEngine,
}

impl Feature {
  /// Every feature, for the Wayfern regression test and spec declarations.
  pub const ALL: &'static [Feature] = &[
    Feature::Profile,
    Feature::IsolationDir,
    Feature::ProxyWorker,
    Feature::DnsBlocklist,
    Feature::Cdp,
    Feature::LocalRest,
    Feature::McpCdpTools,
    Feature::Agent,
    Feature::SyncMetadata,
    Feature::SyncBrowserFiles,
    Feature::TeamLock,
    Feature::Ephemeral,
    Feature::PasswordProtect,
    Feature::ClearOnClose,
    Feature::Headless,
    Feature::Extensions,
    Feature::Cookies,
    Feature::CookieBotLocal,
    Feature::RemoteSession,
    Feature::Fingerprint,
    Feature::CrossOs,
    Feature::LaunchArgs,
    Feature::ScreenSampler,
    Feature::SiteStorage,
    Feature::Templates,
    Feature::ImportEngine,
  ];

  /// The name that appears in `ENGINE_FEATURE_UNSUPPORTED` params and the
  /// engine picker's capability matrix.
  pub fn id(self) -> &'static str {
    match self {
      Feature::Profile => "profile",
      Feature::IsolationDir => "isolation",
      Feature::ProxyWorker => "proxy",
      Feature::DnsBlocklist => "dns",
      Feature::Cdp => "cdp",
      Feature::LocalRest => "localRest",
      Feature::McpCdpTools => "mcpCdpTools",
      Feature::Agent => "agent",
      Feature::SyncMetadata => "sync",
      Feature::SyncBrowserFiles => "syncBrowserFiles",
      Feature::TeamLock => "teamLock",
      Feature::Ephemeral => "ephemeral",
      Feature::PasswordProtect => "passwordProtect",
      Feature::ClearOnClose => "clearOnClose",
      Feature::Headless => "headless",
      Feature::Extensions => "extensions",
      Feature::Cookies => "cookies",
      Feature::CookieBotLocal => "cookieBot",
      Feature::RemoteSession => "remote",
      Feature::Fingerprint => "fingerprint",
      Feature::CrossOs => "crossOs",
      Feature::LaunchArgs => "launchArgs",
      Feature::ScreenSampler => "screenSampler",
      Feature::SiteStorage => "siteStorage",
      Feature::Templates => "templates",
      Feature::ImportEngine => "import",
    }
  }
}

/// One entry of an engine's capability matrix: available, or why not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityStatus {
  pub ok: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub reason_key: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub error_code: Option<String>,
}

impl CapabilityStatus {
  pub fn ok() -> Self {
    Self {
      ok: true,
      reason_key: None,
      error_code: None,
    }
  }

  pub fn unsupported(reason_key: &str, error_code: &str) -> Self {
    Self {
      ok: false,
      reason_key: Some(reason_key.to_string()),
      error_code: Some(error_code.to_string()),
    }
  }
}

/// The capability matrix the engine picker and profile views read. Every
/// field is declared: a capability is never assumed available by omission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineCapabilities {
  pub fingerprint: CapabilityStatus,
  pub fingerprint_edit: CapabilityStatus,
  pub cross_os: CapabilityStatus,
  pub launch_args: CapabilityStatus,
  pub screen_sampler: CapabilityStatus,
  pub cookie_manage: CapabilityStatus,
  pub cookie_copy: CapabilityStatus,
  pub cookie_bot: CapabilityStatus,
  pub agent: CapabilityStatus,
  pub remote_session: CapabilityStatus,
  pub remote_fleet: CapabilityStatus,
  pub sync_follower: CapabilityStatus,
  pub network_requests: CapabilityStatus,
  pub debug_endpoint: CapabilityStatus,
  pub sync: CapabilityStatus,
  pub portable: CapabilityStatus,
  pub clone: CapabilityStatus,
  pub pre_launch_gate: CapabilityStatus,
}

pub fn wayfern_capabilities() -> EngineCapabilities {
  EngineCapabilities {
    fingerprint: CapabilityStatus::ok(),
    fingerprint_edit: CapabilityStatus::ok(),
    cross_os: CapabilityStatus::ok(),
    launch_args: CapabilityStatus::ok(),
    screen_sampler: CapabilityStatus::ok(),
    cookie_manage: CapabilityStatus::ok(),
    cookie_copy: CapabilityStatus::ok(),
    cookie_bot: CapabilityStatus::ok(),
    agent: CapabilityStatus::ok(),
    remote_session: CapabilityStatus::ok(),
    remote_fleet: CapabilityStatus::ok(),
    sync_follower: CapabilityStatus::ok(),
    network_requests: CapabilityStatus::ok(),
    debug_endpoint: CapabilityStatus::ok(),
    sync: CapabilityStatus::ok(),
    portable: CapabilityStatus::ok(),
    clone: CapabilityStatus::ok(),
    pre_launch_gate: CapabilityStatus::ok(),
  }
}

/// Chrome runs the real installed browser: no fingerprint editing, no
/// cross-OS, no Wayfern-only cookies/cookie bot/remote. Everything that works
/// over CDP, proxies, sync metadata, portable archives and cloning stays on.
pub fn chrome_capabilities() -> EngineCapabilities {
  EngineCapabilities {
    fingerprint: CapabilityStatus::unsupported(
      "engines.chrome.realFingerprint",
      "ENGINE_FEATURE_UNSUPPORTED",
    ),
    fingerprint_edit: CapabilityStatus::unsupported(
      "engines.chrome.realFingerprint",
      "ENGINE_FEATURE_UNSUPPORTED",
    ),
    cross_os: CapabilityStatus::unsupported(
      "engines.chrome.noCrossOs",
      "ENGINE_FEATURE_UNSUPPORTED",
    ),
    launch_args: CapabilityStatus::unsupported(
      "engines.chrome.realFingerprint",
      "ENGINE_FEATURE_UNSUPPORTED",
    ),
    screen_sampler: CapabilityStatus::unsupported(
      "engines.chrome.realFingerprint",
      "ENGINE_FEATURE_UNSUPPORTED",
    ),
    cookie_manage: CapabilityStatus::unsupported(
      "engines.chrome.cookieUnsupported",
      "ENGINE_FEATURE_UNSUPPORTED",
    ),
    cookie_copy: CapabilityStatus::unsupported(
      "engines.chrome.cookieUnsupported",
      "ENGINE_FEATURE_UNSUPPORTED",
    ),
    cookie_bot: CapabilityStatus::unsupported(
      "cookieBot.requiresWayfern",
      "COOKIE_BOT_LOCAL_REQUIRES_WAYFERN",
    ),
    agent: CapabilityStatus::ok(),
    remote_session: CapabilityStatus::unsupported(
      "engines.chrome.remoteUnsupported",
      "ENGINE_FEATURE_UNSUPPORTED",
    ),
    remote_fleet: CapabilityStatus::unsupported(
      "engines.chrome.remoteUnsupported",
      "ENGINE_FEATURE_UNSUPPORTED",
    ),
    sync_follower: CapabilityStatus::ok(),
    network_requests: CapabilityStatus::ok(),
    debug_endpoint: CapabilityStatus::ok(),
    sync: CapabilityStatus::ok(),
    portable: CapabilityStatus::ok(),
    clone: CapabilityStatus::ok(),
    pre_launch_gate: CapabilityStatus::ok(),
  }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EngineError {
  pub code: String,
  pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EngineDescriptor {
  pub id: String,
  pub source: EngineSource,
  pub display_name: String,
  pub version: Option<String>,
  pub executable: Option<String>,
  pub available: bool,
  pub error: Option<EngineError>,
  pub capabilities: EngineCapabilities,
}

/// One engine's declaration.
#[derive(Debug)]
pub struct EngineSpec {
  pub id: &'static str,
  pub display_name: &'static str,
  pub source: EngineSource,
  pub requires_download: bool,
  pub features: &'static [Feature],
  pub capabilities: fn() -> EngineCapabilities,
}

const WAYFERN_FEATURES: &[Feature] = Feature::ALL;
const CHROME_FEATURES: &[Feature] = &[
  Feature::Profile,
  Feature::IsolationDir,
  Feature::ProxyWorker,
  Feature::DnsBlocklist,
  Feature::Cdp,
  Feature::LocalRest,
  Feature::McpCdpTools,
  Feature::Agent,
  Feature::SyncMetadata,
  Feature::SyncBrowserFiles,
  Feature::TeamLock,
  Feature::Ephemeral,
  Feature::PasswordProtect,
  Feature::ClearOnClose,
  Feature::Headless,
  Feature::Extensions,
  Feature::Templates,
];

static WAYFERN_SPEC: EngineSpec = EngineSpec {
  id: "wayfern",
  display_name: "Wayfern",
  source: EngineSource::Bundled,
  requires_download: true,
  features: WAYFERN_FEATURES,
  capabilities: wayfern_capabilities,
};

static CHROME_SPEC: EngineSpec = EngineSpec {
  id: "chrome",
  display_name: "Google Chrome",
  source: EngineSource::Host,
  requires_download: false,
  features: CHROME_FEATURES,
  capabilities: chrome_capabilities,
};

static SPECS: [&EngineSpec; 2] = [&WAYFERN_SPEC, &CHROME_SPEC];

pub fn spec(browser: &str) -> Option<&'static EngineSpec> {
  SPECS.iter().copied().find(|spec| spec.id == browser)
}

pub fn is_known(browser: &str) -> bool {
  spec(browser).is_some()
}

pub fn supported_ids() -> Vec<&'static str> {
  SPECS.iter().map(|spec| spec.id).collect()
}

pub fn supports(browser: &str, feature: Feature) -> bool {
  spec(browser).is_some_and(|spec| spec.features.contains(&feature))
}

// ---------------------------------------------------------------------------
// Structured errors.
// ---------------------------------------------------------------------------

pub fn engine_unsupported(engine: &str) -> String {
  // Camoufox was removed from Donut and keeps its dedicated, localized
  // CAMOUFOX_REMOVED message instead of the generic unknown-engine one.
  if engine == "camoufox" {
    return serde_json::json!({ "code": "CAMOUFOX_REMOVED" }).to_string();
  }
  crate::backend_error_with_params(
    "BROWSER_ENGINE_UNSUPPORTED",
    serde_json::json!({ "engine": engine }),
  )
}

pub fn option_unsupported(feature: &str) -> String {
  crate::backend_error_with_params(
    "ENGINE_OPTION_UNSUPPORTED",
    serde_json::json!({ "feature": feature }),
  )
}

pub fn feature_unsupported(feature: &str, engine: &str) -> String {
  crate::backend_error_with_params(
    "ENGINE_FEATURE_UNSUPPORTED",
    serde_json::json!({ "feature": feature, "engine": engine }),
  )
}

/// Reject an engine id that is not registered.
pub fn require_known(browser: &str) -> Result<&'static EngineSpec, String> {
  spec(browser).ok_or_else(|| engine_unsupported(browser))
}

/// Reject an engine that does not offer `feature`.
pub fn require(browser: &str, feature: Feature) -> Result<(), String> {
  let spec = require_known(browser)?;
  if spec.features.contains(&feature) {
    Ok(())
  } else {
    Err(feature_unsupported(feature.id(), spec.id))
  }
}

// ---------------------------------------------------------------------------
// Descriptors (the answer to `get_local_engines`).
// ---------------------------------------------------------------------------

fn installed_wayfern() -> Option<(String, Option<String>)> {
  use crate::browser::Browser;
  let registry = crate::downloaded_browsers_registry::DownloadedBrowsersRegistry::instance();
  let binaries = crate::app_dirs::binaries_dir();
  let mut versions: Vec<String> = registry
    .get_downloaded_versions("wayfern")
    .into_iter()
    .filter(|version| crate::wayfern_manager::is_supported_version(version))
    .filter(|version| {
      crate::browser::WayfernBrowser::new().is_version_downloaded(version, &binaries)
    })
    .collect();
  versions.sort_by(|a, b| crate::api_client::compare_versions(b, a));
  let version = versions.into_iter().next()?;
  let executable = crate::browser::WayfernBrowser::new()
    .get_executable_path(&binaries.join("wayfern").join(&version))
    .ok()
    .map(|path| path.to_string_lossy().to_string());
  Some((version, executable))
}

pub fn wayfern_descriptor(installed: Option<(String, Option<String>)>) -> EngineDescriptor {
  let capabilities = (WAYFERN_SPEC.capabilities)();
  match installed {
    Some((version, executable)) => EngineDescriptor {
      id: WAYFERN_SPEC.id.to_string(),
      source: WAYFERN_SPEC.source,
      display_name: WAYFERN_SPEC.display_name.to_string(),
      version: Some(version),
      executable,
      available: true,
      error: None,
      capabilities,
    },
    None => EngineDescriptor {
      id: WAYFERN_SPEC.id.to_string(),
      source: WAYFERN_SPEC.source,
      display_name: WAYFERN_SPEC.display_name.to_string(),
      version: None,
      executable: None,
      available: false,
      error: Some(EngineError {
        code: "BROWSER_NOT_DOWNLOADED".to_string(),
        detail: "No supported Wayfern build is downloaded".to_string(),
      }),
      capabilities,
    },
  }
}

pub fn chrome_descriptor(status: &crate::local_chrome::LocalChromeStatus) -> EngineDescriptor {
  EngineDescriptor {
    id: CHROME_SPEC.id.to_string(),
    source: CHROME_SPEC.source,
    display_name: CHROME_SPEC.display_name.to_string(),
    version: status.version.clone(),
    executable: status.executable.clone(),
    available: status.available,
    error: status.error.as_ref().map(|error| EngineError {
      code: error.code.clone(),
      detail: error.detail.clone(),
    }),
    capabilities: (CHROME_SPEC.capabilities)(),
  }
}

/// Every registered engine with its current state. `force` re-probes the host
/// browser instead of reading the 60 second cache.
pub fn engines(force: bool) -> Vec<EngineDescriptor> {
  let mut out = Vec::with_capacity(SPECS.len());
  for spec in SPECS {
    match spec.id {
      "wayfern" => {
        let installed = if spec.requires_download {
          installed_wayfern()
        } else {
          None
        };
        out.push(wayfern_descriptor(installed));
      }
      "chrome" => out.push(chrome_descriptor(&crate::local_chrome::detect(force))),
      _ => {}
    }
  }
  out
}

/// The binding a profile runs with: engine, routing and identity. Read-only
/// view for diagnostics, exports and future orchestration.
#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EngineBinding {
  pub engine: String,
  pub source: Option<EngineSource>,
  pub proxy_id: Option<String>,
  pub vpn_id: Option<String>,
  pub identity_id: Option<String>,
  pub os: Option<String>,
  pub version: String,
  pub executable: Option<String>,
}

#[allow(dead_code)]
pub fn engine_binding(profile: &crate::profile::types::BrowserProfile) -> EngineBinding {
  let spec = spec(&profile.browser);
  let (identity_id, os, executable) = if profile.browser == "chrome" {
    let status = crate::local_chrome::detect(false);
    (None, Some(profile.native_os()), status.executable)
  } else {
    let config = profile.wayfern_config.as_ref();
    let executable = {
      use crate::browser::Browser;
      let binaries = crate::app_dirs::binaries_dir();
      crate::browser::WayfernBrowser::new()
        .get_executable_path(&binaries.join("wayfern").join(&profile.version))
        .ok()
        .map(|path| path.to_string_lossy().to_string())
    };
    (
      config.and_then(|config| config.identity_id.clone()),
      config
        .and_then(|config| config.os.clone())
        .or_else(|| Some(profile.native_os())),
      executable,
    )
  };
  EngineBinding {
    engine: profile.browser.clone(),
    source: spec.map(|spec| spec.source),
    proxy_id: profile.proxy_id.clone(),
    vpn_id: profile.vpn_id.clone(),
    identity_id,
    os,
    version: profile.version.clone(),
    executable,
  }
}

/// The registry for the engine picker.
#[tauri::command]
pub fn get_local_engines(force: Option<bool>) -> Vec<EngineDescriptor> {
  engines(force.unwrap_or(false))
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::collections::BTreeSet;

  #[test]
  fn the_registry_lists_wayfern_and_chrome() {
    assert_eq!(supported_ids(), vec!["wayfern", "chrome"]);
    assert!(is_known("wayfern"));
    assert!(is_known("chrome"));
    assert!(!is_known("camoufox"));
    assert!(spec("chrome").is_some_and(|spec| spec.source == EngineSource::Host));
    assert!(spec("wayfern").is_some_and(|spec| spec.source == EngineSource::Bundled));
  }

  #[test]
  fn wayfern_keeps_every_feature() {
    for feature in Feature::ALL {
      assert!(
        supports("wayfern", *feature),
        "wayfern lost feature {}",
        feature.id()
      );
    }
    let caps = serde_json::to_value(wayfern_capabilities()).unwrap();
    let object = caps.as_object().unwrap();
    assert_eq!(object.len(), 18);
    assert!(object.values().all(|status| status["ok"] == true));
    assert!(object
      .values()
      .all(|status| status.get("reasonKey").is_none()));
  }

  #[test]
  fn chrome_declares_exactly_the_frozen_capability_matrix() {
    let caps = serde_json::to_value(chrome_capabilities()).unwrap();
    let object = caps.as_object().unwrap();
    let keys: BTreeSet<&str> = object.keys().map(String::as_str).collect();
    let expected: BTreeSet<&str> = [
      "fingerprint",
      "fingerprintEdit",
      "crossOs",
      "launchArgs",
      "screenSampler",
      "cookieManage",
      "cookieCopy",
      "cookieBot",
      "agent",
      "remoteSession",
      "remoteFleet",
      "syncFollower",
      "networkRequests",
      "debugEndpoint",
      "sync",
      "portable",
      "clone",
      "preLaunchGate",
    ]
    .into_iter()
    .collect();
    assert_eq!(keys, expected);
    for key in [
      "agent",
      "syncFollower",
      "networkRequests",
      "debugEndpoint",
      "sync",
      "portable",
      "clone",
      "preLaunchGate",
    ] {
      assert_eq!(object[key]["ok"], true, "{key} must stay available");
    }
    let unsupported: [(&str, &str, &str); 10] = [
      (
        "fingerprint",
        "engines.chrome.realFingerprint",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      (
        "fingerprintEdit",
        "engines.chrome.realFingerprint",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      (
        "crossOs",
        "engines.chrome.noCrossOs",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      (
        "launchArgs",
        "engines.chrome.realFingerprint",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      (
        "screenSampler",
        "engines.chrome.realFingerprint",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      (
        "cookieManage",
        "engines.chrome.cookieUnsupported",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      (
        "cookieCopy",
        "engines.chrome.cookieUnsupported",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      (
        "cookieBot",
        "cookieBot.requiresWayfern",
        "COOKIE_BOT_LOCAL_REQUIRES_WAYFERN",
      ),
      (
        "remoteSession",
        "engines.chrome.remoteUnsupported",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
      (
        "remoteFleet",
        "engines.chrome.remoteUnsupported",
        "ENGINE_FEATURE_UNSUPPORTED",
      ),
    ];
    for (key, reason, code) in unsupported {
      assert_eq!(object[key]["ok"], false, "{key}");
      assert_eq!(object[key]["reasonKey"], reason, "{key}");
      assert_eq!(object[key]["errorCode"], code, "{key}");
    }
  }

  #[test]
  fn require_reports_unknown_engines_and_unsupported_features_with_codes() {
    let error = require_known("firefox").unwrap_err();
    let value: serde_json::Value = serde_json::from_str(&error).unwrap();
    assert_eq!(value["code"], "BROWSER_ENGINE_UNSUPPORTED");
    assert_eq!(value["params"]["engine"], "firefox");

    let error = require("chrome", Feature::Fingerprint).unwrap_err();
    let value: serde_json::Value = serde_json::from_str(&error).unwrap();
    assert_eq!(value["code"], "ENGINE_FEATURE_UNSUPPORTED");
    assert_eq!(value["params"]["feature"], "fingerprint");
    assert_eq!(value["params"]["engine"], "chrome");

    assert!(require("chrome", Feature::Cdp).is_ok());
    assert!(require("chrome", Feature::Agent).is_ok());
    assert!(require("wayfern", Feature::Fingerprint).is_ok());
    assert!(require("chrome", Feature::Cookies).is_err());
    assert!(require("chrome", Feature::RemoteSession).is_err());
    assert!(require("chrome", Feature::CookieBotLocal).is_err());
  }

  #[test]
  fn camoufox_keeps_its_dedicated_removed_code() {
    let error = require_known("camoufox").unwrap_err();
    let value: serde_json::Value = serde_json::from_str(&error).unwrap();
    assert_eq!(value["code"], "CAMOUFOX_REMOVED");
    assert!(value.get("params").is_none());
    assert!(require("camoufox", Feature::Cdp).is_err());

    // Any other unregistered id still reports the generic coded error.
    let error = require_known("firefox").unwrap_err();
    let value: serde_json::Value = serde_json::from_str(&error).unwrap();
    assert_eq!(value["code"], "BROWSER_ENGINE_UNSUPPORTED");
    assert_eq!(value["params"]["engine"], "firefox");
  }

  #[test]
  fn descriptors_serialize_with_the_picker_shape() {
    let missing = wayfern_descriptor(None);
    let wire = serde_json::to_value(&missing).unwrap();
    assert_eq!(wire["id"], "wayfern");
    assert_eq!(wire["source"], "bundled");
    assert_eq!(wire["displayName"], "Wayfern");
    assert_eq!(wire["available"], false);
    assert_eq!(wire["version"], serde_json::Value::Null);
    assert_eq!(wire["error"]["code"], "BROWSER_NOT_DOWNLOADED");

    let present = wayfern_descriptor(Some((
      "158.0.8127.39".to_string(),
      Some("C:/wayfern/chrome.exe".to_string()),
    )));
    assert!(present.available);
    assert_eq!(present.version.as_deref(), Some("158.0.8127.39"));
    assert!(present.error.is_none());

    let chrome = crate::local_chrome::LocalChromeStatus {
      available: true,
      name: "Google Chrome".to_string(),
      version: Some("142.0.7444.60".to_string()),
      executable: Some("C:/Chrome/chrome.exe".to_string()),
      channel: Some(crate::local_chrome::ChromeChannel::GoogleChrome),
      min_version: "112".to_string(),
      error: None,
      checked_at: 1,
    };
    let wire = serde_json::to_value(chrome_descriptor(&chrome)).unwrap();
    assert_eq!(wire["id"], "chrome");
    assert_eq!(wire["source"], "host");
    assert_eq!(wire["displayName"], "Google Chrome");
    assert_eq!(wire["version"], "142.0.7444.60");
    assert_eq!(wire["available"], true);
    assert_eq!(wire["capabilities"]["fingerprint"]["ok"], false);
    assert_eq!(
      wire["capabilities"]["fingerprint"]["reasonKey"],
      "engines.chrome.realFingerprint"
    );
    assert_eq!(wire["capabilities"]["agent"]["ok"], true);
    assert_eq!(wire["capabilities"]["agent"].get("reasonKey"), None);
  }

  #[test]
  fn bindings_read_the_profile_without_inventing_fields() {
    let profile: crate::profile::types::BrowserProfile =
      serde_json::from_value(serde_json::json!({
        "id": "11111111-2222-4333-8444-555555555555",
        "name": "p",
        "browser": "chrome",
        "version": "142.0.7444.60",
        "proxy_id": "proxy-1",
        "host_os": "windows"
      }))
      .unwrap();
    let binding = engine_binding(&profile);
    assert_eq!(binding.engine, "chrome");
    assert_eq!(binding.source, Some(EngineSource::Host));
    assert_eq!(binding.proxy_id.as_deref(), Some("proxy-1"));
    assert!(binding.identity_id.is_none());
    assert_eq!(binding.version, "142.0.7444.60");
    assert_eq!(binding.os.as_deref(), Some("windows"));
    let wire = serde_json::to_value(&binding).unwrap();
    assert_eq!(wire["engine"], "chrome");
    assert_eq!(wire["source"], "host");
  }
}
