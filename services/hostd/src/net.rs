//! WebSocket helpers: the outbound dial and the URL scheme swap.

use tokio_tungstenite::tungstenite::client::IntoClientRequest;

pub type Socket =
  tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// `http(s)://relay` becomes `ws(s)://relay`.
pub fn ws_base(base: &str) -> String {
  let trimmed = base.trim_end_matches('/');
  if let Some(rest) = trimmed.strip_prefix("https://") {
    format!("wss://{rest}")
  } else if let Some(rest) = trimmed.strip_prefix("http://") {
    format!("ws://{rest}")
  } else if trimmed.starts_with("ws://") || trimmed.starts_with("wss://") {
    trimmed.to_string()
  } else {
    format!("ws://{trimmed}")
  }
}

/// Dial out, with the token in the header and never in the URL.
pub async fn connect_ws(url: &str, token: Option<&str>) -> Result<Socket, String> {
  let mut request = url
    .into_client_request()
    .map_err(|e| format!("invalid WebSocket URL {url:?}: {e}"))?;
  if let Some(token) = token {
    request.headers_mut().insert(
      tokio_tungstenite::tungstenite::http::header::AUTHORIZATION,
      format!("Bearer {token}")
        .parse()
        .map_err(|_| "the device token is not a valid header value".to_string())?,
    );
  }
  let dial = tokio::time::timeout(
    std::time::Duration::from_secs(20),
    tokio_tungstenite::connect_async(request),
  )
  .await
  .map_err(|_| format!("{url} did not answer within 20s"))?;
  match dial {
    Ok((socket, response)) if response.status().as_u16() == 101 => Ok(socket),
    Ok((_, response)) => Err(format!(
      "{url} refused the upgrade with HTTP {}",
      response.status().as_u16()
    )),
    Err(e) => Err(format!("{url}: {e}")),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_scheme_swaps_are_the_websocket_ones() {
    assert_eq!(ws_base("http://127.0.0.1:8788/"), "ws://127.0.0.1:8788");
    assert_eq!(ws_base("https://relay.example"), "wss://relay.example");
    assert_eq!(ws_base("wss://relay.example/"), "wss://relay.example");
    assert_eq!(ws_base("relay.local:8788"), "ws://relay.local:8788");
  }

  #[tokio::test]
  async fn a_refused_dial_is_a_message_not_a_hang() {
    // Nothing listens on port 1; the dial fails fast with a string.
    let error = connect_ws("ws://127.0.0.1:1/api/hostd", Some("fprh_x"))
      .await
      .expect_err("must fail");
    assert!(error.contains("127.0.0.1:1"), "{error}");
  }
}
