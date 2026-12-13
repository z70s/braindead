--!strict
-- Parcels the shop sells. Shared, so the client can list them and the
-- server can price them from the same data.

export type ItemId = string

export type Item = {
	id: ItemId,
	name: string,
	price: number,
	maxPerPurchase: number,
}

local ItemCatalog = {}

local ITEMS: { [ItemId]: Item } = table.freeze({
	small_parcel = { id = "small_parcel", name = "Small Parcel", price = 15, maxPerPurchase = 10 },
	medium_parcel = { id = "medium_parcel", name = "Medium Parcel", price = 40, maxPerPurchase = 5 },
	freight_crate = { id = "freight_crate", name = "Freight Crate", price = 250, maxPerPurchase = 1 },
})

function ItemCatalog.get(id: ItemId): Item?
	return ITEMS[id]
end

function ItemCatalog.list(): { Item }
	local items = {}
	for _, item in ITEMS do
		table.insert(items, item)
	end
	table.sort(items, function(a, b)
		return a.price < b.price
	end)
	return items
end

return ItemCatalog
