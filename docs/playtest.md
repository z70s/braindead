# Learning from Renium playtests

Use one confirmed game. If [hook setup](hooks.md) already initialized it,
skip `init`. Otherwise run `braindead init` once with permission in the
game directory. Choose either an existing report or a new Studio test.
Both paths use the same local analysis. Setup and hooks never start Play.
Confirm the intended place, binding and authorization before a live test.

## Run a test

Only the standalone CLI launches Play. Install a trusted Renium executable
on an absolute PATH entry outside the game repository. Open the intended
place in Studio. From the game directory, a server readiness check could be

```sh
braindead test -- --until "shared.Ready == true" --timeout 20 --result "return shared.Pass == true"
```

Replace those conditions with the actual game checks. Use
`braindead test -- --help` for the installed flags. Arguments after the
separator go directly to `rbx --output-mode json test` in the selected
game directory. The wrapper reserves `--project`, `--place`, `--fields`
and `--output-mode`. Use `braindead --root PATH test -- ...` to select
another game. There is no shell expansion by Braindead.

Renium runs the supplied Luau. Review arguments before launching. In
particular, `--push` sends project changes to Studio, `--restart` restarts
the current session and `--keep-open` leaves Play running. Braindead adds
none of these flags automatically. The CLI forwards Renium's stdout and
stderr and preserves ordinary exit codes. A nonzero exit always records a
failed run even if the JSON says otherwise. Missing, invalid or oversized
output after a zero exit yields an inconclusive summary. Help creates no
entry. A storage failure produces a warning on stderr.

## Check one saved memory

When a wait directly tests the claim in a saved memory, associate it with
the run by putting `--verify ID` before the separator. Replace `ID` with
the actual memory ID and choose an assertion that exercises the fix.

```sh
braindead test --verify ID -- --until "shared.ReceiptReplayGrantedOnce == true"
```

Braindead checks the memory before starting Play. A missing memory or a
changed or missing linked file stops the command. The ID stays in
Braindead. Renium receives only the test flags.

An exit code of zero, a passing report with no failure signals and at least
one positive `until.ok`, `clientUntil.ok` or `untilConsole.matched` together
earn **one helpful vote**. The memory and any linked source must still
match when the vote is applied. Unlinked memories are also eligible.
Braindead reports the vote or the reason for skipping it on stderr.
Generic success, a result value alone and offline imports never earn
votes. Failed tests do not create negative votes. The caller is responsible
for selecting a test relevant to the memory.

## Import a report offline

For automatic checks, keep a complete Renium JSON file in the private
[report inbox](workflow.md#report-inbox). Verify that the inbox is
ignored and untracked before adding files. A Stop hook calls `finish` to
inspect it. To associate a report with one specific task instead, use
`sync --task TASK --report PATH` with that task ID and an ignored
project-relative file outside the inbox. Imported passes cannot establish
which source revision was tested or clear previous failures.

Pipe one UTF-8 JSON object to `braindead learn`. For example, in PowerShell

```powershell
Get-Content -Raw -LiteralPath report.json | braindead --json learn
```

In a POSIX shell use `braindead --json learn < report.json`. Both accept
up to 8 MiB on stdin. The MCP `learn` tool accepts the object under
`report`. Importing a report never starts a process or evaluates its contents.

For manual `learn`, the smallest success report is `{"ok":true}`.
The [automatic workflow](workflow.md#report-inbox) in `sync` and `finish`
also requires a recognizable Renium signal, even for an explicit
`--report` file. Examples include boolean `until.ok`, `clientUntil.ok`,
`untilConsole.matched`, `serverReady`, `playersReady` or `stopped`, and
structured `consoleErrors` with a server or client entries array.
An unrelated JSON object with an `ok` field alone cannot establish
a playtest. Both import paths still check outcomes and failure signals.

This example illustrates why a successful Play launch can still produce
a failed test.

```json
{
  "ok": true,
  "stopped": true,
  "until": {"ok": true},
  "consoleErrors": {
    "server": {"entries": [{"message": "DataStore request was added to queue"}]},
    "clients": [{"entries": []}]
  }
}
```

### Recognized fields

The parser follows the [Renium 0.6.17 playtest output](https://github.com/Superwheat/renium/blob/v0.6.17/tools/renium/src/studio/automation/mod.rs).
Use the full JSON output. Compact text omits some fields.

| Field | Interpretation |
|---|---|
| `ok`, `passed` | Boolean. At least one true flag is required for a pass. Any false flag wins. |
| `serverReady`, `playersReady`, `stopped`, `timedOut` | False readiness or stop, a stop error object or a true timeout indicates failure. |
| `until`, `clientUntil`, `untilConsole` | Wait objects require `ok: true` or, for console, `matched: true`, unless they contain a failure signal. |
| Waits, `result`, `clientResult`, `at`, `shot` | A literal false, non-null `error`, true `timedOut`, or false `ok`, `passed`, `matched`, `moved` or `conditionMet` fails the check. Return an explicit boolean assertion for game logic. |
| `error`, `errors` | A non-null error or a nonempty array of errors fails the run. |
| `consoleErrors` | The object can contain an `error`, a `server` and an array of `clients`. Each side has an `entries` array or an `error`. Any entry or side error counts as failure. |
| `console`, `clientConsole` | In a log array, only entries with level `error` or `MessageError` count. An error object indicates collection failed. |

Other fields are ignored. Reports without a recognizable outcome are
rejected on import. Import returns `outcome`, `summary` and `lessons`.
The import command succeeds when it recorded the report, including a
report whose outcome was `failed`. A pass only reflects the checks supplied.

## What survives the session

Each run writes a private `playtest` entry for this game. The summary
includes a timestamp, outcome, fixed field labels and any inferred topics.
Inspect it with `braindead list --scope private --kind playtest`.

With manual `learn` or `test`, the analyzer checks error strings and
error objects' `message` fields for
specific DataStore throttling, Studio API access and missing-instance
patterns. A match adds a reusable local `global` knowledge entry from a
fixed template. These suggestions are labeled inferred and unverified.
Identical templates reuse the existing entry. Unknown errors create only
the private summary. Automatic imports through `sync` and `finish`
always stay private. They create no global lessons or votes, and cannot
satisfy a snapshot-bound regression requirement.

No raw messages, arguments, script paths, screenshots, code, identifiers or
return values are copied into memory. The original process output may still
contain sensitive data. Connected agents can see tool inputs and stored
notes. Review a report before passing it through an agent.
