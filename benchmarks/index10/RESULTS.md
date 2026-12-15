# Windows index and retrieval measurements

On the 500 and 5,000 module fixtures, the revised 1.0.0 candidate returned
all 24 requested path and rule pairs on the first query. It reduced the
number of candidate notes from 62 to 30. Pair precision rose from 38.7%
to 80.0%. At 10,000 modules the revised build retained the same recall
and precision. All eight original negative queries returned zero notes and
zero paths on the revised build at each size. Forced retries introduced
four false positives.

The local text control needed a second query on eight positive tasks. It
used fewer tool tokens and finished faster than either CLI candidate.
The data measure tool calls in a synthetic game. They cannot establish
a speedup for an agent completing edits.

## Reproduction and scope

Follow the [runner instructions](README.md) with two rounds per completed
size. Each round visits the same twelve positive and four negative questions
in a seeded order. The public 0.9.0 attempt at 5,000 files used one round
and the built-in 90-second initial index deadline. The run order was the
initial candidate at 500 and 5,000, then 0.9.0 at 500 and 5,000, then the
revised candidate at 500, 5,000 and 10,000. Each invocation ran its own
ripgrep control first. The runner used Windows, Python 3.13 and tiktoken
0.14.0 with the offline `cl100k_base` vocabulary.

| Artifact | SHA-256 |
| --- | --- |
| Public 0.9.0 executable | `ee3b5ebba97328d766cf5ed3cdc68630c212a02cd87076a0f692f05b5d5fe370` |
| Initial 1.0.0 candidate executable | `388a368b0b32704655580225aa15a09e2ad445b5ed2a39fd9e3e76a778fa0ed7` |
| Revised 1.0.0 candidate executable | `92ad33ec0bdf9887169321f2f0c41c10a5109a140a5678e4a44fc0a9974dc732` |
| ripgrep executable | `a140ac0ec5346e6aa59e13bdb09f001237632bafcede54c13b885e08efcecf64` |
| Shared rule table | `e9bdb8d6cfd3f6b91cf604d491970431d7e2cf916be2399942bba0536035cfd3` |

Each five-file group has six local imports. All retrieval fixtures have
96 source-linked rules. The ripgrep control searches a compact TSV of the
same paths, titles and rules. Its workload stays almost constant as the
code tree grows. Neither arm executes Luau. These fixtures were used to
diagnose the first candidate, so the revision is a regression check on
known tasks. A larger code tree still has the same 96 rules and questions.

## First query and fallback

A positive task succeeds when a complete rule and its source path appear
together. The first-query column counts success anywhere in that initial
reply. When no notes appear, the **benchmark runner** drops the last query
word and tries once more, even on a negative task. Both tools use this
same retry policy at every size. Braindead does not issue this retry
automatically. Rank one refers to the first returned note across both
attempts. No invocation needed a detail lookup.

| Modules | Tool | First query | Positive retries | Final recall | Rank one | Notes | Paths | Pair precision |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| All complete sizes | rg per run | 16/24 | 8 | 24/24 | 20/24 | 30 | 30 | 80.0% |
| 500 | 0.9.0 | 24/24 | 0 | 24/24 | 22/24 | 62 | 72 | 38.7% |
| 500 | Initial | 24/24 | 0 | 24/24 | 22/24 | 62 | 84 | 38.7% |
| 500 | Revised | 24/24 | 0 | 24/24 | 22/24 | 30 | 52 | 80.0% |
| 5,000 | Initial | 24/24 | 0 | 24/24 | 22/24 | 62 | 84 | 38.7% |
| 5,000 | Revised | 24/24 | 0 | 24/24 | 22/24 | 30 | 52 | 80.0% |
| 10,000 | Revised | 24/24 | 0 | 24/24 | 22/24 | 30 | 52 | 80.0% |

Notes and paths count unique candidates per task, summed across positive
tasks. Precision is the number of successful pairs divided by all candidate
notes. The control initially returned exactly 16 correct pairs. Its eight
retries added 14 candidate notes. The CLI placed the correct pair below
rank one on both visits to `Garden ferry stamp`.

### Negative queries

An empty result must contain zero notes and zero paths. The initial
candidate and 0.9.0 suggested two paths each for
`Valley lighthouse rotation` and `Canopy railway ticket` on both visits.
The revised candidate returned nothing on those first queries. Retrying
with `Valley lighthouse` and `Canopy railway` introduced three unrelated
notes per visit. The other two negative questions stayed empty throughout.

| Modules | Tool | First empty | First notes | First paths | First tokens | Retries | Retry tokens | Final empty | Total notes | Total paths |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| All complete sizes | rg per run | 8/8 | 0 | 0 | 176 | 8 | 150 | 8/8 | 0 | 0 |
| 500 | 0.9.0 | 4/8 | 0 | 8 | 1008 | 8 | 1182 | 4/8 | 12 | 20 |
| 500 | Initial | 4/8 | 0 | 8 | 1008 | 8 | 1182 | 4/8 | 12 | 20 |
| 500 | Revised | 8/8 | 0 | 0 | 362 | 8 | 1144 | 4/8 | 12 | 12 |
| 5,000 | Initial | 4/8 | 0 | 8 | 1008 | 8 | 1188 | 4/8 | 12 | 20 |
| 5,000 | Revised | 8/8 | 0 | 0 | 362 | 8 | 1152 | 4/8 | 12 | 12 |
| 10,000 | Revised | 8/8 | 0 | 0 | 362 | 8 | 1130 | 4/8 | 12 | 12 |

