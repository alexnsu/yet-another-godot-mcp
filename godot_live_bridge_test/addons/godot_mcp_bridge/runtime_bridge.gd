extends Node

const DEFAULT_PORT := 6506
const BIND_HOST := "127.0.0.1"
const CHUNK_SIZE := 16384
const SEND_TIMEOUT_MSEC := 10000

var _server: TCPServer = null
var _port: int = DEFAULT_PORT
var _clients: Array[StreamPeerTCP] = []
var _buffers: Dictionary = {}
var _busy_clients: Dictionary = {}
var _last_mouse_pos: Vector2 = Vector2.ZERO
var _has_mouse_pos: bool = false
var _pressed_mouse_mask: int = 0


func _ready() -> void:
	if Engine.is_editor_hint():
		return
	if not OS.is_debug_build() and OS.get_environment("GODOT_MCP_RUNTIME_ENABLE") != "1":
		return

	process_mode = Node.PROCESS_MODE_ALWAYS

	var env_port := OS.get_environment("GODOT_MCP_RUNTIME_PORT").strip_edges()
	if env_port.is_valid_int():
		_port = clampi(env_port.to_int(), 1024, 65535)

	_server = TCPServer.new()
	var err := _server.listen(_port, BIND_HOST)
	if err != OK:
		push_warning("[godot_mcp_runtime] Failed to listen on %s:%d (error %d)" % [BIND_HOST, _port, err])
		_server = null
		return
	print("[godot_mcp_runtime] Playtest bridge listening on %s:%d" % [BIND_HOST, _port])


func _exit_tree() -> void:
	for client in _clients:
		client.disconnect_from_host()
	_clients.clear()
	_buffers.clear()
	_busy_clients.clear()
	if _server != null:
		_server.stop()
		_server = null


func _process(_delta: float) -> void:
	if _server == null:
		return

	while _server.is_connection_available():
		var peer := _server.take_connection()
		if peer != null:
			peer.set_no_delay(true)
			_clients.append(peer)
			_buffers[peer] = ""
			_busy_clients[peer] = false

	var still_active: Array[StreamPeerTCP] = []
	for client in _clients:
		client.poll()
		var status := client.get_status()
		if status == StreamPeerTCP.STATUS_ERROR or status == StreamPeerTCP.STATUS_NONE:
			_buffers.erase(client)
			_busy_clients.erase(client)
			continue

		var available := client.get_available_bytes()
		if available > 0:
			var chunk := client.get_utf8_string(available)
			_buffers[client] = str(_buffers.get(client, "")) + chunk

		if not bool(_busy_clients.get(client, false)):
			var buf := str(_buffers.get(client, ""))
			if buf.contains("\n"):
				var nl := buf.find("\n")
				var line := buf.substr(0, nl).strip_edges()
				_buffers[client] = buf.substr(nl + 1)
				if not line.is_empty():
					_process_request_async(client, line)

		still_active.append(client)

	_clients = still_active


func _process_request_async(client: StreamPeerTCP, line: String) -> void:
	_busy_clients[client] = true
	var response := await _handle_request_line(line)
	var payload := (JSON.stringify(response) + "\n").to_utf8_buffer()
	await _send_all_async(client, payload)
	if _busy_clients.has(client):
		_busy_clients[client] = false


func _send_all_async(client: StreamPeerTCP, data: PackedByteArray) -> bool:
	var offset := 0
	var total := data.size()
	var deadline := Time.get_ticks_msec() + SEND_TIMEOUT_MSEC

	while offset < total:
		if not is_inside_tree():
			return false
		client.poll()
		var status := client.get_status()
		if status != StreamPeerTCP.STATUS_CONNECTED:
			return false

		var end_idx := mini(offset + CHUNK_SIZE, total)
		var slice := data.slice(offset, end_idx)
		var res := client.put_partial_data(slice)
		var err := int(res[0])
		var sent := int(res[1])

		if err == OK and sent > 0:
			offset += sent
			deadline = Time.get_ticks_msec() + SEND_TIMEOUT_MSEC
		elif err == OK or err == ERR_BUSY:
			if Time.get_ticks_msec() >= deadline:
				push_warning("[godot_mcp_runtime] Timed out sending TCP payload (%d/%d bytes)" % [offset, total])
				return false
			await get_tree().process_frame
		else:
			push_warning("[godot_mcp_runtime] TCP send failed with error %d" % err)
			return false

	return true


func _handle_request_line(line: String) -> Dictionary:
	var json := JSON.new()
	if json.parse(line) != OK:
		return {"ok": false, "error": "Invalid JSON request: " + json.get_error_message()}

	var req = json.get_data()
	if not (req is Dictionary):
		return {"ok": false, "error": "Request must be a JSON object"}

	var req_id = req.get("id", null)
	var command := str(req.get("command", "")).strip_edges()
	var params: Dictionary = req.get("params", {}) if req.get("params", {}) is Dictionary else {}
	var result := await _dispatch(command, params)
	if req_id != null:
		result["id"] = req_id
	return result


