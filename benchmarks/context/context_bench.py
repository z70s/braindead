#!/usr/bin/env python3
"""Agent context-cost benchmark for the Braindead CLI (Python standard library only).

Both executables solve the same Roblox agent tasks on the same synthetic game
through a fixed, scripted agent policy. Every CLI call and every local
search/read the policy makes is recorded with its exact input and output, and
the cost is the estimated token count of all of it. A task only counts as
solved when every required fact was actually shown to the agent.

Token estimate: ceil(UTF-8 bytes / 3) per text. This is an ESTIMATE, not a
tokenizer. With --tiktoken and an installed `tiktoken` package, cl100k_base
counts are reported next to it (also not Claude's tokenizer).

See benchmarks/context/README.md for the policy, the candidate contract and
the limits of this benchmark.
"""
from __future__ import annotations

import argparse
import contextlib
import hashlib
import json
import math
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
FIXTURES = HERE / "fixtures"
TIMEOUT_S = 60
ID_RE = re.compile(r"\b[a-z]-[0-9a-f]{16}\b")
TEXT_HEADER = re.compile(r"\[[a-z]+/[a-z]+\]\s+(" + ID_RE.pattern + r")\s*$")
PATH_LINE_RE = re.compile(r"(src/[A-Za-z0-9_./-]+?\.luau?)(?::(\d+))?\b")
ESTIMATOR = "ceil(utf8_bytes/3)"

_ENC = None  # set by --tiktoken; off by default because tiktoken may download its encoding


def enable_tiktoken() -> str | None:
    """Load cl100k_base if tiktoken is installed. Returns an error text or None."""
    global _ENC
    try:
        import tiktoken  # type: ignore

        _ENC = tiktoken.get_encoding("cl100k_base")
        return None
    except Exception as exc:  # noqa: BLE001 - optional extra, any failure disables it
        _ENC = None
        return f"{type(exc).__name__}: {exc}"


class BenchError(RuntimeError):
    pass


def est_tokens(text: str) -> int:
    return math.ceil(len(text.encode("utf-8")) / 3)


def tik_tokens(text: str):
    return len(_ENC.encode(text)) if _ENC else None


def norm(text: str) -> str:
    return re.sub(r"\s+", " ", text).strip().lower()


# --------------------------------------------------------------------------- fixtures

def load_fixture(version: str):
    root = FIXTURES / version
    mem = json.loads((root / "memories.json").read_text(encoding="utf-8"))
    tasks = json.loads((root / "tasks.json").read_text(encoding="utf-8"))
    if mem["fixture_version"] != tasks["fixture_version"]:
        raise BenchError("fixture_version differs between memories.json and tasks.json")
    game = root / "game"
    files = sorted(p for p in game.rglob("*") if p.is_file())
    h = hashlib.sha256()
    for p in [root / "memories.json", root / "tasks.json", *files]:
        h.update(p.relative_to(root).as_posix().encode())
        h.update(b"\0")
        h.update(p.read_bytes().replace(b"\r\n", b"\n"))
        h.update(b"\0")
    return mem, tasks["tasks"], game, h.hexdigest(), mem["fixture_version"]


def mutated_sources(game: Path, mutations) -> dict:
    """Relative path -> text after the mutations, used for validation only."""
    out = {p.relative_to(game).as_posix(): p.read_text(encoding="utf-8").replace("\r\n", "\n")
           for p in game.rglob("*.luau")}
    for m in mutations:
        if m["op"] == "delete":
            out.pop(m["path"])
        else:
            out[m["path"]] = out[m["path"]].replace(m["old"], m["new"], 1)
    return out


