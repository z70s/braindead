# Supplemental Gemini attempts on the 5,000-module fixture

*Historical results · Braindead v0.9.0 · Synthetic game data*

G3 and G4 completed **three of four assigned repairs**. The two
supplemental participants consumed **at least 3,261 observed tokens**.
Both received an extra instruction to wait for a running command to
finish. Their launch instructions cost 193 tokens each, including 87
additional tokens compared with the original protocol. These attempts
are separate from the [original six participants](study-5000.md).

## Results

Times start immediately before the question is emitted. Each row
includes half of that participant's shared conversation tokens.

| Slot | Task | Workflow | Both paths and rules | First correct write | Lune passed | Observed tokens | Outcome |
| --- | --- | --- | ---: | ---: | ---: | ---: | --- |
| G3 | A | Local | 6.667 s | 21.985 s | 22.192 s | 845 | Pass |
| G3 | B | Brief | 26.647 s | — | — | 557 | Incomplete |
| G4 | A | Brief | 5.072 s | 19.058 s | 19.201 s | 980.5 | Pass |
| G4 | B | Local | 6.230 s | 20.966 s | 21.123 s | 878.5 | Pass |

A is the only complete matched comparison. The brief workflow finished A
2.991 seconds sooner and used 135.5 more observed tokens than local lookup.
For B, G3's runner returned both correct paths and rules, then recorded
no further action. No patch was submitted for that task. The host supplied
no assistant result. There is no measured time to a correct repair on B
for this participant, and no evidence that the CLI timed out.

Both assisted starts returned the two required note rows and flagged
partial results. Both local note searches returned three rows, including
the two required rows. First-lookup note precision was 4/4 with the brief
and 4/6 locally. Both retrieved all four required path/rule pairs.
Each of the three submitted patches passed its first Lune check. The
saved source and check scripts matched the expected bytes.

| Workflow | Passed | Observed tokens | Observed tokens per success |
| --- | ---: | ---: | ---: |
| Local | 2/2 | 1,723.5 | 861.75 |
| Automatic brief | 1/2 | 1,537.5 | 1,537.5 |
| Total | 3/4 | 3,261 | 1,087 |

The automatic workflow's cost per success includes the incomplete B
attempt. Missing assistant text makes the affected totals lower bounds.

## Visible text counted with cl100k_base

| Slot | Input | Output | Total | Shared tokens in total | Assistant final |
| --- | ---: | ---: | ---: | ---: | --- |
| G3 | 295 | 1,107 | 1,402 | 468 | Unavailable, counted as zero |
| G4 | 370 | 1,489 | 1,859 | 473 | 5 tokens |

Both counts include the expanded launch, prompt command and instructions,
every recorded runner command, the task statements, lookup output,
source reads and patch results. Shared tokens cover the launch, prompt
command and response, and final answer. The count excludes the system notification for G3. Each runner
command uses normalized Windows argument quoting. Hidden prompts, model
reasoning, tool envelopes and provider billing remain outside the count.

## Accounting across attempts

| Cohort | Local passed | Brief passed | Total passed | Minimum observed tokens |
| --- | ---: | ---: | ---: | ---: |
| Original six, including [G1 and G2](interruptions.md) | 5/6 | 4/6 | 9/12 | 9,256 |
| Supplemental G3 and G4 | 2/2 | 1/2 | 3/4 | 3,261 |
| All assignments | 7/8 | 5/8 | 12/16 | 12,517 |

The final row is a ledger of all assignments. The supplemental launch
changed the waiting instructions and repeated the same two synthetic
tasks. Pooling these attempts as independent matched observations would
overweight one provider. No incomplete attempt was replaced or assigned
a zero-second repair time.
