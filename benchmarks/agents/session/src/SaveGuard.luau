-- Decides whether a save payload may be written over the stored record.
local SaveGuard = {}

function SaveGuard.check(stored, save): (boolean, string)
	if stored == nil then
		return false, "missing"
	end
	if stored.writerSessionId == save.sessionId and stored.sequence >= save.sequence then
		return false, "already_applied"
	end
	local lock = stored.lock
	if lock == nil or lock.sessionId ~= save.sessionId then
		return false, "session_lost"
	end
	if save.sequence <= stored.sequence then
		return false, "out_of_order"
	end
	return true, "accepted"
end

return SaveGuard
