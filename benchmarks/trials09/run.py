#!/usr/bin/env python3
"""Fresh two-game repair trials. See README.md for measurement boundaries."""
from __future__ import annotations

import json
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile
import time

if __package__:
    from . import games
else:
    import games

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
RUNS = REPO / "target" / "rc09" / "trials"
sys.path.insert(0, str(HERE.parent))
from agents import trial
from search_bench import BenchError, file_sha256, isolated_env, run_cli

ARMS = {"L": "local", "B": "0.8.0", "C": "0.9.0"}
MODELS = {"A": "GPT-6.3 Astra", "G": "Gemini 4 Neon", "O": "Claude Opus 5.5"}
BUDGET = "900"
require = trial.require


def participant(name):
    require(re.fullmatch(r"[AGO][LBC][0-9]{0,3}", name), "Unknown participant")
    return RUNS / name


def checks(game):
    proc = sp.run(["lune", "run", "check.luau"], cwd=game, env=isolated_env(game.parent / "home"),
                  capture_output=True, timeout=30, stdin=sp.DEVNULL)
    if proc.returncode == 0 and proc.stdout.strip() == b"ALL CHECKS PASSED":
        return True, "PASS Lune checks"
    text = (proc.stderr or proc.stdout).decode("utf-8", "replace")
    text = text.replace(str(game), ".").replace(game.as_posix(), ".")
    return False, "FAIL " + re.sub(r"\x1b\[[\d;]*m", "", text).strip()[:500]


def verify():
    RUNS.mkdir(parents=True, exist_ok=True)
    for case in games.GAMES:
        spec = games.build(case)
        with tempfile.TemporaryDirectory(dir=RUNS) as tmp:
            game = Path(tmp) / "game"
            (game.parent / "home").mkdir()
            games.write_game(game, spec["files"])
            ok, msg = checks(game)
            require(ok, msg)
            for i, files in enumerate(games.mutants(spec), 1):
                games.write_game(game, files)
                ok, msg = checks(game)
                require(not ok and "check:" in msg, "Unexpected mutant result " + msg)
            print(case, games.digest(spec), "clean passed, mutants rejected", i)


def prepare(name, binary=None):
    folder = participant(name)
    require((name[1] == "L") == (binary is None), "Use binary only for assisted participants")
    exe = Path(binary).resolve(strict=True) if binary else None
    sha = file_sha256(exe) if exe else None
    folder.parent.mkdir(parents=True, exist_ok=True)
    require(not folder.exists(), "Use a fresh participant name")
    with tempfile.TemporaryDirectory(dir=RUNS) as tmp:
        staging = Path(tmp) / "staging"
        for case in games.GAMES:
            run = staging / case
            home, game = run / "home", run / "game"
            home.mkdir(parents=True)
            spec = games.build(case)
            games.write_game(game, spec["files"])
            # Both arms have the same plain-text project notes. Each CLI also indexes them.
            note_lines = [f"{n['path']} {n['title']} - {n['text']}" for n in spec["notes"]]
            (run / "notes.txt").write_bytes(("\n".join(note_lines) + "\n").encode())
            if exe:
                (game / ".braindead").mkdir()
                env = isolated_env(home)
                run_cli(exe, game, env, ["init"])
                for n in spec["notes"]:
                    run_cli(exe, game, env, ["save", "--scope", "project", "--kind", n["kind"],
                                           "--title", n["title"], "--text", n["text"], "--path", n["path"]])
            games.write_game(game, list(games.mutants(spec))[-1])
            ok, msg = checks(game)
            require(not ok and "check:" in msg, "Expected failing tests " + msg)
            meta = dict(case=case, arm="brief" if exe else "local", digest=games.digest(spec),
                        binary=str(exe) if exe else None, binary_sha256=sha, limit=games.LIMIT)
            (run / "meta.json").write_bytes(json.dumps(meta, indent=2).encode())
        if exe:
            require(file_sha256(exe) == sha, "Binary changed during setup")
        staging.rename(folder)
    print(name, ARMS[name[1]], sha or "local", "prepared")


