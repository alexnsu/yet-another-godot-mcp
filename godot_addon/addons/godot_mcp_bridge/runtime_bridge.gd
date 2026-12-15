extends Node

signal _step_finished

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
var _step_remaining: int = 0
var _step_physics: bool = true
var _step_pause_after: bool = true


func _ready() -> void:
	if Engine.is_editor_hint():
		return
	if not OS.is_debug_build() and OS.get_environment("GODOT_MCP_RUNTIME_ENABLE") != "1":
		return

	process_mode = Node.PROCESS_MODE_ALWAYS
	process_priority = 1000000
	process_physics_priority = 1000000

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
	if _step_remaining > 0:
		_step_remaining = 0
		_step_finished.emit()
	for client in _clients:
		client.disconnect_from_host()
	_clients.clear()
	_buffers.clear()
	_busy_clients.clear()
	if _server != null:
		_server.stop()
		_server = null


func _physics_process(_delta: float) -> void:
	if _step_remaining > 0 and _step_physics:
		_step_remaining -= 1
		if _step_remaining == 0:
			if _step_pause_after and is_inside_tree():
				get_tree().paused = true
			_step_finished.emit()


func _process(_delta: float) -> void:
	if _step_remaining > 0 and not _step_physics:
		_step_remaining -= 1
		if _step_remaining == 0:
			if _step_pause_after and is_inside_tree():
				get_tree().paused = true
			_step_finished.emit()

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
		"find_nodes":
			return _cmd_find_nodes(params)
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
		"pause":
			return _cmd_pause()
		"resume":
			return _cmd_resume()
		"step_frames":
			return await _cmd_step_frames(params)
		"set_time_scale":
			return _cmd_set_time_scale(params)
		"execute_sequence":
			return await _cmd_execute_sequence(params)
		_:
			return {"ok": false, "error": "Unknown runtime playtest command '%s'" % command}


func _get_viewport_metrics(vp: Viewport) -> Dictionary:
	if vp == null:
		return {
			"viewport_size": {"width": 0.0, "height": 0.0},
			"window_size": {"width": 0.0, "height": 0.0},
			"canvas_size": {"width": 0.0, "height": 0.0},
		}

	var visible_size := vp.get_visible_rect().size
	var final_xform := vp.get_final_transform()
	var vp_rendered := Vector2(
		absf(final_xform.x.x * visible_size.x),
		absf(final_xform.y.y * visible_size.y)
	)
	if vp_rendered.x <= 0.0 or vp_rendered.y <= 0.0:
		vp_rendered = visible_size

	var win_size := Vector2.ZERO
	if vp is Window:
		win_size = Vector2((vp as Window).size)
	if win_size.x <= 0.0 or win_size.y <= 0.0:
		win_size = Vector2(DisplayServer.window_get_size())
	if win_size.x <= 0.0 or win_size.y <= 0.0:
		win_size = vp_rendered

	return {
		"viewport_size": {"width": vp_rendered.x, "height": vp_rendered.y},
		"window_size": {"width": win_size.x, "height": win_size.y},
		"canvas_size": {"width": visible_size.x, "height": visible_size.y},
	}