For an agent, an empty answer can be correct. Avoid dropping a distinctive
search term just to obtain a result. If further evidence is needed, supply
a verified source path or a more specific description of the task.

## Warm retrieval cost

Tokens count the normalized command line and process output, including
stderr. Times are milliseconds from child process creation through exit,
summed over all calls for one task. Each control row identifies the build it
accompanied. The positive columns use 24 tasks and the negative median
uses eight. Repeated inputs and uncontrolled OS caches limit what these
percentiles predict. The final column divides total tool tokens for all
positive and negative tasks, including unsuccessful attempts, by total
successes in both groups. Index construction and fixture setup are separate.

| Modules | Tool | Positive input + output | Tokens / positive success | Positive p50 | Positive p95 | ms / positive success | Negative p50 | All tokens / success |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 500 | rg (0.9.0) | 696 + 1000 | 70.67 | 60.66 | 130.45 | 70.98 | 83.55 | 63.19 |
| 500 | 0.9.0 | 350 + 5430 | 240.83 | 578.77 | 800.11 | 664.93 | 1177.16 | 284.64 |
| 500 | rg (Initial) | 696 + 1000 | 70.67 | 42.15 | 89.51 | 52.69 | 70.50 | 63.19 |
| 500 | Initial | 350 + 6338 | 278.67 | 419.46 | 548.37 | 544.58 | 780.04 | 317.07 |
| 500 | rg (Revised) | 696 + 1000 | 70.67 | 27.60 | 56.56 | 33.74 | 49.09 | 63.19 |
| 500 | Revised | 350 + 4212 | 190.08 | 224.35 | 346.58 | 292.20 | 420.27 | 216.71 |
| 5,000 | rg (Initial) | 696 + 1000 | 70.67 | 35.91 | 68.21 | 42.76 | 60.11 | 63.19 |
| 5,000 | Initial | 350 + 6354 | 279.33 | 1483.50 | 2174.89 | 1497.03 | 3014.61 | 317.86 |
| 5,000 | rg (Revised) | 696 + 1000 | 70.67 | 30.02 | 59.11 | 36.35 | 50.25 | 63.19 |
| 5,000 | Revised | 350 + 4226 | 190.67 | 778.01 | 912.88 | 800.88 | 1469.23 | 217.50 |
| 10,000 | rg (Revised) | 696 + 1000 | 70.67 | 26.75 | 57.09 | 34.44 | 52.88 | 63.19 |
| 10,000 | Revised | 350 + 4230 | 190.83 | 1381.55 | 1555.79 | 1347.71 | 2719.43 | 216.86 |

The text control spent 1,084 tokens on initial positive queries and 612
on retries. The revised candidate used 190.08 tokens per positive success
at 500 modules and 190.67 at 5,000. The initial candidate used 278.67 and
279.33 respectively. The 10,000-module run used 190.83. Both revisions
put the correct note first 22 times out of 24. Paths suggested outside
the note list also consume tokens.

## Index and cache checks

Times are milliseconds. Rule setup is the sum of the 97 fresh CLI calls
to initialize the seed and author notes. Cold index means no Braindead
index for that copy. Warm reuse counts parsed records reused from the
cache. Read counts the sources the CLI opened to recheck content on that
warm pass. A dash indicates missing telemetry.

| Modules | Build | Source bytes | Rule setup | Cold index | Warm index | Reused | Read | After edit | After deletion | Checks |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 500 | 0.9.0 | 123399 | 13276 | 8751.2 | 395.6 | 500 | – | 451.2 | 478.5 | 35/35 |
| 500 | Initial | 123399 | 15979 | 1758.4 | 198.3 | 500 | 17 | 224.6 | 168.3 | 35/35 |
| 500 | Revised | 123399 | 7766 | 1363.1 | 122.5 | 500 | 21 | 122.8 | 104.4 | 35/35 |
| 5,000 | Initial | 1255328 | 12273 | 17375.6 | 880.3 | 5000 | 191 | 1088.0 | 993.8 | 35/35 |
| 5,000 | Revised | 1255328 | 6026 | 12214.3 | 520.6 | 5000 | 165 | 534.0 | 756.4 | 35/35 |
| 10,000 | Revised | 2512882 | 6932 | 24770.0 | 1046.5 | 10000 | 317 | 1045.2 | 991.5 | 35/35 |

Every completed retrieval run reparsed one changed file, recognized a
second same-length edit with restored mtime, removed a deleted source,
marked the original rule unavailable and found the new symbol. A separate
game with a conflicting symbol at the same relative path stayed isolated.

## Limits of this comparison

At 5,000 modules the public 0.9.0 index timed out under memory pressure.
Its paired one-round control completed 12/12 positives and 4/4 negatives,
with 86.24 ms positive median and 70.67 tokens per positive success.
There is no warm 0.9.0 result at this size. Two initial 10,000-module
preflight checks stopped before creation at 1,562 and 1,993 MiB free RAM.
The revised build completed the full test with 3,721 MiB free at startup.

For the revised candidate, a separate `--size 32769` probe created
32,769 minimal scripts. The index reported 32,768 files and an explicit
scan-limit warning in 14.84 seconds. Its `skipped` counter was zero.
Check warnings and the expected source count before assuming coverage.
The scripts contained only a return statement, so the time cannot be
compared directly to indexing the larger five-file groups.

The 50,000-module workload was not run. Varying control times and
available memory across runs preclude attributing the entire timing
difference to a build change.
