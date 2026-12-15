"""Original procedural trading world. No project assets."""
from pathlib import Path
import argparse
import json
import hashlib
import time
import os

ROOT = Path(__file__).resolve().parent
PROTOCOL = ROOT / "protocol.json"
OPTIONS = json.loads(PROTOCOL.read_bytes()) if PROTOCOL.exists() else {}
SYMMETRIC = OPTIONS.get("symmetric", False)
REUSE = OPTIONS.get("reuse", False)
GAME = (ROOT.parent if REUSE else ROOT) / "world"
HOME = ROOT / "store"
EXE = ROOT / "bin" / ("braindead.exe" if os.name == "nt" else "braindead")
SLOTS = [m + str(i) for m in "AGO" for i in ((7, 8) if SYMMETRIC else (5, 6))]
DEADLINE = 480
ZONES = [a + b for a in "Moss Ash Iron Copper Hazel Frost Rose Silver Pine Amber".split() for b in "bay hill ridge fen brook ford cove grove peak mere".split()]
SYSTEMS = "Forge Gliders Ferry Mine Orchard Brewery Museum Post Depot Stables".split()
ROLES = "Intake Ledger Preview History Receipt".split()
TASKS = {
"A": dict(zone="Copperfen", system="Forge", topic="ember credits", size=6, cap=30,
    question="Fix incorrect Copperfen forge ember credits for scrap deliveries. Repair both intake counting and the ledger bonus. Keep all other districts and caps unchanged.",
    rules=["Subtract cracked shards before counting complete bundles of six. Incomplete bundles earn nothing.",
           "Credit one ember per bundle. Add one bonus ember for each bundle beyond the first four, capped at 30 total."],
    changes=[("math.ceil", "math.floor"), ("units - threshold + 1", "units - threshold")]),
"B": dict(zone="Silvergrove", system="Gliders", topic="flight stamps", size=5, cap=36,
    question="Fix incorrect Silvergrove gliders flight stamps for courier crews. Repair both intake grouping and the ledger discount. Keep all other districts and caps unchanged.",
    rules=["Exclude crew before grouping riders. Every started group of five riders needs one glider, including the last partial group.",
           "Charge three stamps per glider, then subtract one stamp for each of the first three gliders. Cap the final bill at 36."],
    changes=[("math.floor", "math.ceil"), ("base + discount", "base - discount")]),
}


def target(job, i):
    t = TASKS[job]
    return f"src/server/{t['zone']}/{t['system']}/{ROLES[i]}.luau"


def source(zone, system, role):
    j = SYSTEMS.index(system)
    i = ZONES.index(zone)
    cap = 30 if j % 2 == 0 else 36
    size = 3 + (i + j) % 6
    special = next((k for k, t in TASKS.items() if zone == t["zone"] and system == t["system"]), None)
    if special:
        size = TASKS[special]["size"]
    head = f"--!strict\n-- {zone} {system} server settlement\nlocal {role} = {{}}\n"
    if role == "Intake":
        rounding = "math.ceil" if (special == "A" or (special is None and (i + j) % 3)) else "math.floor"
        body = f"""
local GROUP_SIZE = {size}
local LIMIT = 80

function Intake.count(total: number, excluded: number): number
    local eligible = math.max(0, total - excluded)
    local units = {rounding}(eligible / GROUP_SIZE)
    return math.min(LIMIT, units)
end

function Intake.accepts(total: number): boolean
    return total >= 0 and total <= GROUP_SIZE * LIMIT
end
"""
    elif role == "Ledger":
        if j % 2 == 0:
            expr = "units - threshold + 1" if special == "A" else "units - threshold"
            detail = f"""    local threshold = 4
    local bonus = math.max(0, {expr})
    local adjusted = units + bonus"""
        else:
            expr = "base + discount" if special == "B" else "base - discount"
            detail = f"""    local base = units * 3
    local discount = math.min(3, units)
    local adjusted = {expr}"""
        body = f"""
local Intake = require("./Intake")
local CAP = {cap}

function Ledger.settle(total: number, excluded: number): number
    local units = Intake.count(total, excluded)
{detail}
    return math.min(CAP, adjusted)
end

function Ledger.limit(): number
    return CAP
end
"""
    else:
        body = f"""
local Ledger = require("./Ledger")
local pending: {{[number]: number}} = {{}}
local ROUNDS = {size + ROLES.index(role)}

function {role}.record(userId: number, total: number, excluded: number): boolean
    if pending[userId] then return false end
    pending[userId] = Ledger.settle(total, excluded)
    return true
end

function {role}.collect(userId: number): number
    local result = pending[userId] or 0
    pending[userId] = nil
    return math.min(result, Ledger.limit() * ROUNDS)
end
"""
    return head + body + f"\nreturn {role}\n"


