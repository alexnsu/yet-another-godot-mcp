use std::{collections::BTreeMap, sync::Arc};

use base64::Engine;
use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::wrapper::Parameters,
    model::{
        CallToolResult, ContentBlock, Implementation, ServerCapabilities,
        ServerConfig as McpServerConfig,
    },
    tool, tool_handler, tool_router,
};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::RwLock;

use crate::{
    config::ServerConfig,
    godot::{
        bridge::{install_editor_bridge, send_bridge_command, send_runtime_command},
        operations::OperationsRunner,
        process::{
            MovieFormat, MovieRecordOptions, ProcessManager, RunProjectOptions, ScreenshotOptions,
        },
        project::{get_project_info, list_projects},
    },
    server::{GodotMcpServer, params::*},
    validation::{
        to_res_path, validate_class_name, validate_directory, validate_non_empty,
        validate_output_file_path, validate_project_dir, validate_relative_path,
    },
};

fn ok_json(value: &impl Serialize) -> Result<CallToolResult, McpError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| McpError::internal_error(format!("JSON serialization failed: {e}"), None))?;
    Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
}

fn tool_err(message: impl Into<String>, hints: &[&str]) -> Result<CallToolResult, McpError> {
    let mut text = message.into();
    if !hints.is_empty() {
        text.push_str("\n\nPossible solutions:");
        for h in hints {
            text.push_str("\n- ");
            text.push_str(h);
        }
    }
    Ok(CallToolResult::error(vec![ContentBlock::text(text)]))
}

fn properties_to_json(props: Option<BTreeMap<String, Value>>) -> Value {
    match props {
        Some(map) => Value::Object(map.into_iter().collect()),
        None => Value::Object(Default::default()),
    }
}

async fn save_base64_png_if_requested(
    data: &mut Value,
    b64: &str,
    save_to_path: Option<&str>,
) -> Result<(), String> {
    let Some(dest_str) = save_to_path else {
        return Ok(());
    };
    let dest = validate_output_file_path(dest_str).map_err(|e| e.to_string())?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("Failed to decode PNG base64: {e}"))?;
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("Failed to create directory for screenshot: {e}"))?;
    }
    tokio::fs::write(&dest, &bytes)
        .await
        .map_err(|e| format!("Failed to save screenshot to {}: {e}", dest.display()))?;
    if let Some(obj) = data.as_object_mut() {
        obj.insert(
            "saved_to_path".to_string(),
            Value::String(dest.display().to_string()),
        );
        obj.insert("png_bytes".to_string(), json!(bytes.len()));
    }
    Ok(())
}

async fn save_json_report_if_requested(
    data: &mut Value,
    save_to_path: Option<&str>,
    keep_samples_in_response: bool,
) -> Result<(), String> {
    let Some(dest_str) = save_to_path else {
        return Ok(());
    };
    let dest = validate_output_file_path(dest_str).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec_pretty(data)
        .map_err(|e| format!("Failed to serialize performance profile JSON: {e}"))?;
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("Failed to create directory for profile report: {e}"))?;
    }
    tokio::fs::write(&dest, &bytes)
        .await
        .map_err(|e| format!("Failed to save profile report to {}: {e}", dest.display()))?;
    if let Some(obj) = data.as_object_mut() {
        if !keep_samples_in_response {
            obj.remove("samples");
        }
        obj.insert(
            "saved_to_path".to_string(),
            Value::String(dest.display().to_string()),
        );
        obj.insert("saved_bytes".to_string(), json!(bytes.len()));
    }
    Ok(())
}

#[tool_router]
impl GodotMcpServer {
    pub fn new(config: ServerConfig) -> Self {
        Self {
            config: Arc::new(config),
            godot_info: Arc::new(RwLock::new(None)),
            operations: Arc::new(OperationsRunner::new()),
            processes: Arc::new(ProcessManager::new()),
            tool_router: Self::tool_router(),
        }
    }

    async fn run_project_operation(
        &self,
        project_path: &str,
        operation: &str,
        params: Value,
    ) -> Result<CallToolResult, McpError> {
        let project_dir = match validate_project_dir(project_path) {
            Ok(p) => p,
            Err(e) => {
                return tool_err(
                    e.to_string(),
                    &[
                        "Verify the path points to a directory containing project.godot",
                        "Use list_projects to locate Godot projects",
                    ],
                );
            }
        };

        let godot = match self.ensure_godot().await {
            Ok(info) => info,
            Err(e) => {
                return tool_err(
                    e,
                    &[
                        "Set GODOT_PATH to your Godot 4 executable or Steam Godot folder",
                        "Pass --godot-path when launching godot-mcp",
                    ],
                );
            }
        };

        match self
            .operations
            .execute(
                &godot.executable,
                &project_dir,
                operation,
                params,
                self.config.operation_timeout_secs,
            )
            .await
        {
            Ok(out) => ok_json(&out.data),
            Err(err) => tool_err(err, &[]),
        }
    }

    // =========================================================================
    // 1. Environment & Project Discovery
    // =========================================================================

