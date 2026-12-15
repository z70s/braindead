#!/usr/bin/env python3
"""Check a native release archive and exercise its CLI and Renium plugin offline."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import stat
import subprocess
import tarfile
import tempfile
import zipfile

import package


def require(condition: bool, message: str) -> None:
    if not condition:
        raise package.PackageError(message)


def install(archive: Path, dest: Path, exe: str, *, root: Path = package.ROOT) -> tuple[str, ...]:
    require(archive.is_file(), f"archive not found: {archive}")
    checksum = archive.with_name(archive.name + ".sha256")
    require(checksum.is_file(), f"missing SHA256 file: {checksum}")
    expected = f"{package.sha256(archive)}  {archive.name}\n".encode("utf-8")
    require(checksum.read_bytes() == expected, f"invalid SHA256 or filename in {checksum}")

    expected_files = package.collect_package_files(root)
    names = sorted((exe, *expected_files))

    # Check every path, file type and mode before extraction, including duplicate names.
    if archive.name.endswith(".zip"):
        with zipfile.ZipFile(archive) as zf:
            entries = zf.infolist()
            require(
                sorted(i.orig_filename for i in entries) == names
                and all(not i.is_dir() and stat.S_ISREG(i.external_attr >> 16) for i in entries),
                f"unexpected ZIP contents in {archive}",
            )
            by_name = {i.orig_filename: i for i in entries}
            require(
                bool((by_name[exe].external_attr >> 16) & stat.S_IXUSR),
                f"{exe} is not executable in {archive}",
            )
            require(
                all(not ((by_name[name].external_attr >> 16) & 0o111) for name in expected_files),
                f"non-binary archive member has execute bit set in {archive}",
            )
            zf.extractall(dest)
    elif archive.name.endswith(".tar.gz"):
        with tarfile.open(archive, "r:gz") as tf:
            members = tf.getmembers()
            require(
                sorted(m.name for m in members) == names and all(m.isfile() for m in members),
                f"unexpected tar contents in {archive}",
            )
            by_name = {m.name: m for m in members}
            require(bool(by_name[exe].mode & stat.S_IXUSR), f"{exe} is not executable")
            require(
                all(not (by_name[name].mode & 0o111) for name in expected_files),
                f"non-binary archive member has execute bit set in {archive}",
            )
            tf.extractall(dest, filter="data")
    else:
        raise package.PackageError(f"unsupported archive extension: {archive.name}")

    extracted = sorted(p.relative_to(dest).as_posix() for p in dest.rglob("*") if p.is_file())
    require(extracted == names, f"extracted file tree does not match expected archive layout in {dest}")
    require(
        all(not p.is_symlink() for p in dest.rglob("*")),
        f"unexpected symlink extracted into {dest}",
    )

    binary = dest / exe
    require(binary.is_file() and binary.stat().st_size > 0, f"extracted binary missing or empty: {binary}")
    if os.name != "nt" and not archive.name.endswith(".zip"):
        require(os.access(binary, os.X_OK), f"extracted {exe} is not executable")

    for name in expected_files:
        require(
            (dest / name).read_bytes() == (root / name).read_bytes(),
            f"installed {name} differs from checkout",
        )

    require(
        package.collect_package_files(dest) == expected_files,
        f"installed README references are not self-contained in {dest}",
    )
    return expected_files


def smoke(work: Path, exe: Path, platform_name: str, version: str) -> None:
    project = work / "game"
    project.mkdir()
    (project / "default.project.json").write_text(
        '{"name":"Harbor","tree":{"$className":"DataModel","ServerScriptService":{"$path":"src"}}}',
        encoding="utf-8",
    )
    (project / "src").mkdir()
    script = "src/Ferry.luau"
    original = b"local Ferry = {}\nfunction Ferry.depart() return true end\nreturn Ferry\n"
    (project / script).write_bytes(original)
    env = {k: os.environ[k] for k in ("SystemRoot", "WINDIR") if k in os.environ}
    env.update(
        BRAINDEAD_HOME=str(work / "memory"),
        RENIUM_PLUGIN_HOME=str(work / "renium"),
        HOME=str(work),
        USERPROFILE=str(work),
        TEMP=str(work),
        TMP=str(work),
        TMPDIR=str(work),
    )

    def run(*args: str, data: bytes = b"") -> bytes:
        return subprocess.run(
            [exe, *args],
            cwd=project,
            env=env,
            input=data,
            stdout=subprocess.PIPE,
            check=True,
            timeout=30,
        ).stdout

    actual = run("--version").decode().strip()
    require(actual == f"braindead {version}", f"wrong binary version: {actual!r}, expected {version}")
    preview = json.loads(run("--json", "onboard", "--action", "preview", "--path", "src"))
    require(
        preview["scope"] == "private" and [item["path"] for item in preview["items"]] == [script],
        "CLI discovery did not return the selected script",
    )
    first = json.loads(run("--json", "brief", "--path", script))
    require(
        first["onboard"]["items"][0]["path"] == script
        and not (project / ".braindead").exists()
        and (project / script).read_bytes() == original,
        "pre-init CLI brief failed or modified the game",
    )
    init = json.loads(run("--json", "init"))
    require(
        init["ready"] is True
        and Path(init["root"]).samefile(project)
        and (project / ".braindead/entries").is_dir(),
        "CLI init failed",
    )

    manifest = json.loads((exe.parent / "renium-plugin.json").read_text(encoding="utf-8-sig"))
    command, *args = manifest["executable"][platform_name]
    require(
        manifest["name"] == "braindead"
        and manifest["schemaVersion"] == 1
        and manifest["version"] == version
        and manifest["guide"] == "AGENTS.md"
        and command == exe.name
        and args == ["plugin"]
        and {"doctor", "brief", "onboard"} <= manifest["commands"].keys(),
        "invalid plugin manifest or entry point",
    )
    request = {
        "protocol": 1,
        "command": "doctor",
        "arguments": {},
        "context": {"workspace": str(project)},
    }
    reply = json.loads(run(*args, data=json.dumps(request).encode("utf-8") + b"\n"))
    require(
        reply["protocol"] == 1
        and reply["ok"] is True
        and reply["result"]["ready"] is True
        and reply["result"]["version"] == version
        and Path(reply["result"]["root"]).samefile(project),
        f"plugin doctor failed: {reply}",
    )


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", choices=tuple(package.TARGETS), help="Rust target triple (default: host)")
    parser.add_argument("--tag", help="optional git tag that must equal v<version>")
    parser.add_argument("--out", type=Path, default=Path("dist"))
    args = parser.parse_args(argv)

    version = package.verify_inputs(package.ROOT, args.tag)
    target = args.target or package.host_target()
    label, _ = package.TARGETS[target]
    # Linux's GNU host runs the static musl build of the same architecture.
    require(label == package.TARGETS[package.host_target()][0], f"non-native target {target}")

    out_dir = args.out if args.out.is_absolute() else package.ROOT / args.out
    archive = out_dir / package.archive_name(version, target)
    exe = package.exe_name(target)
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        dest = work / "install"
        files = install(archive, dest, exe)
        smoke(work, dest / exe, label.split("-")[0], version)
    print(f"PASS {archive.name}: SHA256, contents ({len(files) + 1} files), notices, version, onboard, brief, init and plugin doctor")


if __name__ == "__main__":
    try:
        main()
    except (
        package.PackageError,
        OSError,
        subprocess.SubprocessError,
        tarfile.TarError,
        zipfile.BadZipFile,
        ValueError,
        KeyError,
    ) as error:
        raise SystemExit(f"verify-install: {error}") from None