def notes():
    out = []
    for i, zone in enumerate(ZONES):
        system = SYSTEMS[i % 10]
        if zone == "Copperfen": system = "Ferry"
        if zone == "Silvergrove": system = "Orchard"
        out.append(dict(path=f"src/server/{zone}/{system}/Receipt.luau",
            title=f"{zone} {system} receipts", text="A pending settlement blocks a second delivery. Collect it once before recording the next one."))
        for k, t in TASKS.items():
            if t["zone"] == zone:
                for j, part in enumerate(("intake", "ledger")):
                    out.append(dict(path=target(k, j), title=f"{zone} {t['system']} {t['topic']} {part}", text=t["rules"][j]))
    return out


def digest():
    h = hashlib.sha256()
    for p in [GAME / "notes.txt", *sorted(GAME.rglob("*.luau"), key=lambda p:p.as_posix().lower())]:
        h.update(p.relative_to(GAME).as_posix().encode() + b"\0" + p.read_bytes())
    return h.hexdigest()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--symmetric", action="store_true", help="Require a separate lookup in each arm.")
    parser.add_argument("--reuse", action="store_true", help="Read the existing synthetic world in the parent directory.")
    args = parser.parse_args()
    if any((ROOT / name).exists() for name in (
        "protocol.json", "world", "world.json", "runs", "bin", "store",
        "setup.json", "preflight.json", "participants.json", "results.json",
    )):
        parser.error("Use a fresh directory containing just the six Python scripts.")
    if args.reuse:
        # Reuse only the generated source and project notes. Each experiment
        # always has its own binary, home, index, preflight and participant logs.
        original = json.loads((ROOT.parent / "world.json").read_bytes())
        meta = {k: original[k] for k in ("modules", "lines", "bytes", "notes", "sha256")}
        if (meta["modules"], meta["notes"]) != (5000, 104):
            parser.error("Unexpected synthetic fixture metadata.")
        if not (ROOT.parent / "world" / ".braindead" / "entries").is_dir():
            parser.error("The original synthetic project must already have its recorded rules.")
        HOME.mkdir()
        PROTOCOL.write_text(json.dumps(vars(args)) + "\n", encoding="utf-8")
        (ROOT / "world.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")
        print("Reusing generated source and rules. Setup will verify them.", flush=True)
        raise SystemExit(0)
    if args.symmetric:
        PROTOCOL.write_text(json.dumps(vars(args)) + "\n", encoding="utf-8")
    start = time.perf_counter()
    GAME.mkdir()
    HOME.mkdir()
    (GAME / ".braindead").mkdir()
    n = lines = total = 0
    for z in ZONES:
        for s in SYSTEMS:
            folder = GAME / "src/server" / z / s
            folder.mkdir(parents=True)
            for role in ROLES:
                b = source(z, s, role).encode()
                (folder / (role + ".luau")).write_bytes(b)
                n += 1
                lines += len(b.splitlines())
                total += len(b)
    rows = notes()
    (GAME / "notes.txt").write_bytes("".join(f"{r['path']} | {r['title']} | {r['text']}\n" for r in rows).encode())
    meta = dict(modules=n, lines=lines, bytes=total, notes=len(rows), generation_s=time.perf_counter() - start)
    assert n == 5000 and len(rows) == 104
    meta["sha256"] = digest()
    meta["generation_and_digest_s"] = time.perf_counter() - start
    print(meta, flush=True)
    (ROOT / "world.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")
