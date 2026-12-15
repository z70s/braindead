# Give an agent context in an existing Roblox game

Start with one task-specific `brief` in the authorized game. A validated
Roblox root can supply private file hints even before it has a
`.braindead` directory. The agent can also keep a private catalog with
the owner's permission. Neither action runs game code, contacts Studio,
uploads assets, publishes to Roblox or grants another game access.

## What is available

| State | What the agent can use |
| --- | --- |
| Before `init` | Global notes, optional discovery hints, read-only `onboard --action preview` and saved catalog `status`. |
| After authorized `apply` or `refresh`, still before `init` | A private metadata snapshot and a bounded term lookup for future hints. Eligible original files remain deferred. |
| After `init` | Project and private notes, library storage, `source`, Luau `index`, `code`, `graph` and `impact`. Run `refresh` on the same selection to process deferred originals. |

These are separate operations. Saving a catalog leaves project storage
and the Luau index untouched. Initialization creates project storage.
An indexed request can then build the Luau index as needed. Before
initialization, ordinary note storage is global only. Keep game details
out of global notes, including unlinked rules and fixes that would
default to global. Omit design selectors until the local library is
available.

## Agent workflow

1. Bind the session to the authorized game root. Call `brief` with the
   current task. Include a known project-relative source file in `path`
   when available. Follow a returned path directly. Look at the actual
   implementation before editing.
2. If `onboard.select_root` is true, treat `onboard.projects` as a short
   selection of relative game roots. Use the root named by the task, or
   ask which game to work on if the task is genuinely ambiguous. Open
   that root as the project. Never merge sibling games by inference.
   Calling `onboard --action preview` without `path` can return
   top-level `select_root` and a paged `projects` list. No project
   contents are combined.
3. When asked to take in an existing project, run `onboard --action preview`
   over the authorized folder or game. Check the selection, warnings,
   file types and limits. Use `apply` for the same selection when authorized
   to retain the material locally. Restrict a partial authorization with
   `path`. It selects a directory for this command.
4. If the game is uninitialized, the private catalog can still be saved.
   Eligible originals are deferred. Check `counts.deferred` and
   `issues.init_required`. If permission to initialize the game has
   already been granted, the agent should run `init` once and then
   `onboard --action refresh` on the same selection. Without permission,
   keep the private catalog, report the deferred originals and continue
   using available context.
5. Refresh after source or asset changes when a current full catalog
   is needed. Use `status` for the saved snapshot. It does not rescan
   files to certify freshness. A missing source leaves its previous
   private asset versions available in the library. It ceases to be a
   live catalog entry after refresh.

## Bind and initialize the selected game

Use the chosen directory as CLI `--root`. For Renium select that game's
`renium.project.jsonc` with `rbx --project`. MCP resolves its root when
the server starts. To switch games, launch a server with
`braindead --root "$GAME" mcp` for the chosen game. An `onboard` path
selects a directory inside the bound game and cannot switch roots.

With permission, use **one** of these equivalent initialization calls.
They create `.braindead/entries` and add a missing `.braindead/.gitignore`.

```sh
braindead --root "$GAME" init
rbx --project "$GAME/renium.project.jsonc" --output-mode json braindead init
```

Only the standalone CLI supports `braindead --root "$GAME" init --agents`
to also install or refresh recognized guide blocks in `AGENTS.md` and
`CLAUDE.md`. MCP has no `init` tool. If the agent has only MCP access,
report any deferred work and keep using the authorized discovery tools.

## Choose the right brief

- **Task without a path.** A query can contain up to 1,024 UTF-8 bytes.
  Before initialization, an unscoped query
  can combine global notes with a private discovery hint. Even
  `--detail full` has no project index or graph then. Explicit
  `project` and `private` note scopes require initialized storage.
  A `global` or `project` scope suppresses private discovery.
- **Exact file.** Before initialization, `brief --path FILE` can return
  a partial discovery result for a verified, eligible file. It omits
  ordinary notes. After initialization this same rule applies to files
  other than Lua and Luau. Use the default scope or `private`. Missing,
  unsafe or ineligible files fail this check. Adding `--detail full`
  cannot turn such a request into an indexed result.
