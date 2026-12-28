use std::path::Path;

use base64::Engine;
use godot_mcp::{
    config::ServerConfig,
    godot::{
        bridge::install_editor_bridge,
        discovery::detect_godot,
        operations::GODOT_OPERATIONS_SCRIPT,
        process::{ProcessManager, RUNTIME_BOOTSTRAP_SCRIPT, VALIDATE_SCRIPTS_GD},
    },
    server::GodotMcpServer,
};
use rmcp::{
    ServiceExt,
    model::{CallToolRequestParams, ContentBlock},
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

fn call_args(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().expect("JSON object expected").clone()
}

fn first_text(res: &rmcp::model::CallToolResult) -> &str {
    res.content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.as_str())
        .expect("expected text block in tool result")
}

fn parse_tool_json(res: &rmcp::model::CallToolResult) -> Value {
    let text = first_text(res);
    assert!(
        !res.is_error.unwrap_or(false),
        "Expected successful tool result, got error: {text}"
    );
    serde_json::from_str(text).unwrap_or_else(|e| panic!("Invalid JSON from tool: {e}\n{text}"))
}

async fn spawn_in_memory_mcp(
    config: ServerConfig,
) -> (
    rmcp::service::RunningService<rmcp::RoleClient, ()>,
    GodotMcpServer,
    tokio::task::JoinHandle<()>,
) {
    let (server_io, client_io) = tokio::io::duplex(256 * 1024);
    let server = GodotMcpServer::new(config);
    let shutdown_handle = server.clone();

    let server_task = tokio::spawn(async move {
        let svc = server.serve(server_io).await.expect("server serve failed");
        let _ = svc.waiting().await;
    });

    let client = ().serve(client_io).await.expect("client serve failed");
    (client, shutdown_handle, server_task)
}

fn write_minimal_project(dir: &Path, name: &str) {
    std::fs::write(
        dir.join("project.godot"),
        format!("config_version=5\n\n[application]\nconfig/name=\"{name}\"\n"),
    )
    .expect("write project.godot");
}

#[tokio::test]
async fn mcp_protocol_lists_all_35_tools_and_detects_godot() {
    let (client, shutdown, server_task) = spawn_in_memory_mcp(ServerConfig::default()).await;

    let peer_info = client
        .peer_info()
        .expect("server info should be negotiated");
    assert!(
        peer_info
            .instructions
            .as_deref()
            .is_some_and(|s| s.contains("get_project_info"))
    );

    let tools = client
        .list_all_tools()
        .await
        .expect("list_all_tools should succeed");
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();

    let expected = [
        "get_godot_version",
        "list_projects",
        "get_project_info",
        "configure_project_setting",
        "add_input_action",
        "launch_editor",
        "run_project",
        "get_debug_output",
        "stop_project",
        "run_script",
        "create_scene",
        "inspect_scene",
        "add_node",
        "update_node",
        "delete_node",
        "instantiate_scene",
        "connect_signal",
        "load_sprite",
        "save_scene",
        "export_mesh_library",
        "validate_script",
        "import_resources",
        "get_uid",
        "update_project_uids",
        "get_class_docs",
        "capture_scene_screenshot",
        "record_scene_movie",
        "install_editor_bridge",
        "editor_bridge",
        "runtime_playtest_state",
        "runtime_playtest_input",
        "runtime_playtest_screenshot",
        "runtime_playtest_mutate",
        "runtime_playtest_sequence",
        "runtime_playtest_profile",
    ];
    assert_eq!(
        tools.len(),
        expected.len(),
        "Expected 35 MCP tools, found {}: {:?}",
        tools.len(),
        names
    );
    for exp in expected {
        assert!(names.contains(&exp), "Missing expected tool '{exp}'");
    }
    for tool in &tools {
        assert!(
            tool.description
                .as_deref()
                .is_some_and(|d| !d.trim().is_empty()),
            "Tool '{}' has empty description",
            tool.name
        );
    }

    let ver_res = client
        .call_tool(CallToolRequestParams::new("get_godot_version"))
        .await
        .expect("get_godot_version call failed");
    let ver_json = parse_tool_json(&ver_res);
    assert!(
        ver_json["major"].as_u64().is_some_and(|m| m >= 4),
        "Unexpected Godot version payload: {ver_json}"
    );
    assert_eq!(ver_json["supports_uids"], json!(true));

    client.cancel().await.expect("client cancel");
    shutdown.shutdown().await;
    let _ = server_task.await;
}

#[tokio::test]
async fn bundled_gdscripts_pass_godot_check_only() {
    let godot = detect_godot(None)
        .await
        .expect("Godot must be detected on this machine for validation tests");

    let temp = TempDir::new().unwrap();
    write_minimal_project(temp.path(), "ScriptCheck");
    std::fs::create_dir_all(temp.path().join("scripts")).unwrap();
    std::fs::write(
        temp.path().join("scripts/godot_operations.gd"),
        GODOT_OPERATIONS_SCRIPT,
    )
    .unwrap();
    std::fs::write(
        temp.path().join("scripts/runtime_bootstrap.gd"),
        RUNTIME_BOOTSTRAP_SCRIPT,
    )
    .unwrap();
    std::fs::write(
        temp.path().join("scripts/validate_scripts.gd"),
        VALIDATE_SCRIPTS_GD,
    )
    .unwrap();
    install_editor_bridge(temp.path(), false, false).expect("install bridge");

    let pm = ProcessManager::new();
    let report = pm
        .validate_script(&godot.executable, temp.path(), None, true, 60)
        .await
        .expect("validate_script should run");

    assert_eq!(report.checked_count, 5);
    assert!(
        report.all_valid,
        "Bundled GDScript failed validation: {report:#?}"
    );
}

#[tokio::test]
async fn editor_bridge_tcp_round_trip() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    // 1x1 transparent PNG in base64
    let sample_png_bytes: Vec<u8> = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let sample_b64 = base64::engine::general_purpose::STANDARD.encode(&sample_png_bytes);
    let sample_b64_clone = sample_b64.clone();

    let mock_server = tokio::spawn(async move {
        for _ in 0..2 {
            let (stream, _) = listener.accept().await.unwrap();
            let (reader, mut writer) = stream.into_split();
            let mut line = String::new();
            let mut br = BufReader::new(reader);
            br.read_line(&mut line).await.unwrap();
            let req: Value = serde_json::from_str(line.trim()).unwrap();
            let cmd = req["command"].as_str().unwrap();
            let resp = match cmd {
                "ping" => json!({
                    "id": req["id"],
                    "ok": true,
                    "data": { "bridge_version": "0.1.0", "pong": true }
                }),
                "capture_editor_screenshot" => json!({
                    "id": req["id"],
                    "ok": true,
                    "data": {
                        "viewport": "2d",
                        "width": 1,
                        "height": 1,
                        "png_base64": sample_b64_clone,
                    }
                }),
                _ => json!({ "id": req["id"], "ok": false, "error": "unsupported" }),
            };
            let mut out = serde_json::to_string(&resp).unwrap();
            out.push('\n');
            writer.write_all(out.as_bytes()).await.unwrap();
        }
    });

    let cfg = ServerConfig {
        bridge_port: port,
        ..Default::default()
    };
    let (client, shutdown, server_task) = spawn_in_memory_mcp(cfg).await;

    let ping_res = client
        .call_tool(
            CallToolRequestParams::new("editor_bridge")
                .with_arguments(call_args(json!({ "command": "ping" }))),
        )
        .await
        .unwrap();
    let ping_json = parse_tool_json(&ping_res);
    assert_eq!(ping_json["pong"], json!(true));

    let shot_res = client
        .call_tool(
            CallToolRequestParams::new("editor_bridge").with_arguments(call_args(json!({
                "command": "capture_editor_screenshot",
                "params": { "viewport": "2d" }
            }))),
        )
        .await
        .unwrap();
    assert!(!shot_res.is_error.unwrap_or(false));
    let has_img = shot_res.content.iter().any(|c| match c {
        ContentBlock::Image(img) => img.mime_type == "image/png" && img.data == sample_b64,
        _ => false,
    });
    assert!(
        has_img,
        "Expected PNG ContentBlock::Image from editor_bridge"
    );

    client.cancel().await.unwrap();
    shutdown.shutdown().await;
    let _ = server_task.await;
    let _ = mock_server.await;
}

