@tool
extends EditorPlugin

const DEFAULT_PORT := 6505
const BIND_HOST := "127.0.0.1"
const CHUNK_SIZE := 65536
const SEND_TIMEOUT_MSEC := 10000

var _server: TCPServer = null
var _port: int = DEFAULT_PORT
var _clients: Array[StreamPeerTCP] = []
var _buffers: Dictionary = {}
var _busy_clients: Dictionary = {}


func _enter_tree() -> void:
	var env_port := OS.get_environment("GODOT_MCP_BRIDGE_PORT").strip_edges()
	if env_port.is_valid_int():
		_port = clampi(env_port.to_int(), 1024, 65535)

	_server = TCPServer.new()
	var err := _server.listen(_port, BIND_HOST)
	if err != OK:
		push_warning("[godot_mcp_bridge] Failed to listen on %s:%d (error %d)" % [BIND_HOST, _port, err])
		_server = null
		return
	print("[godot_mcp_bridge] Editor bridge listening on %s:%d" % [BIND_HOST, _port])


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
				push_warning("[godot_mcp_bridge] Timed out sending TCP payload (%d/%d bytes)" % [offset, total])
				return false
			OS.delay_msec(2)
		else:
			push_warning("[godot_mcp_bridge] TCP send failed with error %d" % err)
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
			return {
				"ok": true,
				"data": {
					"bridge_version": "0.2.0",
					"port": _port,
					"engine_version": Engine.get_version_info(),
				},
			}
		"get_editor_state":
			var edited_root := EditorInterface.get_edited_scene_root()
			var selection := EditorInterface.get_selection()
			var selected_paths: Array = []
			if selection != null:
				for node in selection.get_selected_nodes():
					if edited_root != null and (node == edited_root or edited_root.is_ancestor_of(node)):
						selected_paths.append("." if node == edited_root else str(edited_root.get_path_to(node)))
					else:
						selected_paths.append(str(node.get_path()))

			return {
				"ok": true,
				"data": {
					"open_scenes": Array(EditorInterface.get_open_scenes()),
					"current_scene_path": edited_root.scene_file_path if edited_root != null else null,
					"current_scene_root": str(edited_root.name) if edited_root != null else null,
					"selected_node_paths": selected_paths,
					"is_playing": EditorInterface.is_playing_scene(),
					"playing_scene": EditorInterface.get_playing_scene(),
				},
			}
		"reload_filesystem":
			EditorInterface.get_resource_filesystem().scan()
			var reload_scene := bool(params.get("reload_current_scene", false))
			var reloaded_path = null
			if reload_scene:
				var edited := EditorInterface.get_edited_scene_root()
				if edited != null and not edited.scene_file_path.is_empty():
					reloaded_path = edited.scene_file_path
					EditorInterface.reload_scene_from_path(reloaded_path)
			return {
				"ok": true,
				"data": {
					"rescanned": true,
					"reloaded_scene": reloaded_path,
				},
			}
		"open_scene":
			var scene_path := str(params.get("scene_path", "")).strip_edges()
			if scene_path.is_empty():
				return {"ok": false, "error": "params.scene_path is required for open_scene"}
			if not scene_path.begins_with("res://"):
				scene_path = "res://" + scene_path.trim_prefix("/")
			if not FileAccess.file_exists(scene_path):
				return {"ok": false, "error": "Scene file does not exist: " + scene_path}
			EditorInterface.open_scene_from_path(scene_path)
			return {"ok": true, "data": {"opened": scene_path}}
		"play_main_scene":
			EditorInterface.play_main_scene()
			return {"ok": true, "data": {"playing": "main"}}
		"play_current_scene":
			EditorInterface.play_current_scene()
			return {"ok": true, "data": {"playing": "current"}}
		"play_custom_scene":
			var scene_path := str(params.get("scene_path", "")).strip_edges()
			if scene_path.is_empty():
				return {"ok": false, "error": "params.scene_path is required for play_custom_scene"}
			if not scene_path.begins_with("res://"):
				scene_path = "res://" + scene_path.trim_prefix("/")
			if not FileAccess.file_exists(scene_path):
				return {"ok": false, "error": "Scene file does not exist: " + scene_path}
			EditorInterface.play_custom_scene(scene_path)
			return {"ok": true, "data": {"playing": scene_path}}
		"stop_playing":
			EditorInterface.stop_playing_scene()
			return {"ok": true, "data": {"stopped": true}}
		"capture_editor_screenshot":
			return await _capture_editor_screenshot(params)
		_:
			return {
				"ok": false,
				"error": "Unknown bridge command '%s'" % command,
			}


func _capture_editor_screenshot(params: Dictionary) -> Dictionary:
	var mode := str(params.get("viewport", "2d")).to_lower()
	var switch_screen := bool(params.get("switch_screen", true))
	var max_width := int(params.get("max_width", 0))

	if switch_screen:
		if mode == "2d":
			EditorInterface.set_main_screen_editor("2D")
		elif mode == "3d":
			EditorInterface.set_main_screen_editor("3D")

	var vp: Viewport = null
	match mode:
		"3d":
			vp = EditorInterface.get_editor_viewport_3d(0)
		"window":
			var base := EditorInterface.get_base_control()
			if base != null:
				vp = base.get_viewport()
		_:
			mode = "2d"
			vp = EditorInterface.get_editor_viewport_2d()

	if vp == null:
		return {"ok": false, "error": "Could not acquire editor %s viewport" % mode}

	if is_inside_tree():
		var prev_low_proc := OS.low_processor_usage_mode
		OS.low_processor_usage_mode = false
		var base := EditorInterface.get_base_control()
		if base != null:
			base.queue_redraw()
		await get_tree().process_frame
		await RenderingServer.frame_post_draw
		OS.low_processor_usage_mode = prev_low_proc

	var tex := vp.get_texture()
	if tex == null:
		return {"ok": false, "error": "Editor %s viewport has no texture" % mode}

	var img := tex.get_image()
	if img == null or img.is_empty():
		return {
			"ok": false,
			"error": "Captured image from editor %s viewport is empty. Try opening a scene or using viewport='window'." % mode,
		}

	if max_width > 0 and img.get_width() > max_width:
		var new_h := maxi(1, int(round(float(img.get_height()) * (float(max_width) / float(img.get_width())))))
		img.resize(max_width, new_h, Image.INTERPOLATE_BILINEAR)

	var png_bytes := img.save_png_to_buffer()
	if png_bytes.is_empty():
		return {"ok": false, "error": "Failed to encode editor viewport image as PNG"}

	return {
		"ok": true,
		"data": {
			"viewport": mode,
			"width": img.get_width(),
			"height": img.get_height(),
			"png_base64": Marshalls.raw_to_base64(png_bytes),
		},
	}
