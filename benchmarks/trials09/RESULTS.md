# Fresh-agent repair results

All 18 game repairs passed Lune. Across six repairs per policy, the 0.9.0
snapshot used 8.3% fewer normalized tool tokens than local lookup and 8.7%
fewer than the published 0.8.0 CLI. Including the measured launch, command
prefixes, task instructions and final responses narrowed the differences
to 2.8% and 6.5%, respectively.

These are results from nine participants. Each participant tackled Harbor
Dispatch and then Lantern Delve in one conversation. There was one fresh
participant per model and policy. All could read and filter the same 11
project notes for each game. The two assisted groups also had to start
each game with a fixed `brief --budget 900` query.

## Cost across all attempts

| Policy | Passed | Actions | Tool input | Tool output | Tool total | Tool per success | Observed total | Observed per success |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Local lookup | 6/6 | 43 | 718 | 6,089 | 6,807 | 1,134.5 | 8,777 | 1,462.8 |
| 0.8.0 | 6/6 | 40 | 798 | 6,040 | 6,838 | 1,139.7 | 9,118 | 1,519.7 |
| 0.9.0 snapshot | 6/6 | 41 | 799 | 5,442 | 6,241 | 1,040.2 | 8,528 | 1,421.3 |

The [protocol](README.md) defines both totals. Both include retries, patch
text, follow-ups and check output. We counted normalized text once per
message or action with `cl100k_base`. We could not measure hidden prompts,
reasoning, tool envelopes or the cost of processing earlier turns again.
Provider billing can differ. The [run record](results.json) contains
per-action counts, prompt and answer counts, fixture hashes and the actual
executable hashes. The 0.9.0 snapshot starts with SHA-256 `862e93dce6c7`.
The release archives are separate builds.

## Results by game

Each cell gives tool tokens for a single repair.

| Model | Game | Local | 0.8.0 | 0.9.0 snapshot |
| --- | --- | ---: | ---: | ---: |
| GPT-6.3 Astra | Harbor | 815 | 933 | 639 |
| GPT-6.3 Astra | Caves | 630 | 1,071 | 851 |
| Gemini 4 Neon | Harbor | 1,689 | 1,735 | 1,870 |
| Gemini 4 Neon | Caves | 1,396 | 1,113 | 1,085 |
| Claude Opus 5.5 | Harbor | 1,475 | 1,085 | 916 |
| Claude Opus 5.5 | Caves | 802 | 901 | 880 |

The snapshot beat local lookup in three of six paired repairs and 0.8.0 in
five of six. In the Gemini Harbor runs, both local lookup and the snapshot
needed a second patch after the first produced a syntax error. We retained
both failed attempts. All other patches passed on the first attempt.
An independent rerun of the checks confirmed all 18 final trees. Diff
review found two variations from the reference. Harbor repairs used a
different separator in the receipt key. Caves repairs accepted a beacon
count at or above the required count. The game supplies only valid beacon
IDs, so a participant cannot exceed that count under the tested rules.

## What the first call returned

The six initial brief responses took 1,896 output tokens on 0.8.0 and
1,571 on the snapshot. For both builds, the first responses named 15
of 18 expected faulty paths and 18 distinct paths in total across the six
tasks. Precision and recall were both 83.3%. Each Harbor response missed
the receipt module. Each Caves response included all three faulty files
and the unmodified run coordinator. These figures repeat the same two
queries across the three models.

Local participants used 30 follow-up lookups, compared with 28 on each
assisted policy. Local searches returned two literal misses. There were
no identical repeated requests with identical responses between edits.
A useful exploratory lookup can miss, and differently worded calls can
still retrieve overlapping evidence.

## Interpretation

The games are purpose-built simulations. Each has 76 source files, chiefly
generated configurations, missions and cards. Faults affect three of the
four handwritten server modules. The models could choose very different
searches and read windows. A single run per cell cannot predict savings
on a different project or establish a provider ranking. These repair
tasks contain no negative or cross-project retrieval cases. See the
[controlled replay](../replay09/) for independent negative lookups and
[isolated library tests](../../tests/library09.rs) for cross-project use.