    #[tool(
        description = "Detect the installed Godot Engine executable, version, and capabilities (such as Godot 4.4+ UID support)."
    )]
    async fn get_godot_version(&self) -> Result<CallToolResult, McpError> {
        match self.ensure_godot().await {
            Ok(info) => ok_json(&json!({
                "version": info.version,
                "major": info.major,
                "minor": info.minor,
                "patch": info.patch,
                "executable": info.executable.display().to_string(),
                "supports_uids": info.supports_uids(),
            })),
            Err(e) => tool_err(
                e,
                &[
                    "Set the GODOT_PATH environment variable to your Godot 4 executable",
                    "On Windows Steam installs, point GODOT_PATH to E:\\SteamLibrary\\steamapps\\common\\Godot Engine\\godot.windows.opt.tools.64.exe",
                ],
            ),
        }
    }

    #[tool(
        description = "Scan a directory for Godot projects (directories containing project.godot)."
    )]
    async fn list_projects(
        &self,
        Parameters(p): Parameters<ListProjectsParams>,
    ) -> Result<CallToolResult, McpError> {
        let dir = match validate_directory(&p.directory) {
            Ok(d) => d,
            Err(e) => return tool_err(e.to_string(), &["Provide an existing directory path"]),
        };
        let recursive = p.recursive.unwrap_or(false);
        let max_depth = p.max_depth.unwrap_or(4);
        match list_projects(&dir, recursive, max_depth) {
            Ok(projects) => ok_json(&json!({
                "directory": dir.display().to_string(),
                "count": projects.len(),
                "projects": projects,
            })),
            Err(e) => tool_err(e, &[]),
        }
    }

    #[tool(
        description = "Inspect project.godot metadata (main scene, renderer, autoloads, input actions, enabled plugins) and categorize project scenes, scripts, shaders, resources, and assets."
    )]
    async fn get_project_info(
        &self,
        Parameters(p): Parameters<ProjectPathParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_dir = match validate_project_dir(&p.project_path) {
            Ok(d) => d,
            Err(e) => {
                return tool_err(
                    e.to_string(),
                    &["Ensure the directory exists and contains project.godot"],
                );
            }
        };
        match get_project_info(&project_dir) {
            Ok(info) => ok_json(&info),
            Err(e) => tool_err(e, &[]),
        }
    }

    #[tool(
        description = "Read or update project.godot settings and autoload singletons via Godot ProjectSettings (supports get, set, erase, list_section, add_autoload, remove_autoload)."
    )]
    async fn configure_project_setting(
        &self,
        Parameters(p): Parameters<ConfigureProjectSettingParams>,
    ) -> Result<CallToolResult, McpError> {
        let mut payload = serde_json::Map::new();
        payload.insert("action".to_string(), Value::String(p.action));
        payload.insert("key".to_string(), Value::String(p.key));
        if let Some(val) = p.value {
            payload.insert("value".to_string(), val);
        }
        if let Some(sp) = p.singleton_path {
            let res_path = match to_res_path(&sp) {
                Ok(r) => r,
                Err(e) => return tool_err(e.to_string(), &[]),
            };
            payload.insert("singleton_path".to_string(), Value::String(res_path));
        }
        if let Some(enabled) = p.enabled {
            payload.insert("enabled".to_string(), Value::Bool(enabled));
        }

        self.run_project_operation(
            &p.project_path,
            "configure_project_setting",
            Value::Object(payload),
        )
        .await
    }

    #[tool(
        description = "Configure or remove an InputMap action in project.godot with keyboard, mouse, or joypad bindings (e.g. 'key:W', 'key:Shift+Space', 'mouse:left', 'joypad_button:0')."
    )]
    async fn add_input_action(
        &self,
        Parameters(p): Parameters<AddInputActionParams>,
    ) -> Result<CallToolResult, McpError> {
        let action_name = match validate_non_empty(&p.action_name, "action_name") {
            Ok(a) => a,
            Err(e) => return tool_err(e.to_string(), &[]),
        };

        self.run_project_operation(
            &p.project_path,
            "add_input_action",
            json!({
                "action_name": action_name,
                "events": p.events,
                "deadzone": p.deadzone.unwrap_or(0.5),
                "replace": p.replace.unwrap_or(true),
                "remove": p.remove.unwrap_or(false),
            }),
        )
        .await
    }

    // =========================================================================
    // 2. Editor & Runtime Execution
    // =========================================================================

    #[tool(
        description = "Launch the Godot Editor GUI for a project (automatically installs/enables godot_mcp_bridge by default so editor_bridge works out of the box; pass auto_install_bridge=false to opt out)."
    )]
    async fn launch_editor(
        &self,
        Parameters(p): Parameters<LaunchEditorParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_dir = match validate_project_dir(&p.project_path) {
            Ok(d) => d,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let scene = match p.scene {
            Some(s) => match to_res_path(&s) {
                Ok(r) => Some(r),
                Err(e) => return tool_err(e.to_string(), &[]),
            },
            None => None,
        };
        let godot = match self.ensure_godot().await {
            Ok(g) => g,
            Err(e) => return tool_err(e, &[]),
        };

        let auto_bridge = p
            .auto_install_bridge
            .unwrap_or(self.config.auto_install_bridge);
        let bridge_port = p.bridge_port.unwrap_or(self.config.bridge_port);
        let mut bridge_installed = false;
        if auto_bridge {
            if let Err(e) = install_editor_bridge(&project_dir, true, true) {
                return tool_err(e, &[]);
            }
            bridge_installed = true;
        }

        match self.processes.launch_editor(
            &godot.executable,
            &project_dir,
            scene.as_deref(),
            p.lsp_port,
            Some(bridge_port),
            Some(self.config.runtime_port),
        ) {
            Ok(pid) => ok_json(&json!({
                "launched": true,
                "pid": pid,
                "project_path": project_dir.display().to_string(),
                "scene": scene,
                "bridge_installed": bridge_installed,
                "bridge_port": bridge_port,
            })),
            Err(e) => tool_err(e, &[]),
        }
    }

    #[tool(
        description = "Run a Godot project (or specific scene) in debug mode in the background, dynamically injecting GodotMcpRuntime by default (zero project edits) so runtime_playtest_* tools work immediately out of the box."
    )]
    async fn run_project(
        &self,
        Parameters(p): Parameters<RunProjectParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_dir = match validate_project_dir(&p.project_path) {
            Ok(d) => d,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let session_id = match p.session_id.as_deref() {
            Some(id) => match validate_non_empty(id, "session_id") {
                Ok(v) => v.to_string(),
                Err(e) => return tool_err(e.to_string(), &[]),
            },
            None => "default".to_string(),
        };
        let scene = match p.scene {
            Some(s) => match to_res_path(&s) {
                Ok(r) => Some(r),
                Err(e) => return tool_err(e.to_string(), &[]),
            },
            None => None,
        };
        let godot = match self.ensure_godot().await {
            Ok(g) => g,
            Err(e) => return tool_err(e, &[]),
        };

        let enable_playtest_bridge = p
            .enable_playtest_bridge
            .unwrap_or(self.config.auto_inject_runtime);
        let runtime_port = p.runtime_port.unwrap_or(self.config.runtime_port);
        let profile_on_start = p.profile_on_start.unwrap_or(false);
        let profile_measure_gpu = p.profile_measure_gpu.unwrap_or(false);

        let opts = RunProjectOptions {
            scene: scene.clone(),
            headless: p.headless.unwrap_or(false),
            debug_collisions: p.debug_collisions.unwrap_or(false),
            debug_navigation: p.debug_navigation.unwrap_or(false),
            user_args: p.user_args,
            inject_runtime_bridge: enable_playtest_bridge,
            runtime_port,
            profile_on_start,
            profile_duration_ms: p.profile_duration_ms,
            profile_measure_gpu,
        };

        match self
            .processes
            .run_project(&godot.executable, &session_id, &project_dir, opts)
            .await
        {
            Ok(pid) => {
                let mut resp = json!({
                    "started": true,
                    "session_id": session_id,
                    "pid": pid,
                    "project_path": project_dir.display().to_string(),
                    "scene": scene,
                    "playtest_bridge_enabled": enable_playtest_bridge,
                    "runtime_port": if enable_playtest_bridge { Some(runtime_port) } else { None },
                });
                if profile_on_start && let Some(obj) = resp.as_object_mut() {
                    obj.insert("profile_on_start".to_string(), json!(true));
                    if let Some(dur) = p.profile_duration_ms {
                        obj.insert("profile_duration_ms".to_string(), json!(dur));
                    }
                    obj.insert("profile_measure_gpu".to_string(), json!(profile_measure_gpu));
                }
                ok_json(&resp)
            }
            Err(e) => tool_err(e, &[]),
        }
    }

    #[tool(
        description = "Retrieve captured stdout, stderr, running status, exit code, and parsed Godot errors/warnings from a run_project session."
    )]
    async fn get_debug_output(
        &self,
        Parameters(p): Parameters<GetDebugOutputParams>,
    ) -> Result<CallToolResult, McpError> {
        let session_id = p.session_id.as_deref().unwrap_or("default");
        let clear = p.clear.unwrap_or(false);
        let tail_lines = p.tail_lines.unwrap_or(200);

        match self
            .processes
            .get_debug_output(session_id, clear, tail_lines)
            .await
        {
            Ok(report) => ok_json(&report),
            Err(e) => tool_err(e, &["Call run_project before polling get_debug_output"]),
        }
    }

    #[tool(
        description = "Stop a running Godot project session started by run_project and return its final output and diagnostics."
    )]
    async fn stop_project(
        &self,
        Parameters(p): Parameters<StopProjectParams>,
    ) -> Result<CallToolResult, McpError> {
        let target = match p.session_id.as_deref().map(str::trim) {
            None | Some("*") | Some("all") => None,
            Some(id) => Some(id),
        };

        match self.processes.stop_project(target).await {
            Ok(reports) => ok_json(&json!({
                "stopped_count": reports.len(),
                "sessions": reports,
            })),
            Err(e) => tool_err(e, &[]),
        }
    }

    #[tool(
        description = "Execute a standalone GDScript (extending SceneTree or MainLoop) headlessly inside the project and return exit code, stdout, stderr, and diagnostics."
    )]
    async fn run_script(
        &self,
        Parameters(p): Parameters<RunScriptParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_dir = match validate_project_dir(&p.project_path) {
            Ok(d) => d,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let script_res = match to_res_path(&p.script_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let rel = validate_relative_path(&p.script_path).unwrap_or_default();
        if !project_dir.join(&rel).is_file() {
            return tool_err(
                format!(
                    "Script file does not exist: {}",
                    project_dir.join(&rel).display()
                ),
                &["Verify script_path relative to project_path"],
            );
        }
        let godot = match self.ensure_godot().await {
            Ok(g) => g,
            Err(e) => return tool_err(e, &[]),
        };
        let timeout = p.timeout_secs.unwrap_or(self.config.operation_timeout_secs);

        match self
            .processes
            .run_script(
                &godot.executable,
                &project_dir,
                &script_res,
                &p.user_args,
                timeout,
            )
            .await
        {
            Ok(report) => ok_json(&report),
            Err(e) => tool_err(e, &[]),
        }
    }

    // =========================================================================
    // 3. Scene & Node Authoring (Engine-Validated)
    // =========================================================================

    #[tool(
        description = "Create a new Godot .tscn scene with the specified root Node type, optional root node name, optional script, and initial properties."
    )]
    async fn create_scene(
        &self,
        Parameters(p): Parameters<CreateSceneParams>,
    ) -> Result<CallToolResult, McpError> {
        let scene_res = match to_res_path(&p.scene_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let root_type = p.root_node_type.as_deref().unwrap_or("Node2D");
        if let Err(e) = validate_class_name(root_type) {
            return tool_err(e.to_string(), &[]);
        }

        let mut payload = serde_json::Map::new();
        payload.insert("scene_path".to_string(), Value::String(scene_res));
        payload.insert(
            "root_node_type".to_string(),
            Value::String(root_type.to_string()),
        );
        if let Some(name) = p.root_node_name {
            payload.insert("root_node_name".to_string(), Value::String(name));
        }
        if let Some(sp) = p.script_path {
            let sp_res = match to_res_path(&sp) {
                Ok(r) => r,
                Err(e) => return tool_err(e.to_string(), &[]),
            };
            payload.insert("script_path".to_string(), Value::String(sp_res));
        }
        if p.properties.is_some() {
            payload.insert("properties".to_string(), properties_to_json(p.properties));
        }

        self.run_project_operation(&p.project_path, "create_scene", Value::Object(payload))
            .await
    }

    #[tool(
        description = "Inspect a .tscn/.scn scene tree, returning every node's path, class type, attached script, groups, instanced child scene path, key properties, and signal connections."
    )]
    async fn inspect_scene(
        &self,
        Parameters(p): Parameters<InspectSceneParams>,
    ) -> Result<CallToolResult, McpError> {
        let scene_res = match to_res_path(&p.scene_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };

        self.run_project_operation(
            &p.project_path,
            "inspect_scene",
            json!({
                "scene_path": scene_res,
                "max_depth": p.max_depth.unwrap_or(-1),
                "include_properties": p.include_properties.unwrap_or(true),
            }),
        )
        .await
    }

    #[tool(
        description = "Add a node of a given Godot class (or global class_name) to an existing scene, with optional script, groups, and rich typed properties (Vector2, Vector3, Color, inline Resources like RectangleShape2D)."
    )]
    async fn add_node(
        &self,
        Parameters(p): Parameters<AddNodeParams>,
    ) -> Result<CallToolResult, McpError> {
        let scene_res = match to_res_path(&p.scene_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        if let Err(e) = validate_class_name(&p.node_type) {
            return tool_err(e.to_string(), &[]);
        }
        let node_name = match validate_non_empty(&p.node_name, "node_name") {
            Ok(n) => n.to_string(),
            Err(e) => return tool_err(e.to_string(), &[]),
        };

        let mut payload = serde_json::Map::new();
        payload.insert("scene_path".to_string(), Value::String(scene_res));
        payload.insert(
            "parent_node_path".to_string(),
            Value::String(p.parent_node_path.unwrap_or_else(|| ".".to_string())),
        );
        payload.insert("node_type".to_string(), Value::String(p.node_type));
        payload.insert("node_name".to_string(), Value::String(node_name));

        if let Some(sp) = p.script_path {
            let sp_res = match to_res_path(&sp) {
                Ok(r) => r,
                Err(e) => return tool_err(e.to_string(), &[]),
            };
            payload.insert("script_path".to_string(), Value::String(sp_res));
        }
        if let Some(groups) = p.groups {
            payload.insert("groups".to_string(), json!(groups));
        }
        if p.properties.is_some() {
            payload.insert("properties".to_string(), properties_to_json(p.properties));
        }

        self.run_project_operation(&p.project_path, "add_node", Value::Object(payload))
            .await
    }

    #[tool(
        description = "Update an existing node inside a scene: rename, reparent, attach/detach script, modify properties, or add/remove groups."
    )]
    async fn update_node(
        &self,
        Parameters(p): Parameters<UpdateNodeParams>,
    ) -> Result<CallToolResult, McpError> {
        let scene_res = match to_res_path(&p.scene_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };

        let mut payload = serde_json::Map::new();
        payload.insert("scene_path".to_string(), Value::String(scene_res));
        payload.insert("node_path".to_string(), Value::String(p.node_path));
        if let Some(nn) = p.new_name {
            payload.insert("new_name".to_string(), Value::String(nn));
        }
        if let Some(np) = p.new_parent_path {
            payload.insert("new_parent_path".to_string(), Value::String(np));
        }
        if let Some(sp) = p.script_path {
            if sp.trim().is_empty() {
                payload.insert("script_path".to_string(), Value::String(String::new()));
            } else {
                let sp_res = match to_res_path(&sp) {
                    Ok(r) => r,
                    Err(e) => return tool_err(e.to_string(), &[]),
                };
                payload.insert("script_path".to_string(), Value::String(sp_res));
            }
        }
        if p.properties.is_some() {
            payload.insert("properties".to_string(), properties_to_json(p.properties));
        }
        if let Some(ag) = p.add_groups {
            payload.insert("add_groups".to_string(), json!(ag));
        }
        if let Some(rg) = p.remove_groups {
            payload.insert("remove_groups".to_string(), json!(rg));
        }

        self.run_project_operation(&p.project_path, "update_node", Value::Object(payload))
            .await
    }

    #[tool(description = "Remove a non-root node (and its subtree) from an existing Godot scene.")]
    async fn delete_node(
        &self,
        Parameters(p): Parameters<DeleteNodeParams>,
    ) -> Result<CallToolResult, McpError> {
        let scene_res = match to_res_path(&p.scene_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };

        self.run_project_operation(
            &p.project_path,
            "delete_node",
            json!({
                "scene_path": scene_res,
                "node_path": p.node_path,
            }),
        )
        .await
    }

    #[tool(
        description = "Instantiate a child .tscn scene inside a parent scene while preserving proper Godot 4 instanced-scene ownership."
    )]
    async fn instantiate_scene(
        &self,
        Parameters(p): Parameters<InstantiateSceneParams>,
    ) -> Result<CallToolResult, McpError> {
        let scene_res = match to_res_path(&p.scene_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let child_res = match to_res_path(&p.child_scene_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };

        let mut payload = serde_json::Map::new();
        payload.insert("scene_path".to_string(), Value::String(scene_res));
        payload.insert("child_scene_path".to_string(), Value::String(child_res));
        payload.insert(
            "parent_node_path".to_string(),
            Value::String(p.parent_node_path.unwrap_or_else(|| ".".to_string())),
        );
        if let Some(name) = p.instance_name {
            payload.insert("instance_name".to_string(), Value::String(name));
        }
        if p.properties.is_some() {
            payload.insert("properties".to_string(), properties_to_json(p.properties));
        }

        self.run_project_operation(&p.project_path, "instantiate_scene", Value::Object(payload))
            .await
    }

    #[tool(
        description = "Persistently connect (or disconnect) a signal between two nodes inside a .tscn scene."
    )]
    async fn connect_signal(
        &self,
        Parameters(p): Parameters<ConnectSignalParams>,
    ) -> Result<CallToolResult, McpError> {
        let scene_res = match to_res_path(&p.scene_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let signal_name = match validate_non_empty(&p.signal_name, "signal_name") {
            Ok(s) => s.to_string(),
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let method_name = match validate_non_empty(&p.method_name, "method_name") {
            Ok(m) => m.to_string(),
            Err(e) => return tool_err(e.to_string(), &[]),
        };

        let mut payload = serde_json::Map::new();
        payload.insert("scene_path".to_string(), Value::String(scene_res));
        payload.insert(
            "source_node_path".to_string(),
            Value::String(p.source_node_path),
        );
        payload.insert("signal_name".to_string(), Value::String(signal_name));
        payload.insert(
            "target_node_path".to_string(),
            Value::String(p.target_node_path),
        );
        payload.insert("method_name".to_string(), Value::String(method_name));
        payload.insert(
            "disconnect".to_string(),
            Value::Bool(p.disconnect.unwrap_or(false)),
        );
        if let Some(flags) = p.flags {
            payload.insert("flags".to_string(), json!(flags));
        }

        self.run_project_operation(&p.project_path, "connect_signal", Value::Object(payload))
            .await
    }

    #[tool(
        description = "Assign a Texture2D resource to a Sprite2D, Sprite3D, or TextureRect node inside a scene."
    )]
    async fn load_sprite(
        &self,
        Parameters(p): Parameters<LoadSpriteParams>,
    ) -> Result<CallToolResult, McpError> {
        let scene_res = match to_res_path(&p.scene_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let tex_res = match to_res_path(&p.texture_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };

        self.run_project_operation(
            &p.project_path,
            "load_sprite",
            json!({
                "scene_path": scene_res,
                "node_path": p.node_path,
                "texture_path": tex_res,
            }),
        )
        .await
    }

    #[tool(
        description = "Resave a Godot scene file (optionally to a new path to create a variant)."
    )]
    async fn save_scene(
        &self,
        Parameters(p): Parameters<SaveSceneParams>,
    ) -> Result<CallToolResult, McpError> {
        let scene_res = match to_res_path(&p.scene_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let mut payload = serde_json::Map::new();
        payload.insert("scene_path".to_string(), Value::String(scene_res));
        if let Some(np) = p.new_path {
            let np_res = match to_res_path(&np) {
                Ok(r) => r,
                Err(e) => return tool_err(e.to_string(), &[]),
            };
            payload.insert("new_path".to_string(), Value::String(np_res));
        }

        self.run_project_operation(&p.project_path, "save_scene", Value::Object(payload))
            .await
    }

    #[tool(
        description = "Export MeshInstance3D items (and optional sibling CollisionShape3D shapes) from a 3D scene into a Godot MeshLibrary resource for GridMap."
    )]
    async fn export_mesh_library(
        &self,
        Parameters(p): Parameters<ExportMeshLibraryParams>,
    ) -> Result<CallToolResult, McpError> {
        let scene_res = match to_res_path(&p.scene_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let out_res = match to_res_path(&p.output_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };

        let mut payload = serde_json::Map::new();
        payload.insert("scene_path".to_string(), Value::String(scene_res));
        payload.insert("output_path".to_string(), Value::String(out_res));
        if let Some(names) = p.mesh_item_names {
            payload.insert("mesh_item_names".to_string(), json!(names));
        }

        self.run_project_operation(
            &p.project_path,
            "export_mesh_library",
            Value::Object(payload),
        )
        .await
    }

    // =========================================================================
    // 4. Static Validation, Asset Import, UIDs & Class Docs
    // =========================================================================

    #[tool(
        description = "Validate GDScript syntax, static types, and project autoload references inside the project's autoload context (captures all parse, compile, and warning diagnostics). Validates a single script or all .gd files in the project."
    )]
    async fn validate_script(
        &self,
        Parameters(p): Parameters<ValidateScriptParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_dir = match validate_project_dir(&p.project_path) {
            Ok(d) => d,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let script_res = match p.script_path {
            Some(sp) => {
                let rel = match validate_relative_path(&sp) {
                    Ok(r) => r,
                    Err(e) => return tool_err(e.to_string(), &[]),
                };
                if !project_dir.join(&rel).is_file() {
                    return tool_err(
                        format!(
                            "Script does not exist: {}",
                            project_dir.join(&rel).display()
                        ),
                        &[],
                    );
                }
                Some(format!("res://{rel}"))
            }
            None => None,
        };
        let godot = match self.ensure_godot().await {
            Ok(g) => g,
            Err(e) => return tool_err(e, &[]),
        };

        match self
            .processes
            .validate_script(
                &godot.executable,
                &project_dir,
                script_res.as_deref(),
                p.include_addons.unwrap_or(false),
                self.config.operation_timeout_secs,
            )
            .await
        {
            Ok(report) => ok_json(&report),
            Err(e) => tool_err(e, &[]),
        }
    }

    #[tool(
        description = "Run Godot headless resource import (`--headless --import`) so newly added images, audio, and 3D assets generate .import metadata and become loadable via res://."
    )]
    async fn import_resources(
        &self,
        Parameters(p): Parameters<ImportResourcesParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_dir = match validate_project_dir(&p.project_path) {
            Ok(d) => d,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let godot = match self.ensure_godot().await {
            Ok(g) => g,
            Err(e) => return tool_err(e, &[]),
        };
        let timeout = p.timeout_secs.unwrap_or(120);

        match self
            .processes
            .import_resources(&godot.executable, &project_dir, timeout)
            .await
        {
            Ok((exit_code, stdout, stderr, diagnostics)) => ok_json(&json!({
                "success": exit_code == 0,
                "exit_code": exit_code,
                "diagnostics": diagnostics,
                "stdout": stdout.trim(),
                "stderr": stderr.trim(),
            })),
            Err(e) => tool_err(e, &[]),
        }
    }

    #[tool(
        description = "Get the Godot 4.4+ uid:// identifier for a scene, script, resource, or asset file."
    )]
    async fn get_uid(
        &self,
        Parameters(p): Parameters<GetUidParams>,
    ) -> Result<CallToolResult, McpError> {
        let godot = match self.ensure_godot().await {
            Ok(g) => g,
            Err(e) => return tool_err(e, &[]),
        };
        if !godot.supports_uids() {
            return tool_err(
                format!(
                    "Resource UIDs require Godot 4.4 or later (detected: {}).",
                    godot.version
                ),
                &[],
            );
        }
        let file_res = match to_res_path(&p.file_path) {
            Ok(r) => r,
            Err(e) => return tool_err(e.to_string(), &[]),
        };

        self.run_project_operation(&p.project_path, "get_uid", json!({ "file_path": file_res }))
            .await
    }

    #[tool(
        description = "Resave scenes/resources and generate missing .uid sidecar files across a Godot 4.4+ project."
    )]
    async fn update_project_uids(
        &self,
        Parameters(p): Parameters<ProjectPathParams>,
    ) -> Result<CallToolResult, McpError> {
        let godot = match self.ensure_godot().await {
            Ok(g) => g,
            Err(e) => return tool_err(e, &[]),
        };
        if !godot.supports_uids() {
            return tool_err(
                format!(
                    "Resource UIDs require Godot 4.4 or later (detected: {}).",
                    godot.version
                ),
                &[],
            );
        }

        self.run_project_operation(&p.project_path, "resave_resources", json!({}))
            .await
    }

    #[tool(
        description = "Query Godot ClassDB documentation directly from the local engine binary: search classes or inspect methods, properties, signals, and enums of a specific Godot class."
    )]
    async fn get_class_docs(
        &self,
        Parameters(p): Parameters<GetClassDocsParams>,
    ) -> Result<CallToolResult, McpError> {
        if let Some(ref cls) = p.class_name
            && let Err(e) = validate_class_name(cls)
        {
            return tool_err(e.to_string(), &[]);
        }

        let mut payload = serde_json::Map::new();
        if let Some(cls) = p.class_name {
            payload.insert("class_name".to_string(), Value::String(cls));
        }
        if let Some(search) = p.search {
            payload.insert("search".to_string(), Value::String(search));
        }
        if let Some(inc) = p.include_inherited {
            payload.insert("include_inherited".to_string(), Value::Bool(inc));
        }
        if let Some(mf) = p.member_filter {
            payload.insert("member_filter".to_string(), Value::String(mf));
        }

        if let Some(proj) = p.project_path {
            return self
                .run_project_operation(&proj, "get_class_docs", Value::Object(payload))
                .await;
        }

        let godot = match self.ensure_godot().await {
            Ok(g) => g,
            Err(e) => return tool_err(e, &[]),
        };
        match self
            .operations
            .execute_scratch(
                &godot.executable,
                "get_class_docs",
                Value::Object(payload),
                self.config.operation_timeout_secs,
            )
            .await
        {
            Ok(out) => ok_json(&out.data),
            Err(e) => tool_err(e, &[]),
        }
    }

    // =========================================================================
    // 5. Visual Screenshot Verification & Optional Live Editor Bridge
    // =========================================================================

    #[tool(
        description = "Render a Godot project or specific scene for a short number of frames and return the rendered frame as an inline PNG image for visual inspection."
    )]
    async fn capture_scene_screenshot(
        &self,
        Parameters(p): Parameters<CaptureScreenshotParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_dir = match validate_project_dir(&p.project_path) {
            Ok(d) => d,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let scene = match p.scene {
            Some(s) => match to_res_path(&s) {
                Ok(r) => Some(r),
                Err(e) => return tool_err(e.to_string(), &[]),
            },
            None => None,
        };
        let save_to_path = match p.save_to_path {
            Some(dest) => match validate_output_file_path(&dest) {
                Ok(path) => Some(path),
                Err(e) => return tool_err(e.to_string(), &[]),
            },
            None => None,
        };
        let godot = match self.ensure_godot().await {
            Ok(g) => g,
            Err(e) => return tool_err(e, &[]),
        };

        let opts = ScreenshotOptions {
            scene: scene.clone(),
            width: p.width.unwrap_or(1280),
            height: p.height.unwrap_or(720),
            wait_frames: p.wait_frames.unwrap_or(3),
            fps: p.fps.unwrap_or(30),
            debug_collisions: p.debug_collisions.unwrap_or(false),
            debug_navigation: p.debug_navigation.unwrap_or(false),
            save_to_path,
            timeout_secs: self.config.operation_timeout_secs,
        };

        match self
            .processes
            .capture_scene_screenshot(&godot.executable, &project_dir, opts)
            .await
        {
            Ok(res) => {
                let b64 = base64::engine::general_purpose::STANDARD.encode(&res.png_bytes);
                let meta = json!({
                    "captured": true,
                    "scene": scene,
                    "frames_rendered": res.frame_count,
                    "png_bytes": res.png_bytes.len(),
                    "saved_to_path": res.saved_path.map(|sp| sp.display().to_string()),
                });
                let text = serde_json::to_string_pretty(&meta).unwrap_or_default();
                Ok(CallToolResult::success(vec![
                    ContentBlock::text(text),
                    ContentBlock::image(b64, "image/png"),
                ]))
            }
            Err(e) => tool_err(
                e,
                &[
                    "Ensure the scene or project main_scene starts without blocking errors",
                    "Verify a GPU/display driver is available (Movie Maker mode cannot use --headless)",
                ],
            ),
        }
    }

    #[tool(
        description = "Record a Godot project or specific scene to a video file (.ogv, .avi) or PNG sequence (.png) using Godot's --write-movie Movie Maker mode for a specified duration or frame count. Supports custom resolution, FPS, quality, and audio muting/minimization, returning compact JSON metadata (never raw video bytes) to preserve agent context."
    )]
    async fn record_scene_movie(
        &self,
        Parameters(p): Parameters<RecordMovieParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_dir = match validate_project_dir(&p.project_path) {
            Ok(d) => d,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let output_path = match validate_output_file_path(&p.output_path) {
            Ok(path) => path,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let format = match MovieFormat::from_output_path(&output_path) {
            Ok(f) => f,
            Err(e) => return tool_err(e, &[]),
        };
        let scene = match p.scene {
            Some(s) => match to_res_path(&s) {
                Ok(r) => Some(r),
                Err(e) => return tool_err(e.to_string(), &[]),
            },
            None => None,
        };

        if p.width.is_some() != p.height.is_some() {
            return tool_err(
                "Both `width` and `height` must be specified together to override movie resolution.",
                &["Provide both width and height (e.g. width=640, height=360), or omit both to use the project's default resolution."],
            );
        }

        let fps = p.fps.unwrap_or(15).clamp(1, 120);
        let (frames, est_duration_secs) = match p.frames {
            Some(f) => {
                if f == 0 {
                    return tool_err("`frames` must be greater than 0.", &[]);
                }
                (f, (f as f64) / (fps as f64))
            }
            None => {
                let dur = p.duration_secs.unwrap_or(3.0);
                if !dur.is_finite() || dur <= 0.0 {
                    return tool_err("`duration_secs` must be a positive finite number.", &[]);
                }
                let calc = (dur * (fps as f64)).ceil().max(1.0);
                if calc > 36_000.0 {
                    return tool_err(
                        format!(
                            "Requested recording ({dur:.2}s @ {fps} FPS = {calc:.0} frames) exceeds the maximum of 36,000 frames."
                        ),
                        &["Lower duration_secs or fps."],
                    );
                }
                (calc as u32, dur)
            }
        };

        if let Some(q) = p.video_quality
            && (!q.is_finite() || !(0.0..=1.0).contains(&q))
        {
            return tool_err("`video_quality` must be between 0.0 and 1.0.", &[]);
        }

        let godot = match self.ensure_godot().await {
            Ok(g) => g,
            Err(e) => return tool_err(e, &[]),
        };

        let default_timeout = self
            .config
            .operation_timeout_secs
            .max((est_duration_secs.ceil() as u64).saturating_mul(3).saturating_add(30));

        let opts = MovieRecordOptions {
            output_path,
            format,
            scene,
            frames,
            fps,
            width: p.width,
            height: p.height,
            disable_audio: p.disable_audio.unwrap_or(true),
            video_quality: p.video_quality,
            disable_vsync: p.disable_vsync.unwrap_or(true),
            debug_collisions: p.debug_collisions.unwrap_or(false),
            debug_navigation: p.debug_navigation.unwrap_or(false),
            timeout_secs: p.timeout_secs.unwrap_or(default_timeout),
        };

        match self
            .processes
            .record_scene_movie(&godot.executable, &project_dir, opts)
            .await
        {
            Ok(res) => ok_json(&res),
            Err(e) => tool_err(
                e,
                &[
                    "Ensure the scene or project main_scene starts without blocking errors",
                    "Verify a GPU/display driver is available (Movie Maker mode cannot use --headless)",
                    "Use '.ogv' (recommended, compact), '.avi', or '.png' as the output_path extension",
                ],
            ),
        }
    }

    #[tool(
        description = "Install the optional `godot_mcp_bridge` EditorPlugin and `GodotMcpRuntime` playtest autoload into a project's `addons/godot_mcp_bridge/` folder and optionally enable them in project.godot."
    )]
    async fn install_editor_bridge(
        &self,
        Parameters(p): Parameters<InstallEditorBridgeParams>,
    ) -> Result<CallToolResult, McpError> {
        let project_dir = match validate_project_dir(&p.project_path) {
            Ok(d) => d,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let enable_editor = p.enable.unwrap_or(true);
        let enable_runtime = p.enable_runtime.unwrap_or(true);
        match install_editor_bridge(&project_dir, enable_editor, enable_runtime) {
            Ok(report) => ok_json(&report),
            Err(e) => tool_err(e, &[]),
        }
    }

    #[tool(
        description = "Send a live command to the running Godot Editor via the `godot_mcp_bridge` plugin (ping, get_editor_state, reload_filesystem, open_scene, play_main_scene, play_current_scene, play_custom_scene, stop_playing, capture_editor_screenshot)."
    )]
    async fn editor_bridge(
        &self,
        Parameters(p): Parameters<EditorBridgeParams>,
    ) -> Result<CallToolResult, McpError> {
        let command = match validate_non_empty(&p.command, "command") {
            Ok(c) => c,
            Err(e) => return tool_err(e.to_string(), &[]),
        };
        let host = p.host.as_deref().unwrap_or(&self.config.bridge_host);
        let port = p.port.unwrap_or(self.config.bridge_port);
        let params = p.params.unwrap_or_else(|| json!({}));

        match send_bridge_command(host, port, command, params, 20).await {
            Ok(mut data) => {
                if command == "capture_editor_screenshot"
                    && let Some(b64) = data
                        .as_object_mut()
                        .and_then(|obj| obj.remove("png_base64"))
                        .and_then(|v| v.as_str().map(ToString::to_string))
                {
                    if let Err(e) =
                        save_base64_png_if_requested(&mut data, &b64, p.save_to_path.as_deref())
                            .await
                    {
                        return tool_err(e, &[]);
                    }
                    let summary = serde_json::to_string_pretty(&data).unwrap_or_default();
                    return Ok(CallToolResult::success(vec![
                        ContentBlock::text(summary),
                        ContentBlock::image(b64, "image/png"),
                    ]));
                }
                ok_json(&data)
            }
            Err(e) => tool_err(e, &[]),
        }
    }

    // =========================================================================
    // 6. Autonomous Runtime Playtest Bridge (Running Game Process)
    // =========================================================================

    #[tool(
        description = "Inspect a live running Godot game via GodotMcpRuntime: mode='ping' (FPS, active scene, viewport/window/canvas metrics), 'tree' (live SceneTree or node_path subtree with optional/truncated script_vars), 'node' (single node_path or batch node_paths), or 'find' (search nodes by name_pattern, text_contains, class_name/type, group, visible_only)."
    )]
    async fn runtime_playtest_state(
        &self,
        Parameters(p): Parameters<RuntimePlaytestStateParams>,
    ) -> Result<CallToolResult, McpError> {
        let (command, params) = match build_state_command(&p) {
            Ok(v) => v,
            Err((msg, hints)) => return tool_err(msg, &hints),
        };

        let host = p.host.as_deref().unwrap_or(&self.config.bridge_host);
        let port = p.port.unwrap_or(self.config.runtime_port);
        match send_runtime_command(host, port, command, params, 15).await {
            Ok(data) => ok_json(&data),
            Err(e) => tool_err(e, &[]),
        }
    }

    #[tool(
        description = "Inject live inputs into a running Godot game via GodotMcpRuntime: kind='action', 'key', 'click' (Control or Node2D, auto-scrolls ScrollContainers and reports clipped/occluded/hit_node_path), 'mouse_move', 'drag', 'scroll', or 'wait'. Supports canvas_coords and 2D world_coords."
    )]
    async fn runtime_playtest_input(
        &self,
        Parameters(p): Parameters<RuntimePlaytestInputParams>,
    ) -> Result<CallToolResult, McpError> {
        let (command, params) = match build_input_command(&p) {
            Ok(v) => v,
            Err((msg, hints)) => return tool_err(msg, &hints),
        };

        let host = p.host.as_deref().unwrap_or(&self.config.bridge_host);
        let port = p.port.unwrap_or(self.config.runtime_port);
        let timeout_secs = (u64::from(p.duration_ms.unwrap_or(120)) / 1000) + 15;
        match send_runtime_command(host, port, command, params, timeout_secs).await {
            Ok(data) => ok_json(&data),
            Err(e) => tool_err(e, &[]),
        }
    }

    #[tool(
        description = "Capture a live PNG screenshot of the currently running Godot game viewport mid-playtest via GodotMcpRuntime (includes viewport_size, window_size, canvas_size, and original dimensions for coordinate mapping) and return it as an inline image."
    )]
    async fn runtime_playtest_screenshot(
        &self,
        Parameters(p): Parameters<RuntimePlaytestScreenshotParams>,
    ) -> Result<CallToolResult, McpError> {
        let host = p.host.as_deref().unwrap_or(&self.config.bridge_host);
        let port = p.port.unwrap_or(self.config.runtime_port);
        let params = json!({
            "max_width": p.max_width.unwrap_or(0),
        });

        match send_runtime_command(host, port, "capture_screenshot", params, 20).await {
            Ok(mut data) => {
                let Some(b64) = data
                    .as_object_mut()
                    .and_then(|obj| obj.remove("png_base64"))
                    .and_then(|v| v.as_str().map(ToString::to_string))
                else {
                    return tool_err("Runtime bridge response did not include png_base64", &[]);
                };

                if let Err(e) =
                    save_base64_png_if_requested(&mut data, &b64, p.save_to_path.as_deref()).await
                {
                    return tool_err(e, &[]);
                }

                let summary = serde_json::to_string_pretty(&data).unwrap_or_default();
                Ok(CallToolResult::success(vec![
                    ContentBlock::text(summary),
                    ContentBlock::image(b64, "image/png"),
                ]))
            }
            Err(e) => tool_err(e, &[]),
        }
    }

    #[tool(
        description = "Mutate state or control execution in a live running Godot game via GodotMcpRuntime: operation='set_property', 'call_method' (with Variant deserialization/coercion), 'change_scene', 'reload_scene', 'pause', 'resume', 'step_frames', or 'set_time_scale'."
    )]
    async fn runtime_playtest_mutate(
        &self,
        Parameters(p): Parameters<RuntimePlaytestMutateParams>,
    ) -> Result<CallToolResult, McpError> {
        let (command, params) = match build_mutate_command(&p) {
            Ok(v) => v,
            Err((msg, hints)) => return tool_err(msg, &hints),
        };

        let host = p.host.as_deref().unwrap_or(&self.config.bridge_host);
        let port = p.port.unwrap_or(self.config.runtime_port);
        let timeout_secs = if command == "step_frames" {
            15 + (u64::from(p.frames.unwrap_or(1)) / 20)
        } else {
            15
        };
        match send_runtime_command(host, port, command, params, timeout_secs).await {
            Ok(data) => ok_json(&data),
            Err(e) => tool_err(e, &[]),
        }
    }

    #[tool(
        description = "Execute an ordered sequence of playtest steps (inputs, waits, pause/resume/step_frames, mutations, state reads, and optional screenshots) atomically inside GodotMcpRuntime in a single RPC call with zero round-trip timing drift."
    )]
    async fn runtime_playtest_sequence(
        &self,
        Parameters(p): Parameters<RuntimePlaytestSequenceParams>,
    ) -> Result<CallToolResult, McpError> {
        if p.steps.is_empty() {
            return tool_err("steps cannot be empty", &[]);
        }

        let mut compiled_steps = Vec::with_capacity(p.steps.len());
        let mut save_targets: Vec<StepSaveTarget> = Vec::with_capacity(p.steps.len());
        let mut total_duration_ms: u64 = 0;
        let mut total_frames: u64 = 0;

        for (idx, raw_step) in p.steps.iter().enumerate() {
            let normalized = match normalize_sequence_step(idx, raw_step) {
                Ok(n) => n,
                Err(msg) => return tool_err(msg, &[]),
            };
            total_duration_ms += normalized.est_duration_ms;
            total_frames += normalized.est_frames;
            save_targets.push(normalized.save_target);

            let mut step_obj = serde_json::Map::new();
            step_obj.insert(
                "command".to_string(),
                Value::String(normalized.command.to_string()),
            );
            step_obj.insert("params".to_string(), normalized.params);
            if let Some(label) = normalized.label {
                step_obj.insert("label".to_string(), Value::String(label));
            }
            compiled_steps.push(Value::Object(step_obj));
        }

        let stop_on_error = p.stop_on_error.unwrap_or(true);
        let timeout_secs = 30 + (total_duration_ms / 1000) + (total_frames / 20);
        let host = p.host.as_deref().unwrap_or(&self.config.bridge_host);
        let port = p.port.unwrap_or(self.config.runtime_port);

        match send_runtime_command(
            host,
            port,
            "execute_sequence",
            json!({
                "steps": compiled_steps,
                "stop_on_error": stop_on_error,
            }),
            timeout_secs,
        )
        .await
        {
            Ok(mut data) => {
                let mut images: Vec<ContentBlock> = Vec::new();
                if let Some(results) = data.get_mut("results").and_then(|v| v.as_array_mut()) {
                    for entry in results.iter_mut() {
                        let step_idx = entry.get("index").and_then(|v| v.as_u64()).map(|n| n as usize);
                        let maybe_b64 = entry
                            .get_mut("data")
                            .and_then(|d| d.as_object_mut())
                            .and_then(|obj| obj.remove("png_base64"))
                            .and_then(|v| v.as_str().map(ToString::to_string));

                        if let Some(b64) = maybe_b64 {
                            let save_path = step_idx.and_then(|i| match save_targets.get(i) {
                                Some(StepSaveTarget::Png(p)) => Some(p.as_str()),
                                _ => None,
                            });
                            if let Some(step_data) = entry.get_mut("data") {
                                if let Err(e) =
                                    save_base64_png_if_requested(step_data, &b64, save_path).await
                                {
                                    return tool_err(e, &[]);
                                }
                                if let Some(obj) = step_data.as_object_mut() {
                                    obj.insert("image_index".to_string(), json!(images.len()));
                                }
                            }
                            images.push(ContentBlock::image(b64, "image/png"));
                        } else if let Some(StepSaveTarget::ProfileJson { path, keep_samples }) =
                            step_idx.and_then(|i| save_targets.get(i))
                            && entry.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
                            && let Some(step_data) = entry.get_mut("data")
                            && let Err(e) = save_json_report_if_requested(
                                step_data,
                                Some(path.as_str()),
                                *keep_samples,
                            )
                            .await
                        {
                            return tool_err(e, &[]);
                        }
                    }
                }

                let summary = serde_json::to_string_pretty(&data).unwrap_or_default();
                let mut content = vec![ContentBlock::text(summary)];
                content.extend(images);
                Ok(CallToolResult::success(content))
            }
            Err(e) => tool_err(e, &[]),
        }
    }

    #[tool(
        description = "Capture a time-windowed or frame-counted performance profile of a live running Godot game via GodotMcpRuntime: samples Performance monitors (frame time, FPS, process/physics/navigation CPU, draw calls, primitives, memory, nodes/orphans, auto-detected 2D/3D physics, custom monitors) and optional per-viewport GPU/CPU render timing (measure_gpu=true). Supports immediate blocking capture ('capture'), async 'start'/'stop'/'status' (including collecting startup profiles triggered via run_project profile_on_start), spike/hitch detection, and optional full JSON export via save_to_path."
    )]
    async fn runtime_playtest_profile(
        &self,
        Parameters(p): Parameters<RuntimePlaytestProfileParams>,
    ) -> Result<CallToolResult, McpError> {
        let built = match build_profile_command(&p) {
            Ok(v) => v,
            Err((msg, hints)) => return tool_err(msg, &hints),
        };

        let host = p.host.as_deref().unwrap_or(&self.config.bridge_host);
        let port = p.port.unwrap_or(self.config.runtime_port);
        match send_runtime_command(host, port, built.command, built.params, built.timeout_secs)
            .await
        {
            Ok(mut data) => {
                if built.save_to_path.is_some()
                    && let Err(e) = save_json_report_if_requested(
                        &mut data,
                        built.save_to_path.as_deref(),
                        built.keep_samples_in_response,
                    )
                    .await
                {
                    return tool_err(e, &[]);
                }
                ok_json(&data)
            }
            Err(e) => tool_err(e, &[]),
        }
    }
}

