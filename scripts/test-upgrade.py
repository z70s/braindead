#!/usr/bin/env python3
"""Verify an offline Parcel Shop upgrade from Braindead 0.3.0 onwards.

Supply a native executable or an extracted package directory for each release.
0.3.0 through 0.6.0 are required. Each optional later stage continues the same
game and needs the previous one: --v07 (index schema 4), --v08 (warm reuse of
schema 4), --v09 (still schema 4), --v10 (schema 5) and --v11 for 1.1.0.
The 1.1.0 index schema defaults to the SCHEMA constant in src/intel/index.rs
of this checkout. Override it with --v11-schema.

From 0.9.0 on, a separate synthetic library game also keeps original files,
styles and an Obsidian import. 0.9.0 writes them and every later stage must
read, restore and reimport them without changing the stored originals or
exposing private records to other games.
Runs in an isolated temporary directory using only the Python standard library.
"""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import tempfile
import zlib


ROOT = Path(__file__).resolve().parents[1]
SAMPLE = ROOT / "examples" / "parcel-shop"
# The final stage uses the source tree or --v11-schema.
SCHEMAS = {
    "0.3.0": 1, "0.4.0": 2, "0.5.0": 2, "0.6.0": 3, "0.7.0": 4, "0.8.0": 4,
    "0.9.0": 4, "1.0.0": 5, "1.1.0": None,
}
VERSIONS = tuple(SCHEMAS)
CANDIDATE = VERSIONS[-1]
OPTIONAL = VERSIONS[VERSIONS.index("0.7.0"):]
# Each later optional stage must upgrade a game the previous real release wrote.
REQUIRES = dict(zip(OPTIONAL[1:], OPTIONAL))
TRACED = VERSIONS[VERSIONS.index("0.5.0"):]
# Releases whose agent guide block may stay identical to the previous one.
GUIDE_MAY_STAY = {"0.9.0", "1.0.0"}
# Releases with the asset library, styles and Obsidian import. The first seeds them.
LIBRARY = VERSIONS[VERSIONS.index("0.9.0"):]
INDEX_SOURCE = ROOT / "src" / "intel" / "index.rs"
PRICE = "src/server/Pricing.luau"
CLIENT = "src/client/ShopClient.client.luau"
START = b"<!-- braindead:memory -->"
END = b"<!-- /braindead:memory -->"
HEADER = "# Team · Österreich\r\nKeep our own rules.\r\n".encode()
FOOTER = b"\r\n## Local review checklist\r\n- Verify the source.\r\n"
# Fields that a later release must report unchanged for 0.9.0 library records.
ASSET_FIELDS = ("id", "name", "kind", "scope", "style", "area", "component", "active", "versions")
VERSION_FIELDS = ("version", "file_name", "format", "sha256", "size", "visual")
HISTORY_FIELDS = ("version", "active", "file_name", "format", "sha256", "size")
STYLE_FIELDS = ("id", "name", "kind", "scope", "area", "component", "active", "revision", "rules")


def flag(version):
    return "--v" + version.replace(".", "")[:2]


def source_schema(path=INDEX_SOURCE):
    """Return the Luau index schema declared by the candidate source tree."""
    found = re.findall(r"^const SCHEMA: u32 = (\d+);", path.read_text(encoding="utf-8"), re.M)
    if len(found) != 1:
        raise ValueError(f"Expected one index SCHEMA constant in {path}")
    return int(found[0])


