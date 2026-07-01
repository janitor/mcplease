use std::{
    path::Path,
    process::Command,
};

use crate::{
    config::load_or_create_config,
    error::{McpleaseError, Result},
};

pub fn edit_config(path: &Path) -> Result<()> {
    load_or_create_config(path)?;

    let (program, args) = resolve_editor()?;
    let status = Command::new(&program)
        .args(&args)
        .arg(path)
        .status()
        .map_err(|source| McpleaseError::InvalidConfig(format!(
            "failed to run editor {program}: {source}"
        )))?;

    if status.success() {
        return Ok(());
    }

    let code = status.code().unwrap_or(-1);
    Err(McpleaseError::InvalidConfig(format!(
        "editor exited with status {code}"
    )))
}

fn resolve_editor() -> Result<(String, Vec<String>)> {
    let editor = std::env::var("EDITOR")
        .or_else(|_| std::env::var("VISUAL"))
        .map_err(|_| {
            McpleaseError::InvalidConfig(
                "EDITOR or VISUAL environment variable is not set".into(),
            )
        })?;

    let mut parts = editor.split_whitespace();
    let program = parts
        .next()
        .ok_or_else(|| McpleaseError::InvalidConfig("EDITOR is empty".into()))?
        .to_string();
    let args = parts.map(str::to_string).collect();

    Ok((program, args))
}
