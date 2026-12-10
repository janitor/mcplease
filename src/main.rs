use std::{io, path::PathBuf, sync::Arc};

use axum::serve;
use clap::{Parser, Subcommand};
use mcplease::{
    client_events::ClientEventHub,
    config::{load_or_create_config, UpstreamConfig},
    config_path::resolve_from_process,
    oauth::login_http_upstream,
    registry::discover,
    reload::{
        manager::UpstreamManager,
        socket::{reload_socket_path, serve as serve_reload_socket, serve_tool_changes},
        watch::watch_config,
    },
    router::ToolRouter,
    server::app,
    session::ClientSessions,
    stats::StatsRecorder,
    tool_search::{rebuild_tool_search_index, SqliteFtsToolSearchIndex, ToolSearchIndex},
};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, RwLock};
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
    /// Manage upstream authentication
    Auth(AuthArgs),
    /// Call local mcplease helper commands
    Call(CallArgs),
    /// Toggle upstream MCP servers in config
    Tui(TuiArgs),
    /// Edit config in $EDITOR
    Edit(EditArgs),
    /// Apply config changes to a running daemon
    Reload(ReloadArgs),
}

#[derive(Debug, Parser)]
struct CallArgs {
    #[command(subcommand)]
    command: CallCommand,
}

#[derive(Debug, Subcommand)]
enum CallCommand {
    /// Search the local tool-search index
    ToolSearch(CallToolSearchArgs),
}

#[derive(Debug, Parser)]
struct CallToolSearchArgs {
    #[arg(long)]
    query: Option<String>,

    #[arg(long)]
    upstream: Option<String>,

    #[arg(long, default_value_t = 8)]
    limit: usize,

    #[arg(long)]
    config: Option<PathBuf>,
}

#[derive(Debug, Parser)]
struct AuthArgs {
    #[command(subcommand)]
    command: AuthCommand,
}

#[derive(Debug, Subcommand)]
enum AuthCommand {
    /// Log in to an OAuth-protected upstream
    Login(AuthLoginArgs),
}

#[derive(Debug, Parser)]
struct AuthLoginArgs {
    namespace: String,

    #[arg(long)]
    config: Option<PathBuf>,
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
struct TuiArgs {
    #[arg(long)]
    config: Option<PathBuf>,
}

#[derive(Debug, Parser)]
struct EditArgs {
    #[arg(long)]
    config: Option<PathBuf>,
}

#[derive(Debug, Parser)]
struct ReloadArgs {
    #[arg(long)]
    config: Option<PathBuf>,
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();

    #[cfg(unix)]
    {
        // On Unix we listen for both interactive Ctrl-C and service-manager SIGTERM.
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
        Some(Command::Auth(args)) => run_auth(args).await,
        Some(Command::Call(args)) => run_call(args),
        Some(Command::Tui(args)) => run_tui(args),
        Some(Command::Edit(args)) => run_edit(args),
        Some(Command::Reload(args)) => run_reload(args).await,
    }
}

fn run_call(args: CallArgs) -> anyhow::Result<()> {
    match args.command {
        CallCommand::ToolSearch(args) => run_call_tool_search(args),
    }
}

fn run_call_tool_search(args: CallToolSearchArgs) -> anyhow::Result<()> {
    let config_path = resolve_from_process(args.config);
    let config = load_or_create_config(&config_path)?;
    let index = SqliteFtsToolSearchIndex::new(config.storage.path);
    let hits = index.search(args.query.as_deref(), args.upstream.as_deref(), args.limit)?;
    println!("{}", serde_json::to_string_pretty(&hits)?);
    Ok(())
}

async fn run_auth(args: AuthArgs) -> anyhow::Result<()> {
    match args.command {
        AuthCommand::Login(args) => run_auth_login(args).await,
    }
}

async fn run_auth_login(args: AuthLoginArgs) -> anyhow::Result<()> {
    let config_path = resolve_from_process(args.config);
    let config = load_or_create_config(&config_path)?;
    let upstream = config
        .upstreams
        .get(&args.namespace)
        .ok_or_else(|| anyhow::anyhow!("unknown upstream namespace: {}", args.namespace))?;
    let UpstreamConfig::Http(upstream) = upstream else {
        anyhow::bail!("auth login only supports HTTP upstreams");
    };
    login_http_upstream(&args.namespace, upstream, config.storage.path).await?;
    Ok(())
}

fn run_tui(args: TuiArgs) -> anyhow::Result<()> {
    let config_path = resolve_from_process(args.config);
    mcplease::tui::run(&config_path)?;
    Ok(())
}

fn run_edit(args: EditArgs) -> anyhow::Result<()> {
    let config_path = resolve_from_process(args.config);
    mcplease::editor::edit_config(&config_path)?;
    Ok(())
}

async fn run_reload(args: ReloadArgs) -> anyhow::Result<()> {
    let config_path = resolve_from_process(args.config);
    let socket_path = reload_socket_path(&config_path);
    let report = mcplease::reload::socket::request_reload(&socket_path).await?;
    println!("{}", serde_json::to_string_pretty(&report)?);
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

    // First of all: a second daemon stops here, before it touches the sockets and
    // the search index of the running one.
    let listener = TcpListener::bind(config.server.listen).await?;

    // Shared runtime state is cheap to clone because the heavy data lives behind Arc/locks.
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

    // Discovery performs the MCP initialize + tools/list handshake for each enabled upstream.
    let discovery = discover(&config).await;
    debug!(
        healthy_upstreams = discovery.upstreams.len(),
        unhealthy_upstreams = discovery.unhealthy.len(),
        auth_required_upstreams = discovery.auth_required.len(),
        "upstream discovery finished"
    );
    // The HTTP server mostly reads the router, while reload occasionally replaces entries.
    // RwLock allows concurrent tool calls/listing but still gives reload exclusive access.
    let router = Arc::new(RwLock::new(ToolRouter::new(
        discovery.catalog,
        discovery.upstreams,
    )));
    let events = ClientEventHub::new();
    let tool_search_index: Arc<dyn ToolSearchIndex> =
        Arc::new(SqliteFtsToolSearchIndex::new(config.storage.path.clone()));
    {
        let router = router.read().await;
        rebuild_tool_search_index(
            tool_search_index.as_ref(),
            &router.catalog().search_documents(),
        )?;
    }
    debug!(
        path = %config.storage.path.display(),
        "tool search index rebuilt"
    );
    let manager = Arc::new(Mutex::new(UpstreamManager::new(
        router.clone(),
        config_path.clone(),
        config.clone(),
        events.clone(),
        Some(tool_search_index.clone()),
    )));

    let socket_path = reload_socket_path(&config_path);
    let socket_path_for_cleanup = socket_path.clone();
    let manager_for_socket = manager.clone();
    // Reload is controlled two ways: an explicit socket command and a config file watcher.
    tokio::spawn(async move {
        if let Err(error) = serve_reload_socket(socket_path, manager_for_socket).await {
            warn!(error = %error, "reload socket server stopped");
        }
    });
    let config_path_for_changes = config_path.clone();
    let events_for_changes = events.clone();
    tokio::spawn(async move {
        if let Err(error) = serve_tool_changes(&config_path_for_changes, events_for_changes).await {
            warn!(error = %error, "tool change socket server stopped");
        }
    });
    tokio::spawn(watch_config(config_path.clone(), manager));

    let shutdown_router = router.clone();
    let shutdown_events = events.clone();
    info!(listen = %config.server.listen, "mcplease listening");

    let server_result = serve(
        listener,
        app(
            router,
            sessions,
            stats_sender,
            Some(config.storage.path.clone()),
            events,
            Some(tool_search_index),
        ),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        shutdown_events.close();
    })
    .await;

