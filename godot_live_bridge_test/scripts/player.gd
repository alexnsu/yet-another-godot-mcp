extends CharacterBody2D

const SPEED: float = 320.0
const JUMP_VELOCITY: float = -560.0
const GRAVITY: float = 1200.0


func _physics_process(delta: float) -> void:
	if not is_on_floor():
		velocity.y += GRAVITY * delta

	var main := get_parent()
	var can_move := main != null and bool(main.get("game_started")) and not bool(main.get("game_won"))

	if can_move:
		if Input.is_action_just_pressed("jump") and is_on_floor():
			velocity.y = JUMP_VELOCITY

		var direction := Input.get_axis("move_left", "move_right")
		if direction != 0.0:
			velocity.x = direction * SPEED
		else:
			velocity.x = move_toward(velocity.x, 0.0, SPEED)
	else:
		velocity.x = move_toward(velocity.x, 0.0, SPEED)

	move_and_slide()
