//! Pairing: a short human code exchanged once for a long device token.
//!
//! The admin mints a code (optionally only by role), a device redeems it once,
//! and from then on the device holds a 32-byte opaque token. The relay stores
//! only the token's SHA-256, so a database copy cannot be replayed.
//!
//! Codes use Crockford base32 — 8 characters from an alphabet without I, L, O
//! or U — because a person may have to read one aloud. [`normalize_code`]
//! folds the confusions a reader will introduce (`O`/`I`/`L`, case, dashes,
//! spaces) before the relay compares anything.

use serde::{Deserialize, Serialize};

/// Crockford base32: digits plus the letters that survive being read aloud.
pub const PAIRING_CODE_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Characters in a pairing code.
pub const PAIRING_CODE_LEN: usize = 8;

/// How long a minted code stays redeemable.
pub const PAIRING_CODE_TTL_SECS: u64 = 600;

/// Failed redemptions a code survives before it is burned.
///
/// Without this an 8-character code is a 40-bit secret nobody rate-limits;
/// with it, an attacker gets five guesses in ten minutes per code.
pub const PAIRING_MAX_ATTEMPTS: u32 = 5;

/// Entropy in a device token.
pub const TOKEN_BYTES: usize = 32;

/// Token prefixes, so an operator can tell a leaked credential's role without
/// a database lookup. The value after the prefix is what is hashed.
pub const TOKEN_PREFIX_CONTROLLER: &str = "fprc_";
pub const TOKEN_PREFIX_HOST: &str = "fprh_";

/// Which side of the relay a device is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceRole {
  /// Drives remote sessions; holds `access_token`.
  Controller,
  /// Serves sessions; holds `device_token`.
  Host,
}

impl DeviceRole {
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Controller => "controller",
      Self::Host => "host",
    }
  }

  pub const fn token_prefix(self) -> &'static str {
    match self {
      Self::Controller => TOKEN_PREFIX_CONTROLLER,
      Self::Host => TOKEN_PREFIX_HOST,
    }
  }
}

impl std::fmt::Display for DeviceRole {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

impl std::str::FromStr for DeviceRole {
  type Err = String;

  fn from_str(text: &str) -> Result<Self, Self::Err> {
    match text {
      "controller" => Ok(Self::Controller),
      "host" => Ok(Self::Host),
      other => Err(format!("unknown device role {other:?}")),
    }
  }
}

/// Mint request: the admin names the role a code will redeem as.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingCodeRequest {
  pub role: DeviceRole,
}

/// The code, its role, and when it stops working (unix seconds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingCodeResponse {
  pub code: String,
  pub role: DeviceRole,
  pub expires_at: u64,
}

/// Redemption request. Free-form fields describe the device; `platform` and
/// `capacity` matter to hosts, and are ignored for controllers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingRedeemRequest {
  pub code: String,
  pub role: DeviceRole,
  #[serde(default)]
  pub name: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub platform: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub capacity: Option<u32>,
}

/// What a successful redemption hands back, shaped per role.
///
/// Untagged on the wire: the desktop never sees this, but the hostd CLI and
/// tests read it directly, and a wrapper object would be one more name to keep
/// in sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PairingRedeemResponse {
  Controller {
    controller_id: String,
    access_token: String,
  },
  Host {
    host_id: String,
    device_token: String,
  },
}

/// Normalize a typed code: uppercase, drop separators, fold the Crockford
/// confusions, then require exactly [`PAIRING_CODE_LEN`] alphabet characters.
pub fn normalize_code(raw: &str) -> Option<String> {
  let mut code = String::with_capacity(PAIRING_CODE_LEN);
  for ch in raw.chars() {
    let ch = match ch {
      '-' | ' ' | '\t' => continue,
      other => other.to_ascii_uppercase(),
    };
    let ch = match ch {
      'O' => '0',
      'I' | 'L' => '1',
      other => other,
    };
    if !(ch.is_ascii_alphanumeric() && PAIRING_CODE_ALPHABET.contains(&(ch as u8))) {
      return None;
    }
    if code.len() == PAIRING_CODE_LEN {
      return None;
    }
    code.push(ch);
  }
  (code.len() == PAIRING_CODE_LEN).then_some(code)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_code_survives_the_way_a_person_reads_it_out() {
    assert_eq!(normalize_code("abcd-efgh").as_deref(), Some("ABCDEFGH"));
    assert_eq!(normalize_code("ab cd ef gh").as_deref(), Some("ABCDEFGH"));
    // Crockford's confusions.
    assert_eq!(normalize_code("OIL2-3456").as_deref(), Some("01123456"));
    assert_eq!(normalize_code("o1l23s45").as_deref(), Some("01123S45"));
  }

  #[test]
  fn anything_that_is_not_a_code_is_refused() {
    assert!(normalize_code("").is_none());
    assert!(normalize_code("ABCDEFG").is_none(), "too short");
    assert!(normalize_code("ABCDEFGHJ").is_none(), "too long");
    assert!(
      normalize_code("ABCD-FGHU").is_none(),
      "U is not in the alphabet"
    );
    assert!(normalize_code("ABCDEFG!").is_none());
  }

  #[test]
  fn the_alphabet_is_crockford() {
    assert_eq!(PAIRING_CODE_ALPHABET.len(), 32);
    for absent in *b"ILOU" {
      assert!(!PAIRING_CODE_ALPHABET.contains(&absent));
    }
  }

  #[test]
  fn a_redeem_response_is_flat_on_the_wire() {
    let controller = PairingRedeemResponse::Controller {
      controller_id: "c1".into(),
      access_token: "fprc_ab".into(),
    };
    let value = serde_json::to_value(&controller).unwrap();
    assert_eq!(value["controller_id"], "c1");
    assert_eq!(value["access_token"], "fprc_ab");
    assert!(value.get("host_id").is_none());

    let host: PairingRedeemResponse =
      serde_json::from_str(r#"{"host_id":"h1","device_token":"fprh_ab"}"#).unwrap();
    assert_eq!(
      host,
      PairingRedeemResponse::Host {
        host_id: "h1".into(),
        device_token: "fprh_ab".into()
      }
    );
  }

  #[test]
  fn the_mint_and_redeem_requests_read_the_wire_names() {
    let request: PairingCodeRequest = serde_json::from_str(r#"{"role":"host"}"#).unwrap();
    assert_eq!(request.role, DeviceRole::Host);
    let redeem: PairingRedeemRequest = serde_json::from_str(
      r#"{"code":"ABCD1234","role":"host","name":"desk","platform":"windows","capacity":2}"#,
    )
    .unwrap();
    assert_eq!(redeem.role, DeviceRole::Host);
    assert_eq!(redeem.capacity, Some(2));
    // The optional fields may be absent entirely.
    let bare: PairingRedeemRequest =
      serde_json::from_str(r#"{"code":"ABCD1234","role":"controller"}"#).unwrap();
    assert_eq!(bare.name, "");
    assert_eq!(bare.platform, None);
  }
}
