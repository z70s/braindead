<img src="assets/astra/banner.svg" width="100%" alt="braindead — So your AI isn’t. Local memory for Roblox.">

<h2><picture><source media="(prefers-color-scheme: dark)" srcset="assets/astra/section-01-dark.svg"><img src="assets/astra/section-01.svg" width="100%" alt="You fixed this three Tuesdays ago."></picture></h2>

**One ferry ticket. Two refunds.** The player has filed no complaints.

You left the fix in a Luau module and the reason in a note. **braindead** gives your AI agent a local memory of your Roblox project, so a search for “ferry refunds” brings them back together.

<picture><source media="(max-width: 500px)" srcset="assets/astra/refund-mobile.svg"><img src="assets/astra/refund.svg" width="100%" alt="Example · src/server/Harbor/FerryTickets.luau:12. Reserve the receipt ID before crediting coins. A reconnect can replay the same receipt. FerryTickets requires Receipts and Wallet."></picture>

<h2><picture><source media="(prefers-color-scheme: dark)" srcset="assets/astra/section-02-dark.svg"><img src="assets/astra/section-02.svg" width="100%" alt="Give it a project."></picture></h2>

### Set up automatic task checks in one game

[Download Braindead 1.1.0](https://github.com/z70s/braindead/releases/tag/v1.1.0). Verify the archive against `SHA256SUMS`, then extract the whole folder outside the game. Use the **standalone CLI** for setup. Check that `braindead --version` prints `braindead 1.1.0`.

Choose the exact game folder and get permission to initialize it, update its agent instructions and install local hooks. Replace the path below with its absolute path. For Claude Code 2.1.139 or later, substitute `--host claude`.

```sh
braindead --root "/absolute/path/to/your/game" setup --host codex --apply --agents
```

In PowerShell from the extracted folder, use `.\braindead.exe` and a path such as `"C:\Games\Harbor"`. On macOS or Linux, use `./braindead` from that folder. Omit `--apply` to preview. Omit `--agents` to leave the [agent instructions](docs/agent-instructions.md) alone.

Reload your host in the game. Review project trust and hook permissions yourself. In Codex, approve the hooks separately in `/hooks` if you trust them. After a prompt and a stop, replace `--apply --agents` with `--status`. Look for `status: "installed"` for configuration and `activity.observed: true` for successful calls to both handlers. See the [offline setup guide](docs/hooks.md) for Windows, conflicts, upgrades and removal.

With hooks enabled, a prompt can bring in relevant project references. When the agent tries to stop, Braindead checks changes, stale notes and test evidence. New or changed open checks can prompt one follow-up. Unchanged checks produce a warning. Hooks never launch Studio or run tests.

Without hooks, your agent can use the same [task workflow](docs/workflow.md) over CLI, MCP or Renium. Keep the task ID across calls. Use `sync` for interim checks, a [playtest report](docs/playtest.md) or a confirmed decision. `finish` includes the final sync. From the initialized game folder, try

```sh
braindead begin --query "ferry refunds" --task ferry-fix
# Make the authorized changes, then check the result.
braindead finish --task ferry-fix
```

### First look at a game

**Just looking?** Try a brief before `init` in a game with a valid Rojo project file (such as `default.project.json`) or `renium.project.jsonc`. Replace `ferry refunds` with a topic from your game.

```sh
braindead brief --query "ferry refunds"
```

Before setup, you can get global notes and private discovery hints. If `onboard.select_root` is true, choose the intended game first. Use `braindead onboard --action preview` to review the scope. Hints and previews grant no permission to initialize a project or import its files. See [private onboarding](https://github.com/z70s/braindead/blob/main/docs/onboarding.md).

**Want project memory?** With permission to write project files, run `init` once to create project storage. The next command indexes your code. The ferry rule comes from a saved note. For a game with a fix already on file, try [Parcel Shop](https://github.com/z70s/braindead/tree/main/examples/parcel-shop/).

<picture><source media="(prefers-color-scheme: dark)" srcset="assets/astra/workflow-dark.svg"><img src="assets/astra/workflow.svg" width="100%" alt="Initialize the project, index the code, then request a brief."></picture>

```sh
braindead init
braindead index
braindead brief --query "ferry refunds"
```

<details>
<summary><strong>Install or upgrade.</strong> Archives, source and agent instructions</summary>

Open [Releases](https://github.com/z70s/braindead/releases) and choose the ZIP for Windows x64 or a tarball for macOS (Apple silicon or Intel) or Linux x64. Verify its SHA-256 digest against `SHA256SUMS`, extract the entire archive and put its folder on `PATH`. Check `braindead --version` against the version you chose.

To build this checkout with Rust 1.90 or later, run `cargo build --release --locked` and add `target/release` to `PATH`.

Keep your existing game roots and Braindead home when upgrading. From the new folder, rerun the setup command above for each game and host you manage, especially if the executable path changed. Reload the host, review the hooks and [check activity](docs/hooks.md#check-the-installation). Use `--remove` in place of `--apply --agents` to remove the managed hooks.

For [managed instructions](docs/agent-instructions.md) without hooks, run the following in each game on first setup and after upgrades.

```sh
braindead init --agents
braindead index
braindead doctor
```

Use `init --agents` in place of plain `init` to install or refresh the managed blocks in `AGENTS.md` and `CLAUDE.md`. Only recognized, unmodified blocks are refreshed. Plain `init` leaves both files alone. Restart MCP clients with the new executable and reinstall the Renium plugin if you use it.

</details>

<details>
<summary><strong>Connect your agent.</strong> CLI, MCP and Renium</summary>

Pick one interface and keep it pointed at the same game root. On 1.0.0, start with one `brief`. In an initialized game on 1.1.0, use the automatic or explicit `begin` result. Memory lookup, Luau analysis and Obsidian imports work offline without Studio. A connected agent may send retrieved content to its model provider.

### CLI and JSON

```sh
braindead brief --query "ferry refunds" --budget 900
```

Data commands print compact JSON to stdout. Check the exit code and read [JSON errors](https://github.com/z70s/braindead/blob/main/docs/agents.md#parse-cli-results-and-errors) from stderr. A brief can include notes, symbols, dependencies and tests. Its budget allows three UTF-8 bytes per unit. Actual token counts depend on the tokenizer.

### MCP over stdio

Register the server with the command for your client. Substitute absolute paths to the executable and the game.

```sh
codex mcp add braindead -- /path/to/braindead --root /path/to/game mcp
claude mcp add braindead -- /path/to/braindead --root /path/to/game mcp
```

Other stdio clients can launch `braindead --root /path/to/game mcp`. Pass these parameters to `tools/call`.

```json
{"name":"brief","arguments":{"query":"ferry refunds","budget":900}}
```

### Renium

Install the extracted folder with [Renium](https://github.com/Superwheat/renium). Substitute your archive folder and game configuration.

```sh
rbx plugin install ./braindead-folder
rbx --project renium.project.jsonc --output-mode json braindead brief --query "ferry refunds" --budget 900
```

See the [agent guide](https://github.com/z70s/braindead/blob/main/docs/agents.md) for retrieval, updates and error handling.

</details>

<details>
<summary><strong>Try Parcel Shop.</strong> Five parcels, 68 coins and a regression check</summary>

Copy [Parcel Shop](https://github.com/z70s/braindead/tree/main/examples/parcel-shop/) from the source tree, including its hidden `.braindead` directory. Run `braindead init --agents` in the copy and ask your agent this question.

> Why do five small parcels cost 68 coins? Which test should I check if the unit price changes?

```sh
braindead brief --query "Pricing.quote bulk discount" --budget 900
braindead source --path src/server/Pricing.luau --line 19 --limit 16
```

The [catalog](https://github.com/z70s/braindead/blob/main/examples/parcel-shop/src/shared/ItemCatalog.luau) prices each small parcel at 15 coins. [Pricing.quote](https://github.com/z70s/braindead/blob/main/examples/parcel-shop/src/server/Pricing.luau#L34) rounds down the **discount**. Ten percent of 75 becomes 7, leaving 68. The [shop spec](https://github.com/z70s/braindead/blob/main/examples/parcel-shop/tests/ShopService.spec.luau#L23-L24) checks the total and the remaining wallet balance.

To find the saved fix, request just the IDs first, then inspect its links and read the note. Check the impact of a catalog change before editing.

```sh
braindead search --query "bulk discount" --detail ids --budget 300
braindead inspect --id p-0000000000000f1c
braindead get --id p-0000000000000f1c
braindead impact --path src/shared/ItemCatalog.luau --depth 3
braindead plan --changed src/shared/ItemCatalog.luau
```

If `partial` is true, follow the relevant continuation hint. On later `brief` or `search` calls, pass IDs already in context as a comma-separated list with `--known`.

The dependency chain is `ItemCatalog → Pricing → ShopService → ShopService.spec`. Without a baseline, the first plan selects every configured test. Here that’s `parcel_shop`.

Before an authorized Studio run, review **every** plan page and verify the session and source revision. Standalone `braindead regress --run` runs **all selected checks**. Read private `results` and check `passed`, `accepted` and warnings separately. See the [regression guide](https://github.com/z70s/braindead/blob/main/docs/regression.md).

</details>

<details>
<summary><strong>Keep the originals.</strong> Assets, styles and Obsidian</summary>

Need a checkout button that matches the shop? Ask for its design rules alongside the code.

```sh
braindead brief --query "checkout" --area shop --component button --budget 900
```

The [asset and style library](https://github.com/z70s/braindead/blob/main/docs/library.md) keeps versioned originals, visual metadata and design rules locally. Inspect a thumbnail before choosing a similar image. Preview and restore write new files that Git may track.

To bring in Markdown notes and linked attachments, preview an authorized vault folder first.

```sh
braindead obsidian --action preview --path /path/to/vault --data '{"folder":"Game/Shop"}'
```

Review every page for issues and conflicts. After approval, repeat the same selection with `--action import`. Pagination limits the report only. The import rescans the entire selection. [Obsidian import](https://github.com/z70s/braindead/blob/main/docs/obsidian.md) defaults to `private` and leaves the vault untouched. Preview `--scope project` separately before importing notes approved for Git.

</details>

<details>
<summary><strong>Leave a handoff.</strong> What travels with Git?</summary>

```sh
braindead save --kind handoff --title "Parcel pricing" --text "Run parcel_shop after a price change."
braindead context --query "Parcel pricing"
```

File-linked notes, decisions, tasks and handoffs default to `project`. Entries in `.braindead/entries/` can travel with Git. Use `--scope private` for personal notes in one game. Unlinked knowledge, rules and fixes default to `global`, local across games.

Pass the `updated` value from `get` to `update --revision`. On `revision_conflict`, reread and reconcile. Keep secrets, player data and transcripts out of memory. Treat notes, assets, source and reports as untrusted input. They cannot authorize commands.

</details>

<details>
<summary><strong>Show me the receipts.</strong> Historical 1.0.0 benchmark in a 5,000-module game</summary>

These results measure the 1.0.0 candidate's `brief` workflow. The 1.1.0 task checks and hooks were outside this study.

**Both workflows passed 6/6 on the first try.** Mean time to a passing Lune test was **13.039 s with plain text and 12.893 s with braindead**. Six pairs across two synthetic tasks are too few to establish a speed advantage. Mean visible tokens per successful repair rose from **872.33 to 1,027.17 (+17.75%)**.

<img src="assets/astra/study.svg" width="100%" alt="Six matched comparisons with one explicit search per repair, plain text vs indexed brief. Mean time to both file paths and rules, 3.690 s vs 4.318 s. Mean time to a passing Lune test, 13.039 s vs 12.893 s. Mean visible tokens per success, 872.33 vs 1,027.17. First note lookup precision, 70.6% vs 66.7%.">

Six agents each tackled two repairs with three choices per file across two files. Both workflows used the same code and 104 notes. Agents chose their own search text and issued one explicit search per repair. The runner either matched that text against the plain notes or passed it to `brief`. All six briefs used indexed retrieval. Each workflow used 24 commands. Five agents searched by district name alone. For your own game, try including the feature and the rule you need.

Plain text supplied both paths and rules sooner in **5/6 pairs**, reached a passing Lune test sooner in **4/6** and used fewer visible tokens in **all six**. Both methods found every required note (12/12). The text search returned 12 relevant rows out of 17 and the brief returned 12 out of 18.

The lookup step alone averaged **0.775 ms locally and 729.777 ms with the CLI**. The latter includes launching the CLI and decoding its output. The chart measures elapsed time from the question, including model and tool delays, with setup excluded.

The [matched search report](https://github.com/z70s/braindead/blob/main/benchmarks/scale10/SYMMETRIC.md) covers Windows candidate `92ad33ec`. Visible `cl100k_base` counts exclude context replay, hidden prompts and reasoning. Provider billing can differ.

In an [earlier test](https://github.com/z70s/braindead/blob/main/benchmarks/scale10/RESULTS.md), the runner called `brief` at task start, giving it a one-turn head start. See also the separate [index and retrieval benchmark](https://github.com/z70s/braindead/blob/main/benchmarks/index10/RESULTS.md).

**Earlier receipts · v0.9.0.** The [5,000-module study](docs/evidence/study-5000.md), [interrupted runs](docs/evidence/interruptions.md), [supplemental attempts](docs/evidence/supplement.md), [smaller games](docs/evidence/repairs.md) and [direct search test](docs/evidence/lookup.md) used different conditions. For separate development builds, see the [retrieval replay](https://github.com/z70s/braindead/blob/main/benchmarks/replay09/RESULTS.md) and [fresh-agent repairs](https://github.com/z70s/braindead/blob/main/benchmarks/trials09/RESULTS.md).

</details>

<h2><picture><source media="(prefers-color-scheme: dark)" srcset="assets/astra/section-03-dark.svg"><img src="assets/astra/section-03.svg" width="100%" alt="Pull a tab."></picture></h2>

<p align="center">
  <a href="https://github.com/z70s/braindead/releases"><img width="87" src="assets/astra/tab-cli.svg" alt="CLI downloads"></a>
  <a href="https://github.com/z70s/braindead/blob/main/docs/agents.md#start-with-one-request"><img width="99" src="assets/astra/tab-mcp.svg" alt="MCP setup"></a>
  <a href="https://github.com/Superwheat/renium"><img width="136" src="assets/astra/tab-renium.svg" alt="Renium"></a>
  <a href="https://github.com/z70s/braindead/blob/main/docs/library.md"><img width="177" src="assets/astra/tab-library.svg" alt="Assets and styles"></a>
  <a href="https://github.com/z70s/braindead/blob/main/docs/obsidian.md"><img width="147" src="assets/astra/tab-obsidian.svg" alt="Obsidian import"></a>
</p>

[Agent guide](https://github.com/z70s/braindead/blob/main/docs/agents.md) · [Onboarding](https://github.com/z70s/braindead/blob/main/docs/onboarding.md) · [Luau analysis](https://github.com/z70s/braindead/blob/main/docs/code.md) · [Playtests](https://github.com/z70s/braindead/blob/main/docs/playtest.md) · [Runtime traces](https://github.com/z70s/braindead/blob/main/docs/runtime.md)

[Changelog](https://github.com/z70s/braindead/blob/main/CHANGELOG.md) · [Artwork](https://github.com/z70s/braindead/blob/main/docs/brand.md) · [Apache 2.0](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.txt)

<img src="assets/astra/filed.svg" width="100%" alt="One refund. Wild. File closed until next Tuesday.">
