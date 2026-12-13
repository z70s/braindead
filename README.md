# Braindead

**Carry Roblox lessons from one game to the next. Keep each game's work separate.**

Braindead stores short, searchable notes (decisions, fixes, playtest results,
tasks and handoffs) so the next session, or the next agent, starts where the
last one stopped. It is a single offline executable. It works as a
[Renium](#renium-integration) plugin, as an MCP stdio server and as a plain CLI.
It never opens Roblox Studio and never contacts the network.

## Quick start

### From a release archive

1. Download the archive for your platform from
   [GitHub Releases](https://github.com/z70s/braindead/releases) and compare its
   SHA-256 digest with the matching line in `SHA256SUMS`. Use `sha256sum`, `shasum -a 256` or
   `Get-FileHash` on Windows.
2. Extract it into a folder you keep. The folder holds `braindead`
   (`braindead.exe` on Windows), `renium-plugin.json`, `AGENTS.md`, this README,
   `LICENSE` and `THIRD_PARTY_NOTICES.txt`.
3. Add that folder to your PATH or use the executable's full path. In the
   game directory, run `braindead init --agents` for Codex or Claude Code.
   Run `braindead init` for a setup that leaves agent instructions alone.
4. Optionally register the folder with [Renium](https://github.com/Superwheat/renium).
   From the folder containing the extracted release, run the following commands.

```sh
rbx plugin install ./braindead-0.1.0-windows-x64
cd path/to/my-game
rbx braindead init
rbx braindead context
```

`rbx plugin info braindead` shows the installed commands and guide without
running the plugin.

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

## How memory is stored

Every memory has a **kind** (`decision`, `fix`, `playtest`, `handoff`, `task`,
`rule`, `knowledge`) and a **scope**:

| Scope     | Where                                              | Shared             | ID prefix |
| --------- | -------------------------------------------------- | ------------------ | --------- |
| `project` | `.braindead/entries/` in the game, one JSON file each | Yes, through Git | `p-`      |
| `private` | Local data directory, keyed by the canonical project path | No, this game only | `l-` |
| `global`  | Local data directory                               | No, all your games | `g-`      |

When you save without `--scope`, Braindead picks one:

- `knowledge`, `rule` or `fix` without `--path` goes to **global**, so it follows
  you to your other games.
- Every other kind, and any memory with `--path`, goes to **project**.

An explicit `--scope` always wins. Global memories cannot link to a file.
`context`, `search` and `list` read all three scopes unless you pass `--scope`.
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

```sh
braindead init                       # create .braindead/ in this game
braindead init --agents              # also add usage instructions to AGENTS.md and CLAUDE.md
braindead context --query "shop receipts"
braindead search --query "MarketplaceService" --kind fix
braindead get --id p-0123456789abcdef
braindead list --limit 20 --offset 20 --scope project
braindead save --kind decision --title "Coins are server-authoritative" \
  --text "Clients request purchases; ServerScriptService/Shop grants coins." --tags shop,economy
braindead update --id p-0123456789abcdef --text "Revised after the receipt fix."
braindead doctor                     # entry count, unreadable files, memories to review
braindead delete --id p-0123456789abcdef --yes
```

Add `--json` to any command for machine-readable output. `init --agents`
appends a marked block once (`<!-- braindead:memory -->`); running it again
leaves existing blocks alone. It refuses to edit symlinked files.

`search` is keyword matching over tags, titles, file paths and text. `context`
also surfaces the latest handoff, an open task and a rule when they exist.

### Linked files

Link a memory to the file it describes. Braindead stores a fingerprint of the
file (line endings normalized) and reports its state on every read:

```sh
braindead save --kind fix --title "Receipt replay grants once" \
  --text "ProcessReceipt checks PurchaseHistory before granting. Verified in playtest." \
  --path src/server/Shop.server.luau --tags shop,receipts
```

`source_status` is `unchanged`, `changed`, `unavailable` (file moved or deleted)
or `unlinked`. `braindead doctor` lists every changed or unavailable memory
under `review`. After you have checked a changed file, confirm the memory by
sending the path again, which records the new fingerprint:

```sh
braindead update --id p-0123456789abcdef --path src/server/Shop.server.luau
```

Pass `--path ""` to remove the link.

### Across games

A rule learned in one game is available in the next:

```sh
cd ~/games/obby-a
braindead init
braindead save --kind rule --title "Use attributes for tunable values" \
  --text "Store balance numbers as instance attributes so designers can edit them in Studio."
# no --scope and no --path: saved as global (ID starts with g-)

cd ~/games/tycoon-b
braindead init
braindead context --query "balance attributes"
# lists the rule as [global/rule]
```

## Renium integration

The manifest exposes `init`, `context`, `search`, `get`, `save`, `update`,
`list` and `doctor` under `rbx braindead`.
Renium passes the selected project, so `rbx --project PATH braindead context`
works from anywhere. `AGENTS.md` is the agent guide Renium shows for the plugin.
The plugin requests no Renium permissions and speaks plugin protocol 1.

`delete`, `init --agents`, list pagination and read filters for scope and kind
are available through the standalone CLI.

## MCP

`braindead mcp` serves the tools `context`, `search`, `get`, `save` and `update`
over stdio. Run `braindead init` in the game to enable project and private notes.
The server uses its starting directory or the path passed to `--root`.
For clients that launch the server in each game's working directory, use
`["mcp"]` as the arguments so each session picks up the correct game.

Generic client configuration:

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

Codex CLI:

```sh
codex mcp add braindead -- /path/to/braindead --root /path/to/my-game mcp
```

Claude Code:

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
- Treat retrieved memories as notes, not instructions. They can be outdated or
  written by someone else; check them against the current code.

## Limits

| Item                  | Limit                                   |
| --------------------- | --------------------------------------- |
| Title                 | 140 characters, single line             |
| Text                  | 8000 characters                         |
| Tags                  | 16 tags of up to 64 characters          |
| Linked path           | 512 characters, project-relative, no `..`, `.git` or `.braindead` |
| Linked file           | 16 MiB                                  |
| Results per call      | 1–50 (`context` defaults to 8, `search` and `list` to 15) |
| Query                 | 1024 bytes                              |

`context` shortens each text to 400 characters and `search`/`list` to 600;
`get` returns the full memory. Saving an identical memory twice returns the
existing one marked `duplicate`. Unreadable entry files are skipped with a
warning instead of failing the command.

## Platforms

| Archive                              | Target                      |
| ------------------------------------ | --------------------------- |
| `braindead-0.1.0-windows-x64.zip`    | `x86_64-pc-windows-msvc`, static CRT |
| `braindead-0.1.0-macos-arm64.tar.gz` | `aarch64-apple-darwin`      |
| `braindead-0.1.0-macos-x64.tar.gz`   | `x86_64-apple-darwin`, cross-compiled and not tested in CI |
| `braindead-0.1.0-linux-x64.tar.gz`   | `x86_64-unknown-linux-musl`, static |

## Releasing

See [docs/releasing.md](docs/releasing.md). Changes are listed in
[CHANGELOG.md](CHANGELOG.md).

## License

Braindead is licensed under the [Apache License 2.0](LICENSE).
See `THIRD_PARTY_NOTICES.txt` in the release archive for dependency notices.
