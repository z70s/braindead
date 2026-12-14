local RoundConfig = require("./RoundConfig")
local CheckpointTracker = require("./CheckpointTracker")

local RespawnCoordinator = {}

function RespawnCoordinator.new()
	return {
		records = {},
	}
end

function RespawnCoordinator.reset(state)
	state.records = {}
end

function RespawnCoordinator.registerPlayer(state, playerId, spawnTime)
	local initialTime = spawnTime or 0
	state.records[playerId] = {
		deaths = 0,
		pendingRespawn = false,
		diedAt = nil,
		respawnAt = nil,
		protectedUntil = initialTime + RoundConfig.SPAWN_PROTECTION_SECONDS,
		lastSpawn = nil,
		respawnCount = 0,
	}
	return state.records[playerId]
end

function RespawnCoordinator.getRecord(state, playerId)
	return state.records[playerId]
end

function RespawnCoordinator.isSpawnProtected(state, playerId, now)
	local record = state.records[playerId]
	if not record then
		return false
	end
	return now < record.protectedUntil
end

local function scheduleRespawn(state, playerId, now, tracker, phase, respectProtection)
	if phase ~= RoundConfig.Phases.Active then
		return { scheduled = false, reason = "round_not_active" }
	end

	local record = state.records[playerId]
	if not record then
		return { scheduled = false, reason = "unregistered" }
	end

	local progress = CheckpointTracker.getProgress(tracker, playerId)
	if not progress or progress.finished then
		return { scheduled = false, reason = "ineligible" }
	end

	if record.pendingRespawn then
		return { scheduled = false, reason = "already_respawning" }
	end

	if respectProtection and now < record.protectedUntil then
		return { scheduled = false, reason = "spawn_protected" }
	end

	record.deaths += 1
	record.pendingRespawn = true
	record.diedAt = now
	record.respawnAt = now + RoundConfig.RESPAWN_DELAY_SECONDS

	return {
		scheduled = true,
		reason = "scheduled",
		respawnAt = record.respawnAt,
		deaths = record.deaths,
	}
end

function RespawnCoordinator.handleFallOut(state, playerId, now, tracker, phase)
	return scheduleRespawn(state, playerId, now, tracker, phase, false)
end

function RespawnCoordinator.handleHazardHit(state, playerId, now, tracker, phase)
	return scheduleRespawn(state, playerId, now, tracker, phase, true)
end

function RespawnCoordinator.processRespawns(state, now, tracker)
	local playerIds = {}
	for playerId in pairs(state.records) do
		table.insert(playerIds, playerId)
	end
	table.sort(playerIds)

	local completed = {}
	for _, playerId in ipairs(playerIds) do
		local record = state.records[playerId]
		if record.pendingRespawn and record.respawnAt ~= nil and now >= record.respawnAt then
			local spawnTransform = CheckpointTracker.getRespawnTransform(
				tracker,
				playerId,
				RoundConfig.RESPAWN_HEIGHT_OFFSET
			)
			record.pendingRespawn = false
			record.respawnAt = nil
			record.lastSpawn = spawnTransform
			record.respawnCount += 1
			record.protectedUntil = now + RoundConfig.SPAWN_PROTECTION_SECONDS

			table.insert(completed, {
				playerId = playerId,
				spawn = spawnTransform,
				protectedUntil = record.protectedUntil,
			})
		end
	end

	return completed
end

return RespawnCoordinator
