//! One session: check the exit, start a browser, carry CDP frames.
//!
//! The daemon is a dumb pipe on purpose. The relay decides when a session may
//! be announced live; the host reports what its own browser is doing and never
//! invents readiness. Frames from the relay go to the browser untouched, and
//! frames from the browser go back the same way.

use crate::args::BrowserChoice;
use crate::browser::Browser;
use crate::exit_rules::{ExitVerdict, check_profile_exit};
use crate::net;
use futures_util::{SinkExt, StreamExt};
use relay_protocol::{HostToRelay, SessionState};
use std::path::PathBuf;
use tokio::sync::{mpsc, watch};

pub struct SessionRequest {
  pub session_id: String,
  pub profile_id: String,
  pub url: Option<String>,
}

pub struct SessionConfig {
  /// `ws://host:port`, no trailing slash.
  pub relay_ws_base: String,
  pub token: String,
  pub profile_dir: PathBuf,
  pub browser: BrowserChoice,
}

enum SessionEnd {
  Stopped,
  Failed {
    close_reason: &'static str,
    code: &'static str,
  },
}

async fn report(
  reports: &mpsc::Sender<HostToRelay>,
  session_id: &str,
  state: SessionState,
  cdp_ready: bool,
  close_reason: Option<&str>,
  code: Option<&str>,
) -> bool {
  reports
    .send(HostToRelay::State {
      session_id: session_id.to_string(),
      state,
      cdp_ready,
      close_reason: close_reason.map(str::to_string),
      code: code.map(str::to_string),
    })
    .await
    .is_ok()
}

/// Run one assigned session until it stops, fails, or the relay link dies.
pub async fn run_session(
  config: SessionConfig,
  request: SessionRequest,
  reports: mpsc::Sender<HostToRelay>,
  mut stop: watch::Receiver<bool>,
  done: mpsc::Sender<String>,
) {
  let session_id = request.session_id.clone();
  let end = run_inner(&config, &request, &reports, &mut stop).await;
  match end {
    SessionEnd::Stopped => {
      report(
        &reports,
        &session_id,
        SessionState::Closed,
        false,
        Some("stopped_by_user"),
        None,
      )
      .await;
    }
    SessionEnd::Failed { close_reason, code } => {
      report(
        &reports,
        &session_id,
        SessionState::Error,
        false,
        Some(close_reason),
        Some(code),
      )
      .await;
    }
  }
  let _ = done.send(session_id).await;
}

async fn run_inner(
  config: &SessionConfig,
  request: &SessionRequest,
  reports: &mpsc::Sender<HostToRelay>,
  stop: &mut watch::Receiver<bool>,
) -> SessionEnd {
  if *stop.borrow() {
    return SessionEnd::Stopped;
  }
  let profile_path = config.profile_dir.join(&request.profile_id);
  if let ExitVerdict::Refused { code, detail } = check_profile_exit(&profile_path) {
    tracing::warn!(
      session = %request.session_id,
      profile = %request.profile_id,
      detail = %detail,
      "session refused: the profile's exit is not remotely reachable"
    );
    return SessionEnd::Failed {
      close_reason: "exit_not_remote",
      code,
    };
  }

  let browser = match Browser::launch(&config.browser, &profile_path, request.url.as_deref()).await
  {
    Ok(browser) => browser,
    Err(e) => {
      tracing::warn!(session = %request.session_id, error = %e, "browser launch failed");
      return SessionEnd::Failed {
        close_reason: "launch_failed",
        code: "LOCAL_BROWSER_UNAVAILABLE",
      };
    }
  };
  report(
    reports,
    &request.session_id,
    SessionState::Ready,
    false,
    None,
    None,
  )
  .await;

  let mut cdp = match browser.cdp_url() {
    Some(url) => match net::connect_ws(url, None).await {
      Ok(socket) => Some(socket),
      Err(e) => {
        tracing::warn!(session = %request.session_id, error = %e, "CDP connect failed");
        browser.close().await;
        return SessionEnd::Failed {
          close_reason: "browser_closed",
          code: "CDP_UNREACHABLE",
        };
      }
    },
    None => None,
  };

  let data_url = format!(
    "{}/api/relay?session_id={}&role=host",
    config.relay_ws_base, request.session_id
  );
  let data = match net::connect_ws(&data_url, Some(&config.token)).await {
    Ok(socket) => socket,
    Err(e) => {
      tracing::warn!(session = %request.session_id, error = %e, "relay data link failed");
      browser.close().await;
      return SessionEnd::Failed {
        close_reason: "relay_unreachable",
        code: "REMOTE_RELAY_UNREACHABLE",
      };
    }
  };
  // Only now is the browser both up and reachable from the relay. The relay
  // turns this report plus the data socket into `live`.
  report(
    reports,
    &request.session_id,
    SessionState::Ready,
    true,
    None,
    None,
  )
  .await;

  let end = match cdp.take() {
    Some(cdp) => pump_cdp(data, cdp, stop).await,
    None => pump_dry(data, stop).await,
  };
  browser.close().await;
  end
}

