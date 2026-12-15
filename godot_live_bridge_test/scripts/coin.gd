extends Area2D

var _collected: bool = false


func _ready() -> void:
	body_entered.connect(_on_body_entered)


func _on_body_entered(body: Node) -> void:
	if _collected:
		return
	if body is CharacterBody2D:
		_collected = true
		var main := get_parent()
		if main != null and main.has_method("on_coin_collected"):
			main.call("on_coin_collected", str(name))
		queue_free()
