local Cart = {}

-- Each add action creates a separate row that the buyer can select later.
function Cart.request(rows, selected, recipientId)
	local items = {}
	for lineId, row in rows do
		if selected[lineId] then
			local previous = items[row.itemId] or 0
			items[row.itemId] = previous + row.quantity
		end
	end
	return { recipientId = recipientId, items = items }
end

return Cart
