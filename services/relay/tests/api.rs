//! The relay's public surface, driven the way the desktop and a host drive it.
//!
//! Every test serves the real router on an ephemeral loopback port, pairs its
//! own devices, and speaks the wire contract from `relay-protocol`. No Donut
//! domain appears anywhere; a test that started talking to one would fail on
//! the missing network rather than pass silently.

use std::sync::Arc;
use std::time::Duration;

use fpbox_relay::{AppState, Config, Db, router};
use futures_util::{SinkExt, StreamExt};
use relay_protocol::HOSTD_PROTOCOL;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const ADMIN: &str = "admin-test-token";

struct Server {
  base: String,
  http: reqwest::Client,
}

impl Server {
  async fn start() -> Self {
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

  fn ws_base(&self) -> String {
    self.base.replacen("http://", "ws://", 1)
  }

  async fn mint(&self, role: &str) -> String {
    let response = self
      .http
      .post(format!("{}/api/pairing/codes", self.base))
      .bearer_auth(ADMIN)
      .json(&json!({ "role": role }))
      .send()
      .await
      .unwrap();
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    body["code"].as_str().unwrap().to_string()
  }

  async fn redeem(&self, code: &str, role: &str, platform: &str) -> (String, String) {
    let response = self
      .http
      .post(format!("{}/api/pairing/redeem", self.base))
      .json(&json!({
        "code": code,
        "role": role,
        "name": format!("{role}-test"),
        "platform": platform,
        "capacity": 1
      }))
      .send()
      .await
      .unwrap();
    assert_eq!(response.status(), 200, "redeem {role}");
    let body: Value = response.json().await.unwrap();
    if role == "host" {
      (
        body["host_id"].as_str().unwrap().to_string(),
        body["device_token"].as_str().unwrap().to_string(),
      )
    } else {
      (
        body["controller_id"].as_str().unwrap().to_string(),
        body["access_token"].as_str().unwrap().to_string(),
      )
    }
  }

  async fn pair_host(&self, platform: &str) -> (String, String) {
    let code = self.mint("host").await;
    self.redeem(&code, "host", platform).await
  }

  async fn pair_controller(&self) -> (String, String) {
    let code = self.mint("controller").await;
    self.redeem(&code, "controller", "").await
  }

  async fn get_json(&self, path: &str, token: &str) -> (u16, Value) {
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

  async fn post_json(&self, path: &str, token: &str, body: Value) -> (u16, Value) {
    let response = self
      .http
      .post(format!("{}{path}", self.base))
      .bearer_auth(token)
      .json(&body)
      .send()
      .await
      .unwrap();
    let status = response.status().as_u16();
    let body = response.json().await.unwrap_or(Value::Null);
    (status, body)
  }

  async fn delete(&self, path: &str, token: &str) -> u16 {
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

  async fn session_state(&self, id: &str, token: &str) -> String {
    let (status, body) = self
      .get_json(&format!("/api/remote-sessions/{id}"), token)
      .await;
    assert_eq!(status, 200, "{body}");
    body["state"].as_str().unwrap().to_string()
  }

  async fn wait_for_state(&self, id: &str, token: &str, wanted: &str) {
    for _ in 0..100 {
      if self.session_state(id, token).await == wanted {
        return;
      }
      tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
      "session {id} never reached {wanted} (now {})",
      self.session_state(id, token).await
    );
  }
}

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect(url: &str, token: &str) -> Socket {
  let mut request = url.into_client_request().unwrap();
  request.headers_mut().insert(
    tokio_tungstenite::tungstenite::http::header::AUTHORIZATION,
    format!("Bearer {token}").parse().unwrap(),
  );
  let (socket, response) = timeout(
    Duration::from_secs(5),
    tokio_tungstenite::connect_async(request),
  )
  .await
  .expect("connect did not time out")
  .expect("connect");
  assert_eq!(response.status().as_u16(), 101);
  socket
}

async fn recv_json(socket: &mut Socket) -> Value {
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
async fn recv_type(socket: &mut Socket, wanted: &str) -> Value {
  for _ in 0..32 {
    let frame = recv_json(socket).await;
    if frame["t"] == wanted {
      return frame;
    }
  }
  panic!("no {wanted} frame arrived");
}

async fn register_host(server: &Server, token: &str) -> Socket {
  let mut socket = connect(&format!("{}/api/hostd", server.ws_base()), token).await;
  let hello = recv_json(&mut socket).await;
  assert_eq!(hello["t"], "hello");
  assert_eq!(hello["protocol"], HOSTD_PROTOCOL);
  socket
    .send(Message::Text(
      json!({
        "t": "hello",
        "protocol": HOSTD_PROTOCOL,
        "instanceId": "instance-test",
        "platform": "windows",
        "capacity": 1
      })
      .to_string()
      .into(),
    ))
    .await
    .unwrap();
  socket
}

async fn wait_for_health(server: &Server, hosts: i64) {
  for _ in 0..100 {
    let response = server
      .http
      .get(format!("{}/health", server.base))
      .send()
      .await
      .unwrap();
    let body: Value = response.json().await.unwrap();
    // The desktop shows this on its settings card; a missing field is what
    // the first contract review found.
    assert_eq!(body["protocol"], fpbox_relay::RELAY_PROTOCOL);
    if body["hosts_online"].as_i64() == Some(hosts) {
      return;
    }
    tokio::time::sleep(Duration::from_millis(25)).await;
  }
  panic!("health never reported {hosts} hosts");
}

/// A background reader that keeps the newest SSE text and forwards chunks.
fn spawn_sse(server: &Server, token: &str) -> mpsc::UnboundedReceiver<String> {
  let (tx, rx) = mpsc::unbounded_channel();
  let url = format!("{}/api/remote-sessions/events", server.base);
  let request = server.http.get(url).bearer_auth(token);
  tokio::spawn(async move {
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), 200);
    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    while let Some(Ok(chunk)) = stream.next().await {
      buffer.push_str(&String::from_utf8_lossy(&chunk));
      let _ = tx.send(buffer.clone());
    }
  });
  rx
}

async fn wait_for_sse(rx: &mut mpsc::UnboundedReceiver<String>, needle: &str) -> String {
  for _ in 0..200 {
    match timeout(Duration::from_millis(250), rx.recv()).await {
      Ok(Some(buffer)) => {
        if buffer.contains(needle) {
          return buffer;
        }
      }
      Ok(None) => break,
      Err(_) => {}
    }
  }
  panic!("SSE never contained {needle:?}");
}

#[tokio::test]
async fn the_whole_session_lifecycle_runs_over_the_wire_the_desktop_already_speaks() {
  let server = Server::start().await;
  let (host_id, host_token) = server.pair_host("windows").await;
  let (_controller_id, controller_token) = server.pair_controller().await;
  let _ = host_id;

  let mut host_control = register_host(&server, &host_token).await;
  wait_for_health(&server, 1).await;

  let (status, hosts) = server
    .get_json("/api/remote-sessions/hosts", &controller_token)
    .await;
  assert_eq!(status, 200);
  assert_eq!(hosts["hosts"][0]["platform"], "windows");
  assert_eq!(hosts["hosts"][0]["active_sessions"], 0);

  let (status, quota) = server
    .get_json("/api/remote-sessions/quota", &controller_token)
    .await;
  assert_eq!(status, 200);
  assert_eq!(quota["source"], "local");
  assert_eq!(quota["unlimited"], true);
  assert_eq!(quota["hours_remaining"], Value::Null);

  let mut sse = spawn_sse(&server, &controller_token);
  let snapshot = wait_for_sse(&mut sse, "\"type\":\"snapshot\"").await;
  assert!(snapshot.contains("\"sessions\":"), "{snapshot}");

  let (status, outcome) = server
    .post_json(
      "/api/remote-sessions",
      &controller_token,
      json!({
        "profile_id": "profile-1",
        "platform": "windows",
        "url": "https://example.com",
        "idempotency_key": "run-remote:profile-1:attempt-1"
      }),
    )
    .await;
  assert_eq!(status, 202, "{outcome}");
  assert_eq!(outcome["status"], "provisioning");
  let session_id = outcome["session_id"].as_str().unwrap().to_string();

  // The host was told to start it.
  let start = recv_type(&mut host_control, "start").await;
  assert_eq!(start["t"], "start");
  assert_eq!(start["sessionId"], session_id.as_str());
  assert_eq!(start["profileId"], "profile-1");
  assert_eq!(start["url"], "https://example.com");

  // Before live, the descriptor is a retryable conflict.
  let (status, body) = server
    .get_json(
      &format!("/api/remote-sessions/{session_id}/cdp"),
      &controller_token,
    )
    .await;
  assert_eq!(status, 409);
  assert_eq!(body["code"], "REMOTE_SESSION_NOT_DRIVABLE");

  // Browser up; CDP ready; then the host data plane arrives. The relay alone
  // decides `live`, and only after the host said it can be driven.
  host_control
    .send(Message::Text(
      json!({
        "t": "state", "sessionId": session_id, "state": "ready", "cdpReady": true
      })
      .to_string()
      .into(),
    ))
    .await
    .unwrap();
  server
    .wait_for_state(&session_id, &controller_token, "ready")
    .await;

  let mut host_data = connect(
    &format!(
      "{}/api/relay?session_id={session_id}&role=host",
      server.ws_base()
    ),
    &host_token,
  )
  .await;
  server
    .wait_for_state(&session_id, &controller_token, "live")
    .await;

  let (status, descriptor) = server
    .get_json(
      &format!("/api/remote-sessions/{session_id}/cdp"),
      &controller_token,
    )
    .await;
  assert_eq!(status, 200, "{descriptor}");
  assert_eq!(descriptor["protocol"], "cdp-relay/1");
  assert_eq!(descriptor["auth"], "bearer");
  let ws_url = descriptor["ws_url"].as_str().unwrap().to_string();
  assert!(ws_url.contains("/api/relay?session_id="), "{ws_url}");
  assert!(ws_url.contains("role=controller"), "{ws_url}");

  let mut controller_data = connect(&ws_url, &controller_token).await;

  // Frames are copied verbatim in both directions.
  host_data
    .send(Message::Text(
      "{\"id\":1,\"method\":\"Browser.getVersion\"}"
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
  let echoed = timeout(Duration::from_secs(5), controller_data.next())
    .await
    .unwrap()
    .unwrap()
    .unwrap();
  assert_eq!(
    echoed.into_text().unwrap().as_str(),
    "{\"id\":1,\"method\":\"Browser.getVersion\"}"
  );

  controller_data
    .send(Message::Text(
      "{\"id\":2,\"method\":\"Target.getTargets\"}"
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
  let relayed = timeout(Duration::from_secs(5), host_data.next())
    .await
    .unwrap()
    .unwrap()
    .unwrap();
  assert_eq!(
    relayed.into_text().unwrap().as_str(),
    "{\"id\":2,\"method\":\"Target.getTargets\"}"
  );

  // The stream carried the live transition.
  let live = wait_for_sse(&mut sse, "\"state\":\"live\"").await;
  assert!(live.contains(&session_id), "{live}");

  // Stop: the host is told, the descriptor is gone, and the session is closed.
  assert_eq!(
    server
      .delete(
        &format!("/api/remote-sessions/{session_id}"),
        &controller_token
      )
      .await,
    200
  );
  let stop = recv_type(&mut host_control, "stop").await;
  assert_eq!(stop["t"], "stop");
  assert_eq!(stop["sessionId"], session_id.as_str());
  server
    .wait_for_state(&session_id, &controller_token, "closed")
    .await;
  let (status, body) = server
    .get_json(
      &format!("/api/remote-sessions/{session_id}/cdp"),
      &controller_token,
    )
    .await;
  assert_eq!(status, 404);
  assert_eq!(body["code"], "REMOTE_SESSION_NOT_FOUND");
  wait_for_sse(&mut sse, "\"type\":\"closed\"").await;
}

#[tokio::test]
async fn authentication_and_ownership_are_enforced_everywhere() {
  let server = Server::start().await;
  let (_, host_token) = server.pair_host("windows").await;
  let (_, owner_token) = server.pair_controller().await;
  let (_, other_token) = server.pair_controller().await;
  let mut host_control = register_host(&server, &host_token).await;
  wait_for_health(&server, 1).await;

  // No token, a host token, and an unknown token are all refused.
  let response = server
    .http
    .post(format!("{}/api/remote-sessions", server.base))
    .json(&json!({"profile_id":"p","platform":"windows"}))
    .send()
    .await
    .unwrap();
  assert_eq!(response.status(), 401);
  let (status, _) = server
    .post_json(
      "/api/remote-sessions",
      &host_token,
      json!({"profile_id":"p","platform":"windows"}),
    )
    .await;
  assert_eq!(status, 403);
  let (status, _) = server.get_json("/api/remote-sessions", "not-a-token").await;
  assert_eq!(status, 401);

  // Admin endpoints need the admin token.
  let response = server
    .http
    .post(format!("{}/api/pairing/codes", server.base))
    .json(&json!({"role":"host"}))
    .send()
    .await
    .unwrap();
  assert_eq!(response.status(), 401);

  // A session is invisible to (and unstoppable by) another controller.
  let (status, outcome) = server
    .post_json(
      "/api/remote-sessions",
      &owner_token,
      json!({"profile_id":"p","platform":"windows"}),
    )
    .await;
  assert_eq!(status, 202);
  let session_id = outcome["session_id"].as_str().unwrap().to_string();
  let _ = recv_type(&mut host_control, "start").await;
  let (status, _) = server
    .get_json(&format!("/api/remote-sessions/{session_id}"), &other_token)
    .await;
  assert_eq!(status, 404);
  assert_eq!(
    server
      .delete(&format!("/api/remote-sessions/{session_id}"), &other_token)
      .await,
    404
  );
  let (status, _) = server
    .get_json(
      &format!("/api/remote-sessions/{session_id}/cdp"),
      &other_token,
    )
    .await;
  assert_eq!(status, 404);
}

#[tokio::test]
async fn a_start_with_no_online_host_of_the_platform_is_no_capacity() {
  let server = Server::start().await;
  let (_, controller_token) = server.pair_controller().await;
  let (status, body) = server
    .post_json(
      "/api/remote-sessions",
      &controller_token,
      json!({"profile_id":"p","platform":"macos"}),
    )
    .await;
  assert_eq!(status, 503);
  assert_eq!(body["code"], "REMOTE_NO_CAPACITY");

  // A host online for another platform does not help.
  let (_, host_token) = server.pair_host("windows").await;
  let _host = register_host(&server, &host_token).await;
  wait_for_health(&server, 1).await;
  let (status, body) = server
    .post_json(
      "/api/remote-sessions",
      &controller_token,
      json!({"profile_id":"p","platform":"macos"}),
    )
    .await;
  assert_eq!(status, 503);
  assert_eq!(body["code"], "REMOTE_NO_CAPACITY");

  let (hosts_status, hosts) = server
    .get_json("/api/remote-sessions/hosts", &controller_token)
    .await;
  assert_eq!(hosts_status, 200);
  assert_eq!(hosts["hosts"][0]["platform"], "windows");
}

#[tokio::test]
async fn a_pairing_code_is_single_use_and_tied_to_its_role() {
  let server = Server::start().await;
  let code = server.mint("host").await;

  // Wrong role: refused, and it counts as a failed attempt.
  let response = server
    .http
    .post(format!("{}/api/pairing/redeem", server.base))
    .json(&json!({"code": code, "role": "controller", "name": "x"}))
    .send()
    .await
    .unwrap();
  assert_eq!(response.status(), 400);
  let body: Value = response.json().await.unwrap();
  assert_eq!(body["code"], "PAIRING_CODE_INVALID");

  // Correct role: accepted once.
  let (_, token) = server.redeem(&code, "host", "windows").await;
  assert!(token.starts_with("fprh_"));

  // Again: refused.
  let response = server
    .http
    .post(format!("{}/api/pairing/redeem", server.base))
    .json(&json!({"code": code, "role": "host", "name": "x"}))
    .send()
    .await
    .unwrap();
  assert_eq!(response.status(), 400);
}

#[tokio::test]
async fn the_code_is_read_back_the_way_a_person_would_type_it() {
  let server = Server::start().await;
  let code = server.mint("controller").await;
  let typed = format!(
    "{}-{}-{}",
    code[0..2].to_lowercase(),
    code[2..5].to_lowercase(),
    code[5..].to_lowercase()
  );
  let (controller_id, token) = server.redeem(&typed, "controller", "").await;
  assert!(!controller_id.is_empty());
  assert!(token.starts_with("fprc_"));
}

#[tokio::test]
async fn revoking_a_host_fails_its_sessions_and_hangs_up_the_host() {
  let server = Server::start().await;
  let (host_id, host_token) = server.pair_host("windows").await;
  let (_, controller_token) = server.pair_controller().await;
  let mut host_control = register_host(&server, &host_token).await;
  wait_for_health(&server, 1).await;

  let (status, outcome) = server
    .post_json(
      "/api/remote-sessions",
      &controller_token,
      json!({"profile_id":"p","platform":"windows"}),
    )
    .await;
  assert_eq!(status, 202);
  let session_id = outcome["session_id"].as_str().unwrap().to_string();
  let _ = recv_type(&mut host_control, "start").await;

  assert_eq!(
    server.delete(&format!("/api/hosts/{host_id}"), ADMIN).await,
    204
  );
  server
    .wait_for_state(&session_id, &controller_token, "error")
    .await;
  let (_, session) = server
    .get_json(
      &format!("/api/remote-sessions/{session_id}"),
      &controller_token,
    )
    .await;
  assert_eq!(session["close_reason"], "host_revoked");

  // The host token no longer authenticates.
  let (status, _) = server
    .get_json("/api/remote-sessions/hosts", &host_token)
    .await;
  assert_eq!(status, 401);
  wait_for_health(&server, 0).await;
}

#[tokio::test]
async fn a_second_controller_attachment_is_refused_while_one_holds_the_session() {
  let server = Server::start().await;
  let (_, host_token) = server.pair_host("windows").await;
  let (_, controller_token) = server.pair_controller().await;
  let mut host_control = register_host(&server, &host_token).await;
  wait_for_health(&server, 1).await;

  let (_, outcome) = server
    .post_json(
      "/api/remote-sessions",
      &controller_token,
      json!({"profile_id":"p","platform":"windows"}),
    )
    .await;
  let session_id = outcome["session_id"].as_str().unwrap().to_string();
  let _ = recv_type(&mut host_control, "start").await;
  host_control
    .send(Message::Text(
      json!({"t":"state","sessionId":session_id,"state":"ready","cdpReady":true})
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
  let _host_data = connect(
    &format!(
      "{}/api/relay?session_id={session_id}&role=host",
      server.ws_base()
    ),
    &host_token,
  )
  .await;
  server
    .wait_for_state(&session_id, &controller_token, "live")
    .await;

  let url = format!(
    "{}/api/relay?session_id={session_id}&role=controller",
    server.ws_base()
  );
  let _first = connect(&url, &controller_token).await;
  let mut second = connect(&url, &controller_token).await;
  // The duplicate is closed with 1013 rather than served a second pump.
  let closed = timeout(Duration::from_secs(5), async {
    loop {
      match second.next().await {
        Some(Ok(Message::Close(frame))) => return frame,
        Some(Ok(_)) => continue,
        _ => return None,
      }
    }
  })
  .await
  .expect("the duplicate was closed");
  let frame = closed.expect("a close frame, not a drop");
  assert_eq!(u16::from(frame.code), 1013);
}
