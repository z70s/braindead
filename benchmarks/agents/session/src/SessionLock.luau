-- Session lock stored inside the player record. A lock belongs to one server
-- session and stays valid as long as its owner keeps sending heartbeats.
local SessionLock = {}

SessionLock.TTL = 90

function SessionLock.claim(serverId: string, sessionId: string, now: number)
	return {
		serverId = serverId,
		sessionId = sessionId,
		claimedAt = now,
		heartbeatAt = now,
	}
end

function SessionLock.isExpired(lock, now: number): boolean
	return now - lock.heartbeatAt >= SessionLock.TTL
end

function SessionLock.canClaim(lock, serverId: string, now: number): boolean
	if lock == nil then
		return true
	end
	if lock.serverId == serverId then
		return true
	end
	return SessionLock.isExpired(lock, now)
end

function SessionLock.refresh(lock, now: number)
	return {
		serverId = lock.serverId,
		sessionId = lock.sessionId,
		claimedAt = lock.claimedAt,
		heartbeatAt = now,
	}
end

return SessionLock
