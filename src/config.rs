use std::path::PathBuf;

/// Runtime configuration for the Godot MCP server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Optional explicit path to the Godot executable or its install directory.
    pub godot_path: Option<PathBuf>,
    /// Host address where the optional live Godot Editor & Runtime Bridges listen.
    pub bridge_host: String,
    /// TCP port where the live Godot Editor Bridge listens.
    pub bridge_port: u16,
    /// TCP port where the live Godot Runtime Playtest Bridge listens.
    pub runtime_port: u16,
    /// Automatically install and enable `godot_mcp_bridge` when running `launch_editor`.
    pub auto_install_bridge: bool,
    /// Automatically inject `GodotMcpRuntime` without touching project files during `run_project`.
    pub auto_inject_runtime: bool,
    /// Default timeout in seconds for headless Godot operations.
    pub operation_timeout_secs: u64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            godot_path: None,
            bridge_host: "127.0.0.1".to_string(),
            bridge_port: 6505,
            runtime_port: 6506,
            auto_install_bridge: true,
            auto_inject_runtime: true,
            operation_timeout_secs: 60,
        }
    }
}
