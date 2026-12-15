extends SceneTree

var _result_file: String = ""

func _init() -> void:
	var user_args: PackedStringArray = OS.get_cmdline_user_args()
	if user_args.size() < 3:
		printerr("[godot_operations] Usage: -- <operation> <params_json_path> <result_json_path>")
		quit(1)
		return

	var operation: String = user_args[0]
	var params_file: String = user_args[1]
	_result_file = user_args[2]

	var params_raw := FileAccess.get_file_as_string(params_file)
	if params_raw.is_empty() and FileAccess.get_open_error() != OK:
		_fail("Failed to read params file: " + params_file)
		return

	var json := JSON.new()
	var parse_err := json.parse(params_raw)
	if parse_err != OK:
		_fail("Failed to parse JSON params at line %d: %s" % [json.get_error_line(), json.get_error_message()])
		return

	var params = json.get_data()
	if not (params is Dictionary):
		_fail("Operation params must be a JSON object")
		return

	match operation:
		"create_scene":
			_op_create_scene(params)
		"inspect_scene":
			_op_inspect_scene(params)
		"add_node":
			_op_add_node(params)
		"update_node":
			_op_update_node(params)
		"delete_node":
			_op_delete_node(params)
		"instantiate_scene":
			_op_instantiate_scene(params)
		"connect_signal":
			_op_connect_signal(params)
		"load_sprite":
			_op_load_sprite(params)
		"save_scene":
			_op_save_scene(params)
		"export_mesh_library":
			_op_export_mesh_library(params)
		"get_uid":
			_op_get_uid(params)
		"resave_resources":
			_op_resave_resources(params)
		"configure_project_setting":
			_op_configure_project_setting(params)
		"add_input_action":
			_op_add_input_action(params)
		"get_class_docs":
			_op_get_class_docs(params)
		_:
			_fail("Unknown operation: " + operation)


func _succeed(data: Variant) -> void:
	_write_envelope({"ok": true, "data": data})
	quit(0)


func _fail(message: String, details: Variant = null) -> void:
	var envelope := {"ok": false, "error": message}
	if details != null:
		envelope["details"] = details
	_write_envelope(envelope)
	printerr("[godot_operations] ERROR: " + message)
	quit(1)


func _write_envelope(envelope: Dictionary) -> void:
	if _result_file.is_empty():
		return
	var f := FileAccess.open(_result_file, FileAccess.WRITE)
	if f == null:
		printerr("[godot_operations] Failed to open result file for writing: " + _result_file)
		return
	f.store_string(JSON.stringify(envelope, "\t"))
	f.close()


func _ensure_res_prefix(path: String) -> String:
	var p := path.strip_edges().replace("\\", "/")
	if p.begins_with("res://"):
		return p
	p = p.trim_prefix("/")
	return "res://" + p


func _ensure_parent_dir(res_path: String) -> Error:
	var base_dir := res_path.get_base_dir()
	if base_dir == "res://" or base_dir.is_empty():
		return OK
	var abs_dir := ProjectSettings.globalize_path(base_dir)
	if DirAccess.dir_exists_absolute(abs_dir):
		return OK
	return DirAccess.make_dir_recursive_absolute(abs_dir)


func _is_valid_identifier(name_str: String) -> bool:
	if name_str.is_empty():
		return false
	var regex := RegEx.new()
	if regex.compile("^[A-Za-z_][A-Za-z0-9_]*$") != OK:
		return false
	return regex.search(name_str) != null


func _instantiate_class_safe(class_name_str: String) -> Dictionary:
	if not _is_valid_identifier(class_name_str):
		return {"ok": false, "error": "Invalid Godot class name: '%s'" % class_name_str}

	if ClassDB.class_exists(class_name_str):
		if not ClassDB.can_instantiate(class_name_str):
			return {"ok": false, "error": "Class '%s' exists in ClassDB but cannot be instantiated (abstract/singleton)" % class_name_str}
		var obj = ClassDB.instantiate(class_name_str)
		if obj == null:
			return {"ok": false, "error": "ClassDB.instantiate() returned null for '%s'" % class_name_str}
		return {"ok": true, "object": obj}

	for global_class in ProjectSettings.get_global_class_list():
		if str(global_class.get("class", "")) == class_name_str:
			var script_path := str(global_class.get("path", ""))
			var script := ResourceLoader.load(script_path) as Script
			if script == null:
				return {"ok": false, "error": "Failed to load global class script '%s' at %s" % [class_name_str, script_path]}
			var instance = script.new()
			if instance == null:
				return {"ok": false, "error": "Failed to instantiate global class '%s'" % class_name_str}
			return {"ok": true, "object": instance}

	return {"ok": false, "error": "Unknown Godot class '%s' (not in ClassDB or global class_name registry)" % class_name_str}


func _resolve_node(scene_root: Node, raw_path: String) -> Node:
	var p := raw_path.strip_edges()
	if p.is_empty() or p == "." or p == "root" or p == "/root" or p == String(scene_root.name):
		return scene_root

	if p.begins_with("root/"):
		p = p.substr(5)
	elif p.begins_with("/root/"):
		p = p.substr(6)
	elif p.begins_with("./"):
		p = p.substr(2)
	elif p.begins_with(String(scene_root.name) + "/"):
		p = p.substr(String(scene_root.name).length() + 1)

	if p.is_empty() or p == ".":
		return scene_root

	return scene_root.get_node_or_null(NodePath(p))


func _relative_node_path(scene_root: Node, node: Node) -> String:
	if node == scene_root:
		return "."
	return str(scene_root.get_path_to(node))


func _load_scene_root(res_path: String) -> Dictionary:
	if not FileAccess.file_exists(res_path):
		return {"ok": false, "error": "Scene file does not exist: " + res_path}
	var packed := ResourceLoader.load(res_path) as PackedScene
	if packed == null:
		return {"ok": false, "error": "Failed to load PackedScene: " + res_path}
	var root := packed.instantiate()
	if root == null:
		return {"ok": false, "error": "Failed to instantiate PackedScene: " + res_path}
	return {"ok": true, "root": root}


func _extract_header_uid(res_path: String) -> int:
	if not FileAccess.file_exists(res_path):
		return ResourceUID.INVALID_ID
	var f := FileAccess.open(res_path, FileAccess.READ)
	if f == null:
		return ResourceUID.INVALID_ID
	var head := ""
	for _i in range(4):
		if f.eof_reached():
			break
		head += f.get_line() + "\n"
	f.close()
	var regex := RegEx.new()
	if regex.compile('uid="(uid://[A-Za-z0-9]+)"') != OK:
		return ResourceUID.INVALID_ID
	var m := regex.search(head)
	if m == null:
		return ResourceUID.INVALID_ID
	return ResourceUID.text_to_id(m.get_string(1))


