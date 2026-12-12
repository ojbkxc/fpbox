//! The host daemon against a fake relay, end to end.
//!
//! A real fingerprint browser is left to the verifier; what this test proves is
//! the part CI can: the daemon dials out, says who it is, accepts an
//! assignment, opens its data socket, carries opaque frames, honours stop, and
//! reports each transition over the control link. Frames echo in `--dry-run`,
//! so no browser binary is needed.

use futures_util::{SinkExt, StreamExt};
use relay_protocol::{HOSTD_PROTOCOL, RelayToHost};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

type ServerSocket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

#[tokio::test]
async fn a_host_registers_takes_an_assignment_and_echoes_cdp() {
  let dir = tempdir();
  let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
  let addr = listener.local_addr().unwrap();

  let (data_tx, data_rx) = mpsc::channel::<ServerSocket>(4);
  let (result_tx, mut result_rx) = mpsc::channel::<Result<(), String>>(1);
  tokio::spawn(fake_relay(listener, data_tx, data_rx, result_tx));

  let config = fpbox_hostd::HostdConfig {
    relay_url: format!("http://{addr}"),
    pair_code: None,
    device_token: Some("fprh_test".into()),
    name: "test-host".into(),
    platform: "windows".into(),
    capacity: 2,
    profile_dir: dir.join("profiles"),
    browser: fpbox_hostd::BrowserChoice::DryRun,
    state_dir: dir.join("state"),
  };
  let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
  let run = tokio::spawn(fpbox_hostd::run_until(config, stop_rx));

  let outcome = timeout(Duration::from_secs(20), result_rx.recv())
    .await
    .expect("the fake relay finished in time")
    .expect("the fake relay reported an outcome");

  let _ = stop_tx.send(true);
  let _ = timeout(Duration::from_secs(10), run).await;
  std::fs::remove_dir_all(&dir).ok();

  if let Err(e) = outcome {
    panic!("{e}");
  }
}

async fn fake_relay(
  listener: TcpListener,
  data_tx: mpsc::Sender<ServerSocket>,
  data_rx: mpsc::Receiver<ServerSocket>,
  result_tx: mpsc::Sender<Result<(), String>>,
) {
  let data_rx = Arc::new(Mutex::new(Some(data_rx)));
  loop {
    let Ok((stream, _)) = listener.accept().await else {
      return;
    };
    let data_tx = data_tx.clone();
    let data_rx = Arc::clone(&data_rx);
    let result_tx = result_tx.clone();
    tokio::spawn(async move {
      let path = Arc::new(Mutex::new(String::new()));
      let seen = Arc::clone(&path);
      let on_request =
        move |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
              response: tokio_tungstenite::tungstenite::handshake::server::Response|
              -> Result<
          tokio_tungstenite::tungstenite::handshake::server::Response,
          tokio_tungstenite::tungstenite::handshake::server::ErrorResponse,
        > {
          *seen.lock().unwrap() = request.uri().path().to_string();
          Ok(response)
        };
      let mut socket = match tokio_tungstenite::accept_hdr_async(stream, on_request).await {
        Ok(socket) => socket,
        Err(_) => return,
      };
      let path = path.lock().unwrap().clone();
      match path.as_str() {
        "/api/hostd" => {
          let receiver = data_rx.lock().unwrap().take();
          let outcome = match receiver {
            Some(receiver) => assertions(&mut socket, receiver).await,
            None => Err("a second control connection arrived".to_string()),
          };
          let _ = result_tx.send(outcome).await;
        }
        "/api/relay" => {
          let _ = data_tx.send(socket).await;
        }
        other => {
          let _ = result_tx
            .send(Err(format!("unexpected path {other}")))
            .await;
        }
      }
    });
  }
}

