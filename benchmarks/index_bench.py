#!/usr/bin/env python3
"""Luau index benchmark for one Braindead CLI (Python standard library only).

Generates a deterministic synthetic Rojo game with --files indexable scripts
plus excluded decoys, then measures through `--root GAME --json`:

  cold     first `index` in a fresh BRAINDEAD_HOME
  warm     repeated `index` with nothing changed
  edit     `index` after changing exactly one script
  source   `source --path FILE`, the targeted read

Every phase records wall-clock times and the parsed/reused counts the CLI
reports, and checks quality conditions (counts, cache reuse, exact excerpt
text, rejected paths, no writes into the game). Any failed condition exits
with code 1, a failed or malformed CLI call with code 2.

    python benchmarks/index_bench.py --candidate ./target/release/braindead --files 500 --json index-report.json

Only run executables you trust; the temporary game and home isolate data,
not permissions.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

TIMEOUT_S = 120
SIDES = ("server", "client", "shared")
DECOYS = (
    "Packages/Dep{i}.luau",
    "src/node_modules/dep/Dep{i}.lua",
    "src/server/vendor/Dep{i}.luau",
    ".git/hooks/Dep{i}.lua",
)
REJECTED = (
    "../outside.luau",
    "src/../../outside.luau",
    "./src/server/Mod0.luau",
    "src\\server\\Mod0.luau",
    "/src/server/Mod0.luau",
    "Packages/Dep0.luau",
    "src/node_modules/dep/Dep0.lua",
    "src/SERVER/Mod0.luau",
    "src/server/Missing.luau",
    "default.project.json",
    "",
)
SECRET = "OutsideBenchSecret7731"


class BenchError(RuntimeError):
    """The CLI failed or answered with something that is not the expected JSON."""


class QualityError(AssertionError):
    """The CLI answered, but a quality condition does not hold."""


def check(condition: bool, message: str) -> None:
    if not condition:
        raise QualityError(message)


def isolated_env(home: Path) -> dict:
    """Minimal environment: nothing from the real user profile, no proxies."""
    env = {"BRAINDEAD_HOME": str(home / "braindead")}
    for name in ("PATH", "SystemRoot", "SYSTEMROOT", "ComSpec", "PATHEXT", "LANG", "LC_ALL"):
        if name in os.environ:
            env[name] = os.environ[name]
    for name in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_DATA_HOME",
                 "XDG_CONFIG_HOME", "TEMP", "TMP", "TMPDIR"):
        env[name] = str(home)
    return env


def invoke(exe: Path, root: Path, env: dict, args: list[str]):
    cmd = [str(exe), "--root", str(root), "--json", *args]
    started = time.perf_counter()
    try:
        proc = subprocess.run(cmd, env=env, cwd=str(root.parent), capture_output=True,
                              timeout=TIMEOUT_S, stdin=subprocess.DEVNULL)
    except subprocess.TimeoutExpired as exc:
        raise BenchError(f"timeout after {TIMEOUT_S}s: {args[:1]}") from exc
    ms = (time.perf_counter() - started) * 1000
    return proc, ms


def run_cli(exe: Path, root: Path, env: dict, args: list[str]):
    proc, ms = invoke(exe, root, env, args)
    out = proc.stdout.decode("utf-8", errors="replace").strip()
    err = proc.stderr.decode("utf-8", errors="replace").strip()
    if proc.returncode != 0:
        raise BenchError(f"{' '.join(args[:3])} exited {proc.returncode}: {err or out}")
    try:
        return json.loads(out), ms
    except json.JSONDecodeError as exc:
        raise BenchError(f"{args[0]}: stdout is not JSON: {out[:200]!r}") from exc


def file_sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def executable_version(exe: Path) -> str:
    try:
        proc = subprocess.run([str(exe), "--version"], capture_output=True, timeout=TIMEOUT_S,
                              stdin=subprocess.DEVNULL)
        return proc.stdout.decode("utf-8", errors="replace").strip() or "unknown"
    except (OSError, subprocess.TimeoutExpired):
        return "unknown"


def module_text(i: int, total: int, crlf: bool) -> str:
    side = SIDES[i % 3]
    dep = (i + 1) % total
    lines = [
        "--!strict",
        f"-- Mod{i} ({side})",
        'local ReplicatedStorage = game:GetService("ReplicatedStorage")',
        f"local Remote{i} = ReplicatedStorage:WaitForChild(\"Remote{i}\")",
        f"local Next = require(script.Parent.Parent.{SIDES[dep % 3]}.Mod{dep})",
        "",
        f"local Mod{i} = {{}}",
        "",
    ]
    for f in range(6):
        lines += [
            f"function Mod{i}.step{f}(value: number): number",
            f"\tlocal doubled = value * {f + 2}",
            f"\tif doubled > {100 + f} then",
            f"\t\tRemote{i}:FireServer(\"step{f}\", doubled)" if side == "client"
            else f"\t\tprint(\"Mod{i}.step{f}\", doubled)",
            "\tend",
            "\treturn doubled",
            "end",
            "",
        ]
    lines.append(f"return Mod{i}")
    return ("\r\n" if crlf else "\n").join(lines) + "\n"


def make_game(root: Path, files: int) -> list[str]:
    paths = []
    for i in range(files):
        rel = f"src/{SIDES[i % 3]}/Mod{i}.luau"
        target = root / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        # Every seventh file uses CRLF so normalization is part of the run.
        target.write_bytes(module_text(i, files, i % 7 == 0).encode("utf-8"))
        paths.append(rel)
    for pattern in DECOYS:
        for i in range(25):
            target = root / pattern.format(i=i)
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(f"-- decoy {i}\nreturn {{}}\n", encoding="utf-8")
    (root / "src/server/Notes.txt").write_text("require(script.Parent.Mod0)\n", encoding="utf-8")
    (root / "default.project.json").write_text('{"name":"bench","tree":{}}\n', encoding="utf-8")
    (root.parent / "outside.luau").write_text(f"-- {SECRET}\nreturn 1\n", encoding="utf-8")
    return paths


def snapshot(root: Path) -> dict:
    found = {}
    for path in sorted(root.rglob("*")):
        rel = path.relative_to(root).as_posix()
        if rel.split("/")[0] == ".braindead" or not path.is_file():
            continue
        found[rel] = file_sha256(path)
    return found


def stats_of(result: dict) -> dict:
    stats = result.get("stats")
    if not isinstance(stats, dict):
        raise BenchError("index response has no stats object")
    return stats


def summary(times: list[float]) -> dict:
    return {
        "runs": len(times),
        "median_ms": round(statistics.median(times), 2),
        "min_ms": round(min(times), 2),
        "max_ms": round(max(times), 2),
        "samples_ms": [round(t, 2) for t in times],
    }


def bench(exe: Path, files: int, repeat: int, keep: bool, max_source_ratio: float | None):
    work = Path(tempfile.mkdtemp(prefix="braindead-index-bench-"))
    phases: dict[str, dict] = {}
    try:
        root = work / "game"
        root.mkdir()
        home = work / "home"
        home.mkdir()
        env = isolated_env(home)
        paths = make_game(root, files)
        run_cli(exe, root, env, ["init"])
        before = snapshot(root)

        cold, ms = run_cli(exe, root, env, ["index"])
        s = stats_of(cold)
        check(s.get("files") == files, f"cold: files {s.get('files')} != {files}")
        check(s.get("parsed") == files, f"cold: parsed {s.get('parsed')} != {files}")
        check(s.get("reused") == 0, f"cold: reused {s.get('reused')} != 0")
        check(cold.get("warnings") == [], f"cold: warnings {cold.get('warnings')}")
        phases["cold"] = {**summary([ms]), "parsed": [s["parsed"]], "reused": [s["reused"]]}

        warm_t, warm_p, warm_r = [], [], []
        for _ in range(repeat):
            warm, ms = run_cli(exe, root, env, ["index"])
            s = stats_of(warm)
            check(s.get("parsed") == 0, f"warm: parsed {s.get('parsed')} != 0")
            check(s.get("reused") == files, f"warm: reused {s.get('reused')} != {files}")
            check(s.get("cache_written") is False, "warm: cache rewritten without a change")
            warm_t.append(ms)
            warm_p.append(s["parsed"])
            warm_r.append(s["reused"])
        phases["warm"] = {**summary(warm_t), "parsed": warm_p, "reused": warm_r}

        edit_t, edit_p, edit_r = [], [], []
        for n in range(repeat):
            rel = paths[(n * 37) % files]
            target = root / rel
            target.write_bytes(target.read_bytes() + f"-- edit {n}\n".encode("utf-8"))
            edited, ms = run_cli(exe, root, env, ["index"])
            s = stats_of(edited)
            check(s.get("parsed") == 1, f"edit {rel}: parsed {s.get('parsed')} != 1")
            check(s.get("reused") == files - 1, f"edit {rel}: reused {s.get('reused')}")
            check(s.get("files") == files, f"edit {rel}: files {s.get('files')}")
            edit_t.append(ms)
            edit_p.append(s["parsed"])
            edit_r.append(s["reused"])
        phases["edit"] = {**summary(edit_t), "parsed": edit_p, "reused": edit_r}

        source_t = []
        for n in range(repeat):
            rel = paths[(n * 53 + 11) % files]
            expected = (root / rel).read_bytes().decode("utf-8").replace("\r\n", "\n").split("\n")
            out, ms = run_cli(exe, root, env, ["source", "--path", rel, "--line", "3",
                                               "--limit", "4"])
            check(out.get("path") == rel, f"source {rel}: path {out.get('path')!r}")
            check(out.get("line") == 3 and out.get("end_line") == 6,
                  f"source {rel}: lines {out.get('line')}..{out.get('end_line')}")
            check(out.get("text") == "\n".join(expected[2:6]), f"source {rel}: wrong text")
            source_t.append(ms)
        # A targeted read must leave the cache valid: nothing to parse afterwards.
        after, _ = run_cli(exe, root, env, ["index"])
        s = stats_of(after)
        check(s.get("parsed") == 0 and s.get("reused") == files,
              f"after source: parsed {s.get('parsed')}, reused {s.get('reused')}")
        phases["source"] = {**summary(source_t), "parsed_after": s["parsed"]}

        reject_t = []
        for rel in REJECTED:
            proc, ms = invoke(exe, root, env, ["source", "--path", rel])
            output = proc.stdout.decode("utf-8", "replace") + proc.stderr.decode("utf-8", "replace")
            check(proc.returncode != 0, f"source accepted {rel!r}")
            check(SECRET not in output, f"source leaked outside content for {rel!r}")
            reject_t.append(ms)
        phases["rejected"] = {**summary(reject_t), "paths": len(REJECTED)}

        expected_after = dict(before)
        for n in range(repeat):
            rel = paths[(n * 37) % files]
            expected_after[rel] = file_sha256(root / rel)
        check(snapshot(root) == expected_after, "the CLI wrote into the game folder")

        ratio = phases["source"]["median_ms"] / max(phases["warm"]["median_ms"], 0.001)
        phases["source"]["vs_warm_index"] = round(ratio, 3)
        if max_source_ratio is not None:
            check(ratio <= max_source_ratio,
                  f"source median is {ratio:.2f}x warm index, limit {max_source_ratio}")
        return phases, str(work) if keep else None
    finally:
        if not keep:
            shutil.rmtree(work, ignore_errors=True)


def print_report(meta: dict, phases: dict) -> None:
    print(f"candidate {meta['version']}  sha256 {meta['sha256'][:16]}  files {meta['files']}")
    print(f"{'phase':<10}{'runs':>5}{'median ms':>12}{'min ms':>10}{'max ms':>10}  parsed")
    for name, p in phases.items():
        parsed = p.get("parsed", p.get("parsed_after", "-"))
        print(f"{name:<10}{p['runs']:>5}{p['median_ms']:>12.1f}{p['min_ms']:>10.1f}"
              f"{p['max_ms']:>10.1f}  {parsed}")
    if "vs_warm_index" in phases.get("source", {}):
        print(f"source / warm index median: {phases['source']['vs_warm_index']:.3f}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--candidate", required=True, type=Path, help="braindead executable")
    parser.add_argument("--files", type=int, default=500, help="indexable scripts (default 500)")
    parser.add_argument("--repeat", type=int, default=5, help="runs per timed phase (default 5)")
    parser.add_argument("--json", type=Path, help="write the report to this file")
    parser.add_argument("--max-source-ratio", type=float,
                        help="fail unless median source time <= RATIO x median warm index")
    parser.add_argument("--keep", action="store_true", help="keep the temporary directories")
    args = parser.parse_args()
    if not 1 <= args.files <= 20000:
        parser.error("--files must be 1..20000")
    if not 1 <= args.repeat <= 100:
        parser.error("--repeat must be 1..100")
    exe = args.candidate.resolve()
    if not exe.is_file():
        parser.error(f"--candidate is not a file: {exe}")
    meta = {
        "benchmark": "index_bench",
        "version": executable_version(exe),
        "sha256": file_sha256(exe),
        "files": args.files,
        "repeat": args.repeat,
        "platform": platform.platform(),
        "python": platform.python_version(),
    }
    try:
        phases, kept = bench(exe, args.files, args.repeat, args.keep, args.max_source_ratio)
    except BenchError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    except QualityError as exc:
        print(f"quality check failed: {exc}", file=sys.stderr)
        if args.json:
            args.json.write_text(json.dumps({**meta, "passed": False, "failure": str(exc)},
                                            indent=2) + "\n", encoding="utf-8")
        return 1
    print_report(meta, phases)
    if kept:
        print(f"kept {kept}")
    if args.json:
        args.json.write_text(json.dumps({**meta, "passed": True, "phases": phases}, indent=2)
                             + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
