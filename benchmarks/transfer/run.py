#!/usr/bin/env python3
"""Check search and brief defaults on a frozen bilingual transfer set.

Each note is the sole expected hit for its German and English queries.
Read brief in display order, memories before playtest evidence. Negative
probes expect no notes. Count both affected probes and stray notes.
"""
import argparse
import json
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from search_bench import BenchError, file_sha256, isolated_env, run_cli


def evaluate(cli, data, command, field):
    def lookup(query):
        response = cli(command, "--query", query)
        ids = [row["id"] for row in response[field]]
        if command == "brief":
            ids.extend(row["id"] for row in response["tests"] if "id" in row)
        return ids

    ranks = {"de": [], "en": []}
    negatives = {"de": [], "en": []}
    for note in data["notes"]:
        for lang in ranks:
            ids = lookup(note[lang])
            ranks[lang].append(ids.index(note["id"]) + 1 if note["id"] in ids else None)
    for probe in data["negative_probes"]:
        negatives[probe["lang"]].append(len(lookup(probe["query"])))

    for lang in ("de", "en", "total"):
        hits = ranks[lang] if lang != "total" else ranks["de"] + ranks["en"]
        counts = negatives[lang] if lang != "total" else negatives["de"] + negatives["en"]
        print(f"{command:6} {lang:5}  top1={hits.count(1)}/{len(hits)}  "
              f"hit={sum(map(bool, hits))}/{len(hits)}  "
              f"negative probes with hits={sum(map(bool, counts))}/{len(counts)}  "
              f"stray notes={sum(counts)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--dataset", choices=("transfer-1", "blind-2"), default="transfer-1")
    args = parser.parse_args()
    exe = args.binary.resolve()
    if not exe.is_file():
        parser.error(f"not a file: {exe}")
    fixture = HERE / ("cases.json" if args.dataset == "transfer-1" else "blind-2.json")
    data = json.loads(fixture.read_text(encoding="utf-8"))
    if data["dataset_version"] != args.dataset:
        raise BenchError("Unexpected transfer dataset version")
    print(f"{data['dataset_version']}  SHA256  cases={file_sha256(fixture)}  binary={file_sha256(exe)}")
    with tempfile.TemporaryDirectory(prefix="bd-transfer-") as tmp:
        game, home = Path(tmp) / "game", Path(tmp) / "home"
        # Pin the project root even if the temporary folder is inside a checkout.
        (game / ".braindead").mkdir(parents=True)
        home.mkdir()
        env = isolated_env(home)

        def cli(*args):
            return run_cli(exe, game, env, list(args))[0]

        cli("init")
        for note in data["notes"]:
            saved = cli("save", "--title", note["title"], "--text", note["text"],
                        "--kind", note["kind"], "--scope", "project", "--tags", note["tags"])
            if saved["scope"] != "project":
                raise BenchError(f"wrong scope for {note['key']}")
            note["id"] = saved["id"]
        evaluate(cli, data, "search", "results")
        evaluate(cli, data, "brief", "memories")


if __name__ == "__main__":
    try:
        main()
    except (BenchError, OSError, KeyError) as error:
        sys.exit(f"transfer benchmark failed: {error}")
