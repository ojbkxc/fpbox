//! fpbox-hostd: the outbound half of a self-hosted remote session.
//!
//! The daemon pairs with a relay, registers, and runs the browsers the relay
//! assigns. It never listens, never stores a cloud credential, and never talks
//! to a Donut domain. Everything session-related is a frame copied between a
//! relay socket and a local CDP socket.

pub mod args;
pub mod browser;
pub mod exit_rules;
pub mod instance;
pub mod net;
pub mod relay;
pub mod session;

use std::time::Duration;

pub use args::{BrowserChoice, HostdConfig};

/// Pair (or reuse a token), then run until `stop`.
pub async fn run_until(
  config: HostdConfig,
  stop: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
  let token = resolve_token(&config).await?;
  let client = relay::ClientConfig {
    relay_ws_base: net::ws_base(&config.relay_url),
    token,
    name: config.name,
    platform: config.platform,
    capacity: config.capacity,
    profile_dir: config.profile_dir,
    browser: config.browser,
    state_dir: config.state_dir,
  };
  relay::run_forever(client, stop).await;
  Ok(())
}

/// The device token to present: the given one, or a pairing-code exchange.
pub async fn resolve_token(config: &HostdConfig) -> Result<String, String> {
  if let Some(token) = &config.device_token {
    return Ok(token.clone());
  }
  let code = config
    .pair_code
    .as_deref()
    .ok_or_else(|| "no device token and no pairing code".to_string())?;
  redeem(config, code).await
}

/// Exchange a code for a host device token.
pub async fn redeem(config: &HostdConfig, code: &str) -> Result<String, String> {
  let url = format!(
    "{}/api/pairing/redeem",
    config.relay_url.trim_end_matches('/')
  );
  let client = reqwest::Client::builder()
    .timeout(Duration::from_secs(30))
    .build()
    .map_err(|e| format!("http client: {e}"))?;
  let response = client
    .post(&url)
    .json(&serde_json::json!({
      "code": code,
      "role": "host",
      "name": config.name,
      "platform": config.platform,
      "capacity": config.capacity,
    }))
    .send()
    .await
    .map_err(|e| format!("pairing request to {url} failed: {e}"))?;
  let status = response.status();
  let text = response.text().await.unwrap_or_default();
  if !status.is_success() {
    return Err(format!(
      "pairing refused (HTTP {}): {text}",
      status.as_u16()
    ));
  }
  let value: serde_json::Value =
    serde_json::from_str(&text).map_err(|e| format!("pairing reply: {e}"))?;
  value["device_token"]
    .as_str()
    .map(str::to_string)
    .ok_or_else(|| "the pairing reply carried no device_token".to_string())
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::path::PathBuf;

  fn config() -> HostdConfig {
    HostdConfig {
      relay_url: "http://127.0.0.1:8788".into(),
      pair_code: Some("ABCD2345".into()),
      device_token: None,
      name: "host".into(),
      platform: "windows".into(),
      capacity: 1,
      profile_dir: PathBuf::from("profiles"),
      browser: BrowserChoice::DryRun,
      state_dir: PathBuf::from(".hostd"),
    }
  }

  #[tokio::test]
  async fn a_given_token_is_used_without_a_network_call() {
    let mut config = config();
    config.device_token = Some("fprh_given".into());
    // The relay URL points nowhere; a network call would fail this test.
    assert_eq!(resolve_token(&config).await.unwrap(), "fprh_given");
  }

  #[tokio::test]
  async fn redemption_reports_the_relays_refusal_text() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
      let (mut stream, _) = listener.accept().await.unwrap();
      use tokio::io::{AsyncReadExt, AsyncWriteExt};
      let mut buffer = [0u8; 2048];
      let _ = stream.read(&mut buffer).await;
      let body = r#"{"code":"PAIRING_CODE_INVALID","detail":"expired"}"#;
      let response = format!(
        "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
      );
      let _ = stream.write_all(response.as_bytes()).await;
    });
    let mut config = config();
    config.relay_url = format!("http://{addr}");
    let error = resolve_token(&config).await.unwrap_err();
    assert!(error.contains("PAIRING_CODE_INVALID"), "{error}");
  }
}
