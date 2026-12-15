# Two-module repairs on 5,000 Luau files

*Historical results · Braindead v0.9.0 · Synthetic game data*

The four complete comparisons covered eight successful repairs.
The automatic brief returned more precise notes but delivered both required
rules later in all four comparisons. It cost more tokens in three comparisons.
A single broad local source search reversed the result for average token cost.

All original assignments, including the two incomplete Gemini conversations,
are accounted for separately below. No later participant replaces them here.

## All six original participants

| Workflow | Assigned | Passed on first patch | No recorded result | Observed tokens | Observed tokens per success |
| --- | ---: | ---: | ---: | ---: | ---: |
| Local lookup | 6 | 5 | 1 | 5,058 | 1,011.6 |
| Automatic brief | 6 | 4 | 2 | 4,198 | 1,049.5 |
| Total | 12 | 9 | 3 | 9,256 | 1,028.4 |

**Nine of twelve assignments passed.** Every submitted patch passed its first
Lune run. The two original Gemini participants ended with waiting messages.
G1 passed A locally in 31.920 seconds. Its assisted B start and G2's assisted
A start have no completed event. G2 never reached local B. The missing times
are unknown. These logs cannot establish a CLI timeout or failed code check.
The table includes all observed costs, including at least 1,391 tokens for
the [interrupted attempts](interruptions.md). Unrecorded commands or partial
outputs make the full-sample costs lower bounds. Shared conversation
overhead is split equally across each participant's two assignments.

## Four complete comparisons

Two fresh conversations per requested model solved A then B. Odd IDs used
local lookup in A and an automatic brief in B. Even IDs reversed those
assignments. Each row compares the same model and task. Values within a cell
are **local / automatic brief**. Times are seconds.

| Requested model | Task | IDs | Both paths and rules | Correct write | Lune passed | Tokens | Calls |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| GPT-6.3 Astra | A | A1 / A2 | 4.430 / 5.027 | 13.141 / 12.859 | 13.367 / 13.092 | 804 / 937 | 4 / 3 |
| GPT-6.3 Astra | B | A2 / A1 | 3.414 / 10.945 | 12.762 / 21.345 | 12.929 / 21.838 | 835 / 966 | 4 / 3 |
| Claude Opus 5.5 | A | O1 / O2 | 2.874 / 14.244 | 9.074 / 23.689 | 9.295 / 23.877 | 806 / 937 | 4 / 3 |
| Claude Opus 5.5 | B | O2 / O1 | 2.441 / 90.072 | 10.017 / 96.956 | 10.202 / 97.159 | 1,612 / 968 | 5 / 3 |

| Metric | Local | Automatic brief |
| --- | ---: | ---: |
| Passed on first patch | 4/4 | 4/4 |
| First note lookup precision | 8/12 (66.7%) | 8/8 (100%) |
| First note lookup recall | 8/8 (100%) | 8/8 (100%) |
| Both paths and rules, median | 3.144 s | 12.594 s |
| Both paths and rules, mean | 3.290 s | 30.072 s |
| Correct write, median | 11.390 s | 22.517 s |
| Correct write, mean | 11.249 s | 38.712 s |
| Lune passed, median | 11.565 s | 22.858 s |
| Lune passed, mean | 11.448 s | 38.992 s |
| Runner calls | 17 | 12 |
| Command input tokens | 369 | 316 |
| Runner output tokens | 2,914 | 2,718 |
| Allocated shared tokens | 774 | 774 |
| Normalized tokens | 4,057 | 3,808 |
| Tokens per success, mean | 1,014.25 | 952 |
| Tokens per success, median | 820.5 | 951.5 |

The assisted mean was 6.1% lower and the median was 16.0% higher.
O2's extra local search for Silvergrove cost 777 tokens, including the
command. The slowest assisted start took 90.072 seconds. Both observations
are included. In each complete comparison, the first lookup already
contained both correct paths and rules. Each automatic brief flagged
partial results. The note metric counts the two required path/rule pairs
among the returned note rows. It does not measure source-search precision.

## What was measured

The synthetic game contains 100 districts, 5,000 modules, 101,000 Luau
lines and 104 notes. The public Windows x64 0.9.0 executable parsed all
5,000 files with zero skipped files or diagnostics. Initial indexing took
66.253 seconds during heavy system load. Initialization took 2.254 seconds,
and saving 104 notes took 20.193 seconds in aggregate. The first automatic
reuse probe was stopped because another experiment was running. A separate
index reuse probe reached its 120-second limit. Both subsequent preflight
briefs returned the required evidence. Setup and preflight are excluded
from participant times.

The same plain notes and sources were available in both arms. One extra
CLI lookup ran inside each assisted start. Local agents chose their first
search after seeing the task. The clock starts immediately before the
question is printed. It includes agent pauses, tool round trips, inline
CLI work, edits and checks through each milestone. Availability means the
runner emitted both paths and their rules. Model comprehension is unobserved.
Every submitted patch changed two controlled expressions and ran 2,096
input pairs plus a cap check in Lune. The nine saved repairs and test
scripts also matched the expected bytes. This count used the original
Lune results without launching another test run.

Visible text was counted once per command or message with `cl100k_base`.
Launch instructions, prompt command and output, task questions, all
runner commands and results, embedded briefs and actual final answers
are included. Provider overhead, hidden reasoning, unrecorded text and
billing are outside this measure. Model labels reflect requested launch
configurations. File count, repeated templates, constrained edits, system
load, conversational carryover and few independent tasks limit generalization.

[Supplemental Gemini attempts](supplement.md) are separate from these original comparisons.
