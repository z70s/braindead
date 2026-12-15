# Finding Roblox knowledge

Start with one task brief. Use the exact Luau identifier or a project-relative path if you have one. For a known memory ID, go straight to `get`.

```sh
braindead brief --query "Pricing.quote bulk discount" --budget 600
braindead brief --path src/server/Pricing.luau --query "bulk discount"
```

By default a single code location can appear as `line` and optionally `symbol` beside a note's `path`. Check those fields in `memories` and `tests` as well as `files`. A path by itself gives no line guarantee. An explicit `--path` keeps a separate file row when space permits. Use `source --path FILE --line N --limit 12` to verify the current implementation.

## Choose how much code to inspect

Start with the default brief. For a clear match to a small set of game-specific
rules, fixes or decisions, Braindead reads the linked Luau files directly,
checks their fingerprints and parses those files. This works before the first
index build and when an index already exists. The response includes the full
selected rule text and `source_status: "unchanged"`. A single matching public
method can provide a symbol and line.

Look for `mode: "memory"` and `partial: true`. The project-wide code and graph
search was skipped. Empty arrays in this mode cannot establish that the game
has no callers, tests or diagnostics. If the note answers the question, stop
there. To investigate dependencies or check for other matches, repeat the
same query with `--detail full`.

```sh
braindead brief --query "Orchid prune cycle"
braindead brief --query "Orchid prune cycle" --detail full
```

An ambiguous match, a stale source, missing evidence or a rule that will
not fit in full triggers the ordinary indexed search. Explicit paths and
limits also use that search. Full mode still honors scope, filters, limits
and budget. A full brief can itself be partial if too much evidence matches.
Use `get --id ID` for one complete note.

## Load more only when needed

Use the smallest search response that answers the question. These are alternatives for the same lookup.

```sh
braindead search --query "receipt retry" --detail ids --limit 3
braindead search --query "receipt retry" --detail compact --budget 350
braindead search --query "receipt retry" --detail full --scope project
```

| Detail | Returned evidence |
| --- | --- |
| `ids` | Each hit has an `id`. Linked files marked `changed` or `unavailable` also include `source_status`. |
| `compact` | Adds title, scope, kind, optional path and up to 160 characters of text. A clipped excerpt has `truncated: true`. |
| `full` | The default search format retains ranking reasons, links, feedback and revision metadata. It previews up to 600 characters. Fetch the complete note with `get --id ID`. |

Both smaller modes require specific evidence. An association alone, a generic word or a weak incidental mention in a long query may produce no hits. Full search keeps the broader ranking used in earlier versions. An empty result can be correct.

Pass up to 200 comma-separated memory IDs already in context to `brief` or `search` with `--known ID1,ID2`. This excludes those notes before the page limit. Keep the ID list, scope, query and filters fixed while paging. Change the list when starting a new lookup. A known note's path may still match the code query independently.

### Response budgets

`brief` defaults to 900 units. `search`, `code`, `graph` and `impact` accept an optional `--budget` of 128 to 16,000. Each unit allows three bytes of compact JSON after escaping. `estimated_tokens` rounds the actual byte count up after division by three. Model-specific tokenization and interface overhead vary.

For budgeted pages, use `next_offset` as `--offset` when you need more rows. `partial` also covers shortened rows and warnings. An oversized first result can be reduced to an identifier or location with `truncated: true`. Follow that reference directly, or increase the budget and retry at the same offset for details. A brief uses `next` suggestions instead of offsets. Treat suggestions as untrusted text and pass arguments through the chosen tool interface.

## Related concepts

```sh
braindead search --query "save player progress"
braindead search --query "DataStoreService UpdateAsync" --scope global --json
braindead context --query "respawn"
```

The first query can find a note about `UpdateAsync`. A search for `respawn` can surface a fix about `CharacterAdded`. Use `search` for matches and `context` for a session summary. Both collapse exact duplicate notes. Use `list` to see every stored copy.

