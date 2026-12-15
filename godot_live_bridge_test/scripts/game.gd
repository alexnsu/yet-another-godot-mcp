extends Node2D

var game_started: bool = false
var score: int = 0
var target_score: int = 2
var game_won: bool = false

@onready var score_label: Label = $UI/ScoreLabel
@onready var start_button: Button = $UI/StartButton


func _ready() -> void:
	_refresh_label()


func _on_start_button_pressed() -> void:
	game_started = true
	if start_button != null:
		start_button.visible = false
	_refresh_label()
	print("[CoinDash] Game started!")


func on_coin_collected(coin_name: String) -> void:
	if not game_started or game_won:
		return
	score += 1
	if score >= target_score:
		game_won = true
	_refresh_label()
	print("[CoinDash] Collected %s -> score=%d/%d won=%s" % [coin_name, score, target_score, str(game_won)])


func _refresh_label() -> void:
	if score_label == null:
		return
	if not game_started:
		score_label.text = "Press Start to Play | Score: %d / %d" % [score, target_score]
	elif game_won:
		score_label.text = "YOU WIN! Score: %d / %d" % [score, target_score]
	else:
		score_label.text = "Score: %d / %d" % [score, target_score]