func _dispatch(command: String, params: Dictionary) -> Dictionary:
	match command:
		"ping":
			return _cmd_ping()
		"get_scene_tree":
			return _cmd_get_scene_tree(params)
		"get_node_properties":
			return _cmd_get_node_properties(params)
		"set_node_property":
			return _cmd_set_node_property(params)
		"call_method":
			return _cmd_call_method(params)
		"input_action":
			return await _cmd_input_action(params)
		"input_key":
			return await _cmd_input_key(params)
		"click":
			return await _cmd_click(params)
		"mouse_move":
			return await _cmd_mouse_move(params)
		"drag":
			return await _cmd_drag(params)
		"scroll":
			return await _cmd_scroll(params)
		"wait":
			return await _cmd_wait(params)
		"capture_screenshot":
			return await _cmd_capture_screenshot(params)
		"change_scene":
			return await _cmd_change_scene(params)
		"reload_scene":
			return await _cmd_reload_scene()
		_:
			return {"ok": false, "error": "Unknown runtime playtest command '%s'" % command}


func _cmd_ping() -> Dictionary:
	var scene := get_tree().current_scene
	var vp := get_viewport()
	var vp_size := vp.get_visible_rect().size if vp != null else Vector2.ZERO
	var cur_path: Variant = null
	var cur_name: Variant = null
	if scene != null:
		cur_path = scene.scene_file_path
		cur_name = str(scene.name)
	return {
		"ok": true,
		"data": {
			"bridge_version": "0.2.0",
			"port": _port,
			"engine_version": Engine.get_version_info(),
			"current_scene_path": cur_path,
			"current_scene_name": cur_name,
			"fps": Engine.get_frames_per_second(),
			"process_frames": Engine.get_process_frames(),
			"physics_frames": Engine.get_physics_frames(),
			"paused": get_tree().paused,
			"viewport_size": {"width": vp_size.x, "height": vp_size.y},
		},
	}


func _resolve_runtime_node(raw_path: String) -> Node:
	var p := raw_path.strip_edges()
	var tree := get_tree()
	if p == "/root":
		return tree.root
	if p.begins_with("/root/"):
		return tree.root.get_node_or_null(NodePath(p))

	var scene_root := tree.current_scene
	if scene_root == null:
		return null

	if p.is_empty() or p == "." or p == "root" or p == String(scene_root.name):
		return scene_root
	if p.begins_with("root/"):
		p = p.substr(5)
	elif p.begins_with("./"):
		p = p.substr(2)
	elif p.begins_with(String(scene_root.name) + "/"):
		p = p.substr(String(scene_root.name).length() + 1)

	if p.is_empty() or p == ".":
		return scene_root

	return scene_root.get_node_or_null(NodePath(p))


func _relative_path(base: Node, node: Node) -> String:
	if node == base:
		return "."
	if base.is_ancestor_of(node):
		return str(base.get_path_to(node))
	return str(node.get_path())


func _serialize_variant(val: Variant) -> Variant:
	if val == null:
		return null
	if val is bool or val is int or val is float or val is String:
		return val
	if val is StringName or val is NodePath:
		return str(val)
	if val is Vector2:
		return {"type": "Vector2", "x": val.x, "y": val.y}
	if val is Vector2i:
		return {"type": "Vector2i", "x": val.x, "y": val.y}
	if val is Vector3:
		return {"type": "Vector3", "x": val.x, "y": val.y, "z": val.z}
	if val is Vector3i:
		return {"type": "Vector3i", "x": val.x, "y": val.y, "z": val.z}
	if val is Vector4:
		return {"type": "Vector4", "x": val.x, "y": val.y, "z": val.z, "w": val.w}
	if val is Color:
		return {"type": "Color", "r": val.r, "g": val.g, "b": val.b, "a": val.a, "html": "#" + val.to_html()}
	if val is Rect2:
		return {"type": "Rect2", "x": val.position.x, "y": val.position.y, "width": val.size.x, "height": val.size.y}
	if val is Rect2i:
		return {"type": "Rect2i", "x": val.position.x, "y": val.position.y, "width": val.size.x, "height": val.size.y}
	if val is Resource:
		var r: Resource = val
		if not r.resource_path.is_empty():
			return r.resource_path
		return {"type": "Resource", "class": r.get_class()}
	if val is Node:
		return str((val as Node).get_path())
	if val is Array or val is PackedStringArray:
		var out: Array = []
		for item in val:
			out.append(_serialize_variant(item))
		return out
	if val is Dictionary:
		var out_dict := {}
		for k in val.keys():
			out_dict[str(k)] = _serialize_variant(val[k])
		return out_dict
	return str(val)