def validate_fixture(mem, tasks, game: Path) -> list[str]:
    """Objective sanity checks. Any problem aborts the run."""
    problems = []
    notes = {m["key"]: m for m in mem["memories"]}
    if len(notes) != len(mem["memories"]):
        problems.append("duplicate memory keys")
    titles = [m["title"] for m in mem["memories"]]
    if len(set(titles)) != len(titles):
        problems.append("duplicate memory titles")
    for m in mem["memories"]:
        if m.get("path") and m["scope"] == "global":
            problems.append(f"{m['key']}: global memories cannot link to files")
        if m.get("path") and not (game / m["path"]).is_file():
            problems.append(f"{m['key']}: path does not exist before mutations")
    for link in mem["links"]:
        a, b = notes.get(link["from"]), notes.get(link["to"])
        if not a or not b:
            problems.append(f"link {link}: unknown key")
        elif a["scope"] != b["scope"]:
            problems.append(f"link {link}: scopes differ")
    for m in mem["mutations"]:
        p = game / m["path"]
        if not p.is_file():
            problems.append(f"mutation {m['path']}: missing file")
        elif m["op"] == "replace" and m["old"] not in p.read_text(encoding="utf-8"):
            problems.append(f"mutation {m['path']}: old text not found")
        for k in m.get("expect_stale", []):
            if notes.get(k, {}).get("path") != m["path"]:
                problems.append(f"mutation {m['path']}: {k} is not linked to it")
    code = mutated_sources(game, mem["mutations"])
    code_all = norm("\n".join(code.values()))
    note_all = norm("\n".join(m["title"] + "\n" + m["text"] for m in mem["memories"]))
    ids = [t["id"] for t in tasks]
    if len(set(ids)) != len(ids):
        problems.append("duplicate task ids")
    langs = {(t["kind"], t["lang"]) for t in tasks}
    for need in (("positive", "en"), ("positive", "de"), ("negative", "en"), ("negative", "de")):
        if need not in langs:
            problems.append(f"no {need[0]} task in {need[1]}")
    if sum(1 for t in tasks if t["kind"] == "positive") < 8:
        problems.append("fewer than 8 positive tasks")
    for t in tasks:
        for k in t["relevant"]:
            if k not in notes:
                problems.append(f"{t['id']}: unknown relevant key {k}")
        if t["kind"] == "negative":
            if t["facts"] or t["relevant"]:
                problems.append(f"{t['id']}: negative tasks have no facts or relevant notes")
            for f in t.get("forbidden", []):
                if norm(f) not in note_all:
                    problems.append(f"{t['id']}: forbidden fact not in any memory: {f}")
            continue
        if not t["facts"]:
            problems.append(f"{t['id']}: positive task without facts")
        for f in t["facts"]:
            if f["origin"] == "status":
                if f["note"] not in notes or not any(
                        f["note"] in m.get("expect_stale", []) for m in mem["mutations"]):
                    problems.append(f"{t['id']}/{f['id']}: status fact on a memory without mutation")
                elif any(re.search(rf"\b{re.escape(w)}\b", notes[f["note"]]["title"] + " "
                                   + notes[f["note"]]["text"], re.I) for w in f["words"]):
                    problems.append(f"{t['id']}/{f['id']}: a status word occurs in the memory itself")
                continue
            for s in f["any"]:
                n = norm(s)
                if n in norm(t["prompt"] + " " + t["query"] + " " + (t["alt_query"] or "")):
                    problems.append(f"{t['id']}/{f['id']}: fact is part of the task text")
                if f["origin"] == "memory":
                    if n not in note_all:
                        problems.append(f"{t['id']}/{f['id']}: memory fact not in any memory")
                    if n in code_all:
                        problems.append(f"{t['id']}/{f['id']}: memory fact also in code")
                elif f["origin"] == "code":
                    if n not in code_all:
                        problems.append(f"{t['id']}/{f['id']}: code fact not in mutated code")
                    if n in note_all:
                        problems.append(f"{t['id']}/{f['id']}: code fact also in a memory")
                else:
                    problems.append(f"{t['id']}/{f['id']}: unknown origin")
    return problems


# --------------------------------------------------------------------------- process

def isolated_env(home: Path) -> dict:
    """Nothing from the real profile; BRAINDEAD_HOME is absolute and temporary."""
    env = {"BRAINDEAD_HOME": str((home / "braindead").resolve())}
    for name in ("PATH", "SystemRoot", "SYSTEMROOT", "ComSpec", "PATHEXT", "LANG", "LC_ALL",
                 "BRAINDEAD_MOCK_DELEGATE"):
        if name in os.environ:
            env[name] = os.environ[name]
    for name in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_DATA_HOME",
                 "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "TEMP", "TMP", "TMPDIR"):
        env[name] = str(home)
    return env


def command_prefix(exe: Path) -> list[str]:
    if exe.suffix.lower() == ".py":  # harness self-test mocks only
        return [sys.executable, "-I", str(exe)]
    return [str(exe)]


def executable_version(exe: Path) -> str:
    try:
        proc = subprocess.run([*command_prefix(exe), "--version"], capture_output=True,
                              timeout=TIMEOUT_S, stdin=subprocess.DEVNULL)
        return proc.stdout.decode("utf-8", errors="replace").strip() or "unknown"
    except (OSError, subprocess.TimeoutExpired):
        return "unknown"


def file_sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


