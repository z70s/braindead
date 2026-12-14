-- Manual clock so session timing can be driven deterministically.
local Clock = {}
Clock.__index = Clock

function Clock.new(start: number?)
	return setmetatable({ time = start or 0 }, Clock)
end

function Clock:now(): number
	return self.time
end

function Clock:advance(seconds: number)
	assert(seconds >= 0, "clock cannot move backwards")
	self.time += seconds
end

return Clock