func _parse_variant_value(raw_val: Variant, expected_type: int) -> Variant:
	if raw_val == null:
		return null
	if raw_val is Dictionary:
		var d: Dictionary = raw_val
		var t := str(d.get("type", ""))
		match t:
			"Vector2":
				return Vector2(float(d.get("x", 0.0)), float(d.get("y", 0.0)))
			"Vector2i":
				return Vector2i(int(d.get("x", 0)), int(d.get("y", 0)))
			"Vector3":
				return Vector3(float(d.get("x", 0.0)), float(d.get("y", 0.0)), float(d.get("z", 0.0)))
			"Vector3i":
				return Vector3i(int(d.get("x", 0)), int(d.get("y", 0)), int(d.get("z", 0)))
			"Color":
				if d.has("hex") or d.has("html"):
					return Color.html(str(d.get("hex", d.get("html", "#ffffff"))))
				return Color(float(d.get("r", 1.0)), float(d.get("g", 1.0)), float(d.get("b", 1.0)), float(d.get("a", 1.0)))
			"Rect2":
				return Rect2(float(d.get("x", 0.0)), float(d.get("y", 0.0)), float(d.get("width", d.get("w", 0.0))), float(d.get("height", d.get("h", 0.0))))
			"NodePath":
				return NodePath(str(d.get("path", "")))
		if expected_type == TYPE_VECTOR2 and d.has("x") and d.has("y"):
			return Vector2(float(d["x"]), float(d["y"]))
		if expected_type == TYPE_VECTOR3 and d.has("x") and d.has("y") and d.has("z"):
			return Vector3(float(d["x"]), float(d["y"]), float(d["z"]))
		return d

	if raw_val is Array:
		var arr: Array = raw_val
		if expected_type == TYPE_VECTOR2 and arr.size() >= 2:
			return Vector2(float(arr[0]), float(arr[1]))
		if expected_type == TYPE_VECTOR3 and arr.size() >= 3:
			return Vector3(float(arr[0]), float(arr[1]), float(arr[2]))
		return arr

	if raw_val is float or raw_val is int:
		if expected_type == TYPE_INT:
			return int(raw_val)
		if expected_type == TYPE_FLOAT:
			return float(raw_val)
		return raw_val

	if raw_val is String:
		var s: String = raw_val
		if expected_type == TYPE_NODE_PATH:
			return NodePath(s)
		if expected_type == TYPE_STRING_NAME:
			return StringName(s)
		if expected_type == TYPE_COLOR:
			return Color.html(s)
		return s

	return raw_val


func _extract_node_summary(base: Node, node: Node) -> Dictionary:
	var groups: Array = []
	for g in node.get_groups():
		var gs := str(g)
		if not gs.begins_with("_"):
			groups.append(gs)

	var summary := {
		"name": str(node.name),
		"path": _relative_path(base, node),
		"type": node.get_class(),
	}
	if not groups.is_empty():
		summary["groups"] = groups
	if node is CanvasItem:
		summary["visible"] = (node as CanvasItem).visible
		summary["visible_in_tree"] = (node as CanvasItem).is_visible_in_tree()
	elif node is Node3D:
		summary["visible"] = (node as Node3D).visible
		summary["visible_in_tree"] = (node as Node3D).is_visible_in_tree()
	if node is Node2D:
		summary["global_position"] = _serialize_variant((node as Node2D).global_position)
	elif node is Node3D:
		summary["global_position"] = _serialize_variant((node as Node3D).global_position)
	elif node is Control:
		summary["global_rect"] = _serialize_variant((node as Control).get_global_rect())

	if "text" in node:
		summary["text"] = str(node.get("text"))

	var script_vars := {}
	for prop in node.get_property_list():
		var usage := int(prop.get("usage", 0))
		if (usage & PROPERTY_USAGE_SCRIPT_VARIABLE) != 0:
			var pname := str(prop.get("name", ""))
			if not pname.is_empty() and not pname.begins_with("_"):
				script_vars[pname] = _serialize_variant(node.get(pname))
	if not script_vars.is_empty():
		summary["script_vars"] = script_vars

	return summary


func _serialize_tree(base: Node, node: Node, depth: int, max_depth: int) -> Dictionary:
	var entry := _extract_node_summary(base, node)
	var children_arr: Array = []
	if max_depth < 0 or depth < max_depth:
		for child in node.get_children():
			children_arr.append(_serialize_tree(base, child, depth + 1, max_depth))
	entry["children"] = children_arr
	return entry