type BuildCmdResult = Result<(&'static str, Value), (String, Vec<&'static str>)>;

fn build_state_command(p: &RuntimePlaytestStateParams) -> BuildCmdResult {
    let mode = p
        .mode
        .as_deref()
        .unwrap_or("tree")
        .trim()
        .to_ascii_lowercase();
    match mode.as_str() {
        "ping" => Ok(("ping", json!({}))),
        "tree" => {
            let mut obj = serde_json::Map::new();
            if let Some(np) = &p.node_path {
                obj.insert("node_path".to_string(), Value::String(np.clone()));
            }
            obj.insert("max_depth".to_string(), json!(p.max_depth.unwrap_or(8)));
            obj.insert(
                "include_root".to_string(),
                json!(p.include_root.unwrap_or(false)),
            );
            obj.insert(
                "include_script_vars".to_string(),
                json!(p.include_script_vars.unwrap_or(false)),
            );
            obj.insert(
                "max_array_items".to_string(),
                json!(p.max_array_items.unwrap_or(20)),
            );
            obj.insert(
                "max_string_len".to_string(),
                json!(p.max_string_len.unwrap_or(256)),
            );
            Ok(("get_scene_tree", Value::Object(obj)))
        }
        "node" => {
            let mut obj = serde_json::Map::new();
            obj.insert(
                "node_path".to_string(),
                Value::String(p.node_path.clone().unwrap_or_else(|| ".".to_string())),
            );
            if let Some(paths) = &p.node_paths {
                obj.insert("node_paths".to_string(), json!(paths));
            }
            obj.insert(
                "properties".to_string(),
                json!(p.properties.clone().unwrap_or_default()),
            );
            obj.insert(
                "include_script_vars".to_string(),
                json!(p.include_script_vars.unwrap_or(true)),
            );
            obj.insert(
                "max_array_items".to_string(),
                json!(p.max_array_items.unwrap_or(20)),
            );
            obj.insert(
                "max_string_len".to_string(),
                json!(p.max_string_len.unwrap_or(256)),
            );
            Ok(("get_node_properties", Value::Object(obj)))
        }
        "find" => {
            let mut obj = serde_json::Map::new();
            if let Some(rp) = p.root_path.as_ref().or(p.node_path.as_ref()) {
                obj.insert("root_path".to_string(), Value::String(rp.clone()));
            }
            obj.insert(
                "include_root".to_string(),
                json!(p.include_root.unwrap_or(false)),
            );
            if let Some(np) = &p.name_pattern {
                obj.insert("name_pattern".to_string(), Value::String(np.clone()));
            }
            if let Some(tc) = &p.text_contains {
                obj.insert("text_contains".to_string(), Value::String(tc.clone()));
            }
            if let Some(cn) = p.class_name.as_ref().or(p.node_type.as_ref()) {
                obj.insert("class_name".to_string(), Value::String(cn.clone()));
            }
            if let Some(g) = &p.group {
                obj.insert("group".to_string(), Value::String(g.clone()));
            }
            obj.insert(
                "visible_only".to_string(),
                json!(p.visible_only.unwrap_or(true)),
            );
            obj.insert(
                "max_results".to_string(),
                json!(p.max_results.unwrap_or(100)),
            );
            obj.insert(
                "max_string_len".to_string(),
                json!(p.max_string_len.unwrap_or(256)),
            );
            Ok(("find_nodes", Value::Object(obj)))
        }
        other => Err((
            format!("Unknown runtime_playtest_state mode '{other}'"),
            vec!["Use mode: 'ping', 'tree', 'node', or 'find'"],
        )),
    }
}

