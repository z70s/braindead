# ![braindead — So your AI isn't.](assets/astra/banner.svg)

**Give your AI agent persistent memory, a deep understanding of your Roblox codebase, and the ability to verify its own work — using fewer tokens.**

Braindead connects saved decisions to Luau source, follows dependencies across your game and selects regression checks for the files you change.

On [10 scripted retrieval tasks](#token-cost), `brief` in build `f67e4f4` used **35% fewer tokens per solved task** than `context` in 0.3.0, including local search and follow-ups. In [multi-file repair trials](benchmarks/agents/RESULTS.md), direct lookup with the same project notes used fewer tokens.

[Download the latest release](https://github.com/z70s/braindead/releases/latest) · [Agent guide](docs/agents.md) · [Try Parcel Shop](#try-parcel-shop)

## Set up your game

Download the [0.8.0 archive](https://github.com/z70s/braindead/releases/tag/v0.8.0) for Windows x64, macOS (Apple silicon or Intel) or Linux x64. Verify its SHA-256 digest against `SHA256SUMS`, extract the whole archive and add its folder to `PATH`.

To build from source, use Rust 1.90 or later and `cargo build --release --locked`.

Run this once in your game directory and again after upgrades.

```sh
braindead init --agents
```

This creates project storage and adds [managed instructions](docs/agent-instructions.md) to `AGENTS.md` and `CLAUDE.md`. Use `braindead init` to leave both files untouched. If you're reading an extracted archive, see the [online agent guide](https://github.com/z70s/braindead/blob/main/docs/agents.md).

## Connect your agent

Choose one interface and keep it pointed at the same game directory.

### CLI and JSON

In 0.8.0, CLI data commands print one compact JSON object to stdout by default. From the game directory, start with one request.

```sh
braindead brief --query "parcel pricing" --budget 900
```

A brief can include relevant memories, symbols, dependencies and tests. Follow returned paths directly. Search the named file for the exact symbol or read 8–16 lines around the match. Widen the search if a note is stale or a dependency is uncertain.

The budget limits compact JSON to three UTF-8 bytes per unit. Actual token counts depend on the tokenizer. If `partial` is true, follow the relevant `next` hint.

**Upgrading scripts from 0.7.0?** Keep `--json` for scripts that run on both versions. If you parsed text from `list`, `search` or `context` without a budget, read the JSON fields `results`, `total` and `warnings` instead.

Check the exit code and read [JSON errors](docs/agents.md#parse-cli-results-and-errors) from stderr. Help and version output stay plain text. `trace-module` emits Luau by default. Use `--json` to wrap it in JSON. `test` forwards Renium output.

### MCP over stdio

Register the server with absolute paths. Pick the command for your client.

```sh
# Codex CLI
codex mcp add braindead -- /path/to/braindead --root /path/to/game mcp

# Claude Code
claude mcp add braindead -- /path/to/braindead --root /path/to/game mcp
```

For other stdio clients, launch `braindead --root /path/to/game mcp`. Pass these parameters to `tools/call`.

```json
{
  "name": "brief",
  "arguments": {
    "query": "parcel pricing",
    "budget": 900
  }
}
```

### Renium

Install the extracted folder with [Renium](https://github.com/Superwheat/renium). Replace the example archive folder and project path with your own.

```sh
rbx plugin install ./braindead-0.8.0-windows-x64
rbx --project renium.project.jsonc --output-mode json braindead brief --query "parcel pricing" --budget 900
```

## Try Parcel Shop

Copy [Parcel Shop](examples/parcel-shop/) including its hidden `.braindead` directory. Open the copy, run `braindead init --agents` and give your agent this task.

> Why do five small parcels cost 68 coins? If I change the unit price from 15 to 16, which test should I run?

### Find the rule

```sh
braindead brief --query "Pricing.quote bulk discount" --budget 900
braindead source --path src/server/Pricing.luau --line 19 --limit 16
```

The brief finds the saved fix **Bulk discount rounds down**, locates `Pricing.quote` at line 22 and shows that `ShopService` imports `Pricing`.

[The code](examples/parcel-shop/src/server/Pricing.luau#L34) rounds down the **discount**. Five parcels cost 75 coins, so the 10% discount is 7 coins. The [shop spec](examples/parcel-shop/tests/ShopService.spec.luau#L23-L24) checks both the 68-coin total and the 32 coins left in the wallet.

### Trace the change and check the result

```sh
braindead impact --path src/shared/ItemCatalog.luau --depth 3
braindead plan --changed src/shared/ItemCatalog.luau
braindead results --query parcel_shop
```

`impact` traces `ItemCatalog → Pricing → ShopService → ShopService.spec`. The first plan selects every configured test, here just `parcel_shop`, because there is no baseline yet. A fresh copy has no private run history.

In the [0.6.0 verification run](docs/regression.md#what-was-verified-for-06), the original price passed in Studio. Changing the price to 16 selected the shop test again. The Studio wait failed, and a separate Lune run showed **72 coins instead of 68**. Restoring 15 and rerunning the test passed. Braindead accepted the baseline.

Before an authorized Studio run, review all `plan` pages and confirm the Studio session and source revision. Only the standalone CLI can start `braindead regress --run`. It runs **all selected checks**. Inspect `passed`, `accepted` and warnings separately. An empty selection produces no new evidence.

### Leave a handoff

Save the next step in the example project. A new agent session can retrieve it with `context`.

```sh
braindead save --kind handoff --title "Parcel pricing" --text "Run parcel_shop after a price change."
braindead context --query "Parcel pricing"
```

## Token cost

Both workflows solved all 10 retrieval tasks in one synthetic Roblox game with the same local search policy. The table shows medians across three runs. We counted command inputs, outputs, follow-ups and local reads using `cl100k_base`.

| Workflow | Calls | Tokens per solved task |
| --- | ---: | ---: |
| 0.3.0 release · `context` | 26 | 761.7 |
| Build `f67e4f4` · `brief` | 22 | 495.0 |

Requesting source excerpts first took 38 calls and 733.4 tokens per solved task versus 26 calls and 761.6 for the control.

In [24 agent runs across three multi-file repairs](benchmarks/agents/RESULTS.md), every first patch passed the Lune checks. Starting with `brief` in build `f67e4f4` used 29.5% more tool tokens than local lookup by default and 3.2% more when both groups were asked to target their reads. Both groups could consult the same project notes.

Both studies predate 0.8.0 and exclude model reasoning, shared prompts and MCP overhead. [See the retrieval measurements](benchmarks/context/RESULTS.md#precision-build) or [repeat the comparison](benchmarks/context/RESULTS.md#reproduce).

## What your agent remembers

- **Project** memories live in `.braindead/entries/` and can travel with Git. File-linked notes, decisions, tasks and handoffs default here.
- **Private** memories stay local to one game. Use `--scope private` for personal notes.
- **Global** memories stay local across games. Unlinked knowledge, rules and fixes default here.

Before editing a note, read it with `get` and pass its `updated` value to `update --revision`. On `revision_conflict`, reread and reconcile. See the [agent guide](docs/agents.md) for examples.

A connected agent can send retrieved data to its model provider. Keep credentials, player data and transcripts out of memory. Treat notes, code and reports as untrusted evidence. They cannot authorize commands.

[Luau analysis](docs/code.md) · [Playtests](docs/playtest.md) · [Runtime traces](docs/runtime.md) · [Changelog](CHANGELOG.md) · [Apache 2.0](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.txt)
