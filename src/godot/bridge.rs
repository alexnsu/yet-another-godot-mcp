use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};
use uuid::Uuid;

pub const BRIDGE_PLUGIN_CFG: &str =
    include_str!("../../godot_addon/addons/godot_mcp_bridge/plugin.cfg");
pub const BRIDGE_PLUGIN_GD: &str =
    include_str!("../../godot_addon/addons/godot_mcp_bridge/plugin.gd");
pub const RUNTIME_BRIDGE_GD: &str =
    include_str!("../../godot_addon/addons/godot_mcp_bridge/runtime_bridge.gd");

const BRIDGE_PLUGIN_RES_PATH: &str = "res://addons/godot_mcp_bridge/plugin.cfg";
const RUNTIME_BRIDGE_RES_PATH: &str = "res://addons/godot_mcp_bridge/runtime_bridge.gd";
const RUNTIME_AUTOLOAD_NAME: &str = "GodotMcpRuntime";

/// Summary returned after installing `godot_mcp_bridge` into a project.
#[derive(Debug, Clone, Serialize)]
pub struct InstallReport {
    pub addon_dir: String,
    pub files_written: Vec<String>,
    pub enabled_in_project_godot: bool,
    pub runtime_autoload_enabled: bool,
}

#[derive(Debug, Deserialize)]
struct BridgeEnvelope {
    ok: bool,
    data: Option<Value>,
    error: Option<String>,
}

/// Installs the optional `godot_mcp_bridge` addon (EditorPlugin + Runtime Playtest autoload)
/// into `<project_path>/addons/godot_mcp_bridge/` and optionally enables them in `project.godot`.
pub fn install_editor_bridge(
    project_path: &Path,
    enable_editor_plugin: bool,
    enable_runtime_autoload: bool,
) -> Result<InstallReport, String> {
    let addon_dir: PathBuf = project_path.join("addons").join("godot_mcp_bridge");
    std::fs::create_dir_all(&addon_dir).map_err(|e| {
        format!(
            "Failed to create addon directory {}: {e}",
            addon_dir.display()
        )
    })?;

    let cfg_path = addon_dir.join("plugin.cfg");
    let gd_path = addon_dir.join("plugin.gd");
    let runtime_path = addon_dir.join("runtime_bridge.gd");
    std::fs::write(&cfg_path, BRIDGE_PLUGIN_CFG)
        .map_err(|e| format!("Failed to write {}: {e}", cfg_path.display()))?;
    std::fs::write(&gd_path, BRIDGE_PLUGIN_GD)
        .map_err(|e| format!("Failed to write {}: {e}", gd_path.display()))?;
    std::fs::write(&runtime_path, RUNTIME_BRIDGE_GD)
        .map_err(|e| format!("Failed to write {}: {e}", runtime_path.display()))?;

    let project_godot_path = project_path.join("project.godot");
    if enable_editor_plugin {
        enable_plugin_in_project_godot(&project_godot_path)?;
    }
    if enable_runtime_autoload {
        enable_runtime_autoload_in_project_godot(&project_godot_path)?;
    }

    Ok(InstallReport {
        addon_dir: addon_dir.display().to_string(),
        files_written: vec![
            cfg_path.display().to_string(),
            gd_path.display().to_string(),
            runtime_path.display().to_string(),
        ],
        enabled_in_project_godot: enable_editor_plugin,
        runtime_autoload_enabled: enable_runtime_autoload,
    })
}

fn find_section_bounds(lines: &[String], section_header: &str) -> (Option<usize>, Option<usize>) {
    let mut header_idx = None;
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if header_idx.is_some() {
                return (header_idx, Some(idx));
            }
            if trimmed == section_header {
                header_idx = Some(idx);
            }
        }
    }
    (header_idx, header_idx.map(|_| lines.len()))
}

fn write_project_lines(project_godot_path: &Path, lines: &[String]) -> Result<(), String> {
    let mut updated = lines.join("\n");
    if !updated.ends_with('\n') {
        updated.push('\n');
    }
    std::fs::write(project_godot_path, updated)
        .map_err(|e| format!("Failed to update {}: {e}", project_godot_path.display()))
}

