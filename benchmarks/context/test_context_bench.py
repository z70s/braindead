"""Synthetic regression tests for the context benchmark. No CLI or tokenizer required."""
import json
import unittest
from types import SimpleNamespace
from unittest.mock import Mock

if __package__:
    from .context_bench import Agent, fingerprint
else:
    from context_bench import Agent, fingerprint


NOTE = "p-1111111111111111"
OTHER = "p-2222222222222222"
LINK = "p-3333333333333333"
SHOP = "src/Shop.luau"
MAIN = "src/Main.luau"
TEXT = (f"Shop rule  [project/rule]  {NOTE}\n"
        f"  {SHOP}  (changed)\n  Related: {LINK}\n  Check stock.\n\n"
        f"Other rule  [project/rule]  {OTHER}\n  {MAIN}  (current)\n  Log purchases.\n")


class AgentTests(unittest.TestCase):
    def setUp(self):
        cli = Mock()
        cli.game.rglob.return_value = []
        ids = {"note": NOTE, "other": OTHER, "link": LINK}
        self.agent = Agent("candidate", cli, ids, {}, SimpleNamespace(call_overhead=0))
        self.agent.sources = [SHOP, MAIN]
        self.agent.calls, self.agent.seen = [], []

    def show(self, kind, output):
        text = output if isinstance(output, str) else json.dumps(output)
        self.agent.record(kind, f"braindead {kind}", 0, text, "", 0, memory=True)

    def test_text_counts_result_headers_only(self):
        self.show("context", TEXT)
        self.assertEqual(self.agent.surfaced_ids(), [NOTE, OTHER])

    def test_text_status_belongs_to_the_result_header(self):
        self.show("context", TEXT)
        for key in ("note", "link", "other"):
            with self.subTest(key=key):
                fact = {"note": key, "words": ["changed"]}
                self.assertEqual(self.agent.status_ok(fact), key == "note")

    def test_json_results_exclude_links_and_next_hints(self):
        self.show("brief", {"next": [f"get --id {OTHER}"]})
        self.assertEqual(self.agent.surfaced_ids(), [])
        self.show("brief", {"memories": [{"id": NOTE, "links": [LINK]}],
                            "tests": [{"id": OTHER}]})
        self.assertEqual(self.agent.surfaced_ids(), [NOTE, OTHER])
        self.show("search", {"results": [{"id": OTHER}, {"id": LINK}]})
        self.assertEqual(self.agent.surfaced_ids(), [NOTE, OTHER, LINK])

    def test_get_counts_only_the_requested_note(self):
        self.show("get", {"id": NOTE, "text": "Check stock.", "links": [LINK]})
        self.assertEqual(self.agent.surfaced_ids(), [NOTE])

    def test_nested_hints_supply_neither_results_nor_status(self):
        hint = {"id": LINK, "source_status": "changed"}
        self.show("brief", {"memories": [{"id": NOTE, "links": [hint]}],
                            "next": [{"id": OTHER, "source_status": "changed"}]})
        self.assertEqual(self.agent.surfaced_ids(), [NOTE])
        for key in ("link", "other"):
            self.assertFalse(self.agent.status_ok({"note": key, "words": ["changed"]}))

    def test_fetch_full_gets_missing_status_even_with_complete_text(self):
        note = {"id": NOTE, "text": "Check stock."}
        self.agent.notes = {"note": note}
        self.agent.fetched = set()
        self.show("brief", {"memories": [note]})
        response = json.dumps({**note, "source_status": "changed"})
        self.agent.cli.raw.return_value = (0, response, "", 0)
        fact = {"id": "stale", "origin": "status", "note": "note", "words": ["changed"]}
        self.agent.fetch_full({"facts": [fact]}, cap=2)
        self.agent.cli.raw.assert_called_once_with(["--json", "get", "--id", NOTE])
        self.assertTrue(self.agent.status_ok(fact))

    def test_covered_requires_the_entire_window_in_the_same_file(self):
        self.agent.windows = [(SHOP, 6, 9), (SHOP, 2, 5), (MAIN, 10, 12), (SHOP, 11, 12)]
        self.assertTrue(self.agent.covered(SHOP, 3, 7))
        self.assertFalse(self.agent.covered(SHOP, 3, 8))
        self.assertFalse(self.agent.covered(SHOP, 3, 10))

    def test_brief_locations_use_file_and_graph_paths_without_duplicates(self):
        self.show("brief", {
            "files": [{"path": SHOP, "symbols": [{"line": 7}], "remotes": [{"line": 8}],
                       "requires": [{"line": 2}]}],
            "graph": [{"from": SHOP, "line": 2}, {"from": MAIN, "line": 2}],
        })
        self.assertCountEqual(self.agent.brief_locations(),
                              [(SHOP, 7), (SHOP, 8), (SHOP, 2), (MAIN, 2)])


class FingerprintTests(unittest.TestCase):
    def test_tokenizer_total_matters_but_timing_and_generated_ids_do_not(self):
        def result(nid, ms, tokens):
            return fingerprint([{"id": "T1", "resolved": True, "total_tokens": 40,
                                 "tiktoken_total": tokens, "calls": [
                                     {"kind": "get", "command": f"get --id {nid}", "ms": ms}]}])

        self.assertEqual(result(NOTE, 1, 25), result(OTHER, 9, 25))
        self.assertNotEqual(result(NOTE, 1, 25), result(NOTE, 1, 26))


if __name__ == "__main__":
    unittest.main()
