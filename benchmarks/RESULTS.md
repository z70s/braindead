# Search results

## Precision build versus 96a9e88

On the independent bilingual set, `brief` surfaced one stray note across
eight unrelated queries, down from five. It found the expected note in 23 of
24 positive cases on both builds. One German question still missed.
The broader `search` returned a correct first result for every positive
question but surfaced 20 stray notes across six negative probes.

| Set and command | Previous top 1 | Updated top 1 | Previous negatives with hits | Updated negatives with hits |
| --- | ---: | ---: | ---: | ---: |
| Blind-2 · `search` | 24/24 | 24/24 | 6/8 | 6/8 |
| Blind-2 · `brief` | 22/24 | 22/24 | 3/8 | 1/8 |
| Transfer-1 · `search` | 19/20 | 19/20 | 4/6 | 4/6 |
| Transfer-1 · `brief` | 18/20 | 19/20 | 0/6 | 0/6 |
| Published holdout · `search` | 16/24 | 16/24 | 0/6 | 0/6 |
| Development · `search` | 23/24 | 23/24 | 1/6 | 1/6 |

Both builds found all 20 expected notes on transfer-1. The first-position
gain for `brief` came from the German questions. On the older published
holdout, only four of eight German queries ranked the expected note
first. These small sets vary in difficulty. [Run each set](README.md)
with the Windows debug builds identified as `96a9e88 brief` and
`source brief` in the [measurement record](context/results-accounted.json).
The initial comparison with `5741979` used blind-2 before we saw its
results. This follow-up uses the same questions as a regression test.

## Unreleased retrieval build

Compared with `d95af83`, the updated search ranked the expected note
first on four of eight German queries in the published holdout, up from
one. English paraphrases stayed at four of eight and exact API queries
at eight of eight. Both builds passed all six negative controls there.

| Set and command | Previous top 1 | Updated top 1 | Previous negatives with hits | Updated negatives with hits |
| --- | ---: | ---: | ---: | ---: |
| Development · `search` | 23/24 | 23/24 | 1/6 | 1/6 |
| Published holdout · `search` | 13/24 | 16/24 | 0/6 | 0/6 |
| Transfer · `search` | 18/20 | 19/20 | 4/6 | 4/6 |
| Transfer · `brief` | 17/20 | 18/20 | 4/6 | 0/6 |

Both commands surfaced the expected note on all 20 positive transfer
queries in both builds, counting playtest notes under `tests`. On the
six negative transfer probes, `search` still surfaced seven stray notes.
Use `brief` for focused context and `search` for a wider set of candidates.

The transfer set was written independently, then used to check and
refine the filter. All three sets are small regression checks. The
[runner instructions](README.md) cover the project-scoped search and
the default-limit transfer check. Both Windows x64 debug builds report
0.6.0. Their executable hashes are recorded in the candidate fields of
the [previous](context/results-agent-only.json) and
[updated](context/results-retrieval.json) context reports.

## Braindead 0.1.0 and 0.2.0

On the **blind holdout**, 0.2.0 placed the expected note first for **13 of
24** queries, up from 12. It placed the expected note in the first three
results for **16 of 24**, up from 13. Both versions found an acceptable
note somewhere in the first ten for 17 of 24 queries. The largest change
was on the six negative controls. The candidate returned no results for
all six, while the baseline returned something for every control.

## Blind holdout

An independent author created 24 English Roblox notes and 30 queries without
reviewing the development questions or search implementation. The results
below are from the first evaluation of this frozen set.

| Positive queries | 0.1.0 top 1 | 0.2.0 top 1 | 0.1.0 top 3 | 0.2.0 top 3 | 0.1.0 MRR | 0.2.0 MRR |
|---|---:|---:|---:|---:|---:|---:|
| Exact API | 8/8 | 8/8 | 8/8 | 8/8 | 1.0000 | 1.0000 |
| English paraphrase | 4/8 | 4/8 | 4/8 | 6/8 | 0.5813 | 0.6250 |
| Natural German | 0/8 | 1/8 | 1/8 | 2/8 | 0.0625 | 0.1979 |
| **All positive queries** | **12/24** | **13/24** | **13/24** | **16/24** | **0.5479** | **0.6076** |

Two queries gained a correct first result. One previously correct answer
fell to second place. Seven of the eight German queries still missed at
rank one, and five returned no notes at all. The absence of false positives
on this small set comes alongside missed relevant notes.

## Development set

These 22 notes and 30 queries were available during development. Their
larger gains are useful for regression checks. The independent set above
gives a better indication of how well the changes carried over.

| Positive queries | 0.1.0 top 1 | 0.2.0 top 1 | 0.1.0 top 3 | 0.2.0 top 3 | 0.1.0 MRR | 0.2.0 MRR |
|---|---:|---:|---:|---:|---:|---:|
| Exact API | 8/8 | 8/8 | 8/8 | 8/8 | 1.0000 | 1.0000 |
| English paraphrase | 4/8 | 7/8 | 5/8 | 8/8 | 0.5729 | 0.9167 |
| Natural German | 5/8 | 8/8 | 7/8 | 8/8 | 0.7083 | 1.0000 |
| **All positive queries** | **17/24** | **23/24** | **20/24** | **24/24** | **0.7604** | **0.9722** |

## Negative controls

A false positive means the search returned at least one note for a query
with no acceptable match. Lower counts are better.

| Dataset | 0.1.0 false positives | 0.2.0 false positives |
|---|---:|---:|
| Blind holdout | 6/6 | 0/6 |
| Development | 4/6 | 1/6 |

## Reproduce the comparison

The [benchmark guide](README.md) includes commands for both datasets and
metric definitions. Each run used project-scoped CLI search with a cutoff
of ten. The baseline was the extracted [Windows x64 release of
0.1.0](https://github.com/z70s/braindead/releases/tag/v0.1.0). The candidate
was a local 0.2.0 pre-release build with Rust 1.100.1, a static Windows CRT
and the locked dependency graph. To build it in PowerShell, run

```powershell
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
cargo build --release --locked --target x86_64-pc-windows-msvc
```

The runner used Python 3.13.17 on Windows 11 x64. Both runs completed
without CLI warnings. The hashes identify the exact inputs used. A fresh
build can have different executable bytes.

| Input | SHA-256 |
|---|---|
| Baseline executable | `81c2115794295fce6b827c7c904a3726a56e2a776856696f63c9962bda0f3fa4` |
| Local pre-release executable | `c861186bd06a54212e895d7e15457abadcb420dc9610f5b5b64e224b8fe5fee4` |
| Blind holdout, holdout-1 | `23ebcfa715251a9c82fd82a577169dc1d96c48ab561c87c363180d8396171e69` |
| Development, version 1 | `60e470af2f595ee32aab3814a6edb7efe141b70ef1e600dfadf48d84f296e6d6` |

Both sets are small and synthetic. One additional correct first result
changes a category by 12.5 percentage points. These measurements cover
retrieval on the included examples only. They cannot establish how often
an agent will solve a new Roblox task or how long that task will take.