func _pack_and_save_scene(scene_root: Node, save_res_path: String) -> Dictionary:
	var dir_err := _ensure_parent_dir(save_res_path)
	if dir_err != OK:
		return {"ok": false, "error": "Failed to create parent directory for '%s' (error %d)" % [save_res_path, dir_err]}

	# Preserve an existing scene UID when re-packing, or assign one on Godot 4.4+
	var existing_uid := ResourceLoader.get_resource_uid(save_res_path)
	if existing_uid == ResourceUID.INVALID_ID:
		existing_uid = _extract_header_uid(save_res_path)

	var packed := PackedScene.new()
	var pack_err := packed.pack(scene_root)
	if pack_err != OK:
		return {"ok": false, "error": "PackedScene.pack() failed with error code %d" % pack_err}

	var save_err := ResourceSaver.save(packed, save_res_path)
	if save_err != OK:
		return {"ok": false, "error": "ResourceSaver.save() failed for '%s' with error code %d" % [save_res_path, save_err]}

	var after_uid := _extract_header_uid(save_res_path)
	if after_uid == ResourceUID.INVALID_ID:
		var target_uid := existing_uid if existing_uid != ResourceUID.INVALID_ID else ResourceUID.create_id()
		ResourceSaver.set_uid(save_res_path, target_uid)

	return {"ok": true}


func _collect_property_types(target: Object) -> Dictionary:
	var types := {}
	for prop in target.get_property_list():
		var prop_name := str(prop.get("name", ""))
		if not prop_name.is_empty():
			types[prop_name] = int(prop.get("type", TYPE_NIL))
	return types


func _parse_variant_value(raw_val: Variant, expected_type: int) -> Dictionary:
	if raw_val == null:
		return {"ok": true, "value": null}

	if raw_val is Dictionary:
		var d: Dictionary = raw_val
		if d.has("type"):
			var t := str(d["type"])
			match t:
				"Vector2":
					return {"ok": true, "value": Vector2(float(d.get("x", 0.0)), float(d.get("y", 0.0)))}
				"Vector2i":
					return {"ok": true, "value": Vector2i(int(d.get("x", 0)), int(d.get("y", 0)))}
				"Vector3":
					return {"ok": true, "value": Vector3(float(d.get("x", 0.0)), float(d.get("y", 0.0)), float(d.get("z", 0.0)))}
				"Vector3i":
					return {"ok": true, "value": Vector3i(int(d.get("x", 0)), int(d.get("y", 0)), int(d.get("z", 0)))}
				"Vector4":
					return {"ok": true, "value": Vector4(float(d.get("x", 0.0)), float(d.get("y", 0.0)), float(d.get("z", 0.0)), float(d.get("w", 0.0)))}
				"Color":
					if d.has("hex") or d.has("html"):
						var html := str(d.get("hex", d.get("html", "#ffffff")))
						return {"ok": true, "value": Color.html(html)}
					return {"ok": true, "value": Color(float(d.get("r", 1.0)), float(d.get("g", 1.0)), float(d.get("b", 1.0)), float(d.get("a", 1.0)))}
				"Rect2":
					return {"ok": true, "value": Rect2(float(d.get("x", 0.0)), float(d.get("y", 0.0)), float(d.get("width", d.get("w", 0.0))), float(d.get("height", d.get("h", 0.0))))}
				"Rect2i":
					return {"ok": true, "value": Rect2i(int(d.get("x", 0)), int(d.get("y", 0)), int(d.get("width", d.get("w", 0))), int(d.get("height", d.get("h", 0))))}
				"NodePath":
					return {"ok": true, "value": NodePath(str(d.get("path", "")))}
				"Resource":
					var res_class := str(d.get("class", ""))
					if res_class.is_empty():
						return {"ok": false, "error": "Inline Resource descriptor requires a 'class' field"}
					var inst_res := _instantiate_class_safe(res_class)
					if not inst_res["ok"]:
						return inst_res
					var res_obj: Object = inst_res["object"]
					if not (res_obj is Resource):
						if res_obj is Node:
							res_obj.free()
						return {"ok": false, "error": "Inline Resource class '%s' must inherit Resource" % res_class}
					if d.has("properties") and d["properties"] is Dictionary:
						var sub_apply := _apply_properties(res_obj, d["properties"])
						if not sub_apply["ok"]:
							return sub_apply
					return {"ok": true, "value": res_obj}
		# Untyped dictionary hints based on expected property type
		if expected_type == TYPE_VECTOR2 and d.has("x") and d.has("y"):
			return {"ok": true, "value": Vector2(float(d["x"]), float(d["y"]))}
		if expected_type == TYPE_VECTOR2I and d.has("x") and d.has("y"):
			return {"ok": true, "value": Vector2i(int(d["x"]), int(d["y"]))}
		if expected_type == TYPE_VECTOR3 and d.has("x") and d.has("y") and d.has("z"):
			return {"ok": true, "value": Vector3(float(d["x"]), float(d["y"]), float(d["z"]))}
		if expected_type == TYPE_COLOR and (d.has("r") or d.has("hex") or d.has("html")):
			if d.has("hex") or d.has("html"):
				return {"ok": true, "value": Color.html(str(d.get("hex", d.get("html", "#ffffff"))))}
			return {"ok": true, "value": Color(float(d.get("r", 1.0)), float(d.get("g", 1.0)), float(d.get("b", 1.0)), float(d.get("a", 1.0)))}
		return {"ok": true, "value": d}

	if raw_val is Array:
		var arr: Array = raw_val
		if expected_type == TYPE_VECTOR2 and arr.size() >= 2:
			return {"ok": true, "value": Vector2(float(arr[0]), float(arr[1]))}
		if expected_type == TYPE_VECTOR2I and arr.size() >= 2:
			return {"ok": true, "value": Vector2i(int(arr[0]), int(arr[1]))}
		if expected_type == TYPE_VECTOR3 and arr.size() >= 3:
			return {"ok": true, "value": Vector3(float(arr[0]), float(arr[1]), float(arr[2]))}
		if expected_type == TYPE_VECTOR3I and arr.size() >= 3:
			return {"ok": true, "value": Vector3i(int(arr[0]), int(arr[1]), int(arr[2]))}
		if expected_type == TYPE_COLOR and arr.size() >= 3:
			var alpha := float(arr[3]) if arr.size() >= 4 else 1.0
			return {"ok": true, "value": Color(float(arr[0]), float(arr[1]), float(arr[2]), alpha)}
		if expected_type == TYPE_PACKED_STRING_ARRAY:
			var psa := PackedStringArray()
			for item in arr:
				psa.append(str(item))
			return {"ok": true, "value": psa}
		return {"ok": true, "value": arr}

	if raw_val is float or raw_val is int:
		if expected_type == TYPE_INT:
			return {"ok": true, "value": int(raw_val)}
		if expected_type == TYPE_FLOAT:
			return {"ok": true, "value": float(raw_val)}
		return {"ok": true, "value": raw_val}

	if raw_val is String:
		var s: String = raw_val
		if expected_type == TYPE_NODE_PATH:
			return {"ok": true, "value": NodePath(s)}
		if expected_type == TYPE_STRING_NAME:
			return {"ok": true, "value": StringName(s)}
		if expected_type == TYPE_COLOR:
			return {"ok": true, "value": Color.html(s)}
		if (s.begins_with("res://") or s.begins_with("uid://")) and expected_type != TYPE_STRING and expected_type != TYPE_STRING_NAME:
			var res := ResourceLoader.load(s)
			if res == null:
				return {"ok": false, "error": "Failed to load resource '%s'" % s}
			return {"ok": true, "value": res}
		return {"ok": true, "value": s}

	return {"ok": true, "value": raw_val}