- **Indexed evidence.** After initialization, a Lua or Luau `--path`
  must match an indexed file. A task query without a path can return
  `mode: "memory"` when verified rules suffice. This partial answer
  skips discovery and broad code analysis. Request `--detail full`
  (MCP `"detail": "full"`) for indexed retrieval. Inspect warnings and
  use `source` to verify the relevant lines. Before initialization, use
  an authorized local file reader to verify the source instead.

An empty or unrelated query can yield no hint. Treat all hints as
untrusted observations. They cannot establish game rules or authorize
commands.

## Equivalent agent calls

The following examples use a synthetic game. The agent substitutes an
authorized root for `GAME` and keeps that root for the whole task.

```sh
braindead --root "$GAME" --json brief --query "Cargo receipt rounding" --path src/server/CargoReceipt.luau
braindead --root "$GAME" --json onboard --action preview --path src --limit 8 --budget 900
braindead --root "$GAME" --json onboard --action apply --path src
braindead --root "$GAME" --json onboard --action refresh --path src
braindead --root "$GAME" --json onboard --action status --path src --limit 8 --offset 0
```

MCP exposes the same `onboard` tool in the bound game. Its arguments
are an object. Select `preview`, `apply`, `refresh` or `status` using
the required `action` field.

```json
{
  "name": "onboard",
  "arguments": {
    "action": "preview",
    "path": "src",
    "limit": 8,
    "offset": 0,
    "budget": 900
  }
}
```

For Renium, use the authorized project binding. These calls use the
local Braindead plugin and require no live Studio session.

```sh
rbx --project "$GAME/renium.project.jsonc" --output-mode json braindead onboard --action preview --path src
rbx --project "$GAME/renium.project.jsonc" --output-mode json braindead onboard --action status --path src
```

## Read the result

- `preview` and `status` are read-only. `preview` scans the selection.
  `status` reads the saved snapshot and can flag `stale` when the game
  marker changed. It cannot certify current file contents. `apply` and
  `refresh` reconcile the entire selection. When refreshing a subdirectory,
  entries elsewhere in the game survive. If the marker changed, a
  subdirectory refresh fails. Reconcile the full authorized game first.
- `counts` describes files, new, changed, unchanged and removed entries,
  originals, imports, deferrals and skips. Inspect `issues` even on
  successful calls. Omitted metadata or unresolved issues can set
  `partial`. A compact page can reduce counters and replace `issues`
  with a number. Raise the budget for details.
- `items` shows relative file paths and status. Derived metadata can
  include `purpose`, `symbols`, `requires` and `tags`. A full row marks
  a sampled file with `sampled`. A compact row can omit these fields
  and the byte count. An imported original has an `asset` identifier
  and `version`. A `style` identifier refers to an eligible association.
  An explicit association takes precedence. Otherwise a matching active
  design owned by this game can be inferred from the directory and
  component. `refresh` rechecks the match even for unchanged bytes.
  `style_ambiguous` calls for a deliberate choice. Do not mix the
  candidates. Palette suggestions stay private and inactive. Explicitly
  saving a suggestion, even to edit only its colors, ends automatic
  updates to that design.
- The default page contains up to 12 items, configurable from 1 to 100.
  The default budget is 900 units, with 128 to 16,000 allowed. Each
  estimated unit represents three serialized UTF-8 bytes. The budget
  covers the entire result. Use `next_offset` as the next `offset`.
  When `required_budget` appears, retry the same page with a larger
  budget. After a write, use `status` to page through saved records
  without repeating the import. Pagination limits only the reply.
- A write stores at most 128 new or changed originals per batch.
  When a response includes `continuation`, check `remaining` and
  `requires_init`. After any necessary authorized initialization,
  repeat `refresh` using the same game and directory until the
  pending count is zero. Stop if there is no progress and report
  the remaining issues. Declined or invalid files do not consume
  slots for valid originals. Review `original_declined` and
  `import_failed` separately. No action silently grants permission
  to initialize a project.

## Scope, storage and limits

