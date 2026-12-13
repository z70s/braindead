--!strict
-- Old leaderboard script. The benchmark deletes this file after saving memories.
-- Synthetic benchmark fixture. Not a real game.

local DataStoreService = game:GetService("DataStoreService")

local store = DataStoreService:GetOrderedDataStore("TopCoins")

while true do
	local pages = store:GetSortedAsync(false, 100)
	local top = pages:GetCurrentPage()
	for rank, entry in top do
		print(rank, entry.key, entry.value)
	end
	task.wait(30)
end
