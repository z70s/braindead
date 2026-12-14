"""Offline checks for the release archive verifier using the real packager."""

import importlib
from pathlib import Path
import tempfile
import unittest

import package

verify = importlib.import_module("verify-install")


class InstallTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.dest = self.work / "install"
        self.binary = self.work / "binary"
        self.binary.write_bytes(b"test executable")
        self.docs = [(name, package.ROOT / name, False) for name in package.DOCS]

    def archive(self, fmt="tar.gz", *, executable=True, extra=()):
        exe = "braindead.exe" if fmt == "zip" else "braindead"
        path = self.work / f"test.{fmt}"
        package.build_archive(path, [(exe, self.binary, executable), *self.docs, *extra], fmt)
        self.checksum = path.with_name(path.name + ".sha256")
        self.checksum.write_bytes(f"{package.sha256(path)}  {path.name}\n".encode())
        return path, self.dest, exe

    def test_install_both_formats(self):
        for fmt in ("zip", "tar.gz"):
            with self.subTest(fmt=fmt):
                archive, _, exe = self.archive(fmt)
                dest = self.work / fmt
                verify.install(archive, dest, exe)
                self.assertEqual((dest / exe).read_bytes(), self.binary.read_bytes())
                self.assertCountEqual(
                    [p.relative_to(dest).as_posix() for p in dest.rglob("*") if p.is_file()],
                    [exe, "renium-plugin.json", "AGENTS.md", "README.md", "LICENSE",
                     "THIRD_PARTY_NOTICES.txt", "assets/astra/banner.svg"],
                )

    def test_checksum_binds_filename_and_bytes(self):
        args = self.archive()
        original = self.checksum.read_bytes()
        for bad in (original.replace(b"test.", b"other."), original * 2, b"0" * 64 + original[64:]):
            self.checksum.write_bytes(bad)
            with self.assertRaisesRegex(package.PackageError, "SHA256"):
                verify.install(*args)
            self.assertFalse(self.dest.exists())

    def test_invalid_layout_rejected_before_extraction(self):
        for args in (self.archive("zip", extra=[("../outside", self.binary, False)]),
                     self.archive(extra=[self.docs[0]])):
            with self.assertRaisesRegex(package.PackageError, "contents"):
                verify.install(*args)
            self.assertFalse(self.dest.exists())

    def test_tar_requires_executable(self):
        with self.assertRaisesRegex(package.PackageError, "not executable"):
            verify.install(*self.archive(executable=False))

    def test_repacked_documents_and_plugin(self):
        for i, (name, source, _) in enumerate(self.docs):
            with self.subTest(name=name):
                self.docs[i] = (name, self.binary, False)
                with self.assertRaisesRegex(package.PackageError, "differs"):
                    verify.install(*self.archive())
                self.docs[i] = (name, source, False)


if __name__ == "__main__":
    unittest.main()
