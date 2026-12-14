-- Deterministic checks for player sessions, saves, retries and hand-offs.
-- Run from this folder: lune run check.luau
local Clock = require("./src/Clock")
local SaveStore = require("./src/SaveStore")
local SessionLock = require("./src/SessionLock")
local SaveGuard = require("./src/SaveGuard")
local Retry = require("./src/Retry")
local PlayerData = require("./src/PlayerData")
local SessionManager = require("./src/SessionManager")

local failures = {}
local passed = 0

local function check(condition, message)
	if condition then
		passed += 1
	else
		table.insert(failures, message)
	end
end

local function scenario(name, body)
	local ok, err = pcall(body)
	if not ok then
		table.insert(failures, name .. ": raised " .. tostring(err))
	end
end

local USER = 501
local KEY = SessionManager.keyFor(USER)

local function world()
	local clock = Clock.new(1000)
	local store = SaveStore.new()
	local sleeps = {}
	local function server(id)
		return SessionManager.new({
			serverId = id,
			store = store,
			clock = clock,
			sleep = function(seconds)
				table.insert(sleeps, seconds)
			end,
		})
	end
	return clock, store, server, sleeps
end

scenario("retry helper", function()
	local calls = 0
	local slept = {}
	local ok, result, used = Retry.run(function()
		calls += 1
		if calls < 3 then
			error("busy")
		end
		return "done"
	end, { attempts = 4, baseDelay = 2, sleep = function(s)
		table.insert(slept, s)
	end })
	check(ok and result == "done" and used == 3, "retry returns the first successful result and the attempt count")
	check(#slept == 2 and slept[1] == 2 and slept[2] == 4, "retry backs off exponentially between attempts")

	local failCalls = 0
	local okFail, _, usedFail = Retry.run(function()
		failCalls += 1
		error("down")
	end, { attempts = 3, baseDelay = 4, maxDelay = 5 })
	check(not okFail and usedFail == 3 and failCalls == 3, "retry gives up after the configured attempts")
end)

scenario("player data helpers", function()
	local data = PlayerData.reconcile({ coins = 40 })
	check(data.coins == 40 and data.level == 1 and type(data.inventory) == "table", "reconcile keeps saved fields and fills missing defaults")
	local snap = PlayerData.snapshot(data)
	PlayerData.addCoins(data, 5)
	PlayerData.grantItem(data, "sword")
	check(snap.coins == 40 and snap.inventory.sword == nil, "snapshots are independent of later changes")
	check(not pcall(PlayerData.addCoins, data, -3), "negative coin grants are refused")
end)

scenario("lock rules", function()
	local lock = SessionLock.claim("A", "A:1", 0)
	check(not SessionLock.canClaim(lock, "B", 30), "a fresh lock from another server blocks a claim")
	check(SessionLock.canClaim(lock, "B", SessionLock.TTL), "a lock without heartbeats expires after the TTL")
	local refreshed = SessionLock.refresh(lock, 80)
	check(not SessionLock.canClaim(refreshed, "B", 120), "a heartbeat keeps the lock alive past the original claim time")
	check(SessionLock.canClaim(refreshed, "B", 80 + SessionLock.TTL), "a lock expires a full TTL after its last heartbeat")
	check(SessionLock.canClaim(nil, "B", 0), "an unlocked record can be claimed")
end)

scenario("save guard rules", function()
	local stored = { sequence = 4, writerSessionId = "A:1", lock = SessionLock.claim("A", "A:1", 0) }
	local ok, reason = SaveGuard.check(stored, { serverId = "A", sessionId = "A:1", sequence = 5 })
	check(ok and reason == "accepted", "the owning session can write its next save")
	ok, reason = SaveGuard.check(stored, { serverId = "A", sessionId = "A:1", sequence = 4 })
	check(not ok and reason == "already_applied", "a repeated save from the writer counts as already applied")
	ok, reason = SaveGuard.check(stored, { serverId = "A", sessionId = "A:0", sequence = 9 })
	check(not ok and reason == "session_lost", "an earlier session on the same server cannot write")
	ok, reason = SaveGuard.check(stored, { serverId = "B", sessionId = "B:1", sequence = 9 })
	check(not ok and reason == "session_lost", "a session from another server cannot write")
end)

scenario("fresh player load, save and leave", function()
	local _, store, server = world()
	local a = server("A")
	local session, status = a:load(USER)
	check(session ~= nil and status == "loaded", "a new player loads")
	check(session.data.coins == 0 and session.data.level == 1, "a new player starts with defaults")
	PlayerData.addCoins(session.data, 25)
	local ok = a:save(USER)
	check(ok and store:peek(KEY).data.coins == 25, "an autosave persists progress")
	local released = a:release(USER)
	local record = store:peek(KEY)
	check(released and record.lock == nil and record.data.coins == 25, "leaving saves and unlocks the record")
	check(a:session(USER) == nil, "the server forgets the session after leaving")
end)

scenario("old records are reconciled on load", function()
	local _, store, server = world()
	store:seed(KEY, { sequence = 3, data = { coins = 70 } })
	local session = server("A"):load(USER)
	check(session.data.coins == 70 and session.data.level == 1, "an old record keeps coins and gains missing fields")
end)

scenario("active old server keeps the session", function()
	local clock, store, server = world()
	local a, b = server("A"), server("B")
	a:load(USER)
	for _ = 1, 3 do
		clock:advance(60)
		check(a:heartbeat(USER), "the owning server can refresh its lock")
	end
	clock:advance(60)
	local session, reason = b:load(USER)
	check(session == nil and reason == "locked", "another server cannot take a session that is still heartbeating")
	clock:advance(SessionLock.TTL)
	local taken = b:load(USER)
	check(taken ~= nil, "another server can take over once heartbeats stop for the TTL")
	check(store:peek(KEY).lock.serverId == "B", "the takeover is recorded in the lock")
end)

scenario("crashed server hand-off and late saves", function()
	local clock, store, server = world()
	local a, b = server("A"), server("B")
	local old = a:load(USER)
	PlayerData.addCoins(old.data, 10)
	a:save(USER)
	a:save(USER)
	clock:advance(SessionLock.TTL + 5)
	local fresh = b:load(USER)
	check(fresh ~= nil and fresh.data.coins == 10, "the new server loads the last saved progress")
	PlayerData.addCoins(old.data, 999)
	local lateOk, lateReason = a:save(USER)
	check(not lateOk and lateReason == "session_lost", "a late save from the old server is refused")
	check(a:session(USER) == nil, "the old server drops a session it lost")
	PlayerData.addCoins(fresh.data, 15)
	local ok, reason = b:save(USER)
	check(ok, "the new server can save after taking over (" .. tostring(reason) .. ")")
	check(store:peek(KEY).data.coins == 25, "the stored coins match the new server's progress")
	check(b:release(USER), "the new server can release the session")
	check(store:peek(KEY).lock == nil, "the record is unlocked after the new server releases")
end)

scenario("immediate rejoin on another server", function()
	local _, store, server = world()
	local a, b = server("A"), server("B")
	local first = a:load(USER)
	PlayerData.addCoins(first.data, 30)
	a:save(USER)
	PlayerData.grantItem(first.data, "lantern")
	a:release(USER)
	local second, status = b:load(USER)
	check(second ~= nil and status == "loaded", "a released session can be loaded elsewhere at once")
	check(second.data.inventory.lantern == 1, "items granted before leaving are kept")
	PlayerData.addCoins(second.data, 5)
	local ok, reason = b:save(USER)
	check(ok, "the next server can autosave after a rejoin (" .. tostring(reason) .. ")")
	b:release(USER)
	local record = store:peek(KEY)
	check(record.data.coins == 35 and record.lock == nil, "progress from both servers is stored after the hand-off")
end)

scenario("rejoin on the same server with a queued autosave", function()
	local _, store, server = world()
	local a = server("A")
	local first = a:load(USER)
	PlayerData.addCoins(first.data, 20)
	local queued = first
	a:release(USER)
	local second = a:load(USER)
	check(second ~= nil and second.sessionId ~= first.sessionId, "a rejoin starts a new session")
	PlayerData.addCoins(second.data, 7)
	local staleOk, staleReason = a:saveSession(queued, false)
	check(not staleOk and staleReason == "session_lost", "an autosave queued by the previous session is refused")
	check(store:peek(KEY).data.coins == 20, "a refused autosave leaves the stored progress untouched")
	check(a:session(USER) == second, "refusing the old autosave keeps the current session")
	local ok = a:save(USER)
	check(ok and store:peek(KEY).data.coins == 27, "the current session saves its progress after the stale autosave")
end)

scenario("save commits but the request times out", function()
	local _, store, server, sleeps = world()
	local a = server("A")
	local session = a:load(USER)
	PlayerData.addCoins(session.data, 12)
	local writesBefore = store.writes
	store:injectFailure("timeout_after_commit")
	local ok, reason = a:save(USER)
	check(ok and reason == "saved", "a retried save that already committed reports success")
	check(store.writes == writesBefore + 1 and #sleeps == 1, "a committed save is written once and retried once")
	PlayerData.addCoins(session.data, 1)
	check(a:save(USER) and store:peek(KEY).data.coins == 13, "saves continue normally after a timeout")
end)

scenario("release commits but the request times out", function()
	local _, store, server = world()
	local a, b = server("A"), server("B")
	local session = a:load(USER)
	PlayerData.addCoins(session.data, 8)
	store:injectFailure("timeout_after_commit")
	local ok = a:release(USER)
	check(ok and store:peek(KEY).lock == nil, "a release that committed before timing out still unlocks")
	local next = b:load(USER)
	check(next ~= nil and next.data.coins == 8, "another server can load right after the release")
end)

scenario("throttled store", function()
	local _, store, server, sleeps = world()
	local a = server("A")
	local session = a:load(USER)
	PlayerData.addCoins(session.data, 3)
	store:injectFailure("reject")
	store:injectFailure("reject")
	check(a:save(USER), "a save survives two rejected requests")
	check(#sleeps == 2 and sleeps[1] == 1 and sleeps[2] == 2, "rejected saves back off between attempts")
	PlayerData.addCoins(session.data, 4)
	for _ = 1, 3 do
		store:injectFailure("reject")
	end
	local ok, reason = a:save(USER)
	check(not ok and reason == "unavailable", "a save reports the store as unavailable after all attempts fail")
	check(store:peek(KEY).data.coins == 3, "a failed save leaves the previous progress stored")
	check(a:save(USER) and store:peek(KEY).data.coins == 7, "the next save after an outage stores all progress")
	check(a:release(USER), "the session can still be released after an outage")
end)

scenario("loading is blocked while the store is down", function()
	local _, store, server = world()
	local a = server("A")
	for _ = 1, 3 do
		store:injectFailure("reject")
	end
	local session, reason = a:load(USER)
	check(session == nil and reason == "unavailable", "loading reports the store as unavailable")
	check(store:peek(KEY) == nil, "a failed load writes nothing")
	check(a:load(USER) ~= nil, "loading works once the store recovers")
	local again, againReason = a:load(USER)
	check(again == nil and againReason == "already_loaded", "a server does not load the same player twice")
end)

if #failures > 0 then
	for _, message in failures do
		print("FAIL " .. message)
	end
	print(string.format("%d passed, %d failed", passed, #failures))
	error("session checks failed")
end
print(string.format("all %d session checks passed", passed))
