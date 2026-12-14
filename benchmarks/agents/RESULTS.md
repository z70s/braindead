# Multi-file repair results

All 24 agents passed the Lune checks with their first patch. Each repair
involved three files. Local tools with access to the project notes cost
less overall than starting every repair with `brief`.

## Cost per successful repair

Each row covers the same six combinations of model and task. The default
prompt asked agents to minimize tool input and output. The focused prompt
also suggested searching for distinctive names and reading 8–16 lines at
a time. Both groups could expand their reads as needed.

| Reading policy | Start | Passed | Actions | Tool tokens | Tokens per success |
| --- | --- | ---: | ---: | ---: | ---: |
| Default | Local | 6/6 | 37 | 9,208 | 1,534.7 |
| Default | `brief` | 6/6 | 37 | 11,926 | 1,987.7 |
| Focused | Local | 6/6 | 43 | 9,194 | 1,532.3 |
| Focused | `brief` | 6/6 | 44 | 9,490 | 1,581.7 |

Starting with `brief` cost 29.5% more than local lookup under the default
policy and 3.2% more with focused reading. The focused `brief` group used
20.4% fewer tokens than the default `brief` group and made seven more
calls. One broad search for `streak` returned 642 tokens. A search for
`STREAK_STEP` in the same game returned 47.

The focused groups differed by just 296 tokens in total. One agent used
335 tokens on three `impact` calls to check dependencies. Those calls
count toward the cost, as do all local searches and reads.

## Individual trials

Each cell gives the total tool tokens for one fresh agent. Only one of
the twelve paired comparisons favored `brief` on token count.

| Game | Model | Local | `brief` | Focused local | Focused `brief` |
| --- | --- | ---: | ---: | ---: | ---: |
| Parcel Shop | Claude Opus 5.5 | 931 | 1,246 | 813 | 934 |
| Parcel Shop | Gemini 4 Neon | 1,266 | 1,323 | 1,102 | 1,220 |
| Session transfer | GPT-6.3 Astra | 1,512 | 2,081 | 1,097 | 1,131 |
| Session transfer | Gemini 4 Neon | 2,283 | 2,429 | 2,038 | 1,488 |
| Obstacle course | GPT-6.3 Astra | 1,112 | 1,987 | 2,067 | 2,249 |
| Obstacle course | Claude Opus 5.5 | 2,104 | 2,860 | 2,077 | 2,468 |

We checked every patch against the clean source and ran Lune again.
Nineteen restored the reference lines. Four session patches supplied
a zero fallback when loading the saved sequence. One checked both
server and session identity. All passed. We also verified that each
game rejected all seven nonempty combinations of the three faults.

## What the first brief missed

The [measured build](https://github.com/z70s/braindead/commit/f67e4f421d0030675b30b875cb9c6eec6bd80d2d)
identified all three affected paths for Parcel Shop and session transfer.
In all four obstacle course runs it identified only two. A general course
catalog note occupied a slot that could have shown the win streak rule
and `src/RewardCalculator.luau`.

After changing how a full brief selects distinct topics, we replayed the
three initial queries on fresh broken copies at budget 900. All nine
affected paths appeared across the three responses, up from eight.
This replay checks retrieval only. The table above retains the original
repair measurements.

Two fresh agents then repeated the focused obstacle course repair with
the updated build. Both saw all three paths and restored the reference
code in their first patch. GPT-6.3 Astra used 7 actions and 1,421 tool
tokens. Claude Opus 5.5 used 8 actions and 2,439 tool tokens. These two
checks had no new local control. Their counts are separate from the
24 paired runs and cannot isolate the effect of the change.

## Scope of the evidence

- The [run record](results.json) includes the model, reading policy,
  fixture digest, binary digest where applicable, and input and output
  counts for each action. [Reproduction steps](README.md) describe the
  prompts, fault injection, tool restrictions and scoring.
- Both groups had the same historical notes for each game. Local
  agents could request them as text. The other group had to start with a
  fixed `brief` query, then could use either interface. No participant
  worked on a game it had authored. Two initial setup commands for the
  focused Claude Parcel Shop pair had an extra argument. They failed
  before displaying the task or recording actions. Fresh agents ran the
  corrected commands.
- We counted normalized commands and responses with `cl100k_base`,
  including follow-ups, patch text and test results. Setup, prompts,
  model reasoning, transport overhead and final answers are excluded.
  Provider billing and inference speed cannot be inferred from these counts.
- These are small, purpose-built games with explicit bug reports, local
  tests and one run per cell. They cannot establish a model ranking or
  predict performance on an unfamiliar production game. The separate
  [retrieval benchmark](../context/RESULTS.md) measures scripted lookups.
