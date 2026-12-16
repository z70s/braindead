# Changelog

## 1.1.0

[Release notes](docs/releases/1.1.0.md) · [Downloads](https://github.com/z70s/braindead/releases/tag/v1.1.0)

- The standalone CLI adds [local hook setup](docs/hooks.md) for Codex
  and Claude Code. Preview by default, then use `--apply` to initialize
  one selected game and merge the hooks. Setup checks Git privacy and
  keeps project settings separate from global host profiles. Project
  trust and hook approval stay with the user.
- `setup --status` distinguishes the installed configuration from private
  observations of hook calls and their open counts. Rerun setup from
  the new executable after upgrading. `--remove` leaves game storage,
  guide files and Git exclusions in place. The lower-level
  `hook --setup` only prints settings.
- The CLI, MCP server and Renium plugin add [task checks](docs/workflow.md).
  `begin` returns a focused brief and captures a private baseline.
  `sync` checks changes, stale links and test evidence. `finish` includes
  those checks and lists open findings. Fresh baselines and final
  checks verify script contents. Concurrent tasks keep separate baselines.
- The `UserPromptSubmit` and `Stop` hooks call `begin` and `finish`.
  New or changed open codes can request one follow-up. Unchanged codes
  produce a warning. A private `previous` advisory keeps earlier findings
  separate from the current verdict. Hooks never start Studio or run tests.
- `sync` and `finish` accept one explicitly confirmed decision in `data`.
  New decisions are private. Revalidate a linked decision with its ID,
  current revision and reviewed path to preserve its scope and links.
- Both commands deduplicate [Renium reports](docs/playtest.md) from
  `.braindead/reports/*.json` and an optional project-relative `report`
  file. They save private summaries. Explicit failures follow their task.
  New inbox failures warn tasks already open in the game. Imported passes
  cannot clear earlier failures or satisfy regression requirements.
- Release archives include four offline guides. `setup --apply --agents`
  and `init --agents` refresh recognized guide blocks from earlier
  releases and preserve custom edits. The Luau index stays on schema 5
  and can reuse the 1.0.0 cache. See the [upgrade checks](docs/releasing.md).

## 1.0.0

- New `onboard` command for existing Roblox games with the actions
  `preview`, `apply`, `refresh` and `status`. `preview` and `status` are
  read-only. `apply` and `refresh` keep a private local catalog keyed by
  the canonical game root and never write into the project. Optional
  `path`, `limit`, `offset` and `budget` arguments page the reply. See the
  [onboarding guide](docs/onboarding.md).
- An ordinary `brief` in a recognized game can add a short, private
  `brief.onboard` hint, even before `init`. When several games qualify,
  it returns `select_root` with relative project paths instead of
  guessing. Hints are untrusted observations and never import originals.
- `brief` can answer a clear match to verified local rules with
  `mode: "memory"` and `partial: true`, reading only the linked files.
  Request `--detail full` (MCP `"detail": "full"`) for the indexed code
  and graph search. See [choosing how much code to inspect](docs/search.md#choose-how-much-code-to-inspect).
- The Luau index moves to schema 5. Records carry file change stamps, so
  a warm run reads only files it cannot vouch for plus a random sample.
  Set `BRAINDEAD_INDEX_CHECK=verify` to hash every file. The cache keeps
  the name `luau-v1.cache` and is rebuilt once on first use.
- `init --agents` replaces unmodified guide blocks from every earlier
  release, including the shared 0.8/0.9 block, with the 1.0 instructions.
  Customized blocks stay untouched.
- The CLI, MCP server and Renium plugin expose `onboard` and the `detail`
  argument of `brief`. Release archives now include every local SVG the
  README references. See the [upgrade instructions](docs/releases/1.0.0.md).

## 0.9.0

- `brief` can put a matching code location next to its note or test.
  `brief` and `search` can skip known IDs. Use `search --detail ids` or
  `compact` for focused results. Full search remains the default.
  `search`, `code`, `graph` and `impact` accept [response budgets](docs/search.md).
- Store and restore local original files by version. Track variants and
  dependencies, deduplicate bytes by SHA-256 and find similar PNG, JPEG
  and WebP images. See [format coverage](docs/library.md#format-coverage).
- Keep separate design rules per game, area and component. Resolve a
  matching style or compose named components explicitly. Assets and
  styles default to private. [Grant access](docs/library.md#permissions)
  to each project-scoped record separately.
- [Import from Obsidian](docs/obsidian.md) brings selected Markdown notes,
  relationships and linked originals into a game. Preview issues, keep
  personal imports private and review conflicts on repeat imports.
- The CLI, MCP server and Renium plugin expose all three new commands.
  The 0.8.0 index stays on schema 4. See the
  [upgrade instructions and measured costs](docs/releases/0.9.0.md),
  [controlled replay](benchmarks/replay09/RESULTS.md) and
  [fresh-agent repairs](benchmarks/trials09/RESULTS.md).

## 0.8.0

- **Breaking change.** CLI data commands now print compact JSON by default.
  Scripts that parsed the text from `list`, `search` or `context` should
  read `results`, `total` and `warnings` from stdout. CLI errors use JSON
  on stderr. Existing `--json` calls still work.
  [Output formats and exceptions](docs/agents.md#parse-cli-results-and-errors).
- After setup, `init` and `doctor` suggest `braindead brief` for the first
  lookup. The updated agent guide recommends following returned paths
  directly. Run `braindead init --agents` to refresh unmodified guides.
- When a query identifies a method, `brief` skips symbols that matched
  only its module name. For equally ranked connections it prefers links
  between matched files, reducing repeated import details.
- Failed `regress --run` reports distinguish bridge timeouts, unconfirmed
  Play starts and previous sessions still in progress.
  [Reason codes](docs/regression.md#play-session-failures).
- Build the MCP tool catalog once per server and omit repeated default
  schema declarations. Both text and structured results remain available.

## 0.7.0

- **Breaking change.** Removed the browser dashboard and its loopback HTTP
  server. Scripts invoking `braindead dashboard` now exit with code 2.
  Memory files, indexes, traces and test evidence need no conversion.
  [Migrate to CLI/JSON, MCP or Renium](docs/agents.md#migrating-from-the-dashboard).
- The Renium plugin rejects arguments outside each command's manifest
  instead of silently ignoring filters such as `scope` on `timeline`.
  Scoped `inspect` requests reject a mismatched ID before reading the note.
- Path-focused briefs prioritize notes attached to the requested file.
  Without a query, runtime hints are limited to named remotes in that file.
  Briefs flag omitted playtest notes when runtime observations fill the budget.
- Order memories by time even when imported revisions use different UTC
  offsets or fractional seconds. Original revision strings are preserved.
- Filter incidental matches from multiword briefs. Search recognizes more
  German compounds, English inflections and Roblox terms in both languages.
- Reduce the MCP tool catalog by inlining single-use schema definitions.
  Tool calls still return both text and structured results.
- Give Luau parsing more stack space so deeply nested tables that crashed
  the Windows debug build can be indexed.
- Keep ambiguous Luau imports visible to impact analysis. Distinguish
  literal child names such as `Parent` from the property. The derived
  index upgrades to schema 4 on the next scan.
- Rank matches across several parts of a question higher and reduce the
  weight of ambiguous terms. Filter weak API fragments from briefs.
- Check for conflicting titles, signed numbers and differing comparison
  operators before grouping duplicate notes. Report untouched tasks and
  handoffs starting at 90 days.
- Keep distinct issues in a full `brief` and avoid truncated follow-up
  queries. Updated agent instructions recommend small, targeted source
  reads. See the [multi-file repair trials](benchmarks/agents/RESULTS.md).
- Count repeated code locations once in each brief so that other matching
  lines remain visible.
- Recheck local sources after acquiring the baseline lock. Select all
  tests when an affected remote sender has too many candidate receivers
  for the graph to list.

## 0.6.0

- Agents can inspect memory metadata, filter exact tags, follow incoming
  links and request a bounded project architecture view over CLI, MCP
  and Renium. The legacy dashboard remains available for compatibility.
- Support conditional edits with `update --revision`, scoped lists, kind
  filters in budgeted briefs and machine-readable error codes.
- Define reproducible checks in `.braindead/tests.json` and link each test to
  the scripts and shared project memories it protects.
- Select tests from the last successful local snapshot, including deleted
  paths, transitive changes, data assets, altered tests and uncertain edges.
- Run checks explicitly with the standalone CLI and review private evidence
  through `results`. No memory supplies commands. MCP and plugin access
  to regression data is read-only. Plan pages default to eight
  rows per list. The runner executes the entire selection. No selection
  produces no new evidence.
- Track calls through the optional Trace module in the static graph. The
  derived index upgrades automatically on first use. Existing games can
  opt into regression selection without converting notes or traces.

## 0.5.0

- Record optional client and server instrumentation with the embedded Luau
  module. Import an offline trace or capture exports during an authorized
  Renium test.
- Filter private timelines locally, follow possible static sources and see
  runtime hints in focused briefs. Existing memory scopes remain unchanged.
- Inspect events in the local dashboard. Trace data has separate bounded
  storage. Rebuilding the index leaves runs and memories intact.

## 0.4.0

- Trace direct and transitive dependencies with impact, inspect uncertain
  connections in the architecture dashboard and review audit findings.
- Request relevant Luau APIs, remotes, tests, fixes and rules together
  with brief. Bound the compact JSON response with a token estimate.
- Read single-file excerpts without a full scan. Distinguish remote paths
  and flag partial parses in dependency analysis.
- Refresh the local dashboard, agent guides and English product guide.
  Existing memory files stay in place. Derived caches can be rebuilt.

## 0.3.0

- Index Luau files incrementally with the full_moon parser and a disposable,
  game-specific cache outside the repository. Existing memories stay unchanged.
- Find functions, types, imports, remotes, and linked notes with `code`.
  Follow dependencies with `graph` and request selected lines with `source`.
- Expose the four new tools over MCP and Renium and include a runnable
  Parcel Shop source example with integration tests.

## 0.2.0

### Added

- Offline search with English and German Roblox concepts, identifier matching,
  scope-specific word associations and JSON match explanations.
- `feedback` to rate observed results and `link` / `unlink` to connect memories
  within a scope. Substantive changes clear votes.
- Read-only `review` suggestions for conflicts, duplicates, stale entries and
  broken links. `consolidate` reports duplicate groups.
- A local `dashboard` with scope filters, a graph of linked notes and an editor
  for existing titles and text.
- `braindead test -- [flags]` to wrap a Renium test and `braindead learn` to
  import an existing report. Both save a private summary and can add
  predefined global troubleshooting suggestions.
- Optional `braindead test --verify ID -- [flags]` records one helpful vote
  when the run exits successfully with a passing report and a matched wait.
  The selected memory and any linked source must still match. Imported
  reports and result values alone never earn votes.
- MCP tools for feedback, linking, unlinking, review and report import. MCP
  context and search accept a scope filter. Renium gains feedback, links
  and review.

### Changed

- Context and search group duplicate results while keeping the original
  files. Use `list` to inspect them individually.
- `init --agents` updates the original 0.1.0 instruction block and leaves
  customized instructions intact.
- Version 0.2.0 reads existing memories. Upgrade every client sharing a store
  before adding votes or links. Version 0.1.0 rejects those annotated entries.

## 0.1.0

First release.

### Added

- Memories with seven kinds (`decision`, `fix`, `playtest`, `handoff`, `task`,
  `rule`, `knowledge`), tags and an optional linked project file.
- Three scopes: `project` (JSON files in `.braindead/entries/`, shared through
  Git), `private` (local, per canonical project path) and `global` (local,
  across all games). All three are read by default.
- Automatic scope on save: `knowledge`, `rule` and `fix` without `--path` go to
  `global`; other kinds and any linked memory go to `project`. `--scope`
  overrides.
- Linked-file fingerprints with `unchanged`, `changed`, `unavailable` and
  `unlinked` status, and `doctor` to list memories that need review.
- Commands `init`, `context`, `search`, `get`, `save`, `update`, `list`,
  `doctor` and `delete`, with `--json` output.
- `init --agents` appends a marked usage block to `AGENTS.md` and `CLAUDE.md`.
- Renium plugin (protocol 1) exposing every command except `delete`.
- MCP stdio server with `context`, `search`, `get`, `save` and `update`.
- `BRAINDEAD_HOME` to relocate local storage.
- Release archives for Windows x64, macOS arm64, macOS x64 and Linux x64, with
  SHA-256 checksums.
- Apache-2.0 license for Braindead and dependency notices in
  `THIRD_PARTY_NOTICES.txt` in each release archive.
