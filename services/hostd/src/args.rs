//! Command line and environment.
//!
//! Every value a deployment needs has a flag and (where it makes sense) an
//! environment variable, so a container is configurable without rewriting its
//! command. The device token is the exception: `--device-token` exists for
//! tests and repeat runs, but the normal path is `--pair-code`, which is
//! redeemed once and never written down by this daemon.

use std::path::PathBuf;

/// Which browser a session should run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserChoice {
  Wayfern(Option<PathBuf>),
  Chromium(Option<PathBuf>),
  /// CI and protocol tests: no process, messages echo.
  DryRun,
}

#[derive(Debug, Clone)]
pub struct HostdConfig {
  pub relay_url: String,
  pub pair_code: Option<String>,
  pub device_token: Option<String>,
  pub name: String,
  pub platform: String,
  pub capacity: u32,
  pub profile_dir: PathBuf,
  pub browser: BrowserChoice,
  pub state_dir: PathBuf,
}

impl HostdConfig {
  pub fn from_args<I: IntoIterator<Item = String>>(args: I) -> Result<Self, String> {
    let mut relay_url = std::env::var("FPBOX_RELAY_URL").ok();
    let mut pair_code = std::env::var("FPBOX_PAIR_CODE").ok();
    let mut device_token = std::env::var("FPBOX_DEVICE_TOKEN").ok();
    let mut name = std::env::var("FPBOX_HOST_NAME").ok();
    let mut platform = std::env::var("FPBOX_HOST_PLATFORM").ok();
    let mut capacity = 1u32;
    let mut profile_dir: Option<PathBuf> = None;
    let mut state_dir = PathBuf::from(".hostd");
    let mut kind = "wayfern".to_string();
    let mut wayfern_bin: Option<PathBuf> = None;
    let mut chrome_bin: Option<PathBuf> = None;
    let mut dry_run = false;

    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
      let mut value = || iter.next().ok_or_else(|| format!("{arg} needs a value"));
      match arg.as_str() {
        "--relay" => relay_url = Some(value()?),
        "--pair-code" => pair_code = Some(value()?),
        "--device-token" => device_token = Some(value()?),
        "--name" => name = Some(value()?),
        "--platform" => platform = Some(value()?),
        "--capacity" => {
          capacity = value()?
            .parse::<u32>()
            .map_err(|_| "--capacity must be a number".to_string())?
            .clamp(1, 16);
        }
        "--profile-dir" => profile_dir = Some(PathBuf::from(value()?)),
        "--state-dir" => state_dir = PathBuf::from(value()?),
        "--browser" => {
          kind = value()?;
          if !matches!(kind.as_str(), "wayfern" | "chromium") {
            return Err("--browser must be wayfern or chromium".to_string());
          }
        }
        "--wayfern-bin" => wayfern_bin = Some(PathBuf::from(value()?)),
        "--chrome-bin" => chrome_bin = Some(PathBuf::from(value()?)),
        "--dry-run" => dry_run = true,
        "--help" | "-h" => return Err(Self::USAGE.to_string()),
        other => return Err(format!("unknown argument {other:?}\n{}", Self::USAGE)),
      }
    }

    let relay_url = relay_url
      .filter(|value| !value.trim().is_empty())
      .ok_or_else(|| "a relay URL is required (--relay or FPBOX_RELAY_URL)".to_string())?;
    let profile_dir = profile_dir.ok_or_else(|| "--profile-dir is required".to_string())?;
    if pair_code.is_none() && device_token.is_none() {
      return Err("pair with --pair-code or pass --device-token".to_string());
    }
    let browser = if dry_run {
      BrowserChoice::DryRun
    } else if kind == "chromium" {
      BrowserChoice::Chromium(chrome_bin)
    } else {
      BrowserChoice::Wayfern(wayfern_bin)
    };

