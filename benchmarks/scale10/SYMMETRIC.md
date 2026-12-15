# Explicit search in a 5,000-module game

Six fresh agents each completed one repair using local text search and one using Braindead. **Both routes passed 6/6 on the first attempt.** Each repair took four commands. Braindead used **17.75% more visible tokens** per success and took longer to return both rules in five of six matched pairs. Mean time through verification was close (13.04 s locally and 12.89 s with Braindead). Local search finished first in four of six pairs. This small sample does not establish a consistent time advantage.

[Reproduction instructions](README.md) and [sanitized per-action data](symmetric.json) accompany this Windows candidate run. The [earlier automatic comparison](RESULTS.md) put the entire question through `brief` inside `start`, saving a model round. This run used another build, new agents and their own search terms. Keep the samples separate.

## What changed when both routes required a search

Every participant used `start -> notes TEXT -> read -> patch`. Both routes showed exactly the same task question at start. Agents chose the search text, could refine it and had the same tools for reading and testing source. No one needed another search or a retry.

| Measure per task | Local mean | Local median | Brief mean | Brief median |
| --- | ---: | ---: | ---: | ---: |
| First search requested, s | 3.667935 | 2.918998 | 3.565948 | 3.034543 |
| Search duration alone, ms | 0.775 | 0.759 | 729.777 | 695.443 |
| Both paths and rules available, s | 3.690115 | 2.942080 | 4.318154 | 3.896910 |
| Correct edits written, s | 12.922534 | 11.607812 | 12.808062 | 10.956917 |
| Verified by Lune, s | 13.038720 | 11.715969 | 12.893259 | 11.036735 |
| Visible tokens per success | 872.33 | 863.5 | 1,027.17 | 1,028.5 |

| Across six repairs | Local | Brief |
| --- | ---: | ---: |
| Time to both rules, summed | 22.140690 s | 25.908922 s |
| Time to verification, summed | 78.232318 s | 77.359553 s |
| Timed commands / searches | 24 / 6 | 24 / 6 |
| First search precision | 12/17 (70.6%) | 12/18 (66.7%) |
| First search recall | 12/12 | 12/12 |
| Correct target paths on first patch | 12/12 | 12/12 |
| Passed on first patch | 6/6 | 6/6 |
| Passed at completion | 6/6 | 6/6 |
| Independent source and Lune recheck | 6/6 | 6/6 |
| Failed attempts, timeouts or interruptions | 0 | 0 |

Five agents searched for the district alone on both tasks. O8 searched for two words each time. The local two-word search on B returned exactly the required rules. All other searches returned those two plus one unrelated receipt rule. Precision counts required path and rule pairs divided by all notes returned. Recall counts the required pairs found out of two per task. The difference in precision comes from one search.

The local runner read 104 lines of project rules and matched a case-insensitive substring in Python. The other route sent the chosen text to a new CLI process with `brief --budget 900`. All six requests used indexed retrieval, five marked the answer partial, and none returned file rows. Both arms then read the two modules. The brief responses contained metadata and sometimes follow-up suggestions. The runners offered no automatic expansion of the query. Agents could infer their route from the response format after requesting it.

## Matched repairs

Each row pairs different participants on the same task with the same requested model. Time is measured through successful validation. A is the Forge repair and B is the Gliders repair.

| Requested model | Task | Local ID | Brief ID | Local seconds | Brief seconds | Local tokens | Brief tokens |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: |
| GPT-6.3 Astra | A | A7 | A8 | 11.013 | 11.124 | 862.5 | 989.5 |
| GPT-6.3 Astra | B | A8 | A7 | 12.419 | 10.949 | 893.5 | 1,067.5 |
| Gemini 4 Neon | A | G7 | G8 | 19.847 | 18.204 | 862.5 | 989.5 |
| Gemini 4 Neon | B | G8 | G7 | 19.525 | 20.551 | 893.5 | 1,067.5 |
| Claude Opus 5.5 | A | O7 | O8 | 7.750 | 8.142 | 864.5 | 979.5 |
| Claude Opus 5.5 | B | O8 | O7 | 7.680 | 8.389 | 857.5 | 1,069.5 |

