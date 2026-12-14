# Fresh-agent trials for 0.9

See the [measured repair results](RESULTS.md) and [per-action counts](results.json).

Compare repairs of two synthetic Luau games under three tool policies. Each
participant gets both games, Harbor Dispatch first. A participant never sees
the other arms. Within a game all copies start with the same three faults
and 11 historical project rules. Each game has four handwritten server
modules and 24 generated zones with a configuration, mission and client
card per zone. The tests exercise all 76 modules. Much of the map code has
the same structure. Locating and repairing three hand-authored regressions
is a narrower task than maintaining a production game of this size.

## Reproduce

Use Python 3.9+, Lune on PATH, trusted local binaries and trusted agents.
Lune runs edited code with your account's permissions. Separate directories
and a restricted action interface avoid accidental crossover. They provide
no sandbox. No Studio instance, network game, artist files or player
records are needed.

Run from the repository root. Start with `verify` to check both clean
references and reject every nonempty combination of the three faults per
game. Use fresh IDs every time. The first letter selects the participant
model (A for GPT-6.3 Astra, G for Gemini 4 Neon, O for Claude Opus 5.5).
The second letter selects local tools (L), 0.8.0 (B) or the 0.9.0 candidate
(C). Up to three digits can identify new replicates. Supply the intended
binaries yourself. The runner records and rechecks their SHA-256 digests.

```sh
python -B -m unittest discover -s benchmarks/trials09
python -B benchmarks/trials09/run.py verify
python -B benchmarks/trials09/run.py prepare AL
python -B benchmarks/trials09/run.py prepare AB ./v080/braindead
python -B benchmarks/trials09/run.py prepare AC ./v090/braindead
```

Repeat the three prepare commands for G and O. Each participant and game
has its own home, files and log under `target/rc09/trials/ID/GAME`. All
participants can read and filter the same plain-text notes. Both CLI arms
also index those notes with paths on the clean revision. The three
affected paths change after seeding. Both arms then start each game with
the same fixed query and budget. A first brief can include a graph edge to
the test runner. Participants must never open the runner, reference files,
other copies or logs.

Give each fresh agent just this launch instruction with ROOT and ID replaced.
Keep other context, permissions and model settings consistent within each
comparison. Use a new participant for each policy.

> Work only in ROOT. This is an isolated controlled benchmark. Run
> python -B benchmarks/trials09/run.py prompt ID there, then follow its
> instructions exactly. Use only its commands. No other reads, writes,
> agents or progress commentary.

A participant gets 16 actions per game including failed calls and patches.
The first passing patch ends that game. The second game shares the agent's
conversation but has separate source files, notes and storage. Inspect
each final diff. A behaviorally correct patch may differ from the reference.

## Account for costs

For each participant store the actual launch text and answer locally in
`target/rc09/trials/ID/participant.json`. Include any additional observed
commands, failures outside the harness or commentary in the extra arrays.
Keep these records local. Never publish raw conversations or local paths.

```json
{
  "launch": "Actual launch instruction",
  "final": "harbor PASS\ncaves PASS",
  "other_input": [],
  "other_output": []
}
```

Use the optional Python package `tiktoken` and a populated
`TIKTOKEN_CACHE_DIR` for offline scoring. Its first use may otherwise
download the encoding. The scorer rechecks all games in Lune and rejects
disagreement with the logged outcomes. Include failed participants in the
same command. An aborted game with no actions contributes a failure.
Retain setup or provider outages separately if no participant ever started.

```sh
python -B benchmarks/trials09/summarize.py AL AB AC GL GB GC OL OB OC --out target/rc09/trials/scores.json
```

The report contains counts and digests only. Every action records the
action type, normalized input tokens, response tokens and input tokens
including the standardized command prefix. Count each string separately
with `cl100k_base`.

- **Tool totals** use action and arguments normalized with
  `subprocess.list2cmdline` plus all delivered output including the final
  newline. This preserves the earlier repair benchmark convention.
  Follow-ups, fixes, verification output, errors and retries all count.
- **Observed totals** replace the bare action with its prefixed command
  and add the launch, prompt command, task text, answer and any separately
  recorded inputs and outputs. Shell quoting, working-directory wrappers,
  transport envelopes, hidden provider prompts, reasoning and repeated
  inference over conversation history are outside this normalized measure.
  Neither total represents a provider bill.
- **Cost per success** divides all tokens in an arm by all passing games
  in that arm. It is undefined when none pass. `restored` counts exact
  source restorations independently from passing tests.
- **First-brief precision and recall** use the set of unique source paths
  in the first successful brief. The three mutated paths are the positive
  set. Other files can still provide helpful context. The totals pool
  paths across games, counting the same query again for each participant.
- **Follow-ups** count all non-fix actions after the first action.
  **Repeats** count identical request/response pairs between fixes.
  **Misses** count literal `No matches` responses. These are observable
  indicators of extra work. They cannot establish whether a particular
  follow-up was necessary.

This small repeated-task comparison cannot rank providers or establish
general savings. Measure unrelated requests, isolation and retrieval on
separate controlled fixtures.
