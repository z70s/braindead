local RoundConfig = require("./RoundConfig")
local StageCatalog = require("./StageCatalog")

local CheckpointTracker = {}

function CheckpointTracker.new(course)
	return {
		course = course,
		players = {},
	}
end

function CheckpointTracker.reset(state, course)
	if course ~= nil then
		state.course = course
	end
	state.players = {}
end

function CheckpointTracker.registerPlayer(state, playerId, joinedAt)
	state.players[playerId] = {
		highestStage = 0,
		reachedAt = {},
		touchCount = 0,
		finished = false,
		finishedAt = nil,
		joinedAt = joinedAt or 0,
	}
	return state.players[playerId]
end

function CheckpointTracker.getProgress(state, playerId)
	return state.players[playerId]
end

function CheckpointTracker.getHighestStage(state, playerId)
	local progress = state.players[playerId]
	if not progress then
		return 0
	end
	return progress.highestStage
end

function CheckpointTracker.recordTouch(state, playerId, stageIndex, timestamp)
	local progress = state.players[playerId]
	if not progress then
		return false, 0, "unregistered"
	end

	local finishStage = StageCatalog.getFinishStage(state.course)
	if type(stageIndex) ~= "number" or stageIndex ~= math.floor(stageIndex) or stageIndex < 1 or stageIndex > finishStage then
		return false, progress.highestStage, "invalid_stage"
	end

	if progress.finished then
		return false, progress.highestStage, "already_finished"
	end

	if stageIndex <= progress.highestStage then
		return false, progress.highestStage, "not_advanced"
	end

	progress.highestStage = stageIndex
	progress.reachedAt[stageIndex] = timestamp
	progress.touchCount += 1

	if stageIndex == finishStage then
		progress.finished = true
		progress.finishedAt = timestamp
		return true, stageIndex, "finished"
	end

	return true, stageIndex, "advanced"
end

function CheckpointTracker.getRespawnTransform(state, playerId, heightOffset)
	local offset = if heightOffset ~= nil then heightOffset else RoundConfig.RESPAWN_HEIGHT_OFFSET
	local highestStage = CheckpointTracker.getHighestStage(state, playerId)

	local baseSpawn = state.course.startSpawn
	if highestStage > 0 then
		local checkpoint = StageCatalog.getCheckpoint(state.course, highestStage)
		if checkpoint then
			baseSpawn = checkpoint.spawn
		end
	end

	local transform = StageCatalog.cloneTransform(baseSpawn, offset)
	transform.stage = highestStage
	return transform
end

return CheckpointTracker
