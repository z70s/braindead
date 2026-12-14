# Braindead context-cost benchmark

Measures the cost of collecting facts for scripted Roblox tasks through
the baseline `context` and candidate `brief` CLIs. A task counts as solved
only when the agent has seen every required fact.
See [task-level results](RESULTS.md) for measured workflows.

## Run

The default run uses only the Python standard library. From the repository
root, set `OLD` and `NEW` to the baseline and candidate executables.

```sh
python benchmarks/context/context_bench.py \
  --baseline "$OLD" --candidate "$NEW" \
  --budget 900 --repeat 3 --json report.json
```

- `--json FILE` writes the full report. `--json -` prints the report to
  stdout as UTF-8 and sends the table to stderr.
- `--repeat N` runs each binary on N fresh games. See [Report](#report)
  for the per-run summaries and how to compare costs.
- `--validate-only` checks the fixture without running an executable.
- `--keep` keeps the temporary directories for inspection.
- `--tiktoken` adds optional `cl100k_base` counts. See [Cost](#cost).
- `--help` lists policy options. Each report records them in `meta.policy`.

Exit code 2 means a fixture problem, or a failed `init`, `save` or `link`
during setup. Failed calls during a task are recorded, not fatal.

## Isolation

Every binary gets its own temporary directory with a copy of the game, a
fresh `init`, and an absolute temporary `BRAINDEAD_HOME`. `HOME`,
`USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, `XDG_*`, `TEMP` and `TMP` point into
it. Only `PATH`, the Windows system variables, `LANG`, `LC_ALL` and
`BRAINDEAD_MOCK_DELEGATE` pass through. No real game, store or network is
used, and the directories are removed afterwards. The binaries still run with
your user permissions, so only run executables you trust.

## Files

| Path | Purpose |
|---|---|
| `context_bench.py` | Harness: setup, scripted agent, scoring, report |
| `fixtures/v1/game/src/` | Synthetic Luau game: 16 modules and scripts (one is deleted during setup) with services, remotes, a remote guard, config, client controllers |
| `fixtures/v1/memories.json` | 25 memories (rules, fixes, decisions, playtests, handoffs, tasks, knowledge, 2 global), 7 links and 3 file mutations |
| `fixtures/v1/tasks.json` | 10 positive tasks (5 English, 5 German) and 3 negative controls (2 English, 1 German) |

The game and all memories are invented. For each binary, the harness copies
the game, runs `init`, saves every memory in file order (`--path` where
given), adds the links and applies the mutations. The
mutations make two linked memories `changed` (a limit changed from 99 to 25,
an interval from 120 to 180) and one `unavailable` (its file is deleted and
replaced by a new module). The status each binary reports right after setup
is recorded in `meta.<tool>.setup_status`. This check is not counted.

## Tasks and success criteria

Each positive task has a prompt, a memory query, one reformulated query, the
identifiers an agent would grep for, the relevant memory keys and the
required facts. All criteria are identical for both tools.

- **memory** facts are exact phrases that occur only in memory text.
- **code** facts are exact phrases that occur only in the mutated sources.
- **status** facts require the target memory's own entry. In text, its
  header must identify the memory and the same blank-line-delimited block
  must contain a listed status word. In JSON, the word must appear in a
  field whose name contains `status`, `stale` or `state`. A true `stale`
  flag also counts. Word boundaries keep `unchanged` from matching `changed`.

Precision and recall count each delivered memory once per task. The harness
recognizes text result headers, top-level `get` objects and direct JSON rows
in `results`, `memories` or `tests`. IDs in links or hints can guide a later
`get`. They count only when the agent receives the entry itself.

Matching ignores case and collapses whitespace. It runs over every output the
agent read, including decoded JSON strings. Before any run, `validate_fixture`
checks that each memory fact exists in a memory and not in code, that each
code fact exists in the mutated code and not in a memory, that no fact is
part of the task text, that status words do not occur in the memory itself,
that links stay within one scope, and that every forbidden decoy exists. A
problem aborts the run.

| ID | Lang | Task | Needs |
|---|---|---|---|
| T01 | en | Gem packs granted twice, fix receipts | fix text beyond the 0.2.0 preview, linked rule, ledger code |
| T02 | de | PurchaseItem quantity limit | rule marked changed, cooldown, current limit in code |
| T03 | en | Session lock after teleports | decision with rejected alternative, linked playtest, timeout constant |
| T04 | de | Autosave interval and budget | fix marked changed, budget, current interval |
| T05 | en | Pet duplicated during shutdown | playtest, linked fix, linked handoff, guard in code |
| T06 | de | HUD round timer wrong | global knowledge, project fix, client calculation |
| T07 | en | Leaderboard note still valid? | note marked unavailable, its content, new module |
| T08 | de | EquipPet with pets not owned | rule, linked fix, ownership check |
| T09 | en | Continue daily reward streak | handoff with next action and blocker, reset constant |
| T10 | de | Server hangs on InvokeClient | global rule, project fix |
| N01 | en | Spatial voice chat | avoid music volume decoy |
| N02 | de | Immersive ads in the lobby | avoid lobby shop prompt decoy |
| N03 | en | Discord webhook for moderation logs | avoid analytics logging decoy |

A negative control passes when the first lookup omits the forbidden decoy
phrase. Other memories can still appear. Check each control's `surfaced`
list and call exit code to distinguish a successful lookup with no memories
from an unrelated result or a failed call.

## Scripted agent policy

The same caps and the same stop rule apply to both tools. The agent stops as
soon as every required fact has been shown. This stop check knows the
criteria, which makes the agent optimistic in the same way for both tools.
Negative controls run only the first memory lookup.

1. **First lookup.** The baseline runs `context --query Q --limit 5` in text
   mode unless `--baseline-format json` is set. The candidate runs
   `--json brief --query Q --budget 900`.
2. **Full memories.** While memory or status facts are missing, the agent
   tries `--json get --id ID` for up to 3 IDs in order of appearance. It
   fetches each ID at most once and skips complete text unless the task
   still needs that memory's status.
3. **One retry.** If memory or status facts are still missing, the baseline
   runs `search --query Q2 --limit 5` and the candidate runs another `brief`
   with the reformulated query. Each can make up to 2 more `get` calls.
4. **Code.** If code facts are missing, the candidate tries up to 3
   `--json source --path P --line N --limit 12` calls at distinct locations
   in existing files. Use `--max-source 0` to go straight to local lookup.
   Both workflows can then run a literal `grep -rnF TERM src` per task term
   (up to 20 lines) and read up to 3 windows of 30 lines starting 5 lines
   before a hit. Files named in memory output take priority.

The agent skips a source excerpt or local read only when previous excerpts
and reads together cover the entire requested range in the same file.
Partial overlap still costs a full call.

The `--root` argument is harness plumbing and is not counted. The agent is
assumed to work inside the game folder.

## Cost

The harness estimates **`ceil(UTF-8 bytes / 3)`** separately for the command
line and the combined stdout and stderr. With `--tiktoken`, the harness also
counts `cl100k_base` tokens if `tiktoken` is installed. It may download its
encoding on first use.

`--call-overhead N` adds N tokens to both cost totals for every call,
including local lookups, retries and failures. The default is 0. The
shared task prompt is excluded. The brief budget applies to output alone.

`tokens_per_resolved_task` divides the cost of all positive tasks, including
failures, by the number solved. `tokens_resolved_only` sums costs for solved
tasks. Compare individual task costs only when both tools solved the task.

## Report

The table, `summary.<tool>` and `tasks.<tool>[]` describe the first run.
The summary covers outcomes, costs, calls, local fallback, mean per-task
precision and recall against `relevant`, facts by origin and negative
controls. `brief_over_budget` counts successful briefs above the estimated
budget. `brief_over_budget_cl100k` checks the same limit with `cl100k_base`.
Task rows include each command, exit code, byte and token counts and timing.

With `--repeat 3`, check the unresolved IDs in each run under
`meta.determinism.<tool>.summaries`. For each workflow, take the median
of the three `tokens_per_resolved_task` values or, with `--tiktoken`, the
three `tiktoken_per_resolved_task` values. The harness compares setup
statuses, outcomes, surfaced memories, missing facts, token totals, commands
and exit codes. It normalizes generated IDs in commands, but their
`cl100k_base` lengths can vary and make `identical` false.

## Candidate contract

- `braindead --root GAME --json brief --query TEXT --budget N` exits 0 and
  prints JSON. Its UTF-8 size, trailing newline included, should stay within
  `N * 3` bytes. The harness records overshoots and continues.
- Memory entries are JSON objects with `id` and, for linked files,
  `source_status` (or another field whose name contains `status`, `stale` or
  `state`) holding `changed`, `unavailable` and similar.
- Code locations can be `path:line` strings or objects with a project-relative
  `path`, `file` or `from` and a positive `line` or `start_line`. Nested
  `symbols`, `remotes` and `requires` entries inherit the parent file for
  their `line` values.
- `--json source --path PATH --line N --limit 12` and `--json get --id ID`
  exit 0 and print the source excerpt or the full memory. The excerpt's
  `end_line` marks the last line covered.
- Unknown commands make a non-zero exit. The harness records that as a failed
  call and continues with local tools, as 0.2.0 shows.

## Limits

- One synthetic game, 25 memories, 13 tasks. One task changes a resolution
  rate by 10 points. These are regression numbers, not a study of agents.
- The policy is scripted. Real agents choose queries, skip or repeat calls,
  and read different amounts. The optimistic stop rule hides the cost of not
  knowing when to stop.
- Tasks, facts and queries were written by the author of the harness, who
  had seen the 0.2.0 output format and the planned 0.4 JSON shape. Write
  fresh, unseen tasks under a new fixture folder for a blind comparison.
  Keep `v1` intact and bump `fixture_version` on any change.
- Byte-based estimates differ from real tokenizers, more so for JSON
  punctuation, German umlauts and code. Compare tools with the same
  estimator only.
- Facts are exact phrases. A tool that paraphrases or clips a memory before
  the phrase fails that fact, even when an agent might still understand it.
- Not covered: MCP, Studio, playtests, private scope, feedback votes, speed,
  and answer quality beyond the presence of facts.
- Ranking ties in either tool may depend on save timestamps. Use `--repeat`
  to check.