func _cmd_get_scene_tree(params: Dictionary) -> Dictionary:
	var include_root := bool(params.get("include_root", false))
	var max_depth := int(params.get("max_depth", 8))
	var start_node: Node = get_tree().root if include_root else get_tree().current_scene
	if start_node == null:
		return {"ok": false, "error": "No current_scene is loaded"}

	var cur_path: Variant = null
	if get_tree().current_scene != null:
		cur_path = get_tree().current_scene.scene_file_path

	return {
		"ok": true,
		"data": {
			"current_scene_path": cur_path,
			"tree": _serialize_tree(start_node, start_node, 0, max_depth),
		},
	}


func _cmd_get_node_properties(params: Dictionary) -> Dictionary:
	var node_path := str(params.get("node_path", "."))
	var node := _resolve_runtime_node(node_path)
	if node == null:
		return {"ok": false, "error": "Runtime node not found at path '%s'" % node_path}

	var requested: Array = params.get("properties", []) if params.get("properties", []) is Array else []
	var props := {}
	if requested.is_empty():
		var base := get_tree().current_scene if get_tree().current_scene != null else get_tree().root
		var summary := _extract_node_summary(base, node)
		for k in ["position", "rotation", "scale", "velocity", "disabled", "monitoring", "value"]:
			if k in node:
				props[k] = _serialize_variant(node.get(k))
		summary["properties"] = props
		return {"ok": true, "data": summary}

	for raw_name in requested:
		var pname := str(raw_name)
		props[pname] = _serialize_variant(node.get(pname))

	return {
		"ok": true,
		"data": {
			"node_path": node_path,
			"type": node.get_class(),
			"properties": props,
		},
	}


func _cmd_set_node_property(params: Dictionary) -> Dictionary:
	var node_path := str(params.get("node_path", "."))
	var property := str(params.get("property", "")).strip_edges()
	if property.is_empty():
		return {"ok": false, "error": "params.property is required"}
	if not params.has("value"):
		return {"ok": false, "error": "params.value is required"}

	var node := _resolve_runtime_node(node_path)
	if node == null:
		return {"ok": false, "error": "Runtime node not found at path '%s'" % node_path}

	var expected: int = TYPE_NIL
	for p in node.get_property_list():
		if str(p.get("name", "")) == property:
			expected = int(p.get("type", TYPE_NIL))
			break

	var parsed = _parse_variant_value(params["value"], expected)
	node.set(property, parsed)

	return {
		"ok": true,
		"data": {
			"node_path": node_path,
			"property": property,
			"value": _serialize_variant(node.get(property)),
		},
	}


func _cmd_call_method(params: Dictionary) -> Dictionary:
	var node_path := str(params.get("node_path", "."))
	var method := str(params.get("method", "")).strip_edges()
	if method.is_empty():
		return {"ok": false, "error": "params.method is required"}

	var node := _resolve_runtime_node(node_path)
	if node == null:
		return {"ok": false, "error": "Runtime node not found at path '%s'" % node_path}
	if not node.has_method(method):
		return {"ok": false, "error": "Node '%s' (%s) does not have method '%s'" % [node_path, node.get_class(), method]}

	var raw_args: Array = params.get("args", []) if params.get("args", []) is Array else []
	var parsed_args: Array = []
	for a in raw_args:
		parsed_args.append(_parse_variant_value(a, TYPE_NIL))

	var ret = node.callv(method, parsed_args)
	return {
		"ok": true,
		"data": {
			"node_path": node_path,
			"method": method,
			"return_value": _serialize_variant(ret),
		},
	}


func _wait_physics_duration(frames: int, duration_ms: int) -> void:
	if frames > 0:
		for _i in range(frames):
			if not is_inside_tree():
				return
			await get_tree().physics_frame
		return

	if duration_ms > 0:
		var end_ms := Time.get_ticks_msec() + duration_ms
		while is_inside_tree() and Time.get_ticks_msec() < end_ms:
			await get_tree().physics_frame


func _cmd_input_action(params: Dictionary) -> Dictionary:
	var action_name := str(params.get("action_name", "")).strip_edges()
	if action_name.is_empty():
		return {"ok": false, "error": "params.action_name is required"}
	if not InputMap.has_action(action_name):
		return {"ok": false, "error": "Unknown InputMap action '%s'" % action_name}

	var mode := str(params.get("mode", "tap")).to_lower()
	var strength := clampf(float(params.get("strength", 1.0)), 0.0, 1.0)
	var default_ms := 120 if mode == "tap" else 0
	var duration_ms := int(params.get("duration_ms", default_ms))
	var frames := int(params.get("frames", 0))

	if mode == "release":
		var rel_ev := InputEventAction.new()
		rel_ev.action = StringName(action_name)
		rel_ev.pressed = false
		rel_ev.strength = 0.0
		Input.parse_input_event(rel_ev)
		await get_tree().physics_frame
		return {"ok": true, "data": {"action_name": action_name, "mode": "release"}}

	var press_ev := InputEventAction.new()
	press_ev.action = StringName(action_name)
	press_ev.pressed = true
	press_ev.strength = strength
	Input.parse_input_event(press_ev)

	if mode == "press":
		await get_tree().physics_frame
		return {"ok": true, "data": {"action_name": action_name, "mode": "press", "strength": strength}}

	await _wait_physics_duration(frames, maxi(duration_ms, 16))

	var up_ev := InputEventAction.new()
	up_ev.action = StringName(action_name)
	up_ev.pressed = false
	up_ev.strength = 0.0
	Input.parse_input_event(up_ev)
	await get_tree().physics_frame

	return {
		"ok": true,
		"data": {
			"action_name": action_name,
			"mode": "tap",
			"duration_ms": duration_ms,
			"frames": frames,
		},
	}


