//! The exit rule a host applies before launching a profile.
//!
//! A profile's proxy is stored in the desktop's proxy manager, not in the
//! profile directory this daemon receives. Until the sync side materializes it,
//! the contract here is a sidecar: `{profile_dir}/{profile_id}/proxy.json`
//! carrying at least a `host`, and optionally `kind` or `vless_uri`. The
//! classification mirrors the desktop's `remote_exit` rules exactly — protocol
//! first, address second, fail closed — so a loopback or LAN address is refused
//! before a browser opens. A missing sidecar means "no exit", which interactive
//! sessions have always been allowed to have.

use serde::Deserialize;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

pub const REMOTE_REQUIRES_REMOTE_EXIT_NODE: &str = "REMOTE_REQUIRES_REMOTE_EXIT_NODE";
pub const REMOTE_PROXY_KIND_UNSUPPORTED: &str = "REMOTE_PROXY_KIND_UNSUPPORTED";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitVerdict {
  /// No exit, or one a remote machine could dial.
  Allowed,
  Refused {
    code: &'static str,
    detail: String,
  },
}

#[derive(Debug, Deserialize)]
struct ProxySidecar {
  #[serde(default)]
  host: String,
  #[serde(default)]
  kind: Option<String>,
  #[serde(default)]
  vless_uri: Option<String>,
}

/// True when `scheme` names a protocol that needs a local sidecar.
fn unsupported_kind(scheme: &str) -> Option<&'static str> {
  match scheme.trim().to_ascii_lowercase().as_str() {
    "vless" => Some("VLESS"),
    "vmess" => Some("VMess"),
    "trojan" => Some("Trojan"),
    "hysteria2" | "hy2" => Some("Hysteria2"),
    _ => None,
  }
}

fn ipv4_is_remote_reachable(ip: Ipv4Addr) -> bool {
  if ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified() {
    return false;
  }
  if ip.is_broadcast() || ip.is_multicast() || ip.is_documentation() {
    return false;
  }
  let [a, b, ..] = ip.octets();
  // 100.64.0.0/10 carrier-grade NAT.
  if a == 100 && (64..128).contains(&b) {
    return false;
  }
  // 0.0.0.0/8 and 240.0.0.0/4.
  if a == 0 || a >= 240 {
    return false;
  }
  true
}

fn ipv6_is_remote_reachable(ip: Ipv6Addr) -> bool {
  if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
    return false;
  }
  if let Some(v4) = ip.to_ipv4_mapped() {
    return ipv4_is_remote_reachable(v4);
  }
  if let Some(v4) = ip.to_ipv4() {
    return ipv4_is_remote_reachable(v4);
  }
  let segments = ip.segments();
  (segments[0] & 0xfe00) != 0xfc00 && (segments[0] & 0xffc0) != 0xfe80
}

/// Strip what a host arrives wrapped in: `user@`, `[v6]`, `:port`, a trailing
/// dot.
pub fn normalize_host(raw: &str) -> String {
  let mut host = raw.trim();
  if host.is_empty() {
    return String::new();
  }
  if let Some(at) = host.rfind('@') {
    host = &host[at + 1..];
  }
  if let Some(stripped) = host.strip_prefix('[') {
    if let Some(end) = stripped.find(']') {
      return stripped[..end].trim().to_string();
    }
    return stripped.trim().to_string();
  }
  if host.matches(':').count() == 1
    && let Some((left, _port)) = host.split_once(':')
  {
    host = left;
  }
  host.trim().trim_end_matches('.').to_string()
}

/// Whether a host elsewhere could dial `raw`.
///
/// Mirrors `remote_exit::host_is_remote_reachable`: IP ranges scoped to one
/// machine or network are local, and so are names that definitionally resolve
/// locally (`localhost`, mDNS and router suffixes, bare single-label names).
pub fn classify_host(raw: &str) -> ExitVerdict {
  let host = normalize_host(raw);
  if host.is_empty() {
    return ExitVerdict::Refused {
      code: REMOTE_REQUIRES_REMOTE_EXIT_NODE,
      detail: "the profile's proxy has no host".to_string(),
    };
  }
  let reachable = match host.parse::<IpAddr>() {
    Ok(IpAddr::V4(ip)) => ipv4_is_remote_reachable(ip),
    Ok(IpAddr::V6(ip)) => ipv6_is_remote_reachable(ip),
    Err(_) => name_is_remote_reachable(&host),
  };
  if reachable {
    ExitVerdict::Allowed
  } else {
    ExitVerdict::Refused {
      code: REMOTE_REQUIRES_REMOTE_EXIT_NODE,
      detail: format!("the proxy points at {host}, which only means something on one machine"),
    }
  }
}

fn name_is_remote_reachable(host: &str) -> bool {
  let lower = host.to_ascii_lowercase();
  if lower == "localhost" || lower.ends_with(".localhost") {
    return false;
  }
  const LOCAL_SUFFIXES: [&str; 7] = [
    ".local",
    ".localdomain",
    ".internal",
    ".home",
    ".home.arpa",
    ".lan",
    ".intranet",
  ];
  if LOCAL_SUFFIXES.iter().any(|suffix| lower.ends_with(suffix)) {
    return false;
  }
  // A bare single-label name is only resolvable through a local search domain.
  lower.contains('.')
}

