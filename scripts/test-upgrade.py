#!/usr/bin/env python3
"""Verify an offline Parcel Shop upgrade from Braindead 0.3.0 through 0.6.0.

Supply a native executable or an extracted package directory for each release.
Pass --v07 to continue the same game through 0.7.0 (index schema 4),
--v08 after --v07 to continue through 0.8.0 (warm reuse of schema 4) and
--v09 after --v08 to continue through 0.9.0. The 0.9.0 index schema defaults
to the SCHEMA constant in src/intel/index.rs; override it with --v09-schema.
Runs in an isolated temporary directory using only the Python standard library.
"""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[1]
SAMPLE = ROOT / "examples" / "parcel-shop"
# 0.9.0 is filled in from the source tree or --v09-schema before the run.
SCHEMAS = {"0.3.0": 1, "0.4.0": 2, "0.5.0": 2, "0.6.0": 3, "0.7.0": 4, "0.8.0": 4, "0.9.0": None}
OPTIONAL = {"0.7.0", "0.8.0", "0.9.0"}
# Each later optional stage must upgrade a game the previous real release wrote.
REQUIRES = {"0.8.0": "0.7.0", "0.9.0": "0.8.0"}
TRACED = {"0.5.0", "0.6.0", "0.7.0", "0.8.0", "0.9.0"}
# Releases whose agent guide block may stay identical to the previous one.
GUIDE_MAY_STAY = {"0.9.0"}
INDEX_SOURCE = ROOT / "src" / "intel" / "index.rs"
PRICE = "src/server/Pricing.luau"
CLIENT = "src/client/ShopClient.client.luau"
START = b"<!-- braindead:memory -->"
END = b"<!-- /braindead:memory -->"
HEADER = "# Team · Österreich\r\nKeep our own rules.\r\n".encode()
FOOTER = b"\r\n## Local review checklist\r\n- Verify the source.\r\n"


def flag(version):
    return "--v" + version.replace(".", "")[:2]


def source_schema(path=INDEX_SOURCE):
    """Return the Luau index schema declared by the candidate source tree."""
    found = re.findall(r"^const SCHEMA: u32 = (\d+);", path.read_text(encoding="utf-8"), re.M)
    if len(found) != 1:
        raise ValueError(f"Expected one index SCHEMA constant in {path}")
    return int(found[0])


