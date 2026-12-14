"""Two deterministic Luau games for fresh-agent trials. All content is synthetic."""
from __future__ import annotations

import hashlib
import itertools
import json
from pathlib import Path

LIMIT = 16
GAMES = ("harbor", "caves")

HARBOR = {
    "task": """In Harbor Dispatch, timed cargo orders regressed after a server refactor.
A fresh order at a busy port sometimes appears delivered already. Loading a
second crate type can put a boat over capacity. The express bonus is lost on
arrival exactly at the deadline. Fix all three while preserving retry behavior,
late base pay, partial loads, and per-port progress.""",
    "query": "cargo orders already delivered, boat capacity and express bonus deadline",
    "rules": [
        ("Receipts", "Delivery receipts", "Only the same port and order number identify a retry. The board reuses numbers in other ports."),
        ("Hold", "Boat cargo capacity", "All loaded cargo counts towards capacity in weight units. Reject a batch as a whole if it would not fit."),
        ("Invoice", "Express bonus on delivery", "Pay express through the final second of the deadline. Keep the base fare for late cargo."),
        ("Dispatch", "Order processing", "Once paid, a delivery cannot consume another batch of crates. Check receipts first."),
        ("Dispatch", "Captain progression", "Credit a delivery only in its destination port. Each port has its own rank curve."),
    ],
    "edits": [
        ("Receipts", 'return port .. "/" .. tostring(number)', 'return tostring(number)'),
        ("Hold", "local weight = Hold.weight(boat)", "local weight = 0"),
        ("Invoice", "if arrived <= order.deadline then", "if arrived < order.deadline then"),
    ],
    "regions": """Amber Bay Bluefin Cloud Coral Cove Drift Ember Glass Gull Iron Jetty Kelp Lantern Mango
                  Marsh Narwhal Palm Pearl Reef Sail Salt Shell Tide""",
    "nouns": ("Port", "Ferry", "cargo", "Captain"),
    "modules": {
        "Receipts": """local Receipts = {}

local function key(port, number)
    return port .. "/" .. tostring(number)
end

function Receipts.lookup(log, order)
    return log[key(order.port, order.number)]
end

function Receipts.issue(log, order, fare)
    local entry = { port = order.port, number = order.number, paid = fare }
    log[key(order.port, order.number)] = entry
    return entry
end

return Receipts
""",
        "Hold": """local Hold = {}

function Hold.weight(boat)
    local total = 0
    for _, stack in boat.stacks do
        total += stack.units * stack.mass
    end
    return total
end

function Hold.load(boat, crate, units)
    if units <= 0 or units % 1 ~= 0 then return false end
    local old = boat.stacks[crate.kind]
    if old and old.mass ~= crate.mass then return false end
    local weight = Hold.weight(boat)
    if weight + crate.mass * units > boat.capacity then return false end
    boat.stacks[crate.kind] = { mass = crate.mass, units = units + (if old then old.units else 0) }
    return true
end

function Hold.remove(boat, kind, units)
    local stack = boat.stacks[kind]
    if not stack or units <= 0 or stack.units < units then return false end
    stack.units -= units
    if stack.units == 0 then boat.stacks[kind] = nil end
    return true
end

return Hold
""",
        "Invoice": """local Invoice = {}

function Invoice.base(order)
    return order.rate * order.units
end

function Invoice.total(order, arrived)
    local value = Invoice.base(order)
    if arrived <= order.deadline then
        value += math.floor(value * order.expressPercent / 100)
    end
    return value
end

return Invoice
""",
        "Dispatch": """local Receipts = require("./Receipts")
local Hold = require("./Hold")
local Invoice = require("./Invoice")

local Dispatch = {}

function Dispatch.new(capacity)
    return { capacity = capacity, stacks = {}, log = {}, credits = 0, progress = {} }
end

function Dispatch.deliver(boat, order, now)
    local paid = Receipts.lookup(boat.log, order)
    if paid then return paid, "duplicate" end
    if not Hold.remove(boat, order.kind, order.units) then return nil, "missing" end
    local fare = Invoice.total(order, now)
    boat.credits += fare
    boat.progress[order.port] = (boat.progress[order.port] or 0) + 1
    return Receipts.issue(boat.log, order, fare), "delivered"
end

return Dispatch
""",
    },
    "check": """local Dispatch = require("./src/server/Dispatch")
local Hold = require("./src/server/Hold")

for i, zone in zones do
    local boat = Dispatch.new(zone.mass * 8)
    local first = { kind = zone.object, mass = zone.mass }
    local second = { kind = "fuel", mass = zone.mass * 2 }
    assert(Hold.load(boat, first, 3))
    assert(not Hold.load(boat, second, 3), "overweight batch accepted")
    assert(Hold.weight(boat) == zone.mass * 3)
    assert(Hold.load(boat, second, 2))
    assert(Hold.load(boat, first, 1))
    assert(not Hold.load(boat, first, 1))
    local order = {
        port = zone.name, kind = first.kind, units = 2, number = i,
        rate = 30 + i, expressPercent = 25, deadline = 100 + i,
    }
    local paid, status = Dispatch.deliver(boat, order, order.deadline)
    local fare = 2 * order.rate + math.floor(order.rate / 2)
    assert(status == "delivered" and paid.paid == fare, "deadline payout")
    local again, retry = Dispatch.deliver(boat, order, order.deadline + 1)
    assert(again == paid and retry == "duplicate" and boat.credits == fare)
    local other = table.clone(order)
    other.port = zones[i % #zones + 1].name
    local late, result = Dispatch.deliver(boat, other, order.deadline + 1)
    assert(result == "delivered" and late.paid == 2 * order.rate, "other destination rejected")
    assert(boat.progress[other.port] == 1 and boat.progress[order.port] == 1)
    assert(boat.stacks[first.kind] == nil and boat.credits == fare + late.paid)
    other.number += 1
    assert(Dispatch.deliver(boat, other, 0) == nil)
    assert(Hold.load(boat, first, 2))
    assert(Dispatch.deliver(boat, other, 0).paid == fare)
end
""",
}

