//! fpbox-hostd binary: parse, pair, run, stop on Ctrl-C.

use fpbox_hostd::HostdConfig;

fn main() -> Result<(), Box<dyn std::error::Error>> {
  let argv: Vec<String> = std::env::args().skip(1).collect();
  let wants_help = argv.iter().any(|arg| arg == "--help" || arg == "-h");
  let config = match HostdConfig::from_args(argv) {
    Ok(config) => config,
    Err(message) => {
      if wants_help {
        println!("{message}");
        return Ok(());
      }
      eprintln!("{message}");
      std::process::exit(2);
    }
  };

  let filter = tracing_subscriber::EnvFilter::try_from_default_env()
    .unwrap_or_else(|_| "fpbox_hostd=info".into());
  tracing_subscriber::fmt().with_env_filter(filter).init();

  let runtime = tokio::runtime::Builder::new_multi_thread()
    .enable_all()
    .build()?;
  runtime.block_on(async move {
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
      let _ = tokio::signal::ctrl_c().await;
      tracing::info!("stopping");
      let _ = stop_tx.send(true);
    });
    if let Err(e) = fpbox_hostd::run_until(config, stop_rx).await {
      tracing::error!(error = %e, "host daemon stopped");
      return Err(e);
    }
    Ok::<(), String>(())
  })?;
  Ok(())
}
