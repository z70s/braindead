# Fresh agent repairs in a 5,000-module game

In this Windows run, six fresh agents each repaired two connected Luau modules twice, once per retrieval method. **Both methods passed all six tasks on the first attempt.** With the automatic Braindead 1.0.0 brief, mean time to a Lune-confirmed fix fell from 20.28 to 10.04 seconds. Mean visible token cost **rose from 864 to 914 per successful repair**. All six matched comparisons had a faster confirmed fix and a higher visible token count with the brief.

**The runner saved an agent turn.** It submitted the entire question to Braindead inside `start`. The local agent had to choose a substring and issue a separate `notes` call. Both searched 104 rules. The partial memory route checked two linked source files per task and bypassed the 5,000-file index in all six calls. These timings describe the complete workflows. They do not measure a speedup in searching 5,000 files.

Of the 10.24 s mean difference, 8.17 s (about 80%) accrued **before both rules were available**, where the workflows differed by that extra turn. The remaining mean time from both rules to verified repair was 11.97 s locally and 9.90 s with the brief. The experiment cannot separate turn latency, search behavior and model variation within either interval.

The [reproduction guide](README.md) includes a separate equal-turn protocol for later builds. The [per-action data](results.json) and figures here remain tied to the original candidate identified below. No later measurements are pooled into this sample.

## Direct comparison

Times are seconds. Each arm has six successful repairs. "Both rules" marks the first completed output containing both exact paths and their corresponding rule texts. "Written" marks the first correct pair of edits on disk. "Verified" includes the subsequent Lune run.

| Measure | Local mean | Local median | Brief mean | Brief median |
| --- | ---: | ---: | ---: | ---: |
| Both rules | 8.311387 | 4.564254 | 0.140495 | 0.144559 |
| Written | 20.126606 | 16.568030 | 9.913307 | 9.199521 |
| Verified | 20.284612 | 16.784952 | 10.040888 | 9.360501 |
| Visible tokens per success | 864 | 864 | 914 | 914 |
| Timed commands per task | 4 | 4 | 3 | 3 |

| Total across six repairs | Local | Brief |
| --- | ---: | ---: |
| Time to both rules, summed | 49.868324 s | 0.842970 s |
| Time to first correct write, summed | 120.759636 s | 59.479844 s |
| Time to verification, summed | 121.707673 s | 60.245327 s |
| Visible tokens | 5,184 | 5,484 |
| Timed commands | 24 | 18 |
| Correct target paths on first patch | 12/12 | 12/12 |
| First note lookup precision | 12/18 | 12/12 |
| First note lookup recall | 12/12 | 12/12 |
| Passed on first patch and at completion | 6/6 | 6/6 |
| Independent source and Lune recheck | 6/6 | 6/6 |
| Failed patches, timeouts, interruptions | 0 | 0 |

Mean wall time to verification decreased 50.5%, median wall time decreased 44.2%, and visible tokens increased 5.8%. Direct lookup returned one extra note per task. The assisted route displayed fewer notes but more serialized metadata. All automatic briefs were partial, source-checked memory answers. There was no graph or file list in those responses. Agents in both arms subsequently read both modules.

## Task and model breakdown

Each task has three repairs per arm. Each time cell shows mean / median in seconds. Token means and medians coincided within each task and arm.

| Task | Arm | Both rules | Written | Verified | Tokens per repair |
| --- | --- | ---: | ---: | ---: | ---: |
| A (Forge) | Local | 6.739 / 4.787 | 20.376 / 18.714 | 20.545 / 18.943 | 848.5 |
| A (Forge) | Brief | 0.131 / 0.127 | 8.940 / 9.232 | 9.050 / 9.366 | 903.5 |
| B (Gliders) | Local | 9.883 / 4.342 | 19.877 / 14.422 | 20.024 / 14.627 | 879.5 |
| B (Gliders) | Brief | 0.150 / 0.153 | 10.887 / 9.167 | 11.032 / 9.355 | 924.5 |

The model names are the requested configurations. Each cell below shows the individual time to a verified fix. The comparison pairs different fresh participants for the same task and requested model.

| Requested model | Participants | A local | A brief | B local | B brief |
| --- | --- | ---: | ---: | ---: | ---: |
| OpenAI GPT-6.3 Astra | A5, A6 | 18.943 s | 9.366 s | 14.627 s | 9.355 s |
| Google Gemini 4 Neon | G5, G6 | 33.671 s | 12.252 s | 37.425 s | 17.322 s |
| Claude Opus 5.5 | O5, O6 | 9.020 s | 5.532 s | 8.022 s | 6.419 s |

