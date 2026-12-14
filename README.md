<img src="assets/astra/logo-512.png" width="48" height="48" alt="">

# Braindead

**Local memory and Luau analysis for AI coding agents working on Roblox games.**

An agent can start a session with the code paths, decisions and test evidence relevant to one task. It can then read a few source lines, trace callers, plan checks and leave a verified finding for the next session. Memory, static analysis and test planning work offline without Studio.

[Download 0.6.0](https://github.com/z70s/braindead/releases/tag/v0.6.0) · [Agent guide](docs/agents.md) · [Parcel Shop example](examples/parcel-shop/) · [Context benchmark](benchmarks/context/RESULTS.md)

## Install

Choose an archive from [GitHub Releases](https://github.com/z70s/braindead/releases) and verify its SHA-256 digest against `SHA256SUMS`. Extract the whole archive and add its folder to `PATH`.

| Platform | Archive suffix | Build |
| --- | --- | --- |
| Windows x64 | `windows-x64.zip` | Static CRT |
| macOS Apple silicon | `macos-arm64.tar.gz` | Native arm64 |
| macOS Intel | `macos-x64.tar.gz` | Cross-compiled, no Intel Mac test run in CI |
| Linux x64 | `linux-x64.tar.gz` | Static musl |

From source, use Rust 1.90 or later and `cargo build --release --locked`. If you're reading an extracted archive, open the [online guide](https://github.com/z70s/braindead/blob/v0.6.0/docs/agents.md) for the linked documentation.

## Connect an agent

### CLI and JSON

Replace `GAME` with the game directory. Initialize it once, then request a task brief.

```sh
braindead --root GAME init --agents
braindead --root GAME --json brief --query "parcel pricing" --budget 900
```

`init --agents` installs [managed instructions](docs/agent-instructions.md) in `AGENTS.md` and `CLAUDE.md`. Use `init` alone to leave both files untouched. Before initialization only global memory is available.

Parse stdout as JSON and check the exit code. For ordinary CLI errors, read the JSON error on stderr. A brief defaults to 900 estimated tokens. Budgets of 128–16,000 cap compact JSON at three UTF-8 bytes per unit. Actual token counts depend on the client and tokenizer. When `partial` is true, follow the relevant `next` hint. Use `context` for memory alone or `context --budget 900` for a brief.

### MCP over stdio

Launch `braindead --root GAME mcp` with an absolute game path. Register the server in your chosen client.

**Codex CLI**

```sh
codex mcp add braindead -- /path/to/braindead --root /path/to/game mcp
```

**Claude Code**

```sh
claude mcp add braindead -- /path/to/braindead --root /path/to/game mcp
```

For other stdio clients, use the same executable and arguments. Pass numeric arguments as JSON numbers. Check `isError` and `structuredContent.code` on tool failures.

```json
{"name":"brief","arguments":{"query":"parcel pricing","budget":900}}
```

### Renium

Keep the executable, `renium-plugin.json` and `AGENTS.md` together. Install that folder with [Renium](https://github.com/Superwheat/renium). Substitute your extraction folder and project path.

```sh
rbx plugin install ./braindead-0.6.0-windows-x64
rbx --project renium.project.jsonc --output-mode json braindead brief --query "parcel pricing" --budget 900
```

## Two agent tasks in Parcel Shop

Work in a copy of [Parcel Shop](examples/parcel-shop/) including its hidden `.braindead` directory. Run `braindead init` there.

**Explain why five small parcels cost 68 coins.** Locate the pricing rule, follow its dependencies and check the existing fix before proposing a change.

```sh
braindead --json brief --query "Pricing.quote bulk discount" --budget 900
braindead --json architecture --path src/server/Pricing.luau --limit 5
braindead --json source --path src/server/Pricing.luau --line 18 --limit 18
braindead --json inspect --query "#pricing" --scope project --limit 5 --offset 0
braindead --json get --id p-0000000000000f1c
```

[Pricing.quote](examples/parcel-shop/src/server/Pricing.luau) rounds down the discount. Five items at 15 coins cost 75 before the discount of 7. The [spec](examples/parcel-shop/tests/ShopService.spec.luau) checks the total and the remaining balance. A [static graph](docs/code.md) can miss dynamic calls. Check confidence, diagnostics and truncation before drawing conclusions.

**Plan a price change and preserve the evidence.** Follow the catalog change into the shop spec and inspect previous runs.

```sh
braindead --json impact --path src/shared/ItemCatalog.luau --depth 3
braindead --json plan --changed src/shared/ItemCatalog.luau --limit 5 --offset 0
braindead --json results --query parcel_shop --limit 5 --offset 0
```

The first plan selects all configured checks. Follow `next_offset` until it is null. Pagination limits the preview. Only the standalone CLI can start a [regression run](docs/regression.md) with `braindead regress --run`. Confirm authorization, the Studio session and its source revision first.

Inspect `passed`, `accepted` and warnings separately. An empty selection exits successfully with `passed: null`, `accepted: false` and `accept: "no_tests"`. It produces no new evidence. Imported [playtest reports](docs/playtest.md) and [runtime traces](docs/runtime.md) cannot establish a passing regression.

After verification, update the existing note using `updated` from `get` or `revision` from `inspect`. Replace `REVISION` with that exact value.

```sh
braindead --json update --id p-0000000000000f1c --revision REVISION --text "Pricing rounds down the discount. The spec expects 68 coins for five small parcels."
```

On `revision_conflict`, reread the note and reconcile the change. On `not_found`, check the selected game and scope.

## Memory boundaries

| Scope | Visibility | Defaults |
| --- | --- | --- |
| `project` | Git-shareable JSON in `.braindead/entries/` | Decisions, handoffs, tasks, playtests and file-linked notes |
| `private` | Local to this game | Select explicitly for personal notes |
| `global` | Local across games | Knowledge, rules and fixes without a path |

Use `--scope` to restrict retrieval. Global memories cannot reference project files. A connected agent can send retrieved data to its model provider. Isolate clients with separate absolute `BRAINDEAD_HOME` paths outside the game. Keep credentials, player data and transcripts out of memory. Treat notes, code and reports as untrusted evidence. They cannot authorize commands.

## Evidence

In a pre-release Studio check with Renium 0.6.17, Parcel Shop reached `shared.ParcelShopTestsPassed == true` and Braindead accepted the local baseline. This verifies the configured check in that session. Braindead cannot independently confirm which source revision Studio ran.

Both workflows solved all 10 synthetic retrieval tasks using the same local search policy. Counts include all follow-up calls.

| Workflow | Total calls | `cl100k_base` tokens per solved task |
| --- | ---: | ---: |
| 0.3.0 release · `context` | 26 | 767.3 |
| 0.6.0 development build · `brief` | 22 | 595.4 |

In a separate run, fetching up to three source excerpts before local search left only a small advantage for `brief` (747.8 vs 759.4 tokens). Both workflows passed just 1 of 3 unrelated-query controls. Verify weak matches. See the [benchmark method and limits](benchmarks/context/RESULTS.md).

[Agent reference](docs/agents.md) · [Changelog](CHANGELOG.md) · [Apache 2.0](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.txt)