class Cli:
    def __init__(self, exe: Path, game: Path, env: dict):
        self.exe, self.game, self.env = exe, game, env

    def raw(self, args: list[str]):
        cmd = [*command_prefix(self.exe), "--root", str(self.game), *args]
        started = time.perf_counter()
        try:
            proc = subprocess.run(cmd, env=self.env, cwd=str(self.game), capture_output=True,
                                  timeout=TIMEOUT_S, stdin=subprocess.DEVNULL)
            code = proc.returncode
            out = proc.stdout.decode("utf-8", errors="replace")
            err = proc.stderr.decode("utf-8", errors="replace")
        except subprocess.TimeoutExpired:
            code, out, err = -1, "", f"timeout after {TIMEOUT_S}s"
        return code, out, err, (time.perf_counter() - started) * 1000

    def setup(self, args: list[str]):
        code, out, err, _ = self.raw(["--json", *args])
        if code != 0:
            raise BenchError(f"{self.exe.name} {args[0]} exited {code}: {(err or out).strip()[:300]}")
        try:
            return json.loads(out)
        except json.JSONDecodeError as exc:
            raise BenchError(f"{self.exe.name} {args[0]}: stdout is not JSON: {out[:200]!r}") from exc


def build_game(cli: Cli, game_src: Path, mem) -> dict:
    """Copy the game, init, save, link, mutate. Returns key -> id. Not counted."""
    shutil.copytree(game_src, cli.game, dirs_exist_ok=True)
    cli.setup(["init"])
    ids = {}
    for m in mem["memories"]:
        args = ["save", "--kind", m["kind"], "--scope", m["scope"], "--title", m["title"],
                "--text", m["text"], "--tags", m["tags"]]
        if m.get("path"):
            args += ["--path", m["path"]]
        saved = cli.setup(args)
        if saved.get("scope") != m["scope"] or not saved.get("id"):
            raise BenchError(f"memory {m['key']} saved as {saved.get('scope')!r}")
        ids[m["key"]] = saved["id"]
    for link in mem["links"]:
        cli.setup(["link", "--id", ids[link["from"]], "--other", ids[link["to"]]])
    for mu in mem["mutations"]:
        p = cli.game / mu["path"]
        if mu["op"] == "delete":
            p.unlink()
        else:
            text = p.read_text(encoding="utf-8")
            p.write_text(text.replace(mu["old"], mu["new"], 1), encoding="utf-8", newline="\n")
    return ids


def setup_status(cli: Cli, ids: dict, mem) -> dict:
    """Source status the binary reports for each mutated memory (uncounted check)."""
    out = {}
    for mu in mem["mutations"]:
        for k in mu.get("expect_stale", []):
            try:
                out[k] = cli.setup(["get", "--id", ids[k]]).get("source_status")
            except BenchError as exc:
                out[k] = f"error: {exc}"
    return out


# --------------------------------------------------------------------------- agent

def json_strings(value, acc):
    if isinstance(value, dict):
        for v in value.values():
            json_strings(v, acc)
    elif isinstance(value, list):
        for v in value:
            json_strings(v, acc)
    elif isinstance(value, (str, int, float)) and not isinstance(value, bool):
        acc.append(str(value))
    return acc


def json_dicts(value, acc):
    if isinstance(value, dict):
        acc.append(value)
        for v in value.values():
            json_dicts(v, acc)
    elif isinstance(value, list):
        for v in value:
            json_dicts(v, acc)
    return acc


def memory_entries(value):
    """Yield a get response or direct result rows, never nested links or hints."""
    if not isinstance(value, dict):
        return
    if "id" in value:
        yield value
    for key, rows in value.items():
        if key in ("results", "memories", "tests") and isinstance(rows, list):
            yield from (row for row in rows if isinstance(row, dict))


def parse_json(text: str):
    try:
        return json.loads(text)
    except (json.JSONDecodeError, ValueError):
        return None


