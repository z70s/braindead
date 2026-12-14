local RoundConfig = {}

RoundConfig.Phases = {
	Lobby = "Lobby",
	Countdown = "Countdown",
	Active = "Active",
	Intermission = "Intermission",
}

RoundConfig.MIN_PLAYERS = 1
RoundConfig.COUNTDOWN_SECONDS = 5
RoundConfig.ROUND_DURATION_SECONDS = 120
RoundConfig.INTERMISSION_SECONDS = 8

RoundConfig.RESPAWN_DELAY_SECONDS = 3.0
RoundConfig.SPAWN_PROTECTION_SECONDS = 2.5
RoundConfig.RESPAWN_HEIGHT_OFFSET = 3.0

RoundConfig.PARTICIPATION_COINS = 25
RoundConfig.PARTICIPATION_XP = 15
RoundConfig.COINS_PER_CHECKPOINT = 15
RoundConfig.XP_PER_CHECKPOINT = 10
RoundConfig.FLAWLESS_BONUS_COINS = 40
RoundConfig.FLAWLESS_BONUS_XP = 25

RoundConfig.PLACEMENT_BONUS_COINS = {
	[1] = 100,
	[2] = 60,
	[3] = 35,
}
RoundConfig.DEFAULT_FINISHER_COINS = 20

RoundConfig.PLACEMENT_BONUS_XP = {
	[1] = 60,
	[2] = 40,
	[3] = 25,
}
RoundConfig.DEFAULT_FINISHER_XP = 15

RoundConfig.STREAK_BONUS_PER_STEP = 0.10
RoundConfig.MAX_STREAK_STEPS = 5

return RoundConfig