| Task | Route | Both rules, s | Verified, s | Visible tokens |
| --- | --- | ---: | ---: | ---: |
| A | Local | 3.722 / 2.934 | 12.870 / 11.013 | 863.17 / 862.5 |
| A | Brief | 4.222 / 4.031 | 12.490 / 11.124 | 986.17 / 989.5 |
| B | Local | 3.658 / 2.950 | 13.208 / 12.419 | 881.50 / 893.5 |
| B | Brief | 4.414 / 3.763 | 13.296 / 10.949 | 1,068.17 / 1,067.5 |

Task rows show mean / median over three observations. Participants ran sequentially in the fixed order A7, A8, G7, G8, O7, O8. Each did A before B. Odd IDs used local lookup first. The second task may benefit from familiarity. Requested settings were `gpt-6.3-astra` with medium reasoning effort, `gemini-4-neon` with medium thought level via Antigravity and `claude-opus-5-5` with medium effort via pool2. Gemini provided no separate executed-model confirmation.

## Cost accounting

| Visible tokens across the six tasks | Local | Brief |
| --- | ---: | ---: |
| Timed command inputs | 539 | 538 |
| Search outputs | 715 | 1,645 |
| Other timed outputs | 2,451 | 2,451 |
| Allocated shared inputs and outputs | 1,529 | 1,529 |
| Total | 5,234 | 6,163 |

The difference of 929 tokens comes from 930 additional search output tokens and one fewer command input token. All six matched repairs cost more visible tokens with the CLI.

Scoring used tiktoken 0.14.0 with cached `cl100k_base`. It counts canonical command arguments, each question, all tool output and the exact visible launch and final replies. A second count against the private event logs agreed for every task. Each participant contributed 239 launch tokens, 8 prompt command tokens, 257 instruction tokens and 5 final answer tokens (9 for O7). Half of that shared cost goes to each task. The common launch included a final instruction identifying a source directory and prohibiting access. Local paths affect counts and are omitted here. For another launch, pass its exact text through the private `launch` field in the [scoring instructions](README.md#score-completed-runs).

Provider tokenization, hidden reasoning, system instructions, tool schemas, transport wrappers, context replay, cache charges and billing are outside these observations. The counts measure visible text in this protocol.

## Timing and setup

- Each task clock starts immediately before flushing its question. Request time is recorded as the subsequent Python command starts running after interpreter startup. Evidence time ends when the runner flushes both exact path and rule pairs. This measures availability, without knowing when the agent read or understood them. Verified time includes model turns, command overhead, waits, edits and Lune. The JSON field `charged_s` extends through the final status output. Agent creation, initial instructions and the reply after verification are outside the clock.
- Search duration brackets reading, matching and formatting text locally or invoking the CLI, decoding and formatting JSON. The CLI alone including process startup and JSON decoding averaged 729.468 ms (median 695.140 ms). The local route uses the Python process already running the command. Neither search timer includes the surrounding agent turn. The total time difference includes substantial variation outside lookup.
- Optimized Windows 1.0.0 candidate SHA-256 `92ad33ec0bdf9887169321f2f0c41c10a5109a140a5678e4a44fc0a9974dc732`. The reused synthetic game had 5,000 Luau modules, 101,000 lines and 2,518,337 source bytes. Its fixture SHA-256 was `5371167655e77d859eceb20e35924bc22edb28d060e558045a468d53aaac1e2c`.
- Source verification took 98.320350 s. Checking 104 existing project rules against their plain text equivalents and linked source states took 2.190220 s. No fresh generation, initialization or rule creation was timed. A new private index read and parsed all 5,000 modules in 1.357091 s, with zero skipped or reused files. OS caches could be warm after verification. Preflight took 5.954355 s including 0.188508 s to prepare local source search. All preparation and fixed preflight lookups are outside the task measurements.
- Each repair offers three expressions per file. Exactly one of nine combinations passed per task in preflight. Lune 0.10.5 checked 2,096 input combinations plus the cap per submission. Scoring compared the accepted source and test script with expected bytes before rerunning all twelve validations.

The sample has only two constrained positive tasks and one participant per model, task and route. Host load, background activity and model service latency were not independently controlled. The test does not measure unrelated requests, arbitrary code synthesis, cross-project isolation or typical costs for other games.
