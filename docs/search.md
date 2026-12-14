# Finding Roblox knowledge

Run a search for the problem in your own words, or use the exact Luau identifier when you know it.

```sh
braindead search --query "save player progress"
braindead search --query "DataStoreService UpdateAsync" --scope global --json
braindead context --query "respawn"
```

The first query can find a note about `UpdateAsync`. A search for `respawn` can surface a fix about `CharacterAdded`. Use `search` for matches and `context` for a session summary. Both collapse exact duplicate notes. Use `list` to see every stored copy.

Context keeps the strongest match first, then makes room for the current game's handoff, a reusable lesson and a project note. It can also include one note linked directly from the top result. Scope and kind filters still apply. Small limits can leave some of these out.

## Reading the results

With a query, each JSON result has a `score` and a short list of `match_reasons`. Scores only rank entries for the current query. An entry with zero points in context provides background for the session.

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

For longer queries, `brief` checks the full note, including its kind, before it limits the list of candidates. It usually requires several matching words. The returned text may still be shortened to fit the budget. A direct file link, a named API or a specific translated concept in the title or tags can be enough on its own. If an expected note is missing, try `search` and read its `match_reasons`. A playtest note in a brief appears under `tests`.

When several problems share a query and the list is full, `brief` can replace a redundant result with a strong match whose title or tags cover at least two additional query terms. It keeps the top result and protects direct file matches. Follow-up hints preserve the complete query or omit it if it would be too long.

## How local associations work

Suppose two project notes mention both *Aether* and *Sunstone* in their titles or tags. A third discusses a Sunstone shrine. Searching for *Aether* can retrieve the shrine because the first two notes establish a connection. Add a distinctive tag to teach the search your team's vocabulary.

Braindead applies scope and kind filters before counting associations. Each scope has separate counts. A candidate needs at least two matching headings, must occur in at least half the matching headings, and must share a query term in at least half its occurrences. Terms present in more than three quarters of that scope are skipped. At most four associated terms per scope can expand a query. Expansions never trigger further expansions.

## Limits

The concept list is curated and the associations come from the available notes. Ambiguous words can produce false positives. A new synonym may need an explicit tag or two examples. This search uses no neural model or network service. It scans the visible memory files on demand and checks linked source fingerprints only for the returned page. Inspect the source before applying a fix marked `changed` or `unavailable`.
