#!/usr/bin/env python3
"""Count cl100k_base tokens in recorded commands and responses, one run per line."""

import argparse
import json
from pathlib import Path


def score(run, encode):
    meta = json.loads((run / "meta.json").read_text(encoding="utf-8"))
    with (run / "calls.jsonl").open(encoding="utf-8") as log:
        calls = [json.loads(line) for line in log]

    arm = meta["arm"]
    if arm not in ("local", "brief"):
        raise SystemExit(f"{run.name}: unknown arm")
    if not calls or len(calls) > meta["limit"]:
        raise SystemExit(f"{run.name}: empty run or call limit exceeded")
    if arm == "brief" and (
        calls[0]["action"] != "bd" or calls[0]["command"].split()[:2] != ["bd", "brief"]
    ):
        raise SystemExit(f"{run.name}: missing initial brief")

    steps = []
    attempts = errors = inputs = outputs = 0
    solved = False
    for call in calls:
        action = call["action"]
        if solved:
            raise SystemExit(f"{run.name}: call after success")
        used_bd = action == "bd" or call["command"].split()[:1] == ["bd"]
        if arm == "local" and used_bd and call["error"] is not True:
            raise SystemExit(f"{run.name}: Braindead call in local arm")
        if call["pass"] and action != "fix":
            raise SystemExit(f"{run.name}: success without a fix")
        solved = call["pass"]
        attempts += action == "fix"
        errors += call["error"]
        sent = len(encode(call["command"]))
        received = len(encode(call["output"]))
        inputs += sent
        outputs += received
        # A mistyped action in trial.py can itself contain a path or a full command.
        steps.append([action if action.isidentifier() else "unknown", sent, received])

    return {
        "id": run.name, "case": meta["case"], "arm": arm, "digest": meta["digest"],
        "binary_sha256": meta["binary_sha256"], "calls": len(calls),
        "attempts": attempts, "errors": errors, "solved": solved,
        "input": inputs, "output": outputs, "total": inputs + outputs,
        "seconds": round(calls[-1]["end"] - calls[0]["start"], 1), "steps": steps,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runs", type=Path, nargs="+")
    args = parser.parse_args()
    import tiktoken

    encode = tiktoken.get_encoding("cl100k_base").encode_ordinary
    for run in args.runs:
        try:
            result = score(run, encode)
        except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
            raise SystemExit(f"{run.name}: invalid run data ({type(exc).__name__})") from None
        print(json.dumps(result, separators=(",", ":")))


if __name__ == "__main__":
    main()
