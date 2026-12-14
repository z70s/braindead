"""Reduce full replay logs to a public record without timings, generated IDs or paths."""
import argparse
import json
from pathlib import Path
from statistics import median


def reduce_run(run):
    result = dict(run["summary"])
    if run["scope"] is not None:
        checked = run["scope"]
        result["scope"] = dict(probes=len(checked), own=sum(c["own"] for c in checked),
                               wrong_game=sum(c["wrong_game"] for c in checked))
        detail = list(run["diagnostic_get"].values())
        result["diagnostic_get"] = dict(n=len(detail), min=min(detail), median=median(detail),
                                        max=max(detail))
    result["misses"] = [t["id"] for t in run["tasks"] if not t["resolved"]]
    return result


def summarize(local, excerpts, library):
    for key in ["fixture", "sha256", "encoding"]:
        if local[key] != excerpts[key]:
            raise ValueError(f"{key} mismatch")
    if local["policy"]["max_source"] != 0 or excerpts["policy"] != dict(local["policy"], max_source=3):
        raise ValueError("Expected matched local and excerpt policies in that order")
    binaries = {k: v["binary"] for k, v in local["arms"].items()}
    if any(v["binary"] != binaries[k] for k, v in excerpts["arms"].items()):
        raise ValueError("Changed binaries")
    if library["sha256"] != binaries["candidate"]["sha256"] or library["encoding"] != local["encoding"]:
        raise ValueError("Catalog probes used a different binary or encoding")
    data = {k: local[k] for k in ["fixture", "sha256", "encoding"]}
    data["binaries"] = binaries
    for name, report in [("local", local), ("excerpts", excerpts)]:
        data[name] = dict(policy=report["policy"],
                          runs={k: [reduce_run(r) for r in v["runs"]] for k, v in report["arms"].items()})
    data["catalog"] = library["calls"]
    return data


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ["local", "excerpts", "library", "out"]:
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    record = summarize(*(json.loads(path.read_bytes()) for path in [args.local, args.excerpts, args.library]))
    args.out.write_bytes((json.dumps(record, indent=2) + "\n").encode())