fn build_input_command(p: &RuntimePlaytestInputParams) -> BuildCmdResult {
    let kind = p.kind.trim().to_ascii_lowercase();
    let canvas_coords = p.canvas_coords.unwrap_or(true);
    let world_coords = p.world_coords.unwrap_or(false);
    match kind.as_str() {
        "action" => {
            let Some(action_name) = &p.action_name else {
                return Err(("action_name is required when kind='action'".to_string(), vec![]));
            };
            Ok((
                "input_action",
                json!({
                    "action_name": action_name,
                    "mode": p.mode.clone().unwrap_or_else(|| "tap".to_string()),
                    "strength": p.strength.unwrap_or(1.0),
                    "duration_ms": p.duration_ms.unwrap_or(120),
                    "frames": p.frames.unwrap_or(0),
                }),
            ))
        }
        "key" => {
            let Some(key) = &p.key else {
                return Err(("key is required when kind='key'".to_string(), vec![]));
            };
            Ok((
                "input_key",
                json!({
                    "key": key,
                    "mode": p.mode.clone().unwrap_or_else(|| "tap".to_string()),
                    "duration_ms": p.duration_ms.unwrap_or(100),
                    "frames": p.frames.unwrap_or(0),
                }),
            ))
        }
        "click" => {
            let mut obj = serde_json::Map::new();
            if let Some(np) = &p.node_path {
                obj.insert("node_path".to_string(), Value::String(np.clone()));
            }
            if let Some(x) = p.x {
                obj.insert("x".to_string(), json!(x));
            }
            if let Some(y) = p.y {
                obj.insert("y".to_string(), json!(y));
            }
            obj.insert("canvas_coords".to_string(), Value::Bool(canvas_coords));
            obj.insert("world_coords".to_string(), Value::Bool(world_coords));
            obj.insert(
                "scroll_into_view".to_string(),
                Value::Bool(p.scroll_into_view.unwrap_or(true)),
            );
            obj.insert(
                "mode".to_string(),
                Value::String(p.mode.clone().unwrap_or_else(|| "tap".to_string())),
            );
            obj.insert(
                "button".to_string(),
                Value::String(p.button.clone().unwrap_or_else(|| "left".to_string())),
            );
            obj.insert(
                "double_click".to_string(),
                Value::Bool(p.double_click.unwrap_or(false)),
            );
            Ok(("click", Value::Object(obj)))
        }
        "mouse_move" => {
            let mut obj = serde_json::Map::new();
            if let Some(np) = &p.node_path {
                obj.insert("node_path".to_string(), Value::String(np.clone()));
            }
            if let Some(x) = p.x {
                obj.insert("x".to_string(), json!(x));
            }
            if let Some(y) = p.y {
                obj.insert("y".to_string(), json!(y));
            }
            if let Some(dx) = p.delta_x {
                obj.insert("delta_x".to_string(), json!(dx));
            }
            if let Some(dy) = p.delta_y {
                obj.insert("delta_y".to_string(), json!(dy));
            }
            obj.insert("canvas_coords".to_string(), Value::Bool(canvas_coords));
            obj.insert("world_coords".to_string(), Value::Bool(world_coords));
            obj.insert("steps".to_string(), json!(p.steps.unwrap_or(1)));
            Ok(("mouse_move", Value::Object(obj)))
        }
        "drag" => {
            let mut obj = serde_json::Map::new();
            if let Some(np) = &p.node_path {
                obj.insert("node_path".to_string(), Value::String(np.clone()));
            }
            if let Some(x) = p.x {
                obj.insert("x".to_string(), json!(x));
            }
            if let Some(y) = p.y {
                obj.insert("y".to_string(), json!(y));
            }
            if let Some(tnp) = &p.to_node_path {
                obj.insert("to_node_path".to_string(), Value::String(tnp.clone()));
            }
            if let Some(tx) = p.to_x {
                obj.insert("to_x".to_string(), json!(tx));
            }
            if let Some(ty) = p.to_y {
                obj.insert("to_y".to_string(), json!(ty));
            }
            if let Some(dx) = p.delta_x {
                obj.insert("delta_x".to_string(), json!(dx));
            }
            if let Some(dy) = p.delta_y {
                obj.insert("delta_y".to_string(), json!(dy));
            }
            obj.insert("canvas_coords".to_string(), Value::Bool(canvas_coords));
            obj.insert("world_coords".to_string(), Value::Bool(world_coords));
            obj.insert(
                "button".to_string(),
                Value::String(p.button.clone().unwrap_or_else(|| "left".to_string())),
            );
            obj.insert("steps".to_string(), json!(p.steps.unwrap_or(10)));
            obj.insert(
                "duration_ms".to_string(),
                json!(p.duration_ms.unwrap_or(200)),
            );
            Ok(("drag", Value::Object(obj)))
        }
        "scroll" => {
            let mut obj = serde_json::Map::new();
            if let Some(np) = &p.node_path {
                obj.insert("node_path".to_string(), Value::String(np.clone()));
            }
            if let Some(x) = p.x {
                obj.insert("x".to_string(), json!(x));
            }
            if let Some(y) = p.y {
                obj.insert("y".to_string(), json!(y));
            }
            obj.insert("canvas_coords".to_string(), Value::Bool(canvas_coords));
            obj.insert("world_coords".to_string(), Value::Bool(world_coords));
            obj.insert("scroll_x".to_string(), json!(p.scroll_x.unwrap_or(0)));
            obj.insert("scroll_y".to_string(), json!(p.scroll_y.unwrap_or(0)));
            Ok(("scroll", Value::Object(obj)))
        }
        "wait" => Ok((
            "wait",
            json!({
                "frames": p.frames.unwrap_or(0),
                "duration_ms": p.duration_ms.unwrap_or(0),
            }),
        )),
        other => Err((
            format!("Unknown runtime_playtest_input kind '{other}'"),
            vec![
                "Use kind: 'action', 'key', 'click', 'mouse_move', 'drag', 'scroll', or 'wait'",
            ],
        )),
    }
}

