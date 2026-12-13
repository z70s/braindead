-- Exposes the shop to clients through one RemoteFunction and one RemoteEvent.
local Players = game:GetService("Players")
local ReplicatedStorage = game:GetService("ReplicatedStorage")

local ShopService = require(script.Parent.ShopService)

local shop = ShopService.new(100)

-- Hooks are discovered at runtime, so these requires cannot be resolved statically.
local hooks = {}
for _, module in script.Parent.Hooks:GetChildren() do
	if module:IsA("ModuleScript") then
		table.insert(hooks, require(module))
	end
end

local purchaseParcel = Instance.new("RemoteFunction")
purchaseParcel.Name = "PurchaseParcel"
purchaseParcel.Parent = ReplicatedStorage

local receiptIssued = Instance.new("RemoteEvent")
receiptIssued.Name = "ReceiptIssued"
receiptIssued.Parent = ReplicatedStorage

purchaseParcel.OnServerInvoke = function(player: Player, itemId: unknown, quantity: unknown)
	local result = ShopService.purchase(shop, player.UserId, itemId, quantity)
	if result.ok then
		for _, hook in hooks do
			hook.onReceipt(result.receipt)
		end
		receiptIssued:FireClient(player, result.receipt)
	end
	return result
end

Players.PlayerRemoving:Connect(function(player)
	ShopService.forget(shop, player.UserId)
end)
