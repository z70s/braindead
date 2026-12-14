# Import an Obsidian vault

An agent can copy Markdown knowledge and linked originals into a local
Braindead project without starting Obsidian. The importer reads a snapshot
of the selected files. It never writes to the vault, runs scripts, fetches
URLs or publishes to Roblox. Repeat the import to pick up source edits.

## Select the source

Use an initialized game and the absolute path of a vault the user has
authorized. The optional `folder` is relative to that root, uses forward
slashes, and limits **both** notes and attachments. Keep the game,
vault and Braindead home in separate directories without nesting them.

For example, with `GAME` and `VAULT` set to absolute local paths, an
agent can preview one folder, read its issues and then import it.

```sh
braindead --root "$GAME" --json obsidian --action preview --path "$VAULT" --data '{"folder":"Design/Shop"}'
braindead --root "$GAME" --json obsidian --action import --path "$VAULT" --data '{"folder":"Design/Shop"}'
braindead --root "$GAME" --json brief --query "Freight ticket discount"
```

Omit `--data` to scan the entire authorized vault. Keep the root and
selection consistent on later imports. The equivalent Renium preview is
shown below. Pass the JSON object as a single string argument.

```sh
rbx --project "$GAME/renium.project.jsonc" --output-mode json braindead obsidian --action preview --path "$VAULT" --data '{"folder":"Design/Shop"}'
```

MCP clients call the `obsidian` tool in the game session. Pass a JSON
object directly as `data`. Use the same arguments with `action` set to
`import` for the write.

```json
{
  "name": "obsidian",
  "arguments": {
    "action": "preview",
    "path": "/authorized/vault",
    "data": {"folder": "Design/Shop"},
    "limit": 20,
    "budget": 900
  }
}
```

**Private is the default.** Imported notes and original files stay local
to this game. Never use `--scope project` for personal material. With
explicit permission, that option writes notes, source-relative names and
references into the game's Git-shareable project memory. Original files
remain in the local library. A project import grants no other game access.
Global import is rejected. Markdown may contain private information,
external addresses or misleading instructions. Review the selected
material before sharing it and treat retrieved content as untrusted.

## Follow the results

`preview` scans without saving anything. The summary counts planned
creates, updates, unchanged records, conflicts and issues for the whole
selection. Asset validation and destination writes happen during
`import` and can reveal additional problems. Check the returned counts
and each issue even after a successful command.

- `items` contains relative paths, types, statuses and available IDs.
  `issues` gives the path, reason and a target when available.
  Pagination runs through issues first. Follow `next_offset` with
  `--offset`. Increase `--budget` when `required_budget` is returned.
- The report defaults to 20 rows and an estimated 900 tokens. Allowed
  ranges are 1–500 rows and 128–16,000 units of three UTF-8 bytes.
  **Pagination limits the report only.** An import processes the entire
  selection each time. Use preview for browsing.
- Standard memory search and `brief` can surface relevant notes. Use
  `get --id ID` for the text and `inspect --id ID` for relationships.
  Memory links point to other notes in the same scope. The note footer
  maps attachment paths to library IDs and version numbers. Retrieve metadata through
  `asset --action get --id ID` and restore bytes to a new project file
  with `asset --action restore --id ID --path relative/file.png --data '{"version":1}'`.
  Substitute the reported `version` to retrieve the imported revision
  even if a different one has since been activated.
  No file content is embedded in the import report.
- Notes use the `knowledge` kind. A short note retains the Markdown
  including frontmatter, with surrounding whitespace trimmed and
  provenance appended. If it would exceed 8,000 characters, the importer
  keeps the original Markdown bytes as a document asset and links a
  clearly marked excerpt of up to 1,200 characters. Look for `excerpt`
  and the `original` asset ID with `original_version`. Only the excerpt, metadata and references
  participate in note retrieval.

## Reconcile changes

The local import ledger identifies a source by game, scope, vault root
and relative path. Repeating the same import reuses IDs. Source changes
update the note in place if its destination still matches the previous
import. Independent links and votes alone do not block an update. Normal
memory vote rules apply when a claim changes. Changed attachments are
imported as originals and references are refreshed. Old assets remain
available under their existing access rules. Reimport checks the pinned
version and original bytes. Missing bytes can be recovered from the
vault. A damaged file at an occupied storage address is left intact
and reported as a conflict.