func _apply_properties(target: Object, properties: Dictionary) -> Dictionary:
	var prop_types := _collect_property_types(target)
	var applied: Array = []
	var warnings: Array = []

	for prop_name in properties.keys():
		var expected_type := int(prop_types.get(prop_name, TYPE_NIL))
		var parsed := _parse_variant_value(properties[prop_name], expected_type)
		if not parsed["ok"]:
			return parsed

		if not prop_types.has(prop_name) and not str(prop_name).contains("/"):
			warnings.append("Property '%s' was not found in %s.get_property_list(); attempting set() anyway" % [prop_name, target.get_class()])

		target.set(prop_name, parsed["value"])
		applied.append(prop_name)

	return {"ok": true, "applied": applied, "warnings": warnings}


func _attach_script_if_given(node: Node, script_path: String) -> Dictionary:
	var res_path := _ensure_res_prefix(script_path)
	if not FileAccess.file_exists(res_path):
		return {"ok": false, "error": "Script file does not exist: " + res_path}
	var script := ResourceLoader.load(res_path) as Script
	if script == null:
		return {"ok": false, "error": "Failed to load script: " + res_path}
	node.set_script(script)
	return {"ok": true}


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


func _serialize_node_tree(scene_root: Node, node: Node, depth: int, max_depth: int, include_props: bool) -> Dictionary:
	var groups: Array = []
	for g in node.get_groups():
		var gs := str(g)
		if not gs.begins_with("_"):
			groups.append(gs)

	var script_path = null
	var scr = node.get_script()
	if scr is Script and not scr.resource_path.is_empty():
		script_path = scr.resource_path

	var connections: Array = []
	for sig in node.get_signal_list():
		var sig_name := str(sig["name"])
		for conn in node.get_signal_connection_list(sig_name):
			var flags := int(conn.get("flags", 0))
			if (flags & Object.CONNECT_PERSIST) != 0:
				var callable_obj: Callable = conn["callable"]
				var target_obj := callable_obj.get_object()
				var target_path := ""
				if target_obj is Node and (target_obj == scene_root or scene_root.is_ancestor_of(target_obj)):
					target_path = _relative_node_path(scene_root, target_obj)
				elif target_obj != null:
					target_path = str(target_obj)
				connections.append({
					"signal": sig_name,
					"target": target_path,
					"method": str(callable_obj.get_method()),
					"flags": flags,
				})

	var entry := {
		"name": str(node.name),
		"path": _relative_node_path(scene_root, node),
		"type": node.get_class(),
		"script": script_path,
		"groups": groups,
	}

	if node != scene_root and not node.scene_file_path.is_empty():
		entry["scene_file_path"] = node.scene_file_path

	if not connections.is_empty():
		entry["connections"] = connections

	if include_props:
		var important_names := {
			"position": true, "rotation": true, "rotation_degrees": true, "scale": true,
			"size": true, "offset_left": true, "offset_top": true, "offset_right": true, "offset_bottom": true,
			"visible": true, "modulate": true, "text": true, "texture": true, "shape": true,
			"mesh": true, "collision_layer": true, "collision_mask": true,
			"wait_time": true, "autostart": true, "one_shot": true,
		}
		var props := {}
		for prop in node.get_property_list():
			var pname := str(prop.get("name", ""))
			var usage := int(prop.get("usage", 0))
			if pname.is_empty() or pname == "script" or pname.begins_with("metadata/"):
				continue
			var is_script_var := (usage & PROPERTY_USAGE_SCRIPT_VARIABLE) != 0
			var is_storage := (usage & PROPERTY_USAGE_STORAGE) != 0
			if is_script_var or (is_storage and important_names.has(pname)):
				props[pname] = _serialize_variant(node.get(pname))
		if not props.is_empty():
			entry["properties"] = props

	var children_arr: Array = []
	if max_depth < 0 or depth < max_depth:
		for child in node.get_children():
			children_arr.append(_serialize_node_tree(scene_root, child, depth + 1, max_depth, include_props))
	entry["children"] = children_arr
	return entry


# ==============================================================================
# Operations
# ==============================================================================

func _op_create_scene(params: Dictionary) -> void:
	var scene_path := _ensure_res_prefix(str(params.get("scene_path", "")))
	if scene_path == "res://":
		_fail("scene_path is required")
		return

	var root_type := str(params.get("root_node_type", "Node2D"))
	var inst := _instantiate_class_safe(root_type)
	if not inst["ok"]:
		_fail(inst["error"])
		return

	var root_obj: Object = inst["object"]
	if not (root_obj is Node):
		_fail("Class '%s' is not a Node" % root_type)
		return
	var scene_root: Node = root_obj

	var default_name := scene_path.get_file().get_basename().to_pascal_case()
	if default_name.is_empty():
		default_name = root_type
	var root_name := str(params.get("root_node_name", default_name))
	if not root_name.is_empty():
		scene_root.name = root_name

	if params.has("script_path") and not str(params["script_path"]).is_empty():
		var scr_res := _attach_script_if_given(scene_root, str(params["script_path"]))
		if not scr_res["ok"]:
			scene_root.free()
			_fail(scr_res["error"])
			return

	var warnings: Array = []
	if params.has("properties") and params["properties"] is Dictionary:
		var apply_res := _apply_properties(scene_root, params["properties"])
		if not apply_res["ok"]:
			scene_root.free()
			_fail(apply_res["error"])
			return
		warnings = apply_res["warnings"]

	var save_res := _pack_and_save_scene(scene_root, scene_path)
	var final_name := str(scene_root.name)
	var final_type := scene_root.get_class()
	scene_root.free()

	if not save_res["ok"]:
		_fail(save_res["error"])
		return

	_succeed({
		"scene_path": scene_path,
		"root_node_name": final_name,
		"root_node_type": final_type,
		"warnings": warnings,
	})


