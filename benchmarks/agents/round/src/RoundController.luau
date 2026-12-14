local RoundConfig = require("./RoundConfig")
local StageCatalog = require("./StageCatalog")
local CheckpointTracker = require("./CheckpointTracker")
local RespawnCoordinator = require("./RespawnCoordinator")
local RewardCalculator = require("./RewardCalculator")
local LeaderboardLedger = require("./LeaderboardLedger")

local RoundController = {}
RoundController.__index = RoundController

local function sortedKeys(map)
	local keys = {}
	for key in pairs(map) do
		table.insert(keys, key)
	end
	table.sort(keys)
	return keys
end

function RoundController.new(ledger)
	local self = setmetatable({
		ledger = ledger or LeaderboardLedger.new(),
		phase = RoundConfig.Phases.Lobby,
		roundNumber = 0,
		course = nil,
		tracker = nil,
		respawns = RespawnCoordinator.new(),
		roster = {},
		participants = {},
		spectators = {},
		finishOrder = {},
		startedAt = nil,
		endsAt = nil,
		countdownEndsAt = nil,
		intermissionEndsAt = nil,
		lastSummary = nil,
	}, RoundController)
	return self
end

function RoundController:addPlayer(playerId)
	self.roster[playerId] = true
	LeaderboardLedger.ensureProfile(self.ledger, playerId)

	if self.phase == RoundConfig.Phases.Active and not self.participants[playerId] then
		self.spectators[playerId] = true
	end
end

function RoundController:removePlayer(playerId)
	self.roster[playerId] = nil
end

function RoundController:getRosterCount()
	local count = 0
	for _ in pairs(self.roster) do
		count += 1
	end
	return count
end

function RoundController:startCountdown(courseId, now)
	if self.phase ~= RoundConfig.Phases.Lobby then
		return false, "not_in_lobby"
	end

	local course = StageCatalog.getCourse(courseId)
	if not course then
		return false, "unknown_course"
	end

	if self:getRosterCount() < RoundConfig.MIN_PLAYERS then
		return false, "insufficient_players"
	end

	self.course = course
	self.phase = RoundConfig.Phases.Countdown
	self.countdownEndsAt = now + RoundConfig.COUNTDOWN_SECONDS
	return true, "countdown_started"
end

function RoundController:beginActiveRound(now)
	self.roundNumber += 1
	self.phase = RoundConfig.Phases.Active
	self.startedAt = now
	self.endsAt = now + RoundConfig.ROUND_DURATION_SECONDS
	self.countdownEndsAt = nil
	self.finishOrder = {}
	self.participants = {}
	self.spectators = {}

	self.tracker = CheckpointTracker.new(self.course)
	RespawnCoordinator.reset(self.respawns)

	for _, playerId in ipairs(sortedKeys(self.roster)) do
		self.participants[playerId] = true
		CheckpointTracker.registerPlayer(self.tracker, playerId, now)
		RespawnCoordinator.registerPlayer(self.respawns, playerId, now)
	end
end

function RoundController:allParticipantsFinished()
	local participantCount = 0
	for playerId in pairs(self.participants) do
		participantCount += 1
		local progress = CheckpointTracker.getProgress(self.tracker, playerId)
		if not progress or not progress.finished then
			return false
		end
	end
	return participantCount > 0
end

function RoundController:onCheckpointTouch(playerId, stageIndex, now)
	if self.phase ~= RoundConfig.Phases.Active then
		return false, 0, "round_not_active"
	end
	if not self.participants[playerId] then
		return false, 0, "not_participant"
	end

	local respawnRecord = RespawnCoordinator.getRecord(self.respawns, playerId)
	if respawnRecord and respawnRecord.pendingRespawn then
		return false, CheckpointTracker.getHighestStage(self.tracker, playerId), "respawning"
	end

	local changed, currentStage, status = CheckpointTracker.recordTouch(self.tracker, playerId, stageIndex, now)
	if changed and status == "finished" then
		table.insert(self.finishOrder, playerId)
	end
	return changed, currentStage, status
end

function RoundController:onPlayerFallOut(playerId, now)
	return RespawnCoordinator.handleFallOut(self.respawns, playerId, now, self.tracker, self.phase)
