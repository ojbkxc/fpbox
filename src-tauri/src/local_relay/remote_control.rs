//! The relay's device-key endpoints, as the remote-control slice uses them.
//!
//! A minted agent key is the same object the official account mints (`dmk_`
//! prefix, plaintext shown once), so the desktop stores it through the same
//! settings path and installs it into the same agent configs. Only the server
//! answering it differs: the relay authenticates with the controller bearer,
//! never the cloud access token.

use serde::Deserialize;
use std::time::Duration;

use super::binding::RelayBinding;

/// A mint before the old key is revoked is a person pressing a button; a slow
/// answer is worth waiting for, a hung one is not.
const KEY_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// What a successful mint answered. `token_prefix` is recomputed locally from
/// `key`, so a relay that spells the display half differently still parses.
#[derive(Debug, Deserialize)]
pub struct MintedKey {
  pub id: String,
  pub key: String,
}

fn client() -> Result<reqwest::Client, String> {
  reqwest::Client::builder()
    .connect_timeout(CONNECT_TIMEOUT)
    .timeout(KEY_TIMEOUT)
    .build()
    .map_err(|error| crate::backend_error_with_detail("INTERNAL_ERROR", error.to_string()))
}

/// The local code one non-success status maps onto.
///
/// Split out so every arm is exercised without a relay: 409 keeps the shared
/// cap code (the page already has a sentence for it), 404 means this relay
/// does not publish a key surface at all, and a refused bearer is named as the
/// pairing problem it is.
fn key_status_error(status: u16) -> String {
  match status {
    401 | 403 => crate::backend_error("LOCAL_RELAY_UNAUTHORIZED"),
    404 => crate::backend_error("LOCAL_RELAY_PROTOCOL"),
    409 => crate::backend_error("MCP_REMOTE_KEY_LIMIT"),
    _ => crate::backend_error_with_detail(
      "LOCAL_RELAY_UNREACHABLE",
      format!("the relay answered HTTP {status}"),
    ),
  }
}

/// `POST /api/mcp/keys` with the controller bearer.
pub async fn create_key(binding: &RelayBinding, name: &str) -> Result<MintedKey, String> {
  let response = client()?
    .post(format!("{}/api/mcp/keys", binding.relay_url))
    .bearer_auth(&binding.token)
    .json(&serde_json::json!({ "name": name }))
    .send()
    .await
    .map_err(|_| crate::backend_error("LOCAL_RELAY_UNREACHABLE"))?;

  let status = response.status().as_u16();
  if !(200..300).contains(&status) {
    return Err(key_status_error(status));
  }
  let body = response
    .text()
    .await
    .map_err(|_| crate::backend_error("LOCAL_RELAY_PROTOCOL"))?;
  let minted: MintedKey =
    serde_json::from_str(body.trim()).map_err(|_| crate::backend_error("LOCAL_RELAY_PROTOCOL"))?;
  if minted.key.is_empty() || minted.id.is_empty() {
    return Err(crate::backend_error("LOCAL_RELAY_PROTOCOL"));
  }
  Ok(minted)
}

/// `DELETE /api/mcp/keys/{id}`. A key the relay no longer knows (404) counts
/// as revoked: that is the state the caller wanted.
pub async fn revoke_key(binding: &RelayBinding, key_id: &str) -> Result<(), String> {
  let response = client()?
    .delete(format!(
      "{}/api/mcp/keys/{}",
      binding.relay_url,
      urlencoding::encode(key_id)
    ))
    .bearer_auth(&binding.token)
    .send()
    .await
    .map_err(|_| crate::backend_error("LOCAL_RELAY_UNREACHABLE"))?;

  let status = response.status().as_u16();
  if (200..300).contains(&status) || status == 404 {
    return Ok(());
  }
  Err(key_status_error(status))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_refused_key_call_maps_onto_the_code_that_names_the_fix() {
    let code = |status: u16| {
      serde_json::from_str::<serde_json::Value>(&key_status_error(status))
        .ok()
        .and_then(|value| {
          value
            .get("code")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
        })
        .expect("a code envelope")
    };
    assert_eq!(code(401), "LOCAL_RELAY_UNAUTHORIZED");
    assert_eq!(code(403), "LOCAL_RELAY_UNAUTHORIZED");
    assert_eq!(code(404), "LOCAL_RELAY_PROTOCOL");
    assert_eq!(code(409), "MCP_REMOTE_KEY_LIMIT");
    assert_eq!(code(500), "LOCAL_RELAY_UNREACHABLE");
  }

  #[test]
  fn a_mint_answer_is_read_for_the_key_and_its_id_only() {
    // The relay names the display half `token_prefix`; the desktop recomputes
    // it from the key, so the same decoder accepts both spellings.
    let minted: MintedKey = serde_json::from_str(
      r#"{"id":"key-1","key":"dmk_0123456789ab","token_prefix":"dmk_01234567"}"#,
    )
    .expect("the relay's answer must parse");
    assert_eq!(minted.id, "key-1");
    assert_eq!(minted.key, "dmk_0123456789ab");
  }
}
