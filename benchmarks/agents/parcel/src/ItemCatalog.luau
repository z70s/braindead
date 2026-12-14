local items = {
	small_parcel = { price = 15, maxPerPurchase = 10 },
	medium_parcel = { price = 40, maxPerPurchase = 5 },
	freight_crate = { price = 250, maxPerPurchase = 1 },
}

local ItemCatalog = {}

function ItemCatalog.get(itemId)
	return items[itemId]
end

return ItemCatalog
