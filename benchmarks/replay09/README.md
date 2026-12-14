# Context replay for 0.9

Compare a plain-text control with the published 0.8.0 CLI and a candidate using
the same [context-1 fixture and scoring rules](../context/README.md).
The 15 surviving Luau files, 25 synthetic notes, mutations, questions and
32 required facts are unchanged. This measures retrieval on a public
regression set. It cannot establish repair quality or typical billing.
See the [measured results](RESULTS.md) and [per-run counts](results.json).

## Reproduce

Use Python 3.10+ and `tiktoken` with `cl100k_base` (tested with 0.14.0).
The tokenizer may download its vocabulary on first use. To run offline,
point `TIKTOKEN_CACHE_DIR` at a populated cache. From the repository root,
substitute paths to trusted extracted binaries.

```sh
python -B benchmarks/replay09/run.py --baseline "$OLD" --candidate "$NEW" --repeat 3 --json local.json
python -B benchmarks/replay09/run.py --baseline "$OLD" --candidate "$NEW" --repeat 3 --max-source 3 --json excerpts.json
python -B -m unittest discover -s benchmarks/replay09
```

Omit `--candidate` to freeze a baseline before changing the product.
Each arm uses a fresh temporary game and home for each repetition. Both
CLI arms use the candidate workflow of the older context harness with
`brief --budget 900`. Local lookup goes directly to targeted symbol
searches after memory retrieval. Excerpts first tries up to three
`source` calls at locations provided by the brief before local lookup.
Both policies allow a second query and bounded `get` calls for missing
facts. These policies were evaluated separately in
[earlier releases](../context/RESULTS.md).

The direct control uses no executable. It models one line per note with
title, tags, full text, optional path and current file status. Setup
computes status by comparing the before and after sources. It simulates
case-insensitive whole-word grep for any query term over those lines.
The same fallback query, local code searches, read windows and stopping
rules apply. Grep returns full matching lines including their line
numbers. Other strategies for reading notes can have different costs.

## Read the report

- Each run records the common task prompt cost, command input and
  output costs including retries, errors, local calls and follow-ups.
  `total_per_success` divides the cost of **all** positive tasks by
  successes. `tool_per_success` excludes the common prompt. Setup, CLI
  root selection, provider framing, model responses and reasoning are
  excluded. Compare medians across repetitions. Generated IDs vary.
- Success requires all facts, including the correct status on a linked
  note when requested. As in the original harness, an oracle stops the
  scripted agent when the facts appear. Precision and recall are
  per-task means for distinct delivered notes. A line or note can be
  relevant even if another note already supplied a required fact.
- `no_new_fact` counts positive-task calls that supply no new required
  fact. These can still identify a useful follow-up. Exact duplicate
  commands within a task are reported separately. Both are diagnostics.
- The three unrelated queries have separate costs. Each requires a
  successful lookup with no notes and no forbidden decoy. For each CLI,
  `scope` also checks private and project notes in one game with both
  `brief` and `search`, then looks for their IDs or unique text in a
  second game under the same home. Expect all `own` values true and
  all `wrong_game` values false. These probes are outside the replay.
- `brief_hit` counts tokens in individual compact JSON note entries,
  excluding their enclosing object. `get_response` measures full
  successful `get` outputs during the replay. A null value means no such
  calls occurred. After scoring, `diagnostic_get` independently measures
  a full CLI response for each distinct relevant note. The diagnostic
  calls never supply replay facts or change the scored costs.

## Asset and style probes

```sh
python -B benchmarks/replay09/library_cost.py --candidate "$NEW" --json library.json
python -B benchmarks/replay09/summary.py local.json excerpts.json library.json results.json
```

In a new temporary home, the runner creates three original 16×16 PNG
tiles and three linked designs with palette, type, layout, interaction
and variant rules. It deletes the original paths after import. Only
Brightport is granted to a second initialized game. Frostgate remains
project-scoped, Clifftide private.

For each catalog and game it queries a shared term, an unrelated topic
and each individual name, then measures each detail lookup. The JSON
records input and output tokens per call, the sizes of individual
compact search hits, expected and actual matches, and the exit code.
Each forbidden detail call must produce the same not-found error as a
lookup of a missing ID, allowing the error to echo the ID supplied by
the caller. The four extra control calls have separate input and output
counts. Setup and grants are outside the 32 probes. Review the report
even on a nonzero exit. These are isolated
CLI costs with small synthetic metadata. They cannot establish semantic
matching quality or the cost of restoring a complex model.

The summary command checks that both replay policies used the same
fixture and binaries and that the catalog probes used that candidate.
It preserves the per-run counts and individual catalog probes while
omitting raw commands, machine paths and generated IDs.
