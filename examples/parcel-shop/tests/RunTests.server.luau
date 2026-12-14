-- Runs the shop spec on server start and fails loudly on any broken rule.
shared.ParcelShopTestsPassed = false
local cases = require(script.Parent["ShopService.spec"])

local failed = 0
for _, case in cases do
	local ok, problem = pcall(case.run)
	if ok then
		print("PASS " .. case.name)
	else
		failed += 1
		warn("FAIL " .. case.name .. ": " .. tostring(problem))
	end
end

if failed > 0 then
	error(string.format("%d of %d shop tests failed", failed, #cases))
end
print(string.format("All %d shop tests passed", #cases))
shared.ParcelShopTestsPassed = #cases > 0
