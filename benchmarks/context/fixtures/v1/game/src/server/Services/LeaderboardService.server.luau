--!strict
-- LeaderboardService: global coin leaderboard backed by an OrderedDataStore.
-- Replaces src/server/Leaderboard.server.luau.
-- Synthetic benchmark fixture. Not a real game.

local DataStoreService = game:GetService("DataStoreService")
local Players = game:GetService("Players")
local ReplicatedStorage = game:GetService("ReplicatedStorage")

local Config = require(ReplicatedStorage.Shared.Config)
local DataService = require(script.Parent.DataService)

local TopCoins = DataStoreService:GetOrderedDataStore("TopCoins_v2")

local cached: { { userId: number, coins: number } } = {}

local LeaderboardService = {}

local function publishScores()
	for _, player in Players:GetPlayers() do
		local profile = DataService.getProfile(player)
		if profile then
			pcall(function()
				TopCoins:SetAsync(tostring(player.UserId), math.floor(profile.Data.Coins))
			end)
		end
	end
end

local function refresh()
	local ok, pages = pcall(function()
		return TopCoins:GetSortedAsync(false, Config.LEADERBOARD_SIZE)
	end)
	if not ok then
		warn("[Leaderboard] GetSortedAsync failed", pages)
		return
	end
	local entries = {}
	for _, entry in pages:GetCurrentPage() do
		table.insert(entries, { userId = tonumber(entry.key) :: number, coins = entry.value })
	end
	cached = entries
end

function LeaderboardService.top()
	return cached
end

task.spawn(function()
	while true do
		publishScores()
		refresh()
		task.wait(Config.LEADERBOARD_REFRESH)
	end
end)

return LeaderboardService
