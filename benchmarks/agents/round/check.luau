local RoundConfig = require("./src/RoundConfig")
local StageCatalog = require("./src/StageCatalog")
local CheckpointTracker = require("./src/CheckpointTracker")
local RespawnCoordinator = require("./src/RespawnCoordinator")
local RewardCalculator = require("./src/RewardCalculator")
local LeaderboardLedger = require("./src/LeaderboardLedger")
local RoundController = require("./src/RoundController")

local checksPassed = 0

local function fail(message)
	error("CHECK FAILED: " .. message, 2)
end

local function assertTrue(condition, message)
	if not condition then
		fail(message)
	end
	checksPassed += 1
end

local function assertEqual(actual, expected, message)
	if actual ~= expected then
		fail(string.format("%s (expected %s, got %s)", message, tostring(expected), tostring(actual)))
	end
	checksPassed += 1
end

local function assertNear(actual, expected, tolerance, message)
	if type(actual) ~= "number" or math.abs(actual - expected) > tolerance then
		fail(string.format("%s (expected ~%s, got %s)", message, tostring(expected), tostring(actual)))
	end
	checksPassed += 1
end

local function testStageCatalogIntegrity()
	local ids = StageCatalog.listCourseIds()
	assertEqual(#ids, 2, "course catalog should list two courses in sorted order")
	assertEqual(ids[1], "skybridge_sprint", "first sorted course id should be skybridge_sprint")
	assertEqual(ids[2], "volcano_gauntlet", "second sorted course id should be volcano_gauntlet")
	assertEqual(StageCatalog.getCourse("nonexistent_course"), nil, "unknown course lookup should return nil")

	local skybridge = StageCatalog.getCourse("skybridge_sprint")
	assertEqual(StageCatalog.getFinishStage(skybridge), 4, "skybridge_sprint should have 4 stages")

	local cloned = StageCatalog.cloneTransform(skybridge.startSpawn, 3.0)
	assertEqual(cloned.y, skybridge.startSpawn.y + 3.0, "cloned spawn should apply vertical offset")
	cloned.x = 999
	assertEqual(skybridge.startSpawn.x, 0, "mutating a cloned spawn must not alter catalog data")
end

local function testCheckpointProgressionAndNoRegression()
	local course = StageCatalog.getCourse("skybridge_sprint")
	local tracker = CheckpointTracker.new(course)
	CheckpointTracker.registerPlayer(tracker, "runner_a", 0)

	local startRespawn = CheckpointTracker.getRespawnTransform(tracker, "runner_a")
	assertEqual(startRespawn.stage, 0, "initial respawn anchor should be stage 0")
	assertEqual(startRespawn.x, course.startSpawn.x, "initial respawn x should match start pad")
	assertEqual(startRespawn.y, course.startSpawn.y + RoundConfig.RESPAWN_HEIGHT_OFFSET, "initial respawn y should include height clearance")

	local ok, stage, status = CheckpointTracker.recordTouch(tracker, "unknown_player", 1, 2.0)
	assertEqual(ok, false, "unregistered player checkpoint touch must be ignored")
	assertEqual(status, "unregistered", "unregistered player touch should report unregistered")

	ok, stage, status = CheckpointTracker.recordTouch(tracker, "runner_a", 0, 2.0)
	assertEqual(ok, false, "stage 0 is not a valid checkpoint touch")
	assertEqual(status, "invalid_stage", "stage 0 touch should report invalid_stage")

	ok, stage, status = CheckpointTracker.recordTouch(tracker, "runner_a", 5, 2.0)
	assertEqual(ok, false, "out-of-bounds stage touch must be rejected")
	assertEqual(status, "invalid_stage", "out-of-bounds stage should report invalid_stage")

	ok, stage, status = CheckpointTracker.recordTouch(tracker, "runner_a", 1, 5.0)
	assertEqual(ok, true, "advancing from stage 0 to 1 should succeed")
	assertEqual(stage, 1, "stage should become 1")
	assertEqual(status, "advanced", "intermediate checkpoint should report advanced")

	ok, stage, status = CheckpointTracker.recordTouch(tracker, "runner_a", 1, 6.0)
	assertEqual(ok, false, "re-touching current checkpoint must be ignored")
	assertEqual(stage, 1, "re-touching current checkpoint must keep stage 1")

	ok, stage, status = CheckpointTracker.recordTouch(tracker, "runner_a", 3, 14.0)
	assertEqual(ok, true, "advancing forward to stage 3 should succeed")
	assertEqual(stage, 3, "stage should become 3")

	-- Regression: touching earlier checkpoint pads must not roll back progress or respawn anchor
	ok, stage, status = CheckpointTracker.recordTouch(tracker, "runner_a", 1, 18.0)
	assertEqual(ok, false, "touching an earlier checkpoint pad must be ignored")
	assertEqual(stage, 3, "saved checkpoint must remain at highest stage 3 after touching stage 1")
	assertEqual(status, "not_advanced", "backtracking touch should report not_advanced")

	ok, stage, status = CheckpointTracker.recordTouch(tracker, "runner_a", 2, 19.0)
	assertEqual(ok, false, "touching any earlier checkpoint pad must be ignored")
	assertEqual(stage, 3, "saved checkpoint must remain at highest stage 3 after touching stage 2")

	local progress = CheckpointTracker.getProgress(tracker, "runner_a")
	assertEqual(progress.highestStage, 3, "player progress must keep highest stage 3")
	assertEqual(progress.reachedAt[1], 5.0, "earlier checkpoint timestamp must not be overwritten on backtrack")

	local cp3Respawn = CheckpointTracker.getRespawnTransform(tracker, "runner_a")
	assertEqual(cp3Respawn.stage, 3, "respawn anchor must remain at stage 3 after backtracking touch")
	assertEqual(cp3Respawn.x, 42, "respawn x must remain at stage 3 coordinates")
	assertEqual(cp3Respawn.y, 26 + RoundConfig.RESPAWN_HEIGHT_OFFSET, "respawn y must remain at stage 3 height plus offset")
	assertEqual(cp3Respawn.z, 148, "respawn z must remain at stage 3 coordinates")

	ok, stage, status = CheckpointTracker.recordTouch(tracker, "runner_a", 4, 24.0)
	assertEqual(ok, true, "touching finish stage should succeed")
	assertEqual(stage, 4, "stage should become finish stage 4")
	assertEqual(status, "finished", "finish checkpoint should report finished")

	ok, stage, status = CheckpointTracker.recordTouch(tracker, "runner_a", 2, 26.0)
	assertEqual(ok, false, "touches after finishing must be ignored")
	assertEqual(status, "already_finished", "post-finish touch should report already_finished")

	CheckpointTracker.reset(tracker, course)
	assertEqual(CheckpointTracker.getProgress(tracker, "runner_a"), nil, "reset should clear previous round checkpoint state")
end

local function testRespawnTimingAndSpawnProtection()
	local course = StageCatalog.getCourse("skybridge_sprint")
	local tracker = CheckpointTracker.new(course)
	local respawns = RespawnCoordinator.new()

	CheckpointTracker.registerPlayer(tracker, "runner_b", 0.0)
	RespawnCoordinator.registerPlayer(respawns, "runner_b", 0.0)
	CheckpointTracker.recordTouch(tracker, "runner_b", 2, 4.0)

	-- Initial spawn protection blocks hazard hits before initial window expires
	local earlyHit = RespawnCoordinator.handleHazardHit(respawns, "runner_b", 1.5, tracker, RoundConfig.Phases.Active)
	assertEqual(earlyHit.scheduled, false, "initial spawn protection should block early hazard hit")
	assertEqual(earlyHit.reason, "spawn_protected", "blocked initial hazard hit should report spawn_protected")

	-- Non-active phase rejects respawn scheduling
	local lobbyFall = RespawnCoordinator.handleFallOut(respawns, "runner_b", 5.0, tracker, RoundConfig.Phases.Lobby)
	assertEqual(lobbyFall.scheduled, false, "fall-out outside active phase must not schedule respawn")
	assertEqual(lobbyFall.reason, "round_not_active", "non-active fall-out should report round_not_active")

	-- Fall-out into void schedules respawn after configured delay
	local fall = RespawnCoordinator.handleFallOut(respawns, "runner_b", 10.0, tracker, RoundConfig.Phases.Active)
	assertEqual(fall.scheduled, true, "void fall-out during active round should schedule respawn")
	assertEqual(fall.respawnAt, 13.0, "respawn timestamp should be death time plus respawn delay")
	assertEqual(fall.deaths, 1, "death count should increment to 1")

	-- Duplicate fall-out while already awaiting respawn must not double-count deaths or extend delay
	local duplicateFall = RespawnCoordinator.handleFallOut(respawns, "runner_b", 11.2, tracker, RoundConfig.Phases.Active)
	assertEqual(duplicateFall.scheduled, false, "duplicate fall-out while awaiting respawn must be ignored")
	assertEqual(duplicateFall.reason, "already_respawning", "duplicate fall-out should report already_respawning")
	local midRecord = RespawnCoordinator.getRecord(respawns, "runner_b")
	assertEqual(midRecord.deaths, 1, "duplicate fall-out must not increment death count")
	assertEqual(midRecord.respawnAt, 13.0, "duplicate fall-out must not extend respawn timer")

	-- Processing before respawnAt does not complete respawn early
	local premature = RespawnCoordinator.processRespawns(respawns, 12.9, tracker)
	assertEqual(#premature, 0, "respawn must not complete before respawn delay elapses")

	-- Processing at respawnAt completes respawn at saved checkpoint with fresh spawn protection
	local completed = RespawnCoordinator.processRespawns(respawns, 13.0, tracker)
	assertEqual(#completed, 1, "respawn should complete once delay elapses")
	assertEqual(completed[1].playerId, "runner_b", "completed respawn should identify runner_b")
	assertEqual(completed[1].spawn.stage, 2, "respawn should use saved checkpoint stage 2")
	assertEqual(completed[1].spawn.x, 18, "respawn x should match stage 2 pad")
	assertEqual(completed[1].spawn.y, 18 + RoundConfig.RESPAWN_HEIGHT_OFFSET, "respawn y should include clearance offset")
	assertNear(completed[1].protectedUntil, 15.5, 1e-6, "post-respawn protection must last full window from respawn completion time")

	-- Regression: hazard hits shortly after respawn must be blocked by post-respawn protection
	assertTrue(
		RespawnCoordinator.isSpawnProtected(respawns, "runner_b", 13.1),
		"player must be spawn-protected immediately after respawn completes"
	)
	local postRespawnHit = RespawnCoordinator.handleHazardHit(respawns, "runner_b", 13.5, tracker, RoundConfig.Phases.Active)
	assertEqual(postRespawnHit.scheduled, false, "hazard hit inside post-respawn protection window must be blocked")
	assertEqual(postRespawnHit.reason, "spawn_protected", "blocked post-respawn hazard hit should report spawn_protected")

	local nearExpiryHit = RespawnCoordinator.handleHazardHit(respawns, "runner_b", 15.4, tracker, RoundConfig.Phases.Active)
	assertEqual(nearExpiryHit.scheduled, false, "hazard hit just before protection expiry must still be blocked")
	assertEqual(RespawnCoordinator.getRecord(respawns, "runner_b").deaths, 1, "blocked hazard hits must not increment deaths")

	-- Once protection expires, a hazard hit eliminates normally
	local expiredHit = RespawnCoordinator.handleHazardHit(respawns, "runner_b", 15.5, tracker, RoundConfig.Phases.Active)
	assertEqual(expiredHit.scheduled, true, "hazard hit at protection expiry should eliminate player")
	assertEqual(expiredHit.deaths, 2, "death count should increment to 2 after protection expires")

	-- Delayed server tick respawn measures protection from actual respawn time
	local delayedCompleted = RespawnCoordinator.processRespawns(respawns, 19.0, tracker)
	assertEqual(#delayedCompleted, 1, "delayed respawn tick should still complete respawn")
	assertNear(delayedCompleted[1].protectedUntil, 21.5, 1e-6, "protection window must start from actual respawn completion timestamp")
	local protectedLateHit = RespawnCoordinator.handleHazardHit(respawns, "runner_b", 21.0, tracker, RoundConfig.Phases.Active)
	assertEqual(protectedLateHit.scheduled, false, "hazard hit within delayed respawn protection window must be blocked")

	-- Finished players cannot schedule respawns
	CheckpointTracker.recordTouch(tracker, "runner_b", 4, 25.0)
	local finishedFall = RespawnCoordinator.handleFallOut(respawns, "runner_b", 26.0, tracker, RoundConfig.Phases.Active)
	assertEqual(finishedFall.scheduled, false, "finished players must not schedule respawns")
	assertEqual(finishedFall.reason, "ineligible", "finished player fall-out should report ineligible")
end

local function testRewardCalculationAndStreakClamping()
	local skybridge = StageCatalog.getCourse("skybridge_sprint")
	local volcano = StageCatalog.getCourse("volcano_gauntlet")

	-- Regression: streak multiplier must clamp between 0 and MAX_STREAK_STEPS
	assertNear(RewardCalculator.getStreakMultiplier(0), 1.0, 1e-6, "zero win streak must give 1.0x multiplier")
	assertNear(RewardCalculator.getStreakMultiplier(-3), 1.0, 1e-6, "negative win streak must clamp to 1.0x multiplier")
	assertNear(RewardCalculator.getStreakMultiplier(2), 1.2, 1e-6, "two-win streak must give 1.2x multiplier")
	assertNear(RewardCalculator.getStreakMultiplier(5), 1.5, 1e-6, "five-win streak at cap must give 1.5x multiplier")
	assertNear(RewardCalculator.getStreakMultiplier(8), 1.5, 1e-6, "over-cap win streak must clamp at 1.5x multiplier")

	-- 0-streak flawless 1st place finisher on 1.0x map
	local firstPlace = RewardCalculator.calculatePlayerReward({
		playerId = "p1",
		isParticipant = true,
		checkpointsReached = 4,
		finished = true,
		placement = 1,
		deaths = 0,
		winStreak = 0,
	}, skybridge)
	assertNear(firstPlace.streakMultiplier, 1.0, 1e-6, "0-streak finisher should receive 1.0x streak multiplier")
	assertEqual(firstPlace.coins, 225, "0-streak flawless 1st place finisher coin payout mismatch")
	assertEqual(firstPlace.xp, 140, "0-streak flawless 1st place finisher XP payout mismatch")

	-- 2-streak non-flawless 2nd place finisher on 1.0x map
	local secondPlace = RewardCalculator.calculatePlayerReward({
		playerId = "p2",
		isParticipant = true,
		checkpointsReached = 4,
		finished = true,
		placement = 2,
		deaths = 1,
		winStreak = 2,
	}, skybridge)
	assertNear(secondPlace.streakMultiplier, 1.2, 1e-6, "2-streak finisher should receive 1.2x streak multiplier")
	assertEqual(secondPlace.coins, 174, "2-streak 2nd place finisher coin payout mismatch")
	assertEqual(secondPlace.xp, 114, "2-streak 2nd place finisher XP payout mismatch")

	-- Over-cap (8) streak 3rd place finisher on 1.0x map must cap at 1.5x
	local thirdPlace = RewardCalculator.calculatePlayerReward({
		playerId = "p3",
		isParticipant = true,
		checkpointsReached = 4,
		finished = true,
		placement = 3,
		deaths = 2,
		winStreak = 8,
	}, skybridge)
	assertNear(thirdPlace.streakMultiplier, 1.5, 1e-6, "over-cap streak finisher should clamp to 1.5x multiplier")
	assertEqual(thirdPlace.coins, 180, "over-cap streak 3rd place finisher coin payout mismatch")
	assertEqual(thirdPlace.xp, 120, "over-cap streak 3rd place finisher XP payout mismatch")

	-- 4th place finisher uses default finisher bonus and map multiplier
	local fourthPlace = RewardCalculator.calculatePlayerReward({
		playerId = "p4",
		isParticipant = true,
		checkpointsReached = 5,
		finished = true,
		placement = 4,
		deaths = 1,
		winStreak = 0,
	}, volcano)
	assertEqual(fourthPlace.coins, 150, "4th place finisher on 1.25x course coin payout mismatch")
	assertEqual(fourthPlace.xp, 100, "4th place finisher on 1.25x course XP payout mismatch")

	-- DNF participant gets participation + checkpoint rewards without placement, flawless, or streak boost
	local dnf = RewardCalculator.calculatePlayerReward({
		playerId = "p5",
		isParticipant = true,
		checkpointsReached = 2,
		finished = false,
		placement = nil,
		deaths = 0,
		winStreak = 4,
	}, skybridge)
	assertNear(dnf.streakMultiplier, 1.0, 1e-6, "non-finisher must not receive win streak multiplier")
	assertEqual(dnf.coins, 55, "non-finisher coin payout should include participation and checkpoints only")
	assertEqual(dnf.xp, 35, "non-finisher XP payout should include participation and checkpoints only")

	-- Spectator receives zero payout
	local spectator = RewardCalculator.calculatePlayerReward({
		playerId = "spec",
		isParticipant = false,
		checkpointsReached = 0,
		finished = false,
		placement = nil,
		deaths = 0,
		winStreak = 5,
	}, volcano)
	assertEqual(spectator.coins, 0, "spectator must receive 0 coins")
	assertEqual(spectator.xp, 0, "spectator must receive 0 XP")
end

local function testLeaderboardLedgerAndSpectatorRules()
	local ledger = LeaderboardLedger.new()
	LeaderboardLedger.setWinStreak(ledger, "spec_player", 4)
	LeaderboardLedger.setWinStreak(ledger, "dnf_player", 3)

	LeaderboardLedger.recordRoundOutcome(ledger, "skybridge_sprint", {
		{
			playerId = "winner",
			isParticipant = true,
			finished = true,
			placement = 1,
			finishDuration = 28.5,
			coins = 200,
			xp = 120,
		},
		{
			playerId = "dnf_player",
			isParticipant = true,
			finished = false,
			placement = nil,
			finishDuration = nil,
			coins = 40,
			xp = 25,
		},
		{
			playerId = "spec_player",
			isParticipant = false,
			finished = false,
			placement = nil,
			finishDuration = nil,
			coins = 0,
			xp = 0,
		},
	})

	local specProfile = LeaderboardLedger.getProfile(ledger, "spec_player")
	assertEqual(specProfile.winStreak, 4, "spectating must preserve existing win streak")
	assertEqual(specProfile.roundsPlayed, 0, "spectating must not increment roundsPlayed")

	local dnfProfile = LeaderboardLedger.getProfile(ledger, "dnf_player")
	assertEqual(dnfProfile.winStreak, 0, "failing to finish an active round must reset win streak")
	assertEqual(dnfProfile.bestWinStreak, 3, "best win streak must remain preserved after a reset")

	local winnerProfile = LeaderboardLedger.getProfile(ledger, "winner")
	assertEqual(winnerProfile.wins, 1, "1st place finish should increment wins")
	assertEqual(winnerProfile.bestTimes.skybridge_sprint, 28.5, "best course finish time should be recorded")

	local standings = LeaderboardLedger.getStandings(ledger)
	assertEqual(standings[1].playerId, "winner", "standings should rank player with most wins first")
	assertEqual(standings[2].playerId, "dnf_player", "standings should break win ties by higher coins")
	assertEqual(standings[3].playerId, "spec_player", "standings should rank zero-coin spectator after coin earner")
end

local function testFullRoundEndToEndLifecycle()
	local ledger = LeaderboardLedger.new()
	LeaderboardLedger.setWinStreak(ledger, "alice", 0)
	LeaderboardLedger.setWinStreak(ledger, "bob", 2)
	LeaderboardLedger.setWinStreak(ledger, "charlie", 7)
	LeaderboardLedger.setWinStreak(ledger, "dana", 3)

	local controller = RoundController.new(ledger)
	controller:addPlayer("alice")
	controller:addPlayer("bob")
	controller:addPlayer("charlie")

	local started, reason = controller:startCountdown("skybridge_sprint", 0.0)
	assertEqual(started, true, "countdown should start with valid course and players")
	assertEqual(reason, "countdown_started", "countdown start should report countdown_started")
	assertEqual(controller.phase, RoundConfig.Phases.Countdown, "controller should enter Countdown phase")

	local stepBeforeStart = controller:step(4.9)
	assertEqual(stepBeforeStart.phase, RoundConfig.Phases.Countdown, "round must stay in Countdown before countdown ends")

	local stepActive = controller:step(5.0)
	assertEqual(stepActive.phase, RoundConfig.Phases.Active, "round should transition to Active once countdown elapses")
	assertEqual(controller.roundNumber, 1, "first active round should be round 1")

	-- Early touches and late-joining spectator
	local ok, stage, status = controller:onCheckpointTouch("alice", 1, 8.0)
	assertEqual(ok, true, "alice should advance to stage 1")
	assertEqual(stage, 1, "alice stage should be 1")
	controller:onCheckpointTouch("bob", 1, 8.0)
	controller:onCheckpointTouch("charlie", 1, 8.0)

	controller:addPlayer("dana")
	ok, stage, status = controller:onCheckpointTouch("dana", 1, 12.0)
	assertEqual(ok, false, "late-joining spectator must not claim checkpoints during active round")
	assertEqual(status, "not_participant", "spectator checkpoint touch should report not_participant")

	-- Charlie takes two hazard hits spaced past spawn protection
	local charlieHit1 = controller:onPlayerHazardHit("charlie", 15.0)
	assertEqual(charlieHit1.scheduled, true, "charlie hazard hit after initial protection should schedule respawn")
	controller:step(18.0)
	local charlieHit2 = controller:onPlayerHazardHit("charlie", 22.0)
	assertEqual(charlieHit2.scheduled, true, "charlie second hazard hit after protection expiry should schedule respawn")
	controller:step(25.0)

	-- Alice advances to stage 3, accidentally touches stage 1, falls out, respawns at stage 3, survives post-respawn hazard
	controller:onCheckpointTouch("alice", 2, 14.0)
	controller:onCheckpointTouch("alice", 3, 18.0)

	ok, stage, status = controller:onCheckpointTouch("alice", 1, 20.0)
	assertEqual(ok, false, "alice backtracking onto stage 1 during active round must be ignored")
	assertEqual(stage, 3, "alice saved checkpoint must stay at stage 3")

	local aliceFall = controller:onPlayerFallOut("alice", 22.0)
	assertEqual(aliceFall.scheduled, true, "alice fall-out should schedule respawn")
	local aliceDupFall = controller:onPlayerFallOut("alice", 23.0)
	assertEqual(aliceDupFall.scheduled, false, "alice duplicate fall-out while respawning must be ignored")
	ok, stage, status = controller:onCheckpointTouch("alice", 4, 23.5)
	assertEqual(ok, false, "alice must not claim finish while awaiting respawn")
	assertEqual(status, "respawning", "touch while respawning should report respawning")

	local respawnTick = controller:step(25.0)
	local aliceRespawn = nil
	for _, entry in ipairs(respawnTick.respawned) do
		if entry.playerId == "alice" then
			aliceRespawn = entry
		end
	end
	assertTrue(aliceRespawn ~= nil, "alice should respawn at t=25.0")
	assertEqual(aliceRespawn.spawn.stage, 3, "alice must respawn at stage 3, not the backtracked stage 1")
	assertEqual(aliceRespawn.spawn.x, 42, "alice respawn x must match stage 3")

	local aliceProtectedHit = controller:onPlayerHazardHit("alice", 25.8)
	assertEqual(aliceProtectedHit.scheduled, false, "alice must survive hazard hit inside post-respawn protection window")
	assertEqual(aliceProtectedHit.reason, "spawn_protected", "alice blocked post-respawn hit should report spawn_protected")

	-- Finishes: alice 1st (1 death, 0 streak), bob 2nd (flawless, 2 streak), charlie 3rd (2 deaths, 7 streak)
	ok, stage, status = controller:onCheckpointTouch("alice", 4, 30.0)
	assertEqual(ok, true, "alice should finish after surviving post-respawn hazard")
	assertEqual(status, "finished", "alice stage 4 touch should finish course")

	controller:onCheckpointTouch("bob", 2, 26.0)
	controller:onCheckpointTouch("bob", 3, 29.0)
	controller:onCheckpointTouch("bob", 4, 32.0)

	controller:onCheckpointTouch("charlie", 2, 28.0)
	controller:onCheckpointTouch("charlie", 3, 31.0)
	controller:onCheckpointTouch("charlie", 4, 34.0)

	local endTick = controller:step(34.0)
	assertEqual(endTick.phase, RoundConfig.Phases.Intermission, "round should settle into Intermission once all participants finish")
	assertTrue(endTick.summary ~= nil, "round completion should produce a summary")

	local rewards = endTick.summary.rewards
	assertEqual(rewards.alice.coins, 185, "round 1 alice (0-streak, 1st, 1 death) coin payout mismatch")
	assertEqual(rewards.alice.xp, 115, "round 1 alice XP payout mismatch")
	assertEqual(rewards.bob.coins, 222, "round 1 bob (2-streak, 2nd, flawless) coin payout mismatch")
	assertEqual(rewards.bob.xp, 144, "round 1 bob XP payout mismatch")
	assertEqual(rewards.charlie.coins, 180, "round 1 charlie (over-cap streak, 3rd, 2 deaths) coin payout mismatch")
	assertEqual(rewards.charlie.xp, 120, "round 1 charlie XP payout mismatch")
	assertEqual(rewards.dana.coins, 0, "round 1 spectator dana must earn 0 coins")
	assertEqual(rewards.dana.xp, 0, "round 1 spectator dana must earn 0 XP")

	assertEqual(LeaderboardLedger.getWinStreak(ledger, "alice"), 1, "alice streak should advance to 1 after finishing")
	assertEqual(LeaderboardLedger.getWinStreak(ledger, "bob"), 3, "bob streak should advance to 3 after finishing")
	assertEqual(LeaderboardLedger.getWinStreak(ledger, "charlie"), 8, "charlie streak should advance to 8 after finishing")
	assertEqual(LeaderboardLedger.getWinStreak(ledger, "dana"), 3, "spectator dana streak must stay 3")

	assertEqual(endTick.summary.standings[1].playerId, "alice", "alice should lead standings after round 1 win")
	assertEqual(endTick.summary.standings[2].playerId, "bob", "bob should rank second on coins after round 1")
	assertEqual(endTick.summary.standings[3].playerId, "charlie", "charlie should rank third after round 1")
	assertEqual(endTick.summary.standings[4].playerId, "dana", "spectator dana should rank fourth after round 1")

	-- Intermission ends -> Lobby -> Round 2 on volcano_gauntlet with dana now participating
	local lobbyTick = controller:step(42.0)
	assertEqual(lobbyTick.phase, RoundConfig.Phases.Lobby, "controller should return to Lobby after intermission")

	local r2Started = controller:startCountdown("volcano_gauntlet", 45.0)
	assertEqual(r2Started, true, "round 2 countdown should start cleanly")
	controller:step(50.0)
	assertEqual(controller.phase, RoundConfig.Phases.Active, "round 2 should become Active at t=50.0")
	assertEqual(CheckpointTracker.getHighestStage(controller.tracker, "alice"), 0, "new round must reset prior checkpoints to stage 0")

	-- Dana completes volcano_gauntlet cleanly (0 deaths, prior streak 3 -> 1.3x, 1.25x map)
	controller:onCheckpointTouch("dana", 1, 60.0)
	controller:onCheckpointTouch("dana", 2, 68.0)
	controller:onCheckpointTouch("dana", 3, 75.0)
	controller:onCheckpointTouch("dana", 4, 82.0)
	controller:onCheckpointTouch("dana", 5, 90.0)

	-- Alice reaches stage 2 only; round timer expires at t=170.0
	controller:onCheckpointTouch("alice", 1, 65.0)
	controller:onCheckpointTouch("alice", 2, 80.0)

	local r2EndTick = controller:step(170.0)
	assertEqual(r2EndTick.phase, RoundConfig.Phases.Intermission, "round 2 should end when timer expires")
	assertEqual(r2EndTick.summary.rewards.dana.coins, 390, "round 2 dana (3-streak, 1st, flawless, 1.25x map) coin payout mismatch")
	assertEqual(r2EndTick.summary.rewards.dana.xp, 244, "round 2 dana XP payout mismatch")
	assertEqual(r2EndTick.summary.rewards.alice.coins, 69, "round 2 DNF alice coin payout mismatch")
	assertEqual(r2EndTick.summary.rewards.alice.xp, 44, "round 2 DNF alice XP payout mismatch")
	assertEqual(r2EndTick.summary.rewards.bob.coins, 31, "round 2 DNF bob participation payout mismatch")

	assertEqual(LeaderboardLedger.getWinStreak(ledger, "dana"), 4, "dana win streak should advance to 4")
	assertEqual(LeaderboardLedger.getWinStreak(ledger, "alice"), 0, "DNF alice win streak must reset to 0")
	assertEqual(LeaderboardLedger.getWinStreak(ledger, "bob"), 0, "DNF bob win streak must reset to 0")
	assertEqual(LeaderboardLedger.getWinStreak(ledger, "charlie"), 0, "DNF charlie win streak must reset to 0")
end

testStageCatalogIntegrity()
testCheckpointProgressionAndNoRegression()
testRespawnTimingAndSpawnProtection()
testRewardCalculationAndStreakClamping()
testLeaderboardLedgerAndSpectatorRules()
testFullRoundEndToEndLifecycle()

print(string.format("ALL CHECKS PASSED (%d assertions)", checksPassed))