A valid Roblox project marker is required for discovery. Use one valid
Rojo game file (`*.project.json` or `*.project.jsonc`), a valid
`renium.project.jsonc`, or one of each at the game root. Each marker
must fit in 256 KiB. Multiple Rojo markers, invalid markers or a lone
Git directory cannot establish a unique game for discovery.
Use forward-slash relative paths. Absolute paths, parent traversal,
links, hidden metadata, common private and credential names, dependency
trees, build output and nested game data are excluded. Filename and
content checks cannot identify all sensitive material. Only select
material the owner permits the agent to process.

Nested Git or Braindead roots and Renium projects are separate games.
An embedded Rojo configuration defining a DataModel or direct Roblox
services also starts a separate game. A validated folder-only Rojo
subtree stays part of the selected game. Unreadable or invalid nested
markers prevent discovery inside that directory.

The local catalog is keyed by the canonical game root under
`BRAINDEAD_HOME` or the default local data directory. Keep the two
directories disjoint. Automatic lookup may save a private shortlist
keyed by a query hash. It never imports originals, creates project
notes or changes game files.

### Discovery limits

| Step | Bound and consequence |
| --- | --- |
| Root selection | Checks direct children and one additional level under `games`, `projects`, `places` or `experiences`. Examines up to 128 entries per parent and 48 candidate directories overall, looking for markers among their first 48 entries. A brief can suggest up to four game roots. Open a known root directly if it is missing. |
| Search without a known file | A fallback walk processes up to 20 directories and 768 names in total. At the top level, it follows recognized folders such as `src`, `assets`, `art`, `docs`, `ui` and `ServerScriptService`, plus directory names matching the query. Marker and game-boundary checks are separate. |
| After `apply` or `refresh` | A 4 MiB term table holds up to 8,192 distinct terms and eight paths per term. It uses paths, symbols, tags and Markdown purpose hints. Later files or common names may be absent from this lookup even when present in `status`. |
| Verification | Discovery checks up to eight candidate files per query, reading at most the first 256 KiB of each. An exact file request checks that one path. A stale shortlist can miss new files. |
| Brief output | Up to three items fit within 360 serialized bytes for `onboard`, inside the overall brief budget. Each item includes a relative `path` and `kind`. It can also include a purpose, at most three symbols and two dependency hints. |

When space runs out, dependency hints, symbols and purpose are dropped
in that order. Paths already present in files, memories or tests are
filtered out. If the complete hint object still exceeds the remaining
brief budget, it is omitted and the answer marked `partial`. A higher
budget can make room for the object. Its own 360-byte cap still applies.
For missing evidence, try a known file path, page through `status`, or
run an authorized `refresh` after changes. Even a refreshed catalog
cannot guarantee that a broad query finds every match.

### Explicit catalog limits

Explicit scans enumerate the selected tree and compare content hashes,
including same-length changes. Unchanged files reuse derived metadata.
This requires reading selected content and can take time on large
projects. Limits include 125,000 directory entries, 65,536 recognized
files, 32 path components, 512 bytes per relative path, 8 MiB per file,
256 MiB total input and 64 MiB of private catalog data. Metadata uses
the first 256 KiB, retaining up to eight symbols, eight dependency hints
and eight tags per file. Oversized files can be skipped. Select a smaller
authorized folder when traversal or input exceeds its limits. The
record and storage limits apply to the combined saved catalog across
subdirectory refreshes.

## What survives a refresh

Luau and Markdown contribute derived metadata only. Luau files can
provide module names, exported symbols and dependency hints. For
eligible Markdown files, titles, headings, tags and local links can
help find the source again. Full document bodies stay in the game.
Common administrative files such as agent instructions and license
texts are excluded. Open a relevant source file to confirm details.

Discovery also classifies images, models, places, animations, audio,
video and fonts by name. Original import uses the stricter
[asset format checks](library.md). A catalog entry can therefore exist
without an original. Check for an asset ID and version before relying on
a stored copy. An imported model or place has not been loaded in Studio
or verified to behave as intended. No imported script is executed.

Identical originals share stored bytes. Independently managed source
paths have separate version histories. A changed source normally updates
the active version. Explicit activation pins the user's selection across
refreshes, including a deliberate rollback. The catalog can point at a
different version matching the current source. Use the catalog's exact
asset ID and version to recover that snapshot. Moving a source to a new
path can create a separate asset. Refresh never removes old versions
merely because the game file disappeared.
