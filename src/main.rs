use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use godot_mcp::{config::ServerConfig, server::GodotMcpServer};
use rmcp::{ServiceExt, transport::stdio};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "godot-mcp",
    version,
    about = "Rust Model Context Protocol (MCP) server for the Godot Engine"
)]
struct Cli {
    /// Path to the Godot executable or installation directory (overrides GODOT_PATH auto-detection)
    #[arg(long, env = "GODOT_PATH")]
    godot_path: Option<PathBuf>,

    /// TCP host for the optional live godot_mcp_bridge editor plugin
    #[arg(long, env = "GODOT_MCP_BRIDGE_HOST", default_value = "127.0.0.1")]
    bridge_host: String,

    /// TCP port for the optional live godot_mcp_bridge editor plugin
    #[arg(long, env = "GODOT_MCP_BRIDGE_PORT", default_value_t = 6505)]
    bridge_port: u16,

    /// TCP port for the optional live GodotMcpRuntime playtest autoload
    #[arg(long, env = "GODOT_MCP_RUNTIME_PORT", default_value_t = 6506)]
    runtime_port: u16,

    /// Automatically install/enable godot_mcp_bridge when calling launch_editor (true/false)
    #[arg(
        long,
        env = "GODOT_MCP_AUTO_BRIDGE",
        default_value_t = true,
        action = clap::ArgAction::Set
    )]
    auto_install_bridge: bool,

    /// Automatically inject GodotMcpRuntime playtest bridge without modifying project files during run_project (true/false)
    #[arg(
        long,
        env = "GODOT_MCP_AUTO_RUNTIME",
        default_value_t = true,
        action = clap::ArgAction::Set
    )]
    auto_inject_runtime: bool,

    /// Default timeout in seconds for headless Godot operations
    #[arg(long, env = "GODOT_MCP_TIMEOUT", default_value_t = 60)]
    timeout: u64,

    /// Log filter level written exclusively to stderr (e.g. info, debug, warn, error)
    #[arg(long, env = "RUST_LOG", default_value = "info")]
    log_level: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    // All diagnostic logs MUST go to stderr because stdout carries MCP JSON-RPC frames.
    let filter = EnvFilter::try_new(&cli.log_level).unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    let config = ServerConfig {
        godot_path: cli.godot_path,
        bridge_host: cli.bridge_host,
        bridge_port: cli.bridge_port,
        runtime_port: cli.runtime_port,
        auto_install_bridge: cli.auto_install_bridge,
        auto_inject_runtime: cli.auto_inject_runtime,
        operation_timeout_secs: cli.timeout,
    };

    tracing::info!("Starting godot-mcp server over stdio");

    let server = GodotMcpServer::new(config);
    let shutdown_handle = server.clone();

    let service = server.serve(stdio()).await.inspect_err(|e| {
        tracing::error!("MCP stdio transport error: {e:?}");
    })?;

    tokio::select! {
        wait_res = service.waiting() => {
            if let Err(e) = wait_res {
                tracing::warn!("MCP service ended with error: {e:?}");
            }
        }
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("Received interrupt signal, shutting down godot-mcp");
        }
    }

    shutdown_handle.shutdown().await;
    Ok(())
}
