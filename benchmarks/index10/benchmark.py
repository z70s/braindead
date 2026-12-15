"""Offline scale probes for one verified Braindead CLI build at a time."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import random
import re
import shutil
import statistics
import subprocess
import tempfile
import time

import tiktoken

from fixture import SMOKE, TASKS, limit_fixture, make_game
from runner import (
    call, digest, environment, fixture_path, guard, isolated, local_folder,
    offline_encoding, require, verified,
)


FOCUS = "src/server/Saltmarsh/SkiffSeals/Policy.luau"
NEW = "src/server/Saltmarsh/SkiffSeals/Arrival.luau"
SCOPE = "Saltmarsh skiff seal"
CROSS = "OpalNightTransit"
MARK = "DeltaKelpStaging"
RENAME = "GammaKelpStaging"
ADDED = "JasperArrivalGate"
LIMIT_PROBE = 32769
SIZES = (20, 500, 5000, 10000, LIMIT_PROBE, 50000)


def prepare(opt, tok, events):
    """Author 4 or 96 notes in a disposable copy so the game starts unindexed."""
    with isolated(opt.work) as directory:
        root = Path(directory)
        game, entries, _ = make_game(root, min(opt.size, 480), seed=True)
        env = environment(root)
        commands = [["init"]] + [
            ["save", "--scope", "project", "--kind", "rule", "--title", title,
             "--text", text, "--path", path]
            for path, title, text in entries.values()
        ]
        deadline = time.perf_counter() + 120
        for i, args in enumerate(commands):
            if i % 16 == 0:
                guard(opt.work, opt.size)
            remaining = deadline - time.perf_counter()
            require(remaining > 0, "Rule preparation deadline")
            stat, out = call(opt.binary, ["--json", *args], game, env, tok,
                             min(remaining, opt.call_timeout))
            events.append(stat)
            require(not stat["code"] and not stat["timeout"], "Rule preparation failed")
            if i:
                doc = json.loads(out)
                require([doc["path"], doc["title"], doc["text"]]
                        == [args[-1], args[-5], args[-3]], "Rule round trip failed")
        saved = {}
        for file in (game / ".braindead/entries").glob("*.json"):
            rel = file.relative_to(game).as_posix()
            saved[rel] = fixture_path(game, rel, existing=True).read_bytes()
        require(len(saved) == len(entries), "Missing project note")
        return saved


def local_search(query):
    words = [re.escape(word) for word in query.split()]
    pattern = "^" + "".join("(?=.*" + word + ")" for word in words[:-1]) + ".*" + words[-1]
    return ["--no-config", "-iP", pattern, "rules.tsv"]


def summary(rows):
    if not rows:
        return None
    times = sorted(row["ns"] / 1e6 for row in rows)
    solved = sum(row["solved"] for row in rows)
    keys = ("input", "output", "calls", "notes", "paths", "first", "empty_first")
    totals = {key: sum(row[key] for row in rows) for key in keys}
    return dict(
        n=len(rows), solved=solved, **totals,
        recall=solved / len(rows) if not rows[0]["negative"] else None,
        pair_precision=solved / totals["notes"] if not rows[0]["negative"]
                       and totals["notes"] else None,
        token_per_success=round((totals["input"] + totals["output"]) / solved, 2)
                          if solved else None,
        ms_per_success=round(sum(times) / solved, 2) if solved else None,
        p50_ms=round(statistics.median(times), 2),
        p95_ms=round(times[(95 * len(times) - 1) // 100], 2) if len(times) >= 20 else None,
        min_ms=round(min(times), 2), max_ms=round(max(times), 2),
    )


class Benchmark:
    def __init__(self, opt, tok, game, env, report, local=False):
        self.opt, self.tok, self.game, self.env = opt, tok, game, env
        self.local, self.result = local, report
        self.binary = opt.rg if local else opt.binary
        self.events, self.checks, self.rows = [], [], []
        self.result.update(events=self.events, checks=self.checks, rows=self.rows)
        self.deadline = time.perf_counter() + opt.arm_timeout

    def execute(self, phase, args):
        free = guard(self.opt.work, min(self.opt.size, 500))
        left = self.deadline - time.perf_counter()
        require(left > 0, "Total benchmark arm deadline")
        initial = phase in ("cold-index", "limit-index")
        limit = self.opt.index_timeout if initial else self.opt.call_timeout
        actual = args if self.local else ["--json", *args]
        event, out = call(self.binary, actual, self.game, self.env, self.tok,
                          min(left, limit), self.local)
        event.update(phase=phase, ram_before_mib=free,
                     command="rg" if self.local else args[0], valid=False)
        self.events.append(event)
        require(not event["timeout"], "Timeout at " + phase)
        if self.local:
            event["valid"] = event["code"] == 0 or (
                event["code"] == 1 and not out and not event["stderr_bytes"]
            )
            return out
        try:
            doc = json.loads(out)
        except ValueError:
            doc = None
        event["valid"] = event["code"] == 0 and isinstance(doc, dict)
        return doc if isinstance(doc, dict) else {}

    def command(self, phase, *args):
        doc = self.execute(phase, list(args))
        require(self.events[-1]["valid"], "Invalid CLI result at " + phase)
        return doc

    def check(self, phase, passed):
        self.checks.append(dict(check=phase, passed=bool(passed)))

    def index(self, phase, count, reused, parsed):
        doc = self.command(phase, "index")
        stats = doc["stats"]
        keys = ("files", "bytes", "parsed", "reused", "removed", "cache_written",
                "schema", "skipped", "read", "trusted")
        info = {k: stats[k] for k in keys if isinstance(stats.get(k), (int, bool))}
        for key in ("cache", "check"):
            if re.fullmatch(r"[a-z_-]{1,24}", str(stats.get(key))):
                info[key] = stats[key]
        self.events[-1].update(stats=info, warning_count=len(doc.get("warnings", [])))
        complete = stats.get("files") == count and stats.get("skipped") == 0
        self.check(phase + " complete", complete)
        self.check(phase + " reuse", stats.get("reused") == reused)
        self.check(phase + " parsed", stats.get("parsed") == parsed)
        if phase == "cold-index":
            require(complete, "Index incomplete. Compare only complete fixtures")
            print(self.opt.size, "cold index", self.events[-1]["ns"] / 1e9, "s", flush=True)

    def lookup(self, query, kind, entries, rep):
        target = None
        if kind is not None:
            path, _, rule = entries[query.split()[0], kind]
            target = (path, rule)
        notes, files = {}, set()
        start = len(self.events)
        empty_first = False

        def find(term):
            args = local_search(term) if self.local else ["brief", "--query", term]
            result = self.execute("warm" if term == query else "fallback", args)
            event = self.events[-1]
            if not event["valid"]:
                return
            if self.local:
                for line in result.decode().splitlines():
                    path, _, text = line.split("\t")
                    files.add(path)
                    notes[path] = dict(path=path, text=text)
            else:
                for row in result.get("memories", []):
                    notes[row["id"]] = row
                    if row.get("path"):
                        files.add(row["path"])
                for rows in (result.get("files", []), result.get("onboard", {}).get("items", [])):
                    files.update(r["path"] for r in rows if r.get("path"))
                event.update(partial=result.get("partial", False),
                             warnings=len(result.get("warnings", [])))
            event.update(notes=len(notes), paths=len(files))

        finished = False
        try:
            find(query)
            empty_first = not notes and not files and self.events[-1]["valid"]
            if not notes and self.events[-1]["valid"]:
                find(query.rsplit(" ", 1)[0])
            if not self.local:
                for key, row in list(notes.items())[:2]:
                    if not row.get("text") or row.get("truncated"):
                        detail = self.execute("detail", ["get", "--id", key])
                        if self.events[-1]["valid"] and detail.get("id") == key:
                            notes[key] = detail
                            if detail.get("path"):
                                files.add(detail["path"])
            finished = True
        finally:
            calls = self.events[start:]
            if calls:
                valid = finished and all(call["valid"] for call in calls)
                pairs = [(r.get("path"), r.get("text")) for r in notes.values()]
                good = valid and (target in pairs if target else not pairs and not files)
                row = dict(query=query, round=rep, negative=target is None, solved=good,
                           first=bool(good and target and pairs[0] == target),
                           empty_first=empty_first, notes=len(notes), paths=len(files),
                           calls=len(calls), start_event=start, completed=finished)
                for key in ("ns", "input", "output"):
                    row[key] = sum(call[key] for call in calls)
                self.rows.append(row)

    def practice(self, entries):
        order = list(SMOKE if self.opt.size == 20 else TASKS)
        for rep in range(self.opt.rounds):
            random.Random(4900 + rep).shuffle(order)
            for query, kind in order:
                self.lookup(query, kind, entries, rep + 1)

    def symbol(self, phase, path, expected, absent=()):
        doc = self.command(phase, "code", "--path", path)
        symbols = {
            s["name"].split(".")[-1] for f in doc["files"] if f["path"] == path
            for s in f["symbols"]
        }
        self.check(phase, expected in symbols and not symbols.intersection(absent))

    def direct_brief(self, phase, term, path):
        doc = self.command(phase, "brief", "--query", term)
        rows = [*doc.get("files", []), *doc.get("onboard", {}).get("items", [])]
        for row in rows:
            if row.get("path") == path:
                for symbol in row.get("symbols", []):
                    name = symbol if isinstance(symbol, str) else symbol.get("name", "")
                    if name.split(".")[-1] == term:
                        self.events[-1].update(partial=doc.get("partial", False))
                        self.check(phase + " surfaced", True)
                        return
        match = any(m.get("path") == path and m.get("symbol", "").split(".")[-1] == term
                    for m in doc.get("memories", []))
        self.events[-1].update(partial=doc.get("partial", False))
        self.check(phase + " surfaced", match)

    def mutate(self, focus_id):
        size = self.opt.size
        original = fixture_path(self.game, FOCUS, existing=True)
        prior = original.read_bytes()
        require(prior.count(b"Policy.quote") == 1, "Unexpected synthetic input")
        altered = prior.replace(b"Policy.quote", ("Policy." + MARK).encode())
        original.write_bytes(altered)
        self.index("edit-index", size, size - 1, 1)
        self.symbol("edited-symbol", FOCUS, MARK, ["quote"])
        self.check("edited-note", self.command("edited-note", "get", "--id", focus_id)
                   .get("source_status") == "changed")

        same = altered.replace(MARK.encode(), RENAME.encode())
        require(len(same) == len(altered) and same != altered, "Wrong edit size")
        stamp = original.stat()
        fixture_path(self.game, FOCUS, True).write_bytes(same)
        os.utime(original, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
        require(original.stat().st_mtime_ns == stamp.st_mtime_ns, "mtime not restored")
        self.direct_brief("equal-size-brief", RENAME, FOCUS)
        self.symbol("equal-size-symbol", FOCUS, RENAME, [MARK, "quote"])

        fixture_path(self.game, FOCUS, True).unlink()
        self.index("delete-index", size - 1, size - 1, 0)
        self.check("one removed", self.events[-1]["stats"].get("removed") == 1)
        missing = self.command("deleted-symbol", "code", "--query", RENAME)
        self.check("deleted-symbol", not any(f["path"] == FOCUS for f in missing["files"]))
        self.check("deleted-note", self.command("deleted-note", "get", "--id", focus_id)
                   .get("source_status") == "unavailable")

        with fixture_path(self.game, NEW).open("x", encoding="utf-8") as file:
            file.write(f"local Arrival = {{}}\nfunction Arrival.{ADDED}() return 7 end\nreturn Arrival\n")
        self.direct_brief("added-brief", ADDED, NEW)
        self.symbol("added-symbol", NEW, ADDED)
        self.index("after-add-index", size, size, 0)

        owner = self.game
        self.game = owner.parent / "neighbor"
        (self.game / NEW).parent.mkdir(parents=True)
        (self.game / ".braindead").mkdir()
        with fixture_path(self.game, NEW).open("x", encoding="utf-8") as file:
            file.write(f"local Arrival = {{}}\nfunction Arrival.{CROSS}() return 8 end\nreturn Arrival\n")
        self.command("neighbor-init", "init")
        self.index("neighbor-index", 1, 0, 1)
        self.symbol("neighbor-symbol", NEW, CROSS, [ADDED])
        other = self.command("neighbor-query", "brief", "--query", SCOPE)
        self.check("neighbor-isolated", focus_id not in json.dumps(other)
                   and not other.get("memories") and ADDED not in json.dumps(other))
        self.game = owner
        self.index("return-index", size, size, 0)
        self.symbol("owner-symbol", NEW, ADDED, [CROSS])
        self.check("owner-note", self.command("owner-note", "get", "--id", focus_id)
                   .get("source_status") == "unavailable")

    def run(self, saved, entries):
        self.command("init", "init")
        target_id = None
        for rel, data in saved.items():
            note = json.loads(data)
            require(note["scope"] == "project" and rel == ".braindead/entries/" + note["id"] + ".json",
                    "Unexpected generated project note")
            if note["path"] == FOCUS:
                target_id = note["id"]
            path = fixture_path(self.game, rel)
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open("xb") as file:
                file.write(data)
        require(target_id, "Missing source-bound rule")
        self.index("cold-index", self.opt.size, 0, self.opt.size)
        self.index("warm-index", self.opt.size, self.opt.size, 0)
        self.check("warm index not rewritten",
                   self.events[-1]["stats"].get("cache_written") is False)
        self.practice(entries)
        self.mutate(target_id)
        self.result["completed"] = True

    def limit(self):
        self.command("init", "init")
        doc = self.command("limit-index", "index")
        stats = doc["stats"]
        warned = any("scan limit" in str(w).lower() for w in doc.get("warnings", []))
        self.result.update(
            indexed=stats.get("files"), skipped=stats.get("skipped"),
            scan_limit_warning=warned, completed=True,
        )
        self.check("source limit is visible", stats.get("files") == LIMIT_PROBE - 1 and warned)


def run(opt, tok, report):
    report["free_mib"] = guard(opt.work, opt.size)
    with isolated(opt.work) as directory:
        root = Path(directory)
        env = environment(root)
        arms = report["arms"]
        if opt.size == LIMIT_PROBE:
            game = limit_fixture(root, opt.size)
            guard(opt.work, opt.size)
            arms[opt.version] = {}
            Benchmark(opt, tok, game, env, arms[opt.version]).limit()
            return
        report["preparation"] = []
        saved = prepare(opt, tok, report["preparation"])
        guard(opt.work, opt.size)
        game, entries, total = make_game(root, opt.size)
        table = "".join("\t".join(row) + "\n" for row in entries.values()).encode()
        with fixture_path(game, "rules.tsv").open("xb") as stream:
            stream.write(table)
        report.update(source_bytes=total, notes_sha256=hashlib.sha256(table).hexdigest(),
                      notes=len(entries), rg_sha256=digest(opt.rg))
        arms["rg"] = {}
        local = Benchmark(opt, tok, game, env, arms["rg"], local=True)
        local.practice(entries)
        local.result["completed"] = True
        guard(opt.work, opt.size)
        arms[opt.version] = {}
        Benchmark(opt, tok, game, env, arms[opt.version]).run(saved, entries)


def options():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--size", type=int, choices=SIZES, default=20)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--work", type=Path, default=Path(tempfile.gettempdir()).resolve())
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--sha256", required=True)
    parser.add_argument("--version", choices=("0.9.0", "1.0.0"), required=True)
    parser.add_argument("--rounds", type=int, choices=(1, 2, 3, 4), default=1)
    parser.add_argument("--index-timeout", type=int, default=120)
    parser.add_argument("--call-timeout", type=int, default=30)
    parser.add_argument("--arm-timeout", type=int, default=300)
    opt = parser.parse_args()
    require(os.name == "nt", "The timing and memory probes require Windows")
    require(1 <= opt.index_timeout <= 240 and 1 <= opt.call_timeout <= 90
            and 20 <= opt.arm_timeout <= 900, "Invalid deadlines")
    if opt.version == "0.9.0" and opt.size >= 5000:
        opt.index_timeout = min(opt.index_timeout, 90)
        opt.call_timeout = min(opt.call_timeout, 15)
        opt.arm_timeout = min(opt.arm_timeout, 150)
    local_folder(opt.work)
    local_folder(opt.report.parent)
    require(re.fullmatch(r"[a-zA-Z0-9._-]+\.json", opt.report.name),
            "Use a simple JSON report file name")
    verified(opt.binary, opt.sha256)
    if opt.size != LIMIT_PROBE:
        rg = shutil.which("rg")
        require(rg, "Provide ripgrep with PCRE2 on PATH")
        opt.rg = Path(rg).resolve(strict=True)
    with isolated(opt.work) as directory:
        root = Path(directory)
        out = subprocess.check_output([opt.binary, "--version"], cwd=root,
                                      env=environment(root), timeout=10)
        require(out.decode().strip() == "braindead " + opt.version, "CLI version mismatch")
    return opt


def main():
    opt = options()
    tok = offline_encoding()
    report = dict(
        size=opt.size, version=opt.version, binary_sha256=opt.sha256.lower(),
        rounds=opt.rounds, encoding=tok.name, tiktoken=tiktoken.__version__,
        arm_deadline_s=opt.arm_timeout, index_deadline_s=opt.index_timeout,
        call_deadline_s=opt.call_timeout, arms={},
    )
    failed = False
    with opt.report.open("x", encoding="utf-8", newline="\n") as record:
        try:
            run(opt, tok, report)
            verified(opt.binary, opt.sha256)
        except RuntimeError as err:
            report["stopped"] = str(err)
            print(report["stopped"], flush=True)
            failed = True
        except Exception as err:
            report["stopped"] = type(err).__name__
            raise
        finally:
            for name, arm in report["arms"].items():
                arm["summary"] = {
                    key: summary([r for r in arm["rows"] if r["negative"] == negative])
                    for key, negative in (("positive", False), ("negative", True))
                }
                failures = [item["check"] for item in arm["checks"] if not item["passed"]]
                if failures or any(not event["valid"] for event in arm["events"]):
                    failed = True
                print(name, arm["summary"], "unmet checks", failures, flush=True)
            json.dump(report, record, indent=2)
            record.write("\n")
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