/// Read the sidecar and apply the rules. Missing sidecar: allowed.
pub fn check_profile_exit(profile_dir: &Path) -> ExitVerdict {
  let path = profile_dir.join("proxy.json");
  let Ok(bytes) = std::fs::read(&path) else {
    return ExitVerdict::Allowed;
  };
  let Ok(sidecar) = serde_json::from_slice::<ProxySidecar>(&bytes) else {
    // Fail closed: a proxy file that exists but cannot be read might be the
    // loopback one this check exists to catch.
    return ExitVerdict::Refused {
      code: REMOTE_REQUIRES_REMOTE_EXIT_NODE,
      detail: "proxy.json is unreadable; refusing rather than guessing".to_string(),
    };
  };
  if let Some(kind) = sidecar.kind.as_deref().and_then(unsupported_kind) {
    return ExitVerdict::Refused {
      code: REMOTE_PROXY_KIND_UNSUPPORTED,
      detail: format!("{kind} needs a local sidecar a remote host does not have"),
    };
  }
  if let Some(uri) = sidecar
    .vless_uri
    .as_deref()
    .filter(|uri| !uri.trim().is_empty())
  {
    let scheme = uri.split("://").next().unwrap_or("xray");
    let kind = unsupported_kind(scheme).unwrap_or("Xray");
    return ExitVerdict::Refused {
      code: REMOTE_PROXY_KIND_UNSUPPORTED,
      detail: format!("{kind} needs a local sidecar a remote host does not have"),
    };
  }
  classify_host(&sidecar.host)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn refused(verdict: ExitVerdict) -> bool {
    matches!(verdict, ExitVerdict::Refused { .. })
  }

  #[test]
  fn loopback_and_lan_addresses_are_refused() {
    for host in [
      "127.0.0.1",
      "127.0.0.1:8080",
      "localhost:1080",
      "10.1.2.3",
      "192.168.0.9:3128",
      "172.16.5.5",
      "169.254.1.1",
      "0.0.0.0",
      "100.64.1.1",
      "[::1]:1080",
      "::1",
      "fe80::1",
      "fc00::1",
      "::ffff:127.0.0.1",
      "user:pass@127.0.0.1:8080",
      "my-proxy",
      "router.lan",
      "proxy.local",
    ] {
      assert!(refused(classify_host(host)), "{host} must be refused");
    }
  }

  #[test]
  fn publicly_routable_targets_and_names_pass() {
    for host in ["8.8.8.8", "proxy.example.com:1080", "[2001:db8::1]:1080"] {
      assert!(
        matches!(classify_host(host), ExitVerdict::Allowed),
        "{host} must pass"
      );
    }
    // 203.0.113.0/24 is documentation space and must NOT pass; keep the
    // positive list honest.
    assert!(refused(classify_host("203.0.113.9")));
  }

  #[test]
  fn a_sidecar_that_looks_like_a_sidecar_is_judged_by_it() {
    let dir = tempdir();
    std::fs::write(dir.join("proxy.json"), r#"{"host":"127.0.0.1:1080"}"#).unwrap();
    assert!(refused(check_profile_exit(&dir)));
    std::fs::write(dir.join("proxy.json"), r#"{"host":"proxy.example.com"}"#).unwrap();
    assert_eq!(check_profile_exit(&dir), ExitVerdict::Allowed);
    std::fs::write(
      dir.join("proxy.json"),
      r#"{"host":"8.8.8.8","kind":"vless"}"#,
    )
    .unwrap();
    let verdict = check_profile_exit(&dir);
    assert!(matches!(
      verdict,
      ExitVerdict::Refused {
        code: REMOTE_PROXY_KIND_UNSUPPORTED,
        ..
      }
    ));
    std::fs::write(
      dir.join("proxy.json"),
      r#"{"host":"8.8.8.8","vless_uri":"vless://id@8.8.8.8:443"}"#,
    )
    .unwrap();
    assert!(matches!(
      check_profile_exit(&dir),
      ExitVerdict::Refused {
        code: REMOTE_PROXY_KIND_UNSUPPORTED,
        ..
      }
    ));
    std::fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn a_missing_sidecar_is_no_exit_and_an_unreadable_one_fails_closed() {
    let dir = tempdir();
    assert_eq!(check_profile_exit(&dir), ExitVerdict::Allowed);
    std::fs::write(dir.join("proxy.json"), b"not json").unwrap();
    assert!(refused(check_profile_exit(&dir)));
    std::fs::remove_dir_all(&dir).ok();
  }

  fn tempdir() -> std::path::PathBuf {
    let mut suffix = String::new();
    for _ in 0..8 {
      suffix.push_str(&format!("{:02x}", rand::random::<u8>()));
    }
    let dir = std::env::temp_dir().join(format!("fpbox-hostd-exit-{suffix}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
  }
}
