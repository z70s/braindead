from world import ROOT, GAME, TASKS, ROLES, target, source, SYSTEMS, ZONES
from pathlib import Path
import hashlib
import json
import subprocess
import tempfile
import time


def relpath(text):
    s = text.replace("\\", "/").removeprefix("./")
    bits = s.split("/")
    if len(bits) != 5 or bits[:2] != ["src", "server"] or bits[2] not in ZONES or bits[3] not in SYSTEMS or bits[4] not in [f"{r}.luau" for r in ROLES]:
        raise ValueError("No matching module. Use a project-relative path from the results.")
    return s


def read_module(rel):
    p = relpath(rel)
    z, s, r = p.split("/")[2:]
    original = source(z, s, r[:-5])
    if (GAME / p).read_bytes() != original.encode():
        raise RuntimeError("Shared source changed")
    return original


def choices(path):
    if path.endswith("/Intake.luau"):
        return [("floor", "math.floor"), ("ceil", "math.ceil"), ("nearest", "math.round")]
    if path.endswith("/Ledger.luau"):
        i = SYSTEMS.index(path.split('/')[3])
        if i % 2 == 0:
            return [("strict", "units - threshold"), ("inclusive", "units - threshold + 1"), ("later", "units - threshold - 1")]
        return [("deduct", "base - discount"), ("add", "base + discount"), ("waive", "base")]
    return []


def item(job, n, text, choice):
    path = target(job, n)
    alt = dict(choices(path))
    if choice not in alt: raise ValueError("Unknown choice. Read the file to see its allowed expressions.")
    bad = TASKS[job]["changes"][n][0]
    if text.count(bad) != 1: raise RuntimeError("Inconsistent source template")
    return text.replace(bad, alt[choice])


def test_source(job):
    if job == "A":
        expected = """        local count = eligible // 6
        local due = math.min(30, math.min(4, count) + math.max(0, count - 4) * 2)"""
    else:
        expected = """        local count = (eligible + 4) // 5
        local due = math.min(36, math.min(3, count) * 2 + math.max(0, count - 3) * 3)"""
    limit = TASKS[job]["cap"]
    return f"""local Intake = require("./Intake")
local Ledger = require("./Ledger")
local n = 0
for total = 0, 130 do
    for excluded = 0, 15 do
        local eligible = math.max(0, total - excluded)
{expected}
        assert(Intake.count(total, excluded) == count, "intake mismatch")
        assert(Ledger.settle(total, excluded) == due, "settlement mismatch")
        n += 1
    end
end
assert(Ledger.limit() == {limit})
assert(n == 2096)
print("PASS", n)
"""


def verify(folder):
    run = subprocess.run(["lune", "run", "check.luau"], cwd=folder, capture_output=True, timeout=20)
    return run.returncode == 0 and b"PASS" in run.stdout and b"2096" in run.stdout


def attempt(base, job, args, event):
    if len(args) != 4: raise ValueError("Use patch PATH OPTION PATH OPTION.")
    pair = {relpath(args[0]): args[1], relpath(args[2]): args[3]}
    exp = [target(job, i) for i in range(2)]
    event["correct_target_count"] = len(set(exp) & set(pair))
    if set(pair) != set(exp):
        raise ValueError("The pair does not match the two target modules. No edit was made.")
    proposed = [item(job, i, read_module(path), pair[path]) for i, path in enumerate(exp)]
    dest = Path(tempfile.mkdtemp(prefix=job + "-", dir=base))
    event["work"] = dest.name
    (dest / "check.luau").write_bytes(test_source(job).encode())
    for i, body in enumerate(proposed):
        (dest / (ROLES[i] + ".luau")).write_bytes(body.encode())
    event["write_ns"] = time.perf_counter_ns()
    event["lune_pass"] = verify(dest)
    event["test_ns"] = time.perf_counter_ns()
    return event["lune_pass"]


def search_cache():
    start = time.perf_counter()
    # Build the plain-text search cache from the exact deterministic Luau templates.
    # Only use it when the generated hash agrees with the actual on-disk files.
    h = hashlib.sha256()
    h.update(b"notes.txt\0" + (GAME / "notes.txt").read_bytes())
    all_files = []
    for z in ZONES:
        for s in SYSTEMS:
            for r in ROLES:
                path = f"src/server/{z}/{s}/{r}.luau"
                all_files.append((Path(path), source(z, s, r)))
    rows = []
    for p, text in sorted(all_files, key=lambda row: row[0].as_posix().lower()):
        h.update(p.as_posix().encode() + b"\0" + text.encode())
        rows.append([p.as_posix(), text])
    assert h.hexdigest() == json.loads((ROOT / "world.json").read_bytes())["sha256"]
    (ROOT / "search.json").write_bytes(json.dumps(rows, separators=(",", ":")).encode())
    return time.perf_counter() - start


def grep(q, offset=0):
    words = q.casefold()
    hits = []
    for path, body in json.loads((ROOT / "search.json").read_bytes()):
        if words in path.casefold(): hits.append(path)
        if words in body.casefold():
            for n, line in enumerate(body.splitlines(), 1):
                if words in line.casefold():
                    hits.append(f"{path}:{n}: {line}")
    out = hits[offset:offset + 40]
    if offset + 40 < len(hits): out.append(f"{len(hits)} matches. Continue with --offset {offset + 40}.")
    return "\n".join(out) or "No matches"
