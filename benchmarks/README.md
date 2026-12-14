# Braindead search benchmark

Compare two standalone CLI binaries on frozen Roblox notes and queries.
[Read the results](RESULTS.md) for measured rankings, misses and false
positives, including the latest unreleased comparison.

For task-level measurements, see [scripted retrieval](context/RESULTS.md)
and [multi-file repairs by coding agents](agents/RESULTS.md).

## Run both sets

Use Python 3.9 or later with its standard library. Extract the baseline and
candidate executables into separate folders. Run these commands from the
repository root, replacing the executable paths with your own.

```sh
python benchmarks/search_bench.py --baseline ./old/braindead --candidate ./new/braindead --dataset data --limit 10 --json data-report.json
python benchmarks/search_bench.py --baseline ./old/braindead --candidate ./new/braindead --dataset holdout --limit 10 --json holdout-report.json
```

On Windows use the corresponding `braindead.exe` paths. Add `--verbose` to
see misses and false positives by case ID, or `--keep` to retain temporary
directories. A failed CLI call or unexpected CLI response exits with code 2.
Use the same binary for both arguments to check repeatability.

For each executable the runner initializes a separate temporary game and
`BRAINDEAD_HOME`, saves every note in the same order with `--scope project`,
then runs each query through `search --scope project --limit 10`. The limit
defaults to 10 and can be changed. Each JSON report records the cutoff, both
binary versions and hashes, a digest of the parsed notes and cases, and the
ranked note keys for every query. Only run executables you trust. Temporary
directories isolate the test data, but the binaries still run with your
user permissions.

## Frozen sets

| Directory | Version | English notes | Positive queries | Negative controls | Use |
|---|---|---:|---:|---:|---|
| [data](data/) | 1 | 22 | 24 | 6 | Development and regression checks |
| [holdout](holdout/) | holdout-1 | 24 | 24 | 6 | Independent blind evaluation for the first 0.2.0 comparison |

Each set contains eight exact API lookups, eight English paraphrases and
eight natural German queries against English notes. Six more queries ask
about topics without a matching note, including some in the same domain.
Each positive case lists one or more acceptable note keys in `expected`.
Negative cases have an empty list.

The original development set was available during implementation. A
separate author prepared the second set without inspecting the original
questions or the search implementation. Treat the published holdout as
regression data in future work. Use fresh, unseen examples for a new blind
evaluation. Keep the existing sets intact and version any new data.

## Bilingual transfer check

The separate [transfer-1 fixture](transfer/cases.json) pairs ten English
notes with one German and one English question each. Its six unrelated
queries check for accidental matches. Run both binaries from the repo root.

```sh
python -B benchmarks/transfer/run.py ./old/braindead
python -B benchmarks/transfer/run.py ./new/braindead
python -B benchmarks/transfer/run.py ./old/braindead --dataset blind-2
python -B benchmarks/transfer/run.py ./new/braindead --dataset blind-2
```

The [second set](transfer/blind-2.json) adds 12 English notes, 24 questions
and eight negative probes. An independent author wrote it without seeing
the other fixtures or implementation. The first comparison used `96a9e88`
and the precision build. Use both sets as regression checks from now on.

The runner uses the default limits for `search` and `brief`, with a fresh
game and an isolated memory directory. It counts a hit when the expected
ID appears anywhere in the output. For `brief` it reads `memories` followed
by playtest notes in `tests`. The two sections have separate rankings.
The reported first position uses this reading order. A negative probe
fails if it surfaces any note.

## Reading the scores

- **Top 1** counts positive queries whose first result is acceptable.
- **Top 3** counts positive queries with an acceptable result in the first
  three positions.
- **Mean reciprocal rank (MRR)** averages the reciprocal of the first
  acceptable rank over positive queries. A miss within the cutoff scores
  zero. A match at rank two scores 0.5.
- **False positives** count negative queries returning any result, including
  a weak match. Lower is better. These controls are separate from the
  positive rank metrics.

Each positive category has only eight cases. One answer changes that
category's rate by 12.5 percentage points. A single control changes the
false-positive rate by 16.7 points. The fixed labels cannot capture all
answers a developer might find useful, and tied results can depend on save
timestamps. The two original sets cover project-scoped CLI search. They cannot
establish speed, real-world agent performance, or behavior for other scopes,
feedback, linked notes, session context, MCP or Studio.
