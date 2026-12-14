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

Each archive contains six files at its root and the banner referenced by the README.

```
braindead            (braindead.exe on Windows)
renium-plugin.json
AGENTS.md
README.md
LICENSE
THIRD_PARTY_NOTICES.txt
assets/astra/banner.svg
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

- `cargo fmt --all --check`
- `cargo clippy --locked --all-targets --all-features -- -D warnings`
- `cargo test --locked --all-targets` on Linux, Windows and macOS
- `cargo check --locked` on the `rust-version` toolchain (1.90)
- `python scripts/notices.py --check` before the Linux package build
- A Linux package smoke test checks the archive layout, the exact contents
  of both license files and the README banner, and the archive checksum.

For a rehearsal, run **Release** manually on the candidate branch with
`candidate_tag` set to the expected version, including the `v` prefix.
Download the four workflow artifacts and verify their checksums. A manual
run tests and builds all four targets and skips the draft job. It
creates no tag or release.

## Check an in-place upgrade

Use Python 3.11+ and trusted native binaries for the published releases
0.3.0 through 0.7.0. Pass each flag an executable or its extracted
directory, for example `dist/github-v0.7.0/Braindead`. The script selects
`braindead.exe` on Windows and `braindead` on macOS and Linux.

```sh
python scripts/test-upgrade.py --v03 DIR_03 --v04 DIR_04 --v05 DIR_05 --v06 DIR_06
python scripts/test-upgrade.py --v03 DIR_03 --v04 DIR_04 --v05 DIR_05 --v06 DIR_06 --v07 DIR_07
```

Before tagging 0.8.0, add the candidate binary with the optional `--v08`
flag after `--v07` (`--v08` requires `--v07` so 0.8.0 upgrades from a real
0.7.0 game). Its `--version` output must read `braindead 0.8.0`.

```sh
python scripts/test-upgrade.py --v03 DIR_03 --v04 DIR_04 --v05 DIR_05 --v06 DIR_06 --v07 DIR_07 --v08 DIR_08
```

The test uses a temporary Parcel Shop copy and isolated memory homes.
It checks all three scopes, stored bytes, IDs, votes, links, source status,
guide migrations (including 0.7.0 to 0.8.0 while preserving custom edits),
team and cross-game isolation and private traces from 0.5 on.
Expect a single cache rebuild at each schema change (0.4, 0.6 and 0.7 with
schema 4) and warm reuse without rewriting the cache when the schema stays
unchanged (0.5 and 0.8, reusing the 0.7.0 schema 4 cache). A warm start in a
new process must also reuse every file without rewriting the cache. Each stage
prints `PASS`. The test needs neither Studio nor network access.

## Cutting a release

1. Set the same version in `Cargo.toml` (`package.version`) and
   `renium-plugin.json` (top-level `"version"`), run `cargo build` so
   `Cargo.lock` follows, regenerate notices with `python scripts/notices.py`
   and merge to `main` with CI green.
2. Verify the versions, plugin paths and archive documents locally with
   `python scripts/package.py --verify-only --tag vX.Y.Z`.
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
python scripts/package.py --verify-only --tag v0.8.0      # check package inputs
```

Use `--out DIR` to change the output directory from `dist/`, `--root DIR`
to select the repository root and `--tag vX.Y.Z` to require a matching tag.
Packaging fails if versions disagree or a required document is missing or
empty. Set `SOURCE_DATE_EPOCH` for reproducible archive timestamps.
