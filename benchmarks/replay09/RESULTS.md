# 0.9.0 context replay

A scripted agent retrieved all required facts for **10 of 10 tasks** in
every arm and repetition. The lowest median cost came from pairing the
0.9.0 brief with local symbol searches. Asking for source excerpts before
local lookup cost more than reading the plain-text control.

## Per successful task

These are medians of three fresh runs on the public `context-1` fixture.
Inputs, outputs and call counts cover all ten positive tasks per run.
The last two columns divide token totals by the number of successes.
The common task prompts add 288 tokens per run.

| Workflow | Calls | No new fact | Input | Output | Tools / success | With prompts / success |
|---|---:|---:|---:|---:|---:|---:|
| Plain notes + local search | 22 | 3 | 335 | 5,345 | 568.0 | 596.8 |
| 0.8.0 + local search | 22 | 3 | 341 | 4,610 | 495.1 | 523.9 |
| 0.9.0 + local search | 22 | 3 | 341 | 4,453 | 479.4 | 508.2 |
| 0.8.0 + excerpts first | 38 | 19 | 756 | 6,573 | 732.9 | 761.7 |
| 0.9.0 + excerpts first | 38 | 19 | 746 | 6,354 | 710.0 | 738.8 |

The local 0.9.0 workflow used 15.7 fewer tool tokens per success than
0.8.0 and 88.6 fewer than the control. With excerpts first, 0.9.0 used
142.0 more than the control. No positive-task calls failed or repeated
the same command within a task. A call that supplies no new required
fact can still guide later retrieval.

| Workflow | Mean note precision | Mean note recall | Empty unrelated queries | Negative tokens incl. prompts |
|---|---:|---:|---:|---:|
| Plain notes | 0.555 | 1.000 | 1/3 | 313 |
| Either CLI, either policy | 0.900 | 1.000 | 3/3 | 191 |

In every CLI run, all four private/project probes found the intended
note in its game. None exposed it to the second game. The 0.9.0 local
workflow delivered 22 brief hits per run with a median of 89.5 tokens
across the three run medians and a range of 50–157. No replay needed a
full note `get`. Separate measurements of the 19 relevant notes gave
a median response of 161 tokens and a range of 121–243 for that workflow.

## Catalog probes

The candidate passed **32 of 32** synthetic lookups across two games.
The four denied detail requests were indistinguishable from four extra
missing-ID controls after replacing each requested ID in the reply.
No hidden kit appeared in searches. Empty searches include unrelated
queries and attempts to find a hidden kit by name.

| Output tokens | Asset | Style |
|---|---:|---:|
| Compact hit, median of 8 | 46.5 | 60 |
| Full empty search, median of 4 | 12 | 12 |
| Full one-hit search, median of 5 | 56 | 73 |
| Full three-hit search, one call | 150 | 188 |
| Full allowed detail, median of 4 | 219 | 162 |
| Denied detail, median of 2 | 24.5 | 32 |

The 32 probes consumed 576 command and 2,713 response tokens, including
the four expected denials. The four extra controls cost 82 command and
94 response tokens. Catalog creation and grants were setup work.
These measurements cover small metadata records. They exclude original
file bytes, image rendering and restoration.

## Scope of the evidence

[Reproduce the measurements](README.md) or inspect the
[per-run record and binary hashes](results.json). The comparison used
the published Windows x64 0.8.0 executable and a Windows x64 development
build of 0.9.0 with `cl100k_base` (`tiktoken` 0.14.0). Generated IDs
can change token counts slightly.

The same synthetic game and known tasks were replayed in each run.
An oracle stops each retrieval when the required facts are visible.
The figures include commands, results and follow-ups, with unrelated
queries reported separately. They exclude model completions, reasoning
and protocol framing. This experiment measures retrieval cost. It does
not estimate savings on independent coding tasks or provider bills.
