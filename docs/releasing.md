# Releasing Braindead

GitHub Actions packages one Braindead executable per target and creates a
**draft** release. A maintainer reviews the assets and publishes the draft.

## Platforms

| Archive                                  | Rust target                 | Built on        |
| ---------------------------------------- | --------------------------- | --------------- |
| `braindead-X.Y.Z-windows-x64.zip`        | `x86_64-pc-windows-msvc`    | `windows-latest` (static CRT) |
| `braindead-X.Y.Z-macos-arm64.tar.gz`     | `aarch64-apple-darwin`      | `macos-latest`  |
| `braindead-X.Y.Z-macos-x64.tar.gz`       | `x86_64-apple-darwin`       | `macos-latest` (cross-compiled, not tested on CI) |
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

## Check an in-place upgrade

Use Python 3.11+ and trusted native binaries for all four releases. Pass
each flag an executable or its extracted directory. The script selects
`braindead.exe` on Windows and `braindead` on macOS and Linux.

```sh
python scripts/test-upgrade.py --v03 DIR_03 --v04 DIR_04 --v05 DIR_05 --v06 DIR_06
```

The test uses a temporary Parcel Shop copy and isolated memory homes.
It checks all three scopes, stored bytes, IDs, votes, links, source status,
guide updates, team isolation and private traces. Expect a single cache
rebuild at each schema change (0.4 and 0.6) and reuse on unchanged scans.
Each stage prints `PASS`. The test needs neither Studio nor network access.

## Cutting a release

1. Set the same version in `Cargo.toml` (`package.version`) and
   `renium-plugin.json` (top-level `"version"`), run `cargo build` so
   `Cargo.lock` follows, and merge to `main` with CI green.
2. Verify the versions locally with `python scripts/package.py --verify-only --tag vX.Y.Z`.
3. Run `git tag vX.Y.Z` and `git push origin vX.Y.Z`.
4. The release workflow checks that the tag matches both versions and the
   tagged commit includes both license files. It builds all four targets
   with `--locked`, runs tests on Windows, Linux and Apple Silicon, packages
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
python scripts/package.py --verify-only --tag v0.6.0      # only check versions
```

Use `--out DIR` to change the output directory from `dist/`, `--root DIR`
to select the repository root and `--tag vX.Y.Z` to require a matching tag.
Packaging fails if versions disagree or a required document is missing or
empty. Set `SOURCE_DATE_EPOCH` for reproducible archive timestamps.
