//! fpbox-relay binary: bind, open SQLite, serve.
//!
//! Defaults to loopback, because the common deployment is one machine that
//! both drives and hosts sessions. A shared relay puts Caddy or nginx in front
//! for TLS and sets `FPBOX_PUBLIC_URL` so descriptors carry the public name
//! instead of whatever Host header a request brought.

use std::sync::Arc;

use fpbox_relay::{AppState, Config, Db, router};

fn main() -> Result<(), Box<dyn std::error::Error>> {
  let filter = tracing_subscriber::EnvFilter::try_from_default_env()
    .unwrap_or_else(|_| "fpbox_relay=info".into());
  tracing_subscriber::fmt().with_env_filter(filter).init();

  let config = Config::from_env();
  let db = Arc::new(Db::open(&config.db_path)?);
  let state = Arc::new(AppState::new(config.clone(), db));

  let runtime = tokio::runtime::Builder::new_multi_thread()
    .enable_all()
    .build()?;
  runtime.block_on(async move {
    let listener = tokio::net::TcpListener::bind(config.listen_addr()).await?;
    tracing::info!(
      addr = %config.listen_addr(),
      db = %config.db_path,
      admin_configured = config.admin_token.is_some(),
      "fpbox-relay listening"
    );
    axum::serve(listener, router(state))
      .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("shutting down");
      })
      .await?;
    Ok::<(), std::io::Error>(())
  })?;
  Ok(())
}
