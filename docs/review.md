# Review and consolidation

`braindead review [--scope project|private|global]` checks the memory store for problems. It reads
the stored entries only, works offline and sends nothing anywhere. It never changes a file.

```sh
braindead review
braindead review --scope project
```

The result is one JSON object:

| Key          | Content                                                                         |
| ------------ | ------------------------------------------------------------------------------- |
| `conflicts`  | Pairs of memories that state opposite facts about the same subject              |
| `duplicates` | Clusters of memories that say the same thing, with a suggested entry to keep    |
| `stale`      | Memories whose linked file changed or disappeared, and open tasks or handoffs untouched for 90 days |
| `dangling`   | Links that point to a memory that no longer exists                              |
| `warnings`   | Files the store skipped (dangling links are listed under `dangling` instead)    |
| `summary`    | Counts, including `similar_pairs`: related memories that do not conflict        |

## How conflicts are found

Each memory is split into sentences. Two sentences are about the same subject when they share at
least two content words and those cover half of the shorter sentence, or when they share every
content word. Common English and German filler words do not count, and simple endings such as
`-s`, `-ed`, `-ing` and `-en` are ignored. A pair is reported as a conflict only for one of these
signals:

- `negation`: one sentence negates the other (`not`, `no`, `never`, `don't`, `without`, `nicht`,
  `kein`, `nie`, `ohne` and similar).
- `opposite`: the sentences use opposite words, such as `enable`/`disable`, `allow`/`deny`,
  `client`/`server`, `aktiviert`/`deaktiviert` or `erlaubt`/`verboten`. A negation on one side
  turns this back into agreement, so "Do not disable collisions" agrees with "Enable collisions".
- `numeric`: the same key carries different numbers, for example "Max players per server is 8"
  against "… is 12". Different units after the same key (`5 seconds` against `5000 ms`) are not
  reported.

Every conflict lists both `ids`, their `titles` and `scopes`, the `type`, a readable `reason`, the
shared `subject` words, the two sentences as `evidence` and `advice`. `confidence` is `high` when
the sentences overlap almost completely and `medium` otherwise. It is `low` when the two memories
have a link in either direction. A link can indicate that one note replaces another.

These are heuristics. Check both memories against the current scripts and tests before you change
either one.

## Duplicates

Two memories can be duplicates when their text is equal after ignoring case, spacing and most
punctuation (`match: "exact"`), or when nearly all their words are the same (`match: "near"`).
Negative signs on numbers and Luau comparison operators matter. Every pair in a group must
match without a detected conflict, including disagreements in the titles.
Each cluster names the entry to `keep` (most net helpful votes, then most links,
then newest). Compare the originals, including their tags, links and sources.
Copies in different scopes are left alone because a
global rule and a game rule can both be intended.

## Consolidation

`braindead consolidate` reports the groups that `context` and `search` collapse automatically.
Only notes without a linked file can be grouped. Their scope, kind, title, tags and body
must match, allowing for trailing periods in the body. The most helpful copy wins, with
links and recency breaking ties. Use `list` and `get` to see every original. Consolidation
never deletes or rewrites data.
