-- Retries a function that may throw, with exponential backoff.
local Retry = {}

export type Options = {
	attempts: number?,
	baseDelay: number?,
	maxDelay: number?,
	sleep: ((number) -> ())?,
}

function Retry.run(fn: () -> any, options: Options?): (boolean, any, number)
	local opts = options or {}
	local attempts = opts.attempts or 3
	local delay = opts.baseDelay or 1
	local maxDelay = opts.maxDelay or 8
	local lastError = nil
	for attempt = 1, attempts do
		local ok, result = pcall(fn)
		if ok then
			return true, result, attempt
		end
		lastError = result
		if attempt < attempts then
			if opts.sleep then
				opts.sleep(delay)
			end
			delay = math.min(delay * 2, maxDelay)
		end
	end
	return false, lastError, attempts
end

return Retry
