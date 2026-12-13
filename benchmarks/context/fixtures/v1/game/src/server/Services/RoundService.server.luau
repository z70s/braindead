--!strict
-- RoundService: intermission, round timer and round end.
-- Synthetic benchmark fixture. Not a real game.

local Players = game:GetService("Players")
local ReplicatedStorage = game:GetService("ReplicatedStorage")

local Remotes = require(ReplicatedStorage.Shared.Remotes)
local Config = require(ReplicatedStorage.Shared.Config)

local RoundService = {}

local function broadcast(state: string, endsAt: number)
	-- endsAt uses the server clock; clients compare it with GetServerTimeNow.
	Remotes.RoundStateChanged:FireAllClients(state, endsAt)
	workspace:SetAttribute("RoundState", state)
	workspace:SetAttribute("RoundEndsAt", endsAt)
end

local function waitForPlayers()
	while #Players:GetPlayers() < Config.MIN_PLAYERS do
		broadcast("waiting", 0)
		task.wait(2)
	end
end

local function runRound()
	local intermissionEnd = workspace:GetServerTimeNow() + Config.INTERMISSION
	broadcast("intermission", intermissionEnd)
	task.wait(Config.INTERMISSION)

	local roundEnd = workspace:GetServerTimeNow() + Config.ROUND_LENGTH
	broadcast("round", roundEnd)
	while workspace:GetServerTimeNow() < roundEnd do
		task.wait(1)
	end
	broadcast("ended", 0)
end

task.spawn(function()
	while true do
		waitForPlayers()
		runRound()
	end
end)

return RoundService