async fn assertions(
  control: &mut ServerSocket,
  data_rx: mpsc::Receiver<ServerSocket>,
) -> Result<(), String> {
  control
    .send(Message::Text(
      serde_json::to_string(&RelayToHost::Hello {
        protocol: HOSTD_PROTOCOL.to_string(),
      })
      .unwrap()
      .into(),
    ))
    .await
    .map_err(|e| format!("greet: {e}"))?;

  let hello = recv_until(control, "hello").await?;
  if hello["protocol"] != HOSTD_PROTOCOL {
    return Err(format!("host protocol: {hello}"));
  }
  if hello["platform"] != "windows" {
    return Err(format!("host platform: {hello}"));
  }
  if hello["capacity"] != 2 {
    return Err(format!("host capacity: {hello}"));
  }
  if hello["instanceId"].as_str().unwrap_or("").len() != 32 {
    return Err(format!("instance id: {hello}"));
  }

  control
    .send(Message::Text(
      serde_json::to_string(&RelayToHost::Start {
        session_id: "s1".into(),
        profile_id: "p1".into(),
        platform: Some("windows".into()),
        url: None,
      })
      .unwrap()
      .into(),
    ))
    .await
    .map_err(|e| format!("assign: {e}"))?;

  // Browser up, not yet attachable.
  expect_state(control, "ready", false).await?;
  let mut data = timeout(Duration::from_secs(10), wait_for_data(data_rx))
    .await
    .map_err(|_| "the host never opened its data socket".to_string())??;
  // Attachable now.
  expect_state(control, "ready", true).await?;

  // A frame from the relay comes back verbatim (dry-run echoes).
  data
    .send(Message::Text(
      "{\"id\":7,\"method\":\"Browser.getVersion\"}"
        .to_string()
        .into(),
    ))
    .await
    .map_err(|e| format!("data send: {e}"))?;
  let echo = timeout(Duration::from_secs(5), data.next())
    .await
    .map_err(|_| "no echo arrived".to_string())?
    .ok_or_else(|| "the data socket closed".to_string())?
    .map_err(|e| format!("echo: {e}"))?;
  let Message::Text(text) = echo else {
    return Err("the echo was not text".to_string());
  };
  if text.as_str() != "{\"id\":7,\"method\":\"Browser.getVersion\"}" {
    return Err(format!("the echo was altered: {text}"));
  }

  control
    .send(Message::Text(
      serde_json::to_string(&RelayToHost::Stop {
        session_id: "s1".into(),
      })
      .unwrap()
      .into(),
    ))
    .await
    .map_err(|e| format!("stop: {e}"))?;
  expect_state(control, "closed", false).await?;
  Ok(())
}

async fn wait_for_data(mut receiver: mpsc::Receiver<ServerSocket>) -> Result<ServerSocket, String> {
  receiver
    .recv()
    .await
    .ok_or_else(|| "the fake relay stopped accepting".to_string())
}

async fn recv_json(socket: &mut ServerSocket) -> Result<serde_json::Value, String> {
  loop {
    let message = timeout(Duration::from_secs(10), socket.next())
      .await
      .map_err(|_| "the host went quiet".to_string())?
      .ok_or_else(|| "the host hung up".to_string())?
      .map_err(|e| format!("host frame: {e}"))?;
    if let Message::Text(text) = message {
      return serde_json::from_str(text.as_str()).map_err(|e| format!("decode: {e}"));
    }
  }
}

async fn recv_until(socket: &mut ServerSocket, wanted: &str) -> Result<serde_json::Value, String> {
  for _ in 0..64 {
    let frame = recv_json(socket).await?;
    if frame["t"] == wanted {
      return Ok(frame);
    }
  }
  Err(format!("no {wanted} frame arrived"))
}

async fn expect_state(
  socket: &mut ServerSocket,
  wanted: &str,
  cdp_ready: bool,
) -> Result<(), String> {
  for _ in 0..64 {
    let frame = recv_json(socket).await?;
    if frame["t"] == "state"
      && frame["sessionId"] == "s1"
      && frame["state"] == wanted
      && frame["cdpReady"] == cdp_ready
    {
      return Ok(());
    }
  }
  Err(format!("no state {wanted} cdpReady={cdp_ready} arrived"))
}

fn tempdir() -> PathBuf {
  let mut suffix = String::new();
  for _ in 0..8 {
    suffix.push_str(&format!("{:02x}", rand::random::<u8>()));
  }
  let dir = std::env::temp_dir().join(format!("fpbox-hostd-e2e-{suffix}"));
  std::fs::create_dir_all(&dir).unwrap();
  dir
}
