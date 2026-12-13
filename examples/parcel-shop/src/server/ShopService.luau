--!strict
-- Wallets and purchases. Pure Luau state, so tests run without players.
local Pricing = require(script.Parent.Pricing)

export type Receipt = {
	receiptId: string,
	userId: number,
	itemId: string,
	quantity: number,
	total: number,
	balance: number,
}

export type PurchaseResult = { ok: true, receipt: Receipt } | { ok: false, error: string }

export type Shop = {
	startingBalance: number,
	balances: { [number]: number },
	nextReceipt: number,
}

local ShopService = {}

function ShopService.new(startingBalance: number): Shop
	return {
		startingBalance = startingBalance,
		balances = {},
		nextReceipt = 1,
	}
end

function ShopService.balance(shop: Shop, userId: number): number
	return shop.balances[userId] or shop.startingBalance
end

function ShopService.forget(shop: Shop, userId: number)
	shop.balances[userId] = nil
end

-- itemId and quantity come straight from a client, so their types are checked here.
function ShopService.purchase(shop: Shop, userId: number, itemId: unknown, quantity: unknown): PurchaseResult
	if typeof(itemId) ~= "string" or typeof(quantity) ~= "number" then
		return { ok = false, error = "invalid_request" }
	end
	local quote, problem = Pricing.quote(itemId, quantity)
	if not quote then
		return { ok = false, error = problem or "invalid_request" }
	end
	local balance = ShopService.balance(shop, userId)
	if balance < quote.total then
		return { ok = false, error = "insufficient_funds" }
	end
	balance -= quote.total
	shop.balances[userId] = balance
	local receiptId = string.format("R-%04d", shop.nextReceipt)
	shop.nextReceipt += 1
	return {
		ok = true,
		receipt = {
			receiptId = receiptId,
			userId = userId,
			itemId = quote.itemId,
			quantity = quote.quantity,
			total = quote.total,
			balance = balance,
		},
	}
end

return ShopService
