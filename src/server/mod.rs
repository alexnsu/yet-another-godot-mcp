pub mod params;
pub mod tools;

use std::sync::Arc;

use rmcp::handler::server::router::tool::ToolRouter;
use tokio::sync::RwLock;

use crate::{
    config::ServerConfig,
    godot::{
        discovery::{GodotInfo, detect_godot},
        operations::OperationsRunner,
        process::ProcessManager,
    },
};

/// MCP server exposing Godot 4.x project, scene, script, visual screenshot, and editor bridge tools.
#[derive(Clone)]
pub struct GodotMcpServer {
    pub config: Arc<ServerConfig>,
    pub godot_info: Arc<RwLock<Option<GodotInfo>>>,
    pub operations: Arc<OperationsRunner>,
    pub processes: Arc<ProcessManager>,
    pub(crate) tool_router: ToolRouter<Self>,
}

impl GodotMcpServer {
    /// Resolves and caches the local Godot executable info on first use.
    pub async fn ensure_godot(&self) -> Result<GodotInfo, String> {
        if let Some(cached) = self.godot_info.read().await.clone() {
            return Ok(cached);
        }

        let detected = detect_godot(self.config.godot_path.as_deref()).await?;
        let mut guard = self.godot_info.write().await;
        if let Some(cached) = guard.clone() {
            return Ok(cached);
        }
        *guard = Some(detected.clone());
        Ok(detected)
    }

    /// Gracefully terminates any managed child Godot processes.
    pub async fn shutdown(&self) {
        self.processes.stop_all().await;
    }
}
