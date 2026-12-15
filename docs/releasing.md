# Releasing Braindead

GitHub Actions packages one Braindead executable per target and creates a
**draft** release. A maintainer reviews the assets and publishes the draft.

## Platforms

| Archive                                  | Rust target                 | Built on        |
| ---------------------------------------- | --------------------------- | --------------- |
| `braindead-X.Y.Z-windows-x64.zip`        | `x86_64-pc-windows-msvc`    | `windows-latest` (static CRT) |
| `braindead-X.Y.Z-macos-arm64.tar.gz`     | `aarch64-apple-darwin`      | `macos-latest`  |
| `braindead-X.Y.Z-macos-x64.tar.gz`       | `x86_64-apple-darwin`       | `macos-15-intel` |
| `braindead-X.Y.Z-linux-x64.tar.gz`       | `x86_64-unknown-linux-musl` | `ubuntu-latest` (static binary) |

Each archive contains the executable and five core files at its root,
plus every local file the README references.

```
braindead            (braindead.exe on Windows)
renium-plugin.json
AGENTS.md
README.md
LICENSE
THIRD_PARTY_NOTICES.txt
assets/**/*.svg      (local SVGs referenced by README.md)
docs/evidence/**/*.md  or  evidence/**/*.md  (only when referenced locally)
```

The archive file list is not fixed. `scripts/package.py` starts at
`README.md` and follows its relative Markdown links, reference
definitions and HTML `src`, `srcset` and `href` attributes, then the
references inside each collected SVG or evidence document. Absolute URLs
remain online links. Only the core files, SVGs under
`assets/` and Markdown under `docs/evidence/` or `evidence/` may be
included. Any other local target, a missing file or a path that collides
on a case-insensitive file system fails packaging.
`assets/astra/banner.svg` must be among the references.

The 1.0.0 README includes the archive robot artwork, light and dark
section headings, mobile examples and navigation tabs under
`assets/astra/`. The reports in `docs/evidence/` cover the large-game
study, interruptions, supplemental attempts, smaller repairs and direct
search. Check that the local reports and artwork open in the extracted
archive. After editing the README, artwork or reports, list the resulting
files from the repository root with

```sh
python -B -c "import sys; sys.path.insert(0, 'scripts'); import package, pathlib; print(*package.collect_package_files(pathlib.Path('.')), sep='\n')"
```

The packager includes the Apache License 2.0 and third-party notices from
the repository root. Review the notices whenever dependencies change.
Each local archive has a `<archive>.sha256` file. The draft release includes
one combined `SHA256SUMS` for the four binary archives.

## Dependency notices

After changing dependencies or the package version, regenerate the notices
from the updated lockfile with Python 3.11+ and Cargo. From the repository
root, run

```sh
python scripts/notices.py
python scripts/notices.py --check
```

Review the changes to `THIRD_PARTY_NOTICES.txt` and commit them alongside
`Cargo.lock`. The check compares the generated notices with the file on disk
without rewriting it.

## CI

`.github/workflows/ci.yml` runs on pushes to `main`, pull requests and
manual dispatches. It checks the following items.

- `cargo fmt --all --check` on Linux and Windows
- `cargo clippy --locked --all-targets --all-features -- -D warnings`
  on Linux and Windows
- `cargo test --locked --all-targets` on Linux, Windows and macOS
- `cargo check --locked --all-targets` on the `rust-version` toolchain (1.90)
- `python scripts/notices.py --check` before the Linux package build
- Python tests for the benchmark tools and packaging scripts
- A Linux package smoke test runs `scripts/verify-install.py`. It checks
  that the archive holds exactly the files `collect_package_files` derives
  from the checkout, that each packaged file matches the checkout byte for
  byte, that the extracted README references stay self-contained, and the
  archive checksum.

For a rehearsal, run **Release** manually on the candidate branch with
`candidate_tag` set to the expected version, including the `v` prefix.
Download the four workflow artifacts and verify their checksums. A manual
run tests and builds all four targets and skips the draft job. Each
runner uses `scripts/verify-install.py` to check the checksum, validate
the packaged files and exercise the extracted binary on its native
platform. A rehearsal creates no tag or release.

## Check an in-place upgrade

The upgrade path runs one synthetic game through every published release
and then the candidate: 0.3.0, 0.4.0, 0.5.0, 0.6.0, 0.7.0, 0.8.0, 0.9.0
and 1.0.0. Use Python 3.11+ and trusted native binaries. Pass each flag an
executable or its extracted directory, for example
`dist/github-v0.8.0/Braindead`. The script selects `braindead.exe` on
Windows and `braindead` on macOS and Linux.

### Obtain the published binaries

Take each published release from its GitHub archive, never from a local
development build. Verify the archive against the release `SHA256SUMS`
before extracting it, extract it into a new empty directory and check
that `braindead --version` prints the expected release. For example, on
Windows with the published 0.9.0 archive:

```sh
sha256sum -c --ignore-missing SHA256SUMS      # braindead-0.9.0-windows-x64.zip: OK
mkdir DIR_09 && cd DIR_09 && unzip ../braindead-0.9.0-windows-x64.zip
./braindead.exe --version                     # braindead 0.9.0
```

Keep downloaded archives and their extracted files apart from the
repository scripts and from real game roots and vaults.

### Run the chain

