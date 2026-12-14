local ItemCatalog = require("./ItemCatalog")

local Pricing = {}
local BULK_THRESHOLD = 5

function Pricing.quote(items)
	if type(items) ~= "table" then
		return nil, "invalid_request"
	end
	if next(items) == nil then
		return nil, "empty_cart"
	end

	local total = 0
	for itemId, quantity in items do
		local item = ItemCatalog.get(itemId)
		if not item then
			return nil, "unknown_item"
		end
		if type(quantity) ~= "number" or quantity < 1 or quantity % 1 ~= 0 then
			return nil, "invalid_quantity"
		end
		if quantity > item.maxPerPurchase then
			return nil, "limit_exceeded"
		end

		local subtotal = quantity * item.price
		local discount = if quantity >= BULK_THRESHOLD then math.floor(subtotal / 10) else 0
		total += subtotal - discount
	end
	return { items = table.clone(items), total = total }
end

return Pricing