fn build_mutate_command(p: &RuntimePlaytestMutateParams) -> BuildCmdResult {
    let op = p.operation.trim().to_ascii_lowercase();
    let node_path = p.node_path.clone().unwrap_or_else(|| ".".to_string());
    match op.as_str() {
        "set_property" => {
            let Some(property) = &p.property else {
                return Err(("property is required when operation='set_property'".to_string(), vec![]));
            };
            let Some(value) = &p.value else {
                return Err(("value is required when operation='set_property'".to_string(), vec![]));
            };
            Ok((
                "set_node_property",
                json!({
                    "node_path": node_path,
                    "property": property,
                    "value": value,
                }),
            ))
        }
        "call_method" => {
            let Some(method) = &p.method else {
                return Err(("method is required when operation='call_method'".to_string(), vec![]));
            };
            Ok((
                "call_method",
                json!({
                    "node_path": node_path,
                    "method": method,
                    "args": p.args.clone().unwrap_or_default(),
                }),
            ))
        }
        "change_scene" => {
            let Some(scene) = &p.scene_path else {
                return Err(("scene_path is required when operation='change_scene'".to_string(), vec![]));
            };
            let scene_res = to_res_path(scene).map_err(|e| (e.to_string(), vec![]))?;
            Ok(("change_scene", json!({ "scene_path": scene_res })))
        }
        "reload_scene" => Ok(("reload_scene", json!({}))),
        "pause" => Ok(("pause", json!({}))),
        "resume" => Ok(("resume", json!({}))),
        "step_frames" => Ok((
            "step_frames",
            json!({
                "frames": p.frames.unwrap_or(1),
                "physics": p.physics.unwrap_or(true),
                "pause_after": p.pause_after.unwrap_or(true),
            }),
        )),
        "set_time_scale" => {
            let Some(ts) = p.time_scale else {
                return Err((
                    "time_scale is required when operation='set_time_scale'".to_string(),
                    vec![],
                ));
            };
            if ts < 0.0 {
                return Err(("time_scale must be >= 0.0".to_string(), vec![]));
            }
            Ok(("set_time_scale", json!({ "time_scale": ts })))
        }
        other => Err((
            format!("Unknown runtime_playtest_mutate operation '{other}'"),
            vec![
                "Use operation: 'set_property', 'call_method', 'change_scene', 'reload_scene', 'pause', 'resume', 'step_frames', or 'set_time_scale'",
            ],
        )),
    }
}

