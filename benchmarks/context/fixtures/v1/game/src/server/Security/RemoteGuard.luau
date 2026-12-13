--!strict
-- RemoteGuard: shared validation and rate limiting for client remotes.
-- Synthetic benchmark fixture. Not a real game.

local MAX_QUANTITY = 99
local COOLDOWN_SECONDS = 0.25

local lastCall: { [Player]: { [string]: number } } = {}

local RemoteGuard = {}

local function cooldownOk(player: Player, remoteName: string): boolean
	local perPlayer = lastCall[player]
	if not perPlayer then
		perPlayer = {}
		lastCall[player] = perPlayer
	end
	local now = os.clock()
	local previous = perPlayer[remoteName]
	if previous and now - previous < COOLDOWN_SECONDS then
		return false
	end
	perPlayer[remoteName] = now
	return true
end

local function isInteger(value: unknown): boolean
	return typeof(value) == "number" and value == math.floor(value :: number)
end

local validators = {}

function validators.PurchaseItem(itemId: unknown, quantity: unknown)
	if typeof(itemId) ~= "string" or #(itemId :: string) > 32 then
		return nil
	end
	if not isInteger(quantity) or (quantity :: number) < 1 or (quantity :: number) > MAX_QUANTITY then
		return nil
	end
	return { itemId = itemId :: string, quantity = quantity :: number }
end

function validators.EquipPet(petId: unknown)
	if typeof(petId) ~= "string" or #(petId :: string) > 40 then
		return nil
	end
	return { petId = petId :: string }
end

function validators.RequestTrade(targetUserId: unknown)
	if not isInteger(targetUserId) then
		return nil
	end
	return { targetUserId = targetUserId :: number }
end

function RemoteGuard.check(player: Player, remoteName: string, ...: unknown)
	local validate = validators[remoteName]
	if not validate then
		warn("[RemoteGuard] no validator for", remoteName)
		return nil
	end
	if not cooldownOk(player, remoteName) then
		return nil
	end
	return validate(...)
end

function RemoteGuard.forget(player: Player)
	lastCall[player] = nil
end

return RemoteGuard
