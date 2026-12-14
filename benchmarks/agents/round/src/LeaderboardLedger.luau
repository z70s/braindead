local LeaderboardLedger = {}

function LeaderboardLedger.new()
	return {
		profiles = {},
	}
end

function LeaderboardLedger.ensureProfile(state, playerId)
	local profile = state.profiles[playerId]
	if not profile then
		profile = {
			playerId = playerId,
			coins = 0,
			xp = 0,
			roundsPlayed = 0,
			finishes = 0,
			wins = 0,
			winStreak = 0,
			bestWinStreak = 0,
			bestTimes = {},
		}
		state.profiles[playerId] = profile
	end
	return profile
end

function LeaderboardLedger.getProfile(state, playerId)
	return state.profiles[playerId]
end

function LeaderboardLedger.getWinStreak(state, playerId)
	local profile = state.profiles[playerId]
	if not profile then
		return 0
	end
	return profile.winStreak
end

function LeaderboardLedger.setWinStreak(state, playerId, streak)
	local profile = LeaderboardLedger.ensureProfile(state, playerId)
	local clamped = if streak and streak > 0 then math.floor(streak) else 0
	profile.winStreak = clamped
	if clamped > profile.bestWinStreak then
		profile.bestWinStreak = clamped
	end
	return profile.winStreak
end

function LeaderboardLedger.recordRoundOutcome(state, courseId, outcomes)
	for _, outcome in ipairs(outcomes) do
		local profile = LeaderboardLedger.ensureProfile(state, outcome.playerId)
		if outcome.isParticipant then
			profile.coins += outcome.coins or 0
			profile.xp += outcome.xp or 0
			profile.roundsPlayed += 1

			if outcome.finished then
				profile.finishes += 1
				if outcome.placement == 1 then
					profile.wins += 1
				end
				profile.winStreak += 1
				if profile.winStreak > profile.bestWinStreak then
					profile.bestWinStreak = profile.winStreak
				end
				if outcome.finishDuration ~= nil then
					local previousBest = profile.bestTimes[courseId]
					if previousBest == nil or outcome.finishDuration < previousBest then
						profile.bestTimes[courseId] = outcome.finishDuration
					end
				end
			else
				profile.winStreak = 0
			end
		end
	end
end

function LeaderboardLedger.getStandings(state)
	local standings = {}
	for _, profile in pairs(state.profiles) do
		table.insert(standings, {
			playerId = profile.playerId,
			wins = profile.wins,
			finishes = profile.finishes,
			coins = profile.coins,
			xp = profile.xp,
			winStreak = profile.winStreak,
			bestWinStreak = profile.bestWinStreak,
			roundsPlayed = profile.roundsPlayed,
		})
	end

	table.sort(standings, function(a, b)
		if a.wins ~= b.wins then
			return a.wins > b.wins
		end
		if a.coins ~= b.coins then
			return a.coins > b.coins
		end
		if a.xp ~= b.xp then
			return a.xp > b.xp
		end
		return a.playerId < b.playerId
	end)

	return standings
end

return LeaderboardLedger
