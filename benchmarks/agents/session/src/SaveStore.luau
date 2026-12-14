-- In-memory stand-in for a keyed save store with UpdateAsync-style transforms.
-- Failures can be queued to mimic throttled requests and writes that commit
-- but report a timeout to the caller.
local SaveStore = {}
SaveStore.__index = SaveStore

local function deepCopy(value)
	if type(value) ~= "table" then
		return value
	end
	local copy = {}
	for key, inner in value do
		copy[key] = deepCopy(inner)
	end
	return copy
end

function SaveStore.new()
	return setmetatable({ records = {}, failures = {}, writes = 0, calls = 0 }, SaveStore)
end

-- mode is "reject" (nothing written) or "timeout_after_commit" (written, then errors)
function SaveStore:injectFailure(mode: string)
	assert(mode == "reject" or mode == "timeout_after_commit", "unknown failure mode")
	table.insert(self.failures, mode)
end

function SaveStore:update(key: string, transform)
	self.calls += 1
	local failure = table.remove(self.failures, 1)
	if failure == "reject" then
		error("save request rejected")
	end
	local nextValue = transform(deepCopy(self.records[key]))
	if nextValue ~= nil then
		self.records[key] = deepCopy(nextValue)
		self.writes += 1
	end
	if failure == "timeout_after_commit" then
		error("save request timed out")
	end
	return deepCopy(nextValue)
end

function SaveStore:peek(key: string)
	return deepCopy(self.records[key])
end

function SaveStore:seed(key: string, record)
	self.records[key] = deepCopy(record)
end

return SaveStore