func _cmd_ping() -> Dictionary:
	var scene := get_tree().current_scene
	var vp := get_viewport()
	var metrics := _get_viewport_metrics(vp)
	var cur_path: Variant = null
	var cur_name: Variant = null
	if scene != null:
		cur_path = scene.scene_file_path
		cur_name = str(scene.name)
	return {
		"ok": true,
		"data": {
			"bridge_version": "0.3.0",
			"port": _port,
			"engine_version": Engine.get_version_info(),
			"current_scene_path": cur_path,
			"current_scene_name": cur_name,
			"fps": Engine.get_frames_per_second(),
			"process_frames": Engine.get_process_frames(),
			"physics_frames": Engine.get_physics_frames(),
			"paused": get_tree().paused,
			"time_scale": Engine.time_scale,
			"viewport_size": metrics["viewport_size"],
			"window_size": metrics["window_size"],
			"canvas_size": metrics["canvas_size"],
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


func _usable_node_path(node: Node) -> String:
	if node == null:
		return ""
	var tree := get_tree()
	if tree == null:
		return str(node.get_path())
	var scene_root := tree.current_scene
	if scene_root != null:
		if node == scene_root:
			return "."
		if scene_root.is_ancestor_of(node):
			return str(scene_root.get_path_to(node))
	return str(node.get_path())


func _serialize_variant(val: Variant) -> Variant:
	return _serialize_variant_bounded(val, 0, 0, 0)


func _serialize_variant_bounded(val: Variant, max_items: int, max_str: int, depth: int = 0) -> Variant:
	if val == null:
		return null
	if depth > 8:
		return "<max depth>"
	if val is bool or val is int or val is float:
		return val
	if val is String or val is StringName or val is NodePath:
		var s := str(val)
		if max_str > 0 and s.length() > max_str:
			return s.substr(0, max_str) + "... <string len=%d>" % s.length()
		return s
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
	if val is Vector4i:
		return {"type": "Vector4i", "x": val.x, "y": val.y, "z": val.z, "w": val.w}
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
		return _usable_node_path(val as Node)
	if (
		val is Array
		or val is PackedByteArray
		or val is PackedInt32Array
		or val is PackedInt64Array
		or val is PackedFloat32Array
		or val is PackedFloat64Array
		or val is PackedStringArray
		or val is PackedVector2Array
		or val is PackedVector3Array
		or val is PackedColorArray
	):
		var total: int = val.size()
		var limit: int = mini(total, max_items) if max_items > 0 else total
		var out: Array = []
		for i in range(limit):
			out.append(_serialize_variant_bounded(val[i], max_items, max_str, depth + 1))
		if max_items > 0 and total > max_items:
			out.append("<array len=%d>" % total)
		return out
	if val is Dictionary:
		var d: Dictionary = val
		var keys := d.keys()
		var total := keys.size()
		var limit := mini(total, max_items) if max_items > 0 else total
		var out_dict := {}
		for i in range(limit):
			var k = keys[i]
			out_dict[str(k)] = _serialize_variant_bounded(d[k], max_items, max_str, depth + 1)
		if max_items > 0 and total > max_items:
			out_dict["__truncated__"] = "<dict len=%d>" % total
		return out_dict
	var fallback := str(val)
	if max_str > 0 and fallback.length() > max_str:
		return fallback.substr(0, max_str) + "... <string len=%d>" % fallback.length()
	return fallback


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
			"Vector4":
				return Vector4(float(d.get("x", 0.0)), float(d.get("y", 0.0)), float(d.get("z", 0.0)), float(d.get("w", 0.0)))
			"Vector4i":
				return Vector4i(int(d.get("x", 0)), int(d.get("y", 0)), int(d.get("z", 0)), int(d.get("w", 0)))
			"Color":
				if d.has("r") and d.has("g") and d.has("b"):
					return Color(float(d["r"]), float(d["g"]), float(d["b"]), float(d.get("a", 1.0)))
				if d.has("hex") or d.has("html"):
					return Color.html(str(d.get("hex", d.get("html", "#ffffff"))))
				return Color(float(d.get("r", 1.0)), float(d.get("g", 1.0)), float(d.get("b", 1.0)), float(d.get("a", 1.0)))
			"Rect2":
				if d.has("position") and d.has("size"):
					var pos_v = _parse_variant_value(d["position"], TYPE_VECTOR2)
					var size_v = _parse_variant_value(d["size"], TYPE_VECTOR2)
					if pos_v is Vector2 and size_v is Vector2:
						return Rect2(pos_v, size_v)
				return Rect2(float(d.get("x", 0.0)), float(d.get("y", 0.0)), float(d.get("width", d.get("w", 0.0))), float(d.get("height", d.get("h", 0.0))))
			"Rect2i":
				if d.has("position") and d.has("size"):
					var pos_vi = _parse_variant_value(d["position"], TYPE_VECTOR2I)
					var size_vi = _parse_variant_value(d["size"], TYPE_VECTOR2I)
					if pos_vi is Vector2i and size_vi is Vector2i:
						return Rect2i(pos_vi, size_vi)
				return Rect2i(int(d.get("x", 0)), int(d.get("y", 0)), int(d.get("width", d.get("w", 0))), int(d.get("height", d.get("h", 0))))
			"NodePath":
				return NodePath(str(d.get("path", d.get("value", ""))))
			"StringName":
				return StringName(str(d.get("value", d.get("name", ""))))

		match expected_type:
			TYPE_VECTOR2:
				if d.has("x") and d.has("y"):
					return Vector2(float(d["x"]), float(d["y"]))
			TYPE_VECTOR2I:
				if d.has("x") and d.has("y"):
					return Vector2i(int(d["x"]), int(d["y"]))
			TYPE_VECTOR3:
				if d.has("x") and d.has("y") and d.has("z"):
					return Vector3(float(d["x"]), float(d["y"]), float(d["z"]))
			TYPE_VECTOR3I:
				if d.has("x") and d.has("y") and d.has("z"):
					return Vector3i(int(d["x"]), int(d["y"]), int(d["z"]))
			TYPE_VECTOR4:
				if d.has("x") and d.has("y") and d.has("z") and d.has("w"):
					return Vector4(float(d["x"]), float(d["y"]), float(d["z"]), float(d["w"]))
			TYPE_VECTOR4I:
				if d.has("x") and d.has("y") and d.has("z") and d.has("w"):
					return Vector4i(int(d["x"]), int(d["y"]), int(d["z"]), int(d["w"]))
			TYPE_RECT2:
				if d.has("position") and d.has("size"):
					var pos_v2 = _parse_variant_value(d["position"], TYPE_VECTOR2)
					var size_v2 = _parse_variant_value(d["size"], TYPE_VECTOR2)
					if pos_v2 is Vector2 and size_v2 is Vector2:
						return Rect2(pos_v2, size_v2)
				if d.has("x") and d.has("y") and (d.has("width") or d.has("w")) and (d.has("height") or d.has("h")):
					return Rect2(float(d["x"]), float(d["y"]), float(d.get("width", d.get("w", 0.0))), float(d.get("height", d.get("h", 0.0))))
			TYPE_RECT2I:
				if d.has("position") and d.has("size"):
					var pos_vi2 = _parse_variant_value(d["position"], TYPE_VECTOR2I)
					var size_vi2 = _parse_variant_value(d["size"], TYPE_VECTOR2I)
					if pos_vi2 is Vector2i and size_vi2 is Vector2i:
						return Rect2i(pos_vi2, size_vi2)
				if d.has("x") and d.has("y") and (d.has("width") or d.has("w")) and (d.has("height") or d.has("h")):
					return Rect2i(int(d["x"]), int(d["y"]), int(d.get("width", d.get("w", 0))), int(d.get("height", d.get("h", 0))))
			TYPE_COLOR:
				if d.has("r") and d.has("g") and d.has("b"):
					return Color(float(d["r"]), float(d["g"]), float(d["b"]), float(d.get("a", 1.0)))
				if d.has("hex") or d.has("html"):
					return Color.html(str(d.get("hex", d.get("html", "#ffffff"))))
			TYPE_NODE_PATH:
				if d.has("path"):
					return NodePath(str(d["path"]))

		var parsed_dict := {}
		for k in d.keys():
			parsed_dict[k] = _parse_variant_value(d[k], TYPE_NIL)
		return parsed_dict

	if raw_val is Array:
		var arr: Array = raw_val
		match expected_type:
			TYPE_VECTOR2:
				if arr.size() >= 2:
					return Vector2(float(arr[0]), float(arr[1]))
			TYPE_VECTOR2I:
				if arr.size() >= 2:
					return Vector2i(int(arr[0]), int(arr[1]))
			TYPE_VECTOR3:
				if arr.size() >= 3:
					return Vector3(float(arr[0]), float(arr[1]), float(arr[2]))
			TYPE_VECTOR3I:
				if arr.size() >= 3:
					return Vector3i(int(arr[0]), int(arr[1]), int(arr[2]))
			TYPE_VECTOR4:
				if arr.size() >= 4:
					return Vector4(float(arr[0]), float(arr[1]), float(arr[2]), float(arr[3]))
			TYPE_VECTOR4I:
				if arr.size() >= 4:
					return Vector4i(int(arr[0]), int(arr[1]), int(arr[2]), int(arr[3]))
			TYPE_RECT2:
				if arr.size() >= 4:
					return Rect2(float(arr[0]), float(arr[1]), float(arr[2]), float(arr[3]))
			TYPE_RECT2I:
				if arr.size() >= 4:
					return Rect2i(int(arr[0]), int(arr[1]), int(arr[2]), int(arr[3]))
			TYPE_COLOR:
				if arr.size() >= 3:
					return Color(float(arr[0]), float(arr[1]), float(arr[2]), float(arr[3]) if arr.size() >= 4 else 1.0)
			TYPE_PACKED_STRING_ARRAY:
				var psa := PackedStringArray()
				for item in arr:
					psa.append(str(item))
				return psa
			TYPE_PACKED_INT32_ARRAY:
				var pia := PackedInt32Array()
				for item in arr:
					pia.append(int(item))
				return pia
			TYPE_PACKED_INT64_ARRAY:
				var pi64 := PackedInt64Array()
				for item in arr:
					pi64.append(int(item))
				return pi64
			TYPE_PACKED_FLOAT32_ARRAY:
				var pfa := PackedFloat32Array()
				for item in arr:
					pfa.append(float(item))
				return pfa
			TYPE_PACKED_FLOAT64_ARRAY:
				var pf64 := PackedFloat64Array()
				for item in arr:
					pf64.append(float(item))
				return pf64
			TYPE_PACKED_BYTE_ARRAY:
				var pba := PackedByteArray()
				for item in arr:
					pba.append(int(item))
				return pba
			TYPE_PACKED_VECTOR2_ARRAY:
				var pv2 := PackedVector2Array()
				for item in arr:
					var v2 = _parse_variant_value(item, TYPE_VECTOR2)
					if v2 is Vector2:
						pv2.append(v2)
				return pv2
			TYPE_PACKED_VECTOR3_ARRAY:
				var pv3 := PackedVector3Array()
				for item in arr:
					var v3 = _parse_variant_value(item, TYPE_VECTOR3)
					if v3 is Vector3:
						pv3.append(v3)
				return pv3
			TYPE_PACKED_COLOR_ARRAY:
				var pca := PackedColorArray()
				for item in arr:
					var c = _parse_variant_value(item, TYPE_COLOR)
					if c is Color:
						pca.append(c)
				return pca

		var out_arr: Array = []
		for item in arr:
			out_arr.append(_parse_variant_value(item, TYPE_NIL))
		return out_arr

	if raw_val is float or raw_val is int:
		if expected_type == TYPE_INT:
			return int(raw_val)
		if expected_type == TYPE_FLOAT:
			return float(raw_val)
		if expected_type == TYPE_BOOL:
			return bool(raw_val)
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


func _extract_node_summary(
	base: Node,
	node: Node,
	include_script_vars: bool = true,
	max_items: int = 20,
	max_str: int = 256,
	use_usable_paths: bool = false,
) -> Dictionary:
	var groups: Array = []
	for g in node.get_groups():
		var gs := str(g)
		if not gs.begins_with("_"):
			groups.append(gs)

	var node_path_str := _usable_node_path(node) if use_usable_paths else _relative_path(base, node)
	var summary := {
		"name": str(node.name),
		"path": node_path_str,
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
	elif node is CanvasLayer:
		summary["visible"] = (node as CanvasLayer).visible
	if node is Node2D:
		summary["global_position"] = _serialize_variant((node as Node2D).global_position)
	elif node is Node3D:
		summary["global_position"] = _serialize_variant((node as Node3D).global_position)
	elif node is Control:
		summary["global_rect"] = _serialize_variant((node as Control).get_global_rect())

	if "text" in node:
		summary["text"] = _serialize_variant_bounded(str(node.get("text")), max_items, max_str, 0)

	if include_script_vars:
		var script_vars := {}
		for prop in node.get_property_list():
			var usage := int(prop.get("usage", 0))
			if (usage & PROPERTY_USAGE_SCRIPT_VARIABLE) != 0:
				var pname := str(prop.get("name", ""))
				if not pname.is_empty() and not pname.begins_with("_"):
					script_vars[pname] = _serialize_variant_bounded(node.get(pname), max_items, max_str, 0)
		if not script_vars.is_empty():
			summary["script_vars"] = script_vars

	return summary


func _serialize_tree(
	base: Node,
	node: Node,
	depth: int,
	max_depth: int,
	include_script_vars: bool,
	max_items: int,
	max_str: int,
	use_usable_paths: bool,
) -> Dictionary:
	var entry := _extract_node_summary(base, node, include_script_vars, max_items, max_str, use_usable_paths)
	var children_arr: Array = []
	if max_depth < 0 or depth < max_depth:
		for child in node.get_children():
			children_arr.append(_serialize_tree(base, child, depth + 1, max_depth, include_script_vars, max_items, max_str, use_usable_paths))
	entry["children"] = children_arr
	return entry


func _cmd_get_scene_tree(params: Dictionary) -> Dictionary:
	var node_path := str(params.get("node_path", "")).strip_edges()
	var include_root := bool(params.get("include_root", false))
	var max_depth := int(params.get("max_depth", 8))
	var include_script_vars := bool(params.get("include_script_vars", false))
	var max_items := int(params.get("max_array_items", 20))
	var max_str := int(params.get("max_string_len", 256))

	var start_node: Node = null
	var use_usable_paths := false
	if not node_path.is_empty():
		start_node = _resolve_runtime_node(node_path)
		if start_node == null:
			return {"ok": false, "error": "Runtime subtree node not found at path '%s'" % node_path}
		use_usable_paths = true
	else:
		start_node = get_tree().root if include_root else get_tree().current_scene
		if start_node == null:
			return {"ok": false, "error": "No current_scene is loaded"}

	var cur_path: Variant = null
	if get_tree().current_scene != null:
		cur_path = get_tree().current_scene.scene_file_path

	return {
		"ok": true,
		"data": {
			"current_scene_path": cur_path,
			"root_node_path": _usable_node_path(start_node),
			"tree": _serialize_tree(start_node, start_node, 0, max_depth, include_script_vars, max_items, max_str, use_usable_paths),
		},
	}


func _matches_pattern(value: String, pattern: String) -> bool:
	if pattern.is_empty():
		return true
	if pattern.contains("*") or pattern.contains("?"):
		return value.matchn(pattern)
	return value.to_lower().contains(pattern.to_lower())


func _matches_class(node: Node, class_filter: String) -> bool:
	if class_filter.is_empty():
		return true
	var target := class_filter.to_lower()
	var cls := node.get_class()
	while not cls.is_empty():
		if cls.to_lower() == target:
			return true
		cls = ClassDB.get_parent_class(cls)
	var scr = node.get_script()
	if scr is Script:
		var sc := scr as Script
		if sc.has_method("get_global_name"):
			var gname := str(sc.call("get_global_name"))
			if not gname.is_empty() and gname.to_lower() == target:
				return true
	return false


func _is_node_effectively_visible(node: Node) -> bool:
	if node is CanvasItem:
		if not (node as CanvasItem).is_visible_in_tree():
			return false
	elif node is Node3D:
		if not (node as Node3D).is_visible_in_tree():
			return false
	elif node is CanvasLayer:
		if not (node as CanvasLayer).visible:
			return false

	var cur := node.get_parent()
	while cur != null:
		if cur is CanvasLayer and not (cur as CanvasLayer).visible:
			return false
		cur = cur.get_parent()
	return true


func _collect_matching_nodes(
	node: Node,
	base: Node,
	name_pattern: String,
	text_contains: String,
	class_filter: String,
	group_filter: String,
	visible_only: bool,
	max_results: int,
	max_str: int,
	matches: Array,
	state: Dictionary,
) -> void:
	if matches.size() >= max_results:
		state["truncated"] = true
		return

	var matched := true
	if visible_only and not _is_node_effectively_visible(node):
		matched = false
	if matched and not name_pattern.is_empty() and not _matches_pattern(str(node.name), name_pattern):
		matched = false
	if matched and not class_filter.is_empty() and not _matches_class(node, class_filter):
		matched = false
	if matched and not group_filter.is_empty() and not node.is_in_group(StringName(group_filter)):
		matched = false
	if matched and not text_contains.is_empty():
		if not ("text" in node) or not _matches_pattern(str(node.get("text")), text_contains):
			matched = false

	if matched:
		matches.append(_extract_node_summary(base, node, false, 0, max_str, true))
		if matches.size() >= max_results:
			state["truncated"] = true
			return

	for child in node.get_children():
		_collect_matching_nodes(child, base, name_pattern, text_contains, class_filter, group_filter, visible_only, max_results, max_str, matches, state)
		if bool(state.get("truncated", false)):
			return


func _cmd_find_nodes(params: Dictionary) -> Dictionary:
	var root_path := str(params.get("root_path", params.get("node_path", ""))).strip_edges()
	var include_root := bool(params.get("include_root", false))
	var name_pattern := str(params.get("name_pattern", "")).strip_edges()
	var text_contains := str(params.get("text_contains", "")).strip_edges()
	var class_filter := str(params.get("class_name", params.get("type", ""))).strip_edges()
	var group_filter := str(params.get("group", "")).strip_edges()
	var visible_only := bool(params.get("visible_only", true))
	var max_results := clampi(int(params.get("max_results", 100)), 1, 500)
	var max_str := int(params.get("max_string_len", 256))

	var start_node: Node = null
	if not root_path.is_empty():
		start_node = _resolve_runtime_node(root_path)
		if start_node == null:
			return {"ok": false, "error": "Runtime root_path not found: '%s'" % root_path}
	else:
		start_node = get_tree().root if include_root else get_tree().current_scene
		if start_node == null:
			return {"ok": false, "error": "No current_scene is loaded"}

	var matches: Array = []
	var state := {"truncated": false}
	_collect_matching_nodes(
		start_node,
		start_node,
		name_pattern,
		text_contains,
		class_filter,
		group_filter,
		visible_only,
		max_results,
		max_str,
		matches,
		state,
	)

	return {
		"ok": true,
		"data": {
			"root_path": _usable_node_path(start_node),
			"count": matches.size(),
			"truncated": bool(state["truncated"]),
			"matches": matches,
		},
	}


func _read_single_node_data(
	node_path: String,
	requested: Array,
	include_script_vars: bool,
	max_items: int,
	max_str: int,
) -> Dictionary:
	var node := _resolve_runtime_node(node_path)
	if node == null:
		return {"ok": false, "error": "Runtime node not found at path '%s'" % node_path}

	var props := {}
	if requested.is_empty():
		var base := get_tree().current_scene if get_tree().current_scene != null else get_tree().root
		var summary := _extract_node_summary(base, node, include_script_vars, max_items, max_str, false)
		for k in ["position", "rotation", "scale", "velocity", "disabled", "monitoring", "value"]:
			if k in node:
				props[k] = _serialize_variant_bounded(node.get(k), max_items, max_str, 0)
		summary["properties"] = props
		return {"ok": true, "data": summary}

	for raw_name in requested:
		var pname := str(raw_name)
		props[pname] = _serialize_variant_bounded(node.get(pname), max_items, max_str, 0)

	return {
		"ok": true,
		"data": {
			"node_path": node_path,
			"type": node.get_class(),
			"properties": props,
		},
	}


func _cmd_get_node_properties(params: Dictionary) -> Dictionary:
	var requested: Array = params.get("properties", []) if params.get("properties", []) is Array else []
	var include_script_vars := bool(params.get("include_script_vars", true))
	var max_items := int(params.get("max_array_items", 20))
	var max_str := int(params.get("max_string_len", 256))

	var raw_paths = params.get("node_paths", null)
	if raw_paths is Array and not (raw_paths as Array).is_empty():
		var node_paths: Array = raw_paths
		var nodes_out: Array = []
		var found_count := 0
		var missing_count := 0
		for raw_p in node_paths:
			var np := str(raw_p)
			var res := _read_single_node_data(np, requested, include_script_vars, max_items, max_str)
			if bool(res["ok"]):
				found_count += 1
				var entry: Dictionary = res["data"]
				entry["node_path"] = np
				entry["found"] = true
				nodes_out.append(entry)
			else:
				missing_count += 1
				nodes_out.append({
					"node_path": np,
					"found": false,
					"error": str(res["error"]),
				})
		return {
			"ok": true,
			"data": {
				"count": nodes_out.size(),
				"found_count": found_count,
				"missing_count": missing_count,
				"nodes": nodes_out,
			},
		}

	var node_path := str(params.get("node_path", "."))
	return _read_single_node_data(node_path, requested, include_script_vars, max_items, max_str)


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
	if expected == TYPE_NIL and property in node:
		var cur_val = node.get(property)
		if cur_val != null:
			expected = typeof(cur_val)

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
	var arg_types: Array[int] = []
	for m in node.get_method_list():
		if str(m.get("name", "")) == method:
			var m_args: Array = m.get("args", []) if m.get("args", []) is Array else []
			var candidate: Array[int] = []
			for ma in m_args:
				if ma is Dictionary:
					candidate.append(int(ma.get("type", TYPE_NIL)))
				else:
					candidate.append(TYPE_NIL)
			arg_types = candidate
			if candidate.size() >= raw_args.size():
				break

	var parsed_args: Array = []
	for i in range(raw_args.size()):
		var exp_type: int = arg_types[i] if i < arg_types.size() else TYPE_NIL
		parsed_args.append(_parse_variant_value(raw_args[i], exp_type))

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
	use_world: bool,
	allow_fallback: bool,
) -> Dictionary:
	var np := node_path.strip_edges()
	if not np.is_empty():
		var node := _resolve_runtime_node(np)
		if node == null:
			return {"ok": false, "error": "Target node not found: '%s'" % np}
		if node is Control:
			var ctrl := node as Control
			if not ctrl.is_visible_in_tree():
				return {"ok": false, "error": "Control node '%s' is not visible in the scene tree" % np}
			var canvas_center := ctrl.get_global_rect().get_center()
			return {
				"ok": true,
				"pos": ctrl.get_viewport_transform() * canvas_center,
				"node_path": np,
				"node": ctrl,
				"node_kind": "Control",
			}
		if node is Node2D:
			var n2d := node as Node2D
			if not n2d.is_visible_in_tree():
				return {"ok": false, "error": "Node2D '%s' is not visible in the scene tree" % np}
			return {
				"ok": true,
				"pos": n2d.get_viewport_transform() * n2d.global_position,
				"node_path": np,
				"node": n2d,
				"node_kind": "Node2D",
				"world_position": {"x": n2d.global_position.x, "y": n2d.global_position.y},
			}
		return {
			"ok": false,
			"error": "Target '%s' is %s; expected a Control or Node2D node (or pass x/y coordinates)" % [np, node.get_class()],
		}

	if has_xy:
		var raw_pos := Vector2(x, y)
		var pos := raw_pos
		if use_world:
			pos = (vp.get_final_transform() * vp.get_canvas_transform()) * raw_pos
		elif use_canvas:
			pos = vp.get_final_transform() * raw_pos
		return {"ok": true, "pos": pos, "node_path": "", "node": null, "node_kind": ""}

	if allow_fallback:
		var fallback := _last_mouse_pos if _has_mouse_pos else (vp.get_final_transform() * vp.get_visible_rect().get_center())
		return {"ok": true, "pos": fallback, "node_path": "", "node": null, "node_kind": ""}

	return {"ok": false, "error": "Provide either 'node_path' (Control/Node2D) or numeric 'x' and 'y' coordinates"}


func _transform_rect(xform: Transform2D, rect: Rect2) -> Rect2:
	var p0 := xform * rect.position
	var p1 := xform * Vector2(rect.end.x, rect.position.y)
	var p2 := xform * Vector2(rect.position.x, rect.end.y)
	var p3 := xform * rect.end
	var min_x := minf(minf(p0.x, p1.x), minf(p2.x, p3.x))
	var min_y := minf(minf(p0.y, p1.y), minf(p2.y, p3.y))
	var max_x := maxf(maxf(p0.x, p1.x), maxf(p2.x, p3.x))
	var max_y := maxf(maxf(p0.y, p1.y), maxf(p2.y, p3.y))
	return Rect2(Vector2(min_x, min_y), Vector2(max_x - min_x, max_y - min_y))


func _scroll_control_into_view(ctrl: Control) -> Dictionary:
	var scrollers: Array[ScrollContainer] = []
	var cur: Node = ctrl.get_parent()
	while cur != null:
		if cur is ScrollContainer:
			scrollers.append(cur as ScrollContainer)
		elif cur is CanvasLayer or cur is Viewport:
			break
		cur = cur.get_parent()

	if scrollers.is_empty():
		return {"had_scroller": false, "scrolled": false}

	var before_h: Array[int] = []
	var before_v: Array[int] = []
	for sc in scrollers:
		before_h.append(sc.scroll_horizontal)
		before_v.append(sc.scroll_vertical)

	for sc in scrollers:
		if is_instance_valid(sc):
			sc.ensure_control_visible(ctrl)
			await get_tree().process_frame

	await get_tree().process_frame

	var scrolled := false
	for i in range(scrollers.size()):
		var sc := scrollers[i]
		if is_instance_valid(sc) and (sc.scroll_horizontal != before_h[i] or sc.scroll_vertical != before_v[i]):
			scrolled = true
			break

	return {"had_scroller": true, "scrolled": scrolled}


func _check_control_clipping(vp: Viewport, target_node: Node, target_pos: Vector2) -> Dictionary:
	if target_node is Control:
		var cur: Node = target_node.get_parent()
		while cur != null:
			if cur is CanvasLayer or cur is Viewport:
				break
			if cur is Control:
				var anc := cur as Control
				if anc.clip_contents or anc is ScrollContainer:
					var anc_rect := _transform_rect(anc.get_viewport_transform(), anc.get_global_rect())
					if not anc_rect.has_point(target_pos):
						return {"clipped": true, "clipped_by": _usable_node_path(anc)}
			cur = cur.get_parent()

	var vp_rect := _transform_rect(vp.get_final_transform(), vp.get_visible_rect())
	if not vp_rect.has_point(target_pos):
		return {"clipped": true, "clipped_by": "viewport"}

	return {"clipped": false, "clipped_by": ""}


func _is_blocked_by_descendant(ancestor: Control, descendant: Control) -> bool:
	var cur: Node = descendant
	while cur != null and cur != ancestor:
		if cur is Control and (cur as Control).mouse_filter == Control.MOUSE_FILTER_STOP:
			return true
		cur = cur.get_parent()
	return false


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
	var scroll_into_view := bool(params.get("scroll_into_view", true))
	var scroll_info := {"had_scroller": false, "scrolled": false}
	if scroll_into_view and not np.strip_edges().is_empty():
		var pre_node := _resolve_runtime_node(np)
		if pre_node is Control and (pre_node as Control).is_visible_in_tree():
			scroll_info = await _scroll_control_into_view(pre_node as Control)

	var has_xy := params.has("x") and params.has("y")
	var use_canvas := bool(params.get("canvas_coords", true))
	var use_world := bool(params.get("world_coords", false))
	var resolved := _resolve_target_point(
		vp,
		np,
		has_xy,
		float(params.get("x", 0.0)),
		float(params.get("y", 0.0)),
		use_canvas,
		use_world,
		mode == "release",
	)
	if not resolved["ok"]:
		return resolved

	var target_pos: Vector2 = resolved["pos"]
	var clicked_node: String = resolved["node_path"]
	var target_node: Node = resolved.get("node", null)
	var button_str := str(params.get("button", "left"))
	var button := _mouse_button_from_str(button_str)
	var double_click := bool(params.get("double_click", false))

	var clip_info := _check_control_clipping(vp, target_node, target_pos)
	var clipped := bool(clip_info["clipped"])
	var clipped_by := str(clip_info["clipped_by"])

	var rel := (target_pos - _last_mouse_pos) if _has_mouse_pos else Vector2.ZERO
	_emit_mouse_motion(target_pos, rel)
	await get_tree().process_frame

	var hit_ctrl := vp.gui_get_hovered_control()
	var hit_node_path: Variant = null
	if hit_ctrl != null:
		hit_node_path = _usable_node_path(hit_ctrl)

	var occluded := false
	if target_node is Control:
		var target_ctrl := target_node as Control
		if hit_ctrl == null or hit_ctrl == target_ctrl:
			occluded = false
		elif target_ctrl.is_ancestor_of(hit_ctrl):
			occluded = _is_blocked_by_descendant(target_ctrl, hit_ctrl)
		else:
			occluded = true
	elif target_node is Node2D:
		occluded = (hit_ctrl != null)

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

	var out := {
		"clicked": true,
		"mode": mode,
		"node_path": clicked_node_out,
		"viewport_position": {"x": target_pos.x, "y": target_pos.y},
		"button": button_str,
		"hit_node_path": hit_node_path,
		"occluded": occluded,
		"clipped": clipped,
	}
	if not clipped_by.is_empty():
		out["clipped_by"] = clipped_by
	if bool(scroll_info.get("scrolled", false)):
		out["scrolled_into_view"] = true
	if resolved.has("world_position"):
		out["world_position"] = resolved["world_position"]

	return {"ok": true, "data": out}


func _cmd_mouse_move(params: Dictionary) -> Dictionary:
	var vp := get_viewport()
	if vp == null:
		return {"ok": false, "error": "No active viewport available for mouse_move"}

	var steps := clampi(int(params.get("steps", 1)), 1, 120)
	var has_delta := params.has("delta_x") or params.has("delta_y")
	if has_delta:
		var total_delta := Vector2(float(params.get("delta_x", 0.0)), float(params.get("delta_y", 0.0)))
		var step_delta := total_delta / float(steps)
		var base_pos := _last_mouse_pos if _has_mouse_pos else (vp.get_final_transform() * vp.get_visible_rect().get_center())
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
	var use_world := bool(params.get("world_coords", false))
	var resolved := _resolve_target_point(
		vp,
		np,
		has_xy,
		float(params.get("x", 0.0)),
		float(params.get("y", 0.0)),
		use_canvas,
		use_world,
		false,
	)
	if not resolved["ok"]:
		return resolved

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
	var use_world := bool(params.get("world_coords", false))
	var start_res := _resolve_target_point(
		vp,
		str(params.get("node_path", "")),
		params.has("x") and params.has("y"),
		float(params.get("x", 0.0)),
		float(params.get("y", 0.0)),
		use_canvas,
		use_world,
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
			use_world,
			false,
		)
		if not end_res["ok"]:
			return end_res
		end_pos = end_res["pos"]
	elif params.has("delta_x") or params.has("delta_y"):
		var raw_delta := Vector2(float(params.get("delta_x", 0.0)), float(params.get("delta_y", 0.0)))
		if use_world:
			var wxform := vp.get_final_transform() * vp.get_canvas_transform()
			end_pos = start_pos + wxform.basis_xform(raw_delta)
		elif use_canvas:
			end_pos = start_pos + vp.get_final_transform().basis_xform(raw_delta)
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
	var use_world := bool(params.get("world_coords", false))
	var resolved := _resolve_target_point(
		vp,
		str(params.get("node_path", "")),
		params.has("x") and params.has("y"),
		float(params.get("x", 0.0)),
		float(params.get("y", 0.0)),
		use_canvas,
		use_world,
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

	var orig_width := img.get_width()
	var orig_height := img.get_height()
	if max_width > 0 and orig_width > max_width:
		var new_h := maxi(1, int(round(float(orig_height) * (float(max_width) / float(orig_width)))))
		img.resize(max_width, new_h, Image.INTERPOLATE_BILINEAR)

	var png_bytes := img.save_png_to_buffer()
	if png_bytes.is_empty():
		return {"ok": false, "error": "Failed to encode game screenshot as PNG"}

	var metrics := _get_viewport_metrics(vp)
	return {
		"ok": true,
		"data": {
			"width": img.get_width(),
			"height": img.get_height(),
			"original_width": orig_width,
			"original_height": orig_height,
			"viewport_size": metrics["viewport_size"],
			"window_size": metrics["window_size"],
			"canvas_size": metrics["canvas_size"],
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


func _cmd_pause() -> Dictionary:
	get_tree().paused = true
	return {
		"ok": true,
		"data": {
			"paused": get_tree().paused,
			"time_scale": Engine.time_scale,
			"process_frames": Engine.get_process_frames(),
			"physics_frames": Engine.get_physics_frames(),
		},
	}


func _cmd_resume() -> Dictionary:
	get_tree().paused = false
	return {
		"ok": true,
		"data": {
			"paused": get_tree().paused,
			"time_scale": Engine.time_scale,
			"process_frames": Engine.get_process_frames(),
			"physics_frames": Engine.get_physics_frames(),
		},
	}


func _cmd_set_time_scale(params: Dictionary) -> Dictionary:
	var scale := float(params.get("time_scale", params.get("scale", 1.0)))
	if scale < 0.0:
		return {"ok": false, "error": "time_scale must be >= 0.0"}
	Engine.time_scale = scale
	return {
		"ok": true,
		"data": {
			"time_scale": Engine.time_scale,
			"paused": get_tree().paused,
			"process_frames": Engine.get_process_frames(),
			"physics_frames": Engine.get_physics_frames(),
		},
	}


func _cmd_step_frames(params: Dictionary) -> Dictionary:
	if _step_remaining > 0:
		return {"ok": false, "error": "A frame step operation is already in progress"}

	var count := clampi(int(params.get("frames", params.get("count", 1))), 1, 600)
	var use_physics := bool(params.get("physics", true))
	var pause_after := bool(params.get("pause_after", true))

	var start_proc := Engine.get_process_frames()
	var start_phys := Engine.get_physics_frames()

	_step_remaining = count
	_step_physics = use_physics
	_step_pause_after = pause_after
	get_tree().paused = false
	await _step_finished

	var end_proc := Engine.get_process_frames()
	var end_phys := Engine.get_physics_frames()
	return {
		"ok": true,
		"data": {
			"stepped_frames": count,
			"physics": use_physics,
			"paused": get_tree().paused,
			"time_scale": Engine.time_scale,
			"process_frames": end_proc,
			"physics_frames": end_phys,
			"delta_process_frames": end_proc - start_proc,
			"delta_physics_frames": end_phys - start_phys,
		},
	}


func _cmd_execute_sequence(params: Dictionary) -> Dictionary:
	var raw_steps = params.get("steps", null)
	if not (raw_steps is Array):
		return {"ok": false, "error": "params.steps must be an array"}

	var steps: Array = raw_steps
	var stop_on_error := bool(params.get("stop_on_error", true))
	var results: Array = []
	var failed_step_index: Variant = null

	for i in range(steps.size()):
		var raw_step = steps[i]
		if not (raw_step is Dictionary):
			results.append({
				"index": i,
				"command": "",
				"ok": false,
				"error": "Step %d must be an object" % i,
			})
			if failed_step_index == null:
				failed_step_index = i
			if stop_on_error:
				break
			continue

		var step: Dictionary = raw_step
		var cmd := str(step.get("command", "")).strip_edges()
		var step_params: Dictionary = step.get("params", {}) if step.get("params", {}) is Dictionary else {}
		var has_label := step.has("label") and step["label"] != null
		var label_str := str(step.get("label", "")) if has_label else ""

		var res: Dictionary
		if cmd.is_empty():
			res = {"ok": false, "error": "Step %d is missing 'command'" % i}
		elif cmd == "execute_sequence":
			res = {"ok": false, "error": "Nested execute_sequence is not allowed"}
		else:
			res = await _dispatch(cmd, step_params)

		var ok := bool(res.get("ok", false))
		var entry := {
			"index": i,
			"command": cmd,
			"ok": ok,
		}
		if has_label:
			entry["label"] = label_str
		if ok:
			entry["data"] = res.get("data", null)
		else:
			entry["error"] = str(res.get("error", "Step %d failed" % i))
			if failed_step_index == null:
				failed_step_index = i

		results.append(entry)
		if not ok and stop_on_error:
			break

	return {
		"ok": true,
		"data": {
			"all_ok": failed_step_index == null,
			"executed_count": results.size(),
			"total_count": steps.size(),
			"failed_step_index": failed_step_index,
			"results": results,
		},
	}
