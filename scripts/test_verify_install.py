"""Offline checks for the release archive verifier using the real packager."""

from __future__ import annotations

import contextlib
import importlib
import io
import json
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest
from unittest import mock

import package
from test_package import make_synthetic_repo

verify = importlib.import_module("verify-install")


class InstallTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.dest = self.work / "install"
        self.binary = self.work / "binary"
        self.binary.write_bytes(b"test executable")
        self.package_files = package.collect_package_files(package.ROOT)
        self.docs = [(name, package.ROOT / name, False) for name in self.package_files]

    def archive(
        self,
        fmt: str = "tar.gz",
        *,
        executable: bool = True,
        docs: list[tuple[str, Path, bool]] | None = None,
        extra: tuple[tuple[str, Path, bool], ...] = (),
        name: str | None = None,
    ) -> tuple[Path, Path, str]:
        exe = "braindead.exe" if fmt == "zip" else "braindead"
        path = self.work / (name or f"test.{fmt}")
        doc_members = self.docs if docs is None else docs
        package.build_archive(path, [(exe, self.binary, executable), *doc_members, *extra], fmt)
        self.checksum = path.with_name(path.name + ".sha256")
        self.checksum.write_bytes(f"{package.sha256(path)}  {path.name}\n".encode("utf-8"))
        return path, self.dest, exe

    def test_install_both_formats_on_real_repo(self) -> None:
        for fmt in ("zip", "tar.gz"):
            with self.subTest(fmt=fmt):
                archive, _, exe = self.archive(fmt)
                dest = self.work / fmt
                installed = verify.install(archive, dest, exe)
                self.assertEqual(installed, self.package_files)
                self.assertEqual((dest / exe).read_bytes(), self.binary.read_bytes())
                self.assertCountEqual(
                    [p.relative_to(dest).as_posix() for p in dest.rglob("*") if p.is_file()],
                    [exe, *self.package_files],
                )

    def test_install_all_four_platforms_with_indirect_evidence_and_svgs(self) -> None:
        repo = make_synthetic_repo(self.work / "synth")
        expected_files = package.collect_package_files(repo)
        self.assertIn("docs/evidence/supplement.md", expected_files)
        self.assertIn("assets/astra/nested-icon.svg", expected_files)
        self.assertNotIn("assets/astra/avatar.svg", expected_files)
        self.assertNotIn("docs/evidence/unused.md", expected_files)

        out = self.work / "dist"
        targets = (
            "x86_64-pc-windows-msvc",
            "aarch64-apple-darwin",
            "x86_64-apple-darwin",
            "x86_64-unknown-linux-musl",
        )
        for target in targets:
            with self.subTest(target=target):
                with contextlib.redirect_stdout(io.StringIO()):
                    rc = package.main(
                        [
                            "--root",
                            str(repo),
                            "--target",
                            target,
                            "--binary",
                            str(self.binary),
                            "--out",
                            str(out),
                            "--tag",
                            "v1.0.0",
                        ]
                    )
                self.assertEqual(rc, 0)
                archive = out / package.archive_name("1.0.0", target)
                exe = package.exe_name(target)
                dest = self.work / f"extract-{target}"
                installed = verify.install(archive, dest, exe, root=repo)
                self.assertEqual(installed, expected_files)
                self.assertEqual((dest / exe).read_bytes(), self.binary.read_bytes())
                self.assertCountEqual(
                    [p.relative_to(dest).as_posix() for p in dest.rglob("*") if p.is_file()],
                    [exe, *expected_files],
                )

    def test_checksum_binds_filename_and_bytes(self) -> None:
        args = self.archive()
        original = self.checksum.read_bytes()
        for bad in (original.replace(b"test.", b"other."), original * 2, b"0" * 64 + original[64:]):
            self.checksum.write_bytes(bad)
            with self.assertRaisesRegex(package.PackageError, "SHA256"):
                verify.install(*args)
            self.assertFalse(self.dest.exists())

        self.checksum.unlink()
        with self.assertRaisesRegex(package.PackageError, "SHA256"):
            verify.install(*args)
        self.assertFalse(self.dest.exists())

    def test_invalid_layout_rejected_before_extraction(self) -> None:
        extra_svg = ("assets/astra/avatar.svg", self.binary, False)
        for args in (
            self.archive("zip", extra=(("../outside", self.binary, False),)),
            self.archive("tar.gz", extra=(("../outside", self.binary, False),)),
            self.archive("tar.gz", extra=(self.docs[0],)),
            self.archive("zip", extra=(extra_svg,)),
            self.archive("tar.gz", docs=self.docs[:-1]),
        ):
            with self.assertRaisesRegex(package.PackageError, "contents"):
                verify.install(*args)
            self.assertFalse(self.dest.exists())

    def test_rejects_tar_symlink_before_extraction(self) -> None:
        archive = self.work / "symlink.tar.gz"
        with tarfile.open(archive, "w:gz") as tf:
            exe_info = tarfile.TarInfo("braindead")
            exe_info.size = len(self.binary.read_bytes())
            exe_info.mode = 0o755
            tf.addfile(exe_info, io.BytesIO(self.binary.read_bytes()))
            for idx, (name, src, _) in enumerate(self.docs):
                if idx == 0:
                    link = tarfile.TarInfo(name)
                    link.type = tarfile.SYMTYPE
                    link.linkname = "README.md"
                    tf.addfile(link)
                else:
                    data = src.read_bytes()
                    info = tarfile.TarInfo(name)
                    info.size = len(data)
                    info.mode = 0o644
                    tf.addfile(info, io.BytesIO(data))
        archive.with_name(archive.name + ".sha256").write_bytes(
            f"{package.sha256(archive)}  {archive.name}\n".encode("utf-8")
        )
        with self.assertRaisesRegex(package.PackageError, "contents"):
            verify.install(archive, self.dest, "braindead")
        self.assertFalse(self.dest.exists())

    def test_requires_executable_binary_and_non_executable_docs(self) -> None:
        for fmt in ("tar.gz", "zip"):
            with self.subTest(fmt=fmt, case="binary_not_exec"):
                with self.assertRaisesRegex(package.PackageError, "not executable"):
                    verify.install(*self.archive(fmt, executable=False))
                self.assertFalse(self.dest.exists())

            with self.subTest(fmt=fmt, case="doc_exec"):
                bad_docs = list(self.docs)
                name, src, _ = bad_docs[0]
                bad_docs[0] = (name, src, True)
                with self.assertRaisesRegex(package.PackageError, "execute bit"):
                    verify.install(*self.archive(fmt, docs=bad_docs))
                self.assertFalse(self.dest.exists())

    def test_rejects_empty_binary(self) -> None:
        self.binary.write_bytes(b"")
        with self.assertRaisesRegex(package.PackageError, "missing or empty"):
            verify.install(*self.archive("tar.gz"))

    def test_repacked_documents_notices_and_svgs_detected(self) -> None:
        # Check every packaged file (core docs, notices, direct/indirect SVGs and evidence)
        # using a fast synthetic repo, plus real-repo notices/banner checks.
        repo = make_synthetic_repo(self.work / "tamper-repo")
        synth_docs = [(name, repo / name, False) for name in package.collect_package_files(repo)]
        for i, (name, source, _) in enumerate(synth_docs):
            with self.subTest(repo="synthetic", name=name):
                synth_docs[i] = (name, self.binary, False)
                archive, _, exe = self.archive("zip", docs=synth_docs, name=f"tamper-{i}.zip")
                dest = self.work / f"tamper-dest-{i}"
                with self.assertRaisesRegex(package.PackageError, "differs"):
                    verify.install(archive, dest, exe, root=repo)
                synth_docs[i] = (name, source, False)

        for name in ("THIRD_PARTY_NOTICES.txt", "LICENSE", "assets/astra/banner.svg"):
            idx = next(i for i, (n, _, _) in enumerate(self.docs) if n == name)
            source = self.docs[idx][1]
            with self.subTest(repo="real", name=name):
                self.docs[idx] = (name, self.binary, False)
                archive, _, exe = self.archive("zip", name=f"real-{idx}.zip")
                dest = self.work / f"real-dest-{idx}"
                with self.assertRaisesRegex(package.PackageError, "differs"):
                    verify.install(archive, dest, exe)
                self.docs[idx] = (name, source, False)

    def test_smoke_and_main_cli_modes_offline(self) -> None:
        install_dir = self.work / "smoke-install"
        install_dir.mkdir()
        exe = install_dir / "braindead.exe"
        exe.write_bytes(b"exe")
        manifest = {
            "schemaVersion": 1,
            "name": "braindead",
            "version": "1.1.0",
            "guide": "AGENTS.md",
            "executable": {
                "windows": ["braindead.exe", "plugin"],
                "macos": ["braindead", "plugin"],
                "linux": ["braindead", "plugin"],
            },
            "commands": {name: {} for name in ("doctor", "brief", "onboard", "begin", "sync", "finish")},
        }
        (install_dir / "renium-plugin.json").write_text(json.dumps(manifest), encoding="utf-8")

        def fake_run(cmd, *, cwd, env, input, stdout, check, timeout):
            args = cmd[1:]
            if args == ["--version"]:
                return subprocess.CompletedProcess(cmd, 0, b"braindead 1.1.0\n")
            if args[:4] == ["--root", str(cwd), "setup", "--host"]:
                host = args[4]
                name = {"codex": ".codex/hooks.json", "claude": ".claude/settings.local.json"}[host]
                path = Path(cwd) / name
                action = args[5].removeprefix("--") if len(args) > 5 else "preview"
                changed = (action == "apply" and not path.exists()) or action == "remove"
                if action == "apply":
                    path.parent.mkdir(exist_ok=True)
                    path.write_bytes(b'{"hooks":{"UserPromptSubmit":[{}],"Stop":[{}]}}')
                if action == "remove":
                    path.unlink()
                response = {
                    "action": action, "status": "installed" if path.exists() else "absent",
                    "would_change": not path.exists(), "changed": changed,
                    "installed": path.exists(), "managed": path.exists(),
                }
                return subprocess.CompletedProcess(cmd, 0, json.dumps(response).encode())
            if args == ["--json", "onboard", "--action", "preview", "--path", "src"]:
                return subprocess.CompletedProcess(
                    cmd, 0, b'{"scope":"private","items":[{"path":"src/Ferry.luau"}]}'
                )
            if args == ["--json", "brief", "--path", "src/Ferry.luau"]:
                return subprocess.CompletedProcess(
                    cmd, 0, b'{"onboard":{"items":[{"path":"src/Ferry.luau"}]}}'
                )
            if args == ["--json", "init"]:
                (Path(cwd) / ".braindead/entries").mkdir(parents=True, exist_ok=True)
                return subprocess.CompletedProcess(
                    cmd, 0, json.dumps({"ready": True, "root": str(cwd)}).encode("utf-8")
                )
            if args[:1] == ["--json"] and args[1] in ("begin", "sync", "finish"):
                self.assertEqual(args[2:], ["--task", "package", "--path", "src/Ferry.luau"])
                response = {"command": args[1], "task": "package", "open": []}
                return subprocess.CompletedProcess(cmd, 0, json.dumps(response).encode("utf-8"))
            if args == ["plugin"]:
                req = json.loads(input.decode("utf-8"))
                self.assertEqual(req["command"], "doctor")
                return subprocess.CompletedProcess(
                    cmd,
                    0,
                    json.dumps(
                        {
                            "protocol": 1,
                            "ok": True,
                            "result": {"ready": True, "version": "1.1.0", "root": str(cwd)},
                        }
                    ).encode("utf-8"),
                )
            raise AssertionError(f"unexpected command: {cmd}")

        smoke_work = self.work / "smoke-work"
        smoke_work.mkdir()
        with mock.patch.object(subprocess, "run", side_effect=fake_run):
            verify.smoke(smoke_work, exe, "windows", "1.1.0")

        # Wrong binary version fails smoke check
        smoke_bad = self.work / "smoke-bad"
        smoke_bad.mkdir()
        with mock.patch.object(subprocess, "run", side_effect=fake_run):
            with self.assertRaisesRegex(package.PackageError, "wrong binary version"):
                verify.smoke(smoke_bad, exe, "windows", "9.9.9")

        # CI mode (no --tag, default host target) vs non-native rejection
        host = package.host_target()
        non_native = next(t for t, (lbl, _) in package.TARGETS.items() if lbl != package.TARGETS[host][0])
        with self.assertRaisesRegex(package.PackageError, "non-native target"):
            verify.main(["--target", non_native, "--out", str(self.work)])


if __name__ == "__main__":
    unittest.main()
