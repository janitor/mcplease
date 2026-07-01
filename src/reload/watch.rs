use std::path::Path;
use std::time::Duration;

use notify::event::{EventKind, ModifyKind};
use notify::Watcher;
use tokio::sync::Mutex;
use tracing::{info, warn};

use super::manager::UpstreamManager;

const CONFIG_WATCH_DEBOUNCE: Duration = Duration::from_millis(300);

pub async fn watch_config(
    path: std::path::PathBuf,
    manager: std::sync::Arc<Mutex<UpstreamManager>>,
) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let watch_path = path.clone();

    std::thread::spawn(move || {
        let (notify_tx, notify_rx) = std::sync::mpsc::channel();
        let mut watcher = match notify::recommended_watcher(move |res| {
            let _ = notify_tx.send(res);
        }) {
            Ok(watcher) => watcher,
            Err(error) => {
                warn!(error = %error, "failed to create config watcher");
                return;
            }
        };

        if let Err(error) = watcher.watch(&watch_path, notify::RecursiveMode::NonRecursive) {
            warn!(
                error = %error,
                path = %watch_path.display(),
                "failed to watch config"
            );
            return;
        }

        for msg in notify_rx {
            let _ = tx.send(msg);
        }
    });

    let mut debounce: Option<tokio::task::JoinHandle<()>> = None;

    while let Some(event_result) = rx.recv().await {
        let Ok(event) = event_result else {
            continue;
        };

        if !is_config_write_event(&event, &path) {
            continue;
        }

        if let Some(handle) = debounce.take() {
            handle.abort();
        }

        let manager = manager.clone();
        debounce = Some(tokio::spawn(async move {
            tokio::time::sleep(CONFIG_WATCH_DEBOUNCE).await;
            let mut manager = manager.lock().await;
            match manager.apply_reload().await {
                Ok(report) => info!(?report, "config reload applied"),
                Err(error) => warn!(error = %error, "config reload failed"),
            }
        }));
    }
}

fn is_config_write_event(event: &notify::Event, config_path: &Path) -> bool {
    let relevant = matches!(
        event.kind,
        EventKind::Modify(ModifyKind::Data(_))
            | EventKind::Modify(ModifyKind::Any)
            | EventKind::Create(_)
            | EventKind::Remove(_)
    );

    if !relevant {
        return false;
    }

    event.paths.iter().any(|path| path == config_path)
}