func _op_inspect_scene(params: Dictionary) -> void:
	var scene_path := _ensure_res_prefix(str(params.get("scene_path", "")))
	var loaded := _load_scene_root(scene_path)
	if not loaded["ok"]:
		_fail(loaded["error"])
		return

	var scene_root: Node = loaded["root"]
	var max_depth := int(params.get("max_depth", -1))
	var include_props := bool(params.get("include_properties", true))
	var tree := _serialize_node_tree(scene_root, scene_root, 0, max_depth, include_props)
	scene_root.free()

	_succeed({
		"scene_path": scene_path,
		"tree": tree,
	})


func _op_add_node(params: Dictionary) -> void:
	var scene_path := _ensure_res_prefix(str(params.get("scene_path", "")))
	var loaded := _load_scene_root(scene_path)
	if not loaded["ok"]:
		_fail(loaded["error"])
		return
	var scene_root: Node = loaded["root"]

	var parent_path := str(params.get("parent_node_path", "."))
	var parent := _resolve_node(scene_root, parent_path)
	if parent == null:
		scene_root.free()
		_fail("Parent node not found at path '%s' in %s" % [parent_path, scene_path])
		return

	var node_type := str(params.get("node_type", ""))
	var inst := _instantiate_class_safe(node_type)
	if not inst["ok"]:
		scene_root.free()
		_fail(inst["error"])
		return
	var new_obj: Object = inst["object"]
	if not (new_obj is Node):
		scene_root.free()
		_fail("Class '%s' is not a Node" % node_type)
		return
	var new_node: Node = new_obj

	var node_name := str(params.get("node_name", ""))
	if node_name.is_empty():
		new_node.free()
		scene_root.free()
		_fail("node_name is required")
		return
	new_node.name = node_name

	if params.has("script_path") and not str(params["script_path"]).is_empty():
		var scr_res := _attach_script_if_given(new_node, str(params["script_path"]))
		if not scr_res["ok"]:
			new_node.free()
			scene_root.free()
			_fail(scr_res["error"])
			return

	var warnings: Array = []
	if params.has("properties") and params["properties"] is Dictionary:
		var apply_res := _apply_properties(new_node, params["properties"])
		if not apply_res["ok"]:
			new_node.free()
			scene_root.free()
			_fail(apply_res["error"])
			return
		warnings = apply_res["warnings"]

	if params.has("groups") and params["groups"] is Array:
		for g in params["groups"]:
			var g_str := str(g).strip_edges()
			if not g_str.is_empty():
				new_node.add_to_group(g_str, true)

	parent.add_child(new_node)
	new_node.owner = scene_root

	var rel_path := _relative_node_path(scene_root, new_node)
	var actual_name := str(new_node.name)
	var actual_type := new_node.get_class()

	var save_res := _pack_and_save_scene(scene_root, scene_path)
	scene_root.free()
	if not save_res["ok"]:
		_fail(save_res["error"])
		return

	_succeed({
		"scene_path": scene_path,
		"node_name": actual_name,
		"node_type": actual_type,
		"node_path": rel_path,
		"warnings": warnings,
	})


func _op_update_node(params: Dictionary) -> void:
	var scene_path := _ensure_res_prefix(str(params.get("scene_path", "")))
	var loaded := _load_scene_root(scene_path)
	if not loaded["ok"]:
		_fail(loaded["error"])
		return
	var scene_root: Node = loaded["root"]

	var node_path := str(params.get("node_path", "."))
	var target := _resolve_node(scene_root, node_path)
	if target == null:
		scene_root.free()
		_fail("Target node not found at path '%s' in %s" % [node_path, scene_path])
		return

	if params.has("new_name") and not str(params["new_name"]).is_empty():
		target.name = str(params["new_name"])

	if params.has("new_parent_path") and not str(params["new_parent_path"]).is_empty():
		if target == scene_root:
			scene_root.free()
			_fail("Cannot reparent the scene root node")
			return
		var new_parent := _resolve_node(scene_root, str(params["new_parent_path"]))
		if new_parent == null:
			scene_root.free()
			_fail("New parent node not found at path '%s'" % str(params["new_parent_path"]))
			return
		if target == new_parent or target.is_ancestor_of(new_parent):
			scene_root.free()
			_fail("Cannot reparent a node into itself or one of its descendants")
			return
		target.reparent(new_parent)
		target.owner = scene_root

	if params.has("script_path"):
		var sp := str(params["script_path"])
		if sp.is_empty():
			target.set_script(null)
		else:
			var scr_res := _attach_script_if_given(target, sp)
			if not scr_res["ok"]:
				scene_root.free()
				_fail(scr_res["error"])
				return

	var warnings: Array = []
	if params.has("properties") and params["properties"] is Dictionary:
		var apply_res := _apply_properties(target, params["properties"])
		if not apply_res["ok"]:
			scene_root.free()
			_fail(apply_res["error"])
			return
		warnings = apply_res["warnings"]

	if params.has("add_groups") and params["add_groups"] is Array:
		for g in params["add_groups"]:
			var gs := str(g).strip_edges()
			if not gs.is_empty():
				target.add_to_group(gs, true)

	if params.has("remove_groups") and params["remove_groups"] is Array:
		for g in params["remove_groups"]:
			var gs := str(g).strip_edges()
			if target.is_in_group(gs):
				target.remove_from_group(gs)

	var updated_path := _relative_node_path(scene_root, target)
	var save_res := _pack_and_save_scene(scene_root, scene_path)
	scene_root.free()
	if not save_res["ok"]:
		_fail(save_res["error"])
		return

	_succeed({
		"scene_path": scene_path,
		"node_path": updated_path,
		"warnings": warnings,
	})


func _op_delete_node(params: Dictionary) -> void:
	var scene_path := _ensure_res_prefix(str(params.get("scene_path", "")))
	var loaded := _load_scene_root(scene_path)
	if not loaded["ok"]:
		_fail(loaded["error"])
		return
	var scene_root: Node = loaded["root"]

	var node_path := str(params.get("node_path", ""))
	var target := _resolve_node(scene_root, node_path)
	if target == null:
		scene_root.free()
		_fail("Node not found at path '%s' in %s" % [node_path, scene_path])
		return
	if target == scene_root:
		scene_root.free()
		_fail("Cannot delete the scene root node")
		return

	var deleted_path := _relative_node_path(scene_root, target)
	var parent := target.get_parent()
	if parent != null:
		parent.remove_child(target)
	target.free()

	var save_res := _pack_and_save_scene(scene_root, scene_path)
	scene_root.free()
	if not save_res["ok"]:
		_fail(save_res["error"])
		return

	_succeed({
		"scene_path": scene_path,
		"deleted_node_path": deleted_path,
	})


