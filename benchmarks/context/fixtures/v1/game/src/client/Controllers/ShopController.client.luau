--!strict
-- ShopController: opens the shop from a ProximityPrompt and sends purchase requests.
-- Synthetic benchmark fixture. Not a real game.

local Players = game:GetService("Players")
local ReplicatedStorage = game:GetService("ReplicatedStorage")
local MarketplaceService = game:GetService("MarketplaceService")

local Remotes = require(ReplicatedStorage.Shared.Remotes)

local player = Players.LocalPlayer
local gui = player:WaitForChild("PlayerGui"):WaitForChild("ShopGui") :: ScreenGui
local prompt = workspace:WaitForChild("ShopKeeper"):WaitForChild("ProximityPrompt") :: ProximityPrompt

local catalog = Remotes.GetShopCatalog:InvokeServer()

prompt.Triggered:Connect(function()
	gui.Enabled = not gui.Enabled
end)

for _, button in gui:WaitForChild("Items"):GetChildren() do
	if button:IsA("TextButton") then
		button.Activated:Connect(function()
			local quantity = tonumber(button:GetAttribute("Quantity")) or 1
			Remotes.PurchaseItem:FireServer(button.Name, quantity)
		end)
	end
end

for _, button in gui:WaitForChild("Gems"):GetChildren() do
	if button:IsA("TextButton") then
		button.Activated:Connect(function()
			MarketplaceService:PromptProductPurchase(player, button:GetAttribute("ProductId") :: number)
		end)
	end
end

return catalog
