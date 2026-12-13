--!strict
-- DataService: player profiles with a session lock.
-- Synthetic benchmark fixture. Not a real game.

local DataStoreService = game:GetService("DataStoreService")
local Players = game:GetService("Players")
local ReplicatedStorage = game:GetService("ReplicatedStorage")

local Config = require(ReplicatedStorage.Shared.Config)

local ProfileStore = DataStoreService:GetDataStore("Profiles_v5")

local LOCK_TIMEOUT_SECONDS = 30
local LOCK_RETRY_DELAY = 3

local DEFAULT_DATA = {
	Coins = 0,
	Gems = 0,
	Items = {},
	OwnedPets = {},
	Streak = { day = 0, lastClaim = 0 },
}

export type Profile = { Data: typeof(DEFAULT_DATA), dirty: boolean }

local profiles: { [Player]: Profile } = {}
local DataService = {}

local function lockOwner(): string
	return game.JobId ~= "" and game.JobId or "studio"
end

local function acquire(userId: number)
	local key = "u_" .. userId
	local deadline = os.clock() + LOCK_TIMEOUT_SECONDS
	while true do
		local result
		local ok, err = pcall(function()
			result = ProfileStore:UpdateAsync(key, function(stored)
				stored = stored or { data = table.clone(DEFAULT_DATA) }
				local lock = stored.lock
				local expired = lock and os.time() - lock.at > LOCK_TIMEOUT_SECONDS
				if lock and lock.jobId ~= lockOwner() and not expired then
					return nil -- someone else holds it, keep waiting
				end
				stored.lock = { jobId = lockOwner(), at = os.time() }
				return stored
			end)
		end)
		if ok and result and result.lock and result.lock.jobId == lockOwner() then
			return result.data
		end
		if not ok then
			warn("[Data] lock attempt failed", err)
		end
		if os.clock() > deadline then
			return nil
		end
		task.wait(LOCK_RETRY_DELAY)
	end
end

local function release(player: Player, profile: Profile)
	local key = "u_" .. player.UserId
	pcall(function()
		ProfileStore:UpdateAsync(key, function(stored)
			stored = stored or {}
			stored.data = profile.Data
			if stored.lock and stored.lock.jobId == lockOwner() then
				stored.lock = nil
			end
			return stored
		end)
	end)
end

function DataService.getProfile(player: Player): Profile?
	return profiles[player]
end

local function onPlayerAdded(player: Player)
	local data = acquire(player.UserId)
	if not data then
		player:Kick("Your data is still in use on another server. Please rejoin in a minute.")
		return
	end
	profiles[player] = { Data = data, dirty = false }
end

local function onPlayerRemoving(player: Player)
	local profile = profiles[player]
	if profile then
		release(player, profile)
		profiles[player] = nil
	end
end

local function autosaveLoop()
	while true do
		task.wait(Config.AUTOSAVE_INTERVAL)
		for player, profile in profiles do
			-- One write per key per interval keeps us under the per-key write budget.
			release(player, profile)
			task.wait(0.5)
		end
	end
end

Players.PlayerAdded:Connect(onPlayerAdded)
Players.PlayerRemoving:Connect(onPlayerRemoving)
game:BindToClose(function()
	for player, profile in profiles do
		release(player, profile)
	end
end)
task.spawn(autosaveLoop)

return DataService
