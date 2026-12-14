-- Offline harness for Trace.luau under Lune with mocked Roblox globals. No Studio.
-- Usage: lune run tests/trace_harness.luau <Trace.luau> <fixture-out.json>
local fs = require("@lune/fs")
local luau = require("@lune/luau")
local process = require("@lune/process")
local serde = require("@lune/serde")

local sourcePath, outPath = process.args[1], process.args[2]
local source = fs.readFile(sourcePath)

local function check(cond, message)
	if not cond then
		error("FAIL: " .. message, 2)
	end
end

local function signal()
	local s = { handlers = {} }
	function s:Connect(fn)
		local entry = { fn = fn, live = true }
		table.insert(self.handlers, entry)
		return { Disconnect = function()
			entry.live = false
		end }
	end
	function s:fire(...)
		for _, h in self.handlers do
			if h.live then
				h.fn(...)
			end
		end
	end
	return s
end

local function instance(className, name)
	local inst = { __instance = true, ClassName = className, Name = name, Parent = nil, attrs = {}, props = {} }
	inst.propSignals, inst.attrSignals = {}, {}
	inst.AttributeChanged = signal()
	inst.OnServerEvent, inst.OnClientEvent = signal(), signal()
	inst.sent = {}
	function inst:IsDescendantOf(_)
		return self.underPlayers == true
	end
	function inst:IsA(cls)
		return self.ClassName == cls
	end
	function inst:GetPropertyChangedSignal(prop)
		if self.props[prop] == nil then
			error(prop .. " is not a valid property")
		end
		self.propSignals[prop] = self.propSignals[prop] or signal()
		return self.propSignals[prop]
	end
	function inst:GetAttributeChangedSignal(attr)
		self.attrSignals[attr] = self.attrSignals[attr] or signal()
		return self.attrSignals[attr]
	end
	function inst:GetAttribute(attr)
		return self.attrs[attr]
	end
	function inst:setAttr(attr, value)
		self.attrs[attr] = value
		if self.attrSignals[attr] then
			self.attrSignals[attr]:fire()
		end
		self.AttributeChanged:fire(attr)
	end
	function inst:setProp(prop, value)
		self.props[prop] = value
		if self.propSignals[prop] then
			self.propSignals[prop]:fire()
		end
	end
	function inst:FireServer(...)
		table.insert(self.sent, { "FireServer", select("#", ...) })
	end
	function inst:FireClient(_player, ...)
		table.insert(self.sent, { "FireClient", select("#", ...) })
	end
	function inst:FireAllClients(...)
		table.insert(self.sent, { "FireAllClients", select("#", ...) })
	end
	function inst:InvokeServer(...)
		if self.fail then
			error("server failed", 0)
		end
		return "a", "b", select("#", ...)
	end
	return setmetatable(inst, { __index = function(t, k)
		local props = rawget(t, "props")
		return props and props[k]
	end })
end

local clock = 1765700000.000
local printed = {}

local function runtime(isServer)
	local shared = {}
	local players = { __instance = true }
	function players:GetPlayerFromCharacter(model)
		return model.isCharacter and {} or nil
	end
	local services = {
		HttpService = { JSONEncode = function(_, v)
			return serde.encode("json", v)
		end },
		Players = players,
		RunService = { IsServer = function()
			return isServer
		end },
	}
	local env = setmetatable({
		game = { GetService = function(_, name)
			return services[name]
		end },
		workspace = { GetServerTimeNow = function()
			clock += 0.0105
			return clock
		end },
		shared = shared,
		typeof = function(v)
			if type(v) == "table" and rawget(v, "__instance") then
				return "Instance"
			end
			return typeof(v)
		end,
		print = function(line)
			table.insert(printed, line)
		end,
	}, { __index = _G })
	local function load()
		return luau.load(luau.compile(source), { debugName = "Trace", environment = env })()
	end
	return load, shared
end

-- Server runtime
local loadServer, serverShared = runtime(true)
local Trace = loadServer()
check(serverShared.BraindeadTrace == Trace, "module publishes itself in shared")
check(loadServer() == Trace, "a second require (other cache) reuses the shared buffer")
check(Trace.side == "server", "side")

local door = instance("Part", "Door 12345678")
door.props.Transparency = 0
local buy = instance("RemoteEvent", "BuyItem")
local shop = instance("RemoteFunction", "ShopQuery")