func _build_key_event(key_spec: String, pressed: bool) -> Dictionary:
	var tokens := key_spec.strip_edges().split("+", false)
	if tokens.is_empty():
		return {"ok": false, "error": "Empty key specification"}

	var ev := InputEventKey.new()
	ev.pressed = pressed
	for i in range(tokens.size() - 1):
		match tokens[i].to_lower():
			"shift":
				ev.shift_pressed = true
			"ctrl", "control":
				ev.ctrl_pressed = true
			"alt":
				ev.alt_pressed = true
			"meta", "cmd", "super":
				ev.meta_pressed = true
			_:
				return {"ok": false, "error": "Unknown key modifier '%s'" % tokens[i]}

	var key_name := tokens[tokens.size() - 1]
	var kc := OS.find_keycode_from_string(key_name)
	if kc == KEY_NONE:
		return {"ok": false, "error": "Unknown Godot key name '%s'" % key_name}
	ev.keycode = kc
	ev.physical_keycode = kc
	return {"ok": true, "event": ev}


func _cmd_input_key(params: Dictionary) -> Dictionary:
	var key_spec := str(params.get("key", "")).strip_edges()
	if key_spec.is_empty():
		return {"ok": false, "error": "params.key is required"}

	var mode := str(params.get("mode", "tap")).to_lower()
	var duration_ms := int(params.get("duration_ms", 100 if mode == "tap" else 0))
	var frames := int(params.get("frames", 0))

	if mode == "release":
		var built_rel := _build_key_event(key_spec, false)
		if not built_rel["ok"]:
			return built_rel
		Input.parse_input_event(built_rel["event"])
		await get_tree().physics_frame
		return {"ok": true, "data": {"key": key_spec, "mode": "release"}}

	var built_press := _build_key_event(key_spec, true)
	if not built_press["ok"]:
		return built_press
	Input.parse_input_event(built_press["event"])

	if mode == "press":
		await get_tree().physics_frame
		return {"ok": true, "data": {"key": key_spec, "mode": "press"}}

	await _wait_physics_duration(frames, maxi(duration_ms, 16))

	var built_up := _build_key_event(key_spec, false)
	if not built_up["ok"]:
		return built_up
	Input.parse_input_event(built_up["event"])
	await get_tree().physics_frame

	return {"ok": true, "data": {"key": key_spec, "mode": "tap", "duration_ms": duration_ms}}


func _mouse_button_from_str(name_str: String) -> MouseButton:
	match name_str.to_lower():
		"right":
			return MOUSE_BUTTON_RIGHT
		"middle":
			return MOUSE_BUTTON_MIDDLE
		_:
			return MOUSE_BUTTON_LEFT


func _mouse_button_mask(button: MouseButton) -> int:
	match button:
		MOUSE_BUTTON_LEFT:
			return int(MOUSE_BUTTON_MASK_LEFT)
		MOUSE_BUTTON_RIGHT:
			return int(MOUSE_BUTTON_MASK_RIGHT)
		MOUSE_BUTTON_MIDDLE:
			return int(MOUSE_BUTTON_MASK_MIDDLE)
		_:
			return 0


func _resolve_target_point(
	vp: Viewport,
	node_path: String,
	has_xy: bool,
	x: float,
	y: float,
	use_canvas: bool,
	allow_fallback: bool,
) -> Dictionary:
	var np := node_path.strip_edges()
	if not np.is_empty():
		var node := _resolve_runtime_node(np)
		if node == null:
			return {"ok": false, "error": "Target node not found: '%s'" % np}
		if not (node is Control):
			return {
				"ok": false,
				"error": "Target '%s' is %s; expected a Control node (or pass x/y coordinates)" % [np, node.get_class()],
			}
		var ctrl := node as Control
		if not ctrl.is_visible_in_tree():
			return {"ok": false, "error": "Control node '%s' is not visible in the scene tree" % np}
		var canvas_center := ctrl.get_global_rect().get_center()
		return {"ok": true, "pos": ctrl.get_viewport_transform() * canvas_center, "node_path": np}

	if has_xy:
		var raw_pos := Vector2(x, y)
		var pos := ((vp.get_final_transform() * vp.get_canvas_transform()) * raw_pos) if use_canvas else raw_pos
		return {"ok": true, "pos": pos, "node_path": ""}

	if allow_fallback:
		var fallback := _last_mouse_pos if _has_mouse_pos else vp.get_visible_rect().get_center()
		return {"ok": true, "pos": fallback, "node_path": ""}

	return {"ok": false, "error": "Provide either 'node_path' (Control) or numeric 'x' and 'y' coordinates"}