    Ok(Self {
      relay_url,
      pair_code,
      device_token,
      name: name.unwrap_or_else(default_name),
      platform: platform.unwrap_or_else(|| std::env::consts::OS.to_string()),
      capacity,
      profile_dir,
      browser,
      state_dir,
    })
  }

  pub const USAGE: &'static str = "\
fpbox-hostd — run remote browser sessions for a self-hosted fpbox relay

  --relay URL         relay base URL (env FPBOX_RELAY_URL)
  --pair-code CODE    one-time pairing code minted by the relay admin
  --device-token T    use an existing host token instead of pairing
  --name NAME         how this host appears in the relay (default: hostname)
  --platform OS       windows | macos | linux (default: this machine)
  --capacity N        concurrent sessions, 1-16 (default 1)
  --profile-dir DIR   where profile directories live (required)
  --state-dir DIR     where the instance id is kept (default .hostd)
  --browser KIND      wayfern (default) or chromium
  --wayfern-bin PATH  the Wayfern executable
  --chrome-bin PATH   the Chrome/Chromium executable
  --dry-run           no browser, frames echo (CI and protocol tests)

This daemon cannot reproduce the desktop's Wayfern identity config: a
Wayfern started here runs with the profile directory but WITHOUT the
fingerprint document the desktop generates, and a Chromium fallback has
no fingerprint at all. Do not present these sessions as fingerprint-faithful.";
}

fn default_name() -> String {
  std::env::var("COMPUTERNAME")
    .or_else(|_| std::env::var("HOSTNAME"))
    .unwrap_or_else(|_| "fpbox-host".to_string())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|value| value.to_string()).collect()
  }

  #[test]
  fn the_minimal_invocation_is_relay_profile_dir_and_a_credential() {
    let config = HostdConfig::from_args(args(&[
      "--relay",
      "http://127.0.0.1:8788",
      "--pair-code",
      "ABCD2345",
      "--profile-dir",
      "/tmp/profiles",
    ]))
    .unwrap();
    assert_eq!(config.relay_url, "http://127.0.0.1:8788");
    assert_eq!(config.pair_code.as_deref(), Some("ABCD2345"));
    assert_eq!(config.capacity, 1);
    assert!(matches!(config.browser, BrowserChoice::Wayfern(None)));
  }

  #[test]
  fn dry_run_overrides_the_browser_kind() {
    let config = HostdConfig::from_args(args(&[
      "--relay",
      "http://127.0.0.1:8788",
      "--device-token",
      "fprh_test",
      "--profile-dir",
      "p",
      "--browser",
      "chromium",
      "--dry-run",
    ]))
    .unwrap();
    assert_eq!(config.browser, BrowserChoice::DryRun);
  }

  #[test]
  fn missing_required_values_are_refused_with_the_usage_text() {
    let error = HostdConfig::from_args(args(&["--profile-dir", "p"])).unwrap_err();
    assert!(error.contains("relay URL"), "{error}");
    let error = HostdConfig::from_args(args(&["--relay", "http://x", "--pair-code", "ABCD2345"]))
      .unwrap_err();
    assert!(error.contains("--profile-dir"), "{error}");
    let error =
      HostdConfig::from_args(args(&["--relay", "http://x", "--profile-dir", "p"])).unwrap_err();
    assert!(error.contains("--pair-code"), "{error}");
    let error = HostdConfig::from_args(args(&["--bogus"])).unwrap_err();
    assert!(error.contains("unknown argument"), "{error}");
  }

  #[test]
  fn capacity_is_bounded_and_browser_paths_are_kept() {
    let config = HostdConfig::from_args(args(&[
      "--relay",
      "http://x",
      "--pair-code",
      "ABCD2345",
      "--profile-dir",
      "p",
      "--capacity",
      "99",
      "--wayfern-bin",
      "/opt/wayfern",
    ]))
    .unwrap();
    assert_eq!(config.capacity, 16);
    assert_eq!(
      config.browser,
      BrowserChoice::Wayfern(Some(PathBuf::from("/opt/wayfern")))
    );
  }
}
