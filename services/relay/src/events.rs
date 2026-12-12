//! `GET /api/remote-sessions/events` — the session event stream.
//!
//! The first frame is always a snapshot of everything the caller owns: the
//! desktop treats it as authoritative, so a reconnect cannot leave a session
//! it missed standing as running. Then transitions arrive as they happen, with
//! a `ping` every twenty seconds so a proxy does not cut a quiet stream. The
//! desktop's decoder ignores both comments and unknown frame types, so this
//! needs no cooperation from it beyond the frames it already reads.

use axum::extract::State;
use axum::response::sse::{Event, Sse};
use futures_util::stream::{self, Stream};
use relay_protocol::{DeviceRole, SseFrame};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;

use crate::auth::Device;
use crate::sessions::SessionEvent;
use crate::{ApiError, AppState, now_rfc3339};

/// Below the desktop's 90-second idle budget with room for several misses.
const PING_INTERVAL: Duration = Duration::from_secs(20);

struct StreamState {
  rx: broadcast::Receiver<SessionEvent>,
  owner: String,
  pending: Option<SseFrame>,
  ticker: tokio::time::Interval,
}

fn frame_event(frame: SseFrame) -> Event {
  match frame.event_name() {
    Some(name) => Event::default().event(name).data(frame.data()),
    None => Event::default().data(frame.data()),
  }
}

pub async fn stream(
  State(state): State<Arc<AppState>>,
  device: Device,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
  device.require_role(DeviceRole::Controller)?;
  let snapshot = SseFrame::Snapshot {
    at: Some(now_rfc3339()),
    sessions: state.sessions.snapshot_owned(&device.id),
  };
  let initial = StreamState {
    rx: state.sessions.subscribe(),
    owner: device.id,
    pending: Some(snapshot),
    ticker: tokio::time::interval(PING_INTERVAL),
  };
  let stream = stream::unfold(initial, |mut state| async move {
    loop {
      if let Some(frame) = state.pending.take() {
        return Some((Ok(frame_event(frame)), state));
      }
      tokio::select! {
        _ = state.ticker.tick() => {
          return Some((Ok(frame_event(SseFrame::Ping)), state));
        }
        received = state.rx.recv() => match received {
          Ok(event) if event.owner == state.owner => {
            return Some((Ok(frame_event(event.frame)), state));
          }
          Ok(_) => continue,
          // A lagged reader missed frames. The snapshot on its next reconnect
          // is the repair; replaying a partial backlog is not.
          Err(broadcast::error::RecvError::Lagged(_)) => continue,
          Err(broadcast::error::RecvError::Closed) => return None,
        }
      }
    }
  });
  Ok(Sse::new(stream))
}
