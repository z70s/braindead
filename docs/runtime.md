# Follow a live purchase

Import the [synthetic Parcel Shop trace](../examples/parcel-shop/parcel-trace.json)
in a copy of the example. No Studio session is required for this step.

```sh
braindead init
braindead trace < parcel-trace.json
braindead timeline --query "name:PurchaseParcel" --limit 4
braindead timeline --query "side:server kind:remote" --limit 4
braindead brief --query PurchaseParcel
braindead dashboard
```

PowerShell users can pipe `Get-Content -Raw parcel-trace.json` into
`braindead trace`. The MCP tool `trace` takes the parsed object in `report`.
The CLI, MCP and Renium plugin expose `timeline`. Use `--offset` to continue.
An import never executes the report or votes on memories. Only the current
game's local store receives trace metadata. The dashboard hides the timeline
in project-only and global-only views. A brief includes runtime observations
in the default view and the private scope.

Each event has a relative time, direction where applicable and a `graph`
comparison with the **current** file index. A `matched` remote has one
compatible file. An `inferred` match has an uncertain side. Other outcomes
include `ambiguous`, `mismatch`, `dynamic`, `unmatched`, `runtime_only`
and `unavailable`. Read `sources` and `partners` as candidates. A run can
predate today's source. Use `source --path FILE --line N` to verify a site.
Filters apply before pagination. Summary counts distinguish the returned
page from all matching events. Briefs consult at most the latest 500 events.

## Capture a new trace

Export the bundled [instrumentation](../instrumentation/Trace.luau)
with `braindead trace-module > Trace.luau` in a UTF-8 shell. Windows PowerShell
5 users should use `braindead trace-module | Set-Content -Encoding utf8 Trace.luau`.
Keep the module in a location available to both sides, such as ReplicatedStorage.
Require it in each runtime, call `Trace.start()`, and instrument the small
set of operations you want to check. For example, a server script can call
`Trace.observe(event)` to record deliveries while a client sends through
`Trace.fireServer(event, ...)`. Avoid personal or confidential labels.
Use an isolated, trusted game whose Studio revision matches your local files.
For a game that sets a completion flag after the test, run

```sh
braindead test --trace -- --until "shared.Ready == true"
```

The wrapper supplies both result flags. It forwards Renium output to stdout,
including any identifying report fields. Keep reports private. The importer
writes only sanitized event metadata to the local game store. Check stderr
for import warnings. Renium's exit status describes the test, not successful
trace capture. To collect custom results, run Renium directly and import the
report separately.

## Recording path

1. Copy `Trace.luau` into the game, for example as `ReplicatedStorage.Trace`, so that
   server scripts and LocalScripts can require it.
2. In each runtime you want to observe, call `Trace.start()` and route the
   interesting calls through the module (see the API below). Nothing is recorded
   before `start` or after `stop`.
3. Read the buffer at the end of a playtest with Renium's own result chunks:

   ```sh
   rbx --output-mode json test --until 'shared.Ready' \
     --result 'return shared.BraindeadTrace.export()' \
     --client-result 'return shared.BraindeadTrace.export()' > report.json
   ```

   `export()` returns one JSON string. Renium returns it as the `result` and
   `clientResult` fields. The module keeps its buffer in `shared.BraindeadTrace`
   because a Renium chunk can have its own `require` cache; the documented Renium
   pattern `--until 'shared.Ready'` relies on game scripts and chunks seeing the same
   `shared` table.
4. Import the report with `braindead trace < report.json`.

Other inputs that work because they contain the same payloads:

- Console entries. With `Trace.start({console = true})` every event is also printed
  as one line `[braindead.trace] {json}`. Any string in the report that contains this
  marker is parsed, for example `console` and `clientConsole` entries of `rbx test`
  (`--console N`), `untilConsole.entry`, or entries of `rbx --output-mode json co`.
  Use this for clients beyond the first one, which `--client-result` does not reach.
- Renium tables: `{"_type":"Table","entries":[{key,value}]}` and returned tables are
  walked like any other JSON, so a payload returned inside a table is found.
- Detached runners: `rbx lc --collect NAME PLAYER` returns `state` and `results`; a
  payload stored there is found as well.
- Offline import: a bare payload object (or a file of one) can be passed directly.

The report is walked recursively. Only objects with `"format": "braindead.trace"`,
strings that start with `{` and contain that format, and strings that contain the
console marker are parsed. Every other value is ignored and never stored.

## Trace.luau API

