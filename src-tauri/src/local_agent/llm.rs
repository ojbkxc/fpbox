//! The OpenAI-compatible model client of the local agent, and the API key it
//! may need.
//!
//! The key never enters the settings JSON, the SQLite store or the log: it is
//! sealed under this installation's vault key (the same mechanism as the cloud
//! session and the remote MCP credential) and read back only by the loop that
//! calls the endpoint. An endpoint that needs no key (Ollama, llama.cpp) is a
//! supported configuration — absence is not an error.

use crate::settings_manager::SettingsManager;
use serde::Serialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

/// The magic of the sealed key file; a foreign file never opens.
const KEY_MAGIC: &[u8; 6] = b"DBLLM\0";
const KEY_FILE: &str = "agent_llm_key.dat";
/// The longest key worth storing; real keys are far shorter.
const MAX_KEY_CHARS: usize = 8_192;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// How many times a retriable answer is tried again after the first.
const RETRIES: u32 = 3;
#[cfg(not(test))]
const RETRY_BASE: Duration = Duration::from_secs(2);
#[cfg(test)]
const RETRY_BASE: Duration = Duration::from_millis(10);

fn key_path() -> PathBuf {
  crate::app_dirs::settings_dir().join(KEY_FILE)
}

fn key_file_has_secret() -> Result<Option<String>, String> {
  crate::vault::open(&key_path(), KEY_MAGIC).map(|secret| {
    secret
      .map(|s| s.trim().trim_matches('\u{0}').to_string())
      .filter(|s| !s.is_empty())
  })
}

fn write_key(key: &str) -> Result<(), String> {
  let key = key.trim();
  if key.is_empty() {
    return Err(crate::backend_error("LOCAL_LLM_REFUSED"));
  }
  if key.chars().count() > MAX_KEY_CHARS {
    return Err(crate::backend_error("LOCAL_LLM_REFUSED"));
  }
  crate::vault::seal(&key_path(), KEY_MAGIC, key)
}

fn clear_key() -> Result<(), String> {
  match std::fs::remove_file(key_path()) {
    Ok(()) => Ok(()),
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
    Err(e) => Err(format!("clear the agent key: {e}")),
  }
}

