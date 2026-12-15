"""Pin a trusted binary and time one isolated build of this fixture's index."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import time

from world import ROOT, GAME, HOME, EXE, SLOTS, REUSE, SYMMETRIC, digest, notes


def launch(binary, command, timeout):
    env = dict(os.environ, BRAINDEAD_HOME=str(HOME))
    start = time.perf_counter_ns()
    run = subprocess.run(
        [binary, *command], cwd=GAME, env=env, capture_output=True, timeout=timeout
    )
    if run.returncode:
        raise RuntimeError(run.stderr.decode("utf8", "replace")[:500])
    return run.stdout, start


def cli(*command, timeout=120):
    raw, start = launch(EXE, ["--root", GAME, "--json", *command], timeout)
    output = json.loads(raw)
    return output, round((time.perf_counter_ns() - start) / 1e9, 6)


def measure_notes():
    expected = notes()
    expected_file = "".join(
        f"{r['path']} | {r['title']} | {r['text']}\n" for r in expected
    ).encode()
    if (GAME / "notes.txt").read_bytes() != expected_file:
        raise ValueError("The plain text notes differ from the generator.")
    init_s = seed_s = None
    if not REUSE:
        _, init_s = cli("init")
        seed_s = 0.0
        for note in expected:
            _, seconds = cli(
                "save", "--scope", "project", "--kind", "rule",
                "--title", note["title"], "--text", note["text"], "--path", note["path"]
            )
            seed_s += seconds
    start = time.perf_counter()
    actual = []
    for offset in range(0, len(expected), 50):
        page, _ = cli(
            "list", "--scope", "project", "--limit", "50", "--offset", str(offset)
        )
        if page.get("warnings") or page["total"] != len(expected):
            raise ValueError("Project note count mismatch or unreadable notes.")
        for row in page["results"]:
            if row["source_status"] != "unchanged" or row["kind"] != "rule":
                raise ValueError("A linked rule is stale or unavailable.")
            actual.append({k: row[k] for k in ("path", "title", "text")})
    key = lambda item: (item["path"], item["title"], item["text"])
    if sorted(actual, key=key) != sorted(expected, key=key):
        raise ValueError("The two retrieval arms do not have the same rules.")
    return {
        "count": len(actual),
        "reused_project_notes": REUSE,
        "init_s": init_s,
        "seed_s": None if REUSE else round(seed_s, 6),
        "validation_s": round(time.perf_counter() - start, 6),
        "sha256": hashlib.sha256(expected_file).hexdigest(),
    }


def setup(candidate, expected_hash):
    report_path = ROOT / "setup.json"
    if EXE.exists() or report_path.exists() or any(HOME.iterdir()):
        raise RuntimeError("Use a fresh experiment directory and empty home.")
    if any((ROOT / "runs" / slot / "events.jsonl").exists() for slot in SLOTS):
        raise RuntimeError("Participant data already exists.")
    meta = json.loads((ROOT / "world.json").read_bytes())
    if not candidate.is_file() or hashlib.sha256(candidate.read_bytes()).hexdigest() != expected_hash.lower():
        raise ValueError("Supply the expected SHA-256 of a trusted candidate.")
    EXE.parent.mkdir(exist_ok=True)
    with candidate.open("rb") as src, EXE.open("xb") as dest:
        shutil.copyfileobj(src, dest)
    shutil.copymode(candidate, EXE)
    if hashlib.sha256(EXE.read_bytes()).hexdigest() != expected_hash.lower():
        raise ValueError("Candidate copy failed verification.")
    version = launch(EXE, ["--version"], 30)[0].decode().strip()
    if version != "braindead 1.0.0":
        raise RuntimeError(f"Unexpected version {version}")
    print("Verified", version, expected_hash.lower(), flush=True)
    start = time.perf_counter()
    fingerprint = digest()
    if fingerprint != meta["sha256"]:
        raise ValueError("Fixture source changed since generation.")
    data = {
        "protocol": "symmetric" if SYMMETRIC else "automatic",
        "reused_world": REUSE,
        "version": version,
        "exe_sha256": expected_hash.lower(),
        "fixture_sha256": fingerprint,
        "source_verification_s": round(time.perf_counter() - start, 6),
    }
    print("Verified fixture SHA-256", fingerprint, flush=True)
    data["notes"] = measure_notes()
    print("Both arms have identical rules", data["notes"], flush=True)
    if any(HOME.glob("index-*")):
        raise RuntimeError("A previous index would invalidate the cold build.")
    report, seconds = cli("index", timeout=600)
    stats = report["stats"]
    data["index_s"] = seconds
    data["stats"] = stats
    print("Cold index", seconds, stats, flush=True)
    if (
        stats["files"] != meta["modules"]
        or stats["parsed"] != meta["modules"]
        or stats["bytes"] != meta["bytes"]
        or stats["skipped"] != 0
        or stats["reused"] != 0
        or not stats["cache_written"]
        or report["files_with_diagnostics"] != 0
        or report["warnings"]
    ):
        raise RuntimeError("Incomplete or unverified index.")
    data["lune"] = subprocess.check_output(["lune", "--version"], text=True).strip()
    with report_path.open("x", encoding="utf-8", newline="\n") as f:
        json.dump(data, f, indent=2)
        f.write("\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--sha256", required=True)
    args = parser.parse_args()
    setup(args.candidate.resolve(), args.sha256)
