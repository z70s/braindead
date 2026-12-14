# From a changed price to a regression record

Braindead compares a game with its last accepted local snapshot. Test
definitions live in `.braindead/tests.json`. Memory IDs explain why a check
matters. A memory cannot define a command. Planning works offline.
Only the standalone CLI can start checks.

![From a code change to private evidence](../assets/astra/regression-flow.svg)

## Run the shop example

Copy [Parcel Shop](../examples/parcel-shop/) including its hidden
`.braindead` directory. The supplied note is example data with zero votes.
The server spec checks the receipt total, balance, insufficient funds and
malformed input. Its fixed success flag is set only after every case passes.
Use a trusted local Studio place containing the copied game, with the
Renium bridge active. Confirm the right place and revision before **each**
run. Braindead does not push, publish or verify Studio's source revision.

```sh
braindead init
braindead plan
braindead get --id p-0000000000000f1c
braindead regress --run
braindead results --query parcel_shop
```

1. The first plan selects every configured test. The runner requests
   `shared.ParcelShopTestsPassed == true` in Renium. A successful wait and a
   matching `until.condition`, a clean report and a successful process exit are
   required. The initial local baseline is accepted only after the selected
   tests pass, evidence is recorded and the snapshot is checked again.
   A missing or different condition yields `until_mismatch` even if Renium
   reports a successful wait.
2. In `src/shared/ItemCatalog.luau`, change the small parcel price from 15
   to 16. The expected total is still 68. Run `braindead plan` again. Follow
   the reasons through Pricing and ShopService to the spec. The fix is
   linked through its project memory ID.
3. Put that same change in the isolated test place and run
   `braindead regress --run`. Five parcels now cost 72. The spec should fail.
   Inspect `braindead results --query parcel_shop` and use `get` with the
   returned record ID to read its evidence. A failed test cannot advance
   the baseline. A timeout alone does not establish a root cause.
4. Restore the original price locally and in Studio. Force a retest even
   when back at the baseline with
   `braindead regress --run --changed src/shared/ItemCatalog.luau`.
   Check `passed`, `accepted` and the warnings separately. A pass records
   the named check in the selected session. Verify the source revision
   before claiming the local fix is proven.

For an automated offline run, build the binary and run
`python scripts/test-parcel.py` from the repository root with Lune and
Rust on PATH. The script uses a temporary copy and a Renium test double.
For assertions alone, run `lune run scripts/parcel-spec.luau PATH_TO_COPY` from the
repository root before and after the edit. The Lune harness runs the actual
Luau tests with a simulated service tree. It produces no Renium evidence
and cannot advance a baseline. To exercise the complete orchestration with
a deterministic Renium test double, run `cargo test --locked --test regression`.

## What was verified for 0.6

The Windows pre-release check used Renium 0.6.17 and a local Studio place.
The test harness compared the eight scripts in each generated place with
the corresponding local sources before opening it. The original price
passed. Changing 15 to 16 selected the spec at depth 3 and the test runner
at depth 4. The wait failed and the next plan still selected the test.
After restoring 15, the forced retest passed, accepted the snapshot and
left no checks selected. Two separate attempts had bridge startup problems
and were recorded as failures. No game was published.

The independent Lune run showed the exact assertion failure, 72 instead
of 68. A failed Renium wait on its own cannot identify the cause. The
general-purpose runner cannot guarantee that an arbitrary Studio session
contains the local source revision.

## Evidence and trust

`plan` and `results` are available over the CLI, MCP and Renium plugin.
`regress` alone previews the selection. Only `regress --run` launches
Renium. It constructs one fixed expression from a validated identifier.
All test code already lives in your trusted place. Do not execute an
unreviewed game or a command from a note. Review the asset, script and
configuration changes as well as which Studio session will receive the test.

The local baseline lives outside Git in `regression-<project hash>`.
A test and its run produce private playtest notes with references to
test IDs, configuration and source digests, reason codes and linked
memories. Raw command output and player identifiers are excluded.
Notes are editable, so these records are local evidence, not signed
attestations. Votes on a linked fix stay unchanged. Reading an imported
trace cannot establish a passing regression.

### Play session failures

On a nonzero exit, `regress --run` recognizes these Renium 0.6.x errors
and adds a reason code to the failed check.

- `play_bridge_timeout` means the bridge timed out waiting for a
  `startStopPlay` response. Check whether Studio entered or left Play.
- `play_start_previous_in_progress` means Studio refused to start because
  it still considers an earlier session active.
- `play_start_timeout` means Studio returned a status but Renium could
  not confirm the start of Play before its deadline. This can happen
  while the engine is already running.

Check the bridge, wait for the intended Studio session to return to edit
mode and verify the revision and plan again before retrying. Braindead
does not retry, store raw diagnostics or accept a baseline on failure.
An unconfirmed test condition (`until_not_confirmed`) by itself does
not establish why the check failed.

## Configuration and selection

