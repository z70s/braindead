--!strict
-- TradeService: two-player pet trades through a server-side escrow.
-- Synthetic benchmark fixture. Not a real game.

local Players = game:GetService("Players")
local ReplicatedStorage = game:GetService("ReplicatedStorage")
local HttpService = game:GetService("HttpService")

local Remotes = require(ReplicatedStorage.Shared.Remotes)
local Config = require(ReplicatedStorage.Shared.Config)
local RemoteGuard = require(script.Parent.Parent.Security.RemoteGuard)
local DataService = require(script.Parent.DataService)

type Offer = { from: Player, to: Player, pets: { string }, accepted: { [Player]: boolean } }

local openTrades: { [string]: Offer } = {}
local shuttingDown = false

local TradeService = {}

local function ownsAll(player: Player, pets: { string }): boolean
	local profile = DataService.getProfile(player)
	if not profile then
		return false
	end
	for _, petId in pets do
		if not profile.Data.OwnedPets[petId] then
			return false
		end
	end
	return true
end

-- Both sides move in one step: remove from both owners first, then add.
-- Never commit while the server is closing; BindToClose cancels instead.
local function commitEscrow(tradeId: string)
	local offer = openTrades[tradeId]
	if not offer or shuttingDown then
		return false
	end
	if not (ownsAll(offer.from, offer.pets)) then
		openTrades[tradeId] = nil
		return false
	end
	local fromProfile = DataService.getProfile(offer.from)
	local toProfile = DataService.getProfile(offer.to)
	if not fromProfile or not toProfile then
		return false
	end
	for _, petId in offer.pets do
		fromProfile.Data.OwnedPets[petId] = nil
	end
	for _, petId in offer.pets do
		toProfile.Data.OwnedPets[petId] = true
	end
	fromProfile.dirty = true
	toProfile.dirty = true
	openTrades[tradeId] = nil
	return true
end

local function onRequestTrade(player: Player, targetUserId: unknown, pets: unknown)
	local args = RemoteGuard.check(player, "RequestTrade", targetUserId)
	if not args or typeof(pets) ~= "table" then
		return
	end
	local target = Players:GetPlayerByUserId(args.targetUserId)
	if not target or target == player then
		return
	end
	local list = {}
	for i, petId in pets :: { unknown } do
		if i > Config.MAX_TRADE_SLOTS or typeof(petId) ~= "string" then
			return
		end
		table.insert(list, petId :: string)
	end
	local tradeId = HttpService:GenerateGUID(false)
	openTrades[tradeId] = { from = player, to = target, pets = list, accepted = {} }
end

local function onConfirmTrade(player: Player, tradeId: unknown)
	if typeof(tradeId) ~= "string" then
		return
	end
	local offer = openTrades[tradeId :: string]
	if not offer or (player ~= offer.from and player ~= offer.to) then
		return
	end
	offer.accepted[player] = true
	if offer.accepted[offer.from] and offer.accepted[offer.to] then
		task.delay(Config.TRADE_CONFIRM_SECONDS, commitEscrow, tradeId)
	end
end

function TradeService.start()
	Remotes.RequestTrade.OnServerEvent:Connect(onRequestTrade)
	Remotes.ConfirmTrade.OnServerEvent:Connect(onConfirmTrade)
	game:BindToClose(function()
		shuttingDown = true
		table.clear(openTrades)
	end)
end

TradeService.start()

return TradeService
