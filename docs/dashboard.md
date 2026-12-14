# Local dashboard

Run `braindead dashboard` in your game folder. Open the private link printed in
the terminal. Keep the command running while you work and press Ctrl+C to stop
it. Each launch uses a new port and a random path on `127.0.0.1`. The dashboard
opens neither a browser nor Studio. Its scripts, styles and graphics ship
inside the executable.

## Choose a scope

Run `braindead init` once in a game to enable project and private storage.
Before initialization, only global memory is available.

| Command in an initialized game | Memory | Architecture | Timeline |
| --- | --- | --- | --- |
| `braindead dashboard` | All three scopes | Yes | Yes |
| `braindead dashboard --scope project` | Shared project notes | Yes | No |
| `braindead dashboard --scope private` | Personal notes for this game | No | Yes |
| `braindead dashboard --scope global` | Personal notes across games | No | No |

Use `--scope project` when sharing your screen with teammates. The server
enforces the launch scope. Selecting a filter inside **Memory** only changes
the displayed list.

## Memory

Search titles, text, tags, paths and IDs. Each word narrows the results.
Use `#shop` for an exact tag match. Filter by scope, kind, source status or
feedback. **Graph** shows linked memories in the current selection. Open a
memory to inspect its incoming and outgoing links, vote counts and file status.
Recheck notes marked **File changed** or **File missing** before using them.

Choose **Edit** to change a title or body. Save with **Save changes** or
Ctrl+Enter (Command+Enter on macOS). A substantive edit clears previous
feedback. An unchanged save preserves it. If another agent or tab changed
the note, reload the current version before trying again. Titles are limited
to 140 characters on one line and bodies to 8,000 characters.

Use the CLI to create, delete, move or relink notes. You can copy a memory ID
or its `braindead get` command from the detail view.

## Architecture

Search for a script or symbol and select a file in the tree. In the
[Parcel Shop example](../examples/parcel-shop/), open `Pricing.luau` to see
where prices come from and which scripts depend on them.

- **Dependencies** shows incoming and outgoing connections. Follow a file
  to inspect its neighbours. Dashed connections need verification, especially
  when a module or remote is selected at runtime.
- **Impact** groups possible dependents by shortest distance. A change to
  `Pricing.luau` directly affects `ShopService.luau` and can reach the server
  script through it. Remote connections can carry impact in either direction.
- **Symbols** and **Remotes** give source locations for closer inspection.
- **Memories** lists linked project notes. This view only receives their
  IDs and titles, even when the dashboard can read personal notes.

The dashboard requests up to 80 files per view. The map draws up to 40
connections per side. Check the rows below it and the warnings for omitted
results. Focus a file or narrow your search to see more detail. For a larger
investigation, use the [code intelligence commands](code.md).

## Timeline

**Timeline** shows imported runtime events for the current game. To try it
offline, open a copy of Parcel Shop and import its synthetic trace before
starting the dashboard.

```sh
braindead init
braindead trace < parcel-trace.json
braindead dashboard
```

In PowerShell, use `Get-Content -Raw parcel-trace.json | braindead trace`
for the import.

Search for `PurchaseParcel`, then filter by run, side or event kind. Select
an event to see its timing, possible source locations, counterparts and
import warnings. **Load more** continues the filtered list.

The comparison uses the current code index. A playtest may predate your
edits, and clock differences can affect client and server ordering. Confirm
a match against the relevant revision. See [runtime tracing](runtime.md)
to capture a new run.

## Navigation and privacy

Press `?` for shortcuts, `/` to search, `j` or `k` to move through results,
`e` to edit the selected memory and `r` to reload. Use **Reload** after an
external change or a new trace import. The dashboard does not continuously
watch files.

Keep the launch link private. The server checks its random path, the exact
host and the request origin. Edits also require a same-origin JSON request
with a dashboard header. The page renders notes as text, uses a restrictive
content security policy and asks browsers not to cache responses.

The dashboard can read indexed scripts and refresh the local index. It does
not execute game code or start playtests. Processes running under your own
account may already have access to the underlying files.
