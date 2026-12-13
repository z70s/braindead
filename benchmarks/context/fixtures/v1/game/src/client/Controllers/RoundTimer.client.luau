--!strict
-- RoundTimer: shows the remaining round time in the HUD.
-- Synthetic benchmark fixture. Not a real game.

local Players = game:GetService("Players")
local ReplicatedStorage = game:GetService("ReplicatedStorage")
local RunService = game:GetService("RunService")

local Remotes = require(ReplicatedStorage.Shared.Remotes)

local player = Players.LocalPlayer
local hud = player:WaitForChild("PlayerGui"):WaitForChild("HUD")
local label = hud:WaitForChild("RoundTimer") :: TextLabel

local state = "waiting"
local endsAt = 0

Remotes.RoundStateChanged.OnClientEvent:Connect(function(newState: string, newEndsAt: number)
	state = newState
	endsAt = newEndsAt
end)

local function format(seconds: number): string
	seconds = math.max(0, math.floor(seconds))
	return string.format("%d:%02d", seconds // 60, seconds % 60)
end

RunService.RenderStepped:Connect(function()
	if state == "round" or state == "intermission" then
		-- Do not use os.time() or tick() here: client clocks drift from the server.
		local remaining = endsAt - workspace:GetServerTimeNow()
		label.Text = format(remaining)
	else
		label.Text = ""
	end
end)
