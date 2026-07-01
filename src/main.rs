use std::{io, path::PathBuf};

use axum::serve;
use clap::{Parser, Subcommand};
use mcplease::{
    config::load_or_create_config,
    config_path::resolve_from_process,
    registry::discover,
    router::ToolRouter,
    server::app,
    session::ClientSessions,
    stats::StatsRecorder,
    stats::{open_readonly, render_usage_report, usage_sections},
};
use tokio::net::TcpListener;
use tracing::{debug, info, warn};

#[derive(Debug, Parser)]
#[command(name = "mcplease", version, about = "Local MCP aggregator daemon")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    #[command(flatten)]
    serve: ServeArgs,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Show tool usage statistics
    Stats(StatsArgs),
}

#[derive(Debug, Parser)]
struct ServeArgs {
    #[arg(long)]
    config: Option<PathBuf>,

    #[arg(long, default_value_t = false)]
    json_logs: bool,

    #[arg(long, value_parser = ["trace", "debug", "info", "warn", "error"])]
    log_level: Option<String>,
}

#[derive(Debug, Parser)]
struct StatsArgs {
    #[arg(long)]
    config: Option<PathBuf>,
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
    let cli = Cli::parse();

    match cli.command {
        None => run_serve(cli.serve).await,
        Some(Command::Stats(args)) => run_stats(args),
    }
}

fn run_stats(args: StatsArgs) -> anyhow::Result<()> {
    let config_path = resolve_from_process(args.config);
    let config = load_or_create_config(&config_path)?;
    let connection = open_readonly(&config.storage.path)?;
    let sections = usage_sections(&connection)?;
    print!("{}", render_usage_report(&sections));
    Ok(())
}

async fn run_serve(args: ServeArgs) -> anyhow::Result<()> {
    mcplease::logging::init(args.json_logs, args.log_level.as_deref());

    let config_path = resolve_from_process(args.config);
    info!(path = %config_path.display(), "loading config");
    let config = load_or_create_config(&config_path)?;
    debug!(
        listen = %config.server.listen,
        upstream_count = config.upstreams.len(),
        stats_enabled = config.stats.enabled,
        storage_path = %config.storage.path.display(),
        "config loaded"
    );

    let sessions = ClientSessions::new();
    let stats_recorder = if config.stats.enabled {
        match StatsRecorder::open(&config.storage.path) {
            Ok(recorder) => {
                info!(path = %config.storage.path.display(), "usage stats enabled");
                Some(recorder)
            }
            Err(error) => {
                warn!(
                    path = %config.storage.path.display(),
                    error = %error,
                    "failed to open usage stats database"
                );
                None
            }
        }
    } else {
        debug!("usage stats disabled");
        None
    };
    let stats_sender = stats_recorder.as_ref().map(StatsRecorder::sender);

    let discovery = discover(&config).await;
    debug!(
        healthy_upstreams = discovery.upstreams.len(),
        unhealthy_upstreams = discovery.unhealthy.len(),
        auth_required_upstreams = discovery.auth_required.len(),
        "upstream discovery finished"
    );
    let router = ToolRouter::new(discovery.catalog, discovery.upstreams);
    let shutdown_router = router.clone();
    let listener = TcpListener::bind(config.server.listen).await?;
    info!(listen = %config.server.listen, "mcplease listening");

    let server_result = serve(listener, app(router, sessions, stats_sender))
        .with_graceful_shutdown(shutdown_signal())
        .await;

    finish_server(server_result, shutdown_router, stats_recorder).await
}

async fn finish_server(
    server_result: io::Result<()>,
    shutdown_router: ToolRouter,
    stats_recorder: Option<StatsRecorder>,
) -> anyhow::Result<()> {
    info!("shutting down upstreams");
    shutdown_router.shutdown_all().await;
    if let Some(recorder) = stats_recorder {
        recorder.shutdown();
    }
    server_result?;
    info!("mcplease stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        io,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        },
    };

    use async_trait::async_trait;
    use mcplease::{
        catalog::ToolCatalog,
        error::Result,
        mcp::Tool,
        router::ToolRouter,
        upstream::{BoxedUpstream, UpstreamTransport},
    };
    use serde_json::Value;

    use super::finish_server;

    struct ShutdownCountingUpstream {
        shutdown_calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl UpstreamTransport for ShutdownCountingUpstream {
        async fn initialize(&self) -> Result<()> {
            Ok(())
        }

        async fn list_tools(&self) -> Result<Vec<Tool>> {
            Ok(Vec::new())
        }

        async fn call_tool(&self, _original_name: &str, _arguments: Value) -> Result<Value> {
            Ok(Value::Null)
        }

        async fn shutdown(&self) -> Result<()> {
            self.shutdown_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn cleanup_runs_even_when_server_returns_error() {
        let shutdown_calls = Arc::new(AtomicUsize::new(0));
        let upstream: BoxedUpstream = Arc::new(ShutdownCountingUpstream {
            shutdown_calls: shutdown_calls.clone(),
        });
        let router = ToolRouter::new(
            ToolCatalog::default(),
            BTreeMap::from([("github".to_string(), upstream)]),
        );

        let result = finish_server(
            Err(io::Error::new(io::ErrorKind::Other, "serve failed")),
            router,
            None,
        )
        .await;

        assert!(result.is_err());
        assert_eq!(shutdown_calls.load(Ordering::SeqCst), 1);
    }
}