`--v03` through `--v06` are required. Each later flag needs the one
before it, so every release upgrades a game the previous real release
wrote: `--v07`, then `--v08`, then `--v09` (published 0.9.0) and finally
`--v10` for the 1.0.0 candidate.

```sh
python scripts/test-upgrade.py --v03 DIR_03 --v04 DIR_04 --v05 DIR_05 --v06 DIR_06
python scripts/test-upgrade.py --v03 DIR_03 --v04 DIR_04 --v05 DIR_05 --v06 DIR_06 --v07 DIR_07 --v08 DIR_08 --v09 DIR_09
python scripts/test-upgrade.py --v03 DIR_03 --v04 DIR_04 --v05 DIR_05 --v06 DIR_06 --v07 DIR_07 --v08 DIR_08 --v09 DIR_09 --v10 DIR_10
```

0.9.0 is published with index schema 4. The optional compatibility
flag `--v09-schema 4` requires `--v09` and accepts only that value.
The candidate's `--version` output must read `braindead 1.0.0`.
The 1.0.0 source declares schema 5. Its expected index schema defaults
to the `SCHEMA` constant in
`src/intel/index.rs` of the checkout you run the script from, so run it
from the candidate commit. Pass `--v10-schema N` to state it explicitly,
for example when checking a binary built from another commit.

### What the chain checks

The test uses a temporary Parcel Shop copy and isolated memory homes.
It checks all three scopes, stored bytes, IDs, votes, links, source status,
guide migrations (preserving custom edits), team and cross-game isolation
and private traces from 0.5 on. Each release must read the guides,
memories, cache and trace the previous release left behind without
rewriting them. The managed guide block must match a fresh guide of the
same release. The script allows it to stay identical to the previous
release for 0.9.0 and 1.0.0. The 1.0.0 block differs from the 0.8/0.9
block, so `init --agents` replaces an unmodified 0.9.0 block. Expect a
single cache rebuild at each schema change (0.4, 0.6 and 0.7 with schema
4) and warm reuse without rewriting the cache when the schema stays
unchanged (0.5, 0.8 and 0.9). For 1.0.0 the script expects a rebuild if
its schema differs from 4 and warm reuse otherwise, so the schema 5
candidate rebuilds `luau-v1.cache` once.
A warm start in a new process must also reuse every file without
rewriting the cache.

From 0.9.0 on, a separate synthetic library game shares the same local
home. 0.9.0 writes the records and every later release must keep them.

- **Originals.** A project-scoped PNG with two versions (version 1
  active), a private PNG and an Obsidian attachment. Their project and
  vault files are removed before restoring. Each restore must reproduce
  the original bytes, and the stored originals and records must stay
  byte-identical while a release only reads them.
- **Styles.** A project style with rules and a `disabled` variant
  resolves automatically for inventory buttons, and a private panel
  style resolves only in its own game. Recorded fields, the variant and
  the asset reference must survive.
- **Obsidian.** A two-note folder with one attachment from a synthetic
  vault is imported privately. A repeat import must report all three
  items as unchanged with the same IDs. The candidate must also apply an
  edited source note in place under the same ID.
- **Private separation.** The project asset and style are granted to the
  Parcel Shop only. The private asset, private style, attachment and
  imported notes stay invisible to the Parcel Shop, another game and a
  teammate copy with its own home. Imported notes never appear in the
  game's Git-shared data.

Each stage prints `PASS` with the schema, whether the cache was rebuilt
or reused and, from 0.9.0, whether the library was seeded or kept. The
test needs neither Studio nor network access and never touches real
games or vaults. The argument handling and fixtures have offline unit
tests in `scripts/test_upgrade_chain.py`, which CI runs with the other
script tests.

## Cutting a release

1. Set the same version in `Cargo.toml` (`package.version`) and
   `renium-plugin.json` (top-level `"version"`), run `cargo build` so
   `Cargo.lock` follows, regenerate notices with `python scripts/notices.py`
   and merge to `main` with CI green.
2. Verify the versions, plugin paths and archive documents locally with
   `python scripts/package.py --verify-only --tag vX.Y.Z`. Run the
   upgrade chain above with the candidate binary as the last stage.
3. Run `git tag vX.Y.Z` and `git push origin vX.Y.Z`.
4. The release workflow checks that the tagged commit is on `main`, the tag
   matches both versions and the notices are current. It builds all four targets
   with `--locked`, tests Windows, Linux and both Mac architectures, packages
   each target, and creates the draft. The draft uses `docs/releases/X.Y.Z.md`
   when available. Otherwise GitHub generates the release notes.
5. Review the draft (notes, assets, checksums) on GitHub and publish it.

If a draft already exists, the workflow stops before creating another one.
Inspect the existing draft and any failed steps before retrying.

## Packaging locally

`scripts/package.py` needs Python 3.11+ and only the standard library. Run
these commands from the repository root.

```sh
cargo build --release --locked
python scripts/package.py                 # host binary from target/release -> dist/
python scripts/package.py --target aarch64-apple-darwin   # reads target/<triple>/release
python scripts/package.py --binary path/to/braindead --target x86_64-unknown-linux-musl
python scripts/package.py --verify-only --tag v1.0.0      # check package inputs
```

Use `--out DIR` to change the output directory from `dist/`, `--root DIR`
to select the repository root and `--tag vX.Y.Z` to require a matching tag.
Packaging fails if versions disagree or a required document is missing or
empty. Set `SOURCE_DATE_EPOCH` for reproducible archive timestamps.
