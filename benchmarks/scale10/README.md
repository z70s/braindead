# Two repairs in a 5,000-module Luau game

This is a local, opt-in measurement harness for fresh agents. The synthetic game has 100 districts, ten systems per district, five modules per system and 104 project rules. Two tasks each require a matching intake and ledger change. Agents choose from three expressions per target file, giving nine possible pairs per task. They share the same source and rules.

The [first comparison](RESULTS.md) and [per-action data](results.json) describe one optimized Windows 1.0.0 candidate. The runner submitted the full question to `brief` inside `start`. The local agent chose a substring and issued a separate `notes` call. About 80% of the mean elapsed difference accrued before both rules were available, including this extra agent turn. All six automatic answers came from `mode=memory`. They searched the same 104 rules as the local arm and verified two linked sources per task without using the 5,000-file index.

The [symmetric comparison](SYMMETRIC.md) and [per-action data](symmetric.json) cover six fresh agents on a later candidate. Both arms requested their first lookup separately. Both passed 6/6 on the first attempt. The brief used 17.75% more visible tokens per success. Mean time through verification was close, at 13.04 s locally and 12.89 s with the brief. Use independent participants and a separate results file for each protocol and executable hash.

## Reproduce

Use Python 3.11 or newer, Lune on PATH and a trusted Braindead 1.0.0 executable. Copy the six Python files into an empty working directory outside any real game. Leave Python assertions enabled. Pick one protocol when generating the fixture.

| Protocol | Fresh fixture | Reuse an existing synthetic fixture | Participants |
| --- | --- | --- | --- |
| Original automatic brief | `python -B world.py` | `python -B world.py --reuse` | A5/A6, G5/G6, O5/O6 |
| Symmetric explicit search | `python -B world.py --symmetric` | `python -B world.py --symmetric --reuse` | A7/A8, G7/G8, O7/O8 |

For reuse, put the fresh script copy in a child directory of an earlier completed **synthetic** setup. Its parent must have the generated `world.json` and `world/` including all 104 saved project rules. Reuse leaves those files in place. The new directory gets a separate candidate, private home, index, preflight, text search cache and results. Then run the following in the new directory, using an independently verified SHA-256.

```sh
python -B setup.py --candidate /path/to/braindead --sha256 LOWERCASE_SHA256
python -B preflight.py
```

For fresh games, report generation, project initialization and seeding separately. Reuse skips these steps and records null initialization and seed times. Both modes verify the fixture hash and compare all rule titles, bodies, source paths and states against plain text. Setup times a cold index in an empty private home. OS file caching may already be warm from source verification. Preflight prepares the text search cache, checks legal edits with Lune and verifies both routes in temporary workspaces. Its fixed lookup is a setup check outside participant measurements. Keep scripts and preflight output away from participants.

Start six independent agents with no inherited conversation or access to earlier solutions. Give each the last line from preflight, substituting its assigned ID everywhere. Keep the requested model and runtime settings identical within a pair. Run one participant at a time in the same environment. Odd IDs receive local retrieval on A and the brief on B. Even IDs get the converse. The shared source stays unchanged. Each attempted repair writes only to an isolated directory and tests 2,096 input combinations in Lune.

## Symmetric explicit search

Each arm requires the same minimum sequence, `start -> notes TEXT -> read -> patch`. Both start with exactly the same question. Participants freely choose their search text. A local `notes` request performs a case-insensitive substring match against all lines of the plain notes. The other route passes precisely the chosen text to `brief --budget 900`. Neither route gets an unsolicited result, an extra query expansion by the runner or a second note interface. Both allow repeated searches, source grep, file reads and retries. The prompt omits the assignment. The native output formats differ, so participants may recognize the route after retrieval.

Equal required actions do not guarantee identical queries, actual rounds or elapsed time. Report extra attempts, missing answers and failures. The scorer records search count, normalized query length, time to the first search command, lookup duration and whether each CLI request used memory or indexed retrieval. Arrival is measured inside the Python runner after process startup. Lookup duration brackets the local text read, filtering and formatting or the CLI invocation, JSON decoding and formatting. The nested `brief_s` excludes runner formatting. Neither duration includes model deliberation or waiting for the next command. Use the complete task clock for the participant comparison.

## Score completed runs

Install `tiktoken` separately and provide a populated `cl100k_base` cache via `TIKTOKEN_CACHE_DIR`. Scoring disables network retrieval of the encoding. Save a private `participants.json` alongside the scripts. Use one entry per participant ID from the selected protocol with its exact final response. Include interrupted runs, use an empty string if no assistant answer was visible, and label that cost as a lower bound. If a launch deviated, provide the exact launch in the optional launch field.

```json
{
  "A5": {"ended": true, "final": "A PASS\nB PASS"}
}
```

```sh
python -B score.py --recheck --save
```

The scorer verifies the accepted source and reruns Lune. It emits aggregate and per-task data in `results.json`. Keep raw logs, local homes, binaries, prompts with machine paths and working copies private.

## Interpret the measurements

- End-to-end wall time begins just before emitting each question and includes command runtime, model decisions, waits and retries. The first correct write is dated just before its successful Lune run. The verified time ends with that check. Setup and the first participant prompt are outside the task timer.
- Evidence timing records output containing each exact path and corresponding rule. A large result can contain them incidentally. This measures availability. It does not show whether an agent understood the rule. First-lookup precision and recall count complete path/rule pairs in the first note-bearing response.
- Token counts normalize visible text through cl100k_base. Commands use a canonical serialization of their arguments. The launch, initial prompt exchange and final answer are divided equally between the two tasks. Both arms include failed calls and the assisted arm includes the brief text. Hidden reasoning, transport details and provider billing remain outside this measure.
- Report all attempts. Divide each arm's total charged cost by its number of verified successes. Do not treat an interrupted task's last observation as a completed task time. Pairwise timing differences use completed pairs.
- This is a small crossover with two constrained tasks and a repeated synthetic structure. It cannot establish general savings or production reliability. The two tasks always run in A/B order, so the second can benefit from familiarity with the harness.