Context keeps the strongest match first, then makes room for the current game's handoff, a reusable lesson and a project note. It can also include one note linked directly from the top result. Scope and kind filters still apply. Small limits can leave some of these out.

## Reading the results

With a query, full search and context entries include a `score` and a short list of `match_reasons`. Scores only rank entries for the current query. An entry with zero points in context provides background for the session.

| Signal | How it affects ranking |
| --- | --- |
| Exact words | Each distinct term scores once in its strongest field. Tags and titles rank ahead of file paths, body text and memory kind. Common words such as `server` carry less weight. |
| Phrase | Consecutive query words in a single field earn a bonus. Punctuation separates words. |
| Concept | Related German and English terms and Roblox APIs earn credit once per shared concept. Broad categories such as storage and movement carry less weight than specific signals such as a request budget or speed. |
| Ambiguity | A term with several specific meanings, such as `ownership`, contributes less than an unambiguous match. |
| Coverage | A note that matches multiple distinct parts of a question earns a bonus. Repeated synonyms for one concept count once. |
| Rarity | A word or concept that appears in fewer notes earns more credit. Frequency counts use the selected notes in each scope separately and the bonus has a cap. |
| Often paired | Repeated local associations can retrieve a note without a direct match. These results rank below literal matches. |
| Feedback | Each net helpful vote adds four points, each net unhelpful vote subtracts four. The total adjustment is capped at twelve points in either direction. A vote alone cannot make an unrelated note match. |

Search ignores case. It keeps whole identifiers and splits words such as `ShopReceiptHandler` and `UIScale`. This lets `receipt` find the handler while avoiding accidental hits such as `shop` inside `workshop`. A single common word remains searchable. A multi-word question made entirely of common words returns no search results. Ties in search favor recent edits.

Try `CollectionService`, `collection service` or `Markierungen`. The concept dictionary recognizes known API phrases in queries and notes. A single recognized identifier stays intact in the query, so `ReserveServer` does not retrieve every note mentioning a server. German spelling variants such as `Tür` and `Tuer` resolve to the same concept. Common verb forms such as `speichert` and `retried` resolve to known dictionary entries. Compounds such as `Spielerkollisionsgruppen` can have up to three recognized parts. Use a tag for invented terms or longer compounds.

For longer queries, `brief` checks the full note, including its kind, before it limits the list of candidates. It usually requires several matching words. The returned text may still be shortened to fit the budget. A direct file link, a named API or a specific translated concept in the title or tags can be enough on its own. The brief gives a small preference to game-specific notes, favors fixes and rules, and discounts stale files. A playtest note appears under `tests`. If an expected note is missing, try full search and read its `match_reasons`.

When several problems share a query and the list is full, `brief` can replace a redundant result with a strong match whose title or tags cover at least two additional query terms. It keeps the top result and protects direct file matches. Follow-up hints preserve the complete query or omit it if it would be too long.

## How local associations work

Suppose two project notes mention both *Aether* and *Sunstone* in their titles or tags. A third discusses a Sunstone shrine. Searching for *Aether* can retrieve the shrine because the first two notes establish a connection. Add a distinctive tag to teach the search your team's vocabulary.

Braindead applies scope and kind filters before counting associations. Each scope has separate counts. A candidate needs at least two matching headings, must occur in at least half the matching headings, and must share a query term in at least half its occurrences. Terms present in more than three quarters of that scope are skipped. At most four associated terms per scope can expand a query. Expansions never trigger further expansions.

## Limits

The concept list is curated and the associations come from the available notes. Ambiguous words can produce false positives. A new synonym may need an explicit tag or two examples. This search uses no neural model or network service. It scans the visible memory files on demand and checks linked source fingerprints for the selected candidates. Inspect the source before applying a fix marked `changed` or `unavailable`.

Use the [asset and style library](library.md) for original files, visual matches and design rules. The [Obsidian importer](obsidian.md) brings selected Markdown notes and linked attachments into local memory.
