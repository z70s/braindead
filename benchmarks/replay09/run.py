"""Three-arm context-1 replay. See README.md for counting rules and limitations."""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
from statistics import median
import sys
import tempfile
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "context"))
import context_bench as ctx

POLICY = dict(budget=900, max_get=3, max_get_retry=2, max_source=3, source_limit=12,
              grep_lines=20, max_reads=3, read_before=5, read_lines=30, call_overhead=0)


class Replay(ctx.Agent):
    def run(self, task):
        self.task = task
        row = super().run(task)
        row["prompt"] = ctx.tik_tokens(task["prompt"])
        if task["kind"] == "negative":
            # A failed command or any unrelated note fails the stricter control.
            row["resolved"] = row["resolved"] and not row["surfaced"] and not row["failed_calls"]
        return row

    def record(self, *args, **kwargs):
        before = self.satisfied(self.task)
        result = super().record(*args, **kwargs)
        call = self.calls[-1]
        call["new_facts"] = [k for k, v in self.satisfied(self.task).items() if v and not before[k]]
        if call["kind"] == "brief" and not call["exit"]:
            data = self.seen[-1]["json"]
            if not isinstance(data, dict):
                raise ctx.BenchError("Invalid brief JSON")
            call["hit_tokens"] = [
                ctx.tik_tokens(json.dumps(obj, ensure_ascii=False, separators=(",", ":")))
                for obj in ctx.memory_entries(data)
            ]
        return result


class Direct(Replay):
    """No executable. Search the same local notes, including path and status."""
    def __init__(self, src, mutations, game, notes, opts):
        for rel, text in ctx.mutated_sources(src, mutations).items():
            (game / rel).parent.mkdir(parents=True, exist_ok=True)
            (game / rel).write_bytes(text.encode())
        ids = {key: str(i) for i, key in enumerate(notes, 1)}
        super().__init__("local", SimpleNamespace(game=game), ids, notes, opts)
        self.lines = {}
        for key, n in notes.items():
            path = n.get("path", "")
            status = ""
            if path:
                if not (game / path).exists():
                    status = "unavailable"
                elif (game / path).read_text("utf-8") != (src / path).read_text("utf-8"):
                    status = "changed"
                else:
                    status = "current"
            line = " ".join(filter(None, [n["title"], n["tags"], n["text"], path, status]))
            self.lines[ids[key]] = line, status

    def run(self, task):
        self.delivered = {}
        return super().run(task)

    def memory_lookup(self, query):
        pattern = "|".join(re.escape(term) for term in query.split())
        matcher = re.compile(r"\b(?:" + pattern + r")\b", re.I)
        matches = {i: item for i, item in self.lines.items() if matcher.search(item[0])}
        self.delivered.update(matches)
        out = "".join(f"{i}:{text}\n" for i, (text, _) in matches.items()) or "No matches found\n"
        self.record("notes", f"grep -inwE '{pattern}' notes.txt", 0, out, "", 0, memory=True)

    def surfaced_ids(self):
        return list(self.delivered)

    def status_ok(self, fact):
        item = self.delivered.get(self.ids[fact["note"]])
        return bool(item and item[1] in fact["words"])

    def fetch_full(self, task, cap):
        pass  # The matching lines already contain the whole note.


def scope_checks(cli):
    """Query two markers from their own game and a second game in the same home."""
    foreign = cli.game.parent / "other"
    (foreign / ".braindead").mkdir(parents=True)
    other = ctx.Cli(cli.exe, foreign, cli.env)
    other.setup(["init"])
    results = []
    for scope, query in [("private", "MoonbeamKiln"), ("project", "SunriseLathe")]:
        marker = f"component-{scope}-marker"
        title = f"{query} settings"
        note = cli.setup(["save", "--scope", scope, "--kind", "rule",
                          "--title", title, "--text", marker])
        if note["scope"] != scope:
            raise ctx.BenchError(f"Incorrect saved scope {scope}")
        for command in ["brief", "search"]:
            args = [command, "--query", query]
            own = json.dumps(cli.setup(args))
            second = json.dumps(other.setup(args))
            results.append(dict(scope=scope, command=command, own=note["id"] in own,
                                wrong_game=any(s in second for s in (note["id"], marker, title))))
    return results


