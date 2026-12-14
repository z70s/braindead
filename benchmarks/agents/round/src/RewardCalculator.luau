local RoundConfig = require("./RoundConfig")

local RewardCalculator = {}

local function roundHalfUp(value)
	return math.floor(value + 0.5)
end

function RewardCalculator.getStreakMultiplier(streakCount)
	local normalizedStreak = if streakCount and streakCount > 0 then streakCount else 0
	local cappedStreak = math.min(normalizedStreak, RoundConfig.MAX_STREAK_STEPS)
	return 1 + cappedStreak * RoundConfig.STREAK_BONUS_PER_STEP
end

function RewardCalculator.calculatePlayerReward(entry, course)
	if not entry.isParticipant then
		return {
			playerId = entry.playerId,
			coins = 0,
			xp = 0,
			streakMultiplier = 1.0,
			mapMultiplier = if course and course.rewardMultiplier then course.rewardMultiplier else 1.0,
			breakdown = {
				baseCoins = 0,
				checkpointCoins = 0,
				placementCoins = 0,
				flawlessCoins = 0,
			},
		}
	end

	local checkpoints = if entry.checkpointsReached and entry.checkpointsReached > 0 then entry.checkpointsReached else 0
	local baseCoins = RoundConfig.PARTICIPATION_COINS
	local baseXp = RoundConfig.PARTICIPATION_XP
	local checkpointCoins = checkpoints * RoundConfig.COINS_PER_CHECKPOINT
	local checkpointXp = checkpoints * RoundConfig.XP_PER_CHECKPOINT

	local placementCoins = 0
	local placementXp = 0
	local flawlessCoins = 0
	local flawlessXp = 0
	local streakMultiplier = 1.0

	if entry.finished then
		placementCoins = RoundConfig.PLACEMENT_BONUS_COINS[entry.placement] or RoundConfig.DEFAULT_FINISHER_COINS
		placementXp = RoundConfig.PLACEMENT_BONUS_XP[entry.placement] or RoundConfig.DEFAULT_FINISHER_XP

		if (entry.deaths or 0) == 0 then
			flawlessCoins = RoundConfig.FLAWLESS_BONUS_COINS
			flawlessXp = RoundConfig.FLAWLESS_BONUS_XP
		end

		streakMultiplier = RewardCalculator.getStreakMultiplier(entry.winStreak or 0)
	end

	local mapMultiplier = if course and course.rewardMultiplier then course.rewardMultiplier else 1.0
	local subtotalCoins = baseCoins + checkpointCoins + placementCoins + flawlessCoins
	local subtotalXp = baseXp + checkpointXp + placementXp + flawlessXp

	return {
		playerId = entry.playerId,
		coins = roundHalfUp(subtotalCoins * mapMultiplier * streakMultiplier),
		xp = roundHalfUp(subtotalXp * mapMultiplier * streakMultiplier),
		streakMultiplier = streakMultiplier,
		mapMultiplier = mapMultiplier,
		breakdown = {
			baseCoins = baseCoins,
			checkpointCoins = checkpointCoins,
			placementCoins = placementCoins,
			flawlessCoins = flawlessCoins,
		},
	}
end

function RewardCalculator.calculateRoundRewards(entries, course)
	local results = {}
	for _, entry in ipairs(entries) do
		results[entry.playerId] = RewardCalculator.calculatePlayerReward(entry, course)
	end
	return results
end

return RewardCalculator
