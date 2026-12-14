<p align="center">
  <img src="assets/astra/banner.svg" width="100%" alt="Braindead — Offline CLI for Roblox code intelligence and memory">
</p>

<p align="center">
  <a href="https://github.com/z70s/braindead/releases/tag/v0.5.0"><strong>Download 0.5.0</strong></a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#try-parcel-shop">Example game</a> ·
  <a href="#mcp">MCP</a> ·
  <a href="#renium-integration">Renium</a> ·
  <a href="#dashboard">Dashboard</a>
</p>

**Give your AI agent the Luau behind a feature and the decisions behind the code.**

A new session starts with a question. *If I change the bulk discount, which scripts and tests need another look?* Braindead traces the dependencies in your Roblox project, finds relevant memories and points your agent to the lines worth reading. Save the outcome once and the next session can pick up there.

One executable runs locally on **Windows, macOS and Linux**. Use it from the terminal, connect an MCP client or install it as a [Renium](https://github.com/Superwheat/renium) plugin. Code analysis and memory work offline, without Studio or a model key.

## Quick start

Download [the archive for your platform](#platforms) and compare its SHA-256 digest with the matching line in [SHA256SUMS](https://github.com/z70s/braindead/releases/download/v0.5.0/SHA256SUMS). Use `Get-FileHash` on Windows, `shasum -a 256` on macOS or `sha256sum` on Linux. Extract all six files together and add the folder to your PATH.

Open a terminal in your game folder and start with a concrete question.

```sh
braindead init --agents
braindead brief --query "How does the shop handle purchases?" --budget 900
```

`init --agents` creates the game's memory directory and adds a managed block to `AGENTS.md` and `CLAUDE.md`. Use `braindead init` alone to leave instructions untouched. Existing custom blocks are preserved. [Read the instructions](docs/agent-instructions.md) before committing them.

The brief can include paths, declaration lines, remote calls, relevant notes and test evidence. Follow a lead with `source --path FILE --line N` or `get --id ID`. A `partial` flag tells you when to look further.

<details>
<summary>How the budget works</summary>

`brief` defaults to 900 estimated tokens. Set `--budget` from 128 to 16,000. The compact JSON response is capped at three UTF-8 bytes per budget unit, including metadata. The token count is an estimate. Your client's tokenizer and protocol overhead can change the actual cost.

`braindead context --query "shop"` selects memories, including useful background such as a recent handoff. Supply `--budget N` to get the same code-aware brief as `brief` in an initialized game.

</details>

## Try Parcel Shop

The [Parcel Shop example](examples/parcel-shop/) has a small regression test with a surprising number. Five parcels at 15 coins each cost **68 coins** after a 10% discount. Why 68?

You can trace the answer from a checkout of this repository.

```sh
cd examples/parcel-shop
braindead init
braindead brief --query "Pricing.quote bulk discount" --budget 900
braindead source --path src/server/Pricing.luau --line 18 --limit 18
braindead impact --path src/shared/ItemCatalog.luau
```

[Pricing.quote](examples/parcel-shop/src/server/Pricing.luau) rounds down the **discount**. The customer saves seven coins on a subtotal of 75. The [shop test](examples/parcel-shop/tests/ShopService.spec.luau) checks both the receipt total and the remaining wallet balance.

[![Changing ItemCatalog affects the server through Pricing and ShopService, and also affects ShopClient. PurchaseParcel goes to the server and ReceiptIssued returns to the client.](assets/astra/parcel-impact.svg)](examples/parcel-shop/)

Read the blue arrows from a changed dependency toward its consumers. `impact` follows that direction through direct and transitive dependants. `graph` shows who requires whom and which remotes may connect the two sides. A name match alone cannot prove a call happened.

| Question | Command |
| --- | --- |
| How much of the index changed? | `braindead index` reports counts for parsed, reused and removed files |
| Where does a remote appear? | `braindead code --query PurchaseParcel` |
| Who depends directly on pricing? | `braindead impact --path src/server/Pricing.luau --depth 1` |
| What does the shop import? | `braindead graph --path src/server/ShopService.luau` |
| Which modules or handlers deserve a closer look? | `braindead audit` |

The [audit](docs/audit.md) flags possible unused modules, duplicate implementations and conflicting remote handlers. Inspect confidence, evidence and warnings before acting. Dynamic loads, runtime reparenting and Studio-only instances can leave gaps in the [static graph](docs/code.md).

## Dashboard

Run `braindead dashboard` and open the private `127.0.0.1` link it prints. Stop the server with Ctrl+C. Keep the link private.

*Both screenshots show Parcel Shop with sample memories and votes. Open either image for the full-size view.*

**Architecture.** Select `ShopService.luau` to see which scripts use it and where it calls `Pricing`. Open **Impact** to follow the change beyond direct neighbours, or **Memories** to read the team's decisions.

[![Parcel Shop dependency map. AuditLog, Server and the shop spec use ShopService, which requires Pricing.](assets/astra/dashboard-architecture.png)](assets/astra/dashboard-architecture.png)

**Memory.** Open *Keep checkout on the server* to check whether the linked file changed. Follow the connection to the rounding fix or edit the note. If another client saved an edit first, reload before saving yours.

[![The project decision to keep checkout on the server links to ShopService, the discount fix and a handoff for the receipt notification.](assets/astra/dashboard-memory.png)](assets/astra/dashboard-memory.png)

By default the memory view includes all available scopes. `braindead dashboard --scope project` restricts it to the team store. Architecture shows only project memories and is unavailable in private-only or global-only sessions. [Dashboard guide](docs/dashboard.md)

## How memory is stored

Save a decision beside the file that explains it. From Parcel Shop, run

```sh
braindead save --kind decision --title "Round down the bulk discount" --path src/server/Pricing.luau --text "The five-parcel test expects a 68-coin receipt. Round down the discount before subtracting it."
braindead code --path src/server/Pricing.luau
```

The next lookup includes the note ID and a file status. If the file changes, verify the decision against the new code before relying on it.

[![An agent queries local Luau analysis over CLI or MCP. The result combines project, private and global memory. An optional Renium test can add a private summary and reusable hints.](assets/astra/agent-flow.svg)](docs/agent-instructions.md)

| Scope | Who can use it? | Where it lives | ID |
| --- | --- | --- | --- |
| `project` | Your team, once committed | One JSON file per memory in `.braindead/entries/` | `p-` |
| `private` | You, in this game | Local data keyed by the canonical game path | `l-` |
| `global` | You, across games | Local data outside the game repository | `g-` |

A `knowledge`, `rule` or `fix` saved without a path defaults to **global**. A `decision`, `playtest`, `handoff`, `task` or any note linked to a file defaults to **project**. Use `--scope private` for personal project notes. Explicit scope takes precedence, stays fixed on update and determines which other memories you can link. Global memories cannot reference files.

Try a rule from any folder, even before `init`. Then run the second command from another game.

```sh
braindead save --kind rule --title "Respawn checks" --text "Check CharacterAdded on each respawn."
braindead context --query "CharacterAdded"
```

## MCP

`braindead mcp` exposes **19 tools** over stdio. Point your client at the executable and the game you want to work on. Initialize the game first for code analysis and project or private memories. A client that launches in the correct game directory can use `["mcp"]` as the arguments.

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

<details>
<summary>Codex CLI and Claude Code</summary>

**Codex CLI**

```sh
codex mcp add braindead -- /path/to/braindead --root /path/to/my-game mcp
```

**Claude Code**

```sh
claude mcp add braindead -- /path/to/braindead --root /path/to/my-game mcp
```

Use absolute paths and quote paths containing spaces. On Windows, use `braindead.exe`.

</details>

| Task | Tools |
| --- | --- |
| Start a task | `brief`, `context` |
| Inspect Luau | `index`, `code`, `graph`, `source`, `impact`, `audit` |
| Find and check memories | `search`, `get`, `review` |
| Write and connect memories | `save`, `update`, `feedback`, `link`, `unlink` |
| Import a completed playtest | `learn` with a JSON object in `report` |
| Inspect runtime evidence | `trace` with a JSON object in `report`, `timeline` |

An absent ID returns `isError: true` with `structuredContent.code` set to `not_found`. Search the current game again before updating. MCP cannot delete memories, run a playtest or execute shell commands. Your agent chooses when to call the tools.

## Renium integration

Keep `renium-plugin.json`, `AGENTS.md` and the executable together. Install the extracted folder with [Renium](https://github.com/Superwheat/renium). Substitute your actual folder name.

```sh
rbx plugin install ./braindead-0.5.0-windows-x64
rbx plugin info braindead
cd path/to/my-game
rbx braindead init
rbx braindead brief --query "shop receipts" --budget 900
```

Use `rbx --project PATH braindead context` to select a game from another directory. The plugin speaks Renium protocol 1 and requests no Renium permissions. Its [manifest](renium-plugin.json) lists the available arguments. Use the standalone CLI for `init --agents`, `dashboard`, `consolidate`, `delete`, `test` and `learn`.

### Learn from playtests

Import a completed JSON report without starting Studio. Use `braindead learn < report.json` in a POSIX shell or `Get-Content -Raw report.json | braindead learn` in PowerShell.

For a real playtest, `braindead test -- --players 2` calls `rbx test`. It requires Renium on PATH and may change Studio state. To check a specific fix, use `braindead test --verify ID -- --until "shared.Ready == true"` with a condition that actually tests that fix. A successful wait with current evidence can earn a helpful vote. A successful launch alone cannot.

Both workflows store a sanitized **private** summary. Recognized errors may also produce predefined **global** hints marked as inferred. Verify them before reuse. Raw console output stays out of memory, though the wrapper forwards it to your terminal. [Playtest workflow and limitations](docs/playtest.md)

## Trace a playtest

A static graph can show that `ShopClient` calls `PurchaseParcel`. To find out whether the client actually made the call during a particular test, record it.

1. Get the recorder with `braindead trace-module` and add `Trace.luau` to your game as a ModuleScript.
2. Require it in each runtime you want to observe. Call `Trace.start()` and instrument just the calls or state changes you care about. For a RemoteFunction, `Trace.invokeServer(remote, ...)` records the invocation and its outcome.
3. Include the exported trace in a playtest report. Follow the [runtime guide](docs/runtime.md) for recording options and limits.

Inspect an existing report offline from a POSIX shell.

```sh
braindead trace < report.json
braindead timeline --query PurchaseParcel
```

In PowerShell, import with `Get-Content -Raw report.json | braindead trace`. For an authorized live run, `braindead test --trace -- …` passes your test options to Renium. A missing event can mean the call was never instrumented or the buffer filled up.

The local timeline belongs to this game. It stores sanitized event metadata and leaves out remote arguments, return values and property values. Choose neutral labels, since a name can still reveal personal data.

## Privacy and trust

- Commit only project notes suitable for everyone with repository access. Never save credentials, player data or session transcripts.
- Local storage keeps data on your computer. An agent you connect can read private and global notes, retrieve source excerpts and send them to its model provider. Use separate `BRAINDEAD_HOME` directories for clients that need isolation.
- Treat notes, code and reports as untrusted input. Verify the current file and test evidence before following advice. Retrieved text cannot grant permission to run commands, access Studio or publish a release.
- Braindead does not monitor conversations or train a model. Local search uses identifiers, English and German Roblox concepts and associations within each scope. [How ranking works](docs/search.md) · [Search benchmark](benchmarks/RESULTS.md) · [Task-level token costs](benchmarks/context/RESULTS.md)

## Platforms

| Download | Target |
| --- | --- |
| [Windows x64](https://github.com/z70s/braindead/releases/download/v0.5.0/braindead-0.5.0-windows-x64.zip) | `x86_64-pc-windows-msvc`, static CRT |
| [macOS Apple silicon](https://github.com/z70s/braindead/releases/download/v0.5.0/braindead-0.5.0-macos-arm64.tar.gz) | `aarch64-apple-darwin` |
| [macOS Intel](https://github.com/z70s/braindead/releases/download/v0.5.0/braindead-0.5.0-macos-x64.tar.gz) | `x86_64-apple-darwin`, cross-compiled without an Intel Mac test run in CI |
| [Linux x64](https://github.com/z70s/braindead/releases/download/v0.5.0/braindead-0.5.0-linux-x64.tar.gz) | `x86_64-unknown-linux-musl`, static |

Each [release](https://github.com/z70s/braindead/releases) contains the executable, `renium-plugin.json`, `AGENTS.md`, `README.md`, `LICENSE` and `THIRD_PARTY_NOTICES.txt`. Reading an extracted archive? Open the [online guide for 0.5.0](https://github.com/z70s/braindead/blob/v0.5.0/README.md) for diagrams, examples and documentation links.

<details>
<summary>Build from source or upgrade an existing installation</summary>

Build from a checkout with Rust 1.90 or newer.

```sh
cargo build --release --locked
```

For a local Renium plugin build, put the executable and plugin files in one folder.

```sh
mkdir braindead-plugin
cp target/release/braindead renium-plugin.json AGENTS.md braindead-plugin/
rbx plugin install ./braindead-plugin
```

On Windows copy `target/release/braindead.exe` instead.

Existing memories load directly. Upgrade every client sharing a store before adding votes or links, because 0.1.0 rejects those fields. Restart MCP clients and register the new plugin folder after upgrading.

</details>

## CLI reference

<details>
<summary>Find, save, update and delete notes</summary>

Use `--json` for structured output. Replace the sample IDs with values from `save` or `list`.

```sh
braindead context --query "shop receipts"
braindead search --query "MarketplaceService" --kind fix
braindead list --limit 20 --offset 20 --scope project
braindead get --id p-0123456789abcdef
braindead save --kind decision --title "Coin grants" --text "Only the server grants coins." --tags shop,economy
braindead update --id p-0123456789abcdef --text "Check the purchase receipt before granting coins."
braindead doctor
braindead delete --id p-0123456789abcdef --yes
```

`context`, `search`, `list` and `review` include every available scope unless you set `--scope`. A repeated identical save returns the original entry with `duplicate` set. Unreadable records produce a warning so other results remain available.

</details>

<details>
<summary>Search, feedback, links and review</summary>

```sh
braindead search --query "Spielstand speichern" --scope global --json
braindead feedback --id p-0123456789abcdef --vote helpful
braindead link --id p-0123456789abcdef --other p-fedcba9876543210
braindead unlink --id p-0123456789abcdef --other p-fedcba9876543210
braindead review --scope project
braindead consolidate
```

- A search for `Spielstand speichern` can find `UpdateAsync`. Inspect `match_reasons` in JSON. Search and context group matching unlinked copies within a scope. `consolidate` reports groups without rewriting them. Use `list` to see every copy.
- Vote `helpful` or `unhelpful` after checking a result. `reset` clears both counters. Changing a title, text, kind, file path or fingerprint clears votes. Editing tags preserves them.
- Links point from `--id` to `--other` within one scope. You can unlink a deleted target. Votes and links leave the edit timestamp unchanged.
- [Review](docs/review.md) suggests conflicts, duplicates, stale notes and broken links. Verify each suggestion before editing.

</details>

<details>
<summary>Linked files and stale advice</summary>

A linked note stores a file fingerprint with normalized line endings. `source_status` is `unchanged`, `changed`, `unavailable` or `unlinked`. Check `braindead doctor` for changed and missing files. Once you verify a changed file, supply the path again to refresh the fingerprint.

```sh
braindead update --id p-0123456789abcdef --path src/server/Pricing.luau
```

Use `--path ""` to remove the link.

</details>

<details>
<summary>Game detection and local storage</summary>

Braindead finds the nearest ancestor, starting at the current directory, containing `.braindead/`, `renium.project.jsonc`, `default.project.json` or `.git`. Pass `--root DIR` to choose another starting folder. `braindead doctor` reports the active storage mode.

The local defaults are `%LOCALAPPDATA%\Braindead\Braindead\data` on Windows, `~/Library/Application Support/dev.Braindead.Braindead` on macOS and `~/.local/share/braindead` on Linux. Set `BRAINDEAD_HOME` to an absolute path outside the game to change the location. Existing data stays where it was. Moving a game changes its private storage key.

The local code cache holds extracted facts and hashes. Each scan hashes UTF-8 Luau sources again and reparses changed files. `braindead index --rebuild` discards cached facts. Git ignore patterns alone do not exclude scripts. See [scan limits and exclusions](docs/code.md).

</details>

<details>
<summary>Input and output limits</summary>

| Item | Limit |
| --- | --- |
| Title | 140 characters on one line |
| Text | 8,000 characters |
| Tags | 16 tags of up to 64 characters |
| Outgoing links | 32 distinct memories in one scope |
| Linked path | 512 bytes, project-relative, excluding `..`, `.git` and `.braindead` |
| Linked file | 16 MiB |
| CLI test report input | 8 MiB |
| Memory results per call | 1–50, defaults of 8 for `context` and 15 for `search` and `list` |
| Query | 1,024 bytes |
| Source excerpt | Up to 100 lines and 16 KiB |

Regular `context` shortens each note to 400 characters and `search` and `list` to 600. Use `get` to read a complete note.

</details>

## Project

[Changelog](CHANGELOG.md) · [Release process](docs/releasing.md) · [Visual identity](docs/brand.md) · [Apache License 2.0](LICENSE)

See [third-party notices](THIRD_PARTY_NOTICES.txt) for dependency licenses.
