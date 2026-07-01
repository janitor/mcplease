use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::Mutex,
};

use mcplease::config::load_or_create_config;
use mcplease::editor::edit_config;

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn edit_config_runs_editor_with_config_path() {
    let _guard = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.yaml");
    load_or_create_config(&config_path).unwrap();

    let marker = temp.path().join("editor-ran");
    let script = temp.path().join("fake-editor.sh");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\ntouch {}\n",
            marker.to_string_lossy()
        ),
    )
    .unwrap();
    let mut permissions = fs::metadata(&script).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&script, permissions).unwrap();

    let previous_editor = std::env::var("EDITOR").ok();
    let previous_visual = std::env::var("VISUAL").ok();
    std::env::set_var("EDITOR", script.to_string_lossy().as_ref());
    std::env::remove_var("VISUAL");

    let result = edit_config(&config_path);

    if let Some(value) = previous_editor {
        std::env::set_var("EDITOR", value);
    } else {
        std::env::remove_var("EDITOR");
    }
    if let Some(value) = previous_visual {
        std::env::set_var("VISUAL", value);
    } else {
        std::env::remove_var("VISUAL");
    }

    result.unwrap();
    assert!(marker.exists());
}

#[test]
fn edit_config_requires_editor_env() {
    let _guard = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let config_path: PathBuf = temp.path().join("config.yaml");
    load_or_create_config(&config_path).unwrap();

    let previous_editor = std::env::var("EDITOR").ok();
    let previous_visual = std::env::var("VISUAL").ok();
    std::env::remove_var("EDITOR");
    std::env::remove_var("VISUAL");

    let err = edit_config(&config_path).unwrap_err().to_string();

    if let Some(value) = previous_editor {
        std::env::set_var("EDITOR", value);
    }
    if let Some(value) = previous_visual {
        std::env::set_var("VISUAL", value);
    }

    assert!(err.contains("EDITOR or VISUAL"));
}
