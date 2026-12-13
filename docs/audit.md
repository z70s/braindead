# Code audit

`braindead audit [--query TEXT] [--limit N] [--offset N]` looks for likely dead code and duplicated
systems in the game's Luau files. It reads the local index and dependency graph, works offline and
never changes a file. Every result is a suggestion to check, not a verdict.

```sh
braindead audit
braindead audit --query inventory --limit 5
braindead audit --offset 20 --limit 20
```

The result is one JSON object:

| Key          | Content                                                                    |
| ------------ | -------------------------------------------------------------------------- |
| `findings`   | One page of findings, strongest first (`--limit` 1..100)                   |
| `total`      | Findings matching the query before paging                                  |
| `by_kind`    | Counts per kind                                                            |
| `suppressed` | Candidates withheld because the evidence was too weak (see below)          |
| `warnings`   | Limits that were reached or conditions that weaken every finding           |

Each finding has an `id`, a `kind`, `paths` (at most 50, with `paths_total` beyond that), a
`confidence` of `high`, `medium` or `low`, a `reason`, the `evidence` behind it and a list of
`uncertainty` notes. With a query, findings without a match in their paths, symbols, remote names or
kind are left out and the rest carry a `score`.

## Kinds

| Kind                | Meaning                                                                       |
| ------------------- | ----------------------------------------------------------------------------- |
| `unused_module`     | A returning module that no script, test or reachable module requires          |
| `orphan_cluster`    | Several modules that only require each other; `cycle` marks a require cycle   |
| `exact_duplicate`   | Files with the same content hash (line endings normalised)                    |
| `similar_api`       | Two files sharing most of their distinctive public functions, types and remote usage |
| `duplicate_handler` | Several files assign `OnServerInvoke` or `OnClientInvoke` for the same remote name |

## What the audit will not claim

- Scripts with a Rojo suffix (`.server`, `.client`, `.local`, `.legacy`, `.plugin`), test, spec and
  story files, and files without a final `return` are roots. They are never called unused.
- Every require edge with a target counts as a use, even an ambiguous one.
- A dynamic require (`require(child)` in a loop) makes every module below the requiring file's
  folder a possible use. An unresolved require whose last name equals a module's instance name does
  the same. Such modules appear only in `suppressed.possibly_referenced_modules`. Dynamic or
  unresolved requires elsewhere lower the confidence of unused findings to `medium`.
- Without any entrypoint script, or when more than half of all files look unused, unused findings
  are `low`: the loading scripts probably live outside the synced files. Parse errors in any file
  lower the confidence by one step.
- A shared file name is never evidence. It is shown as `same_name` and nothing more.
- Identical tiny files (such as `return {}`) and identical test files are only counted in
  `suppressed`. Common member names (`new`, `Init`, `Start`, `Destroy`, Knit hooks and similar) and
  names used by more than 64 files are ignored when comparing APIs.
- A sender and a receiver of the same remote (`FireServer` and `OnServerEvent`) complement each
  other and do not count as a duplicate. Several `OnServerEvent` listeners are normal and not reported.

## Limits

The audit only sees indexed files. Instances that exist only in Studio, model files, packages,
plugins and the command bar are invisible, so check the place before deleting anything. Similarity
compares names, not behaviour. Candidate generation stops after a fixed amount of work and keeps at
most 5,000 similar pairs; a warning says when that happens. Equal input always gives equal output.
