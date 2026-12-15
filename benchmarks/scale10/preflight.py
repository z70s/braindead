"""Only after a timing window is available. Tests use an independent temporary workspace."""
import itertools
import json
import tempfile
import time
from pathlib import Path
from world import ROOT, SLOTS, TASKS, SYMMETRIC, target
from mission import attempt, choices, search_cache, verify
from run import execute, logs, assisted, lock, LAUNCH
from contextlib import redirect_stdout
from io import StringIO


def main():
    before = time.perf_counter()
    if (ROOT / "preflight.json").exists(): raise SystemExit("Preflight already complete")
    setup = json.loads((ROOT / "setup.json").read_bytes())
    assert setup.get("protocol", "automatic") == ("symmetric" if SYMMETRIC else "automatic")
    meta = json.loads((ROOT / "world.json").read_bytes())
    assert setup["stats"]["files"] == meta["modules"] == 5000
    assert setup["stats"]["parsed"] == 5000
    assert setup["stats"]["skipped"] == 0
    cache_time = search_cache()
    print("Source lookup cache validated against 5k-file SHA-256.", cache_time, flush=True)
    tested = 0
    timings = {}
    with tempfile.TemporaryDirectory(dir=ROOT, prefix="qa-") as dirname:
        temp = Path(dirname)
        for job, t in TASKS.items():
            first, second = [target(job, i) for i in range(2)]
            good = []
            for n, path in enumerate([first, second]):
                key = next(key for key, expr in choices(path) if expr == t["changes"][n][1])
                good.append(key)
            winners = []
            for a, b in itertools.product(choices(first), choices(second)):
                record = {}
                passed = attempt(temp, job, [first, a[0], second, b[0]], record)
                if passed: winners.append((a[0], b[0]))
                tested += 1
            assert winners == [tuple(good)], winners
            print("Exactly one correct combination", job, flush=True)
        for slot in SLOTS[:2]:
            base = temp / slot
            base.mkdir()
            def call(cmd, *args):
                out = StringIO()
                with lock(base), redirect_stdout(out):
                    execute(base, slot, cmd, list(args), time.perf_counter_ns())
                return out.getvalue()
            assert "start A" in call("prompt")
            for job, t in TASKS.items():
                paths = [target(job, i) for i in range(2)]
                result = call("start", job)
                start = logs(base)[-1]
                assert t["question"] in result
                if SYMMETRIC:
                    assert result == job + "\n" + t["question"] + "\n"
                    assert "brief_s" not in start and not start["pairs"]
                    assert "ERROR" in call("read", paths[0])
                    assert "ERROR" in call("notes")
                    call("notes", t["zone"])
                    event = logs(base)[-1]
                    assert "error" not in event and "lookup_s" in event, event
                    assert ("brief_s" in event) == assisted(slot, job)
                    assert "ERROR" in call("brief")
                    assert "Read source" in call("patch", *paths)
                    # Check the protocol without requiring a successful search.
                    # Fixing a specific ranking or hit count would bias the sample.
                    arm = "brief" if assisted(slot, job) else "local"
                    timings.setdefault(job, {})[arm] = {
                        k: event.get(k) for k in (
                            "lookup_s", "brief_s", "brief_mode", "pairs", "partial",
                            "note_count", "file_count", "estimated_tokens"
                        )
                    }
                elif assisted(slot, job):
                    print(job, "automatic brief", start.get("brief_s"), start["pairs"], "partial", start.get("partial"), flush=True)
                    assert "brief_s" in start and start["pairs"] == [0, 1], start
                    timings[job] = {k: start.get(k) for k in ("brief_s", "brief_mode", "pairs", "partial", "note_count", "file_count", "error", "estimated_tokens")}
                    timings[job]["elapsed_s"] = (start["end_ns"] - start["start_ns"]) / 1e9
                    print("Timing", timings[job], flush=True)
                else:
                    assert "error" not in start
                    assert "brief_s" not in start
                    assert "ERROR" in call("brief")
                assert "ERROR" in call("read", "../outside")
                assert "ERROR" in call("patch", paths[0], "f()", paths[1], "print")
                assert paths[0] in call("grep", paths[0])
                if not SYMMETRIC:
                    assert all(rule in call("notes", t["zone"]) for rule in t["rules"])
                assert "Options:" in call("read", *paths)
                options = []
                for i, path in enumerate(paths):
                    options.append(next(key for key, expr in choices(path) if expr == t["changes"][i][1]))
                wrong = next(key for key, expr in choices(paths[0]) if key != options[0])
                assert "failed" in call("patch", paths[0], wrong, paths[1], options[1])
                assert job + " PASS" in call("patch", paths[0], options[0], paths[1], options[1])
                assert verify(base / logs(base)[-1]["work"])
    for slot in SLOTS:
        base = ROOT / "runs" / slot
        base.mkdir(exist_ok=True, parents=True)
        assert not logs(base)
    meta = dict(cache_s=cache_time, elapsed_s=time.perf_counter() - before, combinations_tested=tested, runner_pass=4)
    meta["explicit_lookup" if SYMMETRIC else "brief"] = timings
    (ROOT / "preflight.json").write_bytes((json.dumps(meta, indent=2) + "\n").encode())
    print(meta, flush=True)
    print(LAUNCH.format(root=ROOT, slot="ID"))


if __name__ == "__main__":
    assert __debug__
    main()
