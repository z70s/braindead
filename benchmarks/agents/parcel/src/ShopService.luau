local Pricing = require("./Pricing")
local Inventory = require("./Inventory")

local ShopService = {}

function ShopService.new(startingBalance)
	return { startingBalance = startingBalance, balances = {}, inventory = {}, nextReceipt = 1 }
end

function ShopService.balance(shop, userId)
	return shop.balances[userId] or shop.startingBalance
end

-- The server supplies buyerId from the player invoking PurchaseParcel.
function ShopService.purchase(shop, buyerId, request)
	if type(request) ~= "table" then
		return { ok = false, error = "invalid_request" }
	end
	local recipientId = request.recipientId
	if type(recipientId) ~= "number" or recipientId < 1 or recipientId % 1 ~= 0 then
		return { ok = false, error = "invalid_request" }
	end

	local quote, problem = Pricing.quote(request.items)
	if not quote then
		return { ok = false, error = problem }
	end
	local balance = ShopService.balance(shop, buyerId)
	if balance < quote.total then
		return { ok = false, error = "insufficient_funds" }
	end

	balance -= quote.total
	shop.balances[buyerId] = balance
	Inventory.deliver(shop.inventory, recipientId, quote.items)
	local receipt = {
		receiptId = string.format("R-%04d", shop.nextReceipt),
		buyerId = buyerId,
		recipientId = recipientId,
		items = quote.items,
		total = quote.total,
		balance = balance,
	}
	shop.nextReceipt += 1
	return { ok = true, receipt = receipt }
end

return ShopService
