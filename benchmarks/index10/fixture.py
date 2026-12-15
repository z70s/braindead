"""Deterministic Luau modules and near-neighbour search tasks."""

from pathlib import Path


ZONES = "Saltmarsh Emberpine Lagoon Ridge Terrace Overlook Wharf Meadow Quarry Tundra Harbor Garden Canopy Prairie Basin Valley".split()
KINDS = [
    ("SkiffSeals", "skiff departure seals", "Award one seal per {} secured crates. Ignore loose cargo."),
    ("FerrySeals", "ferry departure seals", "Award one seal per {} paid crossings. Ignore canceled trips."),
    ("SkiffOil", "skiff oil charge", "Charge one flask per {} sailing minutes. Exempt time in port."),
    ("FerryOil", "ferry oil charge", "Allow {} free minutes before charging for fuel. Exempt rest breaks."),
    ("BridgeToll", "bridge crossing toll", "Waive the toll for the first {} deliveries each day."),
    ("CraneCargo", "crane cargo allowance", "Load at most {} crates per hook. Reject loose cargo."),
]
# Literal labels, words from the rule, then paraphrases. The scorer alone sees the kind index.
TASKS = [
    ("Saltmarsh skiff seal", 0), ("Emberpine ferry oil", 3),
    ("Lagoon bridge toll", 4), ("Ridge crane cargo", 5),
    ("Terrace skiff sailing", 2), ("Wharf ferry canceled", 1),
    ("Meadow skiff secured", 0), ("Overlook bridge deliveries", 4),
    ("Quarry crane container", 5), ("Tundra ferry discount", 3),
    ("Harbor skiff lubricant", 2), ("Garden ferry stamp", 1),
    ("winter aurora compass", None), ("comet drift lens", None),
    ("Valley lighthouse rotation", None), ("Canopy railway ticket", None),
]

SMOKE = [
    TASKS[0],
    ("Saltmarsh ferry canceled", 1),
    ("Saltmarsh skiff lubricant", 2),
    ("Saltmarsh ferry oil", 3),
    ("winter aurora compass", None),
    ("Saltmarsh railway ticket", None),
]


def create_root(root):
    game = root / "game"
    (game / ".braindead").mkdir(parents=True)
    (game / "default.project.json").write_text(
        '{"name":"FerryRun","tree":{"$className":"DataModel",'
        '"ServerScriptService":{"$path":"src/server"}}}',
        encoding="utf-8",
    )
    return game


def make_game(root, size, seed=False):
    """Build five files and six require edges per area/feature pair."""
    game = create_root(root)
    entries, count, total = {}, 0, 0
    for i in range(size // 5):
        zone_index, feature = divmod(i, len(KINDS))
        suffix, area = divmod(zone_index, len(ZONES))
        zone = ZONES[area] + (f"Bay{suffix:02}" if suffix else "")
        kind, topic, rule = KINDS[feature]
        amount = 3 + (zone_index * 11 + feature * 3) % 17
        folder = Path("src/server") / zone / kind
        rel = (folder / "Policy.luau").as_posix()
        (game / folder).mkdir(parents=True)
        if suffix == 0:
            entries[zone, feature] = (rel, f"{zone} {topic}", rule.format(amount))
        modules = {
            "Limits": f"return table.freeze({{step = {amount}, cap = 80}})\n",
            "Policy": """local Limits = require(script.Parent.Limits)
local Policy = {}
function Policy.quote(count: number): number
    local units = math.max(0, math.floor(count / Limits.step))
    return math.min(Limits.cap, units)
end
return table.freeze(Policy)
""",
            "Ledger": """local Policy = require(script.Parent.Policy)
local Ledger = {}
function Ledger.credit(balance: number, amount: number): number
    return balance + Policy.quote(amount)
end
return table.freeze(Ledger)
""",
            "Preview": """local Limits = require(script.Parent.Limits)
local Policy = require(script.Parent.Policy)
local Preview = {}
function Preview.text(amount: number): string
    return string.format("%d/%d", Policy.quote(amount), Limits.cap)
end
return table.freeze(Preview)
""",
            "Controller": """local Ledger = require(script.Parent.Ledger)
local Preview = require(script.Parent.Preview)
local Controller = {}
function Controller.apply(balance: number, count: number): (number, string)
    return Ledger.credit(balance, count), Preview.text(count)
end
return table.freeze(Controller)
""",
        }
        if feature >= 3:
            formula = ["math.max(0, math.ceil(count - Limits.step))",
                       "math.max(0, math.floor(count) - Limits.step)",
                       "math.clamp(math.floor(count), 0, Limits.step)"][feature - 3]
            modules["Policy"] = modules["Policy"].replace(
                "math.max(0, math.floor(count / Limits.step))", formula)
        for name, body in modules.items():
            if seed and name != "Policy":
                continue
            data = f"--!strict\n-- {zone} {topic}\n{body}".encode()
            (game / folder / (name + ".luau")).write_bytes(data)
            count += 1
            total += len(data)
    expected = min(len(ZONES) * len(KINDS), size // 5)
    if count != (expected if seed else size) or len(entries) != expected:
        raise RuntimeError("Unexpected synthetic file or note count")
    return game, entries, total


def limit_fixture(root, count):
    """Isolate a source-count boundary using the smallest practical files."""
    game = create_root(root)
    for i in range(count):
        if i % 256 == 0:
            folder = game / "src" / "server" / f"Group{i // 256}"
            folder.mkdir(parents=True)
        (folder / f"File{i}.luau").write_bytes(b"return {}\n")
    return game