CAVES = {
    "task": """In Lantern Delve, the cooperative cave run has three regressions.
A lantern loses charge while the party is paused. Helpers who join after
the first beacon can receive the full route reward despite missing a beacon.
Players report that a worse time replaces their personal best on a repeat
clear. Repair the underlying rules. Preserve local bests on other routes,
energy limits, participation credit and ties.""",
    "query": "lantern charge during pause, beacon participation reward and route best time",
    "rules": [
        ("Lantern", "Paused lantern drain", "Advance the clock even while paused. Only burn charge from active play."),
        ("Attendance", "Beacon participation reward", "A helper must light every distinct beacon for full pay. Others who helped get a single consolation token."),
        ("Records", "Personal best time", "Keep the lowest elapsed time for each route. Ties leave the original record and badge intact."),
        ("Run", "Cave settlement", "Close the party once. A repeat close must not grant rewards twice."),
        ("Run", "Route completions", "Only full clears set records. Keep participation credit independent from route records."),
    ],
    "edits": [
        ("Lantern", "if not paused then", "if true then"),
        ("Attendance", "if count == required then", "if count >= 1 then"),
        ("Records", "if old and old.seconds <= seconds then", "if old and old.seconds == seconds then"),
    ],
    "regions": """Arch Ash Azure Basalt Brass Chasm Cinder Copper Crystal Dawn Deep Dust Echo Fern Flint
                  Frost Jade Lava Moon Moss Opal Quartz Shale Spark""",
    "nouns": ("Cave", "Delve", "relic", "Explorer"),
    "modules": {
        "Lantern": """local Lantern = {}

function Lantern.new(capacity, now)
    return { limit = capacity, charge = capacity, last = now }
end

function Lantern.advance(light, now, paused)
    if now <= light.last then return end
    local elapsed = now - light.last
    light.last = now
    if not paused then
        light.charge = math.max(0, light.charge - elapsed)
    end
end

function Lantern.refill(light, amount)
    light.charge = math.min(light.limit, light.charge + math.max(0, amount))
end

return Lantern
""",
        "Attendance": """local Attendance = {}

function Attendance.mark(player, beacon)
    player.lit[beacon] = true
end

function Attendance.reward(player, required, full)
    local count = 0
    for _, lit in player.lit do
        if lit then count += 1 end
    end
    if count == required then
        return full, true
    end
    return if count > 0 then 1 else 0, false
end

return Attendance
""",
        "Records": """local Records = {}

function Records.submit(book, route, seconds, badge)
    local old = book[route]
    if old and old.seconds <= seconds then
        return false
    end
    book[route] = { seconds = seconds, badge = badge }
    return true
end

return Records
""",
        "Run": """local Attendance = require("./Attendance")
local Records = require("./Records")
local Lantern = require("./Lantern")
local Run = {}

function Run.start(route, count, award, capacity, now)
    return {
        route = route, count = count, award = award,
        light = Lantern.new(capacity, now), closed = false, members = {},
    }
end

function Run.join(run, profile)
    local player = { profile = profile, lit = {} }
    table.insert(run.members, player)
    return player
end

function Run.close(run, seconds, badge)
    if run.closed then return false end
    run.closed = true
    for _, member in run.members do
        local pay, clear = Attendance.reward(member, run.count, run.award)
        local profile = member.profile
        profile.coins += pay
        if clear then Records.submit(profile.records, run.route, seconds, badge) end
    end
    return true
end

return Run
""",
    },
    "check": """local Run = require("./src/server/Run")
local Attendance = require("./src/server/Attendance")
local Lantern = require("./src/server/Lantern")
local Records = require("./src/server/Records")

for i, zone in zones do
    local run = Run.start(zone.name, 3 + i % 4, zone.mass + 12, 60, i)
    local light = run.light
    Lantern.advance(light, i + 6, false)
    Lantern.advance(light, i + 25, true)
    assert(light.charge == 54, "charge during pause")
    Lantern.advance(light, i + 28, false)
    assert(light.charge == 51 and light.last == i + 28)
    Lantern.advance(light, i + 200, false)
    assert(light.charge == 0)
    Lantern.refill(light, 200)
    assert(light.charge == 60)
    local function join()
        return Run.join(run, { coins = 10, records = {} })
    end
    local lead, helper, watcher = join(), join(), join()
    for b = 1, run.count do
        Attendance.mark(lead, b)
        if b > 1 then Attendance.mark(helper, b) end
    end
    Attendance.mark(helper, run.count)
    assert(Run.close(run, 30, "first") and not Run.close(run, 30, "second"))
    assert(helper.profile.coins == 11 and not next(helper.profile.records), "partial pay")
    assert(watcher.profile.coins == 10 and lead.profile.coins == 10 + run.award)
    local book = lead.profile.records
    assert(book[zone.name].seconds == 30)
    assert(Records.submit(book, "other", 40, "other"))
    assert(not Records.submit(book, zone.name, 30 + i, "slower"), "worse record")
    assert(not Records.submit(book, zone.name, 30, "tie"))
    assert(book[zone.name].badge == "first")
    assert(Records.submit(book, zone.name, 19, "fastest"))
    assert(book[zone.name].seconds == 19 and book.other.seconds == 40)
end
""",
}


