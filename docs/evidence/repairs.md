# Time to a verified repair

*Historical results · Braindead v0.9.0 · Synthetic game data*

Across six matched comparisons, agents using an automatic task brief finished
all six repairs sooner. **Median time to a passing Lune check was 8.95 seconds
with the brief and 12.85 seconds with local lookup.** Each workflow passed
6/6 repairs on its first patch. These measurements cover two small,
well-documented fixes on synthetic games.

## What the timer measured

The clock started immediately before the runner printed each task. All three
milestones below use that same start. Times include agent pauses, tool
round trips after the question, lookups, edits and checks up to each event.
The automatic arm ran a real Windows CLI process during the start command.
The local arm received the question and chose its first search.

| Milestone | Local median | With brief median | Local mean | With brief mean |
| --- | ---: | ---: | ---: | ---: |
| Path and full rule first available | 4.007 s | 0.496 s | 5.066 s | 0.653 s |
| First correct file write | 12.659 s | 8.805 s | 14.587 s | 10.277 s |
| Lune passed | 12.854 s | 8.949 s | 14.741 s | 10.388 s |

“Available” means the runner flushed output containing the exact target path
and rule. The clock cannot tell when a model noticed or understood the rule.
One local lookup returned all 32 notes, with the answer at position 11.
The other five returned one or two notes. Each automatic brief included
the correct rule, file and function in its memory row, another code file
and a partial-result flag. Three assisted runs also checked the plain notes.

The first correct write is the timestamp just after saving the change that
later passed Lune. Verification ends when Lune returns successfully. Launch,
initial runner instructions, project preparation, the initial process startup
before the question and final status reporting are outside the measured times.

## Matched repairs

All times are seconds. Each row compares the same task and requested model
in two separate conversations. Each workflow passed on the first attempt
in every row. The last column gives the faster workflow for all three
milestones.

| Requested model | Task | Local path + rule | Brief path + rule | Local write | Brief write | Local verified | Brief verified | Faster |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| GPT-6.3 Astra | A | 4.875 | 1.456 | 14.941 | 8.091 | 15.058 | 8.249 | Brief |
| GPT-6.3 Astra | B | 2.974 | 0.594 | 10.376 | 9.519 | 10.651 | 9.649 | Brief |
| Gemini 4 Neon | A | 10.395 | 0.427 | 26.700 | 14.332 | 26.804 | 14.425 | Brief |
| Gemini 4 Neon | B | 6.784 | 0.447 | 17.873 | 16.359 | 18.071 | 16.448 | Brief |
| Claude Opus 5.5 | A | 3.139 | 0.469 | 9.818 | 6.439 | 9.935 | 6.541 | Brief |
| Claude Opus 5.5 | B | 2.228 | 0.523 | 7.811 | 6.922 | 7.924 | 7.015 | Brief |

The median paired reduction in verification time was 2.509 seconds,
ranging from 0.909 to 12.379 seconds. Comparing the medians of the two
groups separately gives a 30.4% reduction. The means differ by 29.5%.
The largest difference came from the task where a local participant
retrieved all the notes. All observations are included.

Local participants used 27 runner commands and assisted participants used
21. The counts include start and patch. Each assisted start also ran one
embedded CLI brief. Counting that internal lookup separately adds six
operations to the assisted group. Every patch started one Lune process.
No participant timed out, failed a patch or needed a reserve slot.

## Setup outside the timer

Both arms had separate copies of the game, including identical source and
searchable plain-text notes. Setup includes copying and checking files and
confirming that the original fails the hidden test. Each assisted copy also
had project memory, its own local home, initialization and a fresh index.
The header “init + index” covers only those two CLI operations.

| Requested model | Task | Local setup | Assisted setup | Assisted init + index | First patches passed |
| --- | --- | ---: | ---: | ---: | ---: |
| GPT-6.3 Astra | A | 1.242 s | 1.600 s | 0.356 s | 2/2 |
| GPT-6.3 Astra | B | 0.837 s | 1.536 s | 0.336 s | 2/2 |
| Gemini 4 Neon | A | 0.782 s | 1.223 s | 0.299 s | 2/2 |
| Gemini 4 Neon | B | 0.901 s | 1.153 s | 0.280 s | 2/2 |
| Claude Opus 5.5 | A | 0.902 s | 1.106 s | 0.285 s | 2/2 |
| Claude Opus 5.5 | B | 0.880 s | 1.192 s | 0.282 s | 2/2 |
| Median | | 0.891 s | 1.208 s | 0.292 s | |
| Mean | | 0.924 s | 1.302 s | 0.306 s | |

The median index command alone took 0.237 seconds. Once the question was
printed, the embedded CLI took a median 0.492 seconds, including process
startup and JSON parsing. Its six calls ranged from 0.427 to 1.455 seconds.

The two shared fixtures were generated and checked once, taking 3.584 and
3.628 seconds. Initializing their memory, saving 32 rules per game,
checking file hashes and running a trial brief took another 2.612 and
2.633 seconds. These seed costs precede the per-copy setup above. Preparing
all 24 game copies, including the 12 unused reserve copies, took 15.946
seconds overall with concurrent workers. Overlapping times cannot be added
to obtain wall time. The experiment assumes existing documented rules.
It did not measure the human effort to discover or author them.

## Design and limits

Six fresh participants used the public Windows x64 release of Braindead
0.9.0 and Lune 0.10.5. The requested models were GPT-6.3 Astra,
Gemini 4 Neon and Claude Opus 5.5. Model attribution comes from the
launch requests.

Each model had two fresh conversations. Both tackled A first and B second.
One used local lookup for A and a brief for B. The other reversed those
assignments. The same agent handled both tasks in its conversation, so
experience with the first task could affect the second. Some runs overlapped
in time. Scheduling, machine load, provider latency and prior turns can
influence the observations.

Each game had 128 Luau modules and 32 rules. Tidal Routes had 3,573 lines
and needed a crate threshold corrected for skiff payouts. Lantern Patrol
had 3,574 lines and needed a free-time allowance fixed for oil charges.
Each error required one integer replacement. The hidden Lune checks covered
2,096 input combinations and an auxiliary call per task. All 12 final
trees passed a separate rerun, matched the reference edit and retained the
other source files and notes byte for byte.

Both workflows allowed plain note lookup, source search and numbered reads.
Only the assisted arm inserted a pre-indexed brief with budget 900 into
the first response. The local arm needed a separate search command to
receive the rule. This design measures the combined effect of retrieval
and the automatic first lookup. It cannot separate the cost of the extra
agent turn from the search method. With one pair per model and only two
tasks, the results cannot predict typical savings, cold-start performance,
larger feature work or model rankings.