def prompt(name):
    participant(name)
    start = "Use local actions only. No bd."
    if name[1] != "L":
        start = f"""Begin EACH game with its exact command below. Verify potentially stale notes in source.
Optional: bd source --path FILE --line N --limit N, bd get --id ID, bd search --query WORD,
bd impact --path FILE. Local actions remain available."""
    lines = []
    for case in games.GAMES:
        spec = games.build(case)
        lines.append(case + "\n" + spec["task"])
        if name[1] != "L":
            lines.append(f"python -B benchmarks/trials09/run.py {name} {case} bd brief --query '{spec['query']}' --budget {BUDGET}")
    return f"""Repair two isolated Luau games in order. Never inspect other files, tests, logs or runs.
Use only this command from the repository root, one action per shell call, in order.
python -B benchmarks/trials09/run.py {name} GAME ACTION [arguments]
Replace GAME with harbor or caves. Actions:
  list                           source paths
  notes [literal]                previous project rules, optional case-insensitive substring
  find 'literal'                 case-insensitive source search
  read FILE [START [COUNT]]      1-based lines, at most 80
  fix FILE LINE 'old' 'new' [FILE LINE 'old' 'new' ...]
Use unique literal substrings. Quote shell operators. Batch minimal single-line edits.
Each fix runs Lune. Failed tests retain changes. Invalid edits apply none.
Minimize total command and output tokens including retries. Start with distinctive searches
or 8-16 line reads. Verify every correction in source. Up to {games.LIMIT} actions per game,
including fixes. Stop each game immediately at PASS or limit. Complete both.
{start}

""" + "\n\n".join(lines) + "\n\nReturn only two lines: harbor PASS/FAIL and caves PASS/FAIL."


def act(run, meta, cmd, args, calls):
    if meta["binary"] and not any(not c["error"] for c in calls):
        query = games.build(meta["case"])["query"]
        require(cmd == "bd" and args == ("brief", "--query", query, "--budget", BUDGET),
                "Start with the exact prescribed brief")
    if cmd == "bd":
        require(meta["binary"] and file_sha256(Path(meta["binary"])) == meta["binary_sha256"],
                "Unavailable command or changed binary")
        require(args and args[0] in {"brief", "get", "search", "source", "impact"},
                "Use only the listed commands")
        require(all(a.split("=")[0] in {"--path", "--line", "--limit", "--id", "--query", "--budget"}
                    for a in args if a.startswith("-")), "Unsupported flag")
    if cmd == "notes":
        require(len(args) <= 1, "notes [literal]")
        lines = (run / "notes.txt").read_text(encoding="utf-8").splitlines()
        return False, "\n".join(x for x in lines if not args or args[0].casefold() in x.casefold()) or "No matches"
    if cmd == "fix":
        # Reuse the unique-literal batch editor. It calls trial.check after editing.
        original = trial.check
        try:
            trial.check = checks
            return trial.action(run, meta, cmd, args)
        finally:
            trial.check = original
    return trial.action(run, meta, cmd, args)


def ask(name, case, cmd="", *args):
    require(case in games.GAMES, "Unknown game")
    run = participant(name) / case
    meta = json.loads((run / "meta.json").read_bytes())
    lock = run / "active.lock"
    with lock.open("x"):
        pass
    try:
        log = run / "calls.jsonl"
        calls = [json.loads(l) for l in log.read_bytes().splitlines()] if log.exists() else []
        require(len(calls) < meta["limit"] and not any(c["pass"] for c in calls), "Trial ended")
        start = time.time()
        error = False
        try:
            passed, output = act(run, meta, cmd, args, calls)
        except (OSError, ValueError, KeyError, IndexError, sp.SubprocessError) as exc:
            error, passed, output = True, False, "Error: " + str(exc)[:400]
        for p in (run / "game", run, REPO):
            output = output.replace(str(p), ".").replace(p.as_posix(), ".").replace(json.dumps(str(p))[1:-1], ".")
        event = {"start": start, "end": time.time(), "command": sp.list2cmdline([cmd, *args]),
                 "output": output + "\n", "action": cmd, "pass": passed, "error": error}
        with log.open("a", encoding="utf-8") as f:
            print(json.dumps(event), file=f)
        print(output)
    finally:
        lock.unlink()


def main(op, *args):
    if op == "prompt":
        print(prompt(*args))
    elif op == "prepare":
        prepare(*args)
    elif op == "verify":
        verify(*args)
    else:
        ask(op, *args)


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    try:
        main(*sys.argv[1:])
    except (BenchError, ValueError, OSError, TypeError, IndexError, sp.SubprocessError) as exc:
        sys.exit(str(exc))