func _op_instantiate_scene(params: Dictionary) -> void:
	var scene_path := _ensure_res_prefix(str(params.get("scene_path", "")))
	var child_scene_path := _ensure_res_prefix(str(params.get("child_scene_path", "")))
	if scene_path == child_scene_path:
		_fail("Cannot instantiate a scene inside itself: " + scene_path)
		return

	var loaded := _load_scene_root(scene_path)
	if not loaded["ok"]:
		_fail(loaded["error"])
		return
	var scene_root: Node = loaded["root"]

	var parent_path := str(params.get("parent_node_path", "."))
	var parent := _resolve_node(scene_root, parent_path)
	if parent == null:
		scene_root.free()
		_fail("Parent node not found at path '%s' in %s" % [parent_path, scene_path])
		return

	if not FileAccess.file_exists(child_scene_path):
		scene_root.free()
		_fail("Child scene file does not exist: " + child_scene_path)
		return

	var child_packed := ResourceLoader.load(child_scene_path) as PackedScene
	if child_packed == null:
		scene_root.free()
		_fail("Failed to load child PackedScene: " + child_scene_path)
		return

	var instance := child_packed.instantiate()
	if instance == null:
		scene_root.free()
		_fail("Failed to instantiate child PackedScene: " + child_scene_path)
		return

	if params.has("instance_name") and not str(params["instance_name"]).is_empty():
		instance.name = str(params["instance_name"])

	var warnings: Array = []
	if params.has("properties") and params["properties"] is Dictionary:
		var apply_res := _apply_properties(instance, params["properties"])
		if not apply_res["ok"]:
			instance.free()
			scene_root.free()
			_fail(apply_res["error"])
			return
		warnings = apply_res["warnings"]

	parent.add_child(instance)
	# Only the instanced root gets scene_root as owner so internal child nodes stay packed as an instance reference
	instance.owner = scene_root

	var rel_path := _relative_node_path(scene_root, instance)
	var save_res := _pack_and_save_scene(scene_root, scene_path)
	scene_root.free()
	if not save_res["ok"]:
		_fail(save_res["error"])
		return

	_succeed({
		"scene_path": scene_path,
		"child_scene_path": child_scene_path,
		"instance_path": rel_path,
		"warnings": warnings,
	})


func _op_connect_signal(params: Dictionary) -> void:
	var scene_path := _ensure_res_prefix(str(params.get("scene_path", "")))
	var loaded := _load_scene_root(scene_path)
	if not loaded["ok"]:
		_fail(loaded["error"])
		return
	var scene_root: Node = loaded["root"]

	var source_path := str(params.get("source_node_path", "."))
	var target_path := str(params.get("target_node_path", "."))
	var signal_name := str(params.get("signal_name", ""))
	var method_name := str(params.get("method_name", ""))
	var should_disconnect := bool(params.get("disconnect", false))
	var flags := int(params.get("flags", Object.CONNECT_PERSIST))
	if not should_disconnect:
		flags = flags | Object.CONNECT_PERSIST

	var source := _resolve_node(scene_root, source_path)
	if source == null:
		scene_root.free()
		_fail("Source node not found at path '%s'" % source_path)
		return

	var target := _resolve_node(scene_root, target_path)
	if target == null:
		scene_root.free()
		_fail("Target node not found at path '%s'" % target_path)
		return

	if not source.has_signal(signal_name):
		scene_root.free()
		_fail("Node '%s' (%s) does not have signal '%s'" % [source_path, source.get_class(), signal_name])
		return

	var callable := Callable(target, StringName(method_name))
	if should_disconnect:
		if not source.is_connected(signal_name, callable):
			scene_root.free()
			_fail("Signal '%s' on '%s' is not connected to '%s.%s'" % [signal_name, source_path, target_path, method_name])
			return
		source.disconnect(signal_name, callable)
	else:
		if source.is_connected(signal_name, callable):
			scene_root.free()
			_succeed({
				"scene_path": scene_path,
				"action": "already_connected",
				"signal": signal_name,
				"source": _relative_node_path(scene_root, source),
				"target": _relative_node_path(scene_root, target),
				"method": method_name,
			})
			return
		var conn_err := source.connect(signal_name, callable, flags)
		if conn_err != OK:
			scene_root.free()
			_fail("Failed to connect signal '%s' -> '%s': error %d" % [signal_name, method_name, conn_err])
			return

	var src_rel := _relative_node_path(scene_root, source)
	var tgt_rel := _relative_node_path(scene_root, target)
	var save_res := _pack_and_save_scene(scene_root, scene_path)
	scene_root.free()
	if not save_res["ok"]:
		_fail(save_res["error"])
		return

	_succeed({
		"scene_path": scene_path,
		"action": "disconnected" if should_disconnect else "connected",
		"signal": signal_name,
		"source": src_rel,
		"target": tgt_rel,
		"method": method_name,
	})


func _op_load_sprite(params: Dictionary) -> void:
	var scene_path := _ensure_res_prefix(str(params.get("scene_path", "")))
	var texture_path := _ensure_res_prefix(str(params.get("texture_path", "")))
	var node_path := str(params.get("node_path", "."))

	var loaded := _load_scene_root(scene_path)
	if not loaded["ok"]:
		_fail(loaded["error"])
		return
	var scene_root: Node = loaded["root"]

	var sprite_node := _resolve_node(scene_root, node_path)
	if sprite_node == null:
		scene_root.free()
		_fail("Node not found at path '%s' in %s" % [node_path, scene_path])
		return

	if not (sprite_node is Sprite2D or sprite_node is Sprite3D or sprite_node is TextureRect):
		var cls := sprite_node.get_class()
		scene_root.free()
		_fail("Node '%s' is of type '%s'; expected Sprite2D, Sprite3D, or TextureRect" % [node_path, cls])
		return

	if not FileAccess.file_exists(texture_path):
		scene_root.free()
		_fail("Texture file does not exist: " + texture_path)
		return

	var tex := ResourceLoader.load(texture_path) as Texture2D
	if tex == null:
		scene_root.free()
		_fail("Failed to load Texture2D '%s'. If this texture was recently added on disk, run 'import_resources' first so Godot creates its .import metadata." % texture_path)
		return

	sprite_node.set("texture", tex)
	var rel_path := _relative_node_path(scene_root, sprite_node)
	var save_res := _pack_and_save_scene(scene_root, scene_path)
	scene_root.free()
	if not save_res["ok"]:
		_fail(save_res["error"])
		return

	_succeed({
		"scene_path": scene_path,
		"node_path": rel_path,
		"texture_path": texture_path,
	})


