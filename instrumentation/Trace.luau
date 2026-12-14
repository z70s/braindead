-- Trace: optional, explicit runtime tracing for Braindead (format braindead.trace v1).
--
-- Place this ModuleScript where server and client code can require it, for example
-- ReplicatedStorage.Trace. Nothing is recorded until Trace.start() runs in that
-- runtime, and only what you route through this module is recorded: it never patches
-- other scripts, never hooks metatables and never runs code it receives.
--
-- Recorded per event: a sequence number, workspace:GetServerTimeNow() in ms, the kind
-- (remote, state, marker), a label, an action and a small detail. Never recorded:
-- remote arguments or return values, property or attribute values (only typeof),
-- players, user IDs or player names. Labels are reduced to [A-Za-z0-9_.:/-] and runs
-- of 5+ digits become "#"; Braindead sanitizes again on import.
--
-- Read the buffer from a Renium chunk, for example:
--   rbx --output-mode json test --until 'shared.Ready' \
--     --result 'return shared.BraindeadTrace.export()' \
--     --client-result 'return shared.BraindeadTrace.export()'
-- The buffer lives in `shared`, so a chunk with its own require cache still finds it.

local HttpService = game:GetService("HttpService")
local Players = game:GetService("Players")
local RunService = game:GetService("RunService")

local FORMAT = "braindead.trace"
local MARKER = "[braindead.trace] "
local SIDE = if RunService:IsServer() then "server" else "client"
local DEFAULT_CAPACITY = 2000
local MAX_CAPACITY = 10000
local DEFAULT_EXPORT = 200
local MAX_EXPORT = 1000
-- Renium cuts printed results past 12,000 characters; stay below that per page.
local DEFAULT_CHARS = 11000
local VIA = { RemoteEvent = true, UnreliableRemoteEvent = true, RemoteFunction = true }

local existing = shared.BraindeadTrace
if type(existing) == "table" and existing.v == 1 then
	return existing
end

local Trace = { v = 1, side = SIDE }
local state = {
	active = false,
	console = false,
	capacity = DEFAULT_CAPACITY,
	ring = {},
	head = 0,
	count = 0,
	seq = 0,
	dropped = 0,
	connections = {},
}

local function clean(text)
	if type(text) ~= "string" then
		return nil
	end
	local s = string.sub(text, 1, 256)
	s = string.gsub(s, "[^%w_%.:/%-]", "_")
	s = string.gsub(s, "%d%d%d%d%d+", "#")
	s = string.gsub(s, "_+", "_")
	s = string.gsub(string.sub(s, 1, 64), "^_+", "")
	s = string.gsub(s, "_+$", "")
	if s == "" then
		return nil
	end
	return s
end

-- Instances that belong to a player are labelled by class, never by their name.
local function playerOwned(instance)
	if instance:IsDescendantOf(Players) then
		return true
	end
	local node = instance
	while node do
		if node:IsA("Model") and Players:GetPlayerFromCharacter(node) then
			return true
		end
		node = node.Parent
	end
	return false
end

local function nameOf(instance, label)
	if label ~= nil then
		return clean(label) or error("Trace: label must contain a letter or digit", 3)
	end
	if playerOwned(instance) then
		return instance.ClassName
	end
	return clean(instance.Name) or instance.ClassName
end

local function record(kind, name, action, detail)
	if not state.active then
		return
	end
	state.seq += 1
	local event = { state.seq, math.floor(workspace:GetServerTimeNow() * 1000), kind, name, action, detail }
	if state.count < state.capacity then
		state.count += 1
	else
		state.dropped += 1
	end
	state.head = state.head % state.capacity + 1
	state.ring[state.head] = event
	if state.console then
		print(MARKER .. HttpService:JSONEncode({ format = FORMAT, v = 1, side = SIDE, events = { event } }))
	end
end

local function remoteInfo(remote, label)
	assert(typeof(remote) == "Instance" and VIA[remote.ClassName], "Trace: expected a remote instance")
	return nameOf(remote, label), remote.ClassName
end

local function track(connection)
	table.insert(state.connections, connection)
	return connection
end

--- Start (or reconfigure) recording in this runtime.
--- options.capacity: ring buffer size (default 2000, max 10000); oldest events are dropped.
--- options.console: also print each event as one "[braindead.trace] {json}" line.
function Trace.start(options)
	options = options or {}
	local capacity = math.clamp(math.floor(tonumber(options.capacity) or DEFAULT_CAPACITY), 1, MAX_CAPACITY)
	if capacity ~= state.capacity then
		-- Resizing keeps no old events, so the ring stays consistent.
		state.ring, state.head, state.count = {}, 0, 0
		state.capacity = capacity
	end
	state.console = options.console == true
	state.active = true
end

--- Stop recording and disconnect every watch and observer. The buffer stays readable.
function Trace.stop()
	state.active = false
	for _, connection in state.connections do
		connection:Disconnect()
	end
	table.clear(state.connections)
end

--- Empty the buffer. Sequence numbers keep counting so imports stay distinct.
function Trace.clear()
	state.ring, state.head, state.count, state.dropped = {}, 0, 0, 0
end

--- Record an explicit marker, e.g. Trace.mark("Round", "begin").
function Trace.mark(name, action)
	local label = clean(name) or error("Trace.mark: name must contain a letter or digit", 2)
	record("m", label, clean(action) or "mark")
end

