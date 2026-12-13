--!strict
-- DailyRewards: login streak rewards. Work in progress, see handoff note.
-- Synthetic benchmark fixture. Not a real game.

local ReplicatedStorage = game:GetService("ReplicatedStorage")

local Remotes = require(ReplicatedStorage.Shared.Remotes)
local Config = require(ReplicatedStorage.Shared.Config)
local DataService = require(script.Parent.DataService)

local CLAIM_COOLDOWN_HOURS = 20
local STREAK_RESET_HOURS = 48
local HOUR = 3600

local DailyRewards = {}

local function rewardFor(day: number): number
	local list = Config.DAILY_REWARDS
	return list[((day - 1) % #list) + 1]
end

local function onClaim(player: Player)
	local profile = DataService.getProfile(player)
	if not profile then
		return
	end
	local streak = profile.Data.Streak
	local now = os.time()
	local since = now - streak.lastClaim
	if since < CLAIM_COOLDOWN_HOURS * HOUR then
		return
	end
	if since > STREAK_RESET_HOURS * HOUR then
		streak.day = 0
	end
	streak.day += 1
	streak.lastClaim = now
	profile.Data.Coins += rewardFor(streak.day)
	profile.dirty = true
	-- TODO: notify the client with the next reward and the reset time.
end

function DailyRewards.start()
	Remotes.ClaimDailyReward.OnServerEvent:Connect(onClaim)
end

return DailyRewards