func _emit_mouse_motion(pos: Vector2, relative: Vector2) -> void:
	var motion := InputEventMouseMotion.new()
	motion.position = pos
	motion.global_position = pos
	motion.relative = relative
	motion.screen_relative = relative
	motion.button_mask = _pressed_mouse_mask as MouseButtonMask
	Input.parse_input_event(motion)
	_last_mouse_pos = pos
	_has_mouse_pos = true


func _emit_mouse_button(
	pos: Vector2,
	button: MouseButton,
	pressed: bool,
	double_click: bool = false,
	factor: float = 1.0,
) -> void:
	var mask := _mouse_button_mask(button)
	if mask != 0:
		if pressed:
			_pressed_mouse_mask |= mask
		else:
			_pressed_mouse_mask &= ~mask

	var ev := InputEventMouseButton.new()
	ev.button_index = button
	ev.pressed = pressed
	ev.double_click = double_click
	ev.factor = factor
	ev.position = pos
	ev.global_position = pos
	ev.button_mask = _pressed_mouse_mask as MouseButtonMask
	Input.parse_input_event(ev)
	_last_mouse_pos = pos
	_has_mouse_pos = true


func _cmd_click(params: Dictionary) -> Dictionary:
	var vp := get_viewport()
	if vp == null:
		return {"ok": false, "error": "No active viewport available for click"}

	var mode := str(params.get("mode", "tap")).to_lower()
	if mode != "tap" and mode != "press" and mode != "release":
		return {"ok": false, "error": "Unknown click mode '%s'. Expected 'tap', 'press', or 'release'." % mode}

	var np := str(params.get("node_path", ""))
	var has_xy := params.has("x") and params.has("y")
	var use_canvas := bool(params.get("canvas_coords", true))
	var resolved := _resolve_target_point(
		vp,
		np,
		has_xy,
		float(params.get("x", 0.0)),
		float(params.get("y", 0.0)),
		use_canvas,
		mode == "release",
	)
	if not resolved["ok"]:
		return resolved

	var target_pos: Vector2 = resolved["pos"]
	var clicked_node: String = resolved["node_path"]
	var button_str := str(params.get("button", "left"))
	var button := _mouse_button_from_str(button_str)
	var double_click := bool(params.get("double_click", false))

	var rel := (target_pos - _last_mouse_pos) if _has_mouse_pos else Vector2.ZERO
	_emit_mouse_motion(target_pos, rel)
	await get_tree().process_frame

	if mode == "press" or mode == "tap":
		_emit_mouse_button(target_pos, button, true, double_click)
		await get_tree().process_frame
		if mode == "tap":
			await get_tree().process_frame

	if mode == "release" or mode == "tap":
		_emit_mouse_button(target_pos, button, false, false)
		await get_tree().process_frame

	var clicked_node_out: Variant = null
	if not clicked_node.is_empty():
		clicked_node_out = clicked_node

	return {
		"ok": true,
		"data": {
			"clicked": true,
			"mode": mode,
			"node_path": clicked_node_out,
			"viewport_position": {"x": target_pos.x, "y": target_pos.y},
			"button": button_str,
		},
	}


func _cmd_mouse_move(params: Dictionary) -> Dictionary:
	var vp := get_viewport()
	if vp == null:
		return {"ok": false, "error": "No active viewport available for mouse_move"}

	var steps := clampi(int(params.get("steps", 1)), 1, 120)
	var has_delta := params.has("delta_x") or params.has("delta_y")
	if has_delta:
		var total_delta := Vector2(float(params.get("delta_x", 0.0)), float(params.get("delta_y", 0.0)))
		var step_delta := total_delta / float(steps)
		var base_pos := _last_mouse_pos if _has_mouse_pos else vp.get_visible_rect().get_center()
		var cur_pos := base_pos
		for _i in range(steps):
			cur_pos += step_delta
			_emit_mouse_motion(cur_pos, step_delta)
			await get_tree().process_frame
		return {
			"ok": true,
			"data": {
				"moved": true,
				"relative": true,
				"delta": {"x": total_delta.x, "y": total_delta.y},
				"steps": steps,
				"viewport_position": {"x": cur_pos.x, "y": cur_pos.y},
			},
		}

	var np := str(params.get("node_path", ""))
	var has_xy := params.has("x") and params.has("y")
	var use_canvas := bool(params.get("canvas_coords", true))
	var resolved := _resolve_target_point(
		vp,
		np,
		has_xy,
		float(params.get("x", 0.0)),
		float(params.get("y", 0.0)),
		use_canvas,
		false,
	)
	if not resolved["ok"]:
		return {"ok": false, "error": "mouse_move requires 'node_path', 'x'/'y', or 'delta_x'/'delta_y'"}

	var target_pos: Vector2 = resolved["pos"]
	var start_pos := _last_mouse_pos if _has_mouse_pos else target_pos
	var prev_pos := start_pos
	for i in range(1, steps + 1):
		var t := float(i) / float(steps)
		var next_pos := start_pos.lerp(target_pos, t)
		var rel := (next_pos - prev_pos) if (_has_mouse_pos or i > 1) else Vector2.ZERO
		_emit_mouse_motion(next_pos, rel)
		prev_pos = next_pos
		await get_tree().process_frame

	var moved_node_out: Variant = null
	if not str(resolved["node_path"]).is_empty():
		moved_node_out = resolved["node_path"]

	return {
		"ok": true,
		"data": {
			"moved": true,
			"relative": false,
			"node_path": moved_node_out,
			"steps": steps,
			"viewport_position": {"x": target_pos.x, "y": target_pos.y},
		},
	}