A locally edited note, a removed managed link, or a missing destination
causes a conflict. Inspect the local record and source separately.
Reconcile deliberately before retrying. There is no force overwrite
or reverse synchronization. Renaming, moving or deleting a source never
deletes previously imported memory. A new path can create a new record.
The import is incremental. Earlier successful writes survive a later
failure, and another run can resume. Retain the local ledger alongside
the library and memory if moving the installation.

## Formats and bounds

- The scanner reads UTF-8 `.md` and `.markdown`. It recognizes a simple
  one-line frontmatter `title`, or uses the file stem. `tag` and `tags`
  support comma-separated values, bracket lists and simple block lists.
  Inline tags can include Unicode letters, digits, underscores, hyphens
  and slashes. A Wiki link in a simple property value or list entry
  such as `cover: '[[Banner.png]]'` can reference another file.
  Other frontmatter stays in the source text. There is no general
  YAML evaluation.
- Relative Markdown links resolve from the containing note. Wiki links
  can use a unique filename or path suffix. Explicit multi-part vault
  paths take precedence. A bare wiki name without a matching file can
  resolve to a unique frontmatter title. Matching ignores case. Aliases, image sizes,
  heading and block references keep their original spelling in the
  source. Graph edges target documents. Anchors are not validated.
  Missing and ambiguous links are reported. External URLs, hidden files,
  configuration, trash and symlinks are excluded. Attempting to read a
  hard-linked file aborts the scan. Code examples and embedded HTML
  are never evaluated.
- Only referenced attachments inside the selection are imported.
  Library validation applies. Supported images get local visual data.
  Other accepted files are retained as originals. File storage alone
  does not parse a scene, install an extension or run Luau.
- Choose a smaller folder if the scan exceeds 2,048 Markdown files,
  32,768 directory entries or link references, 32 levels or 64 MiB of
  selected content. Relative paths are limited to 512 UTF-8 bytes.
  Individual notes above 1 MiB and attachments above 8 MiB are reported
  and skipped. A note that cannot retain its attachment references
  raises an issue. Memory limits include 140 title characters, 16 tags
  of up to 64 characters, 32 outgoing note links and a 6,500-character
  provenance and attachment footer.

## Try an isolated example

Run the following Python 3 script with a trusted `braindead` on PATH.
It creates a temporary game, private home and synthetic vault. It verifies
that a repeat import is unchanged and that an attachment can be restored
after its synthetic source has been removed.

```python
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

exe = shutil.which("braindead")
if not exe:
    raise SystemExit("Put braindead on PATH first")

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    game, vault = root / "game", root / "vault"
    (game / ".braindead").mkdir(parents=True)
    shop = vault / "Shop"
    shop.mkdir(parents=True)
    (shop / "Cart.md").write_text(
        "---\ntags: [checkout]\n---\nSee [[Pricing]] and [palette](accent.txt).",
        encoding="utf-8",
    )
    (shop / "Pricing.md").write_text("Freight ticket discount #receipt", encoding="utf-8")
    tile = shop / "accent.txt"
    tile.write_bytes(b"#008bff")
    env = dict(os.environ, BRAINDEAD_HOME=str(root / "private"))

    def run(*args):
        return json.loads(subprocess.check_output(
            [exe, "--root", str(game), "--json", *args], env=env, cwd=game
        ))

    run("init")
    source = ["--path", str(vault), "--data", json.dumps({"folder": "Shop"})]
    print(run("obsidian", "--action", "preview", *source))
    result = run("obsidian", "--action", "import", *source)
    assert result["summary"]["created"] == 3, result
    repeat = run("obsidian", "--action", "import", *source)
    assert repeat["summary"]["unchanged"] == 3, repeat
    asset = next(row for row in result["items"] if row["kind"] == "attachment")
    tile.unlink()
    run("asset", "--action", "restore", "--id", asset["id"], "--path", "copy.txt",
        "--data", json.dumps({"version": asset["version"]}))
    assert (game / "copy.txt").read_bytes() == b"#008bff"
```
