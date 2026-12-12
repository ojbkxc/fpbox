//! The MCP bridge and the streamable-HTTP surface, driven end to end.
//!
//! A fake desktop speaks `donut-mcp-bridge/1`; an HTTP client presents a local
//! `dmk_` key. Between them the relay must forward JSON-RPC verbatim, map every
//! result status to its HTTP meaning, hold one slot per controller, and keep
//! the local key store honest.

mod common;

use common::{Server, Socket, connect_with_headers, recv_type};
use futures_util::{SinkExt, StreamExt};
use relay_protocol::mcp::MCP_BRIDGE_PROTOCOL;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

async fn connect_desktop(server: &Server, token: &str, instance: &str) -> Socket {
  connect_with_headers(
    &format!("{}/api/mcp-bridge", server.ws_base()),
    token,
    &[
      ("x-donut-instance", instance),
      ("x-donut-protocol", MCP_BRIDGE_PROTOCOL),
    ],
  )
  .await
  .unwrap_or_else(|e| panic!("desktop connect: {e}"))
}

async fn recv_close(socket: &mut Socket) -> (u16, String) {
  loop {
    let message = timeout(Duration::from_secs(5), socket.next())
      .await
      .expect("close in time")
      .expect("socket stayed open")
      .expect("valid frame");
    if let Message::Close(Some(frame)) = message {
      return (u16::from(frame.code), frame.reason.to_string());
    }
  }
}

#[allow(clippy::too_many_arguments)]
async fn relayed_call(
  server: &Server,
  key: &str,
  desktop: &mut Socket,
  payload: Value,
  status: &str,
  result_payload: Option<Value>,
  retry_after: Option<u64>,
) -> (u16, Option<String>, Value) {
  let request = server
    .http
    .post(format!("{}/api/mcp", server.base))
    .bearer_auth(key)
    .json(&payload)
    .send();
  let handle = tokio::spawn(async move {
    let response = request.await.expect("http response");
    let status = response.status().as_u16();
    let retry = response
      .headers()
      .get("retry-after")
      .and_then(|value| value.to_str().ok())
      .map(str::to_string);
    let text = response.text().await.unwrap_or_default();
    (status, retry, text)
  });
  let frame = recv_type(desktop, "rpc").await;
  assert_eq!(
    frame["payload"], payload,
    "the JSON-RPC document must be forwarded verbatim"
  );
  let cid = frame["cid"].as_str().expect("a cid").to_string();
  let mut reply = json!({"t": "result", "cid": cid, "status": status});
  if let Some(payload) = result_payload {
    reply["payload"] = payload;
  }
  if let Some(seconds) = retry_after {
    reply["retryAfter"] = json!(seconds);
  }
  desktop
    .send(Message::Text(reply.to_string().into()))
    .await
    .unwrap();
  let (status, retry, text) = handle.await.unwrap();
  (
    status,
    retry,
    serde_json::from_str(&text).unwrap_or(Value::Null),
  )
}

