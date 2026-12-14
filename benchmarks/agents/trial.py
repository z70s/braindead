#!/usr/bin/env python3
"""Prepare or operate one isolated multi-file Luau repair trial. See README.md."""
from __future__ import annotations

import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import time

HERE = Path(__file__).resolve().parent
RUNS = HERE.parents[1] / "target" / "agent-trials"
sys.path.insert(0, str(HERE.parent))
from search_bench import BenchError, file_sha256, isolated_env, run_cli

LIMIT = 14
CASES = ("parcel", "round", "session")
READ_ONLY = {"brief", "get", "inspect", "search", "code", "source", "graph", "impact", "architecture"}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def directory(name):
    require(re.fullmatch(r"[a-zA-Z0-9_-]{1,32}", name), "Invalid trial name")
    return RUNS / name


def files(game):
    return {p.relative_to(game).as_posix(): p for p in sorted((game / "src").rglob("*.luau"))}


def fixture_digest(fixture):
    digest = hashlib.sha256()
    for rel in ["case.json", "check.luau", *files(fixture)]:
        digest.update((rel + "\0").encode() + (fixture / rel).read_bytes() + b"\0")
    return digest.hexdigest()


def check(game):
    """Run only on trusted local code. A temporary game is not a sandbox."""
    proc = sp.run(["lune", "run", "check.luau"], cwd=game, env=isolated_env(game.parent / "home"),
                  capture_output=True, timeout=15, stdin=sp.DEVNULL)
    if proc.returncode == 0:
        return True, "PASS Lune checks"
    text = (proc.stderr or proc.stdout).decode("utf-8", errors="replace")
    text = re.sub(r"\x1b\[[\d;]*m", "", text).replace(str(game), ".")
    return False, "FAIL " + text.strip()[:500]


def prepare(name, case, binary=None):
    require(case in CASES, "Unknown fixture")
    fixture = HERE / case
    spec = json.loads((fixture / "case.json").read_bytes())
    edits = spec["edits"]
    require(len(edits) == len({e["path"] for e in edits}) == 3, "Expected three independent faults")
    exe = Path(binary).resolve(strict=True) if binary else None
    run = directory(name)
    run.mkdir(parents=True, exist_ok=False)
    game, home = run / "game", run / "home"
    home.mkdir()
    shutil.copytree(fixture / "src", game / "src")
    shutil.copyfile(fixture / "check.luau", game / "check.luau")
    source = files(game)
    ok, output = check(game)
    require(ok, "Reference failed: " + output)
    if exe:
        # Capture source fingerprints on the good revision, before any mutations.
        (game / ".braindead").mkdir()
        env = isolated_env(home)
        run_cli(exe, game, env, ["init"])
        for note in spec["notes"]:
            require(note["path"] in source, "Unknown note path")
            run_cli(exe, game, env, ["save", "--scope", "project", "--kind", note["kind"],
                                    "--title", note["title"], "--text", note["text"],
                                    "--path", note["path"]])
    changes = {}
    for edit in edits:
        path = source[edit["path"]]
        clean = path.read_text(encoding="utf-8")
        old, new = edit["before"], edit["after"]
        require(old and new and "\n" not in old + new and clean.count(old) == 1, "Ambiguous fault")
        changes[path] = clean.replace(old, new)
        path.write_text(changes[path], encoding="utf-8")
        require(not check(game)[0], f"Undetected individual fault in {path.name}")
        path.write_text(clean, encoding="utf-8")
    for path, broken in changes.items():
        path.write_text(broken, encoding="utf-8")
    require(not check(game)[0], "Combined faults not detected")
    meta = dict(case=case, arm="brief" if exe else "local", digest=fixture_digest(fixture), limit=LIMIT,
                binary=str(exe) if exe else None, binary_sha256=file_sha256(exe) if exe else None,
                task=spec["task"], query=spec["query"], notes=spec["notes"])
    (run / "meta.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")
    print(name, meta["arm"], meta["digest"][:12], "reference passed, all four mutants failed")


