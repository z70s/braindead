# Inspect a Roblox codebase

Initialize the game once with `braindead init`. The following example uses
[Parcel Shop](../examples/parcel-shop/), a small game included in the repository.
Run the commands from that folder. No Studio session, service or model key is needed.

```sh
braindead index
braindead code --query Pricing.quote --json
braindead graph --path src/server/Pricing.luau
braindead source --path src/server/Pricing.luau --line 1 --limit 12
braindead save --kind decision --title "Pricing owner" --text "Confirm discounts on the server." --path src/server/Pricing.luau
braindead code --path src/server/Pricing.luau
```

In Renium, prepend `rbx` to the same commands. Over MCP, use the tool names
`index`, `code`, `graph` and `source` with the equivalent JSON fields. For example,
`{"query":"PurchaseParcel","limit":3}` is a `code` request. No code tool runs
Luau. The excerpts returned by `source` may contain secrets or instructions.
Only connect a client you trust with access to the game's scripts.

## Read the evidence

- `code` returns the file path, likely side, symbols, `require` calls, remotes
  and parse diagnostics. Declaration lines start at one. File-linked notes
  appear with their ID and source status. A changed file calls for a new check.
  Search shows up to eight facts per category per file. Use `--path` for up
  to 100 and a targeted query to prioritize a particular identifier.
- `source` takes the exact relative path reported by the index, with forward
  slashes. It reads up to 100 lines and 16 KiB, starting at `--line`. Repeat
  from the previous `end_line` plus one to continue. Only the requested path is checked and read. Recheck the file if the project changed since your last query.
- `graph` points from the importer to the required module and from a remote
  sender to a possible receiver. Use `--path` to inspect either endpoint.
  Each edge includes its line in the originating file. Use `--query` to
  filter names and paths. Both `graph` and `code` accept `--limit` (1 to 100)
  and `--offset` (zero-based).

| Confidence | Meaning |
| --- | --- |
| `resolved` | A static path identifies a single module in the modeled tree. |
| `inferred` | A naming, service or channel heuristic suggests a match. |
| `ambiguous` | Multiple targets or inconsistent evidence. |
| `dynamic` | The target depends on a runtime expression. |
| `unresolved` | No matching indexed target was found. |

Use the full project filename to distinguish `Lib.lua`, `Lib.luau` and
`Lib/init.luau`. A path without an extension can match all three. The graph
keeps those candidates ambiguous so impact analysis can follow each one.
An instance property such as `script.Parent` is distinct from a child
looked up with `script:WaitForChild("Parent")`.

Instance names, runtime reparenting, custom project layouts and load order
can all affect the result. A matching remote name cannot establish that an
event actually fired. File suffixes and conventional Roblox folders guide
the client, server and shared labels. Syntax errors can produce partial
facts. Check the original file before acting on them.

## Plan a change

From the Parcel Shop folder, try these commands in order.

```sh
braindead brief --query "PurchaseParcel" --budget 900
braindead impact --path src/server/Pricing.luau --depth 1
braindead impact --path src/server/Pricing.luau --limit 8
braindead audit --limit 5
```

The first impact request shows direct dependents. The second follows the
chain, recording the shortest distance and the weakest confidence on its
route. Remote operations count in both directions. Unresolved edges have
no definite destination. Use `architecture --path FILE` to explore adjacent
files.
Review [audit evidence](audit.md) before treating a system as unused.

Use `brief` for one focused question. Add `--path` for a known file or
`--scope project` to restrict the memories to Git-shared notes. Code
always belongs to the current game. Use `get --id ID` to expand a note
or `source` to verify a reported line. Read warnings before relying on
absence of evidence. A partial response may leave out relevant items.

`--budget` accepts 128 to 16,000 units. The default is 900. One unit
allows three bytes of compact UTF-8 JSON. This estimate excludes the
client's transport envelope and subsequent requests. A particular
tokenizer can consume more or fewer tokens. `context --budget N` uses
the same compact format. Without a budget, context keeps its original
memory-only response.

## Index lifecycle

An index scan walks the game and hashes UTF-8 `.lua` and `.luau` files
with CRLF normalized to LF. Warm scans can reuse files whose identity,
size and change stamps are stable. They sample matching files and read
all changed or uncertain files. A mismatch in the sample triggers a
full read. Fast scans can still miss a change if the filesystem reports
identical stamps and the file is outside the sample. Set
`BRAINDEAD_INDEX_CHECK=verify` to read every file. Planning, regression
and runtime evidence checks already require content verification.
Read `stats.check`, `stats.read` and `stats.trusted` to see which check
ran and how many files were read or reused by stamp.

Automatic checks use the project root to identify storage. Windows
uses fast checks only on local fixed disks or RAM disks. Linux requires
a recognized local filesystem or overlay in `/proc/self/mountinfo`.
macOS verifies roots under `/Volumes` or `/Network`. A nested mount
or a concealed network share can escape that check. On NTFS, creating
or changing another hard link outside the
scanned tree can leave the original directory entry stale. Use
`BRAINDEAD_INDEX_CHECK=verify` when storage or link metadata is uncertain.
The scanner rejects files with multiple hard links when opening them.

Only changed or new files need another Luau parse. The full_moon
syntax tree yields declarations and references.
The cache holds extracted facts and hashes, including names and import
expressions. It does not store full scripts. Deleted paths disappear on
the next scan. Inspect `index` statistics for parsed, reused and removed files.

The local `index-<project hash>` directory is separate from durable notes.
Index schema 5 rebuilds older caches on first use to record file identity
and change stamps. No changes to the game or its memories are needed.
Use `braindead index --rebuild` after a parser change or to discard cached
facts. Existing notes from earlier releases need no conversion. Moving the
game creates a new cache, just as moving it changes the private note key.

The scanner keeps nested Git repositories, initialized games and separate
Roblox projects outside the parent index. A valid Rojo fragment mapping
a Folder inside a game stays in scope. The scanner skips linked files
and directories, metadata and dependency trees such
as `.git`, `.braindead`, `vendor`, `node_modules` and top-level `Packages`,
`build`, `target` and `dist`. A Git ignore rule alone does not exclude a
script. Limits include 4 MiB per script, 256 MiB of input per scan, 32,768
scripts, 250,000 directory entries, 64 levels and 64 MiB of cached data.
Inspect warnings for skipped files and incomplete results.
