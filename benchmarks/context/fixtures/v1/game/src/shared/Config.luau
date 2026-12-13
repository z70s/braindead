--!strict
-- Config: tunable constants shared by server and client.
-- Synthetic benchmark fixture. Not a real game.

local Config = {}

-- Profile persistence
Config.AUTOSAVE_INTERVAL = 120

-- Rounds
Config.ROUND_LENGTH = 180
Config.INTERMISSION = 20
Config.MIN_PLAYERS = 2

-- Daily rewards
Config.DAILY_REWARDS = { 50, 75, 100, 150, 200, 300, 500 }

-- Trading
Config.TRADE_CONFIRM_SECONDS = 5
Config.MAX_TRADE_SLOTS = 6

-- Shop
Config.ItemPrices = {
	speed_coil = 250,
	gravity_boots = 400,
	pet_food = 15,
	lucky_charm = 900,
}

-- Leaderboards
Config.LEADERBOARD_REFRESH = 60
Config.LEADERBOARD_SIZE = 50

return Config
