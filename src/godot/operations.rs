use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde::Deserialize;
use serde_json::Value;
use tempfile::TempDir;
use tokio::{process::Command, sync::OnceCell};

use crate::{godot::materialize_temp_script, validation::normalize_host_path};

/// Embedded Godot headless operations runner script.
pub const GODOT_OPERATIONS_SCRIPT: &str = include_str!("../../scripts/godot_operations.gd");

#[derive(Debug, Deserialize)]
struct OperationEnvelope {
    ok: bool,
    data: Option<Value>,
    error: Option<String>,
    details: Option<Value>,
}

/// Result returned by executing a headless `godot_operations.gd` operation.
#[derive(Debug, Clone)]
pub struct OperationOutput {
    pub data: Value,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

/// Manages materializing the embedded `godot_operations.gd` runner and invoking
/// Godot headlessly with file-based JSON IPC.
#[derive(Debug, Default)]
pub struct OperationsRunner {
    script_path: OnceCell<PathBuf>,
}

impl OperationsRunner {
    pub fn new() -> Self {
        Self {
            script_path: OnceCell::new(),
        }
    }

    async fn ensure_script_file(&self) -> Result<PathBuf, String> {
        let path = self
            .script_path
            .get_or_try_init(|| {
                materialize_temp_script("godot-mcp-rust-operations-v1.gd", GODOT_OPERATIONS_SCRIPT)
            })
            .await?;

        Ok(path.clone())
    }

    /// Runs `operation` inside `project_path` using Godot headless mode.
    pub async fn execute(
        &self,
        godot_exe: &Path,
        project_path: &Path,
        operation: &str,
        params: Value,
        timeout_secs: u64,
    ) -> Result<OperationOutput, String> {
        let script_path = self.ensure_script_file().await?;
        let temp_dir =
            TempDir::new().map_err(|e| format!("Failed to create temporary IPC directory: {e}"))?;
        let params_file = normalize_host_path(temp_dir.path().join("params.json"));
        let result_file = normalize_host_path(temp_dir.path().join("result.json"));

        let params_bytes = serde_json::to_vec_pretty(&params)
            .map_err(|e| format!("Failed to serialize operation parameters: {e}"))?;
        tokio::fs::write(&params_file, params_bytes)
            .await
            .map_err(|e| format!("Failed to write params IPC file: {e}"))?;

        let mut cmd = Command::new(godot_exe);
        cmd.arg("--headless")
            .arg("--no-header")
            .arg("--path")
            .arg(project_path)
            .arg("--script")
            .arg(&script_path)
            .arg("--")
            .arg(operation)
            .arg(&params_file)
            .arg(&result_file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        tracing::debug!(
            operation,
            project = %project_path.display(),
            "Executing headless Godot operation"
        );

        let output = tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output())
            .await
            .map_err(|_| format!("Godot operation '{operation}' timed out after {timeout_secs}s"))?
            .map_err(|e| format!("Failed to launch Godot for operation '{operation}': {e}"))?;

        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let exit_code = output.status.code().unwrap_or(-1);

        match tokio::fs::read_to_string(&result_file).await {
            Ok(raw) => {
                let envelope: OperationEnvelope = serde_json::from_str(&raw).map_err(|e| {
                    format!(
                        "Failed to parse Godot operation result JSON for '{operation}': {e}\nRaw: {raw}"
                    )
                })?;

                if envelope.ok {
                    Ok(OperationOutput {
                        data: envelope.data.unwrap_or(Value::Null),
                        stdout,
                        stderr,
                        exit_code,
                    })
                } else {
                    let msg = envelope
                        .error
                        .unwrap_or_else(|| format!("Godot operation '{operation}' failed"));
                    let detail_str = envelope
                        .details
                        .map(|d| format!("\nDetails: {d}"))
                        .unwrap_or_default();
                    let stderr_note = if stderr.trim().is_empty() {
                        String::new()
                    } else {
                        format!("\nGodot stderr:\n{}", stderr.trim())
                    };
                    Err(format!("{msg}{detail_str}{stderr_note}"))
                }
            }
            Err(_) => Err(format!(
                "Godot operation '{operation}' did not produce a result file (exit code {exit_code}).\nstdout:\n{}\nstderr:\n{}",
                stdout.trim(),
                stderr.trim()
            )),
        }
    }

    /// Executes an engine-only operation (such as `get_class_docs`) inside a tiny
    /// temporary Godot project when no user project directory is supplied.
    pub async fn execute_scratch(
        &self,
        godot_exe: &Path,
        operation: &str,
        params: Value,
        timeout_secs: u64,
    ) -> Result<OperationOutput, String> {
        let scratch_dir = TempDir::new()
            .map_err(|e| format!("Failed to create scratch Godot project directory: {e}"))?;
        tokio::fs::write(
            scratch_dir.path().join("project.godot"),
            "config_version=5\n\n[application]\nconfig/name=\"godot_mcp_scratch\"\n",
        )
        .await
        .map_err(|e| format!("Failed to write scratch project.godot: {e}"))?;

        self.execute(
            godot_exe,
            scratch_dir.path(),
            operation,
            params,
            timeout_secs,
        )
        .await
    }
}
