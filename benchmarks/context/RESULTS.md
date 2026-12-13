# Task-level context cost

This is a scripted retrieval exercise on a small, synthetic Roblox game.
Ten tasks require 20 memory facts, three stale-source indicators and nine
facts found in code. The runs below used identical fixture v1
(`9e60f24788c6`), a Windows x64 development build of 0.4.0, the Windows
0.3.0 release and Python 3.13. The benchmark informed development.
It is not a blind test of an LLM.

| CLI workflow | Tasks solved | Calls | Tokens per solved task, cl100k_base | Estimated units per solved task |
| --- | ---: | ---: | ---: | ---: |
| 0.3.0 context, local lookup | 10/10 | 26 | 755.5 | 964.1 |
| 0.4.0 brief, local lookup | 10/10 | 22 | 595.6 | 789.4 |
| 0.4.0 brief, up to three excerpts first | 10/10 | 34 | 749.0 | 978.6 |
| 0.4.0 brief, 600 units, one four-line excerpt first | 8/10 | 34 | 874.5 | 1,137.9 |

The baseline requests `context --limit 5` in text mode. The candidate uses
compact JSON, a budget of 900 units unless specified, and the default
per-section caps. The local lookup policy uses the same fixed grep terms
and code windows on both sides. Nine tasks needed local lookups in each
workflow. Initial calls, follow-up reads, retries, command input and output
for **all** positive tasks contribute to the numerator, including failures.
Divide that sum by the number solved. No fixed per-call charge was added.
The estimate rounds each input and output up to units of three UTF-8 bytes.
The tokenizer counts the same texts with `tiktoken` and `cl100k_base`.
The estimate is a size control. It does not predict every model's tokenizer.

All three complete workflows retrieved 20/20 memory, 3/3 status and 9/9
code facts. The 600-unit trial missed two memory facts, on T05 and T10.
All workflows passed only one of three unrelated-query controls. The default
brief showed four memories on the controls and the baseline showed 19.
Treat weak matches as leads. No saving is guaranteed for other projects,
MCP clients, unscripted agents, tool schema overhead or model reasoning.
The counts omit text common to both workflows such as the user's prompt.
The baseline models the original context workflow, not every possible
combination of 0.3 code tools.

## Reproduce

Pass the paths to the two executables. The optional tokenizer needs
`tiktoken` and may download its encoding on first use.

```sh
python benchmarks/context/context_bench.py --baseline "$OLD" --candidate "$NEW" --tiktoken --max-source 0 --json lookup.json
python benchmarks/context/context_bench.py --baseline "$OLD" --candidate "$NEW" --tiktoken --max-source 3 --json excerpts.json
python benchmarks/context/context_bench.py --baseline "$OLD" --candidate "$NEW" --tiktoken --budget 600 --max-source 1 --source-limit 4 --json small.json
```

## Index work

In a separate 500-file synthetic Windows debug run, a cold build parsed
500 scripts. Three warm builds parsed zero scripts each, and each of three
single-file edits reparsed one. All eleven invalid path checks passed.
The median single-file excerpt took 101 ms and a warm scan took 682 ms
on this loaded development machine. Repeat locally with
`python benchmarks/index_bench.py --candidate "$NEW" --files 500 --repeat 3`.
These are process-level timings, including CLI startup.
