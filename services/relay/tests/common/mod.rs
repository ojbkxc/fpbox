//! Shared test harness: a real relay on loopback plus pairing helpers.

#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use fpbox_relay::{AppState, Config, Db, router};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

pub const ADMIN: &str = "admin-test-token";

pub struct Server {
  pub base: String,
  pub http: reqwest::Client,
}

pub type Socket =
  tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

impl Server {
  pub async fn start() -> Self {
    let config = Config {
      bind: "127.0.0.1".into(),
      port: 0,
      public_url: None,
      db_path: ":memory:".into(),
      admin_token: Some(ADMIN.into()),
      relay_name: None,
      ping_interval: Duration::from_secs(5),
      host_idle_timeout: Duration::from_secs(60),
      session_idle_timeout: Duration::from_secs(1800),
    };
    let state = Arc::new(AppState::new(config, Arc::new(Db::open_memory().unwrap())));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
      let _ = axum::serve(listener, router(state)).await;
    });
    Self {
      base: format!("http://{addr}"),
      http: reqwest::Client::new(),
    }
  }

  pub fn ws_base(&self) -> String {
    self.base.replacen("http://", "ws://", 1)
  }

  pub async fn pair_controller(&self) -> (String, String) {
    let response = self
      .http
      .post(format!("{}/api/pairing/codes", self.base))
      .bearer_auth(ADMIN)
      .json(&json!({ "role": "controller" }))
      .send()
      .await
      .unwrap();
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    let code = body["code"].as_str().unwrap().to_string();
    let response = self
      .http
      .post(format!("{}/api/pairing/redeem", self.base))
      .json(&json!({ "code": code, "role": "controller", "name": "desktop" }))
      .send()
      .await
      .unwrap();
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    (
      body["controller_id"].as_str().unwrap().to_string(),
      body["access_token"].as_str().unwrap().to_string(),
    )
  }

  pub async fn get_json(&self, path: &str, token: &str) -> (u16, Value) {
    let response = self
      .http
      .get(format!("{}{path}", self.base))
      .bearer_auth(token)
      .send()
      .await
      .unwrap();
    let status = response.status().as_u16();
    let body = response.json().await.unwrap_or(Value::Null);
    (status, body)
  }

  pub async fn post_json(&self, path: &str, token: &str, body: Value) -> (u16, Value) {
    let response = self
      .http
      .post(format!("{}{path}", self.base))
      .bearer_auth(token)
      .json(&body)
      .send()
      .await
      .unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap_or_default();
    let body = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, body)
  }

  pub async fn delete(&self, path: &str, token: &str) -> u16 {
    self
      .http
      .delete(format!("{}{path}", self.base))
      .bearer_auth(token)
      .send()
      .await
      .unwrap()
      .status()
      .as_u16()
  }
}

pub async fn connect_with_headers(
  url: &str,
  token: &str,
  extra: &[(&str, &str)],
) -> Result<Socket, String> {
  let mut request = url.into_client_request().map_err(|e| format!("url: {e}"))?;
  let headers = request.headers_mut();
  headers.insert(
    tokio_tungstenite::tungstenite::http::header::AUTHORIZATION,
    format!("Bearer {token}").parse().unwrap(),
  );
  for (name, value) in extra {
    headers.insert(
      tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
      value.parse().unwrap(),
    );
  }
  let (socket, response) = timeout(
    Duration::from_secs(5),
    tokio_tungstenite::connect_async(request),
  )
  .await
  .map_err(|_| "connect timed out".to_string())?
  .map_err(|e| format!("connect: {e}"))?;
  if response.status().as_u16() != 101 {
    return Err(format!("HTTP {}", response.status().as_u16()));
  }
  Ok(socket)
}

pub async fn recv_json(socket: &mut Socket) -> Value {
  loop {
    let message = timeout(Duration::from_secs(5), socket.next())
      .await
      .expect("frame did not time out")
      .expect("socket stayed open")
      .expect("frame is valid");
    if let Message::Text(text) = message {
      return serde_json::from_str(text.as_str()).unwrap();
    }
  }
}

/// Read until a frame of the given type arrives, skipping heartbeats.
pub async fn recv_type(socket: &mut Socket, wanted: &str) -> Value {
  for _ in 0..64 {
    let frame = recv_json(socket).await;
    if frame["t"] == wanted {
      return frame;
    }
  }
  panic!("no {wanted} frame arrived");
}
