pub mod bridge;
pub mod discovery;
pub mod operations;
pub mod process;
pub mod project;

use std::path::PathBuf;

use crate::validation::normalize_host_path;

/// Writes an embedded script into `std::env::temp_dir()` only when missing or outdated,
/// returning a normalized host path without `\\?\` verbatim prefixes.
pub async fn materialize_temp_script(filename: &str, content: &str) -> Result<PathBuf, String> {
    let target = std::env::temp_dir().join(filename);
    let needs_write = match tokio::fs::read_to_string(&target).await {
        Ok(existing) => existing != content,
        Err(_) => true,
    };
    if needs_write {
        tokio::fs::write(&target, content)
            .await
            .map_err(|e| format!("Failed to materialize script at {}: {e}", target.display()))?;
    }
    Ok(normalize_host_path(target))
}