class Agent:
    """Scripted agent. Same policy, same stop rule, same caps for both binaries."""

    def __init__(self, tool: str, cli: Cli, ids: dict, notes: dict, opts):
        self.tool, self.cli, self.opts = tool, cli, opts
        self.ids, self.key_of = ids, {v: k for k, v in ids.items()}
        self.notes = notes
        self.sources = sorted(p.relative_to(cli.game).as_posix()
                              for p in cli.game.rglob("*") if p.suffix in (".lua", ".luau"))

    # -- recording
    def record(self, kind, command, code, out, err, ms, memory):
        text = out + (("\n" + err) if err.strip() else "")
        call = {"kind": kind, "command": command, "exit": code,
                "in_bytes": len(command.encode()), "out_bytes": len(text.encode()),
                "in_tokens": est_tokens(command), "out_tokens": est_tokens(text),
                "overhead_tokens": self.opts.call_overhead,
                "ms": round(ms, 1), "memory": memory}
        if _ENC:
            call["in_tiktoken"], call["out_tiktoken"] = tik_tokens(command), tik_tokens(text)
        self.calls.append(call)
        self.seen.append({"text": text, "json": parse_json(out), "memory": memory and code == 0})
        return code, out

    def cli_call(self, kind, args, json_out):
        argv = (["--json"] if json_out else []) + args
        shown = "braindead " + " ".join(_quote(a) for a in argv)  # --root is harness plumbing
        code, out, err, ms = self.cli.raw(argv)
        return self.record(kind, shown, code, out, err, ms, memory=kind in MEMORY_KINDS)

    def local_grep(self, term):
        hits, lines = [], []
        for rel in self.sources:
            p = self.cli.game / rel
            for n, line in enumerate(p.read_text(encoding="utf-8").splitlines(), 1):
                if term in line:
                    hits.append((rel, n))
                    lines.append(f"{rel}:{n}:{line.strip()}")
        cap = self.opts.grep_lines
        shown = lines[:cap] + ([f"... {len(lines) - cap} more matches"] if len(lines) > cap else [])
        text = "\n".join(shown) + "\n" if shown else "No matches found\n"
        self.record("grep", f'grep -rnF "{term}" src', 0, text, "", 0.0, memory=False)
        return hits[:cap]

    def local_read(self, rel, line):
        lines = (self.cli.game / rel).read_text(encoding="utf-8").splitlines()
        start = max(1, line - self.opts.read_before)
        chunk = lines[start - 1:start - 1 + self.opts.read_lines]
        text = "".join(f"{start + i:6}\t{t}\n" for i, t in enumerate(chunk))
        self.record("read", f"read {rel} --offset {start} --limit {self.opts.read_lines}",
                    0, text, "", 0.0, memory=False)
        return (rel, start, start + len(chunk) - 1)

    # -- state
    def blob(self, memory_only=False):
        parts = []
        for s in self.seen:
            if memory_only and not s["memory"]:
                continue
            parts.append(s["text"])
            if s["json"] is not None:
                parts.extend(json_strings(s["json"], []))
        return norm("\n".join(parts))

    def status_ok(self, fact) -> bool:
        nid = self.ids[fact["note"]]
        pat = re.compile(r"\b(" + "|".join(map(re.escape, fact["words"])) + r")\b", re.I)
        for s in self.seen:
            if not s["memory"]:
                continue
            if s["json"] is not None:
                # Only status-like fields count, never the memory text itself.
                for d in memory_entries(s["json"]):
                    if d.get("id") != nid:
                        continue
                    for k, v in d.items():
                        if not any(w in k.lower() for w in ("status", "stale", "state")):
                            continue
                        if v is True and "stale" in k.lower():
                            return True
                        if any(pat.search(x) for x in json_strings(v, [])):
                            return True
            else:
                for block in re.split(r"\n\s*\n", s["text"]):
                    lines = block.strip().splitlines()
                    header = TEXT_HEADER.search(lines[0]) if lines else None
                    if header and header[1] == nid and pat.search(block):
                        return True
        return False

    def satisfied(self, task) -> dict:
        blob = self.blob()
        out = {}
        for f in task["facts"]:
            if f["origin"] == "status":
                out[f["id"]] = self.status_ok(f)
            else:
                out[f["id"]] = any(norm(s) in blob for s in f["any"])
        return out

    def missing(self, task, origins):
        sat = self.satisfied(task)
        return [f for f in task["facts"] if not sat[f["id"]] and f["origin"] in origins]

    def surfaced_ids(self):
        """Only delivered entries count. A link or a next-call hint is not an entry."""
        found = {}
        for s in self.seen:
            if not s["memory"]:
                continue
            if s["json"] is None:
                ids = [m[1] for line in s["text"].splitlines() if (m := TEXT_HEADER.search(line))]
            else:
                ids = [d.get("id") for d in memory_entries(s["json"])]
            for nid in ids:
                if isinstance(nid, str) and nid in self.key_of:
                    found[nid] = None
        return list(found)

    def complete(self, nid) -> bool:
        return norm(self.notes[self.key_of[nid]]["text"]) in self.blob(memory_only=True)

    def mentioned_paths(self):
        found = []
        for s in self.seen:
            if not s["memory"]:
                continue
            for p, _ in PATH_LINE_RE.findall(s["text"]):
                if p in self.sources and p not in found:
                    found.append(p)
        return found

    def brief_locations(self):
        """(path, line) pairs a candidate brief/source output named, in order."""
        locs = {}

        def add(path, line):
            if path in self.sources and type(line) is int and line > 0:
                locs[path, line] = None

        for s in self.seen:
            if not s["memory"]:
                continue
            if s["json"] is not None:
                for d in json_dicts(s["json"], []):
                    p = d.get("path") or d.get("file") or d.get("from")
                    add(p, d.get("line") or d.get("start_line"))
                    for field in ("symbols", "remotes", "requires"):
                        for item in d.get(field, []):
                            if isinstance(item, dict):
                                add(p, item.get("line"))
            for p, line in PATH_LINE_RE.findall(s["text"]):
                if line:
                    add(p, int(line))
        return list(locs)

    # -- policy
    def memory_lookup(self, query):
        o = self.opts
        if self.tool == "baseline":
            fmt = o.baseline_format == "json"
            first = not any(c["kind"] in ("context", "search") for c in self.calls)
            if first:
                self.cli_call("context", ["context", "--query", query, "--limit", str(o.limit)], fmt)
            else:
                self.cli_call("search", ["search", "--query", query, "--limit", str(o.limit)], fmt)
        else:
            self.cli_call("brief", ["brief", "--query", query, "--budget", str(o.budget)], True)

    def fetch_full(self, task, cap):
        got = 0
        while got < cap and (missing := self.missing(task, ("memory", "status"))):
            need_status = {self.ids[f["note"]] for f in missing if f["origin"] == "status"}
            # Linked IDs and hints are valid candidates for get. Count them as
            # surfaced only after the agent has actually received their entry.
            ids = dict.fromkeys(i for s in self.seen if s["memory"]
                                for i in ID_RE.findall(s["text"]) if i in self.key_of)
            todo = [i for i in ids if i not in self.fetched
                    and (i in need_status or not self.complete(i))]
            if not todo:
                return
            self.fetched.add(todo[0])
            self.cli_call("get", ["get", "--id", todo[0]], True)
            got += 1

    def covered(self, rel, start, size):
        end = start + size - 1
        for r, a, b in sorted(self.windows):
            if r == rel and a <= start <= b:
                start = b + 1
        return start > end

    def code_phase(self, task):
        o = self.opts
        if self.tool == "candidate":
            requested = 0
            for rel, line in self.brief_locations():
                if requested >= o.max_source:
                    break
                if not self.missing(task, ("code",)):
                    return
                if self.covered(rel, line, o.source_limit):
                    continue
                requested += 1
                code, excerpt = self.cli_call("source", ["source", "--path", rel, "--line", str(line),
                                                   "--limit", str(o.source_limit)], True)
                if code == 0:
                    window = parse_json(excerpt)
                    if isinstance(window, dict) and isinstance(window.get("end_line"), int):
                        self.windows.append((rel, line, window["end_line"]))
        reads = 0
        for term in task["grep"]:
            if not self.missing(task, ("code",)):
                return
            hits = self.local_grep(term)
            if not self.missing(task, ("code",)):
                return
            prefer = self.mentioned_paths()
            order = sorted(range(len(hits)), key=lambda i: (hits[i][0] not in prefer, i))
            for rel, line in (hits[i] for i in order):
                if reads >= o.max_reads or not self.missing(task, ("code",)):
                    break
                if self.covered(rel, max(1, line - o.read_before), o.read_lines):
                    continue
                self.windows.append(self.local_read(rel, line))
                reads += 1

    def run(self, task):
        self.calls, self.seen, self.fetched, self.windows = [], [], set(), []
        o = self.opts
        self.memory_lookup(task["query"])
        if task["kind"] == "positive":
            self.fetch_full(task, o.max_get)
            if self.missing(task, ("memory", "status")) and task.get("alt_query"):
                self.memory_lookup(task["alt_query"])  # one reformulated retry
                self.fetch_full(task, o.max_get_retry)
            if self.missing(task, ("code",)):
                self.code_phase(task)
        sat = self.satisfied(task)
        surfaced = [self.key_of[i] for i in self.surfaced_ids()]
        rel = set(task["relevant"])
        row = {"id": task["id"], "lang": task["lang"], "kind": task["kind"],
               "facts": sat, "fact_origin": {f["id"]: f["origin"] for f in task["facts"]}, "missing": [k for k, v in sat.items() if not v],
               "calls": self.calls, "n_calls": len(self.calls),
               "failed_calls": sum(1 for c in self.calls if c["exit"] != 0),
               "in_tokens": sum(c["in_tokens"] for c in self.calls),
               "out_tokens": sum(c["out_tokens"] for c in self.calls),
               "overhead_tokens": sum(c["overhead_tokens"] for c in self.calls),
               "surfaced": surfaced,
               "surfaced_relevant": [k for k in surfaced if k in rel],
               "used_local_fallback": any(c["kind"] in ("grep", "read") for c in self.calls)}
        row["total_tokens"] = row["in_tokens"] + row["out_tokens"] + row["overhead_tokens"]
        if _ENC:
            row["tiktoken_total"] = sum(c["in_tiktoken"] + c["out_tiktoken"] + c["overhead_tokens"]
                                        for c in self.calls)
        if task["kind"] == "positive":
            row["resolved"] = not row["missing"]
            row["precision"] = len(row["surfaced_relevant"]) / len(surfaced) if surfaced else 0.0
            row["recall"] = len(row["surfaced_relevant"]) / len(rel) if rel else None
        else:
            blob = self.blob(memory_only=True)
            hit = [f for f in task.get("forbidden", []) if norm(f) in blob]
            row["forbidden_surfaced"] = hit
            row["resolved"] = not hit
        briefs = [c for c in self.calls if c["kind"] == "brief" and c["exit"] == 0]
        row["brief_over_budget"] = sum(1 for c in briefs if c["out_tokens"] > o.budget)
        if _ENC:
            row["brief_over_budget_cl100k"] = sum(1 for c in briefs if c["out_tiktoken"] > o.budget)
        return row


