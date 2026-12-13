# Releasing braindead

braindead ships as one executable per platform, packed with its plugin
manifest and agent docs. Releases are built by GitHub Actions and always land
as a **draft**: a maintainer reviews and publishes it by hand.

## Platforms

| Archive                                  | Rust target                 | Built on        |
| ---------------------------------------- | --------------------------- | --------------- |
| `braindead-X.Y.Z-windows-x64.zip`        | `x86_64-pc-windows-msvc`    | `windows-latest` (static CRT) |
| `braindead-X.Y.Z-macos-arm64.tar.gz`     | `aarch64-apple-darwin`      | `macos-latest`  |
| `braindead-X.Y.Z-macos-x64.tar.gz`       | `x86_64-apple-darwin`       | `macos-latest` (cross-compiled, not tested on CI) |
| `braindead-X.Y.Z-linux-x64.tar.gz`       | `x86_64-unknown-linux-musl` | `ubuntu-latest` (static binary) |

Every archive holds at its root:

```
braindead            (braindead.exe on Windows)
renium-plugin.json
AGENTS.md
README.md
```

Each archive has a `<archive>.sha256` file; the release also carries a
combined `SHA256SUMS`. There is no LICENSE file yet; add it to `DOCS` in
`scripts/package.py` once it exists.

## CI

`.github/workflows/ci.yml` runs on pushes to `main` and on pull requests:

- `cargo fmt --all --check`
- `cargo clippy --locked --all-targets --all-features -- -D warnings`
- `cargo test --locked --all-targets` on Linux, Windows and macOS
- `cargo check --locked` on the `rust-version` toolchain (1.90)
- a package smoke test: release build, `scripts/package.py`, archive layout
  and checksum check

## Cutting a release

1. Set the same version in `Cargo.toml` (`package.version`) and
   `renium-plugin.json` (top-level `"version"`), run `cargo build` so
   `Cargo.lock` follows, and merge to `main` with CI green.
2. Check locally: `python scripts/package.py --verify-only --tag vX.Y.Z`
3. Tag and push: `git tag vX.Y.Z && git push origin vX.Y.Z`
4. `.github/workflows/release.yml` then:
   - fails early unless tag, Cargo version and plugin version agree,
   - tests and builds all four targets with `--locked`,
   - packages each with `scripts/package.py`,
   - creates a **draft** release with the archives and `SHA256SUMS`.
5. Review the draft (notes, assets, checksums) on GitHub and publish it.

If the workflow fails after the draft exists, delete the draft release and
re-run the workflow; it refuses to touch an existing release. If the tag itself
was wrong, delete the tag (local and remote) and tag again.

## Packaging locally

`scripts/package.py` needs Python 3.11+ and only the standard library. From the
repository root:

```sh
cargo build --release --locked
python scripts/package.py                 # host binary from target/release -> dist/
python scripts/package.py --target aarch64-apple-darwin   # reads target/<triple>/release
python scripts/package.py --binary path/to/braindead --target x86_64-unknown-linux-musl
python scripts/package.py --verify-only --tag v0.1.0      # only check versions
```

Options: `--out DIR` (default `dist/`, git-ignored), `--root DIR` (repository
root), `--tag vX.Y.Z` (also require the tag to match). The script exits non-zero
when a file is missing or versions disagree. Set `SOURCE_DATE_EPOCH` for
reproducible archive timestamps.
