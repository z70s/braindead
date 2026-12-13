# Braindead context-cost benchmark

Measures what it costs an agent, in estimated tokens, to collect the facts a
typical Roblox task needs. It runs the same tasks against a baseline (legacy context)
and a candidate (brief) through their real CLIs, using one scripted agent
policy. A task counts as solved only when every required fact was shown to
the agent. See [task-level results](RESULTS.md) for measured 0.3.0 and 0.4.0 workflows.

## Run

Use Python 3.9 or later with only its standard library. Run from this folder
or pass the script path from the repository root.

```sh
python benchmarks/context/context_bench.py \
  --baseline dist/github-v0.2.0/Braindead/braindead.exe \
  --candidate path/to/0.4/braindead.exe \
  --budget 900 --json report.json
```

- `--json FILE` writes the full report. `--json -` prints the report to
  stdout as UTF-8 and sends the table to stderr.
- `--repeat N` runs each binary N times on fresh games and reports whether
  outcome, token totals and call sequence were identical.
- `--validate-only` checks the fixture without running an executable.
- `--keep` keeps the temporary directories for inspection.
- `--tiktoken` adds optional `cl100k_base` counts, see Cost.
- Policy knobs are listed by `--help`. Defaults are recorded in
  `meta.policy` of every report. Change them only for both tools at once,
  which is what the script does.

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

The game and all memories are invented. The `.luau` files are fixtures, not
part of Braindead. A future 0.4 indexer run on this repository will see them
unless it excludes `benchmarks/`.

Setup order per binary: copy the game, `init`, save every memory in file
order (`--path` where given), add the links, then apply the mutations. The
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
- **status** facts need the memory's ID and one listed status word
  (`changed`, `stale`, `unavailable`, `missing` and similar) in the same
  result entry. For JSON output only fields whose names contain `status`,
  `stale` or `state` count. For text output, the entry is the block between
  blank lines. Matching uses word boundaries, so `unchanged` never counts.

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
| N01 | en | Spatial voice chat | nothing known; decoy: music volume note |
| N02 | de | Immersive ads in the lobby | nothing known; decoy: lobby shop prompt note |
| N03 | en | Discord webhook for moderation logs | nothing known; decoy: analytics logging note |

A negative control passes when no forbidden decoy fact appears in memory
output. The number of memories surfaced and the tokens spent are reported
next to it.

## Scripted agent policy

The same caps and the same stop rule apply to both tools. The agent stops as
soon as every required fact has been shown. This stop check knows the
criteria, which makes the agent optimistic in the same way for both tools.
Negative controls run only the first memory lookup.

1. **First lookup.** Baseline: `context --query Q --limit 5` (text output by
   default, `--baseline-format json` switches). Candidate:
   `--json brief --query Q --budget 900`.
2. **Full memories.** While memory or status facts are missing, `--json get
   --id ID` for up to 3 surfaced IDs in order of appearance. An ID is skipped
   when its full text has already been shown.
3. **One retry.** If memory or status facts are still missing, the
   reformulated query: baseline `search --query Q2 --limit 5`, candidate
   another `brief`. Then up to 2 more `get` calls.
4. **Code.** While code facts are missing. The candidate first calls
   `--json source --path P --line N --limit 12` for up to 3 `(path, line)`
   pairs its output named. Only paths that exist in the game are used. Then
   both tools use the same local tools: a literal `grep -rnF TERM src` per task
   term (output capped at 20 lines) and up to 3 reads of 30 lines starting 5
   lines before a hit. Files named in memory output are read first.

The `--root` argument is harness plumbing and is not counted. The agent is
assumed to work inside the game folder.

## Cost

Per call: input = the command line the agent writes, output = stdout plus
stderr as returned, failed calls and retries included. Each is estimated as
**`ceil(UTF-8 bytes / 3)`**. This is an estimate, not a tokenizer. With
`--tiktoken`, and only if `tiktoken` is already installed, `cl100k_base`
counts are added under `*_tiktoken`. It is off by default because tiktoken
may download its encoding file. It is not Claude's tokenizer either. Nothing
needs to be installed. `--call-overhead N` adds
N tokens per call for tool-call framing. The default is 0, and the call
counts are reported so you can apply your own overhead. The task prompt is
the same for both tools and is not counted.

`tokens_per_resolved_task` = all tokens of all positive tasks, including
unresolved ones, divided by the number of resolved tasks. `tokens_resolved_only`
and the per-task rows are reported too. Compare tools only on tasks both
resolved, and read unresolved tasks as failures, not as cheap runs.

## Report

`summary.<tool>` has resolved and unresolved task IDs, token totals split
into input and output, calls, failed calls, tasks that needed local
grep/read, mean precision and recall of surfaced memories against
`relevant`, facts shown per origin, negative-control results and
`brief_over_budget`. That last field counts `brief` outputs whose estimate
exceeds `--budget`. With `--tiktoken`, `brief_over_budget_cl100k` separately counts overshoots using the cl100k_base encoding. `tasks.<tool>[]` holds every call with command, exit
code, bytes, estimated tokens and duration. `meta` records fixture version
and SHA-256, binary versions and hashes, the policy, the estimator, setup
statuses and repeatability.

## Candidate contract (0.4)

The harness relies only on this. Anything else in the output is just
counted.

- `braindead --root GAME --json brief --query TEXT --budget N` exits 0 and
  prints JSON. Its UTF-8 size, trailing newline included, should stay within
  `N * 3` bytes; violations are counted, not rejected.
- Memory entries are JSON objects with `id` and, for linked files,
  `source_status` (or another field whose name contains `status`, `stale` or
  `state`) holding `changed`, `unavailable` and similar.
- Code locations are objects with `path` (project-relative, `/`-separated)
  and an integer `line` (or `start_line`), or `path:line` strings.
- `--json source --path PATH --line N --limit 12` and `--json get --id ID`
  exit 0 and print the source excerpt or the full memory.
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