| Call | Side | Records |
| --- | --- | --- |
| `Trace.start({capacity?, console?})` | both | starts recording; ring buffer of `capacity` events (default 2000, max 10000) |
| `Trace.stop()` | both | stops recording and disconnects every watch and observer |
| `Trace.clear()` | both | empties the buffer; sequence numbers keep counting |
| `Trace.mark(name, action?)` | both | `marker`, action defaults to `mark` |
| `Trace.watch(instance, {props}, {attributes?, label?})` | both | `state` with action `property` or `attribute`, `prop` and `vt` (typeof of the new value) |
| `Trace.observe(remoteEvent, label?)` | both | an extra listener: `receive`, `c2s` on the server, `s2c` on a client |
| `Trace.fireServer(remote, ...)` | client | `fire`, `c2s`, then `remote:FireServer(...)` |
| `Trace.fireClient(remote, player, ...)` | server | `fire`, `s2c`, then `remote:FireClient(player, ...)` |
| `Trace.fireAllClients(remote, ...)` | server | `fire`, `s2c`, then `remote:FireAllClients(...)` |
| `Trace.invokeServer(remoteFunction, ...)` | client | `invoke`, then `return` or `error` (the error is re-raised) |
| `Trace.handleInvoke(remoteFunction, handler)` | server | sets `OnServerInvoke`; `receive`, then `return` or `error` |
| `Trace.export({after?, max?, chars?})` | both | JSON string, oldest first (see paging) |

`observe` accepts `RemoteEvent` and `UnreliableRemoteEvent`. A `RemoteFunction`
cannot be observed without replacing its callback, so use `invokeServer` or
`handleInvoke`. `RemoteFunction:InvokeClient` has no wrapper. Connect `observe` after
the game's own `OnClientEvent` handler: Roblox delivers events queued before the
first connection to that connection only.

Labels: a `label` argument wins. Otherwise the instance name is used, except for
instances under `Players` or inside a player's character, which are labelled by
`ClassName`, so player names never become labels.

Example:

```lua
local Trace = require(game.ReplicatedStorage.Trace)
Trace.start()
Trace.mark("Round", "begin")
Trace.watch(workspace.Door, {"Transparency"}, {attributes = {"Locked"}, label = "Door"})
Trace.observe(game.ReplicatedStorage.Remotes.BuyItem)
```

## Payload format (`braindead.trace` v1)

```json
{"format":"braindead.trace","v":1,"side":"server","dropped":0,"more":false,"next":12,
 "events":[
   [9, 1765700000094, "m", "Round", "begin"],
   [10, 1765700000104, "r", "BuyItem", "receive", {"d":"c2s","via":"RemoteEvent","n":2}],
   [11, 1765700000115, "s", "Door", "attribute", {"p":"Locked","vt":"boolean"}]
 ]}
```

Each event is `[seq, serverTimeMs, kind, label, action, detail?]`:

- `seq`: per-runtime counter, starts at 1, below 2^53.
- `serverTimeMs`: `math.floor(workspace:GetServerTimeNow() * 1000)`, the same clock
  on server and client, so both sides sort onto one axis.
- `kind`: `r` remote, `s` state, `m` marker (the long names are accepted too).
- `detail` for remotes: `d` (`c2s` or `s2c`), `via` (`RemoteEvent`,
  `UnreliableRemoteEvent`, `RemoteFunction`), optional `n` (argument or result count,
  0 to 255). For state: `p` (property or attribute name) and optional `vt`.
- `dropped`: events the ring buffer overwrote. `more` and `next` describe paging.

A console line carries the same object with one event: `[braindead.trace] {...}`.

Paging: `export()` returns at most `max` events (default 200, max 1000) and keeps a
page below about `chars` characters (default 11000), because Renium cuts printed
results longer than 12,000 characters. When `more` is true, export again with
`{after = <next>}`; `ingest` warns `trace export has more pages`.

## Stored data and timeline

`trace` returns, for example:

```json
{"run":3,"imported":10,"duplicates":1,"rejected":{"name":2},"reportedDropped":0,
 "sources":{"payload":9,"console":1},"warnings":[],"evictedRuns":0,"totalEvents":180}
```

Every report with at least one accepted event becomes one run. Event times are stored
relative to the earliest event of that run (`ms`); absolute server time is not kept.
Events appearing twice (as a result and as a console line, same side, `seq` and time)
are counted once under `duplicates`. A report whose normalized events equal an
existing run is not stored again; the result carries `duplicateOf`. A report without
events creates no storage and returns `run: null`.

`timeline` returns:

```json
{"events":[
   {"run":3,"ms":0,"side":"server","kind":"marker","name":"Round","action":"begin","seq":9},
   {"run":3,"ms":21,"side":"server","kind":"state","name":"Door","action":"attribute","seq":11,
    "prop":"Locked","vt":"boolean"},
   {"run":3,"ms":31,"side":"client","kind":"remote","name":"BuyItem","action":"fire","seq":1,
    "dir":"c2s","via":"RemoteEvent","argc":2}],
 "total":3,"offset":0,"limit":50,"nextOffset":null,
 "runs":[{"run":3,"importedAt":"2026-12-14T10:00:00Z","events":3,"spanMs":31,
          "reportedDropped":0,"sources":{"payload":3,"console":0},"warnings":[]}]}
```

