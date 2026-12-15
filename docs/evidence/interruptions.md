# Interrupted Gemini attempts on the 5,000-module fixture

*Historical results · Braindead v0.9.0 · Synthetic game data*

The two original Gemini participants used **at least 1,391 observed
tokens** and completed one of four assigned repairs. Both ended their
turns with waiting messages. The table keeps their costs separate from
any later attempts.

| Participant | Task A | Task B | Input | Output | Observed total |
| --- | --- | --- | ---: | ---: | ---: |
| G1 | Local, passed | Automatic brief, no completed start record | 199 | 802 | 1,001 |
| G2 | Automatic brief, no completed start record | Local, never started | 114 | 276 | 390 |
| Total | | | 313 | 1,078 | 1,391 |

G1 passed task A on the first patch after 31.920 seconds. Its four
task commands and their outputs contributed 611 tokens. Each participant
also incurred 390 tokens for the common launch, initial instructions and
actual final response.

| Recorded text | G1 input | G1 output | G2 input | G2 output |
| --- | ---: | ---: | ---: | ---: |
| Launch instruction | 106 | 0 | 106 | 0 |
| Prompt command and instructions | 8 | 267 | 8 | 267 |
| Start A and task statement | 9 | 33 | — | — |
| Note lookup | 10 | 114 | — | — |
| Module read | 32 | 376 | — | — |
| Patch and Lune status | 34 | 3 | — | — |
| Final response | 0 | 9 | 0 | 9 |

The count uses `cl100k_base` once per visible text item. Command input
includes the normalized Windows command prefix. Output includes recorded
line endings. A dash means no completed runner event was available.
The runner prints the task before invoking the automatic CLI lookup but
records the start event only after the subprocess returns. Unrecorded
commands and possible partial outputs therefore contribute no estimated
tokens. No CLI timeout or elapsed repair time can be inferred for those
missing events. Hidden model prompts, reasoning and transport overhead
are outside this count.