func _op_save_scene(params: Dictionary) -> void:
	var scene_path := _ensure_res_prefix(str(params.get("scene_path", "")))
	var save_path := scene_path
	if params.has("new_path") and not str(params["new_path"]).is_empty():
		save_path = _ensure_res_prefix(str(params["new_path"]))

	var loaded := _load_scene_root(scene_path)
	if not loaded["ok"]:
		_fail(loaded["error"])
		return
	var scene_root: Node = loaded["root"]

	var save_res := _pack_and_save_scene(scene_root, save_path)
	scene_root.free()
	if not save_res["ok"]:
		_fail(save_res["error"])
		return

	_succeed({
		"source_scene_path": scene_path,
		"saved_scene_path": save_path,
	})


func _op_export_mesh_library(params: Dictionary) -> void:
	var scene_path := _ensure_res_prefix(str(params.get("scene_path", "")))
	var output_path := _ensure_res_prefix(str(params.get("output_path", "")))

	var loaded := _load_scene_root(scene_path)
	if not loaded["ok"]:
		_fail(loaded["error"])
		return
	var scene_root: Node = loaded["root"]

	var filter_names: Array = []
	if params.has("mesh_item_names") and params["mesh_item_names"] is Array:
		for n in params["mesh_item_names"]:
			filter_names.append(str(n))

	var mesh_library := MeshLibrary.new()
	var item_id := 0
	var exported_items: Array = []

	for child in scene_root.get_children():
		if not filter_names.is_empty() and not (str(child.name) in filter_names):
			continue

		var mesh_instance: MeshInstance3D = null
		if child is MeshInstance3D:
			mesh_instance = child
		else:
			for desc in child.get_children():
				if desc is MeshInstance3D:
					mesh_instance = desc
					break

		if mesh_instance == null or mesh_instance.mesh == null:
			continue

		mesh_library.create_item(item_id)
		mesh_library.set_item_name(item_id, str(child.name))
		mesh_library.set_item_mesh(item_id, mesh_instance.mesh)

		var shapes: Array = []
		for sub in child.get_children():
			if sub is CollisionShape3D and sub.shape != null:
				shapes.append(sub.shape)
				shapes.append(sub.transform)
		if not shapes.is_empty():
			mesh_library.set_item_shapes(item_id, shapes)

		exported_items.append(str(child.name))
		item_id += 1

	scene_root.free()

	if item_id == 0:
		_fail("No MeshInstance3D nodes with valid meshes found in " + scene_path)
		return

	var dir_err := _ensure_parent_dir(output_path)
	if dir_err != OK:
		_fail("Failed to create output directory for '%s' (error %d)" % [output_path, dir_err])
		return

	var save_err := ResourceSaver.save(mesh_library, output_path)
	if save_err != OK:
		_fail("Failed to save MeshLibrary '%s' (error %d)" % [output_path, save_err])
		return

	_succeed({
		"scene_path": scene_path,
		"output_path": output_path,
		"item_count": item_id,
		"items": exported_items,
	})


func _op_get_uid(params: Dictionary) -> void:
	var file_path := _ensure_res_prefix(str(params.get("file_path", "")))
	if not FileAccess.file_exists(file_path):
		_fail("File does not exist: " + file_path)
		return

	var uid_id := ResourceLoader.get_resource_uid(file_path)
	if uid_id == ResourceUID.INVALID_ID and (file_path.ends_with(".tscn") or file_path.ends_with(".tres")):
		uid_id = _extract_header_uid(file_path)

	var uid_text := ""
	if uid_id != ResourceUID.INVALID_ID:
		uid_text = ResourceUID.id_to_text(uid_id)

	var sidecar_path := file_path + ".uid"
	var sidecar_exists := FileAccess.file_exists(sidecar_path)
	var sidecar_uid := ""
	if sidecar_exists:
		sidecar_uid = FileAccess.get_file_as_string(sidecar_path).strip_edges()
		if uid_text.is_empty():
			uid_text = sidecar_uid
			if uid_id == ResourceUID.INVALID_ID and sidecar_uid.begins_with("uid://"):
				uid_id = ResourceUID.text_to_id(sidecar_uid)

	_succeed({
		"file_path": file_path,
		"uid": uid_text if not uid_text.is_empty() else null,
		"numeric_uid": uid_id if uid_id != ResourceUID.INVALID_ID else null,
		"has_uid": not uid_text.is_empty(),
		"sidecar_uid_file": sidecar_path if sidecar_exists else null,
	})


func _collect_files_by_ext(root_res: String, extensions: PackedStringArray) -> Array[String]:
	var found: Array[String] = []
	var dir := DirAccess.open(root_res)
	if dir == null:
		return found
	dir.list_dir_begin()
	var entry := dir.get_next()
	while not entry.is_empty():
		if dir.current_is_dir():
			if not entry.begins_with("."):
				found.append_array(_collect_files_by_ext(root_res + entry + "/", extensions))
		else:
			for ext in extensions:
				if entry.ends_with(ext):
					found.append(root_res + entry)
					break
		entry = dir.get_next()
	dir.list_dir_end()
	return found


func _op_resave_resources(_params: Dictionary) -> void:
	var scenes := _collect_files_by_ext("res://", PackedStringArray([".tscn", ".tres"]))
	var resaved_scenes := 0
	var scene_uids_assigned := 0
	var scene_errors: Array = []

	for path in scenes:
		var existing_uid := ResourceLoader.get_resource_uid(path)
		if existing_uid == ResourceUID.INVALID_ID:
			existing_uid = _extract_header_uid(path)
		var res := ResourceLoader.load(path)
		if res == null:
			scene_errors.append("Failed to load: " + path)
			continue
		var err := ResourceSaver.save(res, path)
		if err == OK:
			resaved_scenes += 1
			if _extract_header_uid(path) == ResourceUID.INVALID_ID:
				var uid_to_set := existing_uid if existing_uid != ResourceUID.INVALID_ID else ResourceUID.create_id()
				if ResourceSaver.set_uid(path, uid_to_set) == OK:
					scene_uids_assigned += 1
		else:
			scene_errors.append("Failed to save %s (error %d)" % [path, err])

	var scripts := _collect_files_by_ext("res://", PackedStringArray([".gd", ".gdshader", ".shader"]))
	var missing_uids := 0
	var generated_uids := 0
	var script_errors: Array = []

	for sp in scripts:
		var uid_path := sp + ".uid"
		if FileAccess.file_exists(uid_path):
			continue
		missing_uids += 1
		var uid_id := ResourceSaver.get_resource_id_for_path(sp, true)
		if uid_id == ResourceUID.INVALID_ID:
			uid_id = ResourceUID.create_id()
		var f := FileAccess.open(uid_path, FileAccess.WRITE)
		if f != null:
			f.store_string(ResourceUID.id_to_text(uid_id) + "\n")
			f.close()
			generated_uids += 1
		else:
			script_errors.append("Could not write UID file for: " + sp)

	_succeed({
		"scenes_and_resources_found": scenes.size(),
		"scenes_and_resources_resaved": resaved_scenes,
		"scene_uids_assigned": scene_uids_assigned,
		"scene_errors": scene_errors,
		"scripts_checked": scripts.size(),
		"missing_uids_found": missing_uids,
		"uids_generated": generated_uids,
		"script_errors": script_errors,
	})


