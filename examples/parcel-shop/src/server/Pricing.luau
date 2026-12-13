--!strict
-- Turns a catalog item and a quantity into a price. Never trusts the caller.
local ReplicatedStorage = game:GetService("ReplicatedStorage")

local ItemCatalog = require(ReplicatedStorage.Shared.ItemCatalog)

export type Quote = {
	itemId: string,
	quantity: number,
	unitPrice: number,
	total: number,
}

export type QuoteError = "unknown_item" | "invalid_quantity" | "limit_exceeded"

local Pricing = {}

-- Five or more parcels in one purchase get ten percent off, rounded down.
Pricing.BULK_THRESHOLD = 5
Pricing.BULK_DISCOUNT = 0.1

function Pricing.quote(itemId: string, quantity: number): (Quote?, QuoteError?)
	local item = ItemCatalog.get(itemId)
	if not item then
		return nil, "unknown_item"
	end
	if quantity ~= quantity or quantity < 1 or quantity % 1 ~= 0 then
		return nil, "invalid_quantity"
	end
	if quantity > item.maxPerPurchase then
		return nil, "limit_exceeded"
	end
	local subtotal = item.price * quantity
	local discount = if quantity >= Pricing.BULK_THRESHOLD then math.floor(subtotal * Pricing.BULK_DISCOUNT) else 0
	return {
		itemId = item.id,
		quantity = quantity,
		unitPrice = item.price,
		total = subtotal - discount,
	}, nil
end

return Pricing
