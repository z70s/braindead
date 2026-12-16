"""Offline tests for the release packager across all four target platforms."""

from __future__ import annotations

import contextlib
import io
import json
import os
from pathlib import Path
import stat
import tarfile
import tempfile
import unittest
from unittest import mock
import zipfile

import package

SVG_MINIMAL = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"></svg>\n'


def write_file(path: Path, content: str | bytes) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(content, bytes):
        path.write_bytes(content)
    else:
        path.write_text(content, encoding="utf-8", newline="\n")
    return path


def make_synthetic_repo(
    root: Path,
    *,
    version: str = "1.0.0",
    notices_version: str | None = None,
    readme: str | None = None,
    evidence_dir: str = "docs/evidence",
) -> Path:
    notices_ver = notices_version or version
    write_file(
        root / "Cargo.toml",
        f'[package]\nname = "braindead"\nversion = "{version}"\n',
    )
    write_file(
        root / "renium-plugin.json",
        json.dumps(
            {
                "schemaVersion": 1,
                "name": "braindead",
                "version": version,
                "guide": "AGENTS.md",
                "executable": {
                    "windows": ["braindead.exe", "plugin"],
                    "macos": ["braindead", "plugin"],
                    "linux": ["braindead", "plugin"],
                },
                "commands": {"doctor": {"description": "Check setup."}},
            },
            indent=2,
        )
        + "\n",
    )
    write_file(root / "AGENTS.md", "# Braindead\n")
    write_file(root / "LICENSE", "Apache License, Version 2.0\n")
    write_file(
        root / "THIRD_PARTY_NOTICES.txt",
        "=" * 78
        + f"\nTHIRD-PARTY SOFTWARE NOTICES FOR BRAINDEAD {notices_ver}\n"
        + "=" * 78
        + "\n",
    )

    for svg in (
        "assets/astra/banner.svg",
        "assets/astra/section-01-dark.svg",
        "assets/astra/section-01.svg",
        "assets/astra/study.svg",
        "assets/astra/tab-cli.svg",
        "assets/astra/nested-icon.svg",
    ):
        write_file(root / svg, SVG_MINIMAL)
    # SVG referencing another allowed SVG indirectly
    write_file(
        root / "assets/astra/workflow.svg",
        '<svg xmlns="http://www.w3.org/2000/svg"><image href="nested-icon.svg"/></svg>\n',
    )
    # Extraneous files that must NEVER be packaged
    write_file(root / "assets/astra/avatar.svg", SVG_MINIMAL)
    write_file(root / "assets/astra/banner.png", b"\x89PNG\r\n\x1a\nfake")
    write_file(root / "assets/astra/regression-flow.svg", SVG_MINIMAL)
    write_file(root / "docs/releasing.md", "# Releasing\n")
    write_file(root / f"{evidence_dir}/unused.md", "# Unused\n")
    write_file(root / "src/main.rs", "fn main() {}\n")

    # Direct and indirect (plus cyclic) evidence files
    write_file(root / f"{evidence_dir}/interruptions.md", "# Interruptions\n")
    write_file(root / f"{evidence_dir}/lookup.md", "# Lookup\n")
    write_file(
        root / f"{evidence_dir}/study-5000.md",
        "# Study\n\nSee [interrupted](interruptions.md) and [supplement](supplement.md).\n",
    )
    write_file(
        root / f"{evidence_dir}/supplement.md",
        "# Supplement\n\nBack to [study](study-5000.md#results) and [interruptions](interruptions.md).\n",
    )

    if readme is None:
        readme = (
            '<img src="assets/astra/banner.svg" width="100%" alt="banner">\n\n'
            '<picture>'
            '<source media="(prefers-color-scheme: dark)" srcset="assets/astra/section-01-dark.svg 1x, assets/astra/workflow.svg 2x">'
            '<img src="assets/astra/section-01.svg" alt="section">'
            '</picture>\n\n'
            f'Read the [study]({evidence_dir}/study-5000.md "Full study") and [lookup][lk].\n\n'
            '[![CLI](assets/astra/tab-cli.svg)](https://github.com/z70s/braindead/releases)\n\n'
            '![Chart](assets/astra/study.svg?raw=true)\n\n'
            '```md\n'
            '![fake](assets/astra/avatar.svg)\n'
            '[not-packaged](src/main.rs)\n'
            '```\n\n'
            'Inline code `[also-ignored](docs/releasing.md)` and `<img src="assets/astra/banner.png">`.\n\n'
            '<!-- <img src="assets/astra/regression-flow.svg"> [ignored](docs/evidence/unused.md) -->\n\n'
            '[Apache 2.0](LICENSE) · [Notices](THIRD_PARTY_NOTICES.txt) · [Anchor](#top)\n\n'
            f'[lk]: {evidence_dir}/lookup.md\n'
        )
    write_file(root / "README.md", readme)
    return root


class PackageDiscoveryTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)

    def test_real_repo_inputs_and_excludes_extraneous_assets(self) -> None:
        version = package.verify_inputs(package.ROOT, None)
        files = package.collect_package_files(package.ROOT)
        self.assertRegex(version, package.SEMVER)
        for core in package.CORE_DOCS:
            self.assertIn(core, files)
        for guide in package.SETUP_GUIDES:
            self.assertIn(guide, files, "The offline setup guides must be reachable from README.md")
        self.assertIn("assets/astra/banner.svg", files)
        self.assertGreater(len(files), 7)
        for extraneous in (
            "assets/astra/avatar.svg",
            "assets/astra/banner.png",
            "assets/astra/regression-flow.svg",
            "docs/releasing.md",
            "docs/brand.md",
        ):
            self.assertNotIn(extraneous, files)

    def test_direct_and_indirect_svgs_and_evidence_collected_without_extras(self) -> None:
        for evidence_dir in ("docs/evidence", "evidence"):
            with self.subTest(evidence_dir=evidence_dir):
                repo = make_synthetic_repo(self.work / evidence_dir.replace("/", "_"), evidence_dir=evidence_dir)
                self.assertEqual(package.verify_inputs(repo, "v1.0.0"), "1.0.0")
                files = package.collect_package_files(repo)
                expected = (
                    *package.CORE_DOCS,
                    "assets/astra/banner.svg",
                    "assets/astra/nested-icon.svg",
                    "assets/astra/section-01-dark.svg",
                    "assets/astra/section-01.svg",
                    "assets/astra/study.svg",
                    "assets/astra/tab-cli.svg",
                    "assets/astra/workflow.svg",
                    f"{evidence_dir}/interruptions.md",
                    f"{evidence_dir}/lookup.md",
                    f"{evidence_dir}/study-5000.md",
                    f"{evidence_dir}/supplement.md",
                )
                self.assertEqual(files, expected)

    def test_only_linked_approved_setup_guides_are_included(self) -> None:
        repo = make_synthetic_repo(
            self.work / "local-guides",
            readme='![banner](assets/astra/banner.svg)\n[Install](docs/hooks.md#install)\n',
        )
        write_file(repo / "docs/hooks.md", "[Workflow](workflow.md)\n")
        write_file(repo / "docs/workflow.md", "[Install](hooks.md)\n")
        write_file(repo / "docs/playtest.md", "# Playtests\n")
        files = package.collect_package_files(repo)
        self.assertIn("docs/hooks.md", files)
        self.assertIn("docs/workflow.md", files)
        self.assertNotIn("docs/playtest.md", files)
        write_file(repo / "docs/hooks.md", "[Other](releasing.md)\n")
        with self.assertRaisesRegex(package.PackageError, "disallowed local path"):
            package.collect_package_files(repo)

    def test_requires_banner_svg_reference(self) -> None:
        repo = make_synthetic_repo(
            self.work / "no-banner",
            readme='<img src="assets/astra/study.svg" alt="study">\n',
        )
        with self.assertRaisesRegex(package.PackageError, r"assets/astra/banner\.svg"):
            package.collect_package_files(repo)

    def test_rejects_disallowed_directories_and_extensions(self) -> None:
        bad_links = [
            ("arbitrary src dir", "[code](src/main.rs)"),
            ("non-evidence docs", "[rel](docs/releasing.md)"),
            ("root Cargo.toml", "[manifest](Cargo.toml)"),
            ("non-svg in assets", '<img src="assets/astra/banner.png">'),
            ("non-md in evidence", "[raw](docs/evidence/raw.json)"),
            ("directory link", "[dir](docs/evidence/)"),
            ("traversal escape", "[escape](../outside.md)"),
            ("absolute path", '<img src="/assets/astra/banner.svg">'),
            ("windows drive path", '<img src="C:/assets/astra/banner.svg">'),
            ("backslash path", '<img src="assets\\astra\\banner.svg">'),
            ("file uri", "[uri](file:///etc/passwd)"),
            ("protocol relative", '<img src="//example.com/banner.svg">'),
            ("hidden segment", '<img src="assets/.hidden/banner.svg">'),
            ("windows reserved name", '<img src="assets/astra/nul.svg">'),
        ]
        for label, snippet in bad_links:
            with self.subTest(case=label):
                repo = make_synthetic_repo(
                    self.work / label.replace(" ", "_"),
                    readme=f'<img src="assets/astra/banner.svg">\n{snippet}\n',
                )
                write_file(repo / "docs/evidence/raw.json", "{}\n")
                write_file(repo / "assets/.hidden/banner.svg", SVG_MINIMAL)
                with self.assertRaises(package.PackageError):
                    package.collect_package_files(repo)

    def test_rejects_indirect_disallowed_reference_in_evidence_and_svg(self) -> None:
        repo_md = make_synthetic_repo(
            self.work / "bad_indirect_md",
            readme='<img src="assets/astra/banner.svg">\n[study](docs/evidence/study-5000.md)\n',
        )
        write_file(repo_md / "docs/evidence/study-5000.md", "[bad](../releasing.md)\n")
        with self.assertRaisesRegex(package.PackageError, "disallowed local path"):
            package.collect_package_files(repo_md)

        repo_svg = make_synthetic_repo(
            self.work / "bad_indirect_svg",
            readme='<img src="assets/astra/banner.svg">\n<img src="assets/astra/workflow.svg">\n',
        )
        write_file(
            repo_svg / "assets/astra/workflow.svg",
            '<svg xmlns="http://www.w3.org/2000/svg"><image href="banner.png"/></svg>\n',
        )
        with self.assertRaisesRegex(package.PackageError, "disallowed local path"):
            package.collect_package_files(repo_svg)

    def test_rejects_case_mismatch_and_invalid_svg_and_missing_indirect_file(self) -> None:
        repo_case = make_synthetic_repo(
            self.work / "case_mismatch",
            readme='<img src="assets/astra/Banner.svg">\n',
        )
        with self.assertRaisesRegex(package.PackageError, "missing or case-mismatched"):
            package.collect_package_files(repo_case)

        repo_xml = make_synthetic_repo(self.work / "bad_xml")
        write_file(repo_xml / "assets/astra/study.svg", "<svg><broken></svg>")
        with self.assertRaisesRegex(package.PackageError, "invalid SVG XML"):
            package.collect_package_files(repo_xml)

        repo_missing = make_synthetic_repo(self.work / "missing_indirect")
        (repo_missing / "docs/evidence/supplement.md").unlink()
        with self.assertRaisesRegex(package.PackageError, "missing"):
            package.collect_package_files(repo_missing)

    def test_rejects_symlink_in_package_tree(self) -> None:
        repo = make_synthetic_repo(self.work / "symlink_guard")
        banner = repo / "assets/astra/banner.svg"
        orig_is_symlink = Path.is_symlink

        def fake_is_symlink(self_path: Path) -> bool:
            if self_path == banner:
                return True
            return orig_is_symlink(self_path)

        with mock.patch.object(Path, "is_symlink", fake_is_symlink):
            with self.assertRaisesRegex(package.PackageError, "symlink"):
                package.collect_package_files(repo)

    def test_verifies_notices_versions_tags_and_manifest(self) -> None:
        stale = make_synthetic_repo(self.work / "stale_notices", version="1.0.0", notices_version="0.9.0")
        with self.assertRaisesRegex(package.PackageError, "THIRD_PARTY_NOTICES.txt"):
            package.verify_inputs(stale, "v1.0.0")

        ok_repo = make_synthetic_repo(self.work / "tag_check", version="1.0.0")
        self.assertEqual(package.verify_inputs(ok_repo, "refs/tags/v1.0.0"), "1.0.0")
        with self.assertRaisesRegex(package.PackageError, "tag"):
            package.verify_inputs(ok_repo, "v0.9.0")

        bad_manifest = make_synthetic_repo(self.work / "bad_manifest", version="1.0.0")
        plugin = json.loads((bad_manifest / "renium-plugin.json").read_text(encoding="utf-8"))
        plugin["guide"] = "OTHER.md"
        write_file(bad_manifest / "renium-plugin.json", json.dumps(plugin))
        with self.assertRaisesRegex(package.PackageError, "plugin manifest"):
            package.verify_inputs(bad_manifest, None)


class PackageAllPlatformsTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.repo = make_synthetic_repo(self.work / "repo")
        self.binary = write_file(self.work / "fake-binary", b"fake-braindead-binary")
        self.out = self.work / "dist"
        self.out.mkdir()

    def test_packages_all_four_platforms_without_touching_previous_releases(self) -> None:
        old_archive = write_file(self.out / "braindead-0.9.0-windows-x64.zip", b"old-release-bytes")
        old_sha = write_file(self.out / "braindead-0.9.0-windows-x64.zip.sha256", b"deadbeef  old\n")

        expected_docs = package.collect_package_files(self.repo)
        targets = [
            ("x86_64-pc-windows-msvc", "braindead-1.0.0-windows-x64.zip", "braindead.exe", "zip"),
            ("aarch64-apple-darwin", "braindead-1.0.0-macos-arm64.tar.gz", "braindead", "tar.gz"),
            ("x86_64-apple-darwin", "braindead-1.0.0-macos-x64.tar.gz", "braindead", "tar.gz"),
            ("x86_64-unknown-linux-musl", "braindead-1.0.0-linux-x64.tar.gz", "braindead", "tar.gz"),
        ]

        with mock.patch.dict(os.environ, {"SOURCE_DATE_EPOCH": "1700000000"}):
            for target, expected_archive, expected_exe, fmt in targets:
                with self.subTest(target=target):
                    with contextlib.redirect_stdout(io.StringIO()):
                        rc = package.main(
                            [
                                "--root",
                                str(self.repo),
                                "--target",
                                target,
                                "--binary",
                                str(self.binary),
                                "--out",
                                str(self.out),
                                "--tag",
                                "v1.0.0",
                            ]
                        )
                    self.assertEqual(rc, 0)
                    archive = self.out / expected_archive
                    sha_file = self.out / (expected_archive + ".sha256")
                    self.assertTrue(archive.is_file())
                    self.assertEqual(
                        sha_file.read_text(encoding="utf-8"),
                        f"{package.sha256(archive)}  {archive.name}\n",
                    )

                    expected_names = sorted((expected_exe, *expected_docs))
                    if fmt == "zip":
                        with zipfile.ZipFile(archive) as zf:
                            infos = zf.infolist()
                            self.assertEqual(sorted(i.orig_filename for i in infos), expected_names)
                            by_name = {i.orig_filename: i for i in infos}
                            self.assertTrue(all("\\" not in i.orig_filename for i in infos))
                            self.assertTrue(bool((by_name[expected_exe].external_attr >> 16) & stat.S_IXUSR))
                            self.assertTrue(
                                all(not ((by_name[n].external_attr >> 16) & 0o111) for n in expected_docs)
                            )
                    else:
                        with tarfile.open(archive, "r:gz") as tf:
                            members = tf.getmembers()
                            self.assertEqual(sorted(m.name for m in members), expected_names)
                            by_name = {m.name: m for m in members}
                            self.assertTrue(all(m.isfile() and "\\" not in m.name for m in members))
                            self.assertTrue(bool(by_name[expected_exe].mode & stat.S_IXUSR))
                            self.assertTrue(all(not (by_name[n].mode & 0o111) for n in expected_docs))

        # Earlier archives remain completely untouched.
        self.assertEqual(old_archive.read_bytes(), b"old-release-bytes")
        self.assertEqual(old_sha.read_bytes(), b"deadbeef  old\n")

    def test_rejects_empty_binary(self) -> None:
        empty = write_file(self.work / "empty-bin", b"")
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            rc = package.main(
                [
                    "--root",
                    str(self.repo),
                    "--target",
                    "x86_64-unknown-linux-musl",
                    "--binary",
                    str(empty),
                    "--out",
                    str(self.out),
                ]
            )
        self.assertEqual(rc, 1)
        self.assertIn("binary not found or empty", err.getvalue())

    def test_workflows_preserve_release_gates_and_remove_hardcoded_seven_files(self) -> None:
        ci = (package.ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        release = (package.ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")

        self.assertIn("fail-fast: false", ci)
        self.assertIn("scripts/verify-install.py --out dist", ci)
        self.assertIn("scripts/notices.py --check", ci)
        self.assertNotIn("printf '%s\\n' AGENTS.md LICENSE README.md", ci)

        self.assertIn("fail-fast: false", release)
        self.assertNotIn("fail-fast: true", release)
        self.assertIn("workflow_dispatch:", release)
        self.assertIn("git merge-base --is-ancestor HEAD origin/main", release)
        self.assertIn("scripts/notices.py --check", release)
        self.assertIn("discover -s scripts -p 'test_*.py'", release)
        self.assertIn("--draft --verify-tag", release)


if __name__ == "__main__":
    unittest.main()