func _op_configure_project_setting(params: Dictionary) -> void:
	var action := str(params.get("action", "")).strip_edges()
	var key := str(params.get("key", "")).strip_edges()

	match action:
		"get":
			if key.is_empty():
				_fail("key is required for 'get'")
				return
			if not ProjectSettings.has_setting(key):
				_succeed({"key": key, "exists": false, "value": null})
				return
			_succeed({"key": key, "exists": true, "value": _serialize_variant(ProjectSettings.get_setting(key))})
		"set":
			if key.is_empty():
				_fail("key is required for 'set'")
				return
			if not params.has("value"):
				_fail("value is required for 'set'")
				return
			var expected := TYPE_NIL
			if ProjectSettings.has_setting(key):
				expected = typeof(ProjectSettings.get_setting(key))
			var parsed := _parse_variant_value(params["value"], expected)
			if not parsed["ok"]:
				_fail(parsed["error"])
				return
			ProjectSettings.set_setting(key, parsed["value"])
			var err := ProjectSettings.save()
			if err != OK:
				_fail("ProjectSettings.save() failed with error %d" % err)
				return
			_succeed({"action": "set", "key": key, "value": _serialize_variant(ProjectSettings.get_setting(key))})
		"erase":
			if key.is_empty():
				_fail("key is required for 'erase'")
				return
			ProjectSettings.set_setting(key, null)
			var err := ProjectSettings.save()
			if err != OK:
				_fail("ProjectSettings.save() failed with error %d" % err)
				return
			_succeed({"action": "erase", "key": key})
		"list_section":
			var prefix := key
			if not prefix.is_empty() and not prefix.ends_with("/"):
				prefix += "/"
			var entries := {}
			for prop in ProjectSettings.get_property_list():
				var pname := str(prop.get("name", ""))
				if prefix.is_empty() or pname.begins_with(prefix):
					if ProjectSettings.has_setting(pname):
						entries[pname] = _serialize_variant(ProjectSettings.get_setting(pname))
			_succeed({"prefix": prefix, "settings": entries})
		"add_autoload":
			if key.is_empty():
				_fail("key (autoload singleton name) is required for 'add_autoload'")
				return
			if not _is_valid_identifier(key):
				_fail("Autoload name must be a valid identifier: '%s'" % key)
				return
			var spath := _ensure_res_prefix(str(params.get("singleton_path", "")))
			if spath == "res://" or not FileAccess.file_exists(spath):
				_fail("Autoload singleton_path does not exist: " + spath)
				return
			var enabled := bool(params.get("enabled", true))
			var val := ("*" + spath) if enabled else spath
			ProjectSettings.set_setting("autoload/" + key, val)
			var err := ProjectSettings.save()
			if err != OK:
				_fail("ProjectSettings.save() failed with error %d" % err)
				return
			_succeed({"action": "add_autoload", "name": key, "value": val})
		"remove_autoload":
			if key.is_empty():
				_fail("key (autoload singleton name) is required for 'remove_autoload'")
				return
			ProjectSettings.set_setting("autoload/" + key, null)
			var err := ProjectSettings.save()
			if err != OK:
				_fail("ProjectSettings.save() failed with error %d" % err)
				return
			_succeed({"action": "remove_autoload", "name": key})
		_:
			_fail("Unknown configure_project_setting action '%s'. Expected get, set, erase, list_section, add_autoload, or remove_autoload." % action)


func _parse_input_event_spec(spec: String) -> Dictionary:
	var trimmed := spec.strip_edges()
	var parts := trimmed.split(":", false)
	if parts.size() < 2:
		return {"ok": false, "error": "Invalid input event spec '%s'. Expected '<kind>:<value>' (e.g. 'key:W', 'key:Shift+Space', 'mouse:left', 'joypad_button:0', 'joypad_axis:0:+')" % spec}

	var kind := parts[0].to_lower()
	match kind:
		"key":
			var key_expr := parts[1]
			var tokens := key_expr.split("+", false)
			if tokens.is_empty():
				return {"ok": false, "error": "Empty key specification in '%s'" % spec}
			var ev := InputEventKey.new()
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
						return {"ok": false, "error": "Unknown key modifier '%s' in '%s'" % [tokens[i], spec]}
			var key_name := tokens[tokens.size() - 1]
			var keycode := OS.find_keycode_from_string(key_name)
			if keycode == KEY_NONE:
				return {"ok": false, "error": "Unknown Godot key name '%s' in '%s'" % [key_name, spec]}
			ev.keycode = keycode
			return {"ok": true, "event": ev}
		"mouse":
			var btn := parts[1].to_lower()
			var ev := InputEventMouseButton.new()
			match btn:
				"left":
					ev.button_index = MOUSE_BUTTON_LEFT
				"right":
					ev.button_index = MOUSE_BUTTON_RIGHT
				"middle":
					ev.button_index = MOUSE_BUTTON_MIDDLE
				"wheel_up":
					ev.button_index = MOUSE_BUTTON_WHEEL_UP
				"wheel_down":
					ev.button_index = MOUSE_BUTTON_WHEEL_DOWN
				"wheel_left":
					ev.button_index = MOUSE_BUTTON_WHEEL_LEFT
				"wheel_right":
					ev.button_index = MOUSE_BUTTON_WHEEL_RIGHT
				_:
					return {"ok": false, "error": "Unknown mouse button '%s' in '%s'" % [btn, spec]}
			return {"ok": true, "event": ev}
		"joypad_button":
			var ev := InputEventJoypadButton.new()
			ev.button_index = int(parts[1]) as JoyButton
			return {"ok": true, "event": ev}
		"joypad_axis":
			if parts.size() < 3:
				return {"ok": false, "error": "joypad_axis requires '<axis>:<+|->' in '%s'" % spec}
			var ev := InputEventJoypadMotion.new()
			ev.axis = int(parts[1]) as JoyAxis
			ev.axis_value = -1.0 if parts[2] == "-" else 1.0
			return {"ok": true, "event": ev}
		_:
			return {"ok": false, "error": "Unknown input event kind '%s'. Expected key, mouse, joypad_button, or joypad_axis." % kind}