#[tokio::test]
async fn the_mcp_surface_relays_json_rpc_and_maps_every_status() {
  let server = Server::start().await;
  let (_controller_id, controller_token) = server.pair_controller().await;

  let (status, key_body) = server
    .post_json(
      "/api/mcp/keys",
      &controller_token,
      json!({ "name": "agent" }),
    )
    .await;
  assert_eq!(status, 201, "{key_body}");
  let key = key_body["key"].as_str().unwrap().to_string();
  assert!(key.starts_with("dmk_"));
  let key_id = key_body["id"].as_str().unwrap().to_string();
  // The desktop's `McpKeyGrant` names this field `token_prefix`; the local
  // relay must answer the same spelling or its mint cannot be decoded.
  assert_eq!(key_body["token_prefix"], &key[..12]);
  assert!(key_body.get("prefix").is_none());

  let (status, keys) = server.get_json("/api/mcp/keys", &controller_token).await;
  assert_eq!(status, 200);
  assert_eq!(keys["keys"][0]["token_prefix"], &key[..12]);

  let (status, before) = server.get_json("/api/mcp/status", &controller_token).await;
  assert_eq!(status, 200);
  assert_eq!(before["connected"], false);

  let mut desktop = connect_desktop(&server, &controller_token, "inst-1").await;
  let hello = recv_type(&mut desktop, "hello").await;
  assert_eq!(hello["protocol"], MCP_BRIDGE_PROTOCOL);
  assert_eq!(hello["instanceId"], "inst-1");

  let (status, after) = server.get_json("/api/mcp/status", &controller_token).await;
  assert_eq!(status, 200);
  assert_eq!(after["connected"], true);
  assert_eq!(after["instance_id"], "inst-1");

  // A normal answer.
  let (http, retry, body) = relayed_call(
    &server,
    &key,
    &mut desktop,
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    "ok",
    Some(json!({"jsonrpc": "2.0", "id": 1, "result": {"tools": []}})),
    None,
  )
  .await;
  assert_eq!(http, 200);
  assert_eq!(body["result"]["tools"], json!([]));
  assert!(retry.is_none());

  // A notification is accepted, not answered.
  let notification = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
  let (http, _, _) = relayed_call(
    &server,
    &key,
    &mut desktop,
    notification,
    "accepted",
    None,
    None,
  )
  .await;
  assert_eq!(http, 202);

  // The seven statuses reach the HTTP client as their meanings.
  for (name, expected) in [
    ("tooLarge", 413_u16),
    ("unknownSession", 404),
    ("badRequest", 400),
    ("busy", 503),
  ] {
    let payload = json!({"jsonrpc": "2.0", "id": name, "method": "m"});
    let (http, _, body) =
      relayed_call(&server, &key, &mut desktop, payload, name, None, None).await;
    assert_eq!(http, expected, "{name}: {body}");
  }
  let payload = json!({"jsonrpc": "2.0", "id": 7, "method": "m"});
  let (http, retry, _) = relayed_call(
    &server,
    &key,
    &mut desktop,
    payload,
    "rateLimited",
    None,
    Some(42),
  )
  .await;
  assert_eq!(http, 429);
  assert_eq!(retry.as_deref(), Some("42"));

  // Ending an MCP session reaches the desktop as `endSession`.
  let response = server
    .http
    .delete(format!("{}/api/mcp", server.base))
    .bearer_auth(&key)
    .header("mcp-session-id", "mcp-session-1")
    .send()
    .await
    .unwrap();
  assert_eq!(response.status().as_u16(), 204);
  let ended = recv_type(&mut desktop, "endSession").await;
  assert_eq!(ended["sessionId"], "mcp-session-1");

  // A controller token is not an MCP key, and a revoked key stops working.
  let (http, _) = server
    .post_json(
      "/api/mcp",
      &controller_token,
      json!({"jsonrpc": "2.0", "id": 1, "method": "m"}),
    )
    .await;
  assert_eq!(http, 401);
  assert_eq!(
    server
      .delete(&format!("/api/mcp/keys/{key_id}"), &controller_token)
      .await,
    204
  );
  let (http, _) = server
    .post_json(
      "/api/mcp",
      &key,
      json!({"jsonrpc": "2.0", "id": 2, "method": "m"}),
    )
    .await;
  assert_eq!(http, 401);

  // One desktop per controller: a different instance is told the slot is
  // taken; the same instance reconnecting replaces its older socket.
  let mut intruder = connect_desktop(&server, &controller_token, "inst-2").await;
  let (code, reason) = recv_close(&mut intruder).await;
  assert_eq!(code, 1008);
  assert!(reason.contains("slot"), "{reason}");

  let mut replacement = connect_desktop(&server, &controller_token, "inst-1").await;
  let (code, reason) = recv_close(&mut desktop).await;
  assert_eq!(code, 1000);
  assert!(reason.contains("replaced"), "{reason}");
  let hello = recv_type(&mut replacement, "hello").await;
  assert_eq!(hello["instanceId"], "inst-1");
}