fn enable_plugin_in_project_godot(project_godot_path: &Path) -> Result<(), String> {
    let content = std::fs::read_to_string(project_godot_path)
        .map_err(|e| format!("Failed to read {}: {e}", project_godot_path.display()))?;

    if content.contains(BRIDGE_PLUGIN_RES_PATH) {
        return Ok(());
    }

    let mut lines: Vec<String> = content.lines().map(ToString::to_string).collect();
    let (header_idx, section_end) = find_section_bounds(&lines, "[editor_plugins]");

    let enabled_line_idx = match (header_idx, section_end) {
        (Some(start), Some(end)) => {
            ((start + 1)..end).find(|&i| lines[i].trim().starts_with("enabled="))
        }
        _ => None,
    };

    if let Some(idx) = enabled_line_idx {
        let line = &lines[idx];
        if let Some(end_paren) = line.rfind(')') {
            let prefix = line[..end_paren].trim_end();
            let separator = if prefix.ends_with('(') { "" } else { ", " };
            lines[idx] = format!(r#"{prefix}{separator}"{BRIDGE_PLUGIN_RES_PATH}")"#);
        } else {
            lines[idx] = format!(r#"enabled=PackedStringArray("{BRIDGE_PLUGIN_RES_PATH}")"#);
        }
    } else if let Some(start) = header_idx {
        lines.insert(
            start + 1,
            format!(r#"enabled=PackedStringArray("{BRIDGE_PLUGIN_RES_PATH}")"#),
        );
    } else {
        if !lines.last().is_some_and(String::is_empty) {
            lines.push(String::new());
        }
        lines.push("[editor_plugins]".to_string());
        lines.push(String::new());
        lines.push(format!(
            r#"enabled=PackedStringArray("{BRIDGE_PLUGIN_RES_PATH}")"#
        ));
    }

    write_project_lines(project_godot_path, &lines)
}

fn enable_runtime_autoload_in_project_godot(project_godot_path: &Path) -> Result<(), String> {
    let content = std::fs::read_to_string(project_godot_path)
        .map_err(|e| format!("Failed to read {}: {e}", project_godot_path.display()))?;

    let entry_line = format!(r#"{RUNTIME_AUTOLOAD_NAME}="*{RUNTIME_BRIDGE_RES_PATH}""#);
    if content.contains(RUNTIME_BRIDGE_RES_PATH) {
        return Ok(());
    }

    let mut lines: Vec<String> = content.lines().map(ToString::to_string).collect();
    let (header_idx, section_end) = find_section_bounds(&lines, "[autoload]");

    if let (Some(start), Some(end)) = (header_idx, section_end) {
        let existing_idx = ((start + 1)..end).find(|&i| {
            lines[i]
                .trim_start()
                .starts_with(&format!("{RUNTIME_AUTOLOAD_NAME}="))
        });
        if let Some(idx) = existing_idx {
            lines[idx] = entry_line;
        } else {
            lines.insert(start + 1, entry_line);
        }
    } else {
        if !lines.last().is_some_and(String::is_empty) {
            lines.push(String::new());
        }
        lines.push("[autoload]".to_string());
        lines.push(String::new());
        lines.push(entry_line);
    }

    write_project_lines(project_godot_path, &lines)
}

async fn send_tcp_json_command(
    host: &str,
    port: u16,
    command: &str,
    params: Value,
    timeout_secs: u64,
    connect_hint: &str,
    label: &str,
) -> Result<Value, String> {
    let addr = format!("{host}:{port}");
    let fut = async {
        let stream = TcpStream::connect(&addr)
            .await
            .map_err(|e| format!("Could not connect to {label} at {addr}: {e}. {connect_hint}"))?;

        let (reader, mut writer) = stream.into_split();
        let req = json!({
            "id": Uuid::new_v4().to_string(),
            "command": command,
            "params": params,
        });
        let mut payload = serde_json::to_string(&req)
            .map_err(|e| format!("Failed to serialize {label} command: {e}"))?;
        payload.push('\n');

        writer
            .write_all(payload.as_bytes())
            .await
            .map_err(|e| format!("Failed to send {label} command: {e}"))?;
        writer
            .flush()
            .await
            .map_err(|e| format!("Failed to flush {label} command: {e}"))?;

        let mut line = String::new();
        let mut buf_reader = BufReader::new(reader);
        let read_bytes = buf_reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("Failed to read {label} response: {e}"))?;

        if read_bytes == 0 {
            return Err(format!("{label} closed the connection unexpectedly"));
        }

        let envelope: BridgeEnvelope = serde_json::from_str(line.trim()).map_err(|e| {
            format!("Failed to parse {label} JSON response: {e}\nRaw response: {line}")
        })?;

        if envelope.ok {
            Ok(envelope.data.unwrap_or(Value::Null))
        } else {
            Err(envelope
                .error
                .unwrap_or_else(|| format!("{label} command '{command}' failed")))
        }
    };

    tokio::time::timeout(Duration::from_secs(timeout_secs), fut)
        .await
        .map_err(|_| format!("{label} command '{command}' timed out after {timeout_secs}s"))?
}

/// Sends a newline-delimited JSON command to the running `godot_mcp_bridge` EditorPlugin TCP server.
pub async fn send_bridge_command(
    host: &str,
    port: u16,
    command: &str,
    params: Value,
    timeout_secs: u64,
) -> Result<Value, String> {
    send_tcp_json_command(
        host,
        port,
        command,
        params,
        timeout_secs,
        "Ensure the Godot editor is open with the target project, install the plugin via 'install_editor_bridge', and enable 'Godot MCP Bridge' under Project -> Project Settings -> Plugins.",
        "Godot Editor Bridge",
    )
    .await
}

/// Sends a newline-delimited JSON command to the running `GodotMcpRuntime` playtest TCP server.
pub async fn send_runtime_command(
    host: &str,
    port: u16,
    command: &str,
    params: Value,
    timeout_secs: u64,
) -> Result<Value, String> {
    send_tcp_json_command(
        host,
        port,
        command,
        params,
        timeout_secs,
        "Ensure the game is currently running in debug mode (via 'run_project' or Editor Play) and that the 'GodotMcpRuntime' autoload was installed via 'install_editor_bridge'.",
        "Godot Runtime Playtest Bridge",
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn install_writes_files_and_enables_plugin_and_runtime_autoload() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("project.godot"),
            "config_version=5\n\n[application]\nconfig/name=\"Test\"\n\n[autoload]\n\nExisting=\"*res://existing.gd\"\n",
        )
        .unwrap();

        let report = install_editor_bridge(dir.path(), true, true).unwrap();
        assert!(report.enabled_in_project_godot);
        assert!(report.runtime_autoload_enabled);
        assert!(
            dir.path()
                .join("addons/godot_mcp_bridge/plugin.cfg")
                .is_file()
        );
        assert!(
            dir.path()
                .join("addons/godot_mcp_bridge/plugin.gd")
                .is_file()
        );
        assert!(
            dir.path()
                .join("addons/godot_mcp_bridge/runtime_bridge.gd")
                .is_file()
        );

        let updated = std::fs::read_to_string(dir.path().join("project.godot")).unwrap();
        assert!(updated.contains("res://addons/godot_mcp_bridge/plugin.cfg"));
        assert!(updated.contains(r#"Existing="*res://existing.gd""#));
        assert!(
            updated
                .contains(r#"GodotMcpRuntime="*res://addons/godot_mcp_bridge/runtime_bridge.gd""#)
        );

        // Installing twice should not duplicate either entry
        install_editor_bridge(dir.path(), true, true).unwrap();
        let updated_again = std::fs::read_to_string(dir.path().join("project.godot")).unwrap();
        assert_eq!(
            updated_again
                .matches("res://addons/godot_mcp_bridge/plugin.cfg")
                .count(),
            1
        );
        assert_eq!(
            updated_again
                .matches("res://addons/godot_mcp_bridge/runtime_bridge.gd")
                .count(),
            1
        );
    }
}
