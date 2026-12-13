# Changelog

## 0.1.0

First release.

### Added

- Memories with seven kinds (`decision`, `fix`, `playtest`, `handoff`, `task`,
  `rule`, `knowledge`), tags and an optional linked project file.
- Three scopes: `project` (JSON files in `.braindead/entries/`, shared through
  Git), `private` (local, per canonical project path) and `global` (local,
  across all games). All three are read by default.
- Automatic scope on save: `knowledge`, `rule` and `fix` without `--path` go to
  `global`; other kinds and any linked memory go to `project`. `--scope`
  overrides.
- Linked-file fingerprints with `unchanged`, `changed`, `unavailable` and
  `unlinked` status, and `doctor` to list memories that need review.
- Commands `init`, `context`, `search`, `get`, `save`, `update`, `list`,
  `doctor` and `delete`, with `--json` output.
- `init --agents` appends a marked usage block to `AGENTS.md` and `CLAUDE.md`.
- Renium plugin (protocol 1) exposing every command except `delete`.
- MCP stdio server with `context`, `search`, `get`, `save` and `update`.
- `BRAINDEAD_HOME` to relocate local storage.
- Release archives for Windows x64, macOS arm64, macOS x64 and Linux x64, with
  SHA-256 checksums.
- Apache-2.0 license for Braindead and dependency notices in
  `THIRD_PARTY_NOTICES.txt` in each release archive.