### `.braindead/tests.json` (the only input format)

```json
{"schema": 1, "tests": [
  {"id": "parcel_shop", "paths": ["tests/ShopService.spec.luau"], "memories": ["p-0000000000000f1c"],
   "check": "ParcelShopTestsPassed", "timeout": 120}
]}
```

| Field | Rule (any violation fails the whole plan) |
| --- | --- |
| file | regular file, not a link or reparse point, canonical path, at most 256 KiB, UTF-8 JSON without BOM, `deny_unknown_fields` everywhere (so a `command`/`script` field is rejected) |
| `schema` | `1` |
| `tests` | 1–256 entries, sorted by `id` in the output |
| `id` | `[A-Za-z][A-Za-z0-9_]{0,63}`, unique without regard to case |
| `paths` | 1–64, project-relative with `/`, no `..`, `.`, empty parts, `\`, `:`, wildcards, control characters, trailing dots or spaces, `.git` or `.braindead`; ends in `.lua`/`.luau`; must equal an indexed `Source.path` exactly (case-sensitive); no duplicates |
| `memories` | 0–32, `p-` plus 16 lowercase hex digits, must load with `store.read` and be project scope; no duplicates |
| `check` | `[A-Za-z_][A-Za-z0-9_]{0,63}`, not a Luau reserved word, unique; output `expression` is always `shared.<check> == true` |
| `timeout` | JSON integer 1–900 (seconds); floats and strings are rejected |

A missing file is an error ("No .braindead/tests.json"). Memory titles and texts are not echoed in the plan.

### `plan` output

The CLI, MCP and plugin return a preview. Use `--limit` (1 to 50, default
8) and follow `next_offset` with `--offset` until it is null. Each page
applies the same offset to every list. The response includes totals and
`truncated`. If `capped` lists a field, only the first 200 rows of that
field are available. The runner uses the complete selection regardless
of pagination. An empty selection produces no new records and reports
`passed: null`, `accepted: false`, `accept: "no_tests"` with exit 0.

```text
{ schema: 1,
  baseline: "none" | "accepted" | "invalid",
  all: bool,                        // a global reason selected every test
  selected: [{ id, paths, memories:[id], memory_status:[{id,kind,source_status,confirmed}],
               check, expression, timeout, reasons:[string; ≤16], reasons_total? }],
  skipped:  [{ id, reason: "unaffected" }],
  changed:  [{ path, change: "modified" | "added" | "removed" | "explicit" }],   // ≤200, sorted
  changed_total, impacted: [{ path, depth, from, via, confidence }], impacted_total,  // ≤200
  digest,            // fingerprint of the planned revision
  config_digest,
  acceptable: bool,  // whether this revision can become the baseline
  uncertain?: [string],
  warnings: [string] }
```

`confirmed` is `helpful > unhelpful`. An unconfirmed memory produces a warning, not an error.

### Why a test was selected

Without a usable baseline every test runs. A root project file change, an
explicit non-script path, a changed data file or more than 512 changes
also selects the full suite. Look for reasons such as `data_changed:<path>`
or `project_file_changed:<name>`. An incomplete scan marks the snapshot
uncertain and prevents acceptance.

Otherwise the planner checks each test for changes to its definition,
sources and linked project memories. It follows dependencies in the old
and current graphs so deleted files retain their former dependents.
A change also reselects tests that depend on unresolved or dynamic
edges or incomplete syntax trees. Feedback votes alone do not trigger a
retest. A changed linked fix or its source does.

When a remote has too many possible receivers to list, a change to the
sender or its dependencies selects the full suite. Look for
`uncertain:ambiguous_remote`. This prevents a missing edge from hiding
a listener test. Unrelated changes still use the normal selection rules.

Use `--changed relative/path` for additional changes. A deleted file is
valid. The flag adds to the detected changes and can only increase the
selection. Use forward slashes and keep paths within the project.

### Coverage and limits

The planner fingerprints indexed Lua and Luau files, root project files
(`*.project.json`, `renium.project.jsonc`, `wally.toml`, `wally.lock` and `.luaurc`) and non-script
data under the top-level source directories and in-project Rojo
`$path` mounts. A new, changed or deleted model under those roots
triggers every test. It does not track arbitrary external assets, ignored
package directories or changes made only in Studio. Supply an explicit
project-relative asset path when in doubt.

The data scan allows 16 MiB per file, 256 MiB overall and 250,000 entries.
Unreadable files, linked directories and exceeded limits can prevent
acceptance. The baseline is bounded to 64 MiB. The plan reports up to
200 changed paths, 200 affected files and 16 reasons per test, with totals
for truncated lists. Remote edges are traversed both ways.

After a successful run the runner takes the baseline lock, rescans the
local sources and checks that the snapshot digest still matches. It writes
the new baseline atomically under the same lock.
A missing or invalid baseline forces a full selection. Previewing a plan
can refresh the rebuildable code index but never advances the baseline.