struct BuiltProfileCommand {
    command: &'static str,
    params: Value,
    timeout_secs: u64,
    save_to_path: Option<String>,
    keep_samples_in_response: bool,
    est_duration_ms: u64,
    est_frames: u64,
}

fn build_profile_command(
    p: &RuntimePlaytestProfileParams,
) -> Result<BuiltProfileCommand, (String, Vec<&'static str>)> {
    let action = p
        .action
        .as_deref()
        .unwrap_or("capture")
        .trim()
        .to_ascii_lowercase();

    match action.as_str() {
        "capture" | "start" | "stop" | "status" => {}
        other => {
            return Err((
                format!("Unknown runtime_playtest_profile action '{other}'"),
                vec!["Use action: 'capture' (default), 'start', 'stop', or 'status'"],
            ));
        }
    }

    if let Some(dur) = p.duration_ms
        && dur > 300_000
    {
        return Err((
            format!("duration_ms ({dur}) exceeds maximum of 300000 ms (5 minutes)"),
            vec!["Pass duration_ms <= 300000"],
        ));
    }

    if let Some(frames) = p.frames
        && frames > 36_000
    {
        return Err((
            format!("frames ({frames}) exceeds maximum of 36000"),
            vec!["Pass frames <= 36000"],
        ));
    }

    if let Some(thr) = p.spike_threshold_ms
        && (!thr.is_finite() || thr <= 0.0)
    {
        return Err((
            "spike_threshold_ms must be a positive finite number".to_string(),
            vec![],
        ));
    }

    if let Some(max_sp) = p.max_spikes
        && (max_sp == 0 || max_sp > 50)
    {
        return Err((
            "max_spikes must be between 1 and 50".to_string(),
            vec![],
        ));
    }

    let save_to_path = if matches!(action.as_str(), "capture" | "stop") {
        if let Some(dest) = &p.save_to_path {
            validate_output_file_path(dest).map_err(|e| (e.to_string(), vec![]))?;
            Some(dest.clone())
        } else {
            None
        }
    } else {
        None
    };

    let keep_samples_in_response = p.include_samples.unwrap_or(false);
    let request_samples_from_bridge = keep_samples_in_response || save_to_path.is_some();

    let mut obj = serde_json::Map::new();
    obj.insert("action".to_string(), Value::String(action.clone()));

    let frames = p.frames.unwrap_or(0);
    let duration_ms = match action.as_str() {
        "capture" => {
            if frames > 0 {
                0
            } else {
                p.duration_ms.unwrap_or(5000).max(1)
            }
        }
        "start" => p.duration_ms.unwrap_or(0),
        _ => 0,
    };
    let warmup_ms = p.warmup_ms.unwrap_or(0);
    let warmup_frames = p.warmup_frames.unwrap_or(0);

    if matches!(action.as_str(), "capture" | "start") {
        obj.insert("duration_ms".to_string(), json!(duration_ms));
        obj.insert("frames".to_string(), json!(frames));
        obj.insert("warmup_ms".to_string(), json!(warmup_ms));
        obj.insert("warmup_frames".to_string(), json!(warmup_frames));
        obj.insert(
            "measure_gpu".to_string(),
            Value::Bool(p.measure_gpu.unwrap_or(false)),
        );
        if let Some(custom) = &p.custom_monitors {
            obj.insert("custom_monitors".to_string(), json!(custom));
        }
    }

    if let Some(thr) = p.spike_threshold_ms {
        obj.insert("spike_threshold_ms".to_string(), json!(thr));
    }
    if let Some(max_sp) = p.max_spikes {
        obj.insert("max_spikes".to_string(), json!(max_sp));
    }

    if matches!(action.as_str(), "capture" | "stop") {
        if p.include_samples.is_some() || save_to_path.is_some() {
            obj.insert(
                "include_samples".to_string(),
                Value::Bool(request_samples_from_bridge),
            );
        }
    } else if action == "start" && let Some(inc) = p.include_samples {
        obj.insert("include_samples".to_string(), Value::Bool(inc));
    }

    let (timeout_secs, est_duration_ms, est_frames) = if action == "capture" {
        let est_dur = u64::from(warmup_ms) + u64::from(duration_ms);
        let est_fr = u64::from(warmup_frames) + u64::from(frames);
        let timeout = 30 + (est_dur / 1000) + (est_fr / 5);
        (timeout, est_dur, est_fr)
    } else if action == "stop" {
        (25, 0, 1)
    } else {
        (15, 0, 1)
    };

    Ok(BuiltProfileCommand {
        command: "profile_performance",
        params: Value::Object(obj),
        timeout_secs,
        save_to_path,
        keep_samples_in_response,
        est_duration_ms,
        est_frames,
    })
}

