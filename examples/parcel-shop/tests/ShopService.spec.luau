--!strict
-- Shop rules that a regression would break. Run by RunTests.server.luau.
local ServerScriptService = game:GetService("ServerScriptService")

local ShopService = require(ServerScriptService.Server.ShopService)

type Case = { name: string, run: () -> () }

local function expectEqual(actual: any, expected: any, label: string)
	if actual ~= expected then
		error(string.format("%s: expected %s, got %s", label, tostring(expected), tostring(actual)), 2)
	end
end

local cases: { Case } = {
	{
		name = "bulk purchase gets ten percent off and a receipt",
		run = function()
			local shop = ShopService.new(100)
			local result = ShopService.purchase(shop, 1, "small_parcel", 5)
			expectEqual(result.ok, true, "ok")
			if result.ok then
				expectEqual(result.receipt.total, 68, "total")
				expectEqual(result.receipt.balance, 32, "balance")
				expectEqual(result.receipt.receiptId, "R-0001", "receipt id")
			end
		end,
	},
	{
		name = "insufficient funds leave the wallet untouched",
		run = function()
			local shop = ShopService.new(100)
			local result = ShopService.purchase(shop, 1, "freight_crate", 1)
			expectEqual(result.ok, false, "ok")
			if not result.ok then
				expectEqual(result.error, "insufficient_funds", "error")
			end
			expectEqual(ShopService.balance(shop, 1), 100, "balance")
		end,
	},
	{
		name = "malformed client input is rejected",
		run = function()
			local shop = ShopService.new(100)
			for _, input in { { "small_parcel", 0 }, { "small_parcel", 1.5 }, { "small_parcel", 0 / 0 }, { 42, 1 } } do
				local result = ShopService.purchase(shop, 1, input[1], input[2])
				expectEqual(result.ok, false, "ok for " .. tostring(input[1]))
			end
			local unknown = ShopService.purchase(shop, 1, "gold_crate", 1)
			if not unknown.ok then
				expectEqual(unknown.error, "unknown_item", "error")
			end
		end,
	},
}

return cases