def detail_sizes(cli, ids, tasks):
    """Unscored diagnostic. Measure full JSON replies for all distinct relevant notes."""
    sizes = {}
    for key in sorted({k for t in tasks for k in t["relevant"]}):
        code, out, err, _ = cli.raw(["--json", "get", "--id", ids[key]])
        if code or json.loads(out).get("id") != ids[key]:
            raise ctx.BenchError(f"Could not measure get for {key}")
        sizes[key] = ctx.tik_tokens(out + (("\n" + err) if err.strip() else ""))
    return sizes


def measure(rows):
    pos = [r for r in rows if r["kind"] == "positive"]
    neg = [r for r in rows if r["kind"] == "negative"]
    solved = sum(r["resolved"] for r in pos)
    calls = [c for r in pos for c in r["calls"]]
    inputs = sum(c["in_tiktoken"] for c in calls)
    outputs = sum(c["out_tiktoken"] for c in calls)
    prompts = sum(r["prompt"] for r in pos)
    hits = [n for c in calls for n in c.get("hit_tokens", [])]
    gets = [c["out_tiktoken"] for c in calls if c["kind"] == "get" and not c["exit"]]

    def distribution(tokens):
        if tokens:
            return dict(n=len(tokens), min=min(tokens), median=median(tokens), max=max(tokens))

    return dict(
        solved=solved, tasks=len(pos), prompt=prompts, tool_input=inputs, tool_output=outputs,
        tool_per_success=(inputs + outputs) / solved if solved else None,
        total_per_success=(inputs + outputs + prompts) / solved if solved else None,
        calls=len(calls), failed_calls=sum(bool(c["exit"]) for c in calls),
        no_new_fact=sum(not c["new_facts"] for c in calls),
        repeated_commands=sum(r["n_calls"] - len({c["command"] for c in r["calls"]}) for r in pos),
        precision=round(sum(r["precision"] for r in pos) / len(pos), 3),
        recall=round(sum(r["recall"] for r in pos) / len(pos), 3),
        negatives_empty=sum(r["resolved"] for r in neg), negatives=len(neg),
        negative_tokens=sum(r["tiktoken_total"] + r["prompt"] for r in neg),
        brief_hit=distribution(hits), get_response=distribution(gets),
    )


def replay(exe, mem, tasks, src, policy):
    with tempfile.TemporaryDirectory(prefix="replay09-") as directory:
        root = Path(directory)
        game = root / "game"
        home = root / "home"
        home.mkdir()
        notes = {n["key"]: n for n in mem["memories"]}
        opts = SimpleNamespace(**policy)
        if exe:
            (game / ".braindead").mkdir(parents=True)
            cli = ctx.Cli(exe, game, ctx.isolated_env(home))
            ids = ctx.build_game(cli, src, mem)
            agent = Replay("candidate", cli, ids, notes, opts)
        else:
            agent = Direct(src, mem["mutations"], game, notes, opts)
        rows = [agent.run(task) for task in tasks]
        return dict(summary=measure(rows), tasks=rows, scope=scope_checks(cli) if exe else None,
                    diagnostic_get=detail_sizes(cli, ids, tasks) if exe else None)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path)
    parser.add_argument("--json", type=Path, required=True)
    parser.add_argument("--repeat", type=int, default=3)
    parser.add_argument("--max-source", type=int, choices=(0, 3), default=0,
                        help="After brief, use local symbols (0) or try up to 3 source excerpts first")
    args = parser.parse_args()
    if args.repeat < 1:
        parser.error("--repeat must be positive")
    if problem := ctx.enable_tiktoken():
        parser.error(problem)
    mem, tasks, src, digest, version = ctx.load_fixture("v1")
    if problems := ctx.validate_fixture(mem, tasks, src):
        parser.error(str(problems))
    arms = {"direct": None, "baseline": args.baseline.resolve(strict=True)}
    if args.candidate:
        arms["candidate"] = args.candidate.resolve(strict=True)
    policy = dict(POLICY, max_source=args.max_source)
    report = dict(fixture=version, sha256=digest, policy=policy, encoding="cl100k_base", arms={})
    for arm, exe in arms.items():
        binary = dict(version=ctx.executable_version(exe), sha256=ctx.file_sha256(exe)) if exe else None
        if arm == "baseline" and binary["version"] != "braindead 0.8.0":
            parser.error("--baseline must report braindead 0.8.0")
        runs = []
        for _ in range(args.repeat):
            run = replay(exe, mem, tasks, src, policy)
            print(arm, json.dumps(run["summary"]), flush=True)
            runs.append(run)
        if exe and ctx.file_sha256(exe) != binary["sha256"]:
            parser.error(f"{arm} binary changed during replay")
        report["arms"][arm] = dict(binary=binary, runs=runs)
    args.json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
