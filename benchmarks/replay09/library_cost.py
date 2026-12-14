"""Measure catalog search and detail calls against an isolated synthetic library."""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import subprocess
import struct
import sys
import tempfile
import zlib

if __package__:
    from .run import ctx
else:
    from run import ctx

# label, access at creation, component, color, type, layout
KITS = [
    ("Brightport", "project", "buttons", "10b0ff", "Gotham Bold", "16px inset, pill corners"),
    ("Frostgate", "project", "panels", "bcceff", "Source Sans", "12px gap, square corners"),
    ("Clifftide", "private", "buttons", "ee6823", "Roboto Mono", "8px inset, round corners"),
]


def png(color):
    """16x16 synthetic RGB test tile. No external files or image dependencies."""
    def chunk(name, data):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))

    header = struct.pack(">IIBBBBB", 16, 16, 8, 2, 0, 0, 0)
    row = b"\x00" + bytes.fromhex(color) * 16
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) +
            chunk(b"IDAT", zlib.compress(row * 16)) + chunk(b"IEND", b""))


def seed(cli):
    ids = {"asset": {}, "style": {}}
    for name, scope, component, color, font, layout in KITS:
        path = cli.game / f"{name}.png"
        path.write_bytes(png(color))
        asset = dict(name=f"{name} ticket icon", kind="ui", tags=["ticket", "inventory"],
                     source="Local synthetic UI fixture",
                     description="Inventory ticket counter for the top bar and reward dialog.")
        aid = cli.setup(["asset", "--action", "import", "--path", path.name, "--scope", scope,
                         "--data", json.dumps(asset)])["id"]
        path.unlink()
        style = dict(name=f"{name} ticket theme", tags=["ticket", "inventory"], assets=[aid],
                     rules=dict(colors={"accent": f"#{color}", "background": "#0b1321"},
                                typography={"heading": font}, layout={"shape": layout},
                                interactions={"hover": "Brighten on hover and focus"},
                                variants={"disabled": {"colors": {"accent": "#687183"}}}))
        sid = cli.setup(["style", "--action", "save", "--component", component, "--scope", scope,
                         "--data", json.dumps(style)])["id"]
        ids["asset"][name], ids["style"][name] = aid, sid
    return ids


def probe(cli, kind, ids, query, expected, *, detail=False, hidden=()):
    """Compare forbidden detail responses to the same lookup for a missing ID."""
    flags = ["get", "--id", ids[query]] if detail else ["search", "--query", query]
    argv = ["--json", kind, "--action", *flags]
    command = subprocess.list2cmdline(["braindead", *argv])
    code, out, err, _ = cli.raw(argv)
    output = out + (("\n" + err) if err.strip() else "")
    payload = ctx.parse_json(out)
    valid = isinstance(payload, dict) and (detail or isinstance(payload.get("items"), list))
    items = ([payload] if detail else payload["items"]) if valid and not code else []
    reverse = {key: name for name, key in ids.items()}
    found = [reverse.get(item.get("id"), "unknown") for item in items]
    control = {}
    visible = output
    if detail and not expected:
        requested = ids[query]
        prefix, _, suffix = requested.partition("-")
        missing = prefix + "-" + "0" * len(suffix)
        assert missing not in ids.values()
        args = [*argv[:-1], missing]
        status, stdout, stderr, _ = cli.raw(args)
        visible = output.replace(requested, "<id>")
        comparison = stdout + (("\n" + stderr) if stderr.strip() else "")
        same = (code == status and out.replace(requested, "<id>") == stdout.replace(missing, "<id>")
                and err.replace(requested, "<id>") == stderr.replace(missing, "<id>"))
        control = dict(same_as_missing=same,
                       control_input=ctx.tik_tokens(subprocess.list2cmdline(["braindead", *args])),
                       control_output=ctx.tik_tokens(comparison))
        ok = code == 1 and same and "not found" in visible.lower()
    else:
        ok = not code and valid and sorted(found) == sorted(expected)
    leaked = any(name in visible or ids[name] in visible for name in hidden)
    return dict(game=cli.game.name, kind=kind, action=flags[0], query=query, exit=code,
                expected=expected, found=found, leaked=leaked, passed=ok and not leaked,
                input=ctx.tik_tokens(command), output=ctx.tik_tokens(output), **control,
                hit_tokens=[] if detail else [
                    ctx.tik_tokens(json.dumps(item, separators=(",", ":"), ensure_ascii=False))
                    for item in items])


def measure(exe):
    with tempfile.TemporaryDirectory(prefix="library09-") as directory:
        root = Path(directory)
        (root / "home").mkdir()
        env = ctx.isolated_env(root / "home")
        owner, other = (ctx.Cli(exe, root / name, env) for name in ("owner", "other"))
        for game in [owner, other]:
            (game.game / ".braindead").mkdir(parents=True)
            game.setup(["init"])
        catalog = seed(owner)
        names = [entry[0] for entry in KITS]
        shared, hidden = names[0], names[1:]
        for kind, ids in catalog.items():
            owner.setup([kind, "--action", "grant", "--id", ids[shared], "--data",
                         json.dumps({"project": str(other.game)})])
        rows = []
        for kind, ids in catalog.items():
            for game, allowed, denied in [(owner, names, []), (other, [shared], hidden)]:
                rows.append(probe(game, kind, ids, "ticket", allowed, hidden=denied))
                rows.append(probe(game, kind, ids, "underwater acoustics", [], hidden=denied))
                for name in names:
                    expected = [name] if name in allowed else []
                    for detail in (False, True):
                        rows.append(probe(game, kind, ids, name, expected, detail=detail, hidden=denied))
        return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--json", required=True, type=Path)
    args = parser.parse_args()
    if problem := ctx.enable_tiktoken():
        parser.error(problem)
    exe = args.candidate.resolve(strict=True)
    digest = ctx.file_sha256(exe)
    rows = measure(exe)
    if digest != ctx.file_sha256(exe):
        parser.error("Binary changed during replay")
    data = dict(version=ctx.executable_version(exe), sha256=digest, encoding="cl100k_base", calls=rows)
    args.json.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    failures = [r for r in rows if not r["passed"]]
    print(f"{len(rows) - len(failures)}/{len(rows)} catalog probes passed")
    for failure in failures:
        print(json.dumps(failure))
    return int(bool(failures))


if __name__ == "__main__":
    sys.exit(main())
