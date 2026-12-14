# Task-level context cost

## Precision build

With local lookup, `brief` used 495.0 tokens per solved task, down
10.7% from 554.5 at `96a9e88`. Both solved all ten tasks in 22 calls.
Mean memory precision went from 0.808 to 0.900. Recall stayed at 1.000.

| Policy | Workflow | Solved | Calls | Median tokens per solved task | Range |
| --- | --- | ---: | ---: | ---: | ---: |
| Local lookup | `96a9e88` · `brief` | 10/10 | 22 | 554.5 | 553.7–555.1 |
| Local lookup | 0.3.0 · `context` | 10/10 | 26 | 761.7 | 760.0–763.6 |
| Local lookup | Source · `brief` | 10/10 | 22 | 495.0 | 494.3–495.2 |
| Excerpts first | 0.3.0 · `context` | 10/10 | 26 | 761.6 | 754.2–765.5 |
| Excerpts first | Source · `brief` | 10/10 | 38 | 733.4 | 733.0–733.7 |

Each row summarizes three fresh runs of the same ten tasks on the synthetic
`context-1` game. The [measurement record](results-accounted.json) includes
all three totals, first-run calls, executable digests and settings. Each
policy has its own 0.3.0 control because generated memory IDs vary in token
length. [Repeat the comparison](#reproduce) with a 900-unit budget.

The count includes command inputs and outputs, follow-up calls, grep and
local file reads, using `cl100k_base` on Windows x64 with debug builds for
`brief`. It excludes shared prompts, model reasoning and MCP overhead.
All runs returned the 32 required facts. Local lookup was still needed on
nine tasks when skipping excerpts and seven with excerpts first.
Both `brief` builds returned no memories across all three unrelated queries.
The 0.3.0 control returned 15 entries and avoided the specified decoy once.

### Counting follow-ups

A note counts when the agent receives its entry. An ID in a link or hint
can lead to a later `get`. Missing status can also trigger a `get`. Source
lookups include line numbers nested under files and graph edges. The agent
skips an excerpt only when an earlier read covers the requested window.

The [previous precision report](results-precision.json) used the harness
at `5741979`. That version and earlier scripted runs counted referenced IDs
as delivered notes and missed some nested locations. Their costs describe
the calls they actually made. Use the table above to compare builds under
the corrected policy.

## Small fix trial

Six separate agents worked in pairs on three isolated Luau module
samples from two games. Each pair used the same model, problem statement
and starting code. One agent could search and read local files. The other
started with `brief` from **96a9e88**, with a previously saved rule whose
source had changed, and could also read files. Each agent located and
corrected a single deliberately changed operator. The original source
and Lune assertions independently checked each fix. All six succeeded
on their first patch attempt.

| Task | Model | Calls | Tool tokens | Elapsed seconds |
| --- | --- | ---: | ---: | ---: |
| A | Claude Opus 5.5 | 4 / 3 | 314 / 465 | 40.1 / 19.0 |
| B | GPT-6.3 Astra | 2 / 3 | 458 / 466 | 10.7 / 16.5 |
| C | Gemini 4 Neon | 3 / 3 | 910 / 1,062 | 61.9 / 23.5 |
| Total | | 9 / 9 | 1,682 / 1,993 | |

Each cell lists local lookup first and the memory-assisted run second.
Time runs from the first command through the successful patch check.
Machine load varied, so the timings cannot establish a speed advantage.

For these small edits, starting with a brief cost 18.5% more tool tokens.
The measurement covers the normalized command lines and output of all
lookup and patch operations in the experiment harness using `cl100k_base`.
It excludes prompts, model output, reasoning, host framing and setup.
Provider billing totals were unavailable. The projects are private, the
samples are small, and a single pair per task cannot establish a typical
saving or a model ranking.

## Retrieval build

With local lookup, the updated `brief` used 554.4 tokens per solved task,
down 6.9% from 595.7 in [the previous build](#agent-only-build) at
`d95af83`. Both solved all ten tasks in 22 calls. Mean memory precision
rose from 0.650 to 0.808, with recall at 1.000. The updated brief passed
all three unrelated-query controls, up from one.

| Policy | Workflow | Solved | Calls | Total tokens | Tokens per solved task |
| --- | --- | ---: | ---: | ---: | ---: |
| Local lookup | 0.3.0 `context` | 10/10 | 26 | 7,608 | 760.8 |
| Local lookup | Updated `brief` | 10/10 | 22 | 5,544 | 554.4 |
| Excerpts first | 0.3.0 `context` control | 10/10 | 26 | 7,573 | 757.3 |
| Excerpts first | Updated `brief` | 10/10 | 34 | 7,160 | 716.0 |

The [per-call counts](results-retrieval.json) cover command inputs and
outputs, retries, source excerpts and local reads. Every run retrieved
all 32 required facts. Nine tasks in each run still needed local lookup.
The 0.3.0 control counted 19 IDs across the three unrelated queries
and passed one. The updated brief surfaced none on those queries.

These are single runs on the synthetic `context-1` game with a 900-unit
budget and `cl100k_base`. Each policy has a fresh control because the
generated memory IDs vary in token length. The candidate is an unreleased
Windows x64 debug build. Model reasoning, prompts and MCP overhead are
excluded. [Reproduce the two policies](#reproduce).

### MCP catalog cost

Separately, a `tools/list` response for all 24 tools went from 14,670 to
13,074 bytes, or 3,465 to 3,032 `cl100k_base` tokens. This saving applies
when the client loads the catalog. A tool call still returns both text
and structured content, and the host decides what reaches the model.

To repeat the measurement, start each build with `braindead mcp` over
stdio, initialize with protocol version `2025-11-25` and send
`notifications/initialized`. Request `tools/list` with ID 2 and empty
parameters. Count the complete UTF-8 response including the JSON-RPC
envelope and final line feed, without parsing and reformatting it.

## Agent-only build

The unreleased Windows x64 debug build solved all ten scripted retrieval
tasks. With local lookup, `brief` used 21.4% fewer tokens per solved task
than the 0.3.0 release's text `context` workflow. Asking for up to three
`source` excerpts before local lookup added 12 calls and reduced the saving
to 1.0%. Nine tasks still needed local lookups in each run.

| Policy | Workflow | Solved | Calls | Total tokens | Tokens per solved task |
| --- | --- | ---: | ---: | ---: | ---: |
| Local lookup | 0.3.0 `context` | 10/10 | 26 | 7,575 | 757.5 |
| Local lookup | Source build `brief` | 10/10 | 22 | 5,957 | 595.7 |
| Excerpts first | 0.3.0 `context` control | 10/10 | 26 | 7,573 | 757.3 |
| Excerpts first | Source build `brief` | 10/10 | 34 | 7,496 | 749.6 |

The [per-call measurements](results-agent-only.json) include inputs and
outputs for every initial request, follow-up, grep and file read. We used
`tiktoken` with `cl100k_base`, a 900-unit brief budget and one run per
policy on fixture `context-1`. Each policy has a fresh control because
generated memory IDs vary in token length. The source build still reports
version 0.6.0. Its executable digest distinguishes it from the release.

Both workflows found all 32 required facts but passed only one of three
unrelated-query controls. The counts exclude shared prompts, reasoning,
MCP schemas and transport. They measure retrieval on one synthetic game.
See the [scoring rules](README.md) and [reproduction commands](#reproduce).

## 0.6.0 development build

On ten synthetic Roblox tasks, the 0.6.0 development build retrieved all
required facts in 22 calls with `brief` and local lookup. The 0.3.0 release
used 26 calls with `context` and the same local lookup policy. Fetching
source excerpts before local lookup reduced the token advantage to
11.6 tokens per solved task and increased the call count to 34.

| Run | Workflow | Solved | Calls | Total tokens | Tokens per solved task | Estimated units per solved task |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Local lookup | 0.3.0 `context` | 10/10 | 26 | 7,673 | 767.3 | 964.1 |
| Local lookup | 0.6.0 `brief` | 10/10 | 22 | 5,954 | 595.4 | 789.8 |
| Excerpts first | 0.3.0 `context` control | 10/10 | 26 | 7,594 | 759.4 | 964.1 |
| Excerpts first | 0.6.0 `brief`, up to three excerpts | 10/10 | 34 | 7,478 | 747.8 | 979.0 |

Each run set up the [same fixture](fixtures/v1/) afresh. Generated memory
IDs vary. Different ID strings can take different numbers of tokens even
when their byte lengths match. Compare each candidate with its own baseline.
Only the candidate requested extra `source` excerpts in the second run.
It made 12 such calls across the ten tasks. Nine tasks in each workflow
still used local grep or file reads.

### Quality and unrelated queries

All four rows retrieved 20/20 memory facts, 3/3 linked-file status indicators
and 9/9 code facts. Mean recall of relevant memories was 1.000 in every row.
Mean precision was 0.306 for `context` and 0.650 for `brief` in both runs.
These are averages of per-task scores against the fixture's relevant IDs.

**Both workflows passed just 1 of 3 negative probes.** A probe fails if a
specific unrelated fact appears in the first memory response. N01 passed.
N02 surfaced `HoldDuration 0` and N03 surfaced `LogOnboardingFunnelStepEvent`.
Across the three probes, the historical harness counted 19 IDs for
`context` and four for `brief` in each run. These controls are scored separately
from the ten tasks. Verify weak matches before acting on them.

### Measurement and limits

The [machine-readable results](results-v060.json) record the fixture,
executable and raw report SHA-256 digests, run settings, outcomes,
retrieval quality and costs per task. Read each `calls` array in order using
`call_columns`. The first entry is the initial request. The rest are
follow-ups, including local reads. Task IDs map to [the fixture](fixtures/v1/tasks.json).
The compact record omits raw responses, random memory IDs and machine paths.

The runs used Windows x64, Python 3.13.17, fixture `context-1` and one
iteration per policy. The baseline uses text `context --limit 5`. The
candidate uses compact JSON `brief --budget 900` and the default section
caps. Optional excerpts were limited to 12 lines each. Both sides used the
same scripted grep terms and read windows. Local grep and reads count as calls.

Token totals use `tiktoken` with `cl100k_base` on command inputs and outputs.
Sum every call across the positive tasks, including follow-ups, retries and
any failed tasks, then divide by the number solved. Estimated units round
each input and output up separately to one unit per three UTF-8 bytes.
No fixed charge per call was added.

This exercise informed development. It measures scripted retrieval on one
small game. It excludes common prompt text, model reasoning, MCP schema and
transport overhead. It cannot predict an agent's choices or cost on other
games. The baseline covers the original context workflow, one of several
ways to use 0.3.0. See the [method and scoring rules](README.md).

## Earlier 0.4.0 measurement

These historical results used the Windows x64 0.4.0 development build,
the Windows 0.3.0 release, Python 3.13 and the same fixture v1
(`9e60f24788c6`). The 0.3.0 row belongs to that earlier measurement.

| CLI workflow | Tasks solved | Calls | Tokens per solved task, cl100k_base | Estimated units per solved task |
| --- | ---: | ---: | ---: | ---: |
| 0.3.0 context, local lookup | 10/10 | 26 | 755.5 | 964.1 |
| 0.4.0 brief, local lookup | 10/10 | 22 | 595.6 | 789.4 |
| 0.4.0 brief, up to three excerpts first | 10/10 | 34 | 749.0 | 978.6 |
| 0.4.0 brief, 600 units, one four-line excerpt first | 8/10 | 34 | 874.5 | 1,137.9 |

The earlier trials used a 900-unit budget unless specified.
Nine tasks needed local lookups in each workflow.
All three complete workflows retrieved 20/20 memory, 3/3 status and 9/9
code facts. The 600-unit trial missed two memory facts, on T05 and T10.
All workflows passed only one of three unrelated-query controls. The earlier
harness counted four IDs for the brief and 19 for the baseline.

## Reproduce

Set `OLD` to the 0.3.0 executable and `NEW` to the development build under
test. Use the first two commands for the current policies. To compare the
previous build, set `NEW` to a build of `96a9e88` and rerun the first command
with a separate output file. The third command probes a tighter budget.
The optional tokenizer needs `tiktoken` and may download its encoding on
first use.

```sh
python benchmarks/context/context_bench.py --baseline "$OLD" --candidate "$NEW" --tiktoken --repeat 3 --max-source 0 --json lookup.json
python benchmarks/context/context_bench.py --baseline "$OLD" --candidate "$NEW" --tiktoken --repeat 3 --max-source 3 --json excerpts.json
python benchmarks/context/context_bench.py --baseline "$OLD" --candidate "$NEW" --tiktoken --budget 600 --max-source 1 --source-limit 4 --json small.json
```

## Earlier index timings

In a separate 500-file synthetic Windows debug run, a cold build parsed
500 scripts. Three warm builds parsed zero scripts each, and each of three
single-file edits reparsed one. All eleven invalid path checks passed.
The median single-file excerpt took 101 ms and a warm scan took 682 ms
on this loaded development machine. Repeat locally with
`python benchmarks/index_bench.py --candidate "$NEW" --files 500 --repeat 3`.
These are process-level timings, including CLI startup.
