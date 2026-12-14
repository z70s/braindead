"""Protocol checks without a CLI, Lune installation or tokenizer."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

if __package__:
    from . import games, run, summarize
else:
    import games
    import run
    import summarize


class Games(unittest.TestCase):
    def test_all_mutations_and_paths(self):
        for case in games.GAMES:
            spec = games.build(case)
            self.assertEqual(len(spec["files"]), 77)
            self.assertEqual(len(spec["notes"]), 11)
            for note in spec["notes"]:
                self.assertIn(note["path"], spec["files"])
            variants = list(games.mutants(spec))
            self.assertEqual(len({games.digest(v) for v in variants}), 7)
            expected = {e[0] for e in spec["edits"]}
            self.assertEqual({k for k, v in variants[-1].items() if v != spec["files"][k]}, expected)
            self.assertEqual(len(expected), 3)
            self.assertEqual(games.digest(spec), games.digest(games.build(case)))

    def test_local_trial_and_limits(self):
        with tempfile.TemporaryDirectory() as temp, patch.object(run, "RUNS", Path(temp)):
            with patch.object(run, "checks", return_value=(False, "FAIL check:123")), patch("builtins.print"):
                run.prepare("AL")
                with self.assertRaises(ValueError):
                    run.prepare("AL")
                with self.assertRaises(ValueError):
                    run.prepare("../AL")
            folder = run.participant("AL") / "harbor"
            meta = json.loads((folder / "meta.json").read_bytes())
            with self.assertRaises(ValueError):
                run.act(folder, meta, "bd", ("brief",), [])
            _, result = run.act(folder, meta, "notes", ("BOAT",), [])
            self.assertIn("capacity", result)
            self.assertEqual(run.act(folder, meta, "notes", ("unrelated",), [])[1], "No matches")
            self.assertIn("No bd", run.prompt("AL"))
            self.assertEqual(run.prompt("AC").count("bd brief --query"), 2)
            with self.assertRaises(ValueError):
                run.ask("AL", "../caves", "notes")


class Accounting(unittest.TestCase):
    def test_published_runs_cover_all_models_arms_and_actions(self):
        report = json.loads((Path(__file__).parent / "results.json").read_bytes())
        self.assertEqual(report["encoding"], "cl100k_base")
        people = report["participants"]
        expected = [model + arm for model in run.MODELS for arm in run.ARMS]
        self.assertCountEqual([p["id"] for p in people], expected)
        for person in people:
            model, arm = person["id"]
            self.assertEqual(person["model"], run.MODELS[model])
            self.assertEqual(person["arm"], run.ARMS[arm])
            self.assertEqual([r["case"] for r in person["games"]], list(games.GAMES))
            observed = sum(person["overhead"].values())
            for row in person["games"]:
                self.assertEqual(row["fixture"], games.digest(games.build(row["case"])))
                if arm == "L":
                    self.assertIsNone(row["binary"])
                    self.assertIsNone(row["first_brief"])
                else:
                    self.assertRegex(row["binary"], r"^[0-9a-f]{64}$")
                    self.assertEqual(row["steps"][0][0], "bd")
                steps = row["steps"]
                self.assertLessEqual(len(steps), games.LIMIT)
                self.assertEqual(len(steps), row["calls"])
                self.assertEqual(sum(s[0] == "fix" for s in steps), row["attempts"])
                self.assertEqual(row["attempts"] - row["solved"], row["failed_fixes"])
                if row["solved"]:
                    self.assertEqual(steps[-1][0], "fix")
                for index, key in enumerate(("input", "output", "full_commands"), 1):
                    self.assertEqual(sum(step[index] for step in steps), row[key])
                self.assertEqual(row["total"], row["input"] + row["output"])
                observed += row["full_commands"] + row["output"]
            self.assertEqual(person["observed"], observed)
        for arm in run.ARMS.values():
            members = [p for p in people if p["arm"] == arm]
            self.assertEqual(report["totals"][arm], summarize.aggregate(members))

    def test_failures_followups_precision_and_success(self):
        spec = games.build("harbor")
        calls = [
            dict(action="bd", command=f'bd brief --query "{spec["query"]}" --budget 900',
                 output="src/server/Hold.luau src/server/Hold.luau src/server/Dispatch.luau\n",
                 error=False, **{"pass": False}),
            dict(action="read", command="read missing", output="Error\n", error=True, **{"pass": False}),
            dict(action="find", command="find anything", output="No matches\n", error=False, **{"pass": False}),
            dict(action="find", command="find anything", output="No matches\n", error=False, **{"pass": False}),
            dict(action="fix", command="fix a", output="FAIL\n", error=False, **{"pass": False}),
            dict(action="fix", command="fix b", output="PASS\n", error=False, **{"pass": True}),
        ]
        row = summarize.describe_calls(calls, spec, True, list, "cmd")
        self.assertEqual(row["first_brief"], dict(correct=1, returned=2, expected=3))
        self.assertEqual(row["input"], sum(len(c["command"]) for c in calls))
        self.assertEqual(row["output"], sum(len(c["output"]) for c in calls))
        self.assertEqual(row["full_commands"], row["input"] + 4 * len(calls))
        self.assertEqual((row["errors"], row["attempts"], row["failed_fixes"]), (1, 2, 1))
        self.assertEqual((row["repeats"], row["misses"], row["followups"]), (1, 2, 3))
        with self.assertRaises(ValueError):
            summarize.describe_calls(calls + calls, spec, True, list, "cmd")
        with self.assertRaises(ValueError):
            summarize.describe_calls(calls, spec, False, list, "cmd")
        failed = summarize.describe_calls(calls[:-1], spec, True, list, "cmd")
        failed.update(binary="a", restored=False)
        row.update(binary="a", restored=True)
        partial = summarize.aggregate([dict(games=[failed], observed=500)])
        self.assertIsNone(partial["per_success"])
        combined = summarize.aggregate([dict(games=[row, failed], observed=999)])
        self.assertEqual(combined["per_success"], row["total"] + failed["total"])
        self.assertEqual(combined["observed_per_success"], 999)
        self.assertEqual((combined["precision"], combined["recall"]), (0.5, 0.3333))


if __name__ == "__main__":
    unittest.main()