fn relay_link_lost() -> SessionEnd {
  SessionEnd::Failed {
    close_reason: "relay_link_lost",
    code: "REMOTE_RELAY_UNREACHABLE",
  }
}

fn browser_lost() -> SessionEnd {
  SessionEnd::Failed {
    close_reason: "browser_closed",
    code: "CDP_UNREACHABLE",
  }
}

/// Dry-run: echo every frame straight back, so a protocol test can prove the
/// link without a browser.
async fn pump_dry(mut data: net::Socket, stop: &mut watch::Receiver<bool>) -> SessionEnd {
  use tokio_tungstenite::tungstenite::Message;
  loop {
    tokio::select! {
      _ = stop.changed() => return SessionEnd::Stopped,
      incoming = data.next() => match incoming {
        Some(Ok(Message::Text(text))) => {
          if data.send(Message::Text(text)).await.is_err() {
            return relay_link_lost();
          }
        }
        Some(Ok(Message::Binary(bytes))) => {
          if data.send(Message::Binary(bytes)).await.is_err() {
            return relay_link_lost();
          }
        }
        Some(Ok(Message::Ping(payload))) => {
          if data.send(Message::Pong(payload)).await.is_err() {
            return relay_link_lost();
          }
        }
        Some(Ok(Message::Pong(_))) => {}
        _ => return relay_link_lost(),
      }
    }
  }
}

/// The real path: the relay's frames go to the browser, the browser's go back.
async fn pump_cdp(
  data: net::Socket,
  cdp: net::Socket,
  stop: &mut watch::Receiver<bool>,
) -> SessionEnd {
  use tokio_tungstenite::tungstenite::Message;
  let (mut data_sink, mut data_stream) = data.split();
  let (mut cdp_sink, mut cdp_stream) = cdp.split();
  loop {
    tokio::select! {
      _ = stop.changed() => return SessionEnd::Stopped,
      from_relay = data_stream.next() => match from_relay {
        Some(Ok(Message::Text(text))) => {
          if cdp_sink.send(Message::Text(text)).await.is_err() {
            return browser_lost();
          }
        }
        Some(Ok(Message::Binary(bytes))) => {
          if cdp_sink.send(Message::Binary(bytes)).await.is_err() {
            return browser_lost();
          }
        }
        Some(Ok(Message::Ping(payload))) => {
          if data_sink.send(Message::Pong(payload)).await.is_err() {
            return relay_link_lost();
          }
        }
        Some(Ok(Message::Pong(_))) => {}
        _ => return relay_link_lost(),
      },
      from_browser = cdp_stream.next() => match from_browser {
        Some(Ok(Message::Text(text))) => {
          if data_sink.send(Message::Text(text)).await.is_err() {
            return relay_link_lost();
          }
        }
        Some(Ok(Message::Binary(bytes))) => {
          if data_sink.send(Message::Binary(bytes)).await.is_err() {
            return relay_link_lost();
          }
        }
        Some(Ok(Message::Ping(payload))) => {
          if cdp_sink.send(Message::Pong(payload)).await.is_err() {
            return browser_lost();
          }
        }
        Some(Ok(Message::Pong(_))) => {}
        _ => return browser_lost(),
      },
    }
  }
}
