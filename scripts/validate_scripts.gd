extends SceneTree


func _fail(message: String) -> void:
	printerr("[godot_mcp_validate] ERROR: " + message)
	quit(1)


func _initialize() -> void:
	var user_args: PackedStringArray = OS.get_cmdline_user_args()
	if user_args.size() < 2:
		_fail("Usage: -- <input_json_path> <output_json_path>")
		return

	var input_path: String = user_args[0]
	var output_path: String = user_args[1]

	var raw := FileAccess.get_file_as_string(input_path)
	if raw.is_empty() and FileAccess.get_open_error() != OK:
		_fail("Failed to read input JSON file: " + input_path)
		return

	var json := JSON.new()
	var parse_err := json.parse(raw)
	if parse_err != OK:
		_fail("Failed to parse input JSON at line %d: %s" % [json.get_error_line(), json.get_error_message()])
		return

	var parsed = json.get_data()
	if not (parsed is Dictionary):
		_fail("Input JSON must be an object")
		return

	var req: Dictionary = parsed
	var raw_scripts = req.get("scripts", [])
	if not (raw_scripts is Array):
		_fail("Input JSON field 'scripts' must be an array")
		return

	var scripts: Array = raw_scripts
	var self_abs := ""
	var self_scr := get_script() as Script
	if self_scr != null and not self_scr.resource_path.is_empty():
		self_abs = ProjectSettings.globalize_path(self_scr.resource_path).replace("\\", "/")
	var results: Array = []

	for item in scripts:
		var res_path := str(item).strip_edges()
		printerr("@@MCP_VALIDATE_BEGIN@@" + res_path)
		var loaded := false
		var can_instantiate := false
		var is_abstract := false
		var load_error := ""

		if res_path.is_empty():
			load_error = "Empty script path"
		elif not FileAccess.file_exists(res_path):
			load_error = "Script file does not exist: " + res_path
		elif not self_abs.is_empty() and ProjectSettings.globalize_path(res_path).replace("\\", "/") == self_abs:
			loaded = true
			can_instantiate = true
		else:
			var res := ResourceLoader.load(res_path, "", ResourceLoader.CACHE_MODE_IGNORE)
			if res == null:
				load_error = "ResourceLoader.load() returned null for '%s'" % res_path
			elif not (res is Script):
				load_error = "Resource at '%s' is %s, not a Script" % [res_path, res.get_class()]
			else:
				loaded = true
				var scr := res as Script
				can_instantiate = scr.can_instantiate()
				if scr.has_method("is_abstract"):
					is_abstract = bool(scr.call("is_abstract"))

		printerr("@@MCP_VALIDATE_END@@" + res_path)
		results.append({
			"script": res_path,
			"loaded": loaded,
			"can_instantiate": can_instantiate,
			"is_abstract": is_abstract,
			"load_error": load_error,
		})

	var out_file := FileAccess.open(output_path, FileAccess.WRITE)
	if out_file == null:
		_fail("Failed to open output JSON file for writing: " + output_path)
		return

	out_file.store_string(JSON.stringify({"results": results}, "\t"))
	out_file.close()
	quit(0)