## What was measured

- The six participants ran in the fixed order A5, A6, G5, G6, O5, O6. Their timed windows did not overlap. Every participant did A before B. Odd IDs received local lookup first, even IDs the automatic brief first. All received the same launch and wait instructions with their ID substituted.
- Each clock starts immediately before the harness prints and flushes the task question. On the assisted arm it then invokes the CLI and prints the brief. The question and completed response are counted once. Evidence timestamps follow the final output flush. They measure availability to the tool, with no observation of when the model read or understood the text.
- The timed period includes model decisions, tool round trips, waits, later process starts and the successful validation. It excludes agent creation, the initial instructions, startup of the first command before the question and the final reply after verification. The JSON field `charged_s` runs through the final status output, slightly past `verified_s`. Only the nested automatic CLI calls measure process start through JSON decoding in isolation. Their mean was 0.137167 s and median 0.142070 s across the six assisted tasks.
- Every local sequence was `start -> notes -> read -> patch`. Every assisted sequence was `start -> read -> patch` with one automatic brief inside start. There were no retries. The timed command totals omit the six untimed prompt commands. All visible input and output of those prompt commands is charged to token totals.
- Precision divides complete path/rule pairs in the first note-bearing response by notes returned. Recall divides those same pairs by the two required for each task. This checks retrieval of known positive cases. It does not evaluate unrelated requests, cross-game isolation or other tasks.
- Each target file offered three replacement expressions. Agents selected one per file, with one correct pair out of nine combinations in preflight. This constrains the repair considerably compared with writing arbitrary code. Lune 0.10.5 validated 2,096 input combinations for each submitted pair plus the cap. A second scoring pass checked both edited sources and the test script against the expected bytes before rerunning Lune.

## Cost accounting

The scorer used tiktoken 0.14.0 with the cached `cl100k_base` encoding. It counts normalized command arguments, questions, tool outputs including the full automatic JSON brief, and the final answer. Each participant had 475 shared tokens from the launch (195), prompt command (8), instructions (267) and final answer (5). Half goes to each task. A separate recount of the event logs agreed for every repair.

| Visible tokens | Local | Brief |
| --- | ---: | ---: |
| Timed command inputs | 537 | 474 |
| Timed command outputs | 3,222 | 3,585 |
| Allocated shared inputs and outputs | 1,425 | 1,425 |
| Total | 5,184 | 5,484 |

The launch includes a local working path whose token count varies by installation. Logs use canonical command serialization and normalized line endings. Hidden reasoning, system instructions, tool schemas, transport wrappers, provider-specific tokenization, context replay, cache charges and other unobserved usage are outside these counts. Provider invoices and total model usage can differ.

## Candidate and setup

- Optimized Windows 1.0.0 candidate SHA-256 `388a368b0b32704655580225aa15a09e2ad445b5ed2a39fd9e3e76a778fa0ed7`.
- Synthetic fixture SHA-256 `5371167655e77d859eceb20e35924bc22edb28d060e558045a468d53aaac1e2c`. It contains 5,000 modules, 101,000 source lines and 2,518,337 Luau bytes.
- The original generated fixture and 104 project rules were reused. Python source verification took 156.867468 s. Matching all 104 rule titles, texts, paths and source states against the plain notes took 3.425519 s. The zero initialization and seeding times in the JSON mean those steps were skipped. A fresh setup also has to generate the game, initialize the project and create those rules. This run cannot estimate that cost.
- In an empty private home, the cold CLI index took 5.005409 s. It read and parsed all 5,000 files, skipped none and reported no diagnostics. File contents had already been read during fixture verification, so OS caches could be warm. The local text search cache took 0.287163 s to prepare within an 8.739889 s preflight. These setup checks and preparation costs are reported separately from per-task times.
- The host had approximately 1,336 MiB of available memory before setup and 1,022 MiB during source verification. Large builds were paused for setup. CPU load, memory pressure during each repair, background activity and model service latency were not independently controlled or continuously measured.

## Limits

This small crossover covers two tightly constrained repair types with authoritative rules, a repeated directory layout and a prebuilt index. Six observations per arm come from only three model pairs, with one observation for each task and model per arm. Familiarity with the harness can benefit the second task. The experiment cannot isolate model speed from tool latency or predict general token savings. Earlier 0.9 runs on the same synthetic world are historical context only. Machine conditions, launch instructions and completion patterns differed, so there is no controlled performance comparison between builds.
