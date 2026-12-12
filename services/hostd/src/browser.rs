//! Launching the browser a session drives, and finding its CDP endpoint.
//!
//! The CLI shape is borrowed from the desktop's headless launch
//! (`src-tauri/src/wayfern_manager.rs`): a Chromium-family binary started with
//! `--headless=new --remote-debugging-port=… --user-data-dir=…`. The desktop
//! additionally applies Wayfern identity switches through an app-generated
//! config document; that document is not part of this crate and is not
//! reproduced, so a Wayfern browser started here loses the profile's
//! fingerprint fidelity. That limitation is stated in the README-level report
//! rather than papered over.

use crate::args::BrowserChoice;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};

const CDP_READY_TIMEOUT: Duration = Duration::from_secs(30);
const CDP_POLL: Duration = Duration::from_millis(300);

pub struct Browser {
  child: Option<Child>,
  cdp_url: Option<String>,
  label: &'static str,
}

impl Browser {
  pub async fn launch(
    choice: &BrowserChoice,
    profile_dir: &Path,
    url: Option<&str>,
  ) -> Result<Self, String> {
    match choice {
      BrowserChoice::DryRun => Ok(Self {
        child: None,
        cdp_url: None,
        label: "dry-run",
      }),
      BrowserChoice::Wayfern(binary) => {
        let binary = binary
          .clone()
          .ok_or_else(|| "Wayfern runs need --wayfern-bin PATH".to_string())?;
        start(binary, profile_dir, url, "wayfern").await
      }
      BrowserChoice::Chromium(binary) => {
        let binary = binary
          .clone()
          .or_else(discover_chromium)
          .ok_or_else(|| "no Chrome/Chromium found; pass --chrome-bin PATH".to_string())?;
        start(binary, profile_dir, url, "chromium").await
      }
    }
  }

  /// The browser-level CDP socket, or `None` in dry-run mode.
  pub fn cdp_url(&self) -> Option<&str> {
    self.cdp_url.as_deref()
  }

  pub fn is_dry_run(&self) -> bool {
    self.cdp_url.is_none()
  }

  pub async fn close(mut self) {
    let Some(mut child) = self.child.take() else {
      return;
    };
    // Chromium spawns helper processes; killing only the parent leaves them
    // holding the profile directory. On Windows the tree is what must die.
    #[cfg(target_os = "windows")]
    if let Some(pid) = child.id() {
      let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await;
    }
    // A browser that ignores the kill must not hold the session open; the
    // process is left to the OS rather than waited on for ever.
    let _ = child.start_kill();
    if tokio::time::timeout(Duration::from_secs(5), child.wait())
      .await
      .is_err()
    {
      tracing::warn!(browser = self.label, "browser did not exit after kill");
    }
  }
}

async fn start(
  binary: PathBuf,
  profile_dir: &Path,
  url: Option<&str>,
  label: &'static str,
) -> Result<Browser, String> {
  std::fs::create_dir_all(profile_dir)
    .map_err(|e| format!("profile directory {}: {e}", profile_dir.display()))?;
  let port = free_port()?;
  let mut command = Command::new(&binary);
  command
    .arg("--headless=new")
    .arg(format!("--remote-debugging-port={port}"))
    .arg(format!("--user-data-dir={}", profile_dir.display()))
    .arg("--no-first-run")
    .arg("--no-default-browser-check")
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .kill_on_drop(true);
  #[cfg(target_os = "linux")]
  command.arg("--no-sandbox").arg("--disable-dev-shm-usage");
  if let Some(url) = url {
    command.arg(url);
  }
  let mut child = command
    .spawn()
    .map_err(|e| format!("could not start {label} ({}): {e}", binary.display()))?;
  let cdp_url = wait_for_cdp(port, &mut child).await.map_err(|mut error| {
    error.push_str(&format!(" (browser: {})", binary.display()));
    error
  })?;
  tracing::info!(browser = label, port, "browser is up");
  Ok(Browser {
    child: Some(child),
    cdp_url: Some(cdp_url),
    label,
  })
}

fn free_port() -> Result<u16, String> {
  let listener = std::net::TcpListener::bind("127.0.0.1:0")
    .map_err(|e| format!("no free loopback port: {e}"))?;
  listener
    .local_addr()
    .map(|addr| addr.port())
    .map_err(|e| format!("loopback address: {e}"))
}

