# Tool-only timing on a synthetic Roblox game

*Historical results · Braindead v0.9.0 · Synthetic game data*

Ripgrep found the required file and rule faster in **all 192 paired
positive lookups**. Its median was 27.01 ms. The median for a fresh
Braindead 0.9.0 `brief` process was 238.82 ms, or 8.84 times as long.
Both returned the right rule first every time.

| Positive lookups | ripgrep 16.0.0 | Braindead 0.9.0 |
|---|---:|---:|
| Correct path and rule first | 192/192 | 192/192 |
| Median elapsed (ms) | 27.01 | 238.82 |
| 95th percentile (ms) | 51.51 | 542.66 |
| Total elapsed (s) | 5.784 | 51.746 |
| Total time per success (ms) | 30.12 | 269.51 |
| Recall | 100% | 100% |
| Precision across returned note rows | 100% | 50% |
| Mean unique candidate paths | 1.00 | 2.25 |
| Output bytes in total | 14,344 | 97,520 |

Across all positive calls, ripgrep returned 192 notes and Braindead
returned 384. The extra rows were not the requested rules. The two
tools each returned no matches on all 32 negative probes. Negative
medians were 27.39 ms and 216.54 ms respectively. All 448 measured
processes completed without unexpected errors.

| Single setup measurement (ms) | ripgrep | Braindead |
|---|---:|---:|
| Initialize the project | — | 34.86 |
| Store 192 linked notes | 1.24 | 21,914.15 |
| First search before timed rounds | 48.38 | 300.90 |

Generating the shared modules and rule data took 183.96 ms. Storage
uses one TSV write versus 192 individual `save` processes. This measures
that particular loading method. No attempt was made to clear operating
system caches before setup, so the first lookup is a fresh-project
measurement only.

## Interpretation

One prepared file with an explicit rule and path on every line is a
particularly good fit for a literal search. A brief also supplies
structured metadata and can supply extra file context. No credit was
given for supplementary information. Timing cannot establish how long
an agent would take to verify code, resolve ambiguity, use relationships
or implement a fix. No tokens or AI time were measured here. These
are repeated queries on one synthetic game on a shared Windows host.
The eight positive round medians ranged from 23.45–30.43 ms for ripgrep
and 209.69–362.27 ms for Braindead.

## Method

The fixture creates 192 Luau modules across 16 districts and 12 game
systems. Every module has one rule. It writes the same relative path,
title and rule into one tab-separated text file and one project-scoped
Braindead record. A temporary game and home are removed at the end.
The task is to recover the correct path and its full rule from one query.

The 24 positive queries include eight feature identifiers, eight
district and feature pairs and eight rule terms paired with a district.
Four unrelated queries test empty responses. Both arms use the same
inputs. Neither receives the expected path. The local arm searches
only the prepared text file. It already contains all the needed facts.
It uses one case-insensitive ripgrep invocation per query with either a
fixed identifier or a regular expression joining two literal terms in
either order. The other arm uses one `braindead --json brief --query`
with its default budget and warm disk index. Both use a separate first
lookup for an unscored district and feature pair.

Timing starts immediately before subprocess launch and ends after the
process exits and both pipes have been collected. It includes process
startup. Parsing, scoring, setup and first lookups are outside the timed
rounds. There is no model, network request, shell or follow-up search.
The script shuffles query order deterministically every two rounds and
swaps the first tool for every query on the paired round. Each tool ran
first four times for each query. All attempts count, including errors.
The operating system file cache was left intact.

A positive succeeds if a single returned note contains the exact path
and rule. Recall measures that success rate. Precision divides correct
pairs by all returned note rows. Unique candidate paths also include
any extra file entries in the brief response. A negative requires no
notes and no candidate files. Ripgrep exit 1 with empty output and no
error is a normal no-match. The 95th percentile uses nearest rank.
