"""Exercise the trial protocol without Lune, Braindead or a tokenizer."""
import io
import json
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from subprocess import CompletedProcess
from tempfile import TemporaryDirectory
from unittest.mock import Mock, patch

if __package__:
    from . import trial
    from .score import score
else:
    import trial
    from score import score


MAIN = "src/Main.luau"


class RecordedExperimentTests(unittest.TestCase):
    def test_paired_runs_use_the_published_games_and_include_every_call(self):
        report = json.loads((trial.HERE / "results.json").read_bytes())
        digests = {name: trial.fixture_digest(trial.HERE / name) for name in trial.CASES}
        pairs = {}
        for row in report["runs"] + report["follow_up"]:
            self.assertEqual(row["digest"], digests[row["case"]])
            self.assertEqual(row["calls"], len(row["steps"]))
            self.assertLessEqual(row["calls"], report["action_limit"])
            self.assertEqual(row["input"], sum(step[1] for step in row["steps"]))
            self.assertEqual(row["output"], sum(step[2] for step in row["steps"]))
            self.assertEqual(row["total"], row["input"] + row["output"])
            self.assertEqual(row["attempts"], sum(step[0] == "fix" for step in row["steps"]))
            if row["solved"]:
                self.assertEqual(row["steps"][-1][0], "fix")
        for row in report["runs"]:
            pair = (row["case"], row["model"], row["policy"])
            pairs.setdefault(pair, []).append(row["arm"])
        self.assertEqual(len(pairs), 12)
        for arms in pairs.values():
            self.assertCountEqual(arms, ["local", "brief"])


class TrialTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name) / "trial"
        self.main = self.folder / "game" / MAIN
        self.main.parent.mkdir(parents=True)
        self.main.write_text("return 0\n", encoding="utf-8")
        self.log = self.folder / "calls.jsonl"
        self.process = Mock()

    def start(self, arm="local", limit=trial.LIMIT):
        meta = dict(case="sample", arm=arm, digest="test", binary_sha256=None,
                    binary="cli" if arm == "brief" else None, query="repair", limit=limit)
        (self.folder / "meta.json").write_text(json.dumps(meta), encoding="utf-8")

    def calls(self):
        return [json.loads(line) for line in self.log.read_bytes().splitlines()]

    def ask(self, *args):
        with patch.object(trial, "RUNS", self.folder.parent), patch.object(trial.sp, "run", self.process):
            with redirect_stdout(io.StringIO()) as output:
                trial.ask(self.folder.name, *args)
        call = self.calls()[-1]
        self.assertEqual(call["output"], output.getvalue())
        return call

    def test_invalid_second_edit_leaves_both_files_untouched(self):
        self.start()
        other = self.main.with_name("Other.luau")
        other.write_bytes(b"return 2\n")
        before = self.main.read_bytes()
        call = self.ask("fix", MAIN, "1", "0", "1", "src/Other.luau", "1", "3", "4")
        self.assertTrue(call["error"])
        self.assertEqual(self.main.read_bytes(), before)
        self.assertEqual(other.read_bytes(), b"return 2\n")
        self.process.assert_not_called()

    def test_failed_edit_is_retained_and_retries_are_scored_until_success(self):
        self.start()
        self.process.side_effect = [
            CompletedProcess([], 1, stderr=b"wrong value"), CompletedProcess([], 0)
        ]
        failed = self.ask("fix", MAIN, "1", "0", "1")
        self.assertFalse(failed["pass"])
        self.assertIn("wrong value", failed["output"])
        self.assertEqual(self.ask("read", MAIN)["output"], "1 return 1\n")
        self.assertTrue(self.ask("fix", MAIN, "1", "1", "2")["pass"])
        with self.assertRaisesRegex(ValueError, "Trial ended"):
            self.ask("list")
        result = score(self.folder, str)
        self.assertTrue(result["solved"])
        self.assertEqual((result["calls"], result["attempts"], result["errors"]), (3, 2, 0))
        for field, key in (("input", "command"), ("output", "output")):
            self.assertEqual(result[field], sum(len(c[key]) for c in self.calls()))
        self.assertEqual(result["total"], result["input"] + result["output"])

    def test_denied_calls_count_toward_limit(self):
        self.start(limit=2)
        (self.folder / "outside.luau").write_bytes(b"private")
        denied = self.ask("read", "../outside.luau")
        self.assertTrue(denied["error"])
        self.assertNotIn("private", denied["output"])
        self.assertTrue(self.ask("bd", "brief")["error"])
        with self.assertRaisesRegex(ValueError, "Trial ended"):
            self.ask("list")
        self.assertEqual(score(self.folder, str)["errors"], 2)
        self.process.assert_not_called()

    def test_brief_must_come_first_and_cannot_change_root(self):
        self.start("brief")
        for args in [("list",), ("bd", "brief", "--query", "other", "--budget", "900")]:
            with self.assertRaisesRegex(ValueError, "prescribed brief"):
                self.ask(*args)
        self.assertFalse(self.log.exists())
        self.process.return_value = CompletedProcess([], 0, stdout=b"{}\n")
        brief = self.ask("bd", "brief", "--query", "repair", "--budget", "900")
        self.assertEqual(brief["output"], "{}\n")
        for override in [("--root", ".."), ("--root=..",)]:
            self.assertTrue(self.ask("bd", "search", *override)["error"])
        self.process.assert_called_once()
        self.assertEqual(self.process.call_args.args[0][1:3], ["--root", str(self.folder / "game")])