#[tokio::test]
async fn runtime_bridge_tcp_round_trip() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    let sample_png_bytes: Vec<u8> = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let sample_b64 = base64::engine::general_purpose::STANDARD.encode(&sample_png_bytes);
    let sample_b64_clone = sample_b64.clone();

    let mock_runtime = tokio::spawn(async move {
        for _ in 0..9 {
            let (stream, _) = listener.accept().await.unwrap();
            let (reader, mut writer) = stream.into_split();
            let mut line = String::new();
            let mut br = BufReader::new(reader);
            br.read_line(&mut line).await.unwrap();
            let req: Value = serde_json::from_str(line.trim()).unwrap();
            let cmd = req["command"].as_str().unwrap();
            let resp = match cmd {
                "ping" => json!({
                    "id": req["id"],
                    "ok": true,
                    "data": { "bridge_version": "0.4.0", "fps": 60 }
                }),
                "input_action" => json!({
                    "id": req["id"],
                    "ok": true,
                    "data": { "action_name": req["params"]["action_name"], "mode": "tap" }
                }),
                "mouse_move" => json!({
                    "id": req["id"],
                    "ok": true,
                    "data": { "moved": true, "delta": { "x": req["params"]["delta_x"], "y": req["params"]["delta_y"] } }
                }),
                "drag" => json!({
                    "id": req["id"],
                    "ok": true,
                    "data": { "dragged": true, "steps": req["params"]["steps"] }
                }),
                "scroll" => json!({
                    "id": req["id"],
                    "ok": true,
                    "data": { "scrolled": true, "scroll_y": req["params"]["scroll_y"] }
                }),
                "capture_screenshot" => json!({
                    "id": req["id"],
                    "ok": true,
                    "data": { "width": 1, "height": 1, "png_base64": sample_b64_clone }
                }),
                "set_node_property" => json!({
                    "id": req["id"],
                    "ok": true,
                    "data": { "node_path": ".", "property": "score", "value": 99 }
                }),
                "execute_sequence" => json!({
                    "id": req["id"],
                    "ok": true,
                    "data": {
                        "all_ok": true,
                        "executed_count": 2,
                        "total_count": 2,
                        "failed_step_index": null,
                        "results": [
                            { "index": 0, "command": "pause", "ok": true, "data": { "paused": true } },
                            { "index": 1, "command": "capture_screenshot", "ok": true, "data": { "width": 1, "height": 1, "png_base64": sample_b64_clone } }
                        ]
                    }
                }),
                "profile_performance" => json!({
                    "id": req["id"],
                    "ok": true,
                    "data": {
                        "action": req["params"]["action"],
                        "duration_ms": 500.0,
                        "frames_sampled": 2,
                        "measure_gpu": req["params"]["measure_gpu"],
                        "measure_gpu_active": false,
                        "metrics": {
                            "frame_time_ms": { "min": 16.0, "avg": 16.5, "p50": 16.5, "p95": 16.95, "p99": 16.99, "max": 17.0, "start": 16.0, "end": 17.0, "delta": 1.0 }
                        },
                        "worst_frames": [],
                        "samples": [
                            { "frame_index": 0, "frame_time_ms": 16.0 },
                            { "frame_index": 1, "frame_time_ms": 17.0 }
                        ]
                    }
                }),
                _ => json!({ "id": req["id"], "ok": false, "error": "unsupported" }),
            };
            let mut out = serde_json::to_string(&resp).unwrap();
            out.push('\n');
            writer.write_all(out.as_bytes()).await.unwrap();
        }
    });

    let cfg = ServerConfig {
        runtime_port: port,
        ..Default::default()
    };
    let (client, shutdown, server_task) = spawn_in_memory_mcp(cfg).await;

    let ping_res = client
        .call_tool(
            CallToolRequestParams::new("runtime_playtest_state")
                .with_arguments(call_args(json!({ "mode": "ping" }))),
        )
        .await
        .unwrap();
    assert_eq!(parse_tool_json(&ping_res)["fps"], json!(60));

    let input_res = client
        .call_tool(
            CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(json!({
                "kind": "action",
                "action_name": "jump"
            }))),
        )
        .await
        .unwrap();
    assert_eq!(parse_tool_json(&input_res)["action_name"], json!("jump"));

    let move_res = client
        .call_tool(
            CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(json!({
                "kind": "mouse_move",
                "delta_x": 15.0,
                "delta_y": -8.0,
                "steps": 2
            }))),
        )
        .await
        .unwrap();
    assert_eq!(parse_tool_json(&move_res)["moved"], json!(true));

    let drag_res = client
        .call_tool(
            CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(json!({
                "kind": "drag",
                "x": 100.0,
                "y": 100.0,
                "to_x": 250.0,
                "to_y": 100.0,
                "steps": 6
            }))),
        )
        .await
        .unwrap();
    assert_eq!(parse_tool_json(&drag_res)["dragged"], json!(true));

    let scroll_res = client
        .call_tool(
            CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(json!({
                "kind": "scroll",
                "x": 200.0,
                "y": 200.0,
                "scroll_y": -4
            }))),
        )
        .await
        .unwrap();
    assert_eq!(parse_tool_json(&scroll_res)["scrolled"], json!(true));

    let shot_res = client
        .call_tool(CallToolRequestParams::new("runtime_playtest_screenshot"))
        .await
        .unwrap();
    assert!(!shot_res.is_error.unwrap_or(false));
    assert!(shot_res.content.iter().any(|c| match c {
        ContentBlock::Image(img) => img.mime_type == "image/png" && img.data == sample_b64,
        _ => false,
    }));

    let mut_res = client
        .call_tool(
            CallToolRequestParams::new("runtime_playtest_mutate").with_arguments(call_args(
                json!({
                    "operation": "set_property",
                    "node_path": ".",
                    "property": "score",
                    "value": 99
                }),
            )),
        )
        .await
        .unwrap();
    assert_eq!(parse_tool_json(&mut_res)["value"], json!(99));

    let seq_res = client
        .call_tool(
            CallToolRequestParams::new("runtime_playtest_sequence").with_arguments(call_args(
                json!({
                    "steps": [
                        { "type": "pause" },
                        { "type": "screenshot", "max_width": 320 }
                    ]
                }),
            )),
        )
        .await
        .unwrap();
    let seq_json = parse_tool_json(&seq_res);
    assert_eq!(seq_json["all_ok"], json!(true));
    assert_eq!(seq_json["results"][1]["data"]["image_index"], json!(0));
    assert!(seq_res.content.iter().any(|c| match c {
        ContentBlock::Image(img) => img.mime_type == "image/png" && img.data == sample_b64,
        _ => false,
    }));

    let tmp_prof = TempDir::new().unwrap();
    let prof_file = tmp_prof.path().join("profile_out.json");
    let prof_res = client
        .call_tool(
            CallToolRequestParams::new("runtime_playtest_profile").with_arguments(call_args(
                json!({
                    "action": "capture",
                    "duration_ms": 500,
                    "measure_gpu": true,
                    "include_samples": false,
                    "save_to_path": prof_file.display().to_string()
                }),
            )),
        )
        .await
        .unwrap();
    let prof_json = parse_tool_json(&prof_res);
    assert_eq!(prof_json["frames_sampled"], json!(2));
    assert!(
        prof_json.get("samples").is_none(),
        "samples must be stripped from MCP response when include_samples=false"
    );
    assert!(prof_file.is_file());
    let saved_prof: Value =
        serde_json::from_str(&std::fs::read_to_string(&prof_file).unwrap()).unwrap();
    assert_eq!(saved_prof["samples"].as_array().unwrap().len(), 2);

    client.cancel().await.unwrap();
    shutdown.shutdown().await;
    let _ = server_task.await;
    let _ = mock_runtime.await;
}

async fn pick_free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