--- Record changes of selected properties and attributes of one instance.
--- options.attributes: true for every attribute, or a list of attribute names.
--- options.label: the label to record instead of the instance name.
function Trace.watch(instance, properties, options)
	assert(typeof(instance) == "Instance", "Trace.watch: expected an Instance")
	options = options or {}
	local name = nameOf(instance, options.label)
	for _, property in properties or {} do
		local p = clean(property) or error("Trace.watch: invalid property name", 2)
		local ok, signal = pcall(instance.GetPropertyChangedSignal, instance, property)
		if not ok then
			error("Trace.watch: " .. p .. " is not a property of " .. instance.ClassName, 2)
		end
		track(signal:Connect(function()
			local readable, value = pcall(function()
				return (instance :: any)[property]
			end)
			record("s", name, "property", { p = p, vt = if readable then typeof(value) else "other" })
		end))
	end
	local attributes = options.attributes
	if attributes == true then
		track(instance.AttributeChanged:Connect(function(attribute)
			local p = clean(attribute)
			if p then
				record("s", name, "attribute", { p = p, vt = typeof(instance:GetAttribute(attribute)) })
			end
		end))
	elseif type(attributes) == "table" then
		for _, attribute in attributes do
			local p = clean(attribute) or error("Trace.watch: invalid attribute name", 2)
			track(instance:GetAttributeChangedSignal(attribute):Connect(function()
				record("s", name, "attribute", { p = p, vt = typeof(instance:GetAttribute(attribute)) })
			end))
		end
	end
end

--- Add a listener that records each received RemoteEvent / UnreliableRemoteEvent.
--- It only listens; it does not change how the game handles the event. Connect it
--- after the game's own handler: on a client, Roblox hands queued events to the first
--- connection only.
function Trace.observe(remote, label)
	local name, via = remoteInfo(remote, label)
	assert(via ~= "RemoteFunction", "Trace.observe: wrap RemoteFunctions with Trace.handleInvoke or Trace.invokeServer")
	if SIDE == "server" then
		track(remote.OnServerEvent:Connect(function(_player, ...)
			record("r", name, "receive", { d = "c2s", via = via, n = select("#", ...) })
		end))
	else
		track(remote.OnClientEvent:Connect(function(...)
			record("r", name, "receive", { d = "s2c", via = via, n = select("#", ...) })
		end))
	end
end

--- Client: record and send remote:FireServer(...).
function Trace.fireServer(remote, ...)
	local name, via = remoteInfo(remote)
	record("r", name, "fire", { d = "c2s", via = via, n = select("#", ...) })
	remote:FireServer(...)
end

--- Server: record and send remote:FireClient(player, ...). The player is not recorded.
function Trace.fireClient(remote, player, ...)
	local name, via = remoteInfo(remote)
	record("r", name, "fire", { d = "s2c", via = via, n = select("#", ...) })
	remote:FireClient(player, ...)
end

--- Server: record and send remote:FireAllClients(...).
function Trace.fireAllClients(remote, ...)
	local name, via = remoteInfo(remote)
	record("r", name, "fire", { d = "s2c", via = via, n = select("#", ...) })
	remote:FireAllClients(...)
end

--- Client: record and call remoteFunction:InvokeServer(...); errors are re-raised.
function Trace.invokeServer(remote, ...)
	local name, via = remoteInfo(remote)
	assert(via == "RemoteFunction", "Trace.invokeServer: expected a RemoteFunction")
	record("r", name, "invoke", { d = "c2s", via = via, n = select("#", ...) })
	local results = table.pack(pcall(remote.InvokeServer, remote, ...))
	if not results[1] then
		record("r", name, "error", { d = "c2s", via = via })
		error(results[2], 0)
	end
	record("r", name, "return", { d = "c2s", via = via, n = results.n - 1 })
	return table.unpack(results, 2, results.n)
end

--- Server: set remoteFunction.OnServerInvoke to handler, recording each call.
function Trace.handleInvoke(remote, handler)
	local name, via = remoteInfo(remote)
	assert(via == "RemoteFunction", "Trace.handleInvoke: expected a RemoteFunction")
	assert(SIDE == "server", "Trace.handleInvoke: call it on the server")
	remote.OnServerInvoke = function(player, ...)
		record("r", name, "receive", { d = "c2s", via = via, n = select("#", ...) })
		local results = table.pack(pcall(handler, player, ...))
		if not results[1] then
			record("r", name, "error", { d = "c2s", via = via })
			error(results[2], 0)
		end
		record("r", name, "return", { d = "c2s", via = via, n = results.n - 1 })
		return table.unpack(results, 2, results.n)
	end
end

--- Return buffered events, oldest first, as one JSON string.
--- options.after: only events with a larger sequence number (use the previous `next`).
--- options.max: events per page (default 200, max 1000).
--- options.chars: approximate size limit per page (default 11000).
function Trace.export(options)
	options = options or {}
	local after = tonumber(options.after) or 0
	local max = math.clamp(math.floor(tonumber(options.max) or DEFAULT_EXPORT), 1, MAX_EXPORT)
	local budget = math.max(256, math.floor(tonumber(options.chars) or DEFAULT_CHARS))
	local events, size, last, more = {}, 160, after, false
	local first = (state.head - state.count) % state.capacity
	for i = 1, state.count do
		local event = state.ring[(first + i - 1) % state.capacity + 1]
		if event[1] > after then
			local length = #HttpService:JSONEncode(event) + 1
			if #events >= max or size + length > budget then
				more = true
				break
			end
			table.insert(events, event)
			size += length
			last = event[1]
		end
	end
	return HttpService:JSONEncode({
		format = FORMAT,
		v = 1,
		side = SIDE,
		dropped = state.dropped,
		more = more,
		next = last,
		events = events,
	})
end

shared.BraindeadTrace = Trace
return Trace
