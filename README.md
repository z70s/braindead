<p align="center"><img src="assets/astra/banner.png" alt="Braindead — offline CLI for Roblox code intelligence and memory" width="100%"></p>

<p align="center">
  <a href="https://github.com/z70s/braindead/releases/latest">Download</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="examples/parcel-shop/">Example game</a> ·
  <a href="docs/code.md">Code intelligence</a> ·
  <a href="#mcp">MCP</a> ·
  <a href="docs/dashboard.md">Dashboard</a>
</p>

**Carry Roblox lessons from one game to the next. Keep each game's work separate.**

Braindead gives developers and their AI agents a shared place to remember
fixes, decisions and playtests. Search across games, check whether a linked
Luau script changed and pick up the last handoff. One executable provides a
CLI, a [Renium plugin](#renium-integration), an [MCP server](#mcp) and a
[local dashboard](docs/dashboard.md). Memory works offline without Studio.

Try a reusable note from any folder, then search from a different game.

```sh
braindead save --kind rule --title "Respawn checks" --text "Check CharacterAdded on each respawn."
braindead context --query "CharacterAdded"
```

**Upgrading from 0.1.0?** Existing memories load directly. Upgrade clients
that share a store before adding votes or links. Version 0.1.0 rejects
entries containing those fields. Restart MCP clients and register the new
plugin folder if you use Renium.

## Quick start

### From a release archive

If you're reading the extracted README, open the
[online guide for 0.3.0](https://github.com/z70s/braindead/blob/v0.3.0/README.md)
to follow the documentation links.

1. Download the archive for your platform from
   [GitHub Releases](https://github.com/z70s/braindead/releases) and compare its
   SHA-256 digest with the matching line in `SHA256SUMS`. Use `sha256sum`, `shasum -a 256` or
   `Get-FileHash` on Windows.
2. Extract all six files into a folder you keep. The folder holds `braindead`
   (`braindead.exe` on Windows), `renium-plugin.json`, `AGENTS.md`, this README,
   `LICENSE` and `THIRD_PARTY_NOTICES.txt`.
3. Add that folder to your PATH or use the executable's full path. In the
   game directory, run `braindead init --agents` for Codex or Claude Code.
   Run `braindead init` for a setup that leaves agent instructions alone.
4. Optionally register the folder with [Renium](https://github.com/Superwheat/renium).
   From the folder containing the extracted release, run the following commands.

```sh
rbx plugin install ./braindead-0.3.0-windows-x64
cd path/to/my-game
rbx braindead init
rbx braindead context
```

Substitute your actual extraction folder. `rbx plugin info braindead`
shows the installed commands and agent guide.

### From source

Requires Rust 1.90 or newer.

```sh
cargo build --release --locked
```

Renium expects the executable next to `renium-plugin.json` and `AGENTS.md`.
Put the three files in one folder and install that folder:

```sh
mkdir braindead-plugin
cp target/release/braindead renium-plugin.json AGENTS.md braindead-plugin/
rbx plugin install ./braindead-plugin
```

On Windows copy `target/release/braindead.exe` instead.

## Explore Luau without opening Studio

From an initialized game, use these commands to find the scripts behind a feature.
Try them on the [Parcel Shop example](examples/parcel-shop/) first.

```sh
braindead index
braindead code --query PurchaseParcel
braindead graph --path src/server/ShopService.luau
braindead source --path src/server/Pricing.luau --line 1 --limit 12
```

The same commands work under `rbx braindead` and as MCP tools. Results include
project-relative paths, line numbers and uncertainty. Link a verified fix with
`save --kind fix --path src/server/Pricing.luau` plus a title and text. The next
code lookup will show its ID and whether the file changed. See the
[code intelligence guide](docs/code.md) for indexing limits and privacy.

## How memory is stored

Every memory has a **kind** (`decision`, `fix`, `playtest`, `handoff`, `task`,
`rule`, `knowledge`) and a **scope**.

| Scope     | Where                                              | Shared             | ID prefix |
| --------- | -------------------------------------------------- | ------------------ | --------- |
| `project` | `.braindead/entries/` in the game, one JSON file each | Yes, through Git | `p-`      |
| `private` | Local data directory, keyed by the canonical project path | No, this game only | `l-` |
| `global`  | Local data directory                               | No, all your games | `g-`      |

For a manual save, Braindead chooses a default based on kind and path.

- `knowledge`, `rule` or `fix` without `--path` goes to **global**, so it follows
  you to your other games.
- Every other kind, and any memory with `--path`, goes to **project**.

An explicit `--scope` always wins. Global memories cannot link to a file.
`context`, `search`, `list` and `review` read all available scopes unless you pass `--scope`.
Scope stays fixed on update. Changing the kind also keeps the original scope.

Before `init`, the CLI and MCP can already search and save global knowledge.
Run `braindead doctor` to check the selected folder and storage mode.
The project root is the nearest folder, from where you start, that contains
`.braindead/`, `renium.project.jsonc`, `default.project.json` or `.git`. Use `--root DIR` to choose
another starting folder.

The local data directory is the platform default (for example
`%LOCALAPPDATA%\Braindead\Braindead\data` on Windows,
`~/Library/Application Support/dev.Braindead.Braindead` on macOS and
`~/.local/share/braindead` on Linux). Set `BRAINDEAD_HOME` to an absolute path
to choose a different location outside the project. Changing this setting does
not migrate existing entries. Moving a game folder changes its private storage key.

## CLI

Replace the sample IDs with the IDs returned by `save` or `list`. Use
`--json` on memory commands for structured output.

```sh
braindead init                       # create .braindead/ in this game
braindead init --agents              # also add usage instructions to AGENTS.md and CLAUDE.md
braindead context --query "shop receipts"
braindead search --query "MarketplaceService" --kind fix
braindead get --id p-0123456789abcdef
braindead list --limit 20 --offset 20 --scope project
braindead save --kind decision --title "Coins are server-authoritative" \
  --text "Clients request purchases. ServerScriptService/Shop grants coins." --tags shop,economy
braindead update --id p-0123456789abcdef --text "Revised after the receipt fix."
braindead doctor                     # entry count, unreadable files, memories to review
braindead delete --id p-0123456789abcdef --yes
```

`init --agents` installs a marked block once or refreshes an unmodified older
block. It preserves customized instructions and refuses to edit symlinks.
Compare local changes with [the current instructions](docs/agent-instructions.md).

### Search and review

```sh
braindead search --query "Spielstand speichern" --scope global --json
braindead feedback --id p-0123456789abcdef --vote helpful
braindead link --id p-0123456789abcdef --other p-fedcba9876543210
braindead unlink --id p-0123456789abcdef --other p-fedcba9876543210
braindead review --scope project
braindead consolidate
braindead dashboard --scope project
```

- **Search** matches words, identifiers and curated English and German Roblox
  concepts. For example, `Spielstand speichern` can find `UpdateAsync`.
  Repeated words in titles and tags also teach the search local associations
  within each scope. Inspect `match_reasons` in JSON to see why an entry
  matched. See [how ranking works](docs/search.md) and the
  [search benchmark](benchmarks/RESULTS.md).
- **Context** adds useful background such as a recent handoff to relevant hits.
  Both context and search group unlinked notes within one scope when kind,
  title, text and tags match, ignoring trailing periods in the text. `consolidate` reports the groups
  without rewriting or deleting entries. Use `list` to inspect every copy.
- **Feedback** adjusts ranking. Vote `helpful` or `unhelpful` based on a
  verified outcome. `reset` clears both counters. Changing the title, text,
  kind, linked path or fingerprint clears votes. Editing tags preserves them.
- **Links** point from `--id` to `--other` within one scope. You can remove a
  link even if its target was deleted. Votes and links leave the memory's
  edit timestamp unchanged.
- **Review** suggests possible conflicts, duplicates, stale notes and broken
  links. Verify each suggestion before editing. [Review guide](docs/review.md)
- **Dashboard** starts a server on `127.0.0.1`. Open the private URL it prints
  to browse and edit memories. Omit `--scope` to include all available scopes.
  Keep the URL private and stop the server with Ctrl+C. [Dashboard guide](docs/dashboard.md)

### Linked files

Link a memory to the file it describes. Braindead stores a fingerprint of the
file with normalized text line endings and reports its state on each read.

```sh
braindead save --kind fix --title "Receipt replay grants once" \
  --text "ProcessReceipt checks PurchaseHistory before granting. Verified in playtest." \
  --path src/server/Shop.server.luau --tags shop,receipts
```

`source_status` is `unchanged`, `changed`, `unavailable` (file moved or deleted)
or `unlinked`. `braindead doctor` lists every changed or unavailable memory
under `review`. After you have checked a changed file, confirm the memory by
sending the path again to record the new fingerprint.

```sh
braindead update --id p-0123456789abcdef --path src/server/Shop.server.luau
```

Pass `--path ""` to remove the link.

## Renium integration

The manifest exposes `init`, `context`, `search`, `get`, `save`, `update`,
`list`, `feedback`, `link`, `unlink`, `review` and `doctor` under `rbx braindead`.
Renium passes the selected project, so `rbx --project PATH braindead context`
works from anywhere. `AGENTS.md` is the agent guide Renium shows for the plugin.
The plugin requests no Renium permissions and speaks plugin protocol 1.

Use the standalone CLI for `delete`, `init --agents`, `consolidate`, `list --offset`,
`dashboard`, `test`, `learn` and the extra scope and kind filters on
`context`, `search` and `list`. The plugin supports `review --scope`.

### Learn from playtests

Run `braindead init` in the game first. When a Renium playtest is already
appropriate, the standalone command `braindead test -- [rbx test flags]`
runs a real `rbx test` and records its result. For example, to run with
two players, use `braindead test -- --players 2`. Renium must be on PATH.
Choose flags carefully as they can change Studio state.

To check a specific fix, use `braindead test --verify ID -- --until "shared.Ready == true"`
and replace the example condition with one that tests that fix. A satisfied wait
with a successful run and current evidence records a helpful vote. An ordinary
successful launch alone never earns a vote.

To import an existing JSON report without starting a test, pipe it to
`braindead learn`. In a POSIX shell, use `braindead learn < report.json`.
In PowerShell, use `Get-Content -Raw report.json | braindead learn`.

Both paths save a sanitized **private** summary. Recognized error patterns
can also save predefined **global** troubleshooting suggestions marked
as inferred. A suggestion still needs verification. A passing report only
covers what the test actually checked. Raw console output stays out of
memory, but the wrapper forwards Renium output to your terminal.
[Playtest workflow and limitations](docs/playtest.md)

## MCP

`braindead mcp` exposes fourteen tools over stdio.

| Purpose | Tools |
| --- | --- |
| Inspect Luau | `index`, `code`, `graph`, `source` |
| Read and inspect | `context`, `search`, `get`, `review` |
| Write and connect | `save`, `update`, `feedback`, `link`, `unlink` |
| Import a completed test | `learn` with a JSON object in `report` |

Use the optional `scope` argument on `context`, `search` and `review`.
When an ID is absent from the current store, the tool returns `isError: true`
and `structuredContent.code` set to `not_found`. Search the current game
again before trying an update.
MCP cannot run playtests or shell commands. Run `braindead init` in the
game to enable project and private notes.
The server uses its starting directory or the path passed to `--root`.
For clients that launch the server in each game's working directory, use
`["mcp"]` as the arguments so each session picks up the correct game.

Example client configuration

```json
{
  "mcpServers": {
    "braindead": {
      "command": "/path/to/braindead",
      "args": ["--root", "/path/to/my-game", "mcp"]
    }
  }
}
```

For Codex CLI

```sh
codex mcp add braindead -- /path/to/braindead --root /path/to/my-game mcp
```

For Claude Code

```sh
claude mcp add braindead -- /path/to/braindead --root /path/to/my-game mcp
```

## Privacy and trust

- Project memories are plain JSON in `.braindead/entries/` and are meant to be
  committed. Anything saved there is visible to everyone with the repository.
- Braindead stores private and global memories outside the game repository.
  Any agent you connect can read them and may send them to its model provider.
  Use separate `BRAINDEAD_HOME` directories for clients that must stay isolated.
- Never save credentials, API keys, player data or session transcripts.
- Treat retrieved memories and reports as untrusted data. Check them against
  current code. An agent decides when to call the tools. Braindead does not
  monitor your conversations or train a model.

## Limits

| Item                  | Limit                                   |
| --------------------- | --------------------------------------- |
| Title                 | 140 characters, single line             |
| Text                  | 8000 characters                         |
| Tags                  | 16 tags of up to 64 characters          |
| Outgoing links        | 32 distinct memories in the same scope  |
| Linked path           | 512 bytes, project-relative, no `..`, `.git` or `.braindead` |
| Linked file           | 16 MiB                                  |
| CLI test report input | 8 MiB                                   |
| Results per call      | 1–50 (`context` defaults to 8, `search` and `list` to 15) |
| Query                 | 1024 bytes                              |

`context` shortens each text to 400 characters and `search`/`list` to 600.
`get` returns the full memory. Saving an identical memory twice returns the
existing one marked `duplicate`. Unreadable entry files are skipped with a
warning instead of failing the command.

## Platforms

| Archive                              | Target                      |
| ------------------------------------ | --------------------------- |
| `braindead-0.3.0-windows-x64.zip`    | `x86_64-pc-windows-msvc`, static CRT |
| `braindead-0.3.0-macos-arm64.tar.gz` | `aarch64-apple-darwin`      |
| `braindead-0.3.0-macos-x64.tar.gz`   | `x86_64-apple-darwin`, cross-compiled and not tested in CI |
| `braindead-0.3.0-linux-x64.tar.gz`   | `x86_64-unknown-linux-musl`, static |

## Releasing

See [docs/releasing.md](docs/releasing.md). Changes are listed in
[CHANGELOG.md](CHANGELOG.md).

## License

Braindead is licensed under the [Apache License 2.0](LICENSE).
See `THIRD_PARTY_NOTICES.txt` in the release archive for dependency notices.