    finish_server(
        server_result,
        shutdown_router,
        Some(socket_path_for_cleanup),
        stats_recorder,
    )
    .await
}

async fn finish_server(
    server_result: io::Result<()>,
    shutdown_router: Arc<RwLock<ToolRouter>>,
    socket_path: Option<PathBuf>,
    stats_recorder: Option<StatsRecorder>,
) -> anyhow::Result<()> {
    info!("shutting down upstreams");
    shutdown_router.read().await.shutdown_all().await;
    if let Some(path) = socket_path {
        let _ = std::fs::remove_file(path);
    }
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

    use tokio::sync::RwLock;

    use super::finish_server;
    use super::{Cli, Command};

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
        let router = Arc::new(RwLock::new(ToolRouter::new(
            ToolCatalog::default(),
            BTreeMap::from([("github".to_string(), upstream)]),
        )));

        let result = finish_server(Err(io::Error::other("serve failed")), router, None, None).await;

        assert!(result.is_err());
        assert_eq!(shutdown_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cli_parses_auth_login_with_config_after_namespace() {
        let cli = <Cli as clap::Parser>::try_parse_from([
            "mcplease",
            "auth",
            "login",
            "gitlab",
            "--config",
            "./config.yaml",
        ])
        .unwrap();

        let Some(Command::Auth(args)) = cli.command else {
            panic!("expected auth command");
        };
        let super::AuthCommand::Login(login) = args.command;
        assert_eq!(login.namespace, "gitlab");
        assert_eq!(
            login.config.unwrap(),
            std::path::PathBuf::from("./config.yaml")
        );
    }

    #[test]
    fn cli_parses_tui_with_config() {
        let cli =
            <Cli as clap::Parser>::try_parse_from(["mcplease", "tui", "--config", "./config.yaml"])
                .unwrap();

        let Some(Command::Tui(args)) = cli.command else {
            panic!("expected tui command");
        };
        assert_eq!(
            args.config.unwrap(),
            std::path::PathBuf::from("./config.yaml")
        );
    }

    #[test]
    fn cli_parses_edit_with_config() {
        let cli = <Cli as clap::Parser>::try_parse_from([
            "mcplease",
            "edit",
            "--config",
            "./config.yaml",
        ])
        .unwrap();

        let Some(Command::Edit(args)) = cli.command else {
            panic!("expected edit command");
        };
        assert_eq!(
            args.config.unwrap(),
            std::path::PathBuf::from("./config.yaml")
        );
    }

    #[test]
    fn cli_parses_reload_with_config() {
        let cli = <Cli as clap::Parser>::try_parse_from([
            "mcplease",
            "reload",
            "--config",
            "./config.yaml",
        ])
        .unwrap();

        let Some(Command::Reload(args)) = cli.command else {
            panic!("expected reload command");
        };
        assert_eq!(
            args.config.unwrap(),
            std::path::PathBuf::from("./config.yaml")
        );
    }
}
