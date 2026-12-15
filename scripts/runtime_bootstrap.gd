extends SceneTree


func _initialize() -> void:
	var bridge_path := OS.get_environment("GODOT_MCP_RUNTIME_SCRIPT").strip_edges()
	if not bridge_path.is_empty() and root.get_node_or_null("GodotMcpRuntime") == null:
		var source := FileAccess.get_file_as_string(bridge_path)
		if source.is_empty():
			printerr("[godot_mcp_bootstrap] Failed to read runtime bridge script: " + bridge_path)
		else:
			var scr := GDScript.new()
			scr.source_code = source
			var err := scr.reload()
			if err != OK:
				printerr("[godot_mcp_bootstrap] Failed to compile runtime bridge script (error %d)" % err)
			else:
				var node = scr.new()
				if node is Node:
					node.name = "GodotMcpRuntime"
					root.add_child(node)
				else:
					printerr("[godot_mcp_bootstrap] Runtime bridge script did not instantiate a Node")

	var target_scene := OS.get_environment("GODOT_MCP_TARGET_SCENE").strip_edges()
	if target_scene.is_empty():
		target_scene = str(ProjectSettings.get_setting("application/run/main_scene", "")).strip_edges()

	if target_scene.is_empty():
		printerr("[godot_mcp_bootstrap] No target scene specified and application/run/main_scene is not configured in project.godot")
		quit(1)
		return

	call_deferred("_start_target_scene", target_scene)


func _start_target_scene(scene_path: String) -> void:
	var err := change_scene_to_file(scene_path)
	if err != OK:
		printerr("[godot_mcp_bootstrap] Failed to load scene '%s' (error %d)" % [scene_path, err])
		quit(1)
