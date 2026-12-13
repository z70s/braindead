--!strict
-- PetCatalog: static pet definitions. Models live in ReplicatedStorage.PetModels.
-- Synthetic benchmark fixture. Not a real game.

local ReplicatedStorage = game:GetService("ReplicatedStorage")

local models = ReplicatedStorage:WaitForChild("PetModels")

return {
	ember_fox = { rarity = "rare", speedBonus = 0.05, model = models:WaitForChild("EmberFox") },
	moss_turtle = { rarity = "common", speedBonus = 0.0, model = models:WaitForChild("MossTurtle") },
	tide_ray = { rarity = "epic", speedBonus = 0.1, model = models:WaitForChild("TideRay") },
	glint_owl = { rarity = "legendary", speedBonus = 0.15, model = models:WaitForChild("GlintOwl") },
}
