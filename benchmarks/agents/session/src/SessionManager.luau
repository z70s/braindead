-- Owns the player sessions of one server: load with a session lock, autosave,
-- heartbeat and release on leave.
local Retry = require("./Retry")
local SessionLock = require("./SessionLock")
local SaveGuard = require("./SaveGuard")
local PlayerData = require("./PlayerData")

local SessionManager = {}
SessionManager.__index = SessionManager

local function keyFor(userId: number): string
	return "player_" .. tostring(userId)
end

SessionManager.keyFor = keyFor

function SessionManager.new(config)
	assert(config.serverId and config.store and config.clock, "serverId, store and clock are required")
	return setmetatable({
		serverId = config.serverId,
		store = config.store,
		clock = config.clock,
		sleep = config.sleep,
		retryAttempts = config.retryAttempts or 3,
		sessions = {},
		sessionCounter = 0,
	}, SessionManager)
end

function SessionManager:retry(fn)
	return Retry.run(fn, { attempts = self.retryAttempts, baseDelay = 1, sleep = self.sleep })
end

function SessionManager:load(userId: number)
	if self.sessions[userId] then
		return nil, "already_loaded"
	end
	self.sessionCounter += 1
	local sessionId = self.serverId .. ":" .. tostring(self.sessionCounter)
	local now = self.clock:now()
	local locked = false
	local ok, record = self:retry(function()
		locked = false
		return self.store:update(keyFor(userId), function(stored)
			local current = stored or { data = PlayerData.default(), sequence = 0 }
			if not SessionLock.canClaim(current.lock, self.serverId, now) then
				locked = true
				return nil
			end
			current.lock = SessionLock.claim(self.serverId, sessionId, now)
			return current
		end)
	end)
	if not ok then
		return nil, "unavailable"
	end
	if locked then
		return nil, "locked"
	end
	local session = {
		userId = userId,
		serverId = self.serverId,
		sessionId = sessionId,
		sequence = record.sequence,
		data = PlayerData.reconcile(record.data),
		lost = false,
	}
	self.sessions[userId] = session
	return session, "loaded"
end

function SessionManager:session(userId: number)
	return self.sessions[userId]
end

function SessionManager:saveSession(session, releasing: boolean?)
	if session.lost then
		return false, "session_lost"
	end
	session.sequence += 1
	local payload = {
		serverId = session.serverId,
		sessionId = session.sessionId,
		sequence = session.sequence,
		data = PlayerData.snapshot(session.data),
	}
	local now = self.clock:now()
	local outcome = nil
	local ok = self:retry(function()
		outcome = nil
		self.store:update(keyFor(session.userId), function(stored)
			local accepted, reason = SaveGuard.check(stored, payload)
			outcome = reason
			if not accepted then
				return nil
			end
			stored.data = payload.data
			stored.sequence = payload.sequence
			stored.writerSessionId = payload.sessionId
			if releasing then
				stored.lock = nil
			else
				stored.lock = SessionLock.refresh(stored.lock, now)
			end
			return stored
		end)
	end)
	if not ok then
		return false, "unavailable"
	end
	if outcome == "accepted" or outcome == "already_applied" then
		return true, "saved"
	end
	if outcome == "session_lost" then
		session.lost = true
		if self.sessions[session.userId] == session then
			self.sessions[session.userId] = nil
		end
	end
	return false, outcome
end

function SessionManager:save(userId: number)
	local session = self.sessions[userId]
	if session == nil then
		return false, "not_loaded"
	end
	return self:saveSession(session, false)
end

function SessionManager:heartbeat(userId: number)
	local session = self.sessions[userId]
	if session == nil then
		return false, "not_loaded"
	end
	local now = self.clock:now()
	local owned = false
	local ok = self:retry(function()
		owned = false
		self.store:update(keyFor(userId), function(stored)
			if stored == nil or stored.lock == nil or stored.lock.sessionId ~= session.sessionId then
				return nil
			end
			owned = true
			stored.lock = SessionLock.refresh(stored.lock, now)
			return stored
		end)
	end)
	if not ok then
		return false, "unavailable"
	end
	if not owned then
		session.lost = true
		self.sessions[userId] = nil
		return false, "session_lost"
	end
	return true, "refreshed"
end

function SessionManager:release(userId: number)
	local session = self.sessions[userId]
	if session == nil then
		return false, "not_loaded"
	end
	self.sessions[userId] = nil
	return self:saveSession(session, true)
end

return SessionManager