#[tokio::test]
async fn end_to_end_godot_workflow_via_mcp() {
    let workspace = TempDir::new().unwrap();
    let proj_dir = workspace.path().join("demo_game");
    std::fs::create_dir_all(&proj_dir).unwrap();
    write_minimal_project(&proj_dir, "Integration Demo");
    let proj_str = proj_dir.display().to_string();

    let cfg = ServerConfig {
        runtime_port: pick_free_port().await,
        ..Default::default()
    };
    let (client, shutdown, server_task) = spawn_in_memory_mcp(cfg).await;

    // 1. list_projects
    let list_res = client
        .call_tool(
            CallToolRequestParams::new("list_projects").with_arguments(call_args(json!({
                "directory": workspace.path().display().to_string(),
                "recursive": false
            }))),
        )
        .await
        .unwrap();
    let list_json = parse_tool_json(&list_res);
    assert_eq!(list_json["count"], json!(1));
    assert_eq!(list_json["projects"][0]["name"], json!("Integration Demo"));

    // 2. create_scene (player + main)
    let create_player = client
        .call_tool(
            CallToolRequestParams::new("create_scene").with_arguments(call_args(json!({
                "project_path": &proj_str,
                "scene_path": "scenes/player.tscn",
                "root_node_type": "CharacterBody2D",
                "root_node_name": "Player"
            }))),
        )
        .await
        .unwrap();
    let cp_json = parse_tool_json(&create_player);
    assert_eq!(cp_json["root_node_type"], json!("CharacterBody2D"));

    let create_main = client
        .call_tool(
            CallToolRequestParams::new("create_scene").with_arguments(call_args(json!({
                "project_path": &proj_str,
                "scene_path": "scenes/main.tscn",
                "root_node_type": "Node2D",
                "root_node_name": "Main"
            }))),
        )
        .await
        .unwrap();
    parse_tool_json(&create_main);

    // 3. add_node with inline Resource (RectangleShape2D) and ColorRect
    let add_hitbox = client
        .call_tool(
            CallToolRequestParams::new("add_node").with_arguments(call_args(json!({
                "project_path": &proj_str,
                "scene_path": "scenes/player.tscn",
                "parent_node_path": ".",
                "node_type": "CollisionShape2D",
                "node_name": "Hitbox",
                "properties": {
                    "shape": {
                        "type": "Resource",
                        "class": "RectangleShape2D",
                        "properties": {
                            "size": { "type": "Vector2", "x": 32, "y": 48 }
                        }
                    }
                }
            }))),
        )
        .await
        .unwrap();
    parse_tool_json(&add_hitbox);

    let add_rect = client
        .call_tool(
            CallToolRequestParams::new("add_node").with_arguments(call_args(json!({
                "project_path": &proj_str,
                "scene_path": "scenes/player.tscn",
                "parent_node_path": ".",
                "node_type": "ColorRect",
                "node_name": "BodyVisual",
                "properties": {
                    "color": { "type": "Color", "hex": "#22cc66" },
                    "position": { "type": "Vector2", "x": -16, "y": -24 },
                    "size": { "type": "Vector2", "x": 32, "y": 48 }
                }
            }))),
        )
        .await
        .unwrap();
    parse_tool_json(&add_rect);

    // Add Timer + temporary node to main.tscn
    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("add_node").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "scene_path": "scenes/main.tscn",
                    "node_type": "Timer",
                    "node_name": "SpawnTimer",
                    "properties": {
                        "wait_time": 1.5,
                        "one_shot": true
                    }
                }))),
            )
            .await
            .unwrap(),
    );
    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("add_node").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "scene_path": "scenes/main.tscn",
                    "node_type": "Node2D",
                    "node_name": "TempNode"
                }))),
            )
            .await
            .unwrap(),
    );

    // 4. instantiate_scene, update_node, connect_signal, delete_node, save_scene
    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("instantiate_scene").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "scene_path": "scenes/main.tscn",
                    "child_scene_path": "scenes/player.tscn",
                    "parent_node_path": ".",
                    "instance_name": "Hero"
                }))),
            )
            .await
            .unwrap(),
    );

    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("update_node").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "scene_path": "scenes/main.tscn",
                    "node_path": "Hero",
                    "properties": {
                        "position": { "type": "Vector2", "x": 200, "y": 150 }
                    },
                    "add_groups": ["players"]
                }))),
            )
            .await
            .unwrap(),
    );

    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("connect_signal").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "scene_path": "scenes/main.tscn",
                    "source_node_path": "SpawnTimer",
                    "signal_name": "timeout",
                    "target_node_path": ".",
                    "method_name": "_on_spawn_timer_timeout"
                }))),
            )
            .await
            .unwrap(),
    );

    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("delete_node").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "scene_path": "scenes/main.tscn",
                    "node_path": "TempNode"
                }))),
            )
            .await
            .unwrap(),
    );

    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("save_scene").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "scene_path": "scenes/main.tscn",
                    "new_path": "scenes/main_copy.tscn"
                }))),
            )
            .await
            .unwrap(),
    );
    assert!(proj_dir.join("scenes/main_copy.tscn").is_file());

    // 5. inspect_scene
    let inspect_json = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("inspect_scene").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "scene_path": "scenes/main.tscn"
                }))),
            )
            .await
            .unwrap(),
    );
    let children = inspect_json["tree"]["children"].as_array().unwrap();
    assert!(!children.iter().any(|c| c["name"] == json!("TempNode")));
    let hero = children
        .iter()
        .find(|c| c["name"] == json!("Hero"))
        .expect("Hero instance should exist");
    assert_eq!(hero["scene_file_path"], json!("res://scenes/player.tscn"));
    assert_eq!(hero["groups"], json!(["players"]));
    let timer = children
        .iter()
        .find(|c| c["name"] == json!("SpawnTimer"))
        .expect("SpawnTimer should exist");
    let conns = timer["connections"].as_array().unwrap();
    assert!(conns.iter().any(|c| {
        c["signal"] == json!("timeout") && c["method"] == json!("_on_spawn_timer_timeout")
    }));

    // 6. configure_project_setting & add_input_action
    std::fs::create_dir_all(proj_dir.join("scripts")).unwrap();
    std::fs::write(
        proj_dir.join("scripts/game_state.gd"),
        "extends Node\nvar score: int = 0\n",
    )
    .unwrap();
    std::fs::write(
        proj_dir.join("scripts/main.gd"),
        "extends Node2D\n\nfunc _ready() -> void:\n\tprint(\"MAIN_SCENE_READY\")\n\nfunc _on_spawn_timer_timeout() -> void:\n\tpass\n",
    )
    .unwrap();
    std::fs::write(
        proj_dir.join("scripts/cli_probe.gd"),
        "extends SceneTree\n\nfunc _init() -> void:\n\tprint(\"PROBE_ARGS=\" + \",\".join(OS.get_cmdline_user_args()))\n\tquit(0)\n",
    )
    .unwrap();
    std::fs::write(
        proj_dir.join("scripts/broken.gd"),
        "extends Node\nfunc bad(\n",
    )
    .unwrap();

    // Attach main.gd to Main scene root
    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("update_node").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "scene_path": "scenes/main.tscn",
                    "node_path": ".",
                    "script_path": "scripts/main.gd"
                }))),
            )
            .await
            .unwrap(),
    );

    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("configure_project_setting").with_arguments(call_args(
                    json!({
                        "project_path": &proj_str,
                        "action": "set",
                        "key": "application/run/main_scene",
                        "value": "res://scenes/main.tscn"
                    }),
                )),
            )
            .await
            .unwrap(),
    );

    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("configure_project_setting").with_arguments(call_args(
                    json!({
                        "project_path": &proj_str,
                        "action": "add_autoload",
                        "key": "GameState",
                        "singleton_path": "scripts/game_state.gd",
                        "enabled": true
                    }),
                )),
            )
            .await
            .unwrap(),
    );

    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("add_input_action").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "action_name": "move_right",
                    "events": ["key:D", "key:Right"]
                }))),
            )
            .await
            .unwrap(),
    );

    // 7. validate_script (valid vs broken)
    let ok_val = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("validate_script").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "script_path": "scripts/main.gd"
                }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(ok_val["all_valid"], json!(true));

    let bad_val = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("validate_script").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "script_path": "scripts/broken.gd"
                }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(bad_val["all_valid"], json!(false));
    assert_eq!(bad_val["failed_count"], json!(1));
    std::fs::remove_file(proj_dir.join("scripts/broken.gd")).unwrap();

    // 8. get_class_docs
    let class_docs = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("get_class_docs").with_arguments(call_args(json!({
                    "class_name": "CharacterBody2D",
                    "member_filter": "move"
                }))),
            )
            .await
            .unwrap(),
    );
    let methods = class_docs["methods"].as_array().unwrap();
    assert!(
        methods
            .iter()
            .any(|m| m.as_str().is_some_and(|s| s.contains("move_and_slide(")))
    );

    let search_docs = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("get_class_docs").with_arguments(call_args(json!({
                    "search": "TileMap"
                }))),
            )
            .await
            .unwrap(),
    );
    assert!(
        search_docs["classes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["class_name"] == json!("TileMapLayer"))
    );

    // 9. get_project_info
    let proj_info = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("get_project_info").with_arguments(call_args(json!({
                    "project_path": &proj_str
                }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(
        proj_info["metadata"]["main_scene"],
        json!("res://scenes/main.tscn")
    );
    assert_eq!(
        proj_info["metadata"]["autoloads"]["GameState"],
        json!("*res://scripts/game_state.gd")
    );
    assert!(
        proj_info["metadata"]["input_actions"]
            .as_array()
            .unwrap()
            .contains(&json!("move_right"))
    );

    // 10. update_project_uids & get_uid
    let uids_res = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("update_project_uids")
                    .with_arguments(call_args(json!({ "project_path": &proj_str }))),
            )
            .await
            .unwrap(),
    );
    assert!(uids_res["scenes_and_resources_resaved"].as_u64().unwrap() >= 2);

    let uid_info = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("get_uid").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "file_path": "scenes/main.tscn"
                }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(uid_info["has_uid"], json!(true));
    assert!(
        uid_info["uid"]
            .as_str()
            .is_some_and(|s| s.starts_with("uid://"))
    );

    let script_uid_info = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("get_uid").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "file_path": "scripts/main.gd"
                }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(script_uid_info["has_uid"], json!(true));
    assert!(
        script_uid_info["uid"]
            .as_str()
            .is_some_and(|s| s.starts_with("uid://"))
    );
    assert_eq!(
        script_uid_info["sidecar_uid_file"],
        json!("res://scripts/main.gd.uid")
    );

    // 11. run_script
    let script_run = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("run_script").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "script_path": "scripts/cli_probe.gd",
                    "user_args": ["alpha", "beta"]
                }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(script_run["exit_code"], json!(0));
    assert!(
        script_run["stdout"]
            .as_str()
            .is_some_and(|s| s.contains("PROBE_ARGS=alpha,beta"))
    );

    // 12. run_project -> get_debug_output -> stop_project
    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("run_project").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "session_id": "test_run",
                    "headless": true
                }))),
            )
            .await
            .unwrap(),
    );

    let mut saw_ready = false;
    for _ in 0..30 {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let dbg = parse_tool_json(
            &client
                .call_tool(
                    CallToolRequestParams::new("get_debug_output")
                        .with_arguments(call_args(json!({ "session_id": "test_run" }))),
                )
                .await
                .unwrap(),
        );
        if dbg["stdout"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l.as_str().is_some_and(|s| s.contains("MAIN_SCENE_READY")))
        {
            saw_ready = true;
            break;
        }
    }
    assert!(saw_ready, "Expected MAIN_SCENE_READY in debug stdout");

    let stop_json = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("stop_project").with_arguments(call_args(json!({
                    "session_id": "test_run"
                }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(stop_json["stopped_count"], json!(1));

    // 13. capture_scene_screenshot
    let saved_png = workspace.path().join("captured_main.png");
    let shot_res = client
        .call_tool(
            CallToolRequestParams::new("capture_scene_screenshot").with_arguments(call_args(
                json!({
                    "project_path": &proj_str,
                    "scene": "scenes/main.tscn",
                    "width": 320,
                    "height": 240,
                    "wait_frames": 3,
                    "save_to_path": saved_png.display().to_string()
                }),
            )),
        )
        .await
        .unwrap();
    assert!(
        !shot_res.is_error.unwrap_or(false),
        "capture_scene_screenshot failed: {:?}",
        shot_res.content
    );
    let img_block = shot_res
        .content
        .iter()
        .find_map(|c| match c {
            ContentBlock::Image(img) => Some(img),
            _ => None,
        })
        .expect("Expected inline PNG ContentBlock::Image");
    assert_eq!(img_block.mime_type, "image/png");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&img_block.data)
        .expect("valid base64 PNG");
    assert!(decoded.starts_with(&[0x89, 0x50, 0x4E, 0x47]));
    assert!(saved_png.is_file());

    // 14. install_editor_bridge
    let bridge_install = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("install_editor_bridge").with_arguments(call_args(
                    json!({
                        "project_path": &proj_str,
                        "enable": true
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(bridge_install["enabled_in_project_godot"], json!(true));
    assert_eq!(bridge_install["runtime_autoload_enabled"], json!(true));
    assert!(proj_dir.join("addons/godot_mcp_bridge/plugin.gd").is_file());
    assert!(
        proj_dir
            .join("addons/godot_mcp_bridge/runtime_bridge.gd")
            .is_file()
    );

    client.cancel().await.unwrap();
    shutdown.shutdown().await;
    let _ = server_task.await;
}

#[tokio::test]
async fn zero_addon_run_project_enables_runtime_playtest_out_of_the_box() {
    let workspace = TempDir::new().unwrap();
    let proj_dir = workspace.path().join("untouched_game");
    std::fs::create_dir_all(proj_dir.join("scripts")).unwrap();
    std::fs::create_dir_all(proj_dir.join("scenes")).unwrap();

    let initial_project_godot = concat!(
        "config_version=5\n\n",
        "[application]\n\n",
        "config/name=\"Untouched Game\"\n",
        "run/main_scene=\"res://scenes/main.tscn\"\n\n",
        "[autoload]\n\n",
        "TestAuto=\"*res://scripts/test_auto.gd\"\n",
    );
    std::fs::write(proj_dir.join("project.godot"), initial_project_godot).unwrap();
    std::fs::write(
        proj_dir.join("scripts/test_auto.gd"),
        "extends Node\nvar marker: String = \"ALIVE\"\n",
    )
    .unwrap();
    std::fs::write(
        proj_dir.join("scripts/main.gd"),
        concat!(
            "extends Node2D\n",
            "var clicked: bool = false\n",
            "func _on_btn_pressed() -> void:\n",
            "\tclicked = true\n",
            "\t$StatusLabel.text = \"CLICKED\"\n",
        ),
    )
    .unwrap();
    std::fs::write(
        proj_dir.join("scenes/main.tscn"),
        concat!(
            "[gd_scene load_steps=2 format=3]\n\n",
            "[ext_resource type=\"Script\" path=\"res://scripts/main.gd\" id=\"1\"]\n\n",
            "[node name=\"Main\" type=\"Node2D\"]\n",
            "script = ExtResource(\"1\")\n\n",
            "[node name=\"Bg\" type=\"ColorRect\" parent=\".\"]\n",
            "offset_right = 1152.0\n",
            "offset_bottom = 648.0\n",
            "color = Color(0.12, 0.16, 0.24, 1)\n\n",
            "[node name=\"StatusLabel\" type=\"Label\" parent=\".\"]\n",
            "offset_left = 40.0\n",
            "offset_top = 40.0\n",
            "text = \"READY\"\n\n",
            "[node name=\"StartBtn\" type=\"Button\" parent=\".\"]\n",
            "offset_left = 200.0\n",
            "offset_top = 200.0\n",
            "offset_right = 360.0\n",
            "offset_bottom = 260.0\n",
            "text = \"Tap\"\n\n",
            "[connection signal=\"pressed\" from=\"StartBtn\" to=\".\" method=\"_on_btn_pressed\"]\n",
        ),
    )
    .unwrap();

    // Verify NO addons exist before starting
    assert!(!proj_dir.join("addons").exists());

    let runtime_port = pick_free_port().await;
    let cfg = ServerConfig {
        runtime_port,
        ..Default::default()
    };
    let (client, shutdown, server_task) = spawn_in_memory_mcp(cfg).await;
    let proj_str = proj_dir.display().to_string();

    let run_json = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("run_project").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "session_id": "zero_touch",
                    "headless": false
                }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(run_json["playtest_bridge_enabled"], json!(true));
    assert_eq!(run_json["runtime_port"], json!(runtime_port));

    // Poll runtime_playtest_state until injected GodotMcpRuntime responds
    let mut connected = false;
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let ping_res = client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state")
                    .with_arguments(call_args(json!({ "mode": "ping" }))),
            )
            .await
            .unwrap();
        if !ping_res.is_error.unwrap_or(false) {
            connected = true;
            break;
        }
    }
    assert!(
        connected,
        "Zero-addon injected GodotMcpRuntime did not respond on port {runtime_port}"
    );

    // Check existing autoload TestAuto and GodotMcpRuntime both exist in root tree
    let root_tree = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({ "mode": "tree", "include_root": true, "max_depth": 2 }),
                )),
            )
            .await
            .unwrap(),
    );
    let root_children = root_tree["tree"]["children"].as_array().unwrap();
    assert!(root_children.iter().any(|c| c["name"] == json!("TestAuto")));
    assert!(
        root_children
            .iter()
            .any(|c| c["name"] == json!("GodotMcpRuntime"))
    );

    // Click StartBtn and verify state updated
    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({ "kind": "click", "node_path": "StartBtn" }),
                )),
            )
            .await
            .unwrap(),
    );

    let main_node = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state")
                    .with_arguments(call_args(json!({ "mode": "node", "node_path": "." }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(main_node["script_vars"]["clicked"], json!(true));

    let label_node = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({ "mode": "node", "node_path": "StatusLabel" }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(label_node["text"], json!("CLICKED"));

    // Capture live runtime screenshot mid-playtest
    let shot = client
        .call_tool(CallToolRequestParams::new("runtime_playtest_screenshot"))
        .await
        .unwrap();
    assert!(
        !shot.is_error.unwrap_or(false),
        "runtime_playtest_screenshot failed: {:?}",
        shot.content
    );
    let img_block = shot
        .content
        .iter()
        .find_map(|c| match c {
            ContentBlock::Image(img) => Some(img),
            _ => None,
        })
        .expect("Expected inline PNG from zero-addon runtime_playtest_screenshot");
    let png = base64::engine::general_purpose::STANDARD
        .decode(&img_block.data)
        .unwrap();
    assert!(png.starts_with(&[0x89, 0x50, 0x4E, 0x47]));

    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("stop_project")
                    .with_arguments(call_args(json!({ "session_id": "zero_touch" }))),
            )
            .await
            .unwrap(),
    );

    // Confirm project remained 100% untouched on disk (no addons created, project.godot unchanged)
    assert!(!proj_dir.join("addons").exists());
    assert_eq!(
        std::fs::read_to_string(proj_dir.join("project.godot")).unwrap(),
        initial_project_godot
    );

    client.cancel().await.unwrap();
    shutdown.shutdown().await;
    let _ = server_task.await;
}

#[tokio::test]
async fn zero_addon_mouse_inputs_move_drag_hold_scroll() {
    let workspace = TempDir::new().unwrap();
    let proj_dir = workspace.path().join("mouse_test_game");
    std::fs::create_dir_all(proj_dir.join("scripts")).unwrap();
    std::fs::create_dir_all(proj_dir.join("scenes")).unwrap();

    std::fs::write(
        proj_dir.join("project.godot"),
        concat!(
            "config_version=5\n\n",
            "[application]\n\n",
            "config/name=\"MouseTest\"\n",
            "run/main_scene=\"res://scenes/main.tscn\"\n",
        ),
    )
    .unwrap();

    std::fs::write(
        proj_dir.join("scripts/main.gd"),
        concat!(
            "extends Node2D\n",
            "var total_dx: float = 0.0\n",
            "var total_dy: float = 0.0\n",
            "var press_count: int = 0\n",
            "var release_count: int = 0\n",
            "func _input(event: InputEvent) -> void:\n",
            "\tif event is InputEventMouseMotion:\n",
            "\t\tvar mm := event as InputEventMouseMotion\n",
            "\t\ttotal_dx += mm.relative.x\n",
            "\t\ttotal_dy += mm.relative.y\n",
            "\telif event is InputEventMouseButton:\n",
            "\t\tvar mb := event as InputEventMouseButton\n",
            "\t\tif mb.button_index == MOUSE_BUTTON_LEFT:\n",
            "\t\t\tif mb.pressed:\n",
            "\t\t\t\tpress_count += 1\n",
            "\t\t\telse:\n",
            "\t\t\t\trelease_count += 1\n",
        ),
    )
    .unwrap();

    std::fs::write(
        proj_dir.join("scenes/main.tscn"),
        concat!(
            "[gd_scene load_steps=2 format=3]\n\n",
            "[ext_resource type=\"Script\" path=\"res://scripts/main.gd\" id=\"1\"]\n\n",
            "[node name=\"Main\" type=\"Node2D\"]\n",
            "script = ExtResource(\"1\")\n\n",
            "[node name=\"Bg\" type=\"ColorRect\" parent=\".\"]\n",
            "offset_right = 1152.0\n",
            "offset_bottom = 648.0\n",
            "mouse_filter = 2\n",
            "color = Color(0.1, 0.14, 0.2, 1)\n\n",
            "[node name=\"TestSlider\" type=\"HSlider\" parent=\".\"]\n",
            "offset_left = 100.0\n",
            "offset_top = 120.0\n",
            "offset_right = 400.0\n",
            "offset_bottom = 160.0\n",
            "min_value = 0.0\n",
            "max_value = 100.0\n",
            "value = 0.0\n\n",
            "[node name=\"Scroller\" type=\"ScrollContainer\" parent=\".\"]\n",
            "offset_left = 100.0\n",
            "offset_top = 220.0\n",
            "offset_right = 400.0\n",
            "offset_bottom = 400.0\n\n",
            "[node name=\"TallContent\" type=\"ColorRect\" parent=\"Scroller\"]\n",
            "custom_minimum_size = Vector2(300, 900)\n",
            "color = Color(0.25, 0.5, 0.7, 1)\n",
        ),
    )
    .unwrap();

    let runtime_port = pick_free_port().await;
    let cfg = ServerConfig {
        runtime_port,
        ..Default::default()
    };
    let (client, shutdown, server_task) = spawn_in_memory_mcp(cfg).await;
    let proj_str = proj_dir.display().to_string();

    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("run_project").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "session_id": "mouse_e2e",
                    "headless": false
                }))),
            )
            .await
            .unwrap(),
    );

    let mut connected = false;
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let ping_res = client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state")
                    .with_arguments(call_args(json!({ "mode": "ping" }))),
            )
            .await
            .unwrap();
        if !ping_res.is_error.unwrap_or(false) {
            connected = true;
            break;
        }
    }
    assert!(
        connected,
        "Runtime bridge did not connect on {runtime_port}"
    );

    // 1. Relative mouse_move
    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({
                        "kind": "mouse_move",
                        "delta_x": 45.0,
                        "delta_y": -20.0,
                        "steps": 3
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    let main_after_move = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state")
                    .with_arguments(call_args(json!({ "mode": "node", "node_path": "." }))),
            )
            .await
            .unwrap(),
    );
    let dx = main_after_move["script_vars"]["total_dx"].as_f64().unwrap();
    let dy = main_after_move["script_vars"]["total_dy"].as_f64().unwrap();
    assert!((dx - 45.0).abs() < 1.0, "Expected total_dx ~ 45, got {dx}");
    assert!((dy + 20.0).abs() < 1.0, "Expected total_dy ~ -20, got {dy}");

    // 2. Separate click press and release
    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({
                        "kind": "click",
                        "x": 550.0,
                        "y": 100.0,
                        "mode": "press"
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    let main_pressed = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state")
                    .with_arguments(call_args(json!({ "mode": "node", "node_path": "." }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(main_pressed["script_vars"]["press_count"], json!(1));
    assert_eq!(main_pressed["script_vars"]["release_count"], json!(0));

    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({
                        "kind": "click",
                        "mode": "release"
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    let main_released = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state")
                    .with_arguments(call_args(json!({ "mode": "node", "node_path": "." }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(main_released["script_vars"]["release_count"], json!(1));

    // 3. Drag across HSlider
    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({
                        "kind": "drag",
                        "x": 110.0,
                        "y": 140.0,
                        "to_x": 380.0,
                        "to_y": 140.0,
                        "steps": 8,
                        "duration_ms": 120
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    let slider = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({
                        "mode": "node",
                        "node_path": "TestSlider",
                        "properties": ["value"]
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    let slider_val = slider["properties"]["value"].as_f64().unwrap();
    assert!(
        slider_val > 50.0,
        "Expected HSlider value > 50 after drag, got {slider_val}"
    );

    // 4. Scroll wheel over ScrollContainer
    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({
                        "kind": "scroll",
                        "node_path": "Scroller",
                        "scroll_y": -5
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    let scroller = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({
                        "mode": "node",
                        "node_path": "Scroller",
                        "properties": ["scroll_vertical"]
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    let scroll_v = scroller["properties"]["scroll_vertical"].as_i64().unwrap();
    assert!(
        scroll_v > 0,
        "Expected ScrollContainer.scroll_vertical > 0 after scroll_y=-5, got {scroll_v}"
    );

    let stop_json = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("stop_project")
                    .with_arguments(call_args(json!({ "session_id": "mouse_e2e" }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(stop_json["sessions"][0]["diagnostics"], json!([]));

    client.cancel().await.unwrap();
    shutdown.shutdown().await;
    let _ = server_task.await;
}

async fn wait_for_runtime_ping(
    client: &rmcp::service::RunningService<rmcp::RoleClient, ()>,
    runtime_port: u16,
) -> Value {
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let ping_res = client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state")
                    .with_arguments(call_args(json!({ "mode": "ping" }))),
            )
            .await
            .unwrap();
        if !ping_res.is_error.unwrap_or(false) {
            return parse_tool_json(&ping_res);
        }
    }
    panic!("GodotMcpRuntime did not respond on port {runtime_port}");
}

#[tokio::test]
async fn validate_script_is_autoload_aware() {
    let workspace = TempDir::new().unwrap();
    let proj_dir = workspace.path().join("autoload_val");
    std::fs::create_dir_all(proj_dir.join("scripts")).unwrap();
    std::fs::create_dir_all(proj_dir.join("scenes")).unwrap();
    std::fs::create_dir_all(proj_dir.join("addons/fake_addon")).unwrap();

    std::fs::write(
        proj_dir.join("project.godot"),
        concat!(
            "config_version=5\n\n",
            "[application]\n\n",
            "config/name=\"AutoloadVal\"\n\n",
            "[autoload]\n\n",
            "GameState=\"*res://scripts/game_state.gd\"\n",
            "HudAuto=\"*res://scenes/hud_auto.tscn\"\n",
        ),
    )
    .unwrap();

    std::fs::write(
        proj_dir.join("scripts/game_state.gd"),
        "extends Node\nvar score: int = 0\nfunc add_score(v: int) -> int:\n\tscore += v\n\treturn score\n",
    )
    .unwrap();
    std::fs::write(
        proj_dir.join("scripts/hud_auto.gd"),
        "extends Node\nvar banner: String = \"OK\"\n",
    )
    .unwrap();
    std::fs::write(
        proj_dir.join("scenes/hud_auto.tscn"),
        concat!(
            "[gd_scene load_steps=2 format=3]\n\n",
            "[ext_resource type=\"Script\" path=\"res://scripts/hud_auto.gd\" id=\"1\"]\n\n",
            "[node name=\"HudAuto\" type=\"Node\"]\n",
            "script = ExtResource(\"1\")\n",
        ),
    )
    .unwrap();

    std::fs::write(
        proj_dir.join("scripts/valid_consumer.gd"),
        "extends Node\nfunc check() -> String:\n\tvar n: int = GameState.add_score(5)\n\treturn HudAuto.banner + str(n)\n",
    )
    .unwrap();
    std::fs::write(
        proj_dir.join("scripts/bad_type.gd"),
        "extends Node\nfunc bad_call() -> int:\n\treturn GameState.add_score(\"bad\")\n",
    )
    .unwrap();
    std::fs::write(
        proj_dir.join("scripts/bad_ident.gd"),
        "extends Node\nfunc bad_ref() -> void:\n\tprint(MissingSingleton.foo)\n",
    )
    .unwrap();
    std::fs::write(
        proj_dir.join("scripts/syntax_err.gd"),
        "extends Node\nfunc broken(\n",
    )
    .unwrap();
    std::fs::write(
        proj_dir.join("scripts/with_warning.gd"),
        "extends Node\nfunc warn_fn() -> int:\n\tvar unused_val := 42\n\treturn GameState.score\n",
    )
    .unwrap();
    std::fs::write(
        proj_dir.join("addons/fake_addon/broken_addon.gd"),
        "extends Node\nfunc oops(\n",
    )
    .unwrap();

    let (client, shutdown, server_task) = spawn_in_memory_mcp(ServerConfig::default()).await;
    let proj_str = proj_dir.display().to_string();

    // 1. Valid script referencing both script and scene autoloads
    let ok_res = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("validate_script").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "script_path": "scripts/valid_consumer.gd"
                }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(ok_res["all_valid"], json!(true), "{ok_res}");
    assert_eq!(ok_res["checked_count"], json!(1));
    assert_eq!(ok_res["results"][0]["valid"], json!(true));

    // 2. Bad static type against autoload method
    let bad_type_res = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("validate_script").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "script_path": "scripts/bad_type.gd"
                }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(bad_type_res["all_valid"], json!(false), "{bad_type_res}");
    assert_eq!(bad_type_res["failed_count"], json!(1));
    let diags = bad_type_res["results"][0]["diagnostics"].as_array().unwrap();
    assert!(!diags.is_empty(), "Expected diagnostics for bad_type.gd");
    assert!(
        diags
            .iter()
            .any(|d| d["file"] == json!("res://scripts/bad_type.gd")),
        "Expected diagnostic pointing to res://scripts/bad_type.gd: {diags:?}"
    );

    // 3. Unknown identifier & syntax error
    for broken_path in ["scripts/bad_ident.gd", "scripts/syntax_err.gd"] {
        let res = parse_tool_json(
            &client
                .call_tool(
                    CallToolRequestParams::new("validate_script").with_arguments(call_args(
                        json!({
                            "project_path": &proj_str,
                            "script_path": broken_path
                        }),
                    )),
                )
                .await
                .unwrap(),
        );
        assert_eq!(res["all_valid"], json!(false), "{broken_path}: {res}");
    }

    // 4. Script with warning remains valid and captures warning diagnostic
    let warn_res = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("validate_script").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "script_path": "scripts/with_warning.gd"
                }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(warn_res["all_valid"], json!(true), "{warn_res}");
    assert!(
        warn_res["results"][0]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["severity"] == json!("warning")),
        "Expected warning diagnostic: {warn_res}"
    );

    // 5. Full-project validation respecting include_addons=false vs include_addons=true
    for f in [
        "scripts/bad_type.gd",
        "scripts/bad_ident.gd",
        "scripts/syntax_err.gd",
    ] {
        std::fs::remove_file(proj_dir.join(f)).unwrap();
    }

    let proj_no_addons = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("validate_script").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "include_addons": false
                }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(proj_no_addons["all_valid"], json!(true), "{proj_no_addons}");
    assert_eq!(proj_no_addons["checked_count"], json!(4));

    let proj_with_addons = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("validate_script").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "include_addons": true
                }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(proj_with_addons["all_valid"], json!(false), "{proj_with_addons}");
    assert_eq!(proj_with_addons["checked_count"], json!(5));
    assert_eq!(proj_with_addons["failed_count"], json!(1));

    client.cancel().await.unwrap();
    shutdown.shutdown().await;
    let _ = server_task.await;
}

#[tokio::test]
async fn runtime_playtest_state_scoping_truncation_find_batch_and_metrics() {
    let workspace = TempDir::new().unwrap();
    let proj_dir = workspace.path().join("state_e2e_game");
    std::fs::create_dir_all(proj_dir.join("scripts")).unwrap();
    std::fs::create_dir_all(proj_dir.join("scenes")).unwrap();

    std::fs::write(
        proj_dir.join("project.godot"),
        concat!(
            "config_version=5\n\n",
            "[application]\n\n",
            "config/name=\"StateE2E\"\n",
            "run/main_scene=\"res://scenes/main.tscn\"\n\n",
            "[display]\n\n",
            "window/size/viewport_width=640\n",
            "window/size/viewport_height=360\n",
            "window/size/window_width_override=1280\n",
            "window/size/window_height_override=800\n",
            "window/stretch/mode=\"canvas_items\"\n",
            "window/stretch/aspect=\"keep\"\n",
        ),
    )
    .unwrap();

    std::fs::write(
        proj_dir.join("scripts/main.gd"),
        concat!(
            "extends Node2D\n",
            "var big_array: Array[int] = []\n",
            "var fog_bytes := PackedByteArray()\n",
            "var long_text: String = \"\"\n",
            "func _ready() -> void:\n",
            "\tfor i in range(120):\n",
            "\t\tbig_array.append(i)\n",
            "\tfog_bytes.resize(250)\n",
            "\tfog_bytes.fill(7)\n",
            "\tlong_text = \"A\".repeat(400)\n",
        ),
    )
    .unwrap();

    std::fs::write(
        proj_dir.join("scenes/main.tscn"),
        concat!(
            "[gd_scene load_steps=2 format=3]\n\n",
            "[ext_resource type=\"Script\" path=\"res://scripts/main.gd\" id=\"1\"]\n\n",
            "[node name=\"Main\" type=\"Node2D\"]\n",
            "script = ExtResource(\"1\")\n\n",
            "[node name=\"World\" type=\"Node2D\" parent=\".\"]\n\n",
            "[node name=\"Entities\" type=\"Node2D\" parent=\"World\"]\n\n",
            "[node name=\"SlimeA\" type=\"Node2D\" parent=\"World/Entities\" groups=[\"enemies\"]]\n",
            "position = Vector2(180, 120)\n\n",
            "[node name=\"HUDLayer\" type=\"CanvasLayer\" parent=\"World\"]\n\n",
            "[node name=\"HUD\" type=\"Control\" parent=\"World/HUDLayer\"]\n",
            "offset_right = 640.0\n",
            "offset_bottom = 360.0\n\n",
            "[node name=\"DebugPanel\" type=\"PanelContainer\" parent=\"World/HUDLayer/HUD\"]\n",
            "offset_left = 20.0\n",
            "offset_top = 20.0\n",
            "offset_right = 300.0\n",
            "offset_bottom = 140.0\n\n",
            "[node name=\"TitleLabel\" type=\"Label\" parent=\"World/HUDLayer/HUD/DebugPanel\" groups=[\"hud_labels\"]]\n",
            "text = \"Quest: Slay 3 Slimes\"\n\n",
            "[node name=\"AcceptBtn\" type=\"Button\" parent=\"World/HUDLayer/HUD/DebugPanel\" groups=[\"action_buttons\"]]\n",
            "text = \"Accept Quest\"\n\n",
            "[node name=\"HiddenSecret\" type=\"Label\" parent=\"World/HUDLayer/HUD/DebugPanel\"]\n",
            "visible = false\n",
            "text = \"Secret Quest\"\n",
        ),
    )
    .unwrap();

    let runtime_port = pick_free_port().await;
    let cfg = ServerConfig {
        runtime_port,
        ..Default::default()
    };
    let (client, shutdown, server_task) = spawn_in_memory_mcp(cfg).await;
    let proj_str = proj_dir.display().to_string();

    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("run_project").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "session_id": "state_e2e",
                    "headless": false
                }))),
            )
            .await
            .unwrap(),
    );

    // 1. Ping metrics
    let ping = wait_for_runtime_ping(&client, runtime_port).await;
    assert_eq!(ping["canvas_size"]["width"], json!(640.0), "{ping}");
    assert_eq!(ping["canvas_size"]["height"], json!(360.0), "{ping}");
    assert_eq!(ping["viewport_size"]["width"], json!(1280.0), "{ping}");
    assert_eq!(ping["viewport_size"]["height"], json!(720.0), "{ping}");
    assert_eq!(ping["window_size"]["width"], json!(1280.0), "{ping}");
    assert_eq!(ping["window_size"]["height"], json!(800.0), "{ping}");

    // 2. Downscaled screenshot metadata
    let shot_res = client
        .call_tool(
            CallToolRequestParams::new("runtime_playtest_screenshot")
                .with_arguments(call_args(json!({ "max_width": 320 }))),
        )
        .await
        .unwrap();
    let shot_meta = parse_tool_json(&shot_res);
    assert_eq!(shot_meta["width"], json!(320), "{shot_meta}");
    assert_eq!(shot_meta["height"], json!(180), "{shot_meta}");
    assert_eq!(shot_meta["original_width"], json!(1280), "{shot_meta}");
    assert_eq!(shot_meta["original_height"], json!(720), "{shot_meta}");
    assert_eq!(shot_meta["canvas_size"]["width"], json!(640.0), "{shot_meta}");
    assert_eq!(shot_meta["viewport_size"]["width"], json!(1280.0), "{shot_meta}");
    assert_eq!(shot_meta["window_size"]["height"], json!(800.0), "{shot_meta}");

    // 3. Default tree omits script_vars
    let default_tree = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state")
                    .with_arguments(call_args(json!({ "mode": "tree", "max_depth": 1 }))),
            )
            .await
            .unwrap(),
    );
    assert!(
        default_tree["tree"].get("script_vars").is_none(),
        "Default tree should omit script_vars: {default_tree}"
    );

    // 4. Scoped subtree with node_path
    let subtree = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({
                        "mode": "tree",
                        "node_path": "World/HUDLayer/HUD/DebugPanel",
                        "max_depth": 2
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(subtree["tree"]["name"], json!("DebugPanel"));
    assert_eq!(
        subtree["tree"]["path"],
        json!("World/HUDLayer/HUD/DebugPanel")
    );
    let sub_children = subtree["tree"]["children"].as_array().unwrap();
    assert!(sub_children.iter().any(|c| {
        c["name"] == json!("TitleLabel")
            && c["path"] == json!("World/HUDLayer/HUD/DebugPanel/TitleLabel")
    }));

    // 5. include_script_vars=true with default truncation (20 items, 256 chars)
    let vars_tree = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({
                        "mode": "tree",
                        "max_depth": 0,
                        "include_script_vars": true
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    let sv = &vars_tree["tree"]["script_vars"];
    let big_arr = sv["big_array"].as_array().unwrap();
    assert_eq!(big_arr.len(), 21);
    assert_eq!(big_arr.last().unwrap(), &json!("<array len=120>"));
    let fog_arr = sv["fog_bytes"].as_array().unwrap();
    assert_eq!(fog_arr.len(), 21);
    assert_eq!(fog_arr.last().unwrap(), &json!("<array len=250>"));
    let long_str = sv["long_text"].as_str().unwrap();
    assert!(long_str.contains("<string len=400>"), "{long_str}");

    // 6. mode="find" queries
    let find_slime = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({ "mode": "find", "name_pattern": "*Slime*" }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(find_slime["count"], json!(1));
    assert_eq!(
        find_slime["matches"][0]["path"],
        json!("World/Entities/SlimeA")
    );

    let find_quest_vis = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({ "mode": "find", "text_contains": "Quest" }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(find_quest_vis["count"], json!(2), "{find_quest_vis}");

    let find_secret_hidden = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({
                        "mode": "find",
                        "text_contains": "Secret",
                        "visible_only": false
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(find_secret_hidden["count"], json!(1));
    assert_eq!(
        find_secret_hidden["matches"][0]["name"],
        json!("HiddenSecret")
    );

    let find_btn = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({
                        "mode": "find",
                        "class_name": "Button",
                        "root_path": "World/HUDLayer"
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(find_btn["count"], json!(1));
    assert_eq!(find_btn["matches"][0]["name"], json!("AcceptBtn"));

    let find_enemy_group = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({ "mode": "find", "group": "enemies" }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(find_enemy_group["count"], json!(1));
    assert_eq!(find_enemy_group["matches"][0]["name"], json!("SlimeA"));

    // 7. Batch mode="node" with node_paths
    let batch = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({
                        "mode": "node",
                        "node_paths": [
                            "World/HUDLayer/HUD/DebugPanel/TitleLabel",
                            "World/Entities/SlimeA",
                            "DoesNotExist"
                        ]
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(batch["count"], json!(3));
    assert_eq!(batch["found_count"], json!(2));
    assert_eq!(batch["missing_count"], json!(1));
    assert_eq!(batch["nodes"][0]["found"], json!(true));
    assert_eq!(batch["nodes"][0]["text"], json!("Quest: Slay 3 Slimes"));
    assert_eq!(batch["nodes"][1]["found"], json!(true));
    assert_eq!(
        batch["nodes"][1]["global_position"],
        json!({ "type": "Vector2", "x": 180.0, "y": 120.0 })
    );
    assert_eq!(batch["nodes"][2]["found"], json!(false));

    let stop_json = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("stop_project")
                    .with_arguments(call_args(json!({ "session_id": "state_e2e" }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(stop_json["sessions"][0]["diagnostics"], json!([]));

    client.cancel().await.unwrap();
    shutdown.shutdown().await;
    let _ = server_task.await;
}

#[tokio::test]
async fn runtime_playtest_input_scaled_canvas_node2d_world_and_occlusion() {
    let workspace = TempDir::new().unwrap();
    let proj_dir = workspace.path().join("input_scaled_e2e");
    std::fs::create_dir_all(proj_dir.join("scripts")).unwrap();
    std::fs::create_dir_all(proj_dir.join("scenes")).unwrap();

    std::fs::write(
        proj_dir.join("project.godot"),
        concat!(
            "config_version=5\n\n",
            "[application]\n\n",
            "config/name=\"InputScaledE2E\"\n",
            "run/main_scene=\"res://scenes/main.tscn\"\n\n",
            "[display]\n\n",
            "window/size/viewport_width=640\n",
            "window/size/viewport_height=360\n",
            "window/size/window_width_override=1280\n",
            "window/size/window_height_override=800\n",
            "window/stretch/mode=\"canvas_items\"\n",
            "window/stretch/aspect=\"keep\"\n",
        ),
    )
    .unwrap();

    std::fs::write(
        proj_dir.join("scripts/main.gd"),
        concat!(
            "extends Node2D\n",
            "var hud_clicks: int = 0\n",
            "var area_clicks: int = 0\n",
            "var modal_clicks: int = 0\n",
            "var far_clicks: int = 0\n",
            "func _on_hud_btn_pressed() -> void:\n",
            "\thud_clicks += 1\n",
            "func _on_modal_btn_pressed() -> void:\n",
            "\tmodal_clicks += 1\n",
            "func _on_far_btn_pressed() -> void:\n",
            "\tfar_clicks += 1\n",
            "func _on_target_area_input(_vp: Node, event: InputEvent, _shape_idx: int) -> void:\n",
            "\tif event is InputEventMouseButton and (event as InputEventMouseButton).pressed and (event as InputEventMouseButton).button_index == MOUSE_BUTTON_LEFT:\n",
            "\t\tarea_clicks += 1\n",
        ),
    )
    .unwrap();

    std::fs::write(
        proj_dir.join("scenes/main.tscn"),
        concat!(
            "[gd_scene load_steps=3 format=3]\n\n",
            "[ext_resource type=\"Script\" path=\"res://scripts/main.gd\" id=\"1\"]\n\n",
            "[sub_resource type=\"RectangleShape2D\" id=\"2\"]\n",
            "size = Vector2(40, 40)\n\n",
            "[node name=\"Main\" type=\"Node2D\"]\n",
            "script = ExtResource(\"1\")\n\n",
            "[node name=\"Cam\" type=\"Camera2D\" parent=\".\"]\n",
            "position = Vector2(200, 150)\n",
            "zoom = Vector2(2, 2)\n\n",
            "[node name=\"TargetArea\" type=\"Area2D\" parent=\".\"]\n",
            "position = Vector2(240, 170)\n\n",
            "[node name=\"Shape\" type=\"CollisionShape2D\" parent=\"TargetArea\"]\n",
            "shape = SubResource(\"2\")\n\n",
            "[node name=\"HUD\" type=\"CanvasLayer\" parent=\".\"]\n\n",
            "[node name=\"HudBtn\" type=\"Button\" parent=\"HUD\"]\n",
            "offset_left = 100.0\n",
            "offset_top = 40.0\n",
            "offset_right = 220.0\n",
            "offset_bottom = 80.0\n",
            "text = \"HudBtn\"\n\n",
            "[node name=\"ModalBtn\" type=\"Button\" parent=\"HUD\"]\n",
            "offset_left = 40.0\n",
            "offset_top = 140.0\n",
            "offset_right = 160.0\n",
            "offset_bottom = 180.0\n",
            "text = \"BehindModal\"\n\n",
            "[node name=\"Scroller\" type=\"ScrollContainer\" parent=\"HUD\"]\n",
            "offset_left = 280.0\n",
            "offset_top = 40.0\n",
            "offset_right = 520.0\n",
            "offset_bottom = 160.0\n\n",
            "[node name=\"VBox\" type=\"VBoxContainer\" parent=\"HUD/Scroller\"]\n",
            "custom_minimum_size = Vector2(200, 0)\n\n",
            "[node name=\"Spacer\" type=\"ColorRect\" parent=\"HUD/Scroller/VBox\"]\n",
            "custom_minimum_size = Vector2(180, 600)\n",
            "color = Color(0.2, 0.25, 0.35, 1)\n\n",
            "[node name=\"FarBtn\" type=\"Button\" parent=\"HUD/Scroller/VBox\"]\n",
            "custom_minimum_size = Vector2(180, 40)\n",
            "text = \"FarBtn\"\n\n",
            "[node name=\"ModalBackdrop\" type=\"ColorRect\" parent=\"HUD\"]\n",
            "offset_right = 640.0\n",
            "offset_bottom = 360.0\n",
            "color = Color(0, 0, 0, 0.5)\n\n",
            "[connection signal=\"input_event\" from=\"TargetArea\" to=\".\" method=\"_on_target_area_input\"]\n",
            "[connection signal=\"pressed\" from=\"HUD/HudBtn\" to=\".\" method=\"_on_hud_btn_pressed\"]\n",
            "[connection signal=\"pressed\" from=\"HUD/ModalBtn\" to=\".\" method=\"_on_modal_btn_pressed\"]\n",
            "[connection signal=\"pressed\" from=\"HUD/Scroller/VBox/FarBtn\" to=\".\" method=\"_on_far_btn_pressed\"]\n",
        ),
    )
    .unwrap();

    let runtime_port = pick_free_port().await;
    let cfg = ServerConfig {
        runtime_port,
        ..Default::default()
    };
    let (client, shutdown, server_task) = spawn_in_memory_mcp(cfg).await;
    let proj_str = proj_dir.display().to_string();

    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("run_project").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "session_id": "input_scaled_e2e",
                    "headless": false
                }))),
            )
            .await
            .unwrap(),
    );
    wait_for_runtime_ping(&client, runtime_port).await;

    // 1. Modal occlusion check (ModalBackdrop covers everything initially)
    let occ_click = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({ "kind": "click", "node_path": "HUD/ModalBtn" }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(occ_click["occluded"], json!(true), "{occ_click}");
    assert_eq!(
        occ_click["hit_node_path"],
        json!("HUD/ModalBackdrop"),
        "{occ_click}"
    );

    // Hide ModalBackdrop so HUD/TargetArea clicks succeed cleanly
    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_mutate").with_arguments(call_args(
                    json!({
                        "operation": "set_property",
                        "node_path": "HUD/ModalBackdrop",
                        "property": "visible",
                        "value": false
                    }),
                )),
            )
            .await
            .unwrap(),
    );

    // 2. Click ModalBtn now that backdrop is hidden
    let unocc_click = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({ "kind": "click", "node_path": "HUD/ModalBtn" }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(unocc_click["occluded"], json!(false), "{unocc_click}");
    assert_eq!(
        unocc_click["hit_node_path"],
        json!("HUD/ModalBtn"),
        "{unocc_click}"
    );

    // 3. Control node_path vs canvas_coords=true consistency under scaled window + active Camera2D
    let hud_node_click = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({ "kind": "click", "node_path": "HUD/HudBtn" }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(hud_node_click["occluded"], json!(false));
    let nx = hud_node_click["viewport_position"]["x"].as_f64().unwrap();
    let ny = hud_node_click["viewport_position"]["y"].as_f64().unwrap();

    let hud_canvas_click = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({
                        "kind": "click",
                        "x": 160.0,
                        "y": 60.0,
                        "canvas_coords": true
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    let cx = hud_canvas_click["viewport_position"]["x"].as_f64().unwrap();
    let cy = hud_canvas_click["viewport_position"]["y"].as_f64().unwrap();
    assert!(
        (nx - cx).abs() < 1.0 && (ny - cy).abs() < 1.0,
        "Expected node_path ({nx}, {ny}) == canvas_coords ({cx}, {cy})"
    );
    assert_eq!(hud_canvas_click["hit_node_path"], json!("HUD/HudBtn"));

    // 4. Node2D (Area2D) click via node_path vs world_coords=true
    let area_node_click = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({ "kind": "click", "node_path": "TargetArea" }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(area_node_click["occluded"], json!(false));
    assert_eq!(
        area_node_click["world_position"],
        json!({ "x": 240.0, "y": 170.0 })
    );
    let ax = area_node_click["viewport_position"]["x"].as_f64().unwrap();
    let ay = area_node_click["viewport_position"]["y"].as_f64().unwrap();

    let world_click = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({
                        "kind": "click",
                        "x": 240.0,
                        "y": 170.0,
                        "world_coords": true
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    let wx = world_click["viewport_position"]["x"].as_f64().unwrap();
    let wy = world_click["viewport_position"]["y"].as_f64().unwrap();
    assert!(
        (ax - wx).abs() < 1.0 && (ay - wy).abs() < 1.0,
        "Expected Node2D ({ax}, {ay}) == world_coords ({wx}, {wy})"
    );

    // 5. ScrollContainer clipping check (scroll_into_view=false) and auto-scroll (default true)
    let clipped_click = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({
                        "kind": "click",
                        "node_path": "HUD/Scroller/VBox/FarBtn",
                        "scroll_into_view": false
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(clipped_click["clipped"], json!(true), "{clipped_click}");
    assert_eq!(
        clipped_click["clipped_by"],
        json!("HUD/Scroller"),
        "{clipped_click}"
    );

    let scrolled_click = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({
                        "kind": "click",
                        "node_path": "HUD/Scroller/VBox/FarBtn"
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(scrolled_click["clipped"], json!(false), "{scrolled_click}");
    assert_eq!(scrolled_click["occluded"], json!(false), "{scrolled_click}");
    assert_eq!(
        scrolled_click["scrolled_into_view"],
        json!(true),
        "{scrolled_click}"
    );
    assert_eq!(
        scrolled_click["hit_node_path"],
        json!("HUD/Scroller/VBox/FarBtn"),
        "{scrolled_click}"
    );

    // Verify exact game callback counts
    let main_state = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state")
                    .with_arguments(call_args(json!({ "mode": "node", "node_path": "." }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(main_state["script_vars"]["hud_clicks"], json!(2));
    assert_eq!(main_state["script_vars"]["modal_clicks"], json!(1));
    assert_eq!(main_state["script_vars"]["area_clicks"], json!(2));
    assert_eq!(main_state["script_vars"]["far_clicks"], json!(1));

    let stop_json = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("stop_project")
                    .with_arguments(call_args(json!({ "session_id": "input_scaled_e2e" }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(stop_json["sessions"][0]["diagnostics"], json!([]));

    client.cancel().await.unwrap();
    shutdown.shutdown().await;
    let _ = server_task.await;
}

#[tokio::test]
async fn runtime_playtest_mutate_variant_coercion_pause_step_and_sequence() {
    let workspace = TempDir::new().unwrap();
    let proj_dir = workspace.path().join("sequence_e2e");
    std::fs::create_dir_all(proj_dir.join("scripts")).unwrap();
    std::fs::create_dir_all(proj_dir.join("scenes")).unwrap();

    std::fs::write(
        proj_dir.join("project.godot"),
        concat!(
            "config_version=5\n\n",
            "[application]\n\n",
            "config/name=\"SequenceE2E\"\n",
            "run/main_scene=\"res://scenes/main.tscn\"\n\n",
            "[input]\n\n",
            "move_right={\n",
            "\"deadzone\": 0.5,\n",
            "\"events\": []\n",
            "}\n",
        ),
    )
    .unwrap();

    std::fs::write(
        proj_dir.join("scripts/main.gd"),
        concat!(
            "extends Node2D\n",
            "var vel: Vector2 = Vector2.ZERO\n",
            "var grid_pos: Vector2i = Vector2i.ZERO\n",
            "var tint: Color = Color.WHITE\n",
            "var bounds: Rect2 = Rect2()\n",
            "var target_path: NodePath = NodePath(\"\")\n",
            "var untyped_vec = Vector2.ZERO\n",
            "var ticks: int = 0\n\n",
            "func _physics_process(_delta: float) -> void:\n",
            "\tticks += 1\n",
            "\tif Input.is_action_pressed(\"move_right\"):\n",
            "\t\tposition.x += 10.0\n\n",
            "func set_combo(p: Vector2, c: Color, r: Rect2) -> Vector2:\n",
            "\tvel = p\n",
            "\ttint = c\n",
            "\tbounds = r\n",
            "\treturn vel\n",
        ),
    )
    .unwrap();

    std::fs::write(
        proj_dir.join("scenes/main.tscn"),
        concat!(
            "[gd_scene load_steps=2 format=3]\n\n",
            "[ext_resource type=\"Script\" path=\"res://scripts/main.gd\" id=\"1\"]\n\n",
            "[node name=\"Main\" type=\"Node2D\"]\n",
            "script = ExtResource(\"1\")\n\n",
            "[node name=\"Marker\" type=\"ColorRect\" parent=\".\"]\n",
            "offset_left = 40.0\n",
            "offset_top = 40.0\n",
            "offset_right = 140.0\n",
            "offset_bottom = 140.0\n",
            "color = Color(0.2, 0.7, 0.4, 1)\n",
        ),
    )
    .unwrap();

    let runtime_port = pick_free_port().await;
    let cfg = ServerConfig {
        runtime_port,
        ..Default::default()
    };
    let (client, shutdown, server_task) = spawn_in_memory_mcp(cfg).await;
    let proj_str = proj_dir.display().to_string();

    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("run_project").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "session_id": "seq_e2e",
                    "headless": false
                }))),
            )
            .await
            .unwrap(),
    );
    wait_for_runtime_ping(&client, runtime_port).await;

    // 1. Variant coercion in set_property (tagged & untagged)
    let set_tagged_vec = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_mutate").with_arguments(call_args(
                    json!({
                        "operation": "set_property",
                        "node_path": ".",
                        "property": "vel",
                        "value": { "type": "Vector2", "x": 12.0, "y": 34.0 }
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(
        set_tagged_vec["value"],
        json!({ "type": "Vector2", "x": 12.0, "y": 34.0 })
    );

    let set_untagged_vec = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_mutate").with_arguments(call_args(
                    json!({
                        "operation": "set_property",
                        "node_path": ".",
                        "property": "untyped_vec",
                        "value": { "x": 5.0, "y": 9.0 }
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(
        set_untagged_vec["value"],
        json!({ "type": "Vector2", "x": 5.0, "y": 9.0 })
    );

    let set_grid = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_mutate").with_arguments(call_args(
                    json!({
                        "operation": "set_property",
                        "node_path": ".",
                        "property": "grid_pos",
                        "value": { "x": 3, "y": 4 }
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(
        set_grid["value"],
        json!({ "type": "Vector2i", "x": 3, "y": 4 })
    );

    let set_color = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_mutate").with_arguments(call_args(
                    json!({
                        "operation": "set_property",
                        "node_path": ".",
                        "property": "tint",
                        "value": { "r": 0.25, "g": 0.5, "b": 0.75, "a": 1.0 }
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(set_color["value"]["type"], json!("Color"));
    assert_eq!(set_color["value"]["r"], json!(0.25));

    // 2. Variant coercion in call_method via get_method_list()
    let combo_res = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_mutate").with_arguments(call_args(
                    json!({
                        "operation": "call_method",
                        "node_path": ".",
                        "method": "set_combo",
                        "args": [
                            { "x": 100.0, "y": 155.0 },
                            { "r": 1.0, "g": 0.0, "b": 0.0, "a": 1.0 },
                            { "x": 1.0, "y": 2.0, "width": 30.0, "height": 40.0 }
                        ]
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(
        combo_res["return_value"],
        json!({ "type": "Vector2", "x": 100.0, "y": 155.0 })
    );

    // 3. Pause, time_scale, and step_frames determinism
    let paused = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_mutate")
                    .with_arguments(call_args(json!({ "operation": "pause" }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(paused["paused"], json!(true));

    let t0 = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({ "mode": "node", "node_path": ".", "properties": ["ticks"] }),
                )),
            )
            .await
            .unwrap(),
    )["properties"]["ticks"]
        .as_i64()
        .unwrap();

    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let t1 = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({ "mode": "node", "node_path": ".", "properties": ["ticks"] }),
                )),
            )
            .await
            .unwrap(),
    )["properties"]["ticks"]
        .as_i64()
        .unwrap();
    assert_eq!(t0, t1, "Ticks must not advance while paused");

    let ts = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_mutate").with_arguments(call_args(
                    json!({ "operation": "set_time_scale", "time_scale": 0.5 }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(ts["time_scale"], json!(0.5));
    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_mutate").with_arguments(call_args(
                    json!({ "operation": "set_time_scale", "time_scale": 1.0 }),
                )),
            )
            .await
            .unwrap(),
    );

    let step_res = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_mutate").with_arguments(call_args(
                    json!({
                        "operation": "step_frames",
                        "frames": 4,
                        "physics": true,
                        "pause_after": true
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(step_res["stepped_frames"], json!(4));
    assert_eq!(step_res["paused"], json!(true));

    let t2 = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_state").with_arguments(call_args(
                    json!({ "mode": "node", "node_path": ".", "properties": ["ticks"] }),
                )),
            )
            .await
            .unwrap(),
    )["properties"]["ticks"]
        .as_i64()
        .unwrap();
    assert_eq!(t2 - t1, 4, "step_frames(4) must advance ticks by exactly 4");

    // 4. Atomic runtime_playtest_sequence with zero timing drift + screenshot
    let seq_png = workspace.path().join("seq_shot.png");
    let seq_call = client
        .call_tool(
            CallToolRequestParams::new("runtime_playtest_sequence").with_arguments(call_args(
                json!({
                    "steps": [
                        { "type": "pause", "label": "freeze" },
                        {
                            "type": "set_property",
                            "node_path": ".",
                            "property": "position",
                            "value": { "x": 0.0, "y": 155.0 }
                        },
                        {
                            "type": "set_property",
                            "node_path": ".",
                            "property": "ticks",
                            "value": 0
                        },
                        {
                            "type": "action",
                            "action_name": "move_right",
                            "mode": "press"
                        },
                        {
                            "type": "step_frames",
                            "frames": 10,
                            "physics": true,
                            "pause_after": true
                        },
                        {
                            "type": "action",
                            "action_name": "move_right",
                            "mode": "release"
                        },
                        {
                            "type": "node",
                            "node_path": ".",
                            "label": "verify"
                        },
                        {
                            "type": "screenshot",
                            "max_width": 320,
                            "save_to_path": seq_png.display().to_string()
                        }
                    ]
                }),
            )),
        )
        .await
        .unwrap();

    let seq_json = parse_tool_json(&seq_call);
    assert_eq!(seq_json["all_ok"], json!(true), "{seq_json}");
    assert_eq!(seq_json["executed_count"], json!(8));

    let verify_data = &seq_json["results"][6]["data"];
    assert_eq!(seq_json["results"][6]["label"], json!("verify"));
    assert_eq!(verify_data["script_vars"]["ticks"], json!(10), "{verify_data}");
    assert_eq!(
        verify_data["properties"]["position"],
        json!({ "type": "Vector2", "x": 100.0, "y": 155.0 }),
        "{verify_data}"
    );
    assert_eq!(seq_json["results"][7]["data"]["image_index"], json!(0));
    assert!(seq_png.is_file());
    let disk_png = std::fs::read(&seq_png).unwrap();
    assert!(disk_png.starts_with(&[0x89, 0x50, 0x4E, 0x47]));
    assert!(seq_call.content.iter().any(|c| match c {
        ContentBlock::Image(img) => img.mime_type == "image/png",
        _ => false,
    }));

    let stop_json = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("stop_project")
                    .with_arguments(call_args(json!({ "session_id": "seq_e2e" }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(stop_json["sessions"][0]["diagnostics"], json!([]));

    client.cancel().await.unwrap();
    shutdown.shutdown().await;
    let _ = server_task.await;
}

#[tokio::test]
async fn record_scene_movie_e2e_ogv_png_and_override_cfg_cleanup() {
    let temp = TempDir::new().unwrap();
    let proj_dir = temp.path().join("movie_proj");
    std::fs::create_dir_all(proj_dir.join("scenes")).unwrap();
    write_minimal_project(&proj_dir, "MovieTest");

    // Pre-existing override.cfg to verify exact preservation after recording.
    let existing_override = "[application]\nconfig/description=\"keep-me\"\n";
    let override_path = proj_dir.join("override.cfg");
    std::fs::write(&override_path, existing_override).unwrap();

    let (client, shutdown, server_task) = spawn_in_memory_mcp(ServerConfig::default()).await;

    // Create a minimal scene and set it as main_scene.
    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("create_scene").with_arguments(call_args(json!({
                    "project_path": proj_dir.display().to_string(),
                    "scene_path": "scenes/main.tscn",
                    "root_node_type": "Node2D",
                    "root_node_name": "Main"
                }))),
            )
            .await
            .unwrap(),
    );

    // 1. Reject unsupported extension (.mp4).
    let bad_ext_res = client
        .call_tool(
            CallToolRequestParams::new("record_scene_movie").with_arguments(call_args(json!({
                "project_path": proj_dir.display().to_string(),
                "scene": "scenes/main.tscn",
                "output_path": temp.path().join("bad.mp4").display().to_string(),
                "duration_secs": 1.0
            }))),
        )
        .await
        .unwrap();
    assert!(bad_ext_res.is_error.unwrap_or(false));
    assert!(first_text(&bad_ext_res).contains("Unsupported movie file extension"));

    // 2. Reject partial resolution (width without height).
    let partial_res = client
        .call_tool(
            CallToolRequestParams::new("record_scene_movie").with_arguments(call_args(json!({
                "project_path": proj_dir.display().to_string(),
                "scene": "scenes/main.tscn",
                "output_path": temp.path().join("clip.ogv").display().to_string(),
                "width": 480
            }))),
        )
        .await
        .unwrap();
    assert!(partial_res.is_error.unwrap_or(false));
    assert!(first_text(&partial_res).contains("Both `width` and `height`"));

    // 3. Record a compact .ogv movie with custom resolution and muted audio.
    let ogv_path = temp.path().join("out").join("clip.ogv");
    let ogv_res = client
        .call_tool(
            CallToolRequestParams::new("record_scene_movie").with_arguments(call_args(json!({
                "project_path": proj_dir.display().to_string(),
                "scene": "scenes/main.tscn",
                "output_path": ogv_path.display().to_string(),
                "duration_secs": 1.0,
                "fps": 10,
                "width": 480,
                "height": 270,
                "disable_audio": true,
                "video_quality": 0.5
            }))),
        )
        .await
        .unwrap();
    let ogv_json = parse_tool_json(&ogv_res);
    assert_eq!(ogv_json["recorded"], json!(true), "{ogv_json}");
    assert_eq!(ogv_json["format"], json!("ogv"));
    assert_eq!(ogv_json["recorded_width"], json!(480), "{ogv_json}");
    assert_eq!(ogv_json["recorded_height"], json!(270), "{ogv_json}");
    assert_eq!(ogv_json["frames_rendered"], json!(10), "{ogv_json}");
    assert_eq!(ogv_json["audio_disabled"], json!(true));
    assert!(ogv_json["file_size_bytes"].as_u64().unwrap_or(0) > 0);
    assert!(ogv_path.is_file());
    // Ensure no inline image/video binary blocks were returned.
    assert_eq!(ogv_res.content.len(), 1);
    // Ensure pre-existing override.cfg was restored byte-for-byte.
    assert_eq!(
        std::fs::read_to_string(&override_path).unwrap(),
        existing_override
    );

    // 4. Record a .png sequence with disable_audio=true and verify sidecar .wav is removed.
    let png_dir = temp.path().join("png_seq");
    let png_base = png_dir.join("shot.png");
    let png_res = client
        .call_tool(
            CallToolRequestParams::new("record_scene_movie").with_arguments(call_args(json!({
                "project_path": proj_dir.display().to_string(),
                "scene": "scenes/main.tscn",
                "output_path": png_base.display().to_string(),
                "frames": 3,
                "fps": 15,
                "width": 320,
                "height": 180,
                "disable_audio": true
            }))),
        )
        .await
        .unwrap();
    let png_json = parse_tool_json(&png_res);
    assert_eq!(png_json["recorded"], json!(true), "{png_json}");
    assert_eq!(png_json["format"], json!("png_sequence"));
    assert_eq!(png_json["recorded_width"], json!(320), "{png_json}");
    assert_eq!(png_json["recorded_height"], json!(180), "{png_json}");
    assert_eq!(png_json["frame_files_count"], json!(3), "{png_json}");
    assert!(!png_dir.join("shot.wav").exists(), "Sidecar .wav should be removed when disable_audio=true");

    // 5. Remove override.cfg and verify a recording without pre-existing override.cfg cleans up after itself.
    std::fs::remove_file(&override_path).unwrap();
    let avi_path = temp.path().join("out").join("clip.avi");
    let avi_res = client
        .call_tool(
            CallToolRequestParams::new("record_scene_movie").with_arguments(call_args(json!({
                "project_path": proj_dir.display().to_string(),
                "scene": "scenes/main.tscn",
                "output_path": avi_path.display().to_string(),
                "frames": 2,
                "fps": 10,
                "width": 320,
                "height": 180,
                "disable_audio": true
            }))),
        )
        .await
        .unwrap();
    let avi_json = parse_tool_json(&avi_res);
    assert_eq!(avi_json["recorded"], json!(true), "{avi_json}");
    assert_eq!(avi_json["format"], json!("avi"));
    assert_eq!(avi_json["recorded_width"], json!(320), "{avi_json}");
    assert_eq!(avi_json["recorded_height"], json!(180), "{avi_json}");
    assert!(avi_path.is_file());
    assert!(
        !override_path.exists(),
        "Temporary override.cfg should be deleted when none existed before"
    );

    client.cancel().await.unwrap();
    shutdown.shutdown().await;
    let _ = server_task.await;
}

fn assert_metric_stats_valid(name: &str, stats: &Value) {
    let min = stats["min"]
        .as_f64()
        .unwrap_or_else(|| panic!("metric '{name}' missing numeric 'min': {stats}"));
    let avg = stats["avg"]
        .as_f64()
        .unwrap_or_else(|| panic!("metric '{name}' missing numeric 'avg': {stats}"));
    let p50 = stats["p50"]
        .as_f64()
        .unwrap_or_else(|| panic!("metric '{name}' missing numeric 'p50': {stats}"));
    let p95 = stats["p95"]
        .as_f64()
        .unwrap_or_else(|| panic!("metric '{name}' missing numeric 'p95': {stats}"));
    let p99 = stats["p99"]
        .as_f64()
        .unwrap_or_else(|| panic!("metric '{name}' missing numeric 'p99': {stats}"));
    let max = stats["max"]
        .as_f64()
        .unwrap_or_else(|| panic!("metric '{name}' missing numeric 'max': {stats}"));
    let start = stats["start"]
        .as_f64()
        .unwrap_or_else(|| panic!("metric '{name}' missing numeric 'start': {stats}"));
    let end = stats["end"]
        .as_f64()
        .unwrap_or_else(|| panic!("metric '{name}' missing numeric 'end': {stats}"));
    let delta = stats["delta"]
        .as_f64()
        .unwrap_or_else(|| panic!("metric '{name}' missing numeric 'delta': {stats}"));

    assert!(
        min <= avg && avg <= max,
        "metric '{name}': expected min({min}) <= avg({avg}) <= max({max})"
    );
    assert!(
        min <= p50 && p50 <= p95 && p95 <= p99 && p99 <= max,
        "metric '{name}': expected min({min}) <= p50({p50}) <= p95({p95}) <= p99({p99}) <= max({max})"
    );
    assert!(
        ((end - start) - delta).abs() < 0.01,
        "metric '{name}': expected delta({delta}) ~= end({end}) - start({start})"
    );
}

#[tokio::test]
async fn runtime_playtest_profile_live_bridge_e2e() {
    let proj_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("godot_live_bridge_test");
    assert!(
        proj_dir.join("project.godot").is_file(),
        "Expected godot_live_bridge_test fixture at {}",
        proj_dir.display()
    );
    let proj_str = proj_dir.display().to_string();

    let runtime_port = pick_free_port().await;
    let cfg = ServerConfig {
        runtime_port,
        ..Default::default()
    };
    let (client, shutdown, server_task) = spawn_in_memory_mcp(cfg).await;

    // 0. Error handling when bridge is not running
    let not_running = client
        .call_tool(
            CallToolRequestParams::new("runtime_playtest_profile")
                .with_arguments(call_args(json!({ "action": "status" }))),
        )
        .await
        .unwrap();
    assert!(
        not_running.is_error.unwrap_or(false),
        "Expected error when runtime bridge is not running"
    );

    // 1. Startup profiling via run_project(profile_on_start=true, profile_duration_ms=400, profile_measure_gpu=true)
    let run_json = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("run_project").with_arguments(call_args(json!({
                    "project_path": &proj_str,
                    "session_id": "profile_live_e2e",
                    "headless": false,
                    "profile_on_start": true,
                    "profile_duration_ms": 400,
                    "profile_measure_gpu": true
                }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(run_json["profile_on_start"], json!(true));
    wait_for_runtime_ping(&client, runtime_port).await;

    // Wait for boot profile to auto-complete (400ms window)
    let mut boot_ready = false;
    for _ in 0..40 {
        let status = parse_tool_json(
            &client
                .call_tool(
                    CallToolRequestParams::new("runtime_playtest_profile")
                        .with_arguments(call_args(json!({ "action": "status" }))),
                )
                .await
                .unwrap(),
        );
        if status["completed_report_ready"] == json!(true) {
            assert_eq!(status["active"], json!(false));
            assert_eq!(status["measure_gpu_active"], json!(false));
            boot_ready = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(boot_ready, "Boot profile did not auto-complete within 4s");

    let boot_report = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_profile")
                    .with_arguments(call_args(json!({ "action": "stop" }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(boot_report["started_on_boot"], json!(true), "{boot_report}");
    assert_eq!(boot_report["measure_gpu"], json!(true), "{boot_report}");
    assert_eq!(
        boot_report["measure_gpu_active"],
        json!(false),
        "{boot_report}"
    );
    assert!(
        boot_report["frames_sampled"].as_u64().unwrap_or(0) > 0,
        "Expected frames_sampled > 0: {boot_report}"
    );
    let boot_metrics = boot_report["metrics"].as_object().unwrap();
    assert!(boot_metrics.contains_key("frame_time_ms"));
    assert!(boot_metrics.contains_key("render_cpu_ms"));
    assert!(boot_metrics.contains_key("render_gpu_ms"));
    for (k, v) in boot_metrics {
        assert_metric_stats_valid(k, v);
    }

    // 2. Immediate blocking capture with warmup, spike threshold, and save_to_path
    let tmp = TempDir::new().unwrap();
    let export_path = tmp.path().join("captures").join("live_profile.json");
    let capture_report = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_profile").with_arguments(call_args(
                    json!({
                        "action": "capture",
                        "duration_ms": 400,
                        "warmup_frames": 2,
                        "measure_gpu": false,
                        "spike_threshold_ms": 0.001,
                        "max_spikes": 3,
                        "include_samples": false,
                        "save_to_path": export_path.display().to_string()
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    let cap_frames = capture_report["frames_sampled"].as_u64().unwrap_or(0);
    assert!(cap_frames > 0, "Expected frames_sampled > 0: {capture_report}");
    assert!(
        capture_report["warmup_frames_skipped"].as_u64().unwrap_or(0) >= 2,
        "{capture_report}"
    );
    assert_eq!(capture_report["measure_gpu"], json!(false));
    assert_eq!(capture_report["measure_gpu_active"], json!(false));
    assert_eq!(
        capture_report["spike_count"].as_u64().unwrap_or(0),
        cap_frames,
        "With 0.001ms threshold, all sampled frames should be flagged as spikes"
    );
    let worst = capture_report["worst_frames"].as_array().unwrap();
    assert!(!worst.is_empty() && worst.len() <= 3);
    for w in worst {
        assert_eq!(w["is_spike"], json!(true));
    }
    for pair in worst.windows(2) {
        assert!(
            pair[0]["frame_time_ms"].as_f64().unwrap() >= pair[1]["frame_time_ms"].as_f64().unwrap(),
            "worst_frames must be sorted descending by frame_time_ms"
        );
    }

    let cap_metrics = capture_report["metrics"].as_object().unwrap();
    for required in [
        "frame_time_ms",
        "fps",
        "process_time_ms",
        "physics_process_time_ms",
        "navigation_process_time_ms",
        "physics_ticks_per_frame",
        "draw_calls",
        "render_objects",
        "primitives",
        "memory_static_bytes",
        "video_mem_bytes",
        "texture_mem_bytes",
        "buffer_mem_bytes",
        "objects",
        "nodes",
        "orphan_nodes",
        "physics_2d_active_objects",
        "physics_2d_collision_pairs",
        "physics_2d_island_count",
    ] {
        assert!(
            cap_metrics.contains_key(required),
            "Missing metric '{required}' in {cap_metrics:?}"
        );
    }
    assert!(
        !cap_metrics.contains_key("render_cpu_ms") && !cap_metrics.contains_key("render_gpu_ms"),
        "render_cpu_ms/render_gpu_ms should be omitted when measure_gpu=false"
    );
    assert!(
        !cap_metrics.contains_key("physics_3d_active_objects"),
        "3D physics metrics should not clutter a pure 2D scene"
    );
    for (k, v) in cap_metrics {
        assert_metric_stats_valid(k, v);
    }
    assert!(
        capture_report.get("samples").is_none(),
        "samples must be omitted from MCP response when include_samples=false"
    );
    assert!(export_path.is_file());
    let disk_json: Value =
        serde_json::from_str(&std::fs::read_to_string(&export_path).unwrap()).unwrap();
    assert_eq!(
        disk_json["samples"].as_array().unwrap().len() as u64,
        cap_frames
    );

    // 3. Async start / status / parallel gameplay input / stop + measure_gpu toggle check
    let started = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_profile").with_arguments(call_args(
                    json!({
                        "action": "start",
                        "measure_gpu": true,
                        "spike_threshold_ms": 50.0
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(started["started"], json!(true));
    assert_eq!(started["active"], json!(true));
    assert_eq!(started["measure_gpu"], json!(true));
    assert_eq!(started["measure_gpu_active"], json!(true));

    // Starting a second capture while active must return a clean error
    let dup_start = client
        .call_tool(
            CallToolRequestParams::new("runtime_playtest_profile")
                .with_arguments(call_args(json!({ "action": "start" }))),
        )
        .await
        .unwrap();
    assert!(
        dup_start.is_error.unwrap_or(false),
        "Expected error when starting a capture while one is already active"
    );

    let mid_status = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_profile")
                    .with_arguments(call_args(json!({ "action": "status" }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(mid_status["active"], json!(true));
    assert_eq!(mid_status["measure_gpu_active"], json!(true));

    // Drive live game input while profiling is active in background
    parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_input").with_arguments(call_args(
                    json!({
                        "kind": "click",
                        "node_path": "UI/StartButton"
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;

    let stopped = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_profile").with_arguments(call_args(
                    json!({
                        "action": "stop",
                        "include_samples": true
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    let stop_frames = stopped["frames_sampled"].as_u64().unwrap_or(0);
    assert!(stop_frames > 0, "{stopped}");
    assert_eq!(stopped["measure_gpu"], json!(true));
    assert_eq!(stopped["measure_gpu_active"], json!(false));
    assert!(stopped["metrics"]["render_cpu_ms"].is_object());
    assert!(stopped["metrics"]["render_gpu_ms"].is_object());
    assert_eq!(
        stopped["samples"].as_array().unwrap().len() as u64,
        stop_frames
    );
    for (k, v) in stopped["metrics"].as_object().unwrap() {
        assert_metric_stats_valid(k, v);
    }

    // Verify clean state after stop (no leaked measure_gpu, no active session)
    let idle_status = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_profile")
                    .with_arguments(call_args(json!({ "action": "status" }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(idle_status["active"], json!(false));
    assert_eq!(idle_status["phase"], json!("idle"));
    assert_eq!(idle_status["measure_gpu_active"], json!(false));
    assert_eq!(idle_status["completed_report_ready"], json!(false));

    // Stopping again when idle must error cleanly
    let dup_stop = client
        .call_tool(
            CallToolRequestParams::new("runtime_playtest_profile")
                .with_arguments(call_args(json!({ "action": "stop" }))),
        )
        .await
        .unwrap();
    assert!(dup_stop.is_error.unwrap_or(false));

    // 4. Frame-counted capture without measure_gpu
    let frame_cap = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("runtime_playtest_profile").with_arguments(call_args(
                    json!({
                        "action": "capture",
                        "frames": 6,
                        "measure_gpu": false
                    }),
                )),
            )
            .await
            .unwrap(),
    );
    assert_eq!(frame_cap["frames_sampled"], json!(6));
    assert_eq!(frame_cap["measure_gpu"], json!(false));
    assert_eq!(frame_cap["measure_gpu_active"], json!(false));
    assert!(frame_cap["metrics"].get("render_gpu_ms").is_none());

    let stop_json = parse_tool_json(
        &client
            .call_tool(
                CallToolRequestParams::new("stop_project")
                    .with_arguments(call_args(json!({ "session_id": "profile_live_e2e" }))),
            )
            .await
            .unwrap(),
    );
    assert_eq!(
        stop_json["sessions"][0]["diagnostics"],
        json!([]),
        "Expected zero Godot runtime errors/warnings during profiling"
    );

    client.cancel().await.unwrap();
    shutdown.shutdown().await;
    let _ = server_task.await;
}
