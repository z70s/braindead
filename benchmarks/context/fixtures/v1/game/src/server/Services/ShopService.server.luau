--!strict
-- ShopService: developer products, receipts and the item shop.
-- Synthetic benchmark fixture. Not a real game.

local MarketplaceService = game:GetService("MarketplaceService")
local DataStoreService = game:GetService("DataStoreService")
local Players = game:GetService("Players")
local ReplicatedStorage = game:GetService("ReplicatedStorage")

local Remotes = require(ReplicatedStorage.Shared.Remotes)
local Config = require(ReplicatedStorage.Shared.Config)
local RemoteGuard = require(script.Parent.Parent.Security.RemoteGuard)
local DataService = require(script.Parent.DataService)

local PurchaseLedger = DataStoreService:GetDataStore("PurchaseLedger_v2")

local PRODUCTS: { [number]: { gems: number } } = {
	[1795001] = { gems = 100 },
	[1795002] = { gems = 550 },
	[1795003] = { gems = 1200 },
}

local ShopService = {}

local function grantGems(player: Player, amount: number): boolean
	local profile = DataService.getProfile(player)
	if not profile then
		return false
	end
	profile.Data.Gems += amount
	return true
end

-- Receipts can be delivered more than once (rejoin, server crash, retries).
-- The ledger entry is written before we report PurchaseGranted.
local function processReceipt(receipt)
	local player = Players:GetPlayerByUserId(receipt.PlayerId)
	if not player then
		return Enum.ProductPurchaseDecision.NotProcessedYet
	end
	local product = PRODUCTS[receipt.ProductId]
	if not product then
		warn("[Shop] unknown product", receipt.ProductId)
		return Enum.ProductPurchaseDecision.NotProcessedYet
	end

	local alreadyGranted = false
	local ok, err = pcall(function()
		PurchaseLedger:UpdateAsync(receipt.PurchaseId, function(previous)
			if previous then
				alreadyGranted = true
				return nil
			end
			return { userId = receipt.PlayerId, productId = receipt.ProductId, at = os.time() }
		end)
	end)
	if not ok then
		warn("[Shop] ledger write failed", err)
		return Enum.ProductPurchaseDecision.NotProcessedYet
	end
	if alreadyGranted then
		return Enum.ProductPurchaseDecision.PurchaseGranted
	end
	if not grantGems(player, product.gems) then
		return Enum.ProductPurchaseDecision.NotProcessedYet
	end
	return Enum.ProductPurchaseDecision.PurchaseGranted
end

local function onPurchaseItem(player: Player, itemId: unknown, quantity: unknown)
	local args = RemoteGuard.check(player, "PurchaseItem", itemId, quantity)
	if not args then
		return
	end
	local price = Config.ItemPrices[args.itemId]
	if not price then
		return
	end
	local profile = DataService.getProfile(player)
	if profile and profile.Data.Coins >= price * args.quantity then
		profile.Data.Coins -= price * args.quantity
		profile.Data.Items[args.itemId] = (profile.Data.Items[args.itemId] or 0) + args.quantity
	end
end

function ShopService.start()
	MarketplaceService.ProcessReceipt = processReceipt
	Remotes.PurchaseItem.OnServerEvent:Connect(onPurchaseItem)
end

ShopService.start()

return ShopService