def png(rgb, size=6):
    """Return a small opaque PNG whose pixels mix the color with a darker stripe."""
    dark = bytes(c // 2 for c in rgb)
    rows = b"".join(
        b"\x00" + b"".join((dark if x == y else bytes(rgb)) + b"\xff" for x in range(size))
        for y in range(size)
    )

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(
            ">I", zlib.crc32(kind + data) & 0xFFFFFFFF
        )

    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def pick(record, fields):
    return {key: record[key] for key in fields if key in record}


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
    # Published schemas are fixed. Continue accepting their historical flags.
    schema_options = VERSIONS[VERSIONS.index("0.9.0"):]
    for version in schema_options:
        parser.add_argument(
            f"{flag(version)}-schema", dest=f"schema_{version}", type=int,
            choices=None if version == CANDIDATE else [SCHEMAS[version]],
            help=(f"Expected {version} index schema (default: SCHEMA in src/intel/index.rs)"
                  if version == CANDIDATE else f"Compatibility flag for the published {version} schema"),
        )
    args = parser.parse_args(argv)
    paths = {v: getattr(args, v) for v in SCHEMAS if getattr(args, v) is not None}
    for version, previous in REQUIRES.items():
        if version in paths and previous not in paths:
            parser.error(
                f"{flag(version)} requires {flag(previous)} so {version} upgrades "
                f"from a real {previous} game"
            )
    for version in schema_options:
        if getattr(args, f"schema_{version}") is not None and version not in paths:
            parser.error(f"{flag(version)}-schema requires {flag(version)}")
    schemas = dict(SCHEMAS)
    if CANDIDATE in paths:
        try:
            override = getattr(args, f"schema_{CANDIDATE}")
            schema = override if override is not None else source_schema()
        except (OSError, ValueError) as error:
            parser.error(f"{error}. Pass {flag(CANDIDATE)}-schema")
        previous = REQUIRES[CANDIDATE]
        if schema < SCHEMAS[previous]:
            parser.error(f"{CANDIDATE} schema {schema} is older than the {previous} schema")
        schemas[CANDIDATE] = schema
    for version, path in paths.items():
        if path.is_dir():
            path = path / ("braindead.exe" if os.name == "nt" else "braindead")
        if not path.is_file() or not os.access(path, os.X_OK):
            parser.error(f"Cannot execute {version} binary at {path}")
        paths[version] = path.resolve()
    return paths, schemas


def block(data):
    assert data.count(START) == data.count(END) == 1, "Missing or duplicated agent block"
    return data[data.index(START):data.index(END) + len(END)].replace(b"\r\n", b"\n")


class Upgrade:
    def __init__(self, work, schemas=SCHEMAS):
        self.work = work
        self.schemas = schemas
        self.game = work / "Parcel Shop"
        self.other = work / "Other game"
        self.library = work / "Freight Library"
        self.vault = work / "Synthetic vault"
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
        self.lib = None

    def invoke(self, *args, root=None, home=None, data=b""):
        root = root or self.game
        env = dict(os.environ, BRAINDEAD_HOME=str(home or self.home),
                   RENIUM_PLUGIN_HOME=str(self.work / "rbx"),
                   CODEX_HOME=str(self.work / "codex"), CLAUDE_CONFIG_DIR=str(self.work / "claude"))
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

    def hidden(self, *args, **kwargs):
        """Assert that a lookup is refused as unknown rather than revealing a record."""
        try:
            self.invoke("--json", *args, **kwargs)
        except RuntimeError as error:
            assert "not found" in str(error).lower(), error
        else:
            raise AssertionError(f"{self.version} exposed {args}")

    def tool(self, tool, action, *args, root=None, home=None, data=None):
        extra = ["--data", json.dumps(data)] if data is not None else []
        return self.cli(tool, "--action", action, *args, *extra,
                        root=root or self.library, home=home)

    def guides(self):
        previous = None if self.version == "0.3.0" else block(self.claude.read_bytes())
        if self.version == CANDIDATE:
            # First encounter with the new binary: preview and migrate a real
            # installation with a customized AGENTS block and a stock CLAUDE block.
            setup = ("--root", str(self.game), "setup", "--host", "claude")
            ignore = self.game / ".braindead" / ".gitignore"
            settings = self.game / ".claude" / "settings.local.json"
            preview = self.cli(*setup, "--agents")
            assert preview["guides"] == {"AGENTS.md": "customized", "CLAUDE.md": "update"}, preview
            assert not preview["changed"] and preview["would_change"] and not settings.exists()
            assert block(self.claude.read_bytes()) == previous and ignore.read_bytes() == b".lock\n.tmp*\n"
            applied = self.cli(*setup, "--apply", "--agents")
            assert applied["changed"] and applied["installed"] and applied["managed"], applied
            assert ignore.read_bytes() == b".lock\n.tmp*\n/reports/\n"
            repeated = self.cli(*setup, "--apply", "--agents")
            assert not repeated["changed"] and repeated["guides"]["CLAUDE.md"] == "current", repeated
            assert self.cli(*setup, "--remove")["status"] == "absent"
            assert not settings.exists() and ignore.read_bytes().endswith(b"/reports/\n")
        else:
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
        assert stats["schema"] == self.schemas[self.version], stats
        assert stats["files"] == self.scripts and stats["parsed"] == parsed, stats
        assert stats["reused"] == self.scripts - parsed, stats
        assert stats.get("removed", 0) == 0 and stats.get("skipped", 0) == 0, stats
        assert stats["cache_written"] == bool(parsed), stats
        # The 0.3 CLI has no cache-state label.
        if self.version != "0.3.0":
            assert stats["cache"] == state, stats

    def incremental_index(self):
        schema = self.schemas[self.version]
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

    # ---- 0.9.0 library: originals, styles and Obsidian import ----

    def library_files(self):
        """Stored originals and library records, keyed by path relative to the home."""
        base = self.home / "library"
        return {
            path.relative_to(self.home).as_posix(): path.read_bytes()
            for path in base.rglob("*") if path.is_file() and path.name != ".lock"
        }

    def ledger_files(self):
        return {
            path.relative_to(self.home).as_posix(): path.read_bytes()
            for folder in self.home.glob("obsidian-*")
            for path in folder.rglob("*") if path.is_file() and path.name != ".lock"
        }

    def obsidian(self, action, expect):
        report = self.tool("obsidian", action, "--path", str(self.vault),
                           data={"folder": "Shop"})
        assert report["scope"] == "private" and not report["issues"], report
        summary = report["summary"]
        assert summary["conflicts"] == summary["issues"] == 0, report
        assert (summary["notes"], summary["attachments"]) == (2, 1), report
        for status, count in expect.items():
            assert summary[status] == count, (status, report)
        rows = {row["path"]: row for row in report["items"]}
        assert set(rows) == {"Shop/Cart.md", "Shop/Pricing.md", "Shop/tile.png"}, report
        return rows

    def library_seed(self):
        """Let the first library release write originals, styles and an import."""
        self.library.mkdir()
        (self.library / "default.project.json").write_text("{}", encoding="utf-8")
        self.cli("init", root=self.library)
        lib = {"pngs": {1: png((0, 170, 187)), 2: png((17, 204, 170))},
               "private_png": png((200, 40, 90)), "tile": png((255, 136, 0))}
        lib["style"] = self.tool("style", "save", "--scope", "project", "--area", "inventory",
                                 "--component", "buttons", data={
            "name": "Lagoon", "tags": ["freight"], "rules": {
                "colors": {"accent": "#00aabb"}, "layout": {"inset": 8},
                "typography": {"font": "Gotham"}, "interactions": {"hover": "brighten"},
                "variants": {"disabled": {"colors": {"accent": "#445566"}}},
            },
        })["id"]
        lib["secret"] = self.tool("style", "save", "--component", "panels", data={
            "name": "Quiet Foundry", "rules": {"layout": {"border": 2}},
        })
        assert lib["secret"]["scope"] == "private", lib["secret"]
        lib["secret"] = lib["secret"]["id"]
        source = self.library / "ticket.png"
        source.write_bytes(lib["pngs"][1])
        first = self.tool("asset", "import", "--scope", "project", "--path", source.name,
                          "--area", "inventory", "--component", "buttons",
                          data={"kind": "icon", "name": "Freight ticket", "tags": ["freight"]})
        assert first["style"] == lib["style"] and first["version"] == 1, first
        lib["asset"] = first["id"]
        source.write_bytes(lib["pngs"][2])
        second = self.tool("asset", "import", "--id", lib["asset"], "--path", source.name)
        assert second["version"] == 2, second
        self.tool("asset", "activate", "--id", lib["asset"], data={"version": 1})
        self.tool("style", "save", "--id", lib["style"], data={"assets": [lib["asset"]]})
        secret = self.library / "secret.png"
        secret.write_bytes(lib["private_png"])
        private = self.tool("asset", "import", "--path", secret.name,
                            data={"kind": "icon", "name": "Freight ticket draft"})
        assert private["scope"] == "private", private
        lib["private"] = private["id"]
        # Originals must survive the removal of their project files.
        source.unlink()
        secret.unlink()
        for kind in ("asset", "style"):
            self.tool(kind, "grant", "--id", lib[kind], data={"project": str(self.game)})
        shop = self.vault / "Shop"
        shop.mkdir(parents=True)
        (shop / "Cart.md").write_text(
            "---\ntags: [checkout]\n---\nSee [[Pricing]] and ![[tile.png]].\n", encoding="utf-8"
        )
        (shop / "Pricing.md").write_text("Freight ticket discount #receipt\n", encoding="utf-8")
        (shop / "tile.png").write_bytes(lib["tile"])
        rows = self.obsidian("import", {"created": 3})
        lib["notes"] = {path: rows[path]["id"] for path in ("Shop/Cart.md", "Shop/Pricing.md")}
        lib["tile_asset"] = (rows["Shop/tile.png"]["id"], rows["Shop/tile.png"]["version"])
        self.obsidian("import", {"unchanged": 3})
        lib["records"] = {
            key: self.tool("asset", "get", "--id", lib[key]) for key in ("asset", "private")
        }
        lib["history"] = self.tool("asset", "history", "--id", lib["asset"])["items"]
        lib["styles"] = {key: self.tool("style", "get", "--id", lib[key])
                         for key in ("style", "secret")}
        lib["note_records"] = {key: self.cli("get", "--id", key, root=self.library)
                               for key in lib["notes"].values()}
        self.lib = lib
        lib["files"] = self.library_files()
        lib["ledger"] = self.ledger_files()

    def restore(self, root, key, version, expected):
        target = f"restored-{self.version}-{key}-v{version}.png"
        result = self.tool("asset", "restore", "--id", key, "--path", target, root=root,
                           data={"version": version})
        assert result["verified"] and result["version"] == version, result
        path = root / target
        assert path.read_bytes() == expected, f"{key} v{version} restored other bytes"
        path.unlink()

    def library_reads(self):
        lib = self.lib
        for key, before in lib["records"].items():
            after = self.tool("asset", "get", "--id", lib[key])
            assert pick(after, ASSET_FIELDS) == pick(before, ASSET_FIELDS), (key, after)
            assert (pick(after["version"], VERSION_FIELDS)
                    == pick(before["version"], VERSION_FIELDS)), (key, after)
        history = self.tool("asset", "history", "--id", lib["asset"])["items"]
        assert ([pick(v, HISTORY_FIELDS) for v in history]
                == [pick(v, HISTORY_FIELDS) for v in lib["history"]]), history
        for key, before in lib["styles"].items():
            after = self.tool("style", "get", "--id", lib[key])
            assert pick(after, STYLE_FIELDS) == pick(before, STYLE_FIELDS), (key, after)
        disabled = self.tool("style", "get", "--id", lib["style"], "--query", "variants.disabled")
        assert json.dumps(disabled).count("#445566") == 1, disabled
        for root in (self.library, self.game):
            found = self.tool("style", "resolve", "--area", "inventory",
                              "--component", "buttons", root=root)
            assert (found["status"], found["id"]) == ("resolved", lib["style"]), found
        panels = self.tool("style", "resolve", "--component", "panels")
        assert (panels["status"], panels["id"]) == ("resolved", lib["secret"]), panels
        for key, before in lib["note_records"].items():
            assert self.cli("get", "--id", key, root=self.library) == before, key
        # Restore originals whose project files no longer exist.
        for version, data in lib["pngs"].items():
            self.restore(self.library, lib["asset"], version, data)
        self.restore(self.library, lib["private"], 1, lib["private_png"])
        self.restore(self.game, lib["asset"], 1, lib["pngs"][1])
        tile = self.vault / "Shop" / "tile.png"
        stash = self.work / "tile-away.png"
        tile.replace(stash)
        try:
            self.restore(self.library, *lib["tile_asset"], lib["tile"])
        finally:
            stash.replace(tile)

    def library_privacy(self, peer):
        lib = self.lib
        # Grants reach the named game only; private records stay with their owner.
        granted = self.tool("asset", "search", "--query", "freight", root=self.game)["items"]
        assert [row["id"] for row in granted] == [lib["asset"]], granted
        self.hidden("asset", "--action", "get", "--id", lib["private"], root=self.game)
        self.hidden("asset", "--action", "get", "--id", lib["tile_asset"][0], root=self.game)
        self.hidden("style", "--action", "get", "--id", lib["secret"], root=self.game)
        empty = self.tool("style", "resolve", "--component", "panels", root=self.game)
        assert empty["status"] == "empty", empty
        self.cli("init", root=self.other)
        for kind in ("asset", "style"):
            assert not self.tool(kind, "search", "--query", "freight", root=self.other)["items"]
        self.hidden("asset", "--action", "get", "--id", lib["asset"], root=self.other)
        # A teammate copy of the library game with its own home sees none of it.
        team = peer["root"].with_name(peer["root"].name + "-library")
        shutil.copytree(self.library, team, ignore=shutil.ignore_patterns("*.lock"))
        self.hidden("asset", "--action", "get", "--id", lib["asset"], root=team,
                    home=peer["home"])
        assert not self.cli("list", root=team, home=peer["home"])["results"]
        private_notes = set(lib["notes"].values())
        listed = {n["id"] for n in self.cli("list", root=self.library)["results"]}
        # Global memory from the Parcel Shop is meant to reach every local game.
        assert listed == private_notes | set(self.ids["global"]), listed
        for root in (self.game, self.other):
            assert not private_notes & {n["id"] for n in self.cli("list", root=root)["results"]}
        shared = b"".join(p.read_bytes() for p in self.library.rglob("*") if p.is_file())
        assert not any(key.encode() in shared for key in private_notes), "Private note in Git data"

    def library_reimport(self):
        lib = self.lib
        rows = self.obsidian("import", {"unchanged": 3})
        assert {p: rows[p]["id"] for p in lib["notes"]} == lib["notes"], rows
        assert self.library_files() == lib["files"], "Unchanged reimport rewrote the library"
        if self.version == LIBRARY[0]:
            return
        pricing = self.vault / "Shop" / "Pricing.md"
        pricing.write_text(f"Freight ticket discount #receipt\nChecked by {self.version}.\n",
                           encoding="utf-8")
        rows = self.obsidian("import", {"updated": 1, "unchanged": 2})
        key = lib["notes"]["Shop/Pricing.md"]
        assert rows["Shop/Pricing.md"] == {"id": key, "kind": "note",
                                           "path": "Shop/Pricing.md", "status": "update"}, rows
        note = self.cli("get", "--id", key, root=self.library)
        assert f"Checked by {self.version}." in note["text"] and note["scope"] == "private", note
        lib["note_records"][key] = note
        self.obsidian("import", {"unchanged": 3})
        blobs = {k: v for k, v in self.library_files().items() if "/blobs/" in k}
        assert blobs == {k: v for k, v in lib["files"].items() if "/blobs/" in k}

    def library_stage(self, peer):
        first = self.lib is None
        if first:
            self.library_seed()
        else:
            # Reading the previous release's library must not rewrite it.
            assert self.library_files() == self.lib["files"], "Library changed before use"
            assert self.ledger_files() == self.lib["ledger"], "Import ledger changed before use"
        self.library_reads()
        self.library_privacy(peer)
        assert self.library_files() == self.lib["files"], "Library reads rewrote stored data"
        self.library_reimport()
        self.lib["files"] = self.library_files()
        self.lib["ledger"] = self.ledger_files()
        return "library seeded" if first else "library kept"

    def workflow(self):
        # A local task sees both old linked records when their file changes,
        # and a revert must clear the warning without rewriting either note.
        args = ("--task", "upgrade", "--budget", "4000")
        initial = self.cli("begin", "--query", "Pricing", *args)
        assert initial["stale"]["total"] == 0, initial
        price = self.game / PRICE
        original = price.read_bytes()
        try:
            price.write_bytes(original + b"\n-- changed during workflow check\n")
            changed = self.cli("sync", *args)
            assert changed["changes"]["total"] == 1, changed
            stale = {item["id"] for item in changed["stale"]["items"]}
            assert stale == {self.ids[scope][0] for scope in ("project", "private")}, changed
        finally:
            price.write_bytes(original)
        final = self.cli("finish", *args)
        assert final["task"] == "upgrade" and final["stale"]["total"] == 0, final
        assert final["changes"]["total"] == 0, final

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
        library = self.library_stage(peer) if version in LIBRARY else None
        if version == CANDIDATE:
            self.workflow()
        assert self.stored == self.memory_files(), "A memory file was rewritten"
        print(
            f"PASS {version}: six memories, IDs, bytes, votes, links, source states, "
            f"{self.guide}, scope isolation, incremental index and warm start "
            f"(schema {self.schema}, {self.cache_action})"
            + (", 15 private events" if self.trace else "")
            + (f", {library}: originals restored without sources, styles, "
               "grant and private isolation, Obsidian reimport" if library else "")
            + (", hook setup, removal and workflow checks" if version == CANDIDATE else ""),
            flush=True,
        )


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O so validation is enabled")
    builds, expected = releases()
    with tempfile.TemporaryDirectory(prefix="braindead-upgrade-") as tmp:
        upgrade = Upgrade(Path(tmp).resolve(), expected)
        for version, binary in builds.items():
            upgrade.stage(version, binary)