/// The hint the settings page shows: the last four characters only.
fn hint(key: &str) -> String {
  let tail: String = {
    let chars: Vec<char> = key.chars().collect();
    let start = chars.len().saturating_sub(4);
    chars[start..].iter().collect()
  };
  format!("••••{tail}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentLlmKeyStatus {
  /// Whether a key is stored at all.
  pub present: bool,
  /// The last four characters, for a person to recognise a key; never more.
  pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentLlmTestResult {
  pub ok: bool,
  pub status: Option<u16>,
}

fn status_of(stored: Option<String>) -> AgentLlmKeyStatus {
  match stored {
    Some(key) => AgentLlmKeyStatus {
      present: true,
      hint: Some(hint(&key)),
    },
    None => AgentLlmKeyStatus {
      present: false,
      hint: None,
    },
  }
}

#[tauri::command]
pub async fn get_agent_llm_key_status() -> Result<AgentLlmKeyStatus, String> {
  Ok(status_of(key_file_has_secret()?))
}

#[tauri::command]
pub async fn set_agent_llm_api_key(key: String) -> Result<AgentLlmKeyStatus, String> {
  write_key(&key)?;
  Ok(status_of(key_file_has_secret()?))
}

#[tauri::command]
pub async fn clear_agent_llm_api_key() -> Result<AgentLlmKeyStatus, String> {
  clear_key()?;
  Ok(status_of(None))
}

/// A minimal live call: one token through the configured endpoint, model and
/// key. `/models` would be cheaper but not every OpenAI-compatible server
/// serves it, and a 404 there would read as a broken configuration that in
/// fact works.
#[tauri::command]
pub async fn test_agent_llm_connection() -> Result<AgentLlmTestResult, String> {
  let config = config().map_err(|_| crate::backend_error("LOCAL_AGENT_NOT_READY"))?;
  let client = client_for(&config.base).map_err(|e| {
    crate::backend_error_with_detail("LOCAL_LLM_UNREACHABLE", crate::log_redaction::text(&e))
  })?;
  let mut request = client.post(completions_url(&config.base)).json(&json!({
    "model": config.model,
    "messages": [{ "role": "user", "content": "ping" }],
    "max_tokens": 1,
  }));
  if let Some(key) = &config.key {
    request = request.bearer_auth(key);
  }
  match request.send().await {
    Ok(response) if response.status().is_success() => Ok(AgentLlmTestResult {
      ok: true,
      status: Some(response.status().as_u16()),
    }),
    Ok(response) => Err(crate::backend_error_with_detail(
      "LOCAL_LLM_REFUSED",
      format!("HTTP {}", response.status().as_u16()),
    )),
    Err(e) => Err(crate::backend_error_with_detail(
      "LOCAL_LLM_UNREACHABLE",
      crate::log_redaction::text(&e.to_string()),
    )),
  }
}

/// Whether the endpoint answered its reachability check. 401 means it is up;
/// only a transport failure (or a 5xx) counts as unreachable.
pub(super) async fn reachable() -> bool {
  let Ok(config) = config() else {
    return false;
  };
  let Ok(client) = client_for(&config.base) else {
    return false;
  };
  let mut request = client.get(format!("{}/models", config.base.trim_end_matches('/')));
  if let Some(key) = &config.key {
    request = request.bearer_auth(key);
  }
  match request.send().await {
    Ok(response) => !response.status().is_server_error(),
    Err(_) => false,
  }
}

/// The endpoint, model and optional key a run uses.
#[derive(Debug, Clone)]
pub(super) struct LlmConfig {
  pub base: String,
  pub model: String,
  pub key: Option<String>,
}

pub(super) fn config() -> Result<LlmConfig, String> {
  let settings = SettingsManager::instance()
    .load_settings()
    .map_err(|e| crate::backend_error_with_detail("LOCAL_AGENT_NOT_READY", e))?;
  let base = settings
    .community_services
    .agent_llm_base_url
    .as_deref()
    .map(str::trim)
    .filter(|base| !base.is_empty())
    .ok_or_else(|| crate::backend_error("LOCAL_AGENT_NOT_READY"))?;
  let model = settings
    .community_services
    .agent_llm_model
    .as_deref()
    .map(str::trim)
    .filter(|model| !model.is_empty())
    .ok_or_else(|| crate::backend_error("LOCAL_AGENT_NOT_READY"))?;
  Ok(LlmConfig {
    base: base.to_string(),
    model: model.to_string(),
    key: key_file_has_secret()?,
  })
}

fn completions_url(base: &str) -> String {
  format!("{}/chat/completions", base.trim_end_matches('/'))
}

/// Whether `base` points at this machine. A loopback endpoint must bypass any
/// system/`HTTPS_PROXY`: a development shell commonly carries one, and a proxy
/// cannot reach 127.0.0.1.
fn is_loopback(base: &str) -> bool {
  let Ok(url) = reqwest::Url::parse(base) else {
    return false;
  };
  match url.host_str() {
    Some(host) => {
      // `host_str` keeps an IPv6 host's brackets (`[::1]`).
      let bare = host.trim_start_matches('[').trim_end_matches(']');
      bare.eq_ignore_ascii_case("localhost")
        || bare == "::1"
        || bare == "0:0:0:0:0:0:0:1"
        || bare.starts_with("127.")
    }
    None => false,
  }
}

fn client_for(base: &str) -> Result<reqwest::Client, String> {
  let mut builder = reqwest::Client::builder()
    .connect_timeout(CONNECT_TIMEOUT)
    .timeout(REQUEST_TIMEOUT);
  if is_loopback(base) {
    builder = builder.no_proxy();
  }
  builder
    .build()
    .map_err(|e| format!("build the model client: {e}"))
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ToolCall {
  pub id: String,
  pub name: String,
  pub arguments: Value,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Completion {
  pub content: Option<String>,
  pub tool_calls: Vec<ToolCall>,
}

#[derive(Debug, Clone)]
pub(super) enum LlmError {
  /// The endpoint could not be reached (transport, timeout).
  Unreachable(String),
  /// The endpoint answered, and the answer is a refusal or malformed.
  Refused(String),
}

impl LlmError {
  pub(super) fn code(&self) -> &'static str {
    match self {
      Self::Unreachable(_) => "LOCAL_LLM_UNREACHABLE",
      Self::Refused(_) => "LOCAL_LLM_REFUSED",
    }
  }

  pub(super) fn detail(&self) -> String {
    match self {
      Self::Unreachable(detail) | Self::Refused(detail) => crate::log_redaction::text(detail),
    }
  }
}

fn parse_completion(value: &Value) -> Result<Completion, String> {
  let message = value
    .get("choices")
    .and_then(Value::as_array)
    .and_then(|choices| choices.first())
    .and_then(|choice| choice.get("message"))
    .ok_or_else(|| "the endpoint answered without a message".to_string())?;
  let content = message
    .get("content")
    .and_then(Value::as_str)
    .map(str::to_string)
    .filter(|text| !text.trim().is_empty());
  let mut tool_calls = Vec::new();
  for call in message
    .get("tool_calls")
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
  {
    let Some(name) = call
      .get("function")
      .and_then(|function| function.get("name"))
      .and_then(Value::as_str)
    else {
      continue;
    };
    let id = call
      .get("id")
      .and_then(Value::as_str)
      .map(str::to_string)
      .unwrap_or_else(|| format!("call-{}", tool_calls.len()));
    let arguments = call
      .get("function")
      .and_then(|function| function.get("arguments"))
      .and_then(Value::as_str)
      .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
      .unwrap_or(Value::Null);
    tool_calls.push(ToolCall {
      id,
      name: name.to_string(),
      arguments,
    });
  }
  Ok(Completion {
    content,
    tool_calls,
  })
}

/// One model turn: the assistant message plus any tool calls it asked for.
///
/// Retriable answers (429, 5xx, a dropped connection) are tried again with a
/// short backoff; a refusal is final. The key, when present, rides only in the
/// Authorization header and is never part of an error.
pub(super) async fn complete(
  config: &LlmConfig,
  messages: &[Value],
  tools: &[Value],
) -> Result<Completion, LlmError> {
  let client = client_for(&config.base).map_err(LlmError::Unreachable)?;
  let url = completions_url(&config.base);
  let mut body = json!({
    "model": config.model,
    "messages": messages,
  });
  if !tools.is_empty() {
    body["tools"] = Value::Array(tools.to_vec());
    body["tool_choice"] = Value::from("auto");
  }

  let mut last: Option<LlmError> = None;
  for attempt in 0..=RETRIES {
    if attempt > 0 {
      tokio::time::sleep(RETRY_BASE * attempt).await;
    }
    let mut request = client.post(&url).json(&body);
    if let Some(key) = &config.key {
      request = request.bearer_auth(key);
    }
    match request.send().await {
      Ok(response) if response.status().is_success() => {
        let value: Value = response.json().await.map_err(|e| {
          LlmError::Refused(format!(
            "unreadable answer: {}",
            crate::log_redaction::text(&e.to_string())
          ))
        })?;
        return parse_completion(&value).map_err(LlmError::Refused);
      }
      Ok(response) if response.status().as_u16() == 429 || response.status().is_server_error() => {
        last = Some(LlmError::Refused(format!(
          "HTTP {}",
          response.status().as_u16()
        )));
      }
      Ok(response) => {
        return Err(LlmError::Refused(format!(
          "HTTP {}",
          response.status().as_u16()
        )));
      }
      Err(e) if e.is_timeout() || e.is_connect() => {
        last = Some(LlmError::Unreachable(crate::log_redaction::text(
          &e.to_string(),
        )));
      }
      Err(e) => {
        return Err(LlmError::Unreachable(crate::log_redaction::text(
          &e.to_string(),
        )));
      }
    }
  }
  Err(last.unwrap_or(LlmError::Unreachable("no answer".to_string())))
}

#[cfg(test)]
mod tests {
  use super::*;
  use axum::routing::post;
  use axum::Router;
  use serial_test::serial;
  use std::sync::atomic::{AtomicUsize, Ordering};
  use std::sync::Arc;

  fn test_dir() -> (tempfile::TempDir, crate::app_dirs::TestDirGuard) {
    let dir = tempfile::tempdir().unwrap();
    let guard = crate::app_dirs::set_test_data_dir(dir.path().to_path_buf());
    (dir, guard)
  }

  fn config_for(base: String, key: Option<String>) -> LlmConfig {
    LlmConfig {
      base,
      model: "test-model".to_string(),
      key,
    }
  }

  async fn serve(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
      let _ = axum::serve(listener, router).await;
    });
    (format!("http://{address}"), handle)
  }

  #[tokio::test]
  #[serial]
  async fn the_key_is_sealed_never_plaintext_and_only_hinted() {
    let (_dir, _data) = test_dir();
    assert!(!get_agent_llm_key_status().await.unwrap().present);
    let status = set_agent_llm_api_key("sk-test-1234567890abcd".to_string())
      .await
      .unwrap();
    assert!(status.present);
    assert_eq!(status.hint.as_deref(), Some("••••abcd"));
    // The file does not contain the key in the clear.
    let raw = std::fs::read(key_path()).unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("sk-test"));
    let cleared = clear_agent_llm_api_key().await.unwrap();
    assert!(!cleared.present);
    assert!(cleared.hint.is_none());
  }

  #[tokio::test]
  #[serial]
  async fn an_empty_key_is_refused_rather_than_stored() {
    let (_dir, _data) = test_dir();
    assert!(set_agent_llm_api_key("   ".to_string()).await.is_err());
    assert!(key_file_has_secret().unwrap().is_none());
  }

  #[tokio::test]
  async fn a_tool_call_answer_is_decoded() {
    let router = Router::new().route(
      "/chat/completions",
      post(|| async {
        axum::Json(json!({
          "choices": [{
            "message": {
              "role": "assistant",
              "content": "opening the site",
              "tool_calls": [{
                "id": "call-1",
                "type": "function",
                "function": {
                  "name": "navigate",
                  "arguments": "{\"url\":\"https://example.com\"}"
                }
              }]
            }
          }]
        }))
      }),
    );
    let (base, server) = serve(router).await;
    let completion = complete(
      &config_for(base, None),
      &[json!({"role":"user","content":"x"})],
      &[json!({"type":"function","function":{"name":"navigate"}})],
    )
    .await
    .unwrap();
    assert_eq!(completion.content.as_deref(), Some("opening the site"));
    assert_eq!(completion.tool_calls.len(), 1);
    assert_eq!(completion.tool_calls[0].name, "navigate");
    assert_eq!(
      completion.tool_calls[0].arguments,
      json!({"url": "https://example.com"})
    );
    server.abort();
  }

  #[tokio::test]
  async fn a_refusal_is_final_and_an_unreachable_port_is_a_transport_error() {
    let router = Router::new().route(
      "/chat/completions",
      post(|| async { axum::http::StatusCode::UNAUTHORIZED }),
    );
    let (base, server) = serve(router).await;
    let refused = complete(&config_for(base, None), &[], &[])
      .await
      .unwrap_err();
    assert_eq!(refused.code(), "LOCAL_LLM_REFUSED");
    server.abort();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let unreachable = complete(&config_for(format!("http://{address}"), None), &[], &[])
      .await
      .unwrap_err();
    assert_eq!(unreachable.code(), "LOCAL_LLM_UNREACHABLE");
  }

  #[tokio::test]
  async fn a_server_error_is_tried_again() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = attempts.clone();
    let router = Router::new().route(
      "/chat/completions",
      post(move || {
        let count = count.clone();
        async move {
          if count.fetch_add(1, Ordering::SeqCst) == 0 {
            return (
              axum::http::StatusCode::BAD_GATEWAY,
              axum::Json(json!({ "error": "warmup" })),
            );
          }
          (
            axum::http::StatusCode::OK,
            axum::Json(json!({"choices":[{"message":{"content":"ok"}}]})),
          )
        }
      }),
    );
    let (base, server) = serve(router).await;
    let completion = complete(&config_for(base, None), &[], &[]).await.unwrap();
    assert_eq!(completion.content.as_deref(), Some("ok"));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    server.abort();
  }

  #[tokio::test]
  async fn the_stored_key_rides_only_in_the_authorization_header() {
    let seen = Arc::new(std::sync::Mutex::new(None::<String>));
    let slot = seen.clone();
    let router = Router::new().route(
      "/chat/completions",
      post(move |headers: axum::http::HeaderMap| {
        let slot = slot.clone();
        async move {
          let auth = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
          *slot.lock().unwrap() = auth;
          axum::Json(json!({"choices":[{"message":{"content":"ok"}}]}))
        }
      }),
    );
    let (base, server) = serve(router).await;
    complete(
      &config_for(base, Some("sk-secret-value".to_string())),
      &[],
      &[],
    )
    .await
    .unwrap();
    assert_eq!(
      seen.lock().unwrap().as_deref(),
      Some("Bearer sk-secret-value")
    );
    server.abort();
  }

  #[test]
  fn only_loopback_endpoints_bypass_the_proxy() {
    assert!(is_loopback("http://127.0.0.1:11434/v1"));
    assert!(is_loopback("http://localhost:8080/v1"));
    assert!(is_loopback("http://[::1]:8080/v1"));
    assert!(!is_loopback("https://api.openai.com/v1"));
    assert!(!is_loopback("http://192.168.1.10:11434/v1"));
    assert!(!is_loopback("not a url"));
  }
}
