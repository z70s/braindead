# Multi-file Roblox repair trials

Can an agent repair three interacting regressions under a fixed tool budget?
Each participant receives an English bug report and a fresh copy of the
broken game. A real Lune run evaluates the patch. [Results and limitations](RESULTS.md).

| Case | Modules | Required behavior |
| --- | ---: | --- |
| [Parcel Shop](parcel/) | 5 | Combine selected rows, round discounts correctly and deliver to the gift recipient. |
| [Session transfer](session/) | 7 | Honor heartbeats, resume the save sequence and reject a late write from an earlier visit. |
| [Obstacle course](round/) | 7 | Keep the furthest checkpoint, apply protection after respawning and cap streak rewards. |

The games are purpose-built Luau modules. They exercise server and client
logic locally. Session storage and time are deterministic. No live Roblox
services, player records or Studio instance are needed.

## Run a pair

Use Python 3.9+, Lune on PATH and a local Braindead executable. From the
repository root, replace `./braindead` with that executable and use a new
name for every run. Only use trusted code and participants. Lune executes
edited files with the permissions of your user. The directory separation
prevents accidental changes to the reference games, but is no security boundary.

```sh
python -B benchmarks/agents/trial.py prepare example0 session
python -B benchmarks/agents/trial.py prepare example1 session ./braindead
```

Preparation checks the clean game, injects each of the three faults
individually and then injects all three. Every faulty game must fail.
The two participants see the same broken files and have the same
historical notes available via `notes`. The second arm also receives a
Braindead home with those notes linked to the clean revision. File changes
therefore make relevant notes stale. Each home and writable copy lives
under `target/agent-trials/NAME/`. Keep the reference files, tests, mutation
list, logs and other runs out of the participant's context.

Give each fresh agent just its own setup command and instruct it to use
only the actions printed by that command. Use the same model for both
arms. Both agents may search, read, consult project notes and edit source.
The second agent must start with the specified `brief` and may call the
listed read-only tools. A participant has 14 actions including fixes.

```sh
python -B benchmarks/agents/trial.py prompt example0
python -B benchmarks/agents/trial.py prompt example1
```

For the focused reading policy, prepare another two copies and append
`focused` to **both** prompt commands. This asks for distinctive search
terms and small initial reads. It changes no tools, limits or checks.
Use a fresh agent for every trial. An agent who has seen the solution
should not participate again.

A `fix` can replace several unique, single-line literals in one action.
Invalid arguments leave all files alone. Valid edits stay applied after a
failed test. An exit code of zero from the game checks ends the trial.
Review the final diff too. Passing behavior can have more than one valid
implementation. The harness limits the interface by convention and
assumes agents follow the prompt.

## Score the runs

Scoring needs the optional Python package `tiktoken` and its `cl100k_base`
encoding. The first use may download the encoding.

```sh
python -B benchmarks/agents/score.py target/agent-trials/example0 target/agent-trials/example1
python -B -m unittest discover -s benchmarks/agents
```

Each JSON line gives one participant's actions, attempts, errors, success,
tool input and output tokens, and elapsed seconds from the first action
through the last. Input is the action and arguments normalized with
`subprocess.list2cmdline`. Output is the delivered text with a final newline.
Count them separately for every action including failures, follow-ups and
patch verification. The wrapper command, trial name, setup, prompt, tool
framing, provider reasoning and final answer are excluded. Compare total
tokens across all runs in an arm divided by successful repairs in that arm.
If none succeeded, report the failures without a cost per success.

The [published record](results.json) contains step counts and digests.
The `runs` array covers the paired experiment on the named build.
`follow_up` records two additional checks on a different binary.
Each step is an action name, input count and output count. The original
commands and responses stay in the local trial logs. The standard library
tests validate the record and runner protocol. Repeating agent runs can
produce different searches, patches, times and counts.