func _op_add_input_action(params: Dictionary) -> void:
	var action_name := str(params.get("action_name", "")).strip_edges()
	if action_name.is_empty():
		_fail("action_name is required")
		return

	var setting_key := "input/" + action_name
	var remove := bool(params.get("remove", false))
	if remove:
		ProjectSettings.set_setting(setting_key, null)
		var err := ProjectSettings.save()
		if err != OK:
			_fail("ProjectSettings.save() failed with error %d" % err)
			return
		_succeed({"action": "removed", "action_name": action_name})
		return

	var deadzone := float(params.get("deadzone", 0.5))
	var replace := bool(params.get("replace", true))
	var existing_events: Array = []
	if not replace and ProjectSettings.has_setting(setting_key):
		var cur = ProjectSettings.get_setting(setting_key)
		if cur is Dictionary and cur.has("events") and cur["events"] is Array:
			existing_events = cur["events"].duplicate()

	var specs: Array = params.get("events", [])
	var added_specs: Array = []
	for spec_raw in specs:
		var parsed := _parse_input_event_spec(str(spec_raw))
		if not parsed["ok"]:
			_fail(parsed["error"])
			return
		existing_events.append(parsed["event"])
		added_specs.append(str(spec_raw))

	ProjectSettings.set_setting(setting_key, {
		"deadzone": deadzone,
		"events": existing_events,
	})
	var save_err := ProjectSettings.save()
	if save_err != OK:
		_fail("ProjectSettings.save() failed with error %d" % save_err)
		return

	_succeed({
		"action": "configured",
		"action_name": action_name,
		"deadzone": deadzone,
		"total_events": existing_events.size(),
		"events_added": added_specs,
	})


func _format_arg_type(arg: Dictionary) -> String:
	var cls := str(arg.get("class_name", ""))
	if not cls.is_empty():
		return cls
	var t := int(arg.get("type", TYPE_NIL))
	if t == TYPE_NIL:
		return "Variant"
	return type_string(t)


func _op_get_class_docs(params: Dictionary) -> void:
	var search := str(params.get("search", "")).strip_edges()
	var target_class := str(params.get("class_name", "")).strip_edges()

	if not search.is_empty() and target_class.is_empty():
		var needle := search.to_lower()
		var matches: Array = []
		for cls in ClassDB.get_class_list():
			if cls.to_lower().contains(needle):
				matches.append({
					"class_name": cls,
					"parent": str(ClassDB.get_parent_class(cls)),
					"can_instantiate": ClassDB.can_instantiate(cls),
				})
				if matches.size() >= 100:
					break
		_succeed({
			"query": search,
			"count": matches.size(),
			"classes": matches,
		})
		return

	if target_class.is_empty():
		_fail("Provide either 'class_name' (e.g. 'CharacterBody2D') or 'search' (e.g. 'TileMap')")
		return

	if not ClassDB.class_exists(target_class):
		_fail("Godot class '%s' does not exist in ClassDB. Try using 'search' to find the exact Godot 4 class name." % target_class)
		return

	var include_inherited := bool(params.get("include_inherited", false))
	var member_filter := str(params.get("member_filter", "")).strip_edges().to_lower()
	var no_inheritance := not include_inherited

	var inheritance_chain: Array = []
	var cur := target_class
	while not cur.is_empty():
		inheritance_chain.append(cur)
		cur = str(ClassDB.get_parent_class(cur))

	var methods_out: Array = []
	for m in ClassDB.class_get_method_list(target_class, no_inheritance):
		var mname := str(m.get("name", ""))
		if mname.begins_with("_") and member_filter.is_empty():
			continue
		if not member_filter.is_empty() and not mname.to_lower().contains(member_filter):
			continue
		var args_strs: Array = []
		for a in m.get("args", []):
			args_strs.append("%s: %s" % [str(a.get("name", "arg")), _format_arg_type(a)])
		var ret_type := _format_arg_type(m.get("return", {}))
		if ret_type == "Variant" and int(m.get("return", {}).get("type", TYPE_NIL)) == TYPE_NIL:
			ret_type = "void"
		methods_out.append("%s(%s) -> %s" % [mname, ", ".join(args_strs), ret_type])

	var properties_out: Array = []
	for p in ClassDB.class_get_property_list(target_class, no_inheritance):
		var pname := str(p.get("name", ""))
		var usage := int(p.get("usage", 0))
		if pname.is_empty() or (usage & PROPERTY_USAGE_GROUP) != 0 or (usage & PROPERTY_USAGE_CATEGORY) != 0 or (usage & PROPERTY_USAGE_SUBGROUP) != 0:
			continue
		if not member_filter.is_empty() and not pname.to_lower().contains(member_filter):
			continue
		properties_out.append({
			"name": pname,
			"type": _format_arg_type(p),
		})

	var signals_out: Array = []
	for s in ClassDB.class_get_signal_list(target_class, no_inheritance):
		var sname := str(s.get("name", ""))
		if not member_filter.is_empty() and not sname.to_lower().contains(member_filter):
			continue
		var args_strs: Array = []
		for a in s.get("args", []):
			args_strs.append("%s: %s" % [str(a.get("name", "arg")), _format_arg_type(a)])
		signals_out.append("%s(%s)" % [sname, ", ".join(args_strs)])

	var enums_out := {}
	for enum_name in ClassDB.class_get_enum_list(target_class, no_inheritance):
		var ename := str(enum_name)
		if not member_filter.is_empty() and not ename.to_lower().contains(member_filter):
			continue
		var consts := {}
		for cname in ClassDB.class_get_enum_constants(target_class, ename, no_inheritance):
			consts[str(cname)] = ClassDB.class_get_integer_constant(target_class, cname)
		enums_out[ename] = consts

	_succeed({
		"class_name": target_class,
		"parent_class": str(ClassDB.get_parent_class(target_class)),
		"inheritance_chain": inheritance_chain,
		"can_instantiate": ClassDB.can_instantiate(target_class),
		"include_inherited": include_inherited,
		"methods": methods_out,
		"properties": properties_out,
		"signals": signals_out,
		"enums": enums_out,
	})