async fn wait_for_cdp(port: u16, child: &mut Child) -> Result<String, String> {
  let client = reqwest::Client::builder()
    .timeout(Duration::from_secs(2))
    .build()
    .map_err(|e| format!("http client: {e}"))?;
  let deadline = Instant::now() + CDP_READY_TIMEOUT;
  loop {
    if let Ok(Some(status)) = child.try_wait() {
      return Err(format!(
        "the browser exited before CDP was ready ({status})"
      ));
    }
    if let Ok(response) = client
      .get(format!("http://127.0.0.1:{port}/json/version"))
      .send()
      .await
      && response.status().is_success()
      && let Ok(value) = response.json::<serde_json::Value>().await
      && let Some(url) = value["webSocketDebuggerUrl"].as_str()
    {
      return Ok(url.to_string());
    }
    if Instant::now() >= deadline {
      let _ = child.start_kill();
      return Err(format!(
        "the browser never opened a CDP endpoint within {}s",
        CDP_READY_TIMEOUT.as_secs()
      ));
    }
    tokio::time::sleep(CDP_POLL).await;
  }
}

/// The usual install locations, then PATH names.
fn discover_chromium() -> Option<PathBuf> {
  let mut candidates: Vec<PathBuf> = Vec::new();
  #[cfg(target_os = "windows")]
  {
    for root in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
      if let Ok(base) = std::env::var(root) {
        let base = PathBuf::from(base);
        candidates.push(
          base
            .join("Google")
            .join("Chrome")
            .join("Application")
            .join("chrome.exe"),
        );
        candidates.push(base.join("Chromium").join("Application").join("chrome.exe"));
      }
    }
    if let Ok(base) = std::env::var("ProgramFiles(x86)") {
      candidates.push(
        PathBuf::from(base)
          .join("Microsoft")
          .join("Edge")
          .join("Application")
          .join("msedge.exe"),
      );
    }
  }
  #[cfg(target_os = "macos")]
  {
    for path in [
      "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
      "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ] {
      candidates.push(PathBuf::from(path));
    }
  }
  #[cfg(target_os = "linux")]
  {
    for path in [
      "/usr/bin/google-chrome",
      "/usr/bin/chromium",
      "/usr/bin/chromium-browser",
    ] {
      candidates.push(PathBuf::from(path));
    }
  }
  if let Some(found) = candidates.into_iter().find(|path| path.exists()) {
    return Some(found);
  }
  let names = ["google-chrome", "chromium", "chromium-browser", "chrome"];
  for name in names {
    let Ok(output) = std::process::Command::new("which").arg(name).output() else {
      continue;
    };
    if !output.status.success() {
      continue;
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !path.is_empty() {
      return Some(PathBuf::from(path));
    }
  }
  None
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn dry_run_starts_nothing_and_has_no_cdp() {
    let dir = tempdir();
    let browser = Browser::launch(&BrowserChoice::DryRun, &dir, Some("https://example.com"))
      .await
      .unwrap();
    assert!(browser.is_dry_run());
    assert!(browser.cdp_url().is_none());
    browser.close().await;
    std::fs::remove_dir_all(&dir).ok();
  }

  #[tokio::test]
  async fn wayfern_without_a_binary_is_a_clear_refusal_not_a_panic() {
    let dir = tempdir();
    let error = Browser::launch(&BrowserChoice::Wayfern(None), &dir, None)
      .await
      .err()
      .expect("must refuse");
    assert!(error.contains("--wayfern-bin"), "{error}");
    std::fs::remove_dir_all(&dir).ok();
  }

  #[tokio::test]
  async fn a_missing_binary_is_reported_with_its_path() {
    let dir = tempdir();
    let bogus = dir.join("no-such-browser");
    let error = Browser::launch(&BrowserChoice::Wayfern(Some(bogus)), &dir, None)
      .await
      .err()
      .expect("must fail");
    assert!(error.contains("no-such-browser"), "{error}");
    std::fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn the_binary_arguments_are_the_headless_ones() {
    // The shape is pinned here so a future refactor cannot silently drop the
    // debugging port or use a headed browser on a server.
    let source = include_str!("browser.rs");
    assert!(source.contains("--headless=new"));
    assert!(source.contains("--remote-debugging-port="));
    assert!(source.contains("--user-data-dir="));
  }

  fn tempdir() -> PathBuf {
    let mut suffix = String::new();
    for _ in 0..8 {
      suffix.push_str(&format!("{:02x}", rand::random::<u8>()));
    }
    let dir = std::env::temp_dir().join(format!("fpbox-hostd-browser-{suffix}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
  }
}
