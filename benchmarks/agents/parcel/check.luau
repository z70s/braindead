local Cart = require("./src/Cart")
local Pricing = require("./src/Pricing")
local Shop = require("./src/ShopService")
local Inventory = require("./src/Inventory")

local function equal(actual, expected, label)
	assert(actual == expected, string.format("%s expected %s, got %s", label, tostring(expected), tostring(actual)))
end

local rows = {
	a = { itemId = "small_parcel", quantity = 2 },
	b = { itemId = "freight_crate", quantity = 1 },
	c = { itemId = "small_parcel", quantity = 3 },
	d = { itemId = "medium_parcel", quantity = 1 },
}
local gift = Cart.request(rows, { a = true, b = false, c = true }, 22)
equal(gift.items.small_parcel, 5, "Selected parcel count")
equal(gift.items.freight_crate, nil, "Unchecked crate")
equal(gift.items.medium_parcel, nil, "Unselected row")
equal(gift.recipientId, 22, "Gift destination")
local other = Cart.request(rows, { c = true, d = true }, 11)
equal(other.items.small_parcel, 3, "Independent selection")
equal(other.items.medium_parcel, 1, "Second parcel type")

local function price(items, expected)
	local quote, problem = Pricing.quote(items)
	assert(quote, problem)
	equal(quote.total, expected, "Order price")
end

price({ small_parcel = 4 }, 60)
price({ small_parcel = 5 }, 68)
price({ small_parcel = 6 }, 81)
price({ small_parcel = 7 }, 95)
price({ small_parcel = 10 }, 135)
price({ medium_parcel = 5 }, 180)
price({ freight_crate = 1 }, 250)
price(other.items, 85)
price({ small_parcel = 4, medium_parcel = 1 }, 100)
price({ small_parcel = 5, medium_parcel = 5 }, 248)

local shop = Shop.new(100)
local function count(userId, itemId)
	return Inventory.count(shop.inventory, userId, itemId)
end

gift.total = 1
gift.buyerId = 33
local result = Shop.purchase(shop, 11, gift)
assert(result.ok, "Gift purchase should succeed")
local receipt = result.receipt
equal(receipt.receiptId, "R-0001", "First receipt")
equal(receipt.buyerId, 11, "Receipt buyer")
equal(receipt.recipientId, 22, "Receipt recipient")
equal(receipt.total, 68, "Gift charge")
equal(receipt.balance, 32, "Receipt balance")
equal(Shop.balance(shop, 11), 32, "Buyer wallet")
equal(Shop.balance(shop, 22), 100, "Recipient wallet")
equal(Shop.balance(shop, 33), 100, "Unrelated wallet")
equal(count(22, "small_parcel"), 5, "Recipient delivery")
equal(count(11, "small_parcel"), 0, "Sender inventory")
gift.items.small_parcel = 9
equal(receipt.items.small_parcel, 5, "Receipt after cart changes")
equal(count(22, "small_parcel"), 5, "Delivery after cart changes")

local function reject(request, expected)
	local failed = Shop.purchase(shop, 11, request)
	equal(failed.ok, false, "Rejected checkout")
	equal(failed.error, expected, "Failure reason")
	equal(failed.receipt, nil, "Rejected receipt")
	equal(Shop.balance(shop, 11), 32, "Buyer balance after rejection")
	equal(Shop.balance(shop, 22), 100, "Recipient balance after rejection")
	equal(count(22, "small_parcel"), 5, "Existing stock after rejection")
	equal(count(22, "medium_parcel"), 0, "Partial delivery after rejection")
	equal(count(11, "small_parcel"), 0, "Sender stock after rejection")
end

reject(nil, "invalid_request")
reject({ recipientId = 22 }, "invalid_request")
reject({ items = { small_parcel = 1 } }, "invalid_request")
for _, id in { 0, -1, 0.5, "22", math.huge, 0 / 0 } do
	reject({ recipientId = id, items = { small_parcel = 1 } }, "invalid_request")
end
reject(Cart.request(rows, {}, 22), "empty_cart")
reject({ recipientId = 22, items = { small_parcel = 1, missing = 1 } }, "unknown_item")
for _, quantity in { 0, -1, 1.5, "2", math.huge, 0 / 0 } do
	reject({ recipientId = 22, items = { small_parcel = quantity } }, "invalid_quantity")
end
rows.a.quantity = 8
reject(Cart.request(rows, { a = true, c = true }, 22), "limit_exceeded")
reject({ recipientId = 22, items = { medium_parcel = 6 } }, "limit_exceeded")
reject({ recipientId = 22, items = { freight_crate = 2 } }, "limit_exceeded")
reject({ recipientId = 22, items = { small_parcel = 1, medium_parcel = 1 } }, "insufficient_funds")

local selfOrder = { recipientId = 22, items = { small_parcel = 4, medium_parcel = 1 } }
local own = Shop.purchase(shop, 22, selfOrder)
assert(own.ok, "Exact balance should cover a self purchase")
equal(own.receipt.receiptId, "R-0002", "Receipt after rejected orders")
equal(own.receipt.total, 100, "Mixed order price")
equal(Shop.balance(shop, 22), 0, "Exact balance spent")
equal(count(22, "small_parcel"), 9, "Stock accumulated across purchases")
equal(count(22, "medium_parcel"), 1, "Mixed order delivery")
equal(Shop.balance(shop, 11), 32, "First buyer after self purchase")

print("Parcel Shop checks passed")