#[tokio::test]
async fn the_bridge_refuses_more_calls_than_it_accepts() {
  let server = Server::start().await;
  let (_controller_id, controller_token) = server.pair_controller().await;
  let (status, key_body) = server
    .post_json("/api/mcp/keys", &controller_token, json!({"name": "agent"}))
    .await;
  assert_eq!(status, 201);
  let key = key_body["key"].as_str().unwrap().to_string();

  let mut desktop = connect_desktop(&server, &controller_token, "inst-1").await;
  let _ = recv_type(&mut desktop, "hello").await;

  let mut handles = Vec::new();
  for id in 0..8 {
    let http = server.http.clone();
    let base = server.base.clone();
    let key = key.clone();
    handles.push(tokio::spawn(async move {
      let response = http
        .post(format!("{base}/api/mcp"))
        .bearer_auth(key)
        .json(&json!({"jsonrpc": "2.0", "id": id, "method": "m"}))
        .send()
        .await
        .expect("call");
      response.status().as_u16()
    }));
  }
  let mut cids = Vec::new();
  for _ in 0..8 {
    let frame = recv_type(&mut desktop, "rpc").await;
    cids.push((
      frame["cid"].as_str().unwrap().to_string(),
      frame["payload"]["id"].as_i64().unwrap(),
    ));
  }

  // The ninth is refused while eight are outstanding.
  let (http, body) = server
    .post_json(
      "/api/mcp",
      &key,
      json!({"jsonrpc": "2.0", "id": 99, "method": "m"}),
    )
    .await;
  assert_eq!(http, 503);
  assert_eq!(body["code"], "MCP_REMOTE_BUSY");

  for (cid, id) in cids {
    let reply = json!({
      "t": "result",
      "cid": cid,
      "status": "ok",
      "payload": {"jsonrpc": "2.0", "id": id, "result": {"ok": true}}
    });
    desktop
      .send(Message::Text(reply.to_string().into()))
      .await
      .unwrap();
  }
  for handle in handles {
    assert_eq!(handle.await.unwrap(), 200);
  }
}

#[tokio::test]
async fn a_toolsets_query_rides_along_with_the_relayed_call() {
  let server = Server::start().await;
  let (_controller_id, controller_token) = server.pair_controller().await;
  let (status, key_body) = server
    .post_json("/api/mcp/keys", &controller_token, json!({"name": "agent"}))
    .await;
  assert_eq!(status, 201);
  let key = key_body["key"].as_str().unwrap().to_string();

  let mut desktop = connect_desktop(&server, &controller_token, "inst-1").await;
  let _ = recv_type(&mut desktop, "hello").await;

  // The installer writes `?toolsets=core,web` into agent configs; the desktop
  // filters its tool list by the groups the cloud forwards with each call.
  let request = server
    .http
    .post(format!("{}/api/mcp?toolsets=core,,web", server.base))
    .bearer_auth(&key)
    .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
    .send();
  let handle = tokio::spawn(async move { request.await.expect("http").status().as_u16() });
  let frame = recv_type(&mut desktop, "rpc").await;
  assert_eq!(frame["toolsets"], json!(["core", "web"]), "{frame}");
  let cid = frame["cid"].as_str().unwrap().to_string();
  desktop
    .send(Message::Text(
      json!({"t": "result", "cid": cid, "status": "ok"})
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
  assert_eq!(handle.await.unwrap(), 200);

  // No query: no restriction, and no empty field on the frame either.
  let request = server
    .http
    .post(format!("{}/api/mcp", server.base))
    .bearer_auth(&key)
    .json(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
    .send();
  let handle = tokio::spawn(async move { request.await.expect("http").status().as_u16() });
  let frame = recv_type(&mut desktop, "rpc").await;
  assert!(frame.get("toolsets").is_none(), "{frame}");
  let cid = frame["cid"].as_str().unwrap().to_string();
  desktop
    .send(Message::Text(
      json!({"t": "result", "cid": cid, "status": "ok"})
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
  assert_eq!(handle.await.unwrap(), 200);
}

#[tokio::test]
async fn an_http_only_client_is_told_the_desktop_is_offline() {
  let server = Server::start().await;
  let (_controller_id, controller_token) = server.pair_controller().await;
  let (status, key_body) = server
    .post_json("/api/mcp/keys", &controller_token, json!({"name": "agent"}))
    .await;
  assert_eq!(status, 201);
  let key = key_body["key"].as_str().unwrap().to_string();
  let (http, body) = server
    .post_json(
      "/api/mcp",
      &key,
      json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;
  assert_eq!(http, 503);
  assert_eq!(body["code"], "MCP_REMOTE_OFFLINE");
}
