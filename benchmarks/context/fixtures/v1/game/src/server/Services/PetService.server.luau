--!strict
-- PetService: equipping and following pets.
-- Synthetic benchmark fixture. Not a real game.

local ReplicatedStorage = game:GetService("ReplicatedStorage")
local Players = game:GetService("Players")

local Remotes = require(ReplicatedStorage.Shared.Remotes)
local RemoteGuard = require(script.Parent.Parent.Security.RemoteGuard)
local DataService = require(script.Parent.DataService)
local PetCatalog = require(ReplicatedStorage.Shared.PetCatalog)

local MAX_EQUIPPED = 3

local equipped: { [Player]: { string } } = {}

local PetService = {}

local function spawnFollower(player: Player, petId: string)
	local info = PetCatalog[petId]
	if not info then
		return
	end
	local character = player.Character
	if not character then
		return
	end
	local model = info.model:Clone()
	model.Name = petId
	model:SetAttribute("Owner", player.UserId)
	model.Parent = character
end

local function onEquipPet(player: Player, petId: unknown)
	local args = RemoteGuard.check(player, "EquipPet", petId)
	if not args then
		return
	end
	local profile = DataService.getProfile(player)
	if not profile then
		return
	end
	-- Ownership comes from the profile, never from the client.
	if not profile.Data.OwnedPets[args.petId] then
		return
	end
	local list = equipped[player] or {}
	if #list >= MAX_EQUIPPED or table.find(list, args.petId) then
		return
	end
	table.insert(list, args.petId)
	equipped[player] = list
	spawnFollower(player, args.petId)
end

function PetService.start()
	Remotes.EquipPet.OnServerEvent:Connect(onEquipPet)
	Players.PlayerRemoving:Connect(function(player)
		equipped[player] = nil
		RemoteGuard.forget(player)
	end)
end

PetService.start()

return PetService
