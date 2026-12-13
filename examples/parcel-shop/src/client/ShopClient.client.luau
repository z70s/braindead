-- Buys one parcel on join and shows what the server answered.
local ReplicatedStorage = game:GetService("ReplicatedStorage")

local ItemCatalog = require(ReplicatedStorage:WaitForChild("Shared"):WaitForChild("ItemCatalog"))

local purchaseParcel = ReplicatedStorage:WaitForChild("PurchaseParcel") :: RemoteFunction
local receiptIssued = ReplicatedStorage:WaitForChild("ReceiptIssued") :: RemoteEvent

local function buy(itemId: string, quantity: number)
	local result = purchaseParcel:InvokeServer(itemId, quantity)
	if result.ok then
		print(string.format("Bought %d x %s for %d coins", result.receipt.quantity, itemId, result.receipt.total))
	else
		warn(string.format("Purchase of %s failed: %s", itemId, result.error))
	end
	return result
end

receiptIssued.OnClientEvent:Connect(function(receipt)
	print(string.format("Receipt %s, balance %d", receipt.receiptId, receipt.balance))
end)

-- The cheapest parcel succeeds; the freight crate costs more than a new wallet holds.
local cheapest = ItemCatalog.list()[1]
buy(cheapest.id, 1)
buy("freight_crate", 1)
