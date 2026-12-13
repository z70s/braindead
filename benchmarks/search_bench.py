#!/usr/bin/env python3
"""Retrieval benchmark for the Braindead CLI (Python standard library only).

Runs the same frozen notes and held-out queries against two executables
through `--root GAME --json init|save|search`, each in its own temporary game
root and BRAINDEAD_HOME, then prints per-category metrics and an optional JSON
report. See benchmarks/README.md for scope and limitations.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
CATEGORIES = ["exact_api", "english_paraphrase", "german_natural", "negative"]
TIMEOUT_S = 60


class BenchError(RuntimeError):
    pass


def load_dataset(folder):
    notes_doc = json.loads((folder / "notes.json").read_text(encoding="utf-8"))
    queries_doc = json.loads((folder / "queries.json").read_text(encoding="utf-8"))
    notes, cases = notes_doc["notes"], queries_doc["cases"]
    if notes_doc["dataset_version"] != queries_doc["dataset_version"]:
        raise BenchError("dataset_version mismatch between notes.json and queries.json")
    keys = [n["key"] for n in notes]
    titles = [n["title"] for n in notes]
    if len(set(keys)) != len(keys) or len(set(titles)) != len(titles):
        raise BenchError("note keys and titles must be unique")
    ids = [c["id"] for c in cases]
    if len(set(ids)) != len(ids):
        raise BenchError("case ids must be unique")
    for c in cases:
        if c["category"] not in CATEGORIES:
            raise BenchError(f"{c['id']}: unknown category {c['category']}")
        if (c["category"] == "negative") != (not c["expected"]):
            raise BenchError(f"{c['id']}: only negatives may have an empty expected list")
        for k in c["expected"]:
            if k not in keys:
                raise BenchError(f"{c['id']}: unknown expected key {k}")
    canon = json.dumps({"notes": notes, "cases": cases}, sort_keys=True, ensure_ascii=False)
    digest = hashlib.sha256(canon.encode("utf-8")).hexdigest()
    return notes, cases, notes_doc["dataset_version"], digest


def file_sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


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


def run_cli(exe: Path, root: Path, env: dict, args: list[str]):
    cmd = [str(exe), "--root", str(root), "--json", *args]
    started = time.perf_counter()
    try:
        proc = subprocess.run(cmd, env=env, cwd=str(root.parent), capture_output=True,
                              timeout=TIMEOUT_S, stdin=subprocess.DEVNULL)
    except subprocess.TimeoutExpired as exc:
        raise BenchError(f"timeout after {TIMEOUT_S}s: {args[0]}") from exc
    ms = (time.perf_counter() - started) * 1000
    out = proc.stdout.decode("utf-8", errors="replace").strip()
    err = proc.stderr.decode("utf-8", errors="replace").strip()
    if proc.returncode != 0:
        raise BenchError(f"{exe.name} {' '.join(args[:3])} exited {proc.returncode}: {err or out}")
    try:
        return json.loads(out), ms
    except json.JSONDecodeError as exc:
        raise BenchError(f"{exe.name} {args[0]}: stdout is not JSON: {out[:200]!r}") from exc


def executable_version(exe: Path) -> str:
    try:
        proc = subprocess.run([str(exe), "--version"], capture_output=True, timeout=TIMEOUT_S,
                              stdin=subprocess.DEVNULL)
        return proc.stdout.decode("utf-8", errors="replace").strip()
    except (OSError, subprocess.TimeoutExpired):
        return "unknown"


def run_one(exe: Path, notes, cases, limit: int, keep: bool):
    tmp = Path(tempfile.mkdtemp(prefix="bdbench-"))
    try:
        game, home = tmp / "game", tmp / "home"
        game.mkdir()
        home.mkdir()
        env = isolated_env(home)
        run_cli(exe, game, env, ["init"])
        id_to_key, title_to_key = {}, {n["title"]: n["key"] for n in notes}
        for n in notes:
            saved, _ = run_cli(exe, game, env, [
                "save", "--kind", n["kind"], "--scope", "project", "--title", n["title"],
                "--text", n["text"], "--tags", n["tags"]])
            if saved.get("scope") != "project":
                raise BenchError(f"note {n['key']} saved with scope {saved.get('scope')!r}")
            id_to_key[saved["id"]] = n["key"]
        rows = []
        for c in cases:
            res, ms = run_cli(exe, game, env, [
                "search", "--query", c["query"], "--limit", str(limit), "--scope", "project"])
            ranked = []
            for r in res.get("results", []):
                key = id_to_key.get(r.get("id")) or title_to_key.get(r.get("title"))
                ranked.append(key or f"?unmapped:{r.get('id')}")
            rank = next((i + 1 for i, k in enumerate(ranked) if k in c["expected"]), None)
            rows.append({"id": c["id"], "category": c["category"], "query": c["query"],
                         "variant": c.get("variant"), "expected": c["expected"],
                         "ranked": ranked, "rank": rank, "returned": len(ranked),
                         "warnings": len(res.get("warnings", [])), "ms": round(ms, 1)})
        return rows
    finally:
        if keep:
            print(f"kept {tmp}", file=sys.stderr)
        else:
            shutil.rmtree(tmp, ignore_errors=True)


def summarize(rows):
    out = {}
    for cat in CATEGORIES:
        sub = [r for r in rows if r["category"] == cat]
        n = len(sub)
        if cat == "negative":
            fp = [r for r in sub if r["returned"] > 0]
            out[cat] = {"n": n, "false_positives": len(fp),
                        "false_positive_rate": len(fp) / n if n else None,
                        "mean_results_returned": sum(r["returned"] for r in sub) / n if n else None,
                        "false_positive_ids": [r["id"] for r in fp]}
        else:
            ranks = [r["rank"] for r in sub]
            out[cat] = {"n": n,
                        "top1": sum(1 for x in ranks if x == 1) / n,
                        "top3": sum(1 for x in ranks if x is not None and x <= 3) / n,
                        "mrr": sum(1 / x for x in ranks if x) / n,
                        "found_in_limit": sum(1 for x in ranks if x is not None) / n,
                        "mean_results_returned": sum(r["returned"] for r in sub) / n}
    return out


def fmt(v, pct=False):
    if v is None:
        return "-"
    return f"{v * 100:5.1f}%" if pct else f"{v:.3f}"


def print_report(meta, summaries):
    print(f"dataset v{meta['dataset_version']} sha256:{meta['dataset_sha256'][:12]}  "
          f"limit={meta['limit']}")
    for label in ("baseline", "candidate"):
        print(f"  {label}: {meta[label]['path']}  [{meta[label]['version']}]  "
              f"sha256:{meta[label]['sha256'][:12]}")
    print()
    head = f"{'category':20}{'n':>3}  {'top1':>7}{'top3':>9}{'MRR':>8}   {'neg FP':>8}"
    for label in ("baseline", "candidate"):
        print(label.upper())
        print(head)
        for cat in CATEGORIES:
            s = summaries[label][cat]
            if cat == "negative":
                print(f"{cat:20}{s['n']:>3}  {'-':>7}{'-':>9}{'-':>8}   "
                      f"{s['false_positives']}/{s['n']} ({fmt(s['false_positive_rate'], True).strip()})")
            else:
                print(f"{cat:20}{s['n']:>3}  {fmt(s['top1'], True):>7}{fmt(s['top3'], True):>9}"
                      f"{fmt(s['mrr']):>8}   {'-':>8}")
        print()
    print("CANDIDATE minus BASELINE (positive categories: top1/top3 in points, MRR absolute)")
    for cat in CATEGORIES[:3]:
        b, c = summaries["baseline"][cat], summaries["candidate"][cat]
        print(f"  {cat:20} top1 {100 * (c['top1'] - b['top1']):+6.1f}  "
              f"top3 {100 * (c['top3'] - b['top3']):+6.1f}  mrr {c['mrr'] - b['mrr']:+.3f}")
    b, c = summaries["baseline"]["negative"], summaries["candidate"]["negative"]
    print(f"  {'negative':20} false positives {c['false_positives'] - b['false_positives']:+d} "
          f"({b['false_positives']} -> {c['false_positives']} of {b['n']})")


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description="Braindead retrieval benchmark (stdlib only).")
    ap.add_argument("--baseline", required=True, type=Path, help="executable to compare against")
    ap.add_argument("--candidate", required=True, type=Path, help="executable under test")
    ap.add_argument("--dataset", choices=("data", "holdout"), default="data")
    ap.add_argument("--limit", type=int, default=10, help="search --limit (default 10)")
    ap.add_argument("--json", dest="json_path", type=Path, help="write full JSON report here")
    ap.add_argument("--keep", action="store_true", help="keep temporary directories")
    ap.add_argument("--verbose", action="store_true", help="print per-case misses and false positives")
    args = ap.parse_args(argv)
    for p in (args.baseline, args.candidate):
        if not p.is_file():
            ap.error(f"not a file: {p}")
    if args.limit < 3:
        ap.error("--limit must be at least 3 (top3 needs three slots)")
    try:
        notes, cases, version, digest = load_dataset(HERE / args.dataset)
        meta = {"dataset":args.dataset,"dataset_version": version, "dataset_sha256": digest, "limit": args.limit,
                "notes": len(notes), "cases": len(cases), "python": sys.version.split()[0],
                "platform": platform.platform()}
        rows, summaries = {}, {}
        for label, path in (("baseline", args.baseline), ("candidate", args.candidate)):
            path = path.resolve()
            meta[label] = {"path": path.name, "sha256": file_sha256(path),
                           "version": executable_version(path)}
            rows[label] = run_one(path, notes, cases, args.limit, args.keep)
            summaries[label] = summarize(rows[label])
    except BenchError as exc:
        print(f"benchmark error: {exc}", file=sys.stderr)
        return 2
    print_report(meta, summaries)
    if args.verbose:
        for label in ("baseline", "candidate"):
            print(f"\n{label} details (misses / not-first / false positives)")
            for r in rows[label]:
                bad = (r["returned"] > 0) if r["category"] == "negative" else r["rank"] != 1
                if bad:
                    print(f"  {r['id']} rank={r['rank']} returned={r['returned']} "
                          f"top3={r['ranked'][:3]} expected={r['expected']}")
    if args.json_path:
        report = {"meta": meta, "summary": summaries, "cases": rows}
        args.json_path.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n",
                                  encoding="utf-8")
        print(f"\nreport written to {args.json_path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
