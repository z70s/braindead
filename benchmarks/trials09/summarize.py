#!/usr/bin/env python3
"""Verify patches and count fresh-agent trials. Publish counts only, never raw logs."""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import subprocess as sp

if __package__:
    from . import games, run
else:
    import games
    import run

ACTIONS = {"notes", "read", "find", "list", "fix", "bd"}
PATH = re.compile(r"src/[a-zA-Z0-9_/]+\.luau")
require = run.require


def load(path):
    return json.loads(path.read_bytes())


def describe_calls(calls, spec, assisted, encode, prefix):
    """Count even invalid actions and failed patches before a successful repair."""
    require(len(calls) <= games.LIMIT, "Exceeded action budget")
    steps = []
    solved = started = False
    repeated = misses = errors = attempts = followups = failed = 0
    inputs = outputs = commands = 0
    useful = {edit[0] for edit in spec["edits"]}
    first = None
    seen = set()
    for c in calls:
        require(not solved, "Action after success")
        cmd, text, action = c["command"], c["output"], c["action"]
        if not c["error"]:
            if assisted and not started:
                require(cmd == sp.list2cmdline(["bd", "brief", "--query", spec["query"],
                                                "--budget", run.BUDGET]), "Missing initial brief")
                paths = set(PATH.findall(text))
                first = dict(correct=len(paths & useful), returned=len(paths), expected=len(useful))
            require(assisted or action != "bd", "CLI in local trial")
            started = True
        require(not c["pass"] or (action == "fix" and not c["error"]), "Invalid success")
        solved = c["pass"]
        errors += c["error"]
        if action == "fix":
            attempts += 1
            failed += not solved
            seen.clear()
        else:
            repeated += (cmd, text) in seen
            seen.add((cmd, text))
            misses += text.strip() == "No matches"
            followups += len(steps) > 0
        sent = len(encode(cmd))
        received = len(encode(text))
        full = len(encode(prefix + " " + cmd))
        inputs += sent
        outputs += received
        commands += full
        steps.append([action if action in ACTIONS else "unknown", sent, received, full])
    return dict(calls=len(calls), attempts=attempts, failed_fixes=failed, errors=errors,
                solved=solved, input=inputs, output=outputs, total=inputs + outputs,
                full_commands=commands, repeats=repeated, misses=misses, followups=followups,
                first_brief=first, steps=steps)


def game_row(name, case, encode):
    folder = run.participant(name) / case
    meta = load(folder / "meta.json")
    spec = games.build(case)
    require(meta["digest"] == games.digest(spec), "Fixture changed")
    require(meta["case"] == case and (meta["arm"] == "local") == (name[1] == "L"), "Wrong trial")
    require(not (folder / "active.lock").exists(), "Action still running")
    log = folder / "calls.jsonl"
    calls = [json.loads(l) for l in log.read_bytes().splitlines()] if log.exists() else []
    prefix = f"python -B benchmarks/trials09/run.py {name} {case}"
    row = describe_calls(calls, spec, bool(meta["binary"]), encode, prefix)
    game = folder / "game"
    files = {path: file.read_text(encoding="utf-8") for path, file in run.trial.files(game).items()}
    files["check.luau"] = (game / "check.luau").read_text(encoding="utf-8")
    require(files["check.luau"] == spec["files"]["check.luau"], "Checks changed")
    require(set(files) == set(spec["files"]), "Source set changed")
    ok, _ = run.checks(game)
    require(ok == row["solved"], "Final check disagrees with trial log")
    return dict(case=case, fixture=meta["digest"], binary=meta["binary_sha256"],
                restored=files == spec["files"], **row)


def participant_row(name, encode):
    """Read an operator's local record. Count all observed text outside action logs."""
    record = load(run.participant(name) / "participant.json")
    require(record["launch"] and isinstance(record["final"], str), "Missing participant data")
    prompt = run.prompt(name) + "\n"
    overhead = {
        "launch": len(encode(record["launch"])),
        "prompt_command": len(encode(f"python -B benchmarks/trials09/run.py prompt {name}")),
        "prompt": len(encode(prompt)),
        "final": len(encode(record["final"])),
        "other_input": sum(len(encode(s)) for s in record.get("other_input", [])),
        "other_output": sum(len(encode(s)) for s in record.get("other_output", [])),
    }
    rows = [game_row(name, case, encode) for case in games.GAMES]
    require(rows[0]["binary"] == rows[1]["binary"], "Inconsistent build")
    observed = sum(overhead.values()) + sum(r["full_commands"] + r["output"] for r in rows)
    return dict(id=name, model=run.MODELS[name[0]], arm=run.ARMS[name[1]], overhead=overhead,
                observed=observed, games=rows)


def aggregate(participants):
    rows = [r for p in participants for r in p["games"]]
    require(len({r["binary"] for r in rows}) == 1, "Do not pool different binaries")
    totals = {key: sum(r[key] for r in rows)
              for key in ("input", "output", "total", "calls", "attempts", "failed_fixes",
                          "errors", "repeats", "misses", "followups", "solved", "restored")}
    solved = totals["solved"]
    observed = sum(p["observed"] for p in participants)
    first = [r["first_brief"] for r in rows if r["first_brief"] is not None]
    hits = sum(f["correct"] for f in first)
    returned = sum(f["returned"] for f in first)
    expected = sum(f["expected"] for f in first)
    return dict(tasks=len(rows), **totals, observed=observed,
                per_success=round(totals["total"] / solved, 1) if solved else None,
                observed_per_success=round(observed / solved, 1) if solved else None,
                briefs=len(first), hits=hits, returned=returned, expected=expected,
                precision=round(hits / returned, 4) if returned else None,
                recall=round(hits / expected, 4) if expected else None)


def summarize(names, encode):
    require(names and len(set(names)) == len(names), "Use distinct participant IDs")
    participants = [participant_row(name, encode) for name in names]
    totals = {}
    for arm in run.ARMS.values():
        members = [p for p in participants if p["arm"] == arm]
        if members:
            totals[arm] = aggregate(members)
    return dict(encoding="cl100k_base", participants=participants, totals=totals)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("names", nargs="+")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    import tiktoken

    report = summarize(args.names, tiktoken.get_encoding("cl100k_base").encode_ordinary)
    if args.out:
        args.out.write_bytes((json.dumps(report, indent=2) + "\n").encode())
    print(json.dumps(report["totals"], indent=2))


if __name__ == "__main__":
    main()
