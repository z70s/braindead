-- Run the real Parcel Shop assertions offline under Lune. Only the Roblox
-- module tree is simulated. Never load Luau from memories or test manifests.
local fs = require("@lune/fs")
local luau = require("@lune/luau")
local process = require("@lune/process")
local root = process.args[1] or "examples/parcel-shop"
local shared = {}
local server = {}
local tests = {}
local services = {
    ReplicatedStorage = { Shared = shared },
    ServerScriptService = { Server = server },
}
local game = {}
function game:GetService(name)
    return assert(services[name], "Unknown service " .. name)
end

local function loadModule(path, parent)
    local contents = fs.readFile(root .. "/" .. path)
    return luau.load(luau.compile(contents), {
        debugName = path,
        environment = {
            game = game,
            shared = {},
            script = { Parent = parent },
            require = function(module)
                assert(type(module) == "table", "Missing fixture module")
                return module
            end,
        },
    })()
end

shared.ItemCatalog = loadModule("src/shared/ItemCatalog.luau", shared)
server.Pricing = loadModule("src/server/Pricing.luau", server)
server.ShopService = loadModule("src/server/ShopService.luau", server)
tests["ShopService.spec"] = loadModule("tests/ShopService.spec.luau", tests)
loadModule("tests/RunTests.server.luau", tests)