enum StepSaveTarget {
    None,
    Png(String),
    ProfileJson { path: String, keep_samples: bool },
}

struct NormalizedSequenceStep {
    command: &'static str,
    params: Value,
    label: Option<String>,
    save_target: StepSaveTarget,
    est_duration_ms: u64,
    est_frames: u64,
}

fn is_known_sequence_selector(s: &str) -> bool {
    matches!(
        s,
        "input"
            | "mutate"
            | "state"
            | "screenshot"
            | "capture_screenshot"
            | "profile"
            | "profile_performance"
            | "action"
            | "input_action"
            | "key"
            | "input_key"
            | "click"
            | "mouse_move"
            | "drag"
            | "scroll"
            | "wait"
            | "set_property"
            | "set_node_property"
            | "call_method"
            | "change_scene"
            | "reload_scene"
            | "pause"
            | "resume"
            | "step_frames"
            | "set_time_scale"
            | "ping"
            | "tree"
            | "get_scene_tree"
            | "node"
            | "get_node_properties"
            | "find"
            | "find_nodes"
    )
}

fn normalize_sequence_step(
    idx: usize,
    raw: &serde_json::Map<String, Value>,
) -> Result<NormalizedSequenceStep, String> {
    let mut merged = serde_json::Map::new();
    if let Some(Value::Object(inner)) = raw.get("params") {
        for (k, v) in inner {
            merged.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in raw {
        if k != "params" {
            merged.insert(k.clone(), v.clone());
        }
    }

    let label = merged
        .remove("label")
        .and_then(|v| v.as_str().map(ToString::to_string));

    let type_str = merged
        .get("type")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase());
    let step_type_str = merged
        .get("step_type")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase());
    let cmd_str = merged
        .get("command")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase());

    let mut selector = step_type_str
        .or(cmd_str)
        .or_else(|| type_str.clone().filter(|t| is_known_sequence_selector(t)));

    let mut remove_type = false;
    if selector.is_some()
        && type_str
            .as_deref()
            .is_some_and(is_known_sequence_selector)
    {
        remove_type = true;
    }

    if selector.is_none() {
        if merged.contains_key("kind") {
            selector = Some("input".to_string());
        } else if merged.contains_key("operation") {
            selector = Some("mutate".to_string());
        } else if merged.contains_key("mode") {
            selector = Some("state".to_string());
        } else if let Some(t) = type_str {
            return Err(format!("Step {idx}: unknown step type '{t}'"));
        } else {
            return Err(format!(
                "Step {idx}: missing 'type' (e.g. 'action', 'click', 'step_frames', 'node', 'screenshot')"
            ));
        }
    }

    if remove_type {
        merged.remove("type");
    }
    merged.remove("step_type");
    merged.remove("command");

    let sel = selector.expect("selector checked");
    let resolved_kind = match sel.as_str() {
        "input" => merged
            .get("kind")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .ok_or_else(|| format!("Step {idx}: 'kind' is required when type='input'"))?,
        "mutate" => merged
            .get("operation")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .ok_or_else(|| format!("Step {idx}: 'operation' is required when type='mutate'"))?,
        "state" => merged
            .get("mode")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_else(|| "tree".to_string()),
        other => other.to_string(),
    };

    let canonical = match resolved_kind.as_str() {
        "input_action" => "action",
        "input_key" => "key",
        "set_node_property" => "set_property",
        "get_scene_tree" => "tree",
        "get_node_properties" => "node",
        "find_nodes" => "find",
        "capture_screenshot" => "screenshot",
        "profile_performance" => "profile",
        other => other,
    };

    match canonical {
        "action" | "key" | "click" | "mouse_move" | "drag" | "scroll" | "wait" => {
            merged.insert("kind".to_string(), Value::String(canonical.to_string()));
            let params_typed: RuntimePlaytestInputParams =
                serde_json::from_value(Value::Object(merged))
                    .map_err(|e| format!("Step {idx} ({canonical}): {e}"))?;
            let (command, params) =
                build_input_command(&params_typed).map_err(|(m, _)| format!("Step {idx}: {m}"))?;
            let est_duration_ms = u64::from(params_typed.duration_ms.unwrap_or(match canonical {
                "action" => 120,
                "key" => 100,
                "drag" => 200,
                _ => 0,
            }));
            let est_frames = u64::from(params_typed.frames.unwrap_or(0))
                + u64::from(params_typed.steps.unwrap_or(10))
                + 10;
            Ok(NormalizedSequenceStep {
                command,
                params,
                label,
                save_target: StepSaveTarget::None,
                est_duration_ms,
                est_frames,
            })
        }
        "set_property" | "call_method" | "change_scene" | "reload_scene" | "pause" | "resume"
        | "step_frames" | "set_time_scale" => {
            merged.insert("operation".to_string(), Value::String(canonical.to_string()));
            let params_typed: RuntimePlaytestMutateParams =
                serde_json::from_value(Value::Object(merged))
                    .map_err(|e| format!("Step {idx} ({canonical}): {e}"))?;
            let (command, params) =
                build_mutate_command(&params_typed).map_err(|(m, _)| format!("Step {idx}: {m}"))?;
            let est_frames = if canonical == "step_frames" {
                u64::from(params_typed.frames.unwrap_or(1))
            } else {
                5
            };
            Ok(NormalizedSequenceStep {
                command,
                params,
                label,
                save_target: StepSaveTarget::None,
                est_duration_ms: 0,
                est_frames,
            })
        }
        "ping" | "tree" | "node" | "find" => {
            merged.insert("mode".to_string(), Value::String(canonical.to_string()));
            let params_typed: RuntimePlaytestStateParams =
                serde_json::from_value(Value::Object(merged))
                    .map_err(|e| format!("Step {idx} ({canonical}): {e}"))?;
            let (command, params) =
                build_state_command(&params_typed).map_err(|(m, _)| format!("Step {idx}: {m}"))?;
            Ok(NormalizedSequenceStep {
                command,
                params,
                label,
                save_target: StepSaveTarget::None,
                est_duration_ms: 0,
                est_frames: 1,
            })
        }
        "screenshot" => {
            let params_typed: RuntimePlaytestScreenshotParams =
                serde_json::from_value(Value::Object(merged))
                    .map_err(|e| format!("Step {idx} (screenshot): {e}"))?;
            let save_target = if let Some(dest) = params_typed.save_to_path {
                validate_output_file_path(&dest).map_err(|e| format!("Step {idx}: {e}"))?;
                StepSaveTarget::Png(dest)
            } else {
                StepSaveTarget::None
            };
            Ok(NormalizedSequenceStep {
                command: "capture_screenshot",
                params: json!({
                    "max_width": params_typed.max_width.unwrap_or(0),
                }),
                label,
                save_target,
                est_duration_ms: 0,
                est_frames: 5,
            })
        }
        "profile" => {
            let params_typed: RuntimePlaytestProfileParams =
                serde_json::from_value(Value::Object(merged))
                    .map_err(|e| format!("Step {idx} (profile): {e}"))?;
            let built = build_profile_command(&params_typed)
                .map_err(|(m, _)| format!("Step {idx}: {m}"))?;
            let save_target = match built.save_to_path {
                Some(path) => StepSaveTarget::ProfileJson {
                    path,
                    keep_samples: built.keep_samples_in_response,
                },
                None => StepSaveTarget::None,
            };
            Ok(NormalizedSequenceStep {
                command: built.command,
                params: built.params,
                label,
                save_target,
                est_duration_ms: built.est_duration_ms,
                est_frames: built.est_frames,
            })
        }
        other => Err(format!(
            "Step {idx}: unknown step type '{other}'. Expected an input kind, mutate operation, state mode, 'screenshot', or 'profile'."
        )),
    }
}