func _cmd_drag(params: Dictionary) -> Dictionary:
	var vp := get_viewport()
	if vp == null:
		return {"ok": false, "error": "No active viewport available for drag"}

	var use_canvas := bool(params.get("canvas_coords", true))
	var start_res := _resolve_target_point(
		vp,
		str(params.get("node_path", "")),
		params.has("x") and params.has("y"),
		float(params.get("x", 0.0)),
		float(params.get("y", 0.0)),
		use_canvas,
		true,
	)
	if not start_res["ok"]:
		return start_res
	var start_pos: Vector2 = start_res["pos"]

	var end_pos := start_pos
	var to_np := str(params.get("to_node_path", "")).strip_edges()
	if not to_np.is_empty() or (params.has("to_x") and params.has("to_y")):
		var end_res := _resolve_target_point(
			vp,
			to_np,
			params.has("to_x") and params.has("to_y"),
			float(params.get("to_x", 0.0)),
			float(params.get("to_y", 0.0)),
			use_canvas,
			false,
		)
		if not end_res["ok"]:
			return end_res
		end_pos = end_res["pos"]
	elif params.has("delta_x") or params.has("delta_y"):
		var raw_delta := Vector2(float(params.get("delta_x", 0.0)), float(params.get("delta_y", 0.0)))
		if use_canvas:
			var xform := vp.get_final_transform() * vp.get_canvas_transform()
			end_pos = start_pos + (xform.basis_xform(raw_delta))
		else:
			end_pos = start_pos + raw_delta
	else:
		return {
			"ok": false,
			"error": "drag requires destination: 'to_node_path', 'to_x'/'to_y', or 'delta_x'/'delta_y'",
		}

	var button_str := str(params.get("button", "left"))
	var button := _mouse_button_from_str(button_str)
	var steps := clampi(int(params.get("steps", 10)), 1, 240)
	var duration_ms := maxi(int(params.get("duration_ms", 200)), 0)
	var step_delay_ms := int(float(duration_ms) / float(steps)) if duration_ms > 0 else 0

	var init_rel := (start_pos - _last_mouse_pos) if _has_mouse_pos else Vector2.ZERO
	_emit_mouse_motion(start_pos, init_rel)
	await get_tree().process_frame

	_emit_mouse_button(start_pos, button, true)
	await get_tree().process_frame
	await get_tree().process_frame

	var prev_pos := start_pos
	for i in range(1, steps + 1):
		var t := float(i) / float(steps)
		var next_pos := start_pos.lerp(end_pos, t)
		_emit_mouse_motion(next_pos, next_pos - prev_pos)
		prev_pos = next_pos
		if step_delay_ms > 0:
			var step_end := Time.get_ticks_msec() + step_delay_ms
			while is_inside_tree() and Time.get_ticks_msec() < step_end:
				await get_tree().process_frame
		else:
			await get_tree().process_frame

	await get_tree().process_frame
	_emit_mouse_button(end_pos, button, false)
	await get_tree().process_frame

	return {
		"ok": true,
		"data": {
			"dragged": true,
			"from": {"x": start_pos.x, "y": start_pos.y},
			"to": {"x": end_pos.x, "y": end_pos.y},
			"steps": steps,
			"button": button_str,
		},
	}


