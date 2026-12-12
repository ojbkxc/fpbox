//! Everything the relay learns from the environment, in one place.
//!
//! Defaults are the single-machine case: loopback only, a SQLite file beside
//! the binary, no admin token (minting is then disabled rather than open).

use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Config {
  pub bind: String,
  pub port: u16,
  /// Base URL the relay advertises in CDP descriptors (e.g.
  /// `https://relay.example`). When unset, the request's Host header decides.
  pub public_url: Option<String>,
  pub db_path: String,
  /// Guards pairing-code minting and device revocation. Unset disables minting.
  pub admin_token: Option<String>,
  /// How this relay names itself in a pairing answer, for the settings card.
  /// Unset omits the field; the desktop treats a nameless relay as normal.
  pub relay_name: Option<String>,
  pub ping_interval: Duration,
  pub host_idle_timeout: Duration,
  pub session_idle_timeout: Duration,
}

impl Config {
  pub fn from_env() -> Self {
    let durable = |name: &str, default: u64| {
      std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
    };
    Self {
      bind: std::env::var("FPBOX_RELAY_BIND").unwrap_or_else(|_| "127.0.0.1".to_string()),
      port: durable("FPBOX_RELAY_PORT", 8788) as u16,
      public_url: std::env::var("FPBOX_PUBLIC_URL")
        .ok()
        .filter(|value| !value.trim().is_empty()),
      db_path: std::env::var("FPBOX_RELAY_DB")
        .unwrap_or_else(|_| "fpbox-relay.sqlite3".to_string()),
      admin_token: std::env::var("FPBOX_ADMIN_TOKEN")
        .ok()
        .filter(|value| !value.is_empty()),
      relay_name: std::env::var("FPBOX_RELAY_NAME")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty()),
      ping_interval: Duration::from_secs(durable("FPBOX_PING_SECS", 15)),
      host_idle_timeout: Duration::from_secs(durable("FPBOX_HOST_IDLE_SECS", 90)),
      session_idle_timeout: Duration::from_secs(durable("FPBOX_SESSION_IDLE_SECS", 1800)),
    }
  }

  pub fn listen_addr(&self) -> String {
    format!("{}:{}", self.bind, self.port)
  }

  /// The descriptor base, preferring configuration over request headers.
  ///
  /// A reverse proxy's Host header is attacker-controlled if the relay is
  /// reachable directly, so an operator-declared URL always wins.
  pub fn descriptor_base(&self, host_header: Option<&str>) -> String {
    if let Some(url) = &self.public_url {
      return url.trim_end_matches('/').to_string();
    }
    match host_header {
      Some(host) => format!("http://{host}"),
      None => format!("http://{}", self.listen_addr()),
    }
  }
}

/// Turn an `http(s)://` base into the `ws(s)://` one a CDP socket needs.
pub fn websocket_base(base: &str) -> String {
  if let Some(rest) = base.strip_prefix("https://") {
    format!("wss://{rest}")
  } else if let Some(rest) = base.strip_prefix("http://") {
    format!("ws://{rest}")
  } else if base.starts_with("ws://") || base.starts_with("wss://") {
    base.to_string()
  } else {
    format!("ws://{base}")
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_configured_public_url_beats_the_host_header() {
    let config = Config {
      bind: "127.0.0.1".into(),
      port: 8788,
      public_url: Some("https://relay.example/".into()),
      db_path: ":memory:".into(),
      admin_token: None,
      relay_name: None,
      ping_interval: Duration::from_secs(15),
      host_idle_timeout: Duration::from_secs(90),
      session_idle_timeout: Duration::from_secs(1800),
    };
    assert_eq!(
      config.descriptor_base(Some("203.0.113.9:8788")),
      "https://relay.example"
    );
    assert_eq!(
      websocket_base(&config.descriptor_base(None)),
      "wss://relay.example"
    );
  }

  #[test]
  fn without_a_public_url_the_host_header_is_used() {
    let mut config = Config::from_env();
    config.public_url = None;
    assert_eq!(
      websocket_base(&config.descriptor_base(Some("127.0.0.1:8788"))),
      "ws://127.0.0.1:8788"
    );
  }

  #[test]
  fn scheme_swaps_are_the_websocket_ones() {
    assert_eq!(websocket_base("https://a"), "wss://a");
    assert_eq!(websocket_base("http://a"), "ws://a");
    assert_eq!(websocket_base("wss://a"), "wss://a");
  }
}