MEMORY_KINDS = {"context", "search", "get", "brief", "source"}


def _quote(a: str) -> str:
    return f'"{a}"' if (not a or any(ch in a for ch in ' "\'')) else a


# --------------------------------------------------------------------------- run

def run_tool(tool, exe: Path, mem, tasks, game_src: Path, opts):
    tmp = Path(tempfile.mkdtemp(prefix="bdctx-"))
    try:
        game, home = tmp / "game", tmp / "home"
        home.mkdir()
        cli = Cli(exe, game.resolve(), isolated_env(home))
        ids = build_game(cli, game_src, mem)
        statuses = setup_status(cli, ids, mem)
        notes = {m["key"]: m for m in mem["memories"]}
        agent = Agent(tool, cli, ids, notes, opts)
        rows = [agent.run(t) for t in tasks]
        return rows, statuses
    finally:
        if opts.keep:
            print(f"kept {tmp}", file=sys.stderr)
        else:
            shutil.rmtree(tmp, ignore_errors=True)


def summarize(rows):
    pos = [r for r in rows if r["kind"] == "positive"]
    neg = [r for r in rows if r["kind"] == "negative"]
    solved = [r for r in pos if r["resolved"]]
    total_pos = sum(r["total_tokens"] for r in pos)
    recalls = [r["recall"] for r in pos if r["recall"] is not None]
    s = {
        "positive_tasks": len(pos), "resolved": len(solved),
        "unresolved_ids": [r["id"] for r in pos if not r["resolved"]],
        "tokens_all_positive": total_pos,
        "tokens_resolved_only": sum(r["total_tokens"] for r in solved),
        "tokens_per_resolved_task": round(total_pos / len(solved), 1) if solved else None,
        "in_tokens": sum(r["in_tokens"] for r in pos),
        "out_tokens": sum(r["out_tokens"] for r in pos),
        "calls": sum(r["n_calls"] for r in pos),
        "failed_calls": sum(r["failed_calls"] for r in pos),
        "local_fallback_tasks": sum(1 for r in pos if r["used_local_fallback"]),
        "mean_precision": round(sum(r["precision"] for r in pos) / len(pos), 3) if pos else None,
        "mean_recall": round(sum(recalls) / len(recalls), 3) if recalls else None,
        **({"brief_over_budget_cl100k": sum(r["brief_over_budget_cl100k"] for r in rows)} if _ENC else {}),
        "brief_over_budget": sum(r["brief_over_budget"] for r in rows),
        "negatives": {"n": len(neg), "passed": sum(1 for r in neg if r["resolved"]),
                      "forbidden_surfaced_ids": [r["id"] for r in neg if not r["resolved"]],
                      "memories_surfaced": sum(len(r["surfaced"]) for r in neg),
                      "tokens": sum(r["total_tokens"] for r in neg)},
        "facts_by_origin": {
            o: {"shown": sum(1 for r in pos for k, v in r["facts"].items()
                             if v and r["fact_origin"][k] == o),
                "required": sum(1 for r in pos for k in r["facts"] if r["fact_origin"][k] == o)}
            for o in ("memory", "status", "code")},
    }
    if _ENC:
        s["tiktoken_all_positive"] = sum(r["tiktoken_total"] for r in pos)
        s["tiktoken_resolved_only"] = sum(r["tiktoken_total"] for r in solved)
        s["tiktoken_per_resolved_task"] = (
            round(s["tiktoken_all_positive"] / len(solved), 1) if solved else None)
        s["negatives"]["tiktoken"] = sum(r["tiktoken_total"] for r in neg)
    return s