func _cmd_scroll(params: Dictionary) -> Dictionary:
	var vp := get_viewport()
	if vp == null:
		return {"ok": false, "error": "No active viewport available for scroll"}

	var scroll_y := int(params.get("scroll_y", 0))
	var scroll_x := int(params.get("scroll_x", 0))
	if scroll_y == 0 and scroll_x == 0:
		return {"ok": false, "error": "scroll requires non-zero 'scroll_y' and/or 'scroll_x'"}

	var use_canvas := bool(params.get("canvas_coords", true))
	var resolved := _resolve_target_point(
		vp,
		str(params.get("node_path", "")),
		params.has("x") and params.has("y"),
		float(params.get("x", 0.0)),
		float(params.get("y", 0.0)),
		use_canvas,
		true,
	)
	if not resolved["ok"]:
		return resolved
	var target_pos: Vector2 = resolved["pos"]

	var rel := (target_pos - _last_mouse_pos) if _has_mouse_pos else Vector2.ZERO
	_emit_mouse_motion(target_pos, rel)
	await get_tree().process_frame

	if scroll_y != 0:
		var btn_y: MouseButton = MOUSE_BUTTON_WHEEL_UP if scroll_y > 0 else MOUSE_BUTTON_WHEEL_DOWN
		var count_y := clampi(absi(scroll_y), 1, 100)
		for _i in range(count_y):
			_emit_mouse_button(target_pos, btn_y, true, false, 1.0)
			await get_tree().process_frame
			_emit_mouse_button(target_pos, btn_y, false, false, 1.0)
			await get_tree().process_frame

	if scroll_x != 0:
		var btn_x: MouseButton = MOUSE_BUTTON_WHEEL_RIGHT if scroll_x > 0 else MOUSE_BUTTON_WHEEL_LEFT
		var count_x := clampi(absi(scroll_x), 1, 100)
		for _i in range(count_x):
			_emit_mouse_button(target_pos, btn_x, true, false, 1.0)
			await get_tree().process_frame
			_emit_mouse_button(target_pos, btn_x, false, false, 1.0)
			await get_tree().process_frame

	return {
		"ok": true,
		"data": {
			"scrolled": true,
			"scroll_x": scroll_x,
			"scroll_y": scroll_y,
			"viewport_position": {"x": target_pos.x, "y": target_pos.y},
		},
	}


func _cmd_wait(params: Dictionary) -> Dictionary:
	var frames := int(params.get("frames", 0))
	var duration_ms := int(params.get("duration_ms", 0))
	if frames <= 0 and duration_ms <= 0:
		frames = 1
	await _wait_physics_duration(frames, duration_ms)
	return {
		"ok": true,
		"data": {
			"process_frames": Engine.get_process_frames(),
			"physics_frames": Engine.get_physics_frames(),
		},
	}


func _cmd_capture_screenshot(params: Dictionary) -> Dictionary:
	var max_width := int(params.get("max_width", 0))
	var vp := get_viewport()
	if vp == null:
		return {"ok": false, "error": "No active game viewport available"}

	await get_tree().process_frame
	await RenderingServer.frame_post_draw

	var tex := vp.get_texture()
	if tex == null:
		return {"ok": false, "error": "Game viewport has no texture"}

	var img := tex.get_image()
	if img == null or img.is_empty():
		return {"ok": false, "error": "Captured game viewport image is empty"}

	if max_width > 0 and img.get_width() > max_width:
		var new_h := maxi(1, int(round(float(img.get_height()) * (float(max_width) / float(img.get_width())))))
		img.resize(max_width, new_h, Image.INTERPOLATE_BILINEAR)

	var png_bytes := img.save_png_to_buffer()
	if png_bytes.is_empty():
		return {"ok": false, "error": "Failed to encode game screenshot as PNG"}

	return {
		"ok": true,
		"data": {
			"width": img.get_width(),
			"height": img.get_height(),
			"process_frames": Engine.get_process_frames(),
			"physics_frames": Engine.get_physics_frames(),
			"png_base64": Marshalls.raw_to_base64(png_bytes),
		},
	}


func _cmd_change_scene(params: Dictionary) -> Dictionary:
	var scene_path := str(params.get("scene_path", "")).strip_edges()
	if scene_path.is_empty():
		return {"ok": false, "error": "params.scene_path is required"}
	if not scene_path.begins_with("res://"):
		scene_path = "res://" + scene_path.trim_prefix("/")
	if not FileAccess.file_exists(scene_path):
		return {"ok": false, "error": "Scene file does not exist: " + scene_path}

	var err := get_tree().change_scene_to_file(scene_path)
	if err != OK:
		return {"ok": false, "error": "change_scene_to_file('%s') failed with error %d" % [scene_path, err]}
	await get_tree().process_frame
	await get_tree().process_frame
	return {"ok": true, "data": {"scene_path": scene_path}}


func _cmd_reload_scene() -> Dictionary:
	var err := get_tree().reload_current_scene()
	if err != OK:
		return {"ok": false, "error": "reload_current_scene() failed with error %d" % err}
	await get_tree().process_frame
	await get_tree().process_frame
	return {"ok": true, "data": {"reloaded": true}}
