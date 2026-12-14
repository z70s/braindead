local Inventory = {}

function Inventory.count(inventory, userId, itemId)
	local stock = inventory[userId]
	return if stock then stock[itemId] or 0 else 0
end

function Inventory.deliver(inventory, userId, items)
	local stock = inventory[userId] or {}
	for itemId, quantity in items do
		stock[itemId] = (stock[itemId] or 0) + quantity
	end
	inventory[userId] = stock
end

return Inventory