def fingerprint(rows):
    return [(r["id"], r["resolved"], r["total_tokens"], r.get("tiktoken_total"),
             r.get("surfaced"), r.get("missing"),
             [(c["kind"], c.get("exit"), ID_RE.sub("ID", c.get("command", "")))
              for c in r["calls"]]) for r in rows]


def print_report(meta, summaries, rows):
    print(f"fixture {meta['fixture_version']} sha256:{meta['fixture_sha256'][:12]}  "
          f"budget={meta['policy']['budget']}  tokens={ESTIMATOR} (estimate)"
          + ("  +tiktoken cl100k" if _ENC else ""))
    for label in ("baseline", "candidate"):
        m = meta[label]
        print(f"  {label}: {m['path']}  [{m['version']}]  sha256:{m['sha256'][:12]}  "
              f"setup status {m['setup_status']}")
    print()
    head = f"{'task':5}{'lang':>5} | {'baseline':>22} | {'candidate':>22}"
    print(head)
    print(f"{'':10} | {'ok  calls  tokens':>22} | {'ok  calls  tokens':>22}")
    by = {lab: {r['id']: r for r in rows[lab]} for lab in rows}
    for r in rows["baseline"]:
        cells = []
        for lab in ("baseline", "candidate"):
            x = by[lab][r["id"]]
            ok = "yes" if x["resolved"] else "NO "
            cells.append(f"{ok} {x['n_calls']:>5} {x['total_tokens']:>7}")
        print(f"{r['id']:5}{r['lang']:>5} | {cells[0]:>22} | {cells[1]:>22}")
    print()
    for label in ("baseline", "candidate"):
        s = summaries[label]
        print(f"{label.upper()}: resolved {s['resolved']}/{s['positive_tasks']}  "
              f"unresolved {s['unresolved_ids'] or '-'}")
        print(f"  tokens all positive {s['tokens_all_positive']}  "
              f"(in {s['in_tokens']}, out {s['out_tokens']})  "
              f"per resolved task {s['tokens_per_resolved_task']}"
              + (f"  tiktoken {s['tiktoken_all_positive']}" if _ENC else ""))
        print(f"  calls {s['calls']} (failed {s['failed_calls']})  local fallback in "
              f"{s['local_fallback_tasks']} tasks  precision {s['mean_precision']}  "
              f"recall {s['mean_recall']}")
        fo = s["facts_by_origin"]
        print("  facts shown " + "  ".join(f"{o} {v['shown']}/{v['required']}" for o, v in fo.items()))
        n = s["negatives"]
        print(f"  negatives passed {n['passed']}/{n['n']}  memories surfaced {n['memories_surfaced']}  "
              f"tokens {n['tokens']}  brief over budget {s['brief_over_budget']}")
    print("\nNo saving is claimed here: compare the raw numbers above, and only for tasks both resolved.")


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description="Braindead agent context-cost benchmark (stdlib only).")
    ap.add_argument("--baseline", type=Path, help="baseline executable (0.2.0)")
    ap.add_argument("--candidate", type=Path, help="candidate executable (0.4)")
    ap.add_argument("--validate-only", action="store_true",
                    help="check the fixture and exit without running any executable")
    ap.add_argument("--fixture", default="v1", help="fixture folder under fixtures/ (default v1)")
    ap.add_argument("--budget", type=int, default=900, help="brief --budget (default 900)")
    ap.add_argument("--json", dest="json_path", type=Path,
                    help="write the full JSON report to this file, or '-' for stdout")
    ap.add_argument("--limit", type=int, default=5, help="baseline context/search --limit (default 5)")
    ap.add_argument("--baseline-format", choices=("text", "json"), default="text",
                    help="output form of baseline context/search (default text)")
    ap.add_argument("--source-limit", type=int, default=12, help="candidate source --limit (default 12)")
    ap.add_argument("--read-lines", type=int, default=30, help="lines per local read (default 30)")
    ap.add_argument("--read-before", type=int, default=5, help="lines read before a grep hit (default 5)")
    ap.add_argument("--grep-lines", type=int, default=20, help="grep output cap (default 20)")
    ap.add_argument("--max-get", type=int, default=3, help="get calls after the first lookup")
    ap.add_argument("--max-get-retry", type=int, default=2, help="get calls after the retry")
    ap.add_argument("--max-source", type=int, default=3, help="candidate source calls")
    ap.add_argument("--max-reads", type=int, default=3, help="local reads")
    ap.add_argument("--call-overhead", type=int, default=0,
                    help="tokens added per call for tool-call framing (default 0)")
    ap.add_argument("--repeat", type=int, default=1, help="run each binary N times, compare results")
    ap.add_argument("--keep", action="store_true", help="keep temporary directories")
    ap.add_argument("--tiktoken", action="store_true",
                    help="also count with tiktoken cl100k_base if installed (may download it)")
    opts = ap.parse_args(argv)
    if opts.validate_only:
        try:
            mem, tasks, game_src, digest, version = load_fixture(opts.fixture)
        except (OSError, KeyError, ValueError, BenchError) as exc:
            print(f"benchmark error: {exc}", file=sys.stderr)
            return 2
        problems = validate_fixture(mem, tasks, game_src)
        for line in problems:
            print(line, file=sys.stderr)
        print(f"fixture {version} sha256:{digest} tasks={len(tasks)} "
              f"memories={len(mem['memories'])} problems={len(problems)}")
        return 2 if problems else 0
    if not opts.baseline or not opts.candidate:
        ap.error("--baseline and --candidate are required")
    if opts.tiktoken:
        problem = enable_tiktoken()
        if problem:
            print(f"tiktoken unavailable, using the byte estimate only ({problem})", file=sys.stderr)
    for p in (opts.baseline, opts.candidate):
        if not p.is_file():
            ap.error(f"not a file: {p}")
    if opts.budget < 1 or opts.repeat < 1:
        ap.error("--budget and --repeat must be positive")
    try:
        mem, tasks, game_src, digest, version = load_fixture(opts.fixture)
        problems = validate_fixture(mem, tasks, game_src)
        if problems:
            raise BenchError("fixture validation failed:\n  " + "\n  ".join(problems))
        policy = {k: getattr(opts, k) for k in (
            "budget", "limit", "baseline_format", "source_limit", "read_lines", "read_before",
            "grep_lines", "max_get", "max_get_retry", "max_source", "max_reads", "call_overhead",
            "repeat")}
        meta = {"fixture": opts.fixture, "fixture_version": version, "fixture_sha256": digest,
                "tasks": len(tasks), "memories": len(mem["memories"]), "estimator": ESTIMATOR,
                "estimate_note": "token counts are estimates, not tokenizer output",
                "tiktoken": "cl100k_base" if _ENC else None, "policy": policy,
                "python": sys.version.split()[0], "platform": platform.platform()}
        rows, summaries, determinism = {}, {}, {}
        for label, path in (("baseline", opts.baseline), ("candidate", opts.candidate)):
            path = path.resolve()
            runs = []
            for _ in range(opts.repeat):
                runs.append(run_tool(label, path, mem, tasks, game_src, opts))
            rows[label], statuses = runs[0]
            meta[label] = {"path": path.name, "sha256": file_sha256(path),
                           "version": executable_version(path), "setup_status": statuses}
            fps = [(fingerprint(r), status) for r, status in runs]
            determinism[label] = {"runs": opts.repeat,
                                  "identical": all(f == fps[0] for f in fps)}
            if opts.repeat > 1:
                determinism[label]["summaries"] = [summarize(r) for r, _ in runs]
            summaries[label] = summarize(rows[label])
        meta["determinism"] = determinism
    except BenchError as exc:
        print(f"benchmark error: {exc}", file=sys.stderr)
        return 2
    to_stdout = str(opts.json_path) == "-"
    with contextlib.redirect_stdout(sys.stderr if to_stdout else sys.stdout):
        print_report(meta, summaries, rows)
        if opts.repeat > 1:
            print(f"repeatability ({opts.repeat} runs): " + "  ".join(
                f"{label}={'identical' if result['identical'] else 'different'}"
                for label, result in determinism.items()))
    report = {"meta": meta, "summary": summaries, "tasks": rows}
    text = json.dumps(report, indent=2, ensure_ascii=False) + "\n"
    if to_stdout:
        sys.stdout.flush()
        sys.stdout.buffer.write(text.encode("utf-8"))
    elif opts.json_path:
        opts.json_path.write_text(text, encoding="utf-8")
        print(f"\nreport written to {opts.json_path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
