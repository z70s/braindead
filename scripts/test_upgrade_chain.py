"""Offline checks for the upgrade chain arguments and helpers in test-upgrade.py."""

import contextlib
import importlib
import io
import os
from pathlib import Path
import struct
import tempfile
import unittest
import zlib

upgrade = importlib.import_module("test-upgrade")


class ChainTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.bins = {}
        for version in upgrade.SCHEMAS:
            path = self.work / f"braindead-{version}"
            path.write_bytes(b"test executable")
            path.chmod(0o755)
            self.bins[version] = path

    def argv(self, last, *extra):
        names = list(upgrade.SCHEMAS)
        chosen = names[:names.index(last) + 1]
        args = [part for v in chosen for part in (upgrade.flag(v), str(self.bins[v]))]
        return args + list(extra)

    def rejects(self, argv, message):
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as caught:
            upgrade.releases(argv)
        self.assertEqual(caught.exception.code, 2)
        self.assertIn(message, stderr.getvalue())

    def test_flags_follow_release_order(self):
        self.assertEqual(
            [upgrade.flag(v) for v in upgrade.SCHEMAS],
            ["--v03", "--v04", "--v05", "--v06", "--v07", "--v08", "--v09", "--v10", "--v11"],
        )
        names = list(upgrade.SCHEMAS)
        for version, previous in upgrade.REQUIRES.items():
            self.assertEqual(names.index(version), names.index(previous) + 1)
        self.assertEqual(upgrade.CANDIDATE, names[-1])
        self.assertLessEqual(set(upgrade.LIBRARY), set(upgrade.TRACED))

    def test_published_releases_keep_historical_schema(self):
        paths, schemas = upgrade.releases(self.argv("1.0.0"))
        self.assertEqual(list(paths), list(upgrade.SCHEMAS)[:-1])
        self.assertEqual(schemas["0.9.0"], 4)
        self.assertEqual(schemas["1.0.0"], 5)
        self.assertIsNone(upgrade.SCHEMAS[upgrade.CANDIDATE])

    def test_candidate_schema_comes_from_source(self):
        _, schemas = upgrade.releases(self.argv("1.1.0"))
        self.assertEqual(schemas["1.1.0"], upgrade.source_schema())
        _, schemas = upgrade.releases(self.argv("1.1.0", "--v11-schema", "7"))
        self.assertEqual(schemas["1.1.0"], 7)
        self.assertIsNone(upgrade.SCHEMAS["1.1.0"], "Parsing must not change the defaults")

    def test_each_stage_needs_the_real_previous_release(self):
        base = self.argv("0.8.0")
        self.rejects(base + ["--v10", str(self.bins["1.0.0"])], "--v10 requires --v09")
        self.rejects(self.argv("0.9.0") + ["--v11", str(self.bins["1.1.0"])],
                     "--v11 requires --v10")
        self.rejects(self.argv("0.6.0") + ["--v08", str(self.bins["0.8.0"])],
                     "--v08 requires --v07")

    def test_schema_options(self):
        self.rejects(self.argv("1.0.0", "--v11-schema", "5"), "--v11-schema requires --v11")
        self.rejects(self.argv("1.1.0", "--v11-schema", "4"), "older than the 1.0.0 schema")
        self.rejects(self.argv("0.9.0", "--v10-schema", "5"), "--v10-schema requires --v10")
        self.rejects(self.argv("1.0.0", "--v10-schema", "4"), "invalid choice")
        _, schemas = upgrade.releases(self.argv("1.0.0", "--v10-schema", "5"))
        self.assertEqual(schemas["1.0.0"], 5)
        _, schemas = upgrade.releases(self.argv("0.9.0", "--v09-schema", "4"))
        self.assertEqual(schemas["0.9.0"], 4)
        self.rejects(self.argv("0.8.0", "--v09-schema", "4"), "--v09-schema requires --v09")
        self.rejects(self.argv("0.9.0", "--v09-schema", "5"), "invalid choice")

    def test_directory_selects_platform_binary(self):
        folder = self.work / "Braindead"
        folder.mkdir()
        exe = folder / ("braindead.exe" if os.name == "nt" else "braindead")
        exe.write_bytes(b"test executable")
        exe.chmod(0o755)
        argv = self.argv("0.6.0")
        argv[argv.index("--v06") + 1] = str(folder)
        paths, _ = upgrade.releases(argv)
        self.assertEqual(paths["0.6.0"], exe.resolve())
        self.rejects(self.argv("0.5.0") + ["--v06", str(self.work / "missing")],
                     "Cannot execute 0.6.0 binary")

    def test_source_schema_requires_one_constant(self):
        source = self.work / "index.rs"
        source.write_text("const OTHER: u32 = 1;\nconst SCHEMA: u32 = 5;\n", encoding="utf-8")
        self.assertEqual(upgrade.source_schema(source), 5)
        for text in ("", "const SCHEMA: u32 = 4;\nconst SCHEMA: u32 = 5;\n"):
            source.write_text(text, encoding="utf-8")
            with self.assertRaises(ValueError):
                upgrade.source_schema(source)

    def test_png_fixture_is_valid_and_distinct(self):
        data = upgrade.png((0, 170, 187))
        self.assertTrue(data.startswith(b"\x89PNG\r\n\x1a\n"))
        chunks, offset = {}, 8
        while offset < len(data):
            (length,) = struct.unpack(">I", data[offset:offset + 4])
            kind = data[offset + 4:offset + 8]
            body = data[offset + 8:offset + 8 + length]
            (crc,) = struct.unpack(">I", data[offset + 8 + length:offset + 12 + length])
            self.assertEqual(crc, zlib.crc32(kind + body) & 0xFFFFFFFF)
            chunks[kind] = body
            offset += 12 + length
        self.assertEqual(list(chunks), [b"IHDR", b"IDAT", b"IEND"])
        width, height = struct.unpack(">II", chunks[b"IHDR"][:8])
        self.assertEqual(len(zlib.decompress(chunks[b"IDAT"])), height * (1 + width * 4))
        self.assertNotEqual(data, upgrade.png((17, 204, 170)))
        self.assertEqual(data, upgrade.png((0, 170, 187)))

    def test_pick_ignores_fields_a_release_lacks(self):
        record = {"id": "asset-1", "name": "Ticket", "extra": True}
        self.assertEqual(upgrade.pick(record, ("id", "style", "name")),
                         {"id": "asset-1", "name": "Ticket"})


if __name__ == "__main__":
    unittest.main()
