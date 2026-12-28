use std::collections::BTreeMap;

use rmcp::schemars;
use serde::Deserialize;
use serde_json::Value;

/// Shared parameter struct for tools that only take a Godot project directory path.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ProjectPathParams {
    /// Absolute or relative path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListProjectsParams {
    /// Directory to scan for Godot projects (containing project.godot).
    pub directory: String,
    /// Search nested subdirectories recursively (default: false, checks directory and immediate subdirectories).
    #[serde(default)]
    pub recursive: Option<bool>,
    /// Maximum directory traversal depth when recursive is true (default: 4).
    #[serde(default, alias = "maxDepth")]
    pub max_depth: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ConfigureProjectSettingParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Operation to perform: "get", "set", "erase", "list_section", "add_autoload", or "remove_autoload".
    pub action: String,
    /// Setting key (e.g. "application/run/main_scene"), section prefix (for list_section), or autoload singleton name.
    pub key: String,
    /// Value to assign when action is "set" (supports primitives, res:// paths, or typed descriptors).
    #[serde(default)]
    pub value: Option<Value>,
    /// Script or scene path (e.g. "res://autoload/game_state.gd") when action is "add_autoload".
    #[serde(default, alias = "singletonPath")]
    pub singleton_path: Option<String>,
    /// Whether an added autoload singleton is enabled (default: true).
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AddInputActionParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// InputMap action name (e.g. "jump", "move_left", "fire").
    #[serde(alias = "actionName")]
    pub action_name: String,
    /// List of input bindings, e.g. ["key:W", "key:Space", "key:Shift+A", "mouse:left", "joypad_button:0", "joypad_axis:0:+"].
    #[serde(default)]
    pub events: Vec<String>,
    /// Action deadzone between 0.0 and 1.0 (default: 0.5).
    #[serde(default)]
    pub deadzone: Option<f64>,
    /// Replace any existing events on this action instead of appending (default: true).
    #[serde(default)]
    pub replace: Option<bool>,
    /// When true, removes the action from project.godot (default: false).
    #[serde(default)]
    pub remove: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct LaunchEditorParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Optional scene path (e.g. "res://scenes/main.tscn") to open on launch.
    #[serde(default)]
    pub scene: Option<String>,
    /// Optional GDScript Language Server Protocol port (recommended 1024-49151).
    #[serde(default, alias = "lspPort")]
    pub lsp_port: Option<u16>,
    /// Automatically install and enable `godot_mcp_bridge` in the project before opening the editor (defaults to server config, typically true).
    #[serde(default, alias = "autoInstallBridge")]
    pub auto_install_bridge: Option<bool>,
    /// Override TCP port for the live Godot Editor Bridge (default: server bridge_port, typically 6505).
    #[serde(default, alias = "bridgePort")]
    pub bridge_port: Option<u16>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RunProjectParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Session identifier used by get_debug_output and stop_project (default: "default").
    #[serde(default, alias = "sessionId")]
    pub session_id: Option<String>,
    /// Optional specific scene to run instead of the project's main_scene.
    #[serde(default)]
    pub scene: Option<String>,
    /// Run in headless mode without opening a game window (default: false).
    #[serde(default)]
    pub headless: Option<bool>,
    /// Show collision shapes at runtime (--debug-collisions).
    #[serde(default, alias = "debugCollisions")]
    pub debug_collisions: Option<bool>,
    /// Show navigation meshes/paths at runtime (--debug-navigation).
    #[serde(default, alias = "debugNavigation")]
    pub debug_navigation: Option<bool>,
    /// Dynamically inject GodotMcpRuntime playtest bridge without modifying project files (defaults to server config, typically true).
    #[serde(default, alias = "enablePlaytestBridge")]
    pub enable_playtest_bridge: Option<bool>,
    /// Override TCP port for the live Runtime Playtest Bridge (default: server runtime_port, typically 6506).
    #[serde(default, alias = "runtimePort")]
    pub runtime_port: Option<u16>,
    /// Start in-process performance profiling immediately on boot (from frame 0, before scene load) via GodotMcpRuntime. Collect the report with `runtime_playtest_profile(action="stop")`.
    #[serde(default, alias = "profileOnStart")]
    pub profile_on_start: Option<bool>,
    /// Optional auto-stop capture window in milliseconds when `profile_on_start` is true (omit or 0 to keep profiling until `runtime_playtest_profile(action="stop")`).
    #[serde(default, alias = "profileDurationMs")]
    pub profile_duration_ms: Option<u32>,
    /// Enable opt-in per-viewport CPU/GPU render timing during startup profiling when `profile_on_start` is true (default: false).
    #[serde(default, alias = "profileMeasureGpu")]
    pub profile_measure_gpu: Option<bool>,
    /// Optional user command-line arguments passed after `--`.
    #[serde(default, alias = "userArgs")]
    pub user_args: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetDebugOutputParams {
    /// Session identifier passed to run_project (default: "default").
    #[serde(default, alias = "sessionId")]
    pub session_id: Option<String>,
    /// Clear buffered lines after reading them (default: false).
    #[serde(default)]
    pub clear: Option<bool>,
    /// Maximum number of trailing lines per stream to return (default: 200; 0 returns all buffered lines).
    #[serde(default, alias = "tailLines")]
    pub tail_lines: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct StopProjectParams {
    /// Session identifier to stop (default: stops the "default" session; pass "*" or omit when using default).
    #[serde(default, alias = "sessionId")]
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RunScriptParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Project-relative path to a GDScript extending SceneTree or MainLoop (e.g. "scripts/check.gd").
    #[serde(alias = "scriptPath")]
    pub script_path: String,
    /// Optional user arguments passed after `--`.
    #[serde(default, alias = "userArgs")]
    pub user_args: Vec<String>,
    /// Execution timeout in seconds (default: server timeout, typically 60s).
    #[serde(default, alias = "timeoutSecs")]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CreateSceneParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Project-relative path where the .tscn scene will be created (e.g. "scenes/player.tscn").
    #[serde(alias = "scenePath")]
    pub scene_path: String,
    /// Godot Node class name for the root node (default: "Node2D").
    #[serde(default, alias = "rootNodeType")]
    pub root_node_type: Option<String>,
    /// Optional name for the root node (defaults to PascalCase scene file name).
    #[serde(default, alias = "rootNodeName")]
    pub root_node_name: Option<String>,
    /// Optional project-relative GDScript path to attach to the root node.
    #[serde(default, alias = "scriptPath")]
    pub script_path: Option<String>,
    /// Optional properties map to set on the root node. Supports typed dicts like {"type":"Vector2","x":10,"y":20}.
    #[serde(default)]
    pub properties: Option<BTreeMap<String, Value>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct InspectSceneParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Project-relative path to the .tscn/.scn scene file to inspect.
    #[serde(alias = "scenePath")]
    pub scene_path: String,
    /// Maximum tree depth to serialize (-1 or omitted for unlimited).
    #[serde(default, alias = "maxDepth")]
    pub max_depth: Option<i32>,
    /// Include key storage properties and exported script variables (default: true).
    #[serde(default, alias = "includeProperties")]
    pub include_properties: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AddNodeParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Project-relative path to the target scene file.
    #[serde(alias = "scenePath")]
    pub scene_path: String,
    /// Path to the parent node within the scene (e.g. ".", "root", or "Player/Visuals"; default: ".").
    #[serde(default, alias = "parentNodePath")]
    pub parent_node_path: Option<String>,
    /// Built-in Godot Node class or registered global class_name (e.g. "Sprite2D", "CollisionShape2D").
    #[serde(alias = "nodeType")]
    pub node_type: String,
    /// Name for the newly created node.
    #[serde(alias = "nodeName")]
    pub node_name: String,
    /// Optional project-relative GDScript path to attach to the new node.
    #[serde(default, alias = "scriptPath")]
    pub script_path: Option<String>,
    /// Optional Godot groups to add the node to persistently.
    #[serde(default)]
    pub groups: Option<Vec<String>>,
    /// Optional property map. Supports typed dicts for Vector2, Vector3, Color, Rect2, or inline Resources like {"type":"Resource","class":"RectangleShape2D","properties":{"size":{"type":"Vector2","x":32,"y":48}}}.
    #[serde(default)]
    pub properties: Option<BTreeMap<String, Value>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UpdateNodeParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Project-relative path to the target scene file.
    #[serde(alias = "scenePath")]
    pub scene_path: String,
    /// Path to the target node inside the scene (e.g. "." for root or "Player/Sprite2D").
    #[serde(alias = "nodePath")]
    pub node_path: String,
    /// Optional new name for the node.
    #[serde(default, alias = "newName")]
    pub new_name: Option<String>,
    /// Optional new parent node path to reparent this node under.
    #[serde(default, alias = "newParentPath")]
    pub new_parent_path: Option<String>,
    /// Optional GDScript path to attach, or "" (empty string) to detach the current script.
    #[serde(default, alias = "scriptPath")]
    pub script_path: Option<String>,
    /// Optional properties map to update on the node.
    #[serde(default)]
    pub properties: Option<BTreeMap<String, Value>>,
    /// Optional persistent groups to add.
    #[serde(default, alias = "addGroups")]
    pub add_groups: Option<Vec<String>>,
    /// Optional persistent groups to remove.
    #[serde(default, alias = "removeGroups")]
    pub remove_groups: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DeleteNodeParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Project-relative path to the target scene file.
    #[serde(alias = "scenePath")]
    pub scene_path: String,
    /// Path to the non-root node to remove from the scene.
    #[serde(alias = "nodePath")]
    pub node_path: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct InstantiateSceneParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Project-relative path to the parent scene that will receive the instance.
    #[serde(alias = "scenePath")]
    pub scene_path: String,
    /// Project-relative path to the child .tscn/.scn scene to instantiate.
    #[serde(alias = "childScenePath")]
    pub child_scene_path: String,
    /// Path to the parent node in scene_path (default: ".").
    #[serde(default, alias = "parentNodePath")]
    pub parent_node_path: Option<String>,
    /// Optional override name for the instanced root node.
    #[serde(default, alias = "instanceName")]
    pub instance_name: Option<String>,
    /// Optional properties to override on the instanced scene root.
    #[serde(default)]
    pub properties: Option<BTreeMap<String, Value>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ConnectSignalParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Project-relative path to the scene file.
    #[serde(alias = "scenePath")]
    pub scene_path: String,
    /// Path to the node emitting the signal (e.g. "UI/PlayButton").
    #[serde(alias = "sourceNodePath")]
    pub source_node_path: String,
    /// Signal name (e.g. "pressed", "body_entered", "timeout").
    #[serde(alias = "signalName")]
    pub signal_name: String,
    /// Path to the receiving node (e.g. ".").
    #[serde(alias = "targetNodePath")]
    pub target_node_path: String,
    /// Method name on the target node to invoke (e.g. "_on_play_button_pressed").
    #[serde(alias = "methodName")]
    pub method_name: String,
    /// When true, disconnects an existing connection instead of connecting (default: false).
    #[serde(default)]
    pub disconnect: Option<bool>,
    /// Optional Godot Object ConnectFlags bitmask (CONNECT_PERSIST=2 is always included when connecting).
    #[serde(default)]
    pub flags: Option<u32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct LoadSpriteParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Project-relative path to the scene file.
    #[serde(alias = "scenePath")]
    pub scene_path: String,
    /// Path to the Sprite2D, Sprite3D, or TextureRect node inside the scene.
    #[serde(alias = "nodePath")]
    pub node_path: String,
    /// Project-relative path to the image/texture resource (e.g. "assets/player.png").
    #[serde(alias = "texturePath")]
    pub texture_path: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SaveSceneParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Project-relative path to the source scene file.
    #[serde(alias = "scenePath")]
    pub scene_path: String,
    /// Optional destination path to save a copy/variant of the scene.
    #[serde(default, alias = "newPath")]
    pub new_path: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExportMeshLibraryParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Project-relative path to the 3D scene containing MeshInstance3D items.
    #[serde(alias = "scenePath")]
    pub scene_path: String,
    /// Project-relative output path for the MeshLibrary resource (e.g. "resources/tiles.tres").
    #[serde(alias = "outputPath")]
    pub output_path: String,
    /// Optional list of child node names to include (exports all valid items if omitted).
    #[serde(default, alias = "meshItemNames")]
    pub mesh_item_names: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ValidateScriptParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Optional project-relative path to a single .gd file. When omitted, validates all .gd scripts in the project.
    #[serde(default, alias = "scriptPath")]
    pub script_path: Option<String>,
    /// Include scripts under addons/ when validating the entire project (default: false).
    #[serde(default, alias = "includeAddons")]
    pub include_addons: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ImportResourcesParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Timeout in seconds for importing assets (default: 120s).
    #[serde(default, alias = "timeoutSecs")]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetUidParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Project-relative path to the file or resource (e.g. "scripts/player.gd" or "scenes/main.tscn").
    #[serde(alias = "filePath")]
    pub file_path: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetClassDocsParams {
    /// Exact Godot ClassDB class name (e.g. "CharacterBody2D", "TileMapLayer", "Tween").
    #[serde(default, alias = "className")]
    pub class_name: Option<String>,
    /// Case-insensitive substring query to search available Godot classes when exact name is unknown.
    #[serde(default)]
    pub search: Option<String>,
    /// Include inherited methods/properties/signals from parent classes (default: false).
    #[serde(default, alias = "includeInherited")]
    pub include_inherited: Option<bool>,
    /// Optional substring filter applied to method, property, signal, and enum names.
    #[serde(default, alias = "memberFilter")]
    pub member_filter: Option<String>,
    /// Optional Godot project directory (uses an internal scratch context if omitted).
    #[serde(default, alias = "projectPath")]
    pub project_path: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CaptureScreenshotParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Optional project-relative scene path to render (defaults to project main_scene).
    #[serde(default)]
    pub scene: Option<String>,
    /// Viewport width in pixels (default: 1280).
    #[serde(default)]
    pub width: Option<u32>,
    /// Viewport height in pixels (default: 720).
    #[serde(default)]
    pub height: Option<u32>,
    /// Number of fixed frames to advance before capturing the final screenshot (default: 3).
    #[serde(default, alias = "waitFrames")]
    pub wait_frames: Option<u32>,
    /// Fixed FPS for Movie Maker capture (default: 30).
    #[serde(default)]
    pub fps: Option<u32>,
    /// Render collision shapes overlay (--debug-collisions).
    #[serde(default, alias = "debugCollisions")]
    pub debug_collisions: Option<bool>,
    /// Render navigation debug overlay (--debug-navigation).
    #[serde(default, alias = "debugNavigation")]
    pub debug_navigation: Option<bool>,
    /// Optional host filesystem path where a copy of the PNG screenshot should also be saved.
    #[serde(default, alias = "saveToPath")]
    pub save_to_path: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RecordMovieParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Destination host filesystem path for the recorded movie. Extension selects Godot's MovieWriter: ".ogv" (compact Theora/Vorbis video, recommended for smallest size), ".avi" (MJPEG/PCM video), or ".png" (numbered PNG frame sequence).
    #[serde(alias = "outputPath")]
    pub output_path: String,
    /// Optional project-relative scene path to record (defaults to project main_scene).
    #[serde(default)]
    pub scene: Option<String>,
    /// Recording duration in seconds (default: 3.0). Ignored if `frames` is explicitly provided.
    #[serde(default, alias = "durationSecs")]
    pub duration_secs: Option<f64>,
    /// Optional exact number of fixed frames to record (overrides `duration_secs` when set).
    #[serde(default)]
    pub frames: Option<u32>,
    /// Fixed FPS for Movie Maker recording (--fixed-fps; default: 15, range 1..=120). Lower FPS saves file size and context tokens.
    #[serde(default)]
    pub fps: Option<u32>,
    /// Optional output video width in pixels (must be paired with `height`; applied via temporary window_width_override in override.cfg + --resolution). Lower resolution (e.g. 640x360) saves file size and context tokens.
    #[serde(default)]
    pub width: Option<u32>,
    /// Optional output video height in pixels (must be paired with `width`; applied via temporary window_height_override in override.cfg + --resolution).
    #[serde(default)]
    pub height: Option<u32>,
    /// Mute/minimize audio during recording (default: true). Uses --audio-driver Dummy and --debug-mute-audio, sets ogv audio_quality=0.0, and deletes the sidecar .wav for .png sequences. Note: Godot's .ogv/.avi writers still embed a silent audio stream (.ogv compresses silence to near-zero overhead).
    #[serde(default, alias = "disableAudio")]
    pub disable_audio: Option<bool>,
    /// Optional video encoding quality in 0.0..=1.0 (maps to editor/movie_writer/video_quality, default: Godot's 0.75).
    #[serde(default, alias = "videoQuality")]
    pub video_quality: Option<f32>,
    /// Disable V-Sync (--disable-vsync) so frames render as fast as possible (default: true).
    #[serde(default, alias = "disableVsync")]
    pub disable_vsync: Option<bool>,
    /// Render collision shapes overlay (--debug-collisions).
    #[serde(default, alias = "debugCollisions")]
    pub debug_collisions: Option<bool>,
    /// Render navigation debug overlay (--debug-navigation).
    #[serde(default, alias = "debugNavigation")]
    pub debug_navigation: Option<bool>,
    /// Optional execution timeout in seconds (defaults to at least server timeout or 3x duration_secs + 30s).
    #[serde(default, alias = "timeoutSecs")]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct InstallEditorBridgeParams {
    /// Path to the Godot project directory containing project.godot.
    #[serde(alias = "projectPath")]
    pub project_path: String,
    /// Automatically enable the EditorPlugin in project.godot under [editor_plugins] (default: true).
    #[serde(default)]
    pub enable: Option<bool>,
    /// Automatically register the GodotMcpRuntime autoload in project.godot under [autoload] for live playtesting (default: true).
    #[serde(default, alias = "enableRuntime")]
    pub enable_runtime: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EditorBridgeParams {
    /// Bridge command: "ping", "get_editor_state", "reload_filesystem", "open_scene", "play_main_scene", "play_current_scene", "play_custom_scene", "stop_playing", or "capture_editor_screenshot".
    pub command: String,
    /// Optional JSON parameters for the command (e.g. {"scene_path":"res://scenes/main.tscn"}, {"viewport":"2d"|"3d"|"window"}, or {"reload_current_scene":true}).
    #[serde(default)]
    pub params: Option<Value>,
    /// Optional host filesystem path to also save PNG output when command is "capture_editor_screenshot".
    #[serde(default, alias = "saveToPath")]
    pub save_to_path: Option<String>,
    /// Override bridge TCP host (default: 127.0.0.1).
    #[serde(default)]
    pub host: Option<String>,
    /// Override bridge TCP port (default: 6505).
    #[serde(default)]
    pub port: Option<u16>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RuntimePlaytestStateParams {
    /// Inspection mode: "ping" (health, FPS, viewport/window/canvas metrics), "tree" (live SceneTree or subtree), "node" (single or batch node properties), or "find" (search matching nodes). Default: "tree".
    #[serde(default)]
    pub mode: Option<String>,
    /// Target node path inside the running scene (used in "node" mode, or as a subtree root in "tree" mode; e.g. ".", "Player", "World/HUDLayer/HUD", or "/root/...").
    #[serde(default, alias = "nodePath")]
    pub node_path: Option<String>,
    /// Optional list of node paths to read in a single round-trip when mode is "node".
    #[serde(default, alias = "nodePaths")]
    pub node_paths: Option<Vec<String>>,
    /// Optional list of property names to fetch when mode is "node" (fetches summary + script vars if omitted).
    #[serde(default)]
    pub properties: Option<Vec<String>>,
    /// Maximum depth when mode is "tree" (default: 8).
    #[serde(default, alias = "maxDepth")]
    pub max_depth: Option<i32>,
    /// Start tree/find traversal from SceneTree.root (includes autoloads) when node_path/root_path is omitted (default: false).
    #[serde(default, alias = "includeRoot")]
    pub include_root: Option<bool>,
    /// Include `script_vars` on serialized nodes (defaults to false in "tree" mode, true in "node" mode).
    #[serde(default, alias = "includeScriptVars")]
    pub include_script_vars: Option<bool>,
    /// Truncate arrays/dictionaries above this length with a summary marker (default: 20; pass 0 for unlimited).
    #[serde(default, alias = "maxArrayItems")]
    pub max_array_items: Option<u32>,
    /// Truncate strings above this length with a summary marker (default: 256; pass 0 for unlimited).
    #[serde(default, alias = "maxStringLen")]
    pub max_string_len: Option<u32>,
    /// Optional subtree root node path when mode is "find" (defaults to current_scene or /root if include_root is true).
    #[serde(default, alias = "rootPath")]
    pub root_path: Option<String>,
    /// Case-insensitive substring or wildcard (* / ?) filter on node name when mode is "find".
    #[serde(default, alias = "namePattern")]
    pub name_pattern: Option<String>,
    /// Case-insensitive substring or wildcard (* / ?) filter on node `text` property when mode is "find".
    #[serde(default, alias = "textContains")]
    pub text_contains: Option<String>,
    /// Godot class or global `class_name` filter (matches subclasses too) when mode is "find".
    #[serde(default, alias = "className")]
    pub class_name: Option<String>,
    /// Alias for `class_name` when mode is "find".
    #[serde(default, rename = "type", alias = "nodeType", alias = "node_type")]
    pub node_type: Option<String>,
    /// Godot group membership filter when mode is "find".
    #[serde(default)]
    pub group: Option<String>,
    /// Require nodes to be visible in tree (and under visible CanvasLayers) when mode is "find" (default: true).
    #[serde(default, alias = "visibleOnly")]
    pub visible_only: Option<bool>,
    /// Maximum number of matches returned when mode is "find" (default: 100, max: 500).
    #[serde(default, alias = "maxResults")]
    pub max_results: Option<u32>,
    /// Override runtime bridge TCP host (default: 127.0.0.1).
    #[serde(default)]
    pub host: Option<String>,
    /// Override runtime bridge TCP port (default: 6506).
    #[serde(default)]
    pub port: Option<u16>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RuntimePlaytestInputParams {
    /// Input simulation type: "action", "key", "click", "mouse_move", "drag", "scroll", or "wait".
    pub kind: String,
    /// InputMap action name when kind is "action" (e.g. "move_right", "jump").
    #[serde(default, alias = "actionName")]
    pub action_name: Option<String>,
    /// Key spec when kind is "key" (e.g. "Space", "Escape", "Shift+A").
    #[serde(default)]
    pub key: Option<String>,
    /// Press mode for "action", "key", and "click": "tap" (default), "press" (hold down), or "release".
    #[serde(default)]
    pub mode: Option<String>,
    /// Action strength (0.0..1.0) when kind is "action" (default: 1.0).
    #[serde(default)]
    pub strength: Option<f64>,
    /// Hold/drag duration in milliseconds for "tap", "drag", or "wait" (defaults: 120ms action tap, 100ms key tap, 200ms drag).
    #[serde(default, alias = "durationMs")]
    pub duration_ms: Option<u32>,
    /// Optional exact number of physics frames to wait for "action", "key", or "wait" (takes precedence over duration_ms when > 0).
    #[serde(default)]
    pub frames: Option<u32>,
    /// Target Control or Node2D path for "click", "mouse_move", "scroll", or drag start (e.g. "UI/StartButton" or "Enemies/Slime").
    #[serde(default, alias = "nodePath")]
    pub node_path: Option<String>,
    /// X coordinate for "click", "mouse_move", "scroll", or drag start when node_path is omitted.
    #[serde(default)]
    pub x: Option<f64>,
    /// Y coordinate for "click", "mouse_move", "scroll", or drag start when node_path is omitted.
    #[serde(default)]
    pub y: Option<f64>,
    /// Destination Control or Node2D path when kind is "drag".
    #[serde(default, alias = "toNodePath")]
    pub to_node_path: Option<String>,
    /// Destination X coordinate when kind is "drag".
    #[serde(default, alias = "toX")]
    pub to_x: Option<f64>,
    /// Destination Y coordinate when kind is "drag".
    #[serde(default, alias = "toY")]
    pub to_y: Option<f64>,
    /// Relative horizontal mouse movement delta for "mouse_move" (e.g. 3D camera look) or "drag".
    #[serde(default, alias = "deltaX")]
    pub delta_x: Option<f64>,
    /// Relative vertical mouse movement delta for "mouse_move" (e.g. 3D camera look) or "drag".
    #[serde(default, alias = "deltaY")]
    pub delta_y: Option<f64>,
    /// Interpolation step frames for "mouse_move" (default: 1) or "drag" (default: 10).
    #[serde(default)]
    pub steps: Option<u32>,
    /// Vertical scroll wheel notches when kind is "scroll" (positive = wheel up, negative = wheel down).
    #[serde(default, alias = "scrollY")]
    pub scroll_y: Option<i32>,
    /// Horizontal scroll wheel notches when kind is "scroll" (positive = wheel right, negative = wheel left).
    #[serde(default, alias = "scrollX")]
    pub scroll_x: Option<i32>,
    /// Interpret x/y coordinates in canvas/logical layout coordinates scaled by the viewport stretch transform (default: true). Ignored when world_coords is true.
    #[serde(default, alias = "canvasCoords")]
    pub canvas_coords: Option<bool>,
    /// Interpret x/y coordinates as 2D world coordinates projected through the active viewport/camera canvas transform into viewport pixels (default: false).
    #[serde(default, alias = "worldCoords")]
    pub world_coords: Option<bool>,
    /// Auto-scroll ancestor ScrollContainers so a target Control is visible before clicking (default: true).
    #[serde(default, alias = "scrollIntoView")]
    pub scroll_into_view: Option<bool>,
    /// Mouse button for "click" or "drag": "left" (default), "right", or "middle".
    #[serde(default)]
    pub button: Option<String>,
    /// Send a double click when kind is "click" (default: false).
    #[serde(default, alias = "doubleClick")]
    pub double_click: Option<bool>,
    /// Override runtime bridge TCP host (default: 127.0.0.1).
    #[serde(default)]
    pub host: Option<String>,
    /// Override runtime bridge TCP port (default: 6506).
    #[serde(default)]
    pub port: Option<u16>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RuntimePlaytestScreenshotParams {
    /// Optional maximum image width in pixels; downscales proportionally if wider.
    #[serde(default, alias = "maxWidth")]
    pub max_width: Option<u32>,
    /// Optional host filesystem path where a copy of the PNG screenshot should also be saved.
    #[serde(default, alias = "saveToPath")]
    pub save_to_path: Option<String>,
    /// Override runtime bridge TCP host (default: 127.0.0.1).
    #[serde(default)]
    pub host: Option<String>,
    /// Override runtime bridge TCP port (default: 6506).
    #[serde(default)]
    pub port: Option<u16>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RuntimePlaytestMutateParams {
    /// Mutation or runtime control operation: "set_property", "call_method", "change_scene", "reload_scene", "pause", "resume", "step_frames", or "set_time_scale".
    pub operation: String,
    /// Target node path inside the running scene (default: ".").
    #[serde(default, alias = "nodePath")]
    pub node_path: Option<String>,
    /// Property name when operation is "set_property".
    #[serde(default)]
    pub property: Option<String>,
    /// Property value when operation is "set_property" (supports tagged Variant dicts like {"type":"Vector2","x":0,"y":155} and automatic coercion for typed properties).
    #[serde(default)]
    pub value: Option<Value>,
    /// Method name when operation is "call_method".
    #[serde(default)]
    pub method: Option<String>,
    /// Positional arguments list when operation is "call_method" (supports tagged Variant dicts and automatic coercion from get_method_list()).
    #[serde(default)]
    pub args: Option<Vec<Value>>,
    /// Scene path (e.g. "res://scenes/level2.tscn") when operation is "change_scene".
    #[serde(default, alias = "scenePath")]
    pub scene_path: Option<String>,
    /// Number of frames to advance when operation is "step_frames" (default: 1, max: 600).
    #[serde(default, alias = "count")]
    pub frames: Option<u32>,
    /// Step physics frames when true (default: true) or process frames when false, for "step_frames".
    #[serde(default)]
    pub physics: Option<bool>,
    /// Automatically re-pause SceneTree after stepping frames when operation is "step_frames" (default: true).
    #[serde(default, alias = "pauseAfter")]
    pub pause_after: Option<bool>,
    /// Engine.time_scale multiplier (>= 0.0) when operation is "set_time_scale".
    #[serde(default, alias = "timeScale", alias = "scale")]
    pub time_scale: Option<f64>,
    /// Override runtime bridge TCP host (default: 127.0.0.1).
    #[serde(default)]
    pub host: Option<String>,
    /// Override runtime bridge TCP port (default: 6506).
    #[serde(default)]
    pub port: Option<u16>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RuntimePlaytestSequenceParams {
    /// Ordered list of playtest steps executed atomically inside GodotMcpRuntime with zero round-trip drift. Each step supports `type` ("action", "key", "click", "mouse_move", "drag", "scroll", "wait", "set_property", "call_method", "change_scene", "reload_scene", "pause", "resume", "step_frames", "set_time_scale", "ping", "tree", "node", "find", "screenshot", or "profile" — or grouped "input"/"mutate"/"state") plus that operation's parameters and optional `label`.
    pub steps: Vec<serde_json::Map<String, Value>>,
    /// Stop executing remaining steps on the first step failure (default: true).
    #[serde(default, alias = "stopOnError")]
    pub stop_on_error: Option<bool>,
    /// Override runtime bridge TCP host (default: 127.0.0.1).
    #[serde(default)]
    pub host: Option<String>,
    /// Override runtime bridge TCP port (default: 6506).
    #[serde(default)]
    pub port: Option<u16>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RuntimePlaytestProfileParams {
    /// Profiling action: "capture" (default: blocking capture for `duration_ms` or `frames`, returning the summary when done), "start" (begin async background capture so inputs/scene changes can run in parallel), "stop" (finish an active capture or collect an auto-stopped/startup capture report), or "status" (inspect current capture state without stopping).
    #[serde(default)]
    pub action: Option<String>,
    /// Capture window duration in milliseconds. Defaults to 5000 when `action` is "capture" and `frames` is omitted; defaults to 0 (open-ended until "stop") when `action` is "start". Ignored when `frames` > 0. Max: 300000 (5 minutes).
    #[serde(default, alias = "durationMs")]
    pub duration_ms: Option<u32>,
    /// Optional exact number of rendered process frames to capture (overrides `duration_ms` when > 0; max: 36000).
    #[serde(default)]
    pub frames: Option<u32>,
    /// Optional warmup duration in milliseconds to discard before recording samples (default: 0).
    #[serde(default, alias = "warmupMs")]
    pub warmup_ms: Option<u32>,
    /// Optional number of initial process frames to discard before recording samples (default: 0).
    #[serde(default, alias = "warmupFrames")]
    pub warmup_frames: Option<u32>,
    /// Opt-in per-viewport CPU/GPU render timing via `RenderingServer.viewport_set_measure_render_time` for the capture window only; always disabled afterward (default: false).
    #[serde(default, alias = "measureGpu")]
    pub measure_gpu: Option<bool>,
    /// Frame time threshold in milliseconds above which a frame is flagged as a hitch/spike (default: 33.33ms, i.e. <30 FPS).
    #[serde(default, alias = "spikeThresholdMs")]
    pub spike_threshold_ms: Option<f64>,
    /// Maximum number of worst frame spikes to include in `worst_frames` (default: 5, range: 1..=50).
    #[serde(default, alias = "maxSpikes")]
    pub max_spikes: Option<u32>,
    /// Optional list of custom `Performance` monitor names to sample. When omitted, all registered numeric custom monitors are auto-discovered.
    #[serde(default, alias = "customMonitors")]
    pub custom_monitors: Option<Vec<String>>,
    /// Include the raw per-frame `samples` array in the MCP tool response (default: false to keep context compact).
    #[serde(default, alias = "includeSamples")]
    pub include_samples: Option<bool>,
    /// Optional host filesystem path to save the full JSON profile report (always includes raw per-frame samples on disk even when `include_samples` is false).
    #[serde(default, alias = "saveToPath")]
    pub save_to_path: Option<String>,
    /// Override runtime bridge TCP host (default: 127.0.0.1).
    #[serde(default)]
    pub host: Option<String>,
    /// Override runtime bridge TCP port (default: 6506).
    #[serde(default)]
    pub port: Option<u16>,
}