end

function RoundController:onPlayerHazardHit(playerId, now)
	return RespawnCoordinator.handleHazardHit(self.respawns, playerId, now, self.tracker, self.phase)
end

function RoundController:endRound(now)
	if self.phase ~= RoundConfig.Phases.Active then
		return nil
	end

	self.phase = RoundConfig.Phases.Intermission
	self.intermissionEndsAt = now + RoundConfig.INTERMISSION_SECONDS

	local placements = {}
	for index, playerId in ipairs(self.finishOrder) do
		placements[playerId] = index
	end

	local combinedIds = {}
	local seen = {}
	for _, playerId in ipairs(sortedKeys(self.participants)) do
		seen[playerId] = true
		table.insert(combinedIds, playerId)
	end
	for _, playerId in ipairs(sortedKeys(self.spectators)) do
		if not seen[playerId] then
			seen[playerId] = true
			table.insert(combinedIds, playerId)
		end
	end
	table.sort(combinedIds)

	local entries = {}
	for _, playerId in ipairs(combinedIds) do
		if self.participants[playerId] then
			local progress = CheckpointTracker.getProgress(self.tracker, playerId)
			local respawnRecord = RespawnCoordinator.getRecord(self.respawns, playerId)
			local finishDuration = nil
			if progress and progress.finished and progress.finishedAt ~= nil then
				finishDuration = progress.finishedAt - self.startedAt
			end

			table.insert(entries, {
				playerId = playerId,
				isParticipant = true,
				checkpointsReached = if progress then progress.highestStage else 0,
				finished = if progress then progress.finished else false,
				placement = placements[playerId],
				finishDuration = finishDuration,
				deaths = if respawnRecord then respawnRecord.deaths else 0,
				winStreak = LeaderboardLedger.getWinStreak(self.ledger, playerId),
			})
		else
			table.insert(entries, {
				playerId = playerId,
				isParticipant = false,
				checkpointsReached = 0,
				finished = false,
				placement = nil,
				finishDuration = nil,
				deaths = 0,
				winStreak = 0,
			})
		end
	end

	local rewards = RewardCalculator.calculateRoundRewards(entries, self.course)
	local outcomes = {}
	for _, entry in ipairs(entries) do
		local reward = rewards[entry.playerId]
		table.insert(outcomes, {
			playerId = entry.playerId,
			isParticipant = entry.isParticipant,
			checkpointsReached = entry.checkpointsReached,
			finished = entry.finished,
			placement = entry.placement,
			finishDuration = entry.finishDuration,
			deaths = entry.deaths,
			coins = reward.coins,
			xp = reward.xp,
			streakMultiplier = reward.streakMultiplier,
		})
	end

	LeaderboardLedger.recordRoundOutcome(self.ledger, self.course.id, outcomes)

	local summary = {
		roundNumber = self.roundNumber,
		courseId = self.course.id,
		endedAt = now,
		finishOrder = self.finishOrder,
		rewards = rewards,
		outcomes = outcomes,
		standings = LeaderboardLedger.getStandings(self.ledger),
	}
	self.lastSummary = summary
	return summary
end

function RoundController:step(now)
	local respawned = {}
	local summary = nil

	if self.phase == RoundConfig.Phases.Countdown and self.countdownEndsAt ~= nil and now >= self.countdownEndsAt then
		self:beginActiveRound(now)
	elseif self.phase == RoundConfig.Phases.Active then
		respawned = RespawnCoordinator.processRespawns(self.respawns, now, self.tracker)
		if self:allParticipantsFinished() or (self.endsAt ~= nil and now >= self.endsAt) then
			summary = self:endRound(now)
		end
	elseif self.phase == RoundConfig.Phases.Intermission and self.intermissionEndsAt ~= nil and now >= self.intermissionEndsAt then
		self.phase = RoundConfig.Phases.Lobby
		self.course = nil
		self.tracker = nil
		self.participants = {}
		self.spectators = {}
		self.finishOrder = {}
		self.startedAt = nil
		self.endsAt = nil
		self.intermissionEndsAt = nil
	end

	return {
		phase = self.phase,
		respawned = respawned,
		summary = summary,
	}
end

return RoundController