Trace.mark("Ignored", "before-start")
Trace.start({ console = true, capacity = 4 })
Trace.mark("Round", "begin")
Trace.watch(door, { "Transparency" }, { attributes = { "Locked" }, label = "Door" })
Trace.observe(buy)
local handled = 0
buy.OnServerEvent:Connect(function()
	handled += 1
end)
Trace.handleInvoke(shop, function(_player, a)
	return a * 2
end)
door:setProp("Transparency", 0.5)
door:setAttr("Locked", true)
buy.OnServerEvent:fire({ Name = "SomePlayer", UserId = 99 }, "sword", 250)
check(handled == 1, "observe does not replace the game's handler")
local r = shop.OnServerInvoke({ Name = "SomePlayer" }, 21)
check(r == 42, "handleInvoke returns the handler result")
Trace.fireAllClients(buy, "x")
check(#buy.sent == 1 and buy.sent[1][1] == "FireAllClients", "fireAllClients forwards")

local page = serde.decode("json", Trace.export())
check(page.format == "braindead.trace" and page.v == 1 and page.side == "server", "export header")
-- 7 recorded with capacity 4: begin, property, attribute, receive, receive(invoke), return, fire
check(#page.events == 4 and page.dropped == 3, "ring buffer keeps the newest " .. #page.events .. "/" .. page.dropped)
check(page.events[1][1] == 4 and page.events[4][1] == 7, "oldest first")
check(page.events[4][5] == "fire" and page.events[4][6].d == "s2c", "fire event")
local small = serde.decode("json", Trace.export({ max = 2 }))
check(#small.events == 2 and small.more == true and small.next == 5, "paging with max")
local rest = serde.decode("json", Trace.export({ after = small.next }))
check(#rest.events == 2 and rest.more == false, "paging with after")
check(#printed == 7, "one console line per event, got " .. #printed)
check(string.sub(printed[1], 1, 18) == "[braindead.trace] ", "console marker")
for _, line in printed do
	check(not string.find(line, "sword") and not string.find(line, "250") and not string.find(line, "SomePlayer"), "no payloads or players in console")
end

-- Player-owned instances are labelled by class
local hum = instance("Humanoid", "Alice")
hum.underPlayers = true
hum.props.Health = 100
Trace.start({ capacity = 4 })
Trace.watch(hum, { "Health" })
hum:setProp("Health", 50)
local last = serde.decode("json", Trace.export()).events
check(last[#last][4] == "Humanoid", "player-owned label")
local ok = pcall(Trace.watch, door, { "NotAProperty" })
check(not ok, "unknown property fails loudly")
Trace.stop()
door:setAttr("Locked", false)
check(#serde.decode("json", Trace.export()).events == #last, "stop disconnects watches")

-- Full server trace for the fixture
Trace.clear()
Trace.start({ capacity = 100, console = false })
Trace.mark("Round", "begin")
Trace.watch(door, {}, { attributes = true, label = "Door" })
Trace.observe(buy)
buy.OnServerEvent:fire({}, "sword", 250)
door:setAttr("Locked", true)
Trace.mark("Round", "end")
local serverExport = Trace.export()

-- Client runtime
local loadClient = runtime(false)
local Client = loadClient()
check(Client.side == "client" and Client ~= Trace, "client runtime is separate")
Client.start()
Client.fireServer(buy, "sword", 250)
check(buy.sent[2][1] == "FireServer" and buy.sent[2][2] == 2, "fireServer forwards all args")
local a, b, n = Client.invokeServer(shop, 1, 2, 3)
check(a == "a" and b == "b" and n == 3, "invokeServer returns results")
shop.fail = true
local okInvoke, err = pcall(Client.invokeServer, shop)
check(not okInvoke and err == "server failed", "invokeServer re-raises")
local clientExport = Client.export()
local cev = serde.decode("json", clientExport).events
check(#cev == 5 and cev[3][5] == "return" and cev[3][6].n == 3 and cev[5][5] == "error", "client remote events")

fs.writeFile(outPath, serde.encode("json", {
	ok = true,
	["until"] = { ok = true },
	result = serverExport,
	clientResult = clientExport,
	console = { { level = "output", message = printed[1] } },
}, true))
print("trace harness ok")
