//! The control loop: dial out, register, accept assignments, heartbeat.
//!
//! Nothing listens here. Every connection is outbound, which is the whole
//! security argument: no inbound firewall hole, and a token that leaks cannot
//! be used to reach this machine — only to impersonate it toward the relay.
//! Reconnects back off exponentially; when the control link drops, the sessions
//! it was serving are stopped, because the relay has already failed them.

use crate::args::BrowserChoice;
use crate::instance::instance_id;
use crate::net;
use crate::session::{SessionConfig, SessionRequest, run_session};
use futures_util::{SinkExt, StreamExt};
use relay_protocol::{HOSTD_PROTOCOL, HostToRelay, RelayToHost};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

const BACKOFF_BASE_SECS: u64 = 1;
const BACKOFF_MAX_SECS: u64 = 60;
const SESSION_DRAIN: Duration = Duration::from_secs(10);

pub struct ClientConfig {
  pub relay_ws_base: String,
  pub token: String,
  pub name: String,
  pub platform: String,
  pub capacity: u32,
  pub profile_dir: PathBuf,
  pub browser: BrowserChoice,
  pub state_dir: PathBuf,
}

/// Run until `stop` flips true. A dropped link is retried, not fatal.
pub async fn run_forever(config: ClientConfig, mut stop: watch::Receiver<bool>) {
  let mut backoff = BACKOFF_BASE_SECS;
  loop {
    if *stop.borrow() {
      return;
    }
    match pump_once(&config, &mut stop).await {
      Ok(()) => backoff = BACKOFF_BASE_SECS,
      Err(e) => tracing::warn!(error = %e, "relay control link ended; reconnecting"),
    }
    if *stop.borrow() {
      return;
    }
    tokio::select! {
      _ = tokio::time::sleep(Duration::from_secs(backoff)) => {}
      _ = stop.changed() => return,
    }
    backoff = (backoff * 2).min(BACKOFF_MAX_SECS);
  }
}

async fn send_frame(
  sink: &mut futures_util::stream::SplitSink<net::Socket, Message>,
  frame: &HostToRelay,
) -> Result<(), String> {
  let text = serde_json::to_string(frame).map_err(|e| format!("encode frame: {e}"))?;
  sink
    .send(Message::Text(text.into()))
    .await
    .map_err(|e| format!("send: {e}"))
}

async fn pump_once(config: &ClientConfig, stop: &mut watch::Receiver<bool>) -> Result<(), String> {
  let instance = instance_id(&config.state_dir)
    .map_err(|e| format!("instance id {}: {e}", config.state_dir.display()))?;
  let url = format!("{}/api/hostd", config.relay_ws_base);
  let socket = net::connect_ws(&url, Some(&config.token)).await?;
  tracing::info!(relay = %config.relay_ws_base, "host control link open");
  let (mut sink, mut stream) = socket.split();

  send_frame(
    &mut sink,
    &HostToRelay::Hello {
      protocol: HOSTD_PROTOCOL.to_string(),
      instance_id: instance,
      platform: config.platform.clone(),
      host_name: Some(config.name.clone()),
      capacity: Some(config.capacity),
    },
  )
  .await?;

  let (reports_tx, mut reports_rx) = mpsc::channel::<HostToRelay>(64);
  let (done_tx, mut done_rx) = mpsc::channel::<String>(16);
  let mut sessions: HashMap<String, (watch::Sender<bool>, tokio::task::JoinHandle<()>)> =
    HashMap::new();

  let result = loop {
    tokio::select! {
      _ = stop.changed() => break Ok(()),
      outgoing = reports_rx.recv() => match outgoing {
        Some(frame) => {
          if let Err(e) = send_frame(&mut sink, &frame).await {
            break Err(e);
          }
        }
        None => break Ok(()),
      },
      finished = done_rx.recv() => {
        if let Some(session_id) = finished
          && let Some((_, handle)) = sessions.remove(&session_id)
        {
          handle.abort();
        }
      },
      incoming = stream.next() => match incoming {
        Some(Ok(Message::Text(text))) => {
          match serde_json::from_str::<RelayToHost>(text.as_str()) {
            Ok(RelayToHost::Hello { protocol }) => {
              if protocol != HOSTD_PROTOCOL {
                break Err(format!("the relay speaks {protocol:?}, this host speaks {HOSTD_PROTOCOL:?}"));
              }
              tracing::info!(relay = %config.relay_ws_base, "relay greeted the host");
            }
            Ok(RelayToHost::Start {
              session_id,
              profile_id,
              url,
              ..
            }) => {
              if sessions.contains_key(&session_id) {
                tracing::warn!(session = %session_id, "duplicate start ignored");
                continue;
              }
              tracing::info!(session = %session_id, profile = %profile_id, "session assigned");
              let (session_stop_tx, session_stop_rx) = watch::channel(false);
              let session_config = SessionConfig {
                relay_ws_base: config.relay_ws_base.clone(),
                token: config.token.clone(),
                profile_dir: config.profile_dir.clone(),
                browser: config.browser.clone(),
              };
              let request = SessionRequest {
                session_id: session_id.clone(),
                profile_id,
                url,
              };
              let reports = reports_tx.clone();
              let done = done_tx.clone();
              let handle = tokio::spawn(run_session(
                session_config,
                request,
                reports,
                session_stop_rx,
                done,
              ));
              sessions.insert(session_id, (session_stop_tx, handle));
            }
            Ok(RelayToHost::Stop { session_id }) => {
              if let Some((stop_tx, _)) = sessions.get(&session_id) {
                let _ = stop_tx.send(true);
              }
            }
            Ok(RelayToHost::Ping) => {
              let _ = reports_tx.send(HostToRelay::Pong).await;
            }
            Err(_) => {
              // Forward compatibility: one unknown frame must not tear down
              // the control link.
              tracing::debug!("unknown relay control frame ignored");
            }
          }
        }
        Some(Ok(Message::Ping(payload))) => {
          let _ = sink.send(Message::Pong(payload)).await;
        }
        Some(Ok(Message::Pong(_))) => {}
        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
          break Err("the relay closed the control link".to_string());
        }
        _ => {}
      },
    }
  };

  // Whatever ended the link, the sessions it carried have no relay to serve.
  for (stop_tx, _) in sessions.values() {
    let _ = stop_tx.send(true);
  }
  let mut remaining = sessions.len();
  let drain = tokio::time::sleep(SESSION_DRAIN);
  tokio::pin!(drain);
  while remaining > 0 {
    tokio::select! {
      _ = &mut drain => break,
      finished = done_rx.recv() => match finished {
        Some(_) => remaining -= 1,
        None => break,
      },
    }
  }
  for (_, (_, handle)) in sessions {
    handle.abort();
  }
  result
}