def releases(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    for version in SCHEMAS:
        note = (
            f" (optional; requires {flag(REQUIRES[version])})"
            if version in REQUIRES
            else " (optional)"
            if version in OPTIONAL
            else ""
        )
        parser.add_argument(
            flag(version),
            dest=version, type=Path, metavar="PATH", required=version not in OPTIONAL,
            help=f"Braindead {version} binary or extracted directory{note}",
        )
    parser.add_argument(
        "--v09-schema", type=int, metavar="N",
        help="Expected 0.9.0 index schema (default: SCHEMA in src/intel/index.rs)",
    )
    args = parser.parse_args(argv)
    paths = {v: getattr(args, v) for v in SCHEMAS if getattr(args, v) is not None}
    for version, previous in REQUIRES.items():
        if version in paths and previous not in paths:
            parser.error(
                f"{flag(version)} requires {flag(previous)} so {version} upgrades "
                f"from a real {previous} game"
            )
    if args.v09_schema is not None and "0.9.0" not in paths:
        parser.error("--v09-schema requires --v09")
    if "0.9.0" in paths:
        try:
            schema = args.v09_schema if args.v09_schema is not None else source_schema()
        except (OSError, ValueError) as error:
            parser.error(f"{error}; pass --v09-schema")
        if schema < SCHEMAS["0.8.0"]:
            parser.error(f"0.9.0 schema {schema} is older than the 0.8.0 schema")
        SCHEMAS["0.9.0"] = schema
    for version, path in paths.items():
        if path.is_dir():
            path = path / ("braindead.exe" if os.name == "nt" else "braindead")
        if not path.is_file() or not os.access(path, os.X_OK):
            parser.error(f"Cannot execute {version} binary at {path}")
        paths[version] = path.resolve()
    return paths


def block(data):
    assert data.count(START) == data.count(END) == 1, "Missing or duplicated agent block"
    return data[data.index(START):data.index(END) + len(END)].replace(b"\r\n", b"\n")


class Upgrade:
    def __init__(self, work):
        self.work = work
        self.game = work / "Parcel Shop"
        self.other = work / "Other game"
        self.home = work / "local"
        # Use the actual scripts, without seeding the 0.6 example note or test manifest.
        for folder in ("src", "tests"):
            shutil.copytree(SAMPLE / folder, self.game / folder)
        shutil.copyfile(SAMPLE / "default.project.json", self.game / "default.project.json")
        self.other.mkdir()
        (self.other / "default.project.json").write_text("{}", encoding="utf-8")
        self.scripts = len(list(self.game.rglob("*.luau")))
        assert self.scripts >= 8
        self.agents = self.game / "AGENTS.md"
        self.claude = self.game / "CLAUDE.md"
        for path in (self.agents, self.claude):
            path.write_bytes(HEADER)
        self.ids = {}
        self.original = {}
        self.cache = None
        self.cache_snapshot = None
        self.schema = None
        self.trace = None

    def invoke(self, *args, root=None, home=None, data=b""):
        root = root or self.game
        env = dict(os.environ, BRAINDEAD_HOME=str(home or self.home),
                   RENIUM_PLUGIN_HOME=str(self.work / "rbx"))
        process = subprocess.run(
            [self.binary, *args], env=env, cwd=root, input=data,
            capture_output=True, timeout=30,
        )
        if process.returncode:
            reason = process.stderr.decode(errors="replace")[:600]
            raise RuntimeError(f"{self.version} {args} failed: {reason}")
        return process.stdout

    def cli(self, *args, **kwargs):
        return json.loads(self.invoke("--json", *args, **kwargs))

    def guides(self):
        previous = None if self.version == "0.3.0" else block(self.claude.read_bytes())
        self.cli("init", "--agents")
        fresh = self.work / f"fresh-{self.version}"
        fresh.mkdir()
        (fresh / "default.project.json").write_text("{}", encoding="utf-8")
        self.cli("init", "--agents", root=fresh)
        template = block((fresh / "CLAUDE.md").read_bytes())
        if self.version == "0.3.0":
            # One edited block and one automatically managed block per game.
            self.custom = self.agents.read_bytes().replace(
                END, "Manuelle Regel · behalten!\r\n".encode() + END
            ) + FOOTER
            self.agents.write_bytes(self.custom)
            self.claude.write_bytes(self.claude.read_bytes() + FOOTER)
        managed = self.claude.read_bytes()
        assert self.agents.read_bytes() == self.custom, "Hand-edited block changed"
        assert managed.startswith(HEADER) and managed.endswith(FOOTER)
        assert block(managed) == template, "Managed block did not upgrade"
        if previous is not None and self.version not in GUIDE_MAY_STAY:
            assert block(managed) != previous, f"{self.version} did not migrate guide block"
        self.guide = "unchanged guide" if block(managed) == previous else "guides"
        self.cli("init", "--agents")
        assert self.agents.read_bytes() == self.custom and self.claude.read_bytes() == managed

    def memory_files(self):
        return {
            path: path.read_bytes()
            for base in (self.game / ".braindead", self.home)
            for path in base.rglob("*.json") if path.stem in self.original
        }

    def seed(self):
        for scope in ("project", "private", "global"):
            pair = []
            for i, path in enumerate((PRICE, CLIENT)):
                link = [] if scope == "global" else ["--path", path]
                note = self.cli(
                    "save", "--scope", scope, "--kind", "fix",
                    "--title", f"Parcel {scope} {i}", "--text", f"Münzen 📦 {scope} {i}", *link,
                )
                assert note["scope"] == scope
                pair.append(note["id"])
            self.ids[scope] = pair
            self.cli("link", "--id", pair[0], "--other", pair[1])
            for vote in ("helpful", "helpful", "unhelpful"):
                self.cli("feedback", "--id", pair[0], "--vote", vote)
            for key in pair:
                self.original[key] = self.cli("get", "--id", key)
            first = self.original[pair[0]]
            assert (first["helpful"], first["unhelpful"], first["links"]) == (2, 1, pair[1:])
        self.stored = self.memory_files()
        assert len(self.stored) == len(self.original) == 6

    def index(self, parsed, state="loaded"):
        result = self.cli("index")
        assert not result.get("warnings") and not result["files_with_diagnostics"], result
        stats = result["stats"]
        assert stats["schema"] == SCHEMAS[self.version], stats
        assert stats["files"] == self.scripts and stats["parsed"] == parsed, stats
        assert stats["reused"] == self.scripts - parsed, stats
        assert stats.get("removed", 0) == 0 and stats.get("skipped", 0) == 0, stats
        assert stats["cache_written"] == bool(parsed), stats
        # The 0.3 CLI has no cache-state label.
        if self.version != "0.3.0":
            assert stats["cache"] == state, stats

    def incremental_index(self):
        schema = SCHEMAS[self.version]
        changed = schema != self.schema
        if not changed:
            assert self.cache is not None and self.cache_snapshot is not None
        self.index(self.scripts if changed else 0, "upgraded" if changed else "loaded")
        self.cache_action = "cache rebuilt" if changed else "cache reused"
        caches = list(self.home.rglob("*.cache"))
        assert len(caches) == 1 and not list(self.game.rglob("*.cache")), caches
        self.cache = self.cache or caches[0]
        assert caches[0] == self.cache, "Unexpected cache path change"
        if not changed:
            after = (self.cache.read_bytes(), self.cache.stat().st_mtime_ns)
            assert after == self.cache_snapshot, "Unchanged-schema upgrade rewrote the cache"
        with self.cache.open("rb") as stream:
            assert stream.readline().split()[:2] == [b"braindead-luau", str(schema).encode()]
        self.schema = schema
        self.index(0)
        price = self.game / PRICE
        original = price.read_bytes()
        price.write_bytes(original + b"\n-- changed during upgrade check\n")
        self.index(1)
        for scope in ("project", "private"):
            linked = self.cli("get", "--id", self.ids[scope][0])
            assert linked["source_status"] == "changed", linked
        price.write_bytes(original)
        self.index(1)
        self.index(0)

    def warm_start(self):
        # A new process must reuse the cache without rewriting it.
        before = (self.cache.read_bytes(), self.cache.stat().st_mtime_ns)
        self.index(0)
        after = (self.cache.read_bytes(), self.cache.stat().st_mtime_ns)
        assert after == before, "Warm start rewrote the cache"
        self.cache_snapshot = after

    def memories(self, peer):
        assert {n["id"] for n in self.cli("list")["results"]} == set(self.original)
        for scope, keys in self.ids.items():
            for key in keys:
                actual = self.cli("get", "--id", key)
                assert actual == self.original[key], (self.version, key, actual)
                assert actual["source_status"] == ("unlinked" if scope == "global" else "unchanged")
        self.cli("init", root=self.other)
        cross_game = self.cli("list", root=self.other)["results"]
        assert {n["id"] for n in cross_game} == set(self.ids["global"])
        shutil.copytree(self.game, peer["root"], ignore=shutil.ignore_patterns("*.lock"))
        shared = self.cli("list", **peer)["results"]
        assert {n["id"] for n in shared} == set(self.ids["project"])
        key = self.ids["project"][0]
        assert self.cli("get", "--id", key, **peer) == self.original[key]

    def private_trace(self, peer):
        if self.trace is None:
            self.cli("trace", data=(SAMPLE / "parcel-trace.json").read_bytes())
        view = self.cli("timeline", "--limit", "50")
        assert view["total"] == len(view["events"]) == 15 and len(view["runs"]) == 1, view
        traces = list(self.home.rglob("runtime-v1.json"))
        assert len(traces) == 1 and not list(self.game.rglob("runtime-v1.json"))
        # Graph matches are derived from the current index and may evolve.
        fields = ("run", "seq", "ms", "side", "kind", "name")
        events = [tuple(event[k] for k in fields) for event in view["events"]]
        snapshot = (traces[0], traces[0].read_bytes(), events)
        if self.trace is not None:
            assert snapshot == self.trace, "Stored trace changed across upgrade"
        self.trace = snapshot
        assert self.cli("timeline", **peer)["total"] == 0
        assert self.cli("timeline", root=self.other)["total"] == 0

    def stage(self, version, binary):
        self.version, self.binary = version, binary
        actual = self.invoke("--version").decode().strip()
        assert actual == f"braindead {version}", f"Expected {version}, got {actual}"
        self.guides()
        if version == "0.3.0":
            self.seed()
        self.incremental_index()
        self.warm_start()
        peer = {"root": self.work / f"team-{version}", "home": self.work / f"peer-{version}"}
        self.memories(peer)
        if version in TRACED:
            self.private_trace(peer)
        assert self.stored == self.memory_files(), "A memory file was rewritten"
        print(
            f"PASS {version}: six memories, IDs, bytes, votes, links, source states, "
            f"{self.guide}, scope isolation, incremental index and warm start "
            f"(schema {self.schema}, {self.cache_action})"
            + (", 15 private events" if self.trace else ""),
            flush=True,
        )


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O so validation is enabled")
    builds = releases()
    with tempfile.TemporaryDirectory(prefix="braindead-upgrade-") as tmp:
        upgrade = Upgrade(Path(tmp).resolve())
        for version, binary in builds.items():
            upgrade.stage(version, binary)
