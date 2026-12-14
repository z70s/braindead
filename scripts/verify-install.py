#!/usr/bin/env python3
"""Check a native release archive and exercise its CLI and Renium plugin offline."""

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


def require(condition, message):
    if not condition:
        raise package.PackageError(message)


def install(archive, dest, exe):
    checksum = archive.with_name(archive.name + ".sha256")
    expected = f"{package.sha256(archive)}  {archive.name}\n".encode()
    require(checksum.read_bytes() == expected, f"invalid SHA256 or filename in {checksum}")

    # Check every path and file type before extraction, including duplicate names.
    names = sorted((exe, *package.DOCS))
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as zf:
            entries = zf.infolist()
            require(sorted(i.orig_filename for i in entries) == names
                    and all(stat.S_ISREG(i.external_attr >> 16) for i in entries),
                    f"unexpected ZIP contents in {archive}")
            zf.extractall(dest)
    else:
        with tarfile.open(archive, "r:gz") as tf:
            require(sorted(tf.getnames()) == names and all(i.isfile() for i in tf),
                    f"unexpected tar contents in {archive}")
            require(tf.getmember(exe).mode & stat.S_IXUSR, f"{exe} is not executable")
            tf.extractall(dest, filter="data")

    for name in package.DOCS:
        require((dest / name).read_bytes() == (package.ROOT / name).read_bytes(),
                f"installed {name} differs from checkout")


def smoke(work, exe, platform, version):
    project = work / "game"
    project.mkdir()
    (project / "default.project.json").write_text("{}", encoding="utf-8")
    env = {k: os.environ[k] for k in ("SystemRoot", "WINDIR") if k in os.environ}
    env.update(BRAINDEAD_HOME=str(work / "memory"), RENIUM_PLUGIN_HOME=str(work / "renium"),
               HOME=str(work), USERPROFILE=str(work), TEMP=str(work), TMP=str(work), TMPDIR=str(work))

    def run(*args, data=b""):
        return subprocess.run([exe, *args], cwd=project, env=env, input=data,
                              stdout=subprocess.PIPE, check=True, timeout=30).stdout

    actual = run("--version").decode().strip()
    require(actual == f"braindead {version}", f"wrong binary version: {actual!r}, expected {version}")
    init = json.loads(run("--json", "init"))
    require(init["ready"] is True and Path(init["root"]).samefile(project)
            and (project / ".braindead/entries").is_dir(), "CLI init failed")

    manifest = json.loads((exe.parent / "renium-plugin.json").read_bytes())
    command, *args = manifest["executable"][platform]
    require(manifest["name"] == "braindead" and manifest["schemaVersion"] == 1
            and command == exe.name and args == ["plugin"] and "doctor" in manifest["commands"],
            "invalid plugin manifest or entry point")
    request = {"protocol": 1, "command": "doctor", "arguments": {},
               "context": {"workspace": str(project)}}
    reply = json.loads(run(*args, data=json.dumps(request).encode() + b"\n"))
    require(reply["protocol"] == 1 and reply["ok"] is True
            and reply["result"]["ready"] is True and reply["result"]["version"] == version
            and Path(reply["result"]["root"]).samefile(project), f"plugin doctor failed: {reply}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True, choices=package.TARGETS)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--out", type=Path, default=Path("dist"))
    args = parser.parse_args()
    version = package.verify_inputs(package.ROOT, args.tag)
    label, fmt = package.TARGETS[args.target]
    # Linux's GNU host runs the static musl build of the same architecture.
    require(label == package.TARGETS[package.host_target()][0], f"non-native target {args.target}")
    archive = package.ROOT / args.out / f"braindead-{version}-{label}.{fmt}"
    exe = "braindead.exe" if fmt == "zip" else "braindead"
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        dest = work / "install"
        install(archive, dest, exe)
        smoke(work, dest / exe, label.split("-")[0], version)
    print(f"PASS {archive.name}: SHA256, contents, version, init and plugin doctor")


if __name__ == "__main__":
    try:
        main()
    except (package.PackageError, OSError, subprocess.SubprocessError, tarfile.TarError,
            zipfile.BadZipFile, ValueError, KeyError) as error:
        raise SystemExit(f"verify-install: {error}") from None