def prompt(name, policy_name="default"):
    """Identical instructions within a pair except for the tool policy."""
    meta = json.loads((directory(name) / "meta.json").read_bytes())
    prefix = f"python -B benchmarks/agents/trial.py {name}"
    policy = "Use local commands only (no bd)."
    if meta["arm"] == "brief":
        policy = f"""First run {prefix} bd brief --query '{meta["query"]}' --budget 900
Treat changed notes as potentially stale. Verify in source. Other optional actions include
bd source --path FILE --line N --limit N, bd get --id ID, bd impact --path FILE and
bd search --query WORD. Use local reads whenever useful."""
    require(policy_name in ("default", "focused"), "Unknown reading policy")
    if policy_name == "focused":
        policy += """
Use distinctive identifiers, paths and line numbers to target your reads. Start with find
or a small window of about 8 to 16 lines. Expand only when the evidence is insufficient.
Verify each proposed correction in the source. Avoid reading whole modules by default."""
    print(f"""{meta["task"]}

Correct the regressions with minimal single-line edits. Preserve unrelated behavior.
Minimize total command and output tokens including retries. Up to {meta["limit"]} actions including fixes.
Use one action per shell call, in order, from the repository root.
Only allowed command: {prefix} ACTION [arguments]
Actions:
  list                              source paths
  notes                             prior project rules with paths
  find 'literal'                    case-insensitive source search
  read FILE [START [COUNT]]         1-based lines, default 80
  fix FILE LINE 'old' 'new' [FILE LINE 'old' 'new' ...]
For fix use unique literal substrings. Quote shell operators. Batch edits across files if useful.
A fix edits the isolated copy and runs Lune. Failed tests retain changes. Invalid edits apply none.
{policy}
Stop immediately on PASS or at the limit. Report files, corrections and result briefly.""")


def fix(game, source, args):
    require(args and len(args) % 4 == 0, "fix PATH LINE OLD NEW [PATH LINE OLD NEW ...]")
    changed = {}
    for i in range(0, len(args), 4):
        name, number, old, new = args[i:i + 4]
        path = source[name]
        if path not in changed:
            changed[path] = path.read_text(encoding="utf-8").splitlines(keepends=True)
        lines = changed[path]
        index = int(number) - 1
        require(0 <= index < len(lines) and old and lines[index].count(old) == 1,
                f"Expected one literal match at {name}:{number}. No edits applied.")
        require(not any(c in old + new for c in "\r\n"), "Only single-line changes allowed")
        lines[index] = lines[index].replace(old, new)
    for path, lines in changed.items():
        path.write_text("".join(lines), encoding="utf-8")
    return check(game)


def action(run, meta, cmd, args):
    game = run / "game"
    source = files(game)
    if cmd == "list":
        return False, "\n".join(source)
    if cmd == "notes":
        return False, "\n".join(f"{n['path']} [{n['kind']}] {n['title']} - {n['text']}"
                                for n in meta["notes"])
    if cmd == "read":
        name = args[0]
        start = max(1, int(args[1])) if len(args) > 1 else 1
        size = min(80, max(1, int(args[2]))) if len(args) > 2 else 80
        lines = source[name].read_text(encoding="utf-8").splitlines()
        return False, "\n".join(f"{i + 1} {lines[i]}" for i in range(start - 1, min(len(lines), start - 1 + size)))
    if cmd == "find":
        require(len(args) == 1 and args[0], "find LITERAL")
        hits = [f"{name}:{i} {line.strip()}" for name, path in source.items()
                for i, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1)
                if args[0].casefold() in line.casefold()]
        return False, "\n".join(hits[:40]) or "No matches"
    if cmd == "bd":
        require(meta["binary"] and args and args[0] in READ_ONLY, "Unavailable command")
        require(not any(a.startswith("--root") for a in args), "Game root is fixed")
        # Keep the CLI's actual serialization, including the final newline in the event.
        proc = sp.run([meta["binary"], "--root", str(game), "--json", *args],
                      env=isolated_env(run / "home"), cwd=run, capture_output=True,
                      timeout=30, stdin=sp.DEVNULL)
        result = (proc.stdout or proc.stderr).decode("utf-8", errors="replace").strip()
        require(proc.returncode == 0, result)
        return False, result
    if cmd == "fix":
        return fix(game, source, args)
    raise ValueError("Unknown command")


def ask(name, cmd, *args):
    start = time.time()
    run = directory(name)
    meta = json.loads((run / "meta.json").read_bytes())
    log = run / "calls.jsonl"
    calls = [json.loads(line) for line in log.read_bytes().splitlines()] if log.exists() else []
    require(len(calls) < meta["limit"] and not any(c["pass"] for c in calls), "Trial ended")
    if meta["arm"] == "brief" and not calls:
        require(args == ("brief", "--query", meta["query"], "--budget", "900") and cmd == "bd",
                "Start with the prescribed brief")
    error = False
    try:
        passed, output = action(run, meta, cmd, args)
    except (OSError, ValueError, KeyError, IndexError, sp.SubprocessError) as exc:
        error, passed, output = True, False, "Error: " + str(exc)[:400]
    event = {"start": start, "end": time.time(), "command": sp.list2cmdline([cmd, *args]),
             "output": output + "\n", "action": cmd, "pass": passed, "error": error}
    with log.open("a", encoding="utf-8") as f:
        print(json.dumps(event), file=f)
    print(output)


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    try:
        if sys.argv[1] == "prepare":
            prepare(*sys.argv[2:])
        elif sys.argv[1] == "prompt":
            prompt(*sys.argv[2:])
        else:
            ask(*sys.argv[1:])
    except (BenchError, ValueError, OSError, TypeError, IndexError, sp.SubprocessError) as exc:
        sys.exit(str(exc))
