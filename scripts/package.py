#!/usr/bin/env python3
"""Package a braindead release archive (Python 3.11+, stdlib only).

Run from anywhere. Paths default to the repository root (the parent of this
script's directory).

    python scripts/package.py                       # host build in target/release
    python scripts/package.py --target aarch64-apple-darwin
    python scripts/package.py --verify-only --tag v0.1.0

Each archive contains the executable (braindead or braindead.exe),
renium-plugin.json, AGENTS.md, README.md, LICENSE and THIRD_PARTY_NOTICES.txt
at its root, plus the README banner at assets/astra/banner.svg.
The accompanying <archive>.sha256 file uses `sha256sum` format.

Before packaging, the version in Cargo.toml must equal the top-level
"version" of renium-plugin.json (and the tag, when --tag is given).
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import json
import os
import platform
import re
import stat
import sys
import tarfile
import time
import tomllib
import zipfile
from pathlib import Path

NAME = "braindead"
ROOT = Path(__file__).resolve().parent.parent
DOCS = (
    "renium-plugin.json", "AGENTS.md", "README.md", "assets/astra/banner.svg",
    "LICENSE", "THIRD_PARTY_NOTICES.txt",
)

# Rust target triple -> (platform label in the archive name, archive format)
TARGETS = {
    "x86_64-pc-windows-msvc": ("windows-x64", "zip"),
    "aarch64-apple-darwin": ("macos-arm64", "tar.gz"),
    "x86_64-apple-darwin": ("macos-x64", "tar.gz"),
    "x86_64-unknown-linux-gnu": ("linux-x64", "tar.gz"),
    "x86_64-unknown-linux-musl": ("linux-x64", "tar.gz"),
}

SEMVER = re.compile(r"^\d+\.\d+\.\d+$")


class PackageError(Exception):
    pass


def host_target() -> str:
    system = platform.system()
    machine = platform.machine().lower()
    arch = {"amd64": "x86_64", "x64": "x86_64", "arm64": "aarch64"}.get(machine, machine)
    triple = {
        ("Windows", "x86_64"): "x86_64-pc-windows-msvc",
        ("Darwin", "aarch64"): "aarch64-apple-darwin",
        ("Darwin", "x86_64"): "x86_64-apple-darwin",
        ("Linux", "x86_64"): "x86_64-unknown-linux-gnu",
    }.get((system, arch))
    if triple is None:
        raise PackageError(f"unsupported host {system}/{machine}; pass --target")
    return triple


def read_versions(root: Path) -> tuple[str, str]:
    cargo_path = root / "Cargo.toml"
    plugin_path = root / "renium-plugin.json"
    try:
        cargo = tomllib.loads(cargo_path.read_text(encoding="utf-8"))
        cargo_version = cargo["package"]["version"]
    except FileNotFoundError:
        raise PackageError(f"missing {cargo_path}") from None
    except (KeyError, tomllib.TOMLDecodeError) as err:
        raise PackageError(f"cannot read package.version from {cargo_path}: {err}") from None
    try:
        plugin = json.loads(plugin_path.read_text(encoding="utf-8-sig"))
        plugin_version = plugin["version"]
    except FileNotFoundError:
        raise PackageError(f"missing {plugin_path}") from None
    except (KeyError, TypeError, json.JSONDecodeError) as err:
        raise PackageError(f"cannot read top-level \"version\" from {plugin_path}: {err}") from None
    if plugin.get("guide") != "AGENTS.md" or plugin.get("executable") != {
        "windows": ["braindead.exe", "plugin"],
        "macos": ["braindead", "plugin"],
        "linux": ["braindead", "plugin"],
    }:
        raise PackageError("plugin guide or executable does not match the archive layout")
    return str(cargo_version), str(plugin_version)


def verify_inputs(root: Path, tag: str | None) -> str:
    cargo_version, plugin_version = read_versions(root)
    if not SEMVER.match(cargo_version):
        raise PackageError(f"Cargo.toml version {cargo_version!r} is not X.Y.Z")
    if plugin_version != cargo_version:
        raise PackageError(
            f"version mismatch: Cargo.toml {cargo_version}, renium-plugin.json {plugin_version}"
        )
    if tag is not None:
        tag = tag.removeprefix("refs/tags/")
        if tag != f"v{cargo_version}":
            raise PackageError(f"tag {tag!r} does not match version (expected v{cargo_version})")
    for doc in DOCS:
        src = root / doc
        if not src.is_file() or src.stat().st_size == 0:
            raise PackageError(f"missing or empty {src}")
    return cargo_version


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def build_archive(archive: Path, members: list[tuple[str, Path, bool]], fmt: str) -> None:
    """members: (name in archive, source path, executable)."""
    mtime = int(os.environ.get("SOURCE_DATE_EPOCH", time.time()))
    tmp = archive.with_name(archive.name + ".partial")
    if fmt == "zip":
        stamp = time.gmtime(max(mtime, 315532800))[:6]  # zip cannot store dates before 1980
        with zipfile.ZipFile(tmp, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            for name, src, executable in members:
                info = zipfile.ZipInfo(name, date_time=stamp)
                info.compress_type = zipfile.ZIP_DEFLATED
                info.external_attr = ((0o755 if executable else 0o644) | stat.S_IFREG) << 16
                info.create_system = 3  # unix, so the mode bits are honoured
                zf.writestr(info, src.read_bytes())
    else:
        with tmp.open("wb") as raw, gzip.GzipFile(
            filename="", mode="wb", fileobj=raw, mtime=mtime
        ) as gz, tarfile.open(fileobj=gz, mode="w", format=tarfile.PAX_FORMAT) as tf:
            for name, src, executable in members:
                data = src.read_bytes()
                info = tarfile.TarInfo(name)
                info.size = len(data)
                info.mode = 0o755 if executable else 0o644
                info.mtime = mtime
                info.uid = info.gid = 0
                info.uname = info.gname = ""
                tf.addfile(info, io.BytesIO(data))
    tmp.replace(archive)


def package(args: argparse.Namespace) -> Path:
    root = args.root.resolve()
    version = verify_inputs(root, args.tag)
    target = args.target or host_target()
    if target not in TARGETS:
        raise PackageError(f"unknown target {target!r}; known: {', '.join(TARGETS)}")
    label, fmt = TARGETS[target]
    exe_name = NAME + (".exe" if "windows" in target else "")

    if args.binary:
        binary = args.binary.resolve()
    else:
        release_dir = root / "target" / (target if args.target else "") / "release"
        binary = release_dir / exe_name
    if not binary.is_file():
        raise PackageError(f"binary not found: {binary} (build with cargo build --release --locked)")

    members = [(exe_name, binary, True)]
    members.extend((doc, root / doc, False) for doc in DOCS)

    out = args.out if args.out.is_absolute() else root / args.out
    out.mkdir(parents=True, exist_ok=True)
    archive = out / f"{NAME}-{version}-{label}.{fmt}"
    build_archive(archive, members, fmt)
    checksum = out / (archive.name + ".sha256")
    checksum.write_text(f"{sha256(archive)}  {archive.name}\n", encoding="utf-8", newline="\n")
    return archive


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Package a braindead release archive.")
    parser.add_argument("--target", help="Rust target triple (default: host; reads target/<triple>/release)")
    parser.add_argument("--binary", type=Path, help="explicit path to the built executable")
    parser.add_argument("--out", type=Path, default=Path("dist"), help="output directory (default: dist)")
    parser.add_argument("--root", type=Path, default=ROOT, help="repository root (default: this repo)")
    parser.add_argument("--tag", help="also require this git tag to equal v<version>")
    parser.add_argument("--verify-only", action="store_true", help="check versions, plugin and archive documents without building")
    args = parser.parse_args(argv)
    try:
        if args.verify_only:
            print(f"version {verify_inputs(args.root.resolve(), args.tag)} ok")
            return 0
        archive = package(args)
    except PackageError as err:
        print(f"package.py: error: {err}", file=sys.stderr)
        return 1
    print(archive)
    print(archive.with_name(archive.name + ".sha256"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