const SERVER_INSTRUCTIONS: &str = "\
Godot Engine MCP Server (Rust). Recommended workflow for game development:\n\
1. Inspect the project first with `get_project_info` (or `list_projects`) and check engine APIs with `get_class_docs` when unsure about Godot 4.x class methods/properties.\n\
2. Author or modify scenes safely with `create_scene`, `inspect_scene`, `add_node`, `update_node`, `delete_node`, `instantiate_scene`, `connect_signal`, and `load_sprite` (avoid hand-editing complex `.tscn` headers).\n\
3. After writing `.gd` scripts, run `validate_script` (which runs inside the project's autoload context) to catch GDScript parse, compile, and type errors before launching.\n\
4. After adding new textures/audio/3D assets, run `import_resources` so Godot builds `.import` metadata.\n\
5. For static visual checks use `capture_scene_screenshot`, or `record_scene_movie` to save a short `.ogv`/`.avi`/`.png` recording via `--write-movie` with custom duration, FPS, resolution, and muted audio. For autonomous playtesting, call `run_project` (which injects `GodotMcpRuntime` automatically with zero project changes, and supports `profile_on_start: true` for frame-0 startup profiling), inspect state (`runtime_playtest_state` supporting scoped `tree`, `find`, and batch `node_paths`), drive inputs (`runtime_playtest_input` supporting Control/Node2D `node_path`, `canvas_coords`, `world_coords`, `ScrollContainer` auto-scroll, and occlusion reporting), mutate state or pause/step frames (`runtime_playtest_mutate`), run multi-step deterministic flows (`runtime_playtest_sequence`), capture time-windowed or start/stop performance profiles (`runtime_playtest_profile` with `Performance` counters, spike detection, and opt-in `measure_gpu`), capture screenshots (`runtime_playtest_screenshot`), inspect logs (`get_debug_output`), and close with `stop_project`.\n\
6. Calling `launch_editor` automatically installs and enables `godot_mcp_bridge` by default (pass `auto_install_bridge: false` to opt out), enabling `editor_bridge` to rescan files, open scene tabs, play/stop in-editor, or screenshot the 2D/3D editor viewports.";

#[tool_handler(router = self.tool_router)]
impl ServerHandler for GodotMcpServer {
    fn get_info(&self) -> McpServerConfig {
        McpServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(SERVER_INSTRUCTIONS)
    }
}