Events are ordered by
run, then `ms`, then side (`client` before `server` at equal `ms`), then `seq`.
`side` is `client` or `server`, `kind` is `remote`, `state` or `marker`. `seq` is
included for ordering within a side.

Query terms are separated by spaces and must all match (at most 8, each up to 128
characters, case-insensitive): `side:client`, `kind:remote`, `run:3`, `name:Door`
(exact label), `action:fire` (exact), and any other term as a substring of label,
action or `prop`. `limit` is capped at 500; `limit` 0 returns only counts.
`nextOffset` is set while more events match.

The private `runtime-<project hash>` directory contains `runtime-v1.json` and `.runtime.lock`. The file is
rewritten atomically (temporary file in the same directory, `fsync`, rename) under an
exclusive lock. `timeline` never creates anything.

## Sanitizing

`ingest` rebuilds every event from allowlists; unknown fields are dropped and
nothing from the report is copied verbatim.

- Labels, marker actions and `prop`: characters outside `[A-Za-z0-9_.:/#-]` become
  `_`, repeated `_` collapse and ends are trimmed, cut to 64 characters. In each
  `[A-Za-z0-9-]` word, a value that is hex once `-` is removed, at least 8 long and
  contains a digit becomes `#` (GUIDs, job IDs, hashes), and every run of 5 or more
  digits becomes `#` (user, asset, place IDs, prices). The rule is applied until the
  result is stable. Example: `Player_1234567890 bought <script>` becomes
  `Player_#_bought_script`.
- Remote and state actions, `dir`, `via` and `side` must match fixed lists; an
  unknown `vt` is stored as `other`.
- Never stored: remote arguments and results, property and attribute values, console
  text other than accepted events, report fields, player references, absolute times.
- Rejected events are counted by reason in `rejected`: `shape`, `time`, `kind`,
  `name`, `action`, `detail`, `version`, `side`, `size`, `unparsable`, `limit`.
- On load, every stored event is validated again with the same rules
  (`deny_unknown_fields`); a tampered or corrupt store is an error, never trusted.

Labels you choose are stored as written after sanitizing. Do not put personal data
into labels or marker names; the digit masking does not recognise names.

## Limits

| Limit | Value |
| --- | --- |
| JSON values walked per report | 250,000 (error) |
| Nesting depth of a report | 32 (error) |
| Trace payloads per report | 256 |
| Size of one embedded JSON string | 2 MiB |
| Events read per report | 20,000 |
| Events stored per run | 10,000 |
| Span of one run | 24 hours of server time |
| Runs kept | 50, oldest evicted first |
| Events kept in total | 50,000, oldest runs evicted first |
| Store file | 16 MiB |
| Timeline page | 500 events |
| Luau buffer | 2000 events default, 10000 max, per runtime |

## Storage safety

`dir` must be absolute and must not contain `.` or `..`. `dir` itself, the nearest
existing ancestor when `dir` must be created, `runtime-v1.json` and `.runtime.lock`
must not be symbolic links, junctions or other reparse points. Links are refused,
not followed. Ancestors above the nearest existing one are trusted to the caller.
A link created between the check and the write by another local process is outside
this protection.

## Known gaps

A Windows Studio playtest with Renium 0.6.17 returned both export strings and passed six client and six server checks in an isolated test place. The run included function calls, event delivery, markers and attribute changes. The following limits still apply.

- The exact JSON shape of console entries: the importer scans every string, so it
  does not depend on the field name, but this was tested only with `message`.
- Whether `--output-mode json` applies the 12,000-character cut and the console
  folding (` (xN)`, ` (+N similar)`) of text output. The importer warns when it sees
  a folding suffix after a marked line; folded lines lose events.
- `HttpService:JSONEncode` precision for 13-digit millisecond values.
- `GetServerTimeNow` on a client is synchronised with the server but can be off by
  some milliseconds, so a client event can appear a little before the server event
  that caused it.
- Several clients are not told apart: all are `side: "client"`, because the module
  records no player identity.

`Trace.luau` was checked with `rbx ck` (syntax) and exercised under Lune with mocked
Roblox globals (`instrumentation/trace_harness.luau`) as well as in a local Studio test place.

## Reproduce the offline harness

The Lune harness supplies simulated Roblox objects. Run these commands
from the repository root. The Rust suite checks the resulting format.

```sh
rbx ck instrumentation/Trace.luau
lune run instrumentation/trace_harness.luau instrumentation/Trace.luau target/trace-report.json
cargo test --locked
```
