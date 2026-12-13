--!strict
-- AnalyticsService: batches custom funnel events for the Roblox analytics dashboard.
-- Synthetic benchmark fixture. Not a real game.

local AnalyticsService = game:GetService("AnalyticsService")
local Players = game:GetService("Players")

local Analytics = {}

local FUNNEL = "Onboarding"
local STEPS = { "Spawned", "OpenedShop", "BoughtFirstItem", "FinishedRound" }

function Analytics.step(player: Player, stepName: string)
	local index = table.find(STEPS, stepName)
	if not index then
		return
	end
	pcall(function()
		AnalyticsService:LogOnboardingFunnelStepEvent(player, index, stepName)
	end)
end

Players.PlayerAdded:Connect(function(player)
	Analytics.step(player, "Spawned")
end)

return Analytics
