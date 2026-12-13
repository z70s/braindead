--!strict
-- Keeps the last receipts in memory for support questions.
local ShopService = require(script.Parent.Parent.ShopService)

type Receipt = ShopService.Receipt

local AuditLog = {}

local LIMIT = 50
local entries: { Receipt } = {}

function AuditLog.onReceipt(receipt: Receipt)
	table.insert(entries, receipt)
	if #entries > LIMIT then
		table.remove(entries, 1)
	end
end

function AuditLog.recent(): { Receipt }
	return table.clone(entries)
end

return AuditLog