def server(module):
    return f"src/server/{module}.luau"


def build(name):
    """Emit complete routes, per-zone contracts and client views for both games."""
    if name not in GAMES:
        raise ValueError("Unknown game")
    spec = HARBOR if name == "harbor" else CAVES
    files = {server(key): value for key, value in spec["modules"].items()}
    notes = [dict(kind="rule", title=t, text=x, path=server(m)) for m, t, x in spec["rules"]]
    edits = [(server(m), old, new) for m, old, new in spec["edits"]]
    area, mission, item, rank = spec["nouns"]
    regions = spec["regions"].split()
    boot = ["local zones = {}"]
    for i, key in enumerate(regions, 1):
        zone = key + area
        target = regions[i % len(regions)] + area
        files[f"src/world/{zone}.luau"] = f"""return table.freeze({{
    name = "{zone}",
    object = "{key.lower()}_{item}",
    mass = {2 + i * 7 % 13},
    destination = "{target}",
    rank = {i // 3},
    label = "{key} {area}",
    duration = {45 + i * 5},
    distance = {i * i + 120},
    price = {i * 43},
}})
"""
        files[f"src/missions/{key}{mission}.luau"] = f"""local zone = require("../world/{zone}")
local Contract = {{}}

function Contract.offer(level, balance)
    if level < zone.rank then return nil, "locked" end
    if balance < zone.price then return nil, "funds" end
    return {{
        from = zone.name, to = zone.destination,
        cost = zone.price, kind = zone.object,
        goal = {2 + i % 5}, duration = zone.duration,
    }}
end

function Contract.progress(completed)
    return math.clamp(completed / {2 + i % 5}, 0, 1)
end

return Contract
"""
        files[f"src/client/{key}Card.luau"] = f"""local contract = require("../missions/{key}{mission}")
local zone = require("../world/{zone}")

return function(level, credits, done)
    local offer, reason = contract.offer(level, credits)
    local text = if offer then offer.to else reason
    return {{
        title = zone.label,
        subtitle = text,
        rankText = "{rank} " .. tostring(zone.rank),
        active = offer ~= nil,
        filled = math.floor(contract.progress(done) * 100),
    }}
end
"""
        boot.append(f'validate(require("./src/world/{zone}"), require("./src/missions/{key}{mission}"), '
                    f'require("./src/client/{key}Card"))')
        if i % 4 == 0:
            notes.append(dict(kind="rule", path=f"src/missions/{key}{mission}.luau",
                              title=f"{zone} route unlock",
                              text=f"Check {rank} rank before credits on the route to {target}. The card shows the first unmet condition."))
    boot.insert(1, """local function validate(zone, contract, card)
    table.insert(zones, zone)
    local offer = contract.offer(zone.rank, zone.price)
    assert(offer.to == zone.destination and offer.kind == zone.object)
    assert(offer.cost == zone.price and offer.duration == zone.duration)
    assert(card(zone.rank - 1, zone.price, 0).subtitle == "locked")
    assert(card(zone.rank, zone.price - 1, 0).subtitle == "funds")
    local unlocked = card(zone.rank, zone.price, offer.goal)
    assert(unlocked.active and unlocked.title == zone.label and unlocked.filled == 100)
    assert(contract.progress(-1) == 0 and contract.progress(offer.goal + 1) == 1)
end""")
    files["check.luau"] = "\n".join(boot) + "\n" + spec["check"] + 'print("ALL CHECKS PASSED")\n'
    return dict(files=files, notes=notes, edits=edits, query=spec["query"], task=spec["task"])


def digest(spec):
    return hashlib.sha256(json.dumps(spec, sort_keys=True).encode()).hexdigest()


def write_game(game: Path, files):
    for name, content in files.items():
        path = game / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content.encode())


def mutants(spec):
    for count in range(1, len(spec["edits"]) + 1):
        for selected in itertools.combinations(spec["edits"], count):
            files = spec["files"].copy()
            for name, before, after in selected:
                if files[name].count(before) != 1:
                    raise ValueError("Expected one mutation site")
                files[name] = files[name].replace(before, after)
            yield files
