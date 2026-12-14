-- Player data shape, defaults and helpers.
local PlayerData = {}

local DEFAULTS = {
	coins = 0,
	level = 1,
	inventory = {},
}

local function copy(value)
	if type(value) ~= "table" then
		return value
	end
	local result = {}
	for key, inner in value do
		result[key] = copy(inner)
	end
	return result
end

function PlayerData.default()
	return copy(DEFAULTS)
end

function PlayerData.reconcile(data)
	local result = copy(data or {})
	for key, value in DEFAULTS do
		if result[key] == nil then
			result[key] = copy(value)
		end
	end
	return result
end

function PlayerData.snapshot(data)
	return copy(data)
end

function PlayerData.addCoins(data, amount: number)
	assert(amount == math.floor(amount) and amount >= 0, "coin amount must be a non-negative integer")
	data.coins += amount
end

function PlayerData.grantItem(data, itemId: string)
	data.inventory[itemId] = (data.inventory[itemId] or 0) + 1
end

return PlayerData
