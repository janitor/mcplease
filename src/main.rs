use std::path::PathBuf;

use axum::serve;
use clap::Parser;
use mcplease::{
    config::load_or_create_config, config_path::resolve_from_process, registry::discover,
    router::ToolRouter, server::app,
};
use tokio::net::TcpListener;
use tracing::{debug, info};

#[derive(Debug, Parser)]
#[command(name = "mcplease", version, about = "Local MCP aggregator daemon")]
struct Args {
    #[arg(long)]
    config: Option<PathBuf>,

    #[arg(long, default_value_t = false)]
    json_logs: bool,

    #[arg(long, value_parser = ["trace", "debug", "info", "warn", "error"])]
    log_level: Option<String>,
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();

    #[cfg(unix)]
    {
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler");
        tokio::select! {
            _ = ctrl_c => {},
            _ = sigterm.recv() => {},
        }
    }

    #[cfg(not(unix))]
    {
        ctrl_c.await.expect("failed to listen for ctrl-c");
    }

    info!("shutdown signal received");
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    mcplease::logging::init(args.json_logs, args.log_level.as_deref());

    let config_path = resolve_from_process(args.config);
    info!(path = %config_path.display(), "loading config");
    let config = load_or_create_config(&config_path)?;
    debug!(
        listen = %config.server.listen,
        upstream_count = config.upstreams.len(),
        "config loaded"
    );

    let discovery = discover(&config).await;
    debug!(
        healthy_upstreams = discovery.upstreams.len(),
        unhealthy_upstreams = discovery.unhealthy.len(),
        "upstream discovery finished"
    );
    let router = ToolRouter::new(discovery.catalog, discovery.upstreams);
    let shutdown_router = router.clone();
    let listener = TcpListener::bind(config.server.listen).await?;
    info!(listen = %config.server.listen, "mcplease listening");

    serve(listener, app(router))
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    info!("shutting down upstreams");
    shutdown_router.shutdown_all().await;
    info!("mcplease stopped");
    Ok(())
}
