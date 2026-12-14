"""Standard-library tests for the three-arm replay."""
import tempfile
from pathlib import Path
import unittest
from unittest.mock import patch

if __package__:
    from . import library_cost, run, summary
else:
    import library_cost
    import run
    import summary


class ReplayTests(unittest.TestCase):
    def setUp(self):
        self.mem, self.tasks, self.src, _, _ = run.ctx.load_fixture("v1")
        encoding = patch.object(run.ctx, "_ENC", type("Counter", (), {"encode": staticmethod(list)}))
        encoding.start()
        self.addCleanup(encoding.stop)

    def test_direct_is_offline_and_scores_only_matching_rows(self):
        with patch.object(run.ctx.Cli, "raw", side_effect=AssertionError):
            result = run.replay(None, self.mem, self.tasks, self.src, run.POLICY)
        summary = result["summary"]
        self.assertEqual(summary["solved"], 10)
        self.assertLess(summary["negatives_empty"], summary["negatives"])
        self.assertEqual(summary["recall"], 1.0)
        self.assertIsNone(result["scope"])
        self.assertIsNone(result["diagnostic_get"])
        first = result["tasks"][0]
        self.assertIn("receipt_rule", first["surfaced"])
        self.assertNotIn("music_decoy", first["surfaced"])
        self.assertTrue(all(c["kind"] in {"notes", "grep", "read"} for t in result["tasks"]
                            for c in t["calls"]))

    def test_failed_calls_and_unresolved_tasks_cost_tokens(self):
        call = dict(command="get", exit=1, kind="get", in_tiktoken=12, out_tiktoken=17, new_facts=[])
        task = dict(prompt=5, kind="positive", resolved=False, calls=[call], n_calls=1,
                    precision=0, recall=0)
        self.assertIsNone(run.measure([task])["total_per_success"])
        solved = dict(task, resolved=True, calls=[dict(call, exit=0, new_facts=["code"])])
        summary = run.measure([task, solved])
        self.assertEqual(summary["total_per_success"], 68)
        self.assertEqual(summary["tool_per_success"], 58)
        self.assertEqual(summary["failed_calls"], 1)
        self.assertEqual(summary["no_new_fact"], 1)

    def test_negative_cannot_pass_on_cli_failure(self):
        with tempfile.TemporaryDirectory() as folder:
            cli = run.ctx.Cli(None, Path(folder), {})
            agent = run.Replay("candidate", cli, {}, {}, run.SimpleNamespace(**run.POLICY))
            control = next(t for t in self.tasks if t["kind"] == "negative")
            with patch.object(cli, "raw", return_value=(1, "", "error", 0)):
                row = agent.run(control)
            self.assertFalse(row["resolved"])
            self.assertGreater(row["tiktoken_total"], 0)

    def test_summary_does_not_mix_builds_or_policies(self):
        arm = dict(binary=dict(sha256="123"), runs=[])
        local = dict(fixture="context-1", sha256="fixture", encoding="cl100k_base",
                     arms=dict(candidate=arm), policy=dict(max_source=0))
        excerpts = dict(local, policy=dict(max_source=3))
        library = dict(sha256="123", encoding="cl100k_base", calls=[])
        self.assertEqual(summary.summarize(local, excerpts, library)["catalog"], [])
        with self.assertRaises(ValueError):
            summary.summarize(local, excerpts, dict(library, sha256="456"))
        with self.assertRaises(ValueError):
            summary.summarize(local, local, library)

    def test_asset_search_and_detail_require_scope_and_valid_responses(self):
        cli = run.ctx.Cli(None, Path("other"), {})
        ids = {"Alpha": "a-01", "Beta": "a-02"}

        def probe(code, body, expected, detail=False):
            with patch.object(cli, "raw", return_value=(code, body, "", 0)):
                return library_cost.probe(cli, "asset", ids, "Beta" if detail else "Alpha",
                                          expected, detail=detail, hidden=["Beta"])

        row = probe(0, '{"items":[{"id":"a-01"}]}', ["Alpha"])
        self.assertTrue(row["passed"])
        self.assertEqual(len(row["hit_tokens"]), 1)
        self.assertLess(row["hit_tokens"][0], row["output"])
        self.assertFalse(probe(1, "denied", [], detail=True)["passed"])
        self.assertFalse(probe(-1, "timeout", [], detail=True)["passed"])
        self.assertFalse(probe(0, "{}", [])["passed"])
        self.assertFalse(probe(0, '{"items":[],"hint":"a-02"}', [])["passed"])
        self.assertFalse(probe(0, '{"id":"a-02"}', [], detail=True)["passed"])

    def test_denial_is_indistinguishable_from_a_missing_id(self):
        cli = run.ctx.Cli(None, Path("other"), {})
        ids = {"Alpha": "a-01", "Beta": "a-02"}

        def result(message):
            replies = [(1, "", message, 0), (1, "", "Asset a-00 not found", 0)]
            with patch.object(cli, "raw", side_effect=replies):
                return library_cost.probe(cli, "asset", ids, "Beta", [], detail=True,
                                          hidden=["Alpha", "Beta"])

        row = result("Asset a-02 not found")
        self.assertTrue(row["passed"])
        self.assertGreater(row["control_output"], 0)
        self.assertFalse(result("Asset a-02 access denied")["passed"])
        self.assertTrue(result("Asset a-02 not found, see a-01")["leaked"])
        self.assertTrue(result("Asset a-02 not found, see Beta")["leaked"])


if __name__ == "__main__":
    unittest.main()
