# Search results for Braindead 0.1.0 and 0.2.0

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
