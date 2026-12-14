# Local assets and design rules

Start with a game initialized by `braindead init`. The library stores original
bytes in the local Braindead home. Asset IDs identify a record and its versions.
Style IDs identify design rules or a composition of named components. Neither
tool uploads assets, changes a live place, installs code or calls Roblox APIs.
An agent can use [Obsidian import](obsidian.md) to bring in Markdown references
and linked originals.

## Find only what the task needs

In a game with an inventory screen, a useful first call is

```sh
braindead --root "$GAME" --json brief --query "Inventory ticket button" --area inventory --component buttons --budget 700
```

A selector such as `--area`, `--component` or `--style` asks the brief to
resolve a design alongside ordinary memory and code evidence. Check
`partial` before assuming all rules fit. A plain brief can skip design
resolution. Narrow the next call using the returned IDs.

```sh
braindead --root "$GAME" --json style --action search --query "lagoon" --detail ids --limit 3
braindead --root "$GAME" --json style --action get --id "$STYLE" --query colors,variants.disabled,assets
braindead --root "$GAME" --json asset --action search --query "ticket" --style "$STYLE" --limit 3
braindead --root "$GAME" --json asset --action get --id "$ASSET" --query dependencies --limit 5
```

Search can legitimately return zero items. A comma-separated `--known`
list skips IDs the agent already has in search and visual similarity
results. `asset get` and `style resolve` can acknowledge a known ID
compactly. Use `--offset` to continue a page. When a low budget produces a
pointer, request its details separately. No call needs image bytes in the
prompt.

## Interfaces

The CLI and Renium pass metadata through a single `--data` JSON string.
The MCP tools take `data` as an object. The same action names and field
names apply on all three interfaces. These example calls select the same
two operations for a particular game. Use real IDs from earlier results.

```sh
rbx --project "$GAME/renium.project.jsonc" --output-mode json braindead style --action resolve --area inventory --component buttons
rbx --project "$GAME/renium.project.jsonc" --output-mode json braindead asset --action restore --id "$ASSET" --path recovered.png --data '{"version":1}'
```

The corresponding MCP `tools/call` parameters are

```json
{"name":"style","arguments":{"action":"resolve","area":"inventory","component":"buttons"}}
```

```json
{"name":"asset","arguments":{"action":"restore","id":"asset-0123456789abcdef","path":"recovered.png","data":{"version":1}}}
```

The working root stays fixed for a game. Import reads a regular file
inside that project. Restore and preview require an unused destination
and an existing parent directory in the project. Use relative paths
with forward slashes. Traversal, symlinks, hard links, hidden paths and metadata
directories are excluded. Pick a location away from live sync roots
when reviewing scripts or unfamiliar assets.

## Original files and versions

| Asset action | Inputs and behavior |
| --- | --- |
| `import` | `path` plus optional `scope`, `style`, `area`, `component` and `data`. Add a version by passing an owned `id` and omitting `scope`. |
| `search` | Text in `query` matches names, tags, kind, format, filenames, descriptions and identifying metadata. The visible style, area, component and scope can filter results. |
| `get` | `id` with optional `data.version`. Read the checksum, format and available relationships. With `query` set to `dependencies` or `variants`, page through those records only. |
| `similar` | Supply one indexed image `id` or one project `path`. Compare visible, indexed active versions. An ID query excludes itself. |
| `preview` | Write a local PNG thumbnail at a new `path` from `id` and optional `data.version`. |
| `restore` | Copy one verified original to a new `path` from `id` and optional `data.version`. Retrieve each dependency separately. |
| `history` | List a record's versions newest first, including file names, SHA-256, byte sizes and the active marker. |
| `activate` | Select `data.version` for an owned `id`. Verify its original and direct dependencies before switching. |
| `grant` | Share a project record with one initialized game or explicitly allow all local projects. |

Import metadata supports `name`, `kind`, `tags`, `source`, `asset_id`,
`description`, `variant_of` and `dependencies`. Use a numeric Roblox ID
string such as `"123"` or `"rbxassetid://123"` for `asset_id`. This is a
reference supplied by the caller. Braindead does not check ownership
or download the remote asset. Declare dependencies as an array of local
asset IDs. Each version has its own list. An omitted list on a new
version inherits the active version's dependencies. A separate variant
record can refer to its parent through `variant_of`.

SHA-256 identifies the local bytes. Identical originals reuse storage.
Importing the same bytes in the same game and scope can return an
existing record and an **older** matching version. Pass its reported
version to restore that exact file. Reimport with the record ID to
change metadata deliberately. New bytes with the same ID create and
activate a new version. Switching the active version does not roll back
record-level metadata. Changed content without an ID can create a
different record.

A missing original can be recovered by reimporting matching source
bytes. A damaged file at an occupied content address blocks replacement.
The importer leaves those bytes untouched. Keep a backup of the local
home. `missing_dependencies` counts direct references the current game
cannot read or verify. A successful single-file restore can still report
missing dependencies. There is no recursive scene assembly.

## Independent styles

| Style action | Inputs and behavior |
| --- | --- |
| `save` | New styles require `data.name`. Optional fields include `rules`, `assets`, `tags` and `active` in `data`, plus `area`, `component` and `scope` at the top level. Update an owned ID with `id`. |
| `search` | Use a task phrase, area or component. Choose `detail` from `ids`, `compact` and `full`. Compact is the default. |
| `get` | Fetch one `id`. Use a comma-separated `query` for selected sections such as `colors,typography,variants.disabled,assets`. |
| `resolve` | Pass a task phrase in `query`, plus selectors. Set `style` to an explicit name or ID when the user has chosen one. |
| `compose` | Supply `data.components` mapping each component to a style ID. Use `id` to replace an owned composition's mapping. |
| `grant` | Share a project style or composition independently of its references. |

Rules are objects for `colors`, `typography`, `layout` and
`interactions`. Each entry under `variants` can specify its own objects
for those four sections. Styles start active. Set `active` to false
to remove a style from automatic selection. On update, each supplied
field replaces that field, including the complete rules object. Read
the record before editing it. The revision is descriptive and concurrent
writers should coordinate their edits.

Automatic resolution prefers matching local styles, then styles
granted to the game, then global styles. Within a group, both area
and component outrank component alone, then area alone, then a
general match. For equal specificity, local private styles precede
local project styles. A task query can break a tie when it clearly
favors one candidate. A genuine tie returns `status: "ambiguous"`.
Ask which design to use, then pass its ID. No match returns
`status: "empty"`. An import with an area or component can assign a
unique active style automatically. Ambiguous imports require an
explicit style. Save the asset ID in the style's `assets` list when
the reverse lookup is also useful.

A composition assigns each component separately. For example, an
agent can take buttons from a simulator and panels from a tycoon.
`get` shows the visible assignments. `resolve` with the composition
ID in `style` can expand the component rules or select just one
`component`. A composition cannot contain another composition.

## Permissions

- New records default to `private` and belong to the initialized game's
  local identity. They cannot be granted. A separate project-scoped
  copy requires permission to share the source.
- `project` records in this library also start local. They can be
  granted with `data` set to `{"project":"/absolute/game/root"}`.
  Both games need the same local home. These records are outside Git.
  Ordinary project memory notes have different sharing rules.
- The separate grant `{"global":true}` makes the record visible to
  all initialized local projects. There is no automatic global grant
  or revoke action. Treat grants as persistent. Visibility follows
  the record across versions and later edits.
- Grant each asset, dependency, style and composition separately.
  Linking records does not grant their contents. Only the owner can
  change a record or its access. Local project selection is a boundary
  within the tool. A process with direct filesystem access to the
  home can read local data. Use OS permissions and separate homes
  for different trust domains.

## Format coverage

All entries below exercise local storage and byte-for-byte recovery
from synthetic files. An asset kind is an organizational label.
Labels such as `pet`, `icon`, `pbr`, `kit` or `animation` carry no
implicit execution or Studio behavior.

| Input | Preview and analysis | What the tests establish |
| --- | --- | --- |
| PNG, JPEG, WebP | Local PNG thumbnail, dimensions, transparency, palette and visual similarity | Original bytes survive source removal. Decoded thumbnail pixels are tested on small images. |
| UI icons, textures, PBR maps | Same raster features for supported encodings | Individual albedo, normal, roughness and metalness maps. No rendered material. |
| OBJ, GLB, FBX | Original and supplied metadata | Triangle examples and an FBX fragment. No mesh decoding, conversion or rendering. |
| Roblox models and places | Original and supplied metadata | XML samples for RBXMX/RBXLX. Binary RBXM/RBXL tests use opaque byte samples and cannot establish Roblox compatibility. |
| Animation, VFX and audio | Original and supplied metadata | Animation and particle XML, synthetic WAV. No playback, waveform, retargeting or effect simulation. |
| Prefabs, Luau systems, map pieces, kits and pets | Original and supplied metadata | Model JSON, Luau source, arena and kit XML, and declared dependencies for a pet. No installation, execution or placement. |

Visual similarity compares color, transparency and spatial structure.
It can miss a meaningful match or return a similar-looking unrelated
image. It supplies no object recognition or text interpretation.
Preview preserves aspect ratio within 256 × 256 pixels. Asset import
never publishes, inserts or binds a Roblox instance, including for
files with a recognizable extension. Verify other formats in the
authoring tool before using them.

The [format matrix](../tests/formats09.rs), [library workflows](../tests/library09.rs),
[integrity checks](../tests/asset_integrity09.rs) and [style isolation tests](../tests/style_privacy09.rs)
cover different parts of this contract. The [cost probes](../benchmarks/replay09/README.md)
measure individual results and whole responses separately.

## Limits

| Resource | Bound |
| --- | --- |
| Original file | 512 MiB, streamed in chunks. PNG, JPEG and WebP have a 16 MiB encoded limit. |
| Decoded raster | 8,192 pixels per side, 16,777,216 pixels total and a 128 MiB decoder allocation budget |
| Local original storage | 8 GiB for distinct original bytes, up to 20,000 asset records and 200 versions per record |
| Asset metadata | 1 MiB per record, 64 direct dependencies per version, 32 tags |
| Style metadata | 64 KiB per record, 64 assets, 16 tags, 16 variants, 32 components per composition |
| Asset retrieval | 50–20,000 estimated units, default 1,500. Pages default to 10 items, maximum 50. |
| Style retrieval | 60–8,000 estimated units, default 900. Pages default to 10 items, maximum 50. |

Budget estimates use three UTF-8 bytes per unit. They cannot predict
a provider's exact input cost. Read `partial`, `omitted`, `next_offset`,
`next_query` and `required_budget` when present. Headers and essential
style metadata can exceed a small rule budget. Request a specific rule
group or a page of related records when the full response is large.

## Run all actions on disposable games

Run this Python 3.10+ example from the repository root with the
candidate `braindead` on PATH. The fixture helper creates a small
original PNG in memory. All source and destination files stay in a
temporary directory. The script passes file paths to the CLI.

```python
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from benchmarks.replay09.library_cost import png

exe = shutil.which("braindead")
if not exe:
    raise SystemExit("Put braindead on PATH first")

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    a, b = root / "simulator", root / "tycoon"
    env = dict(os.environ, BRAINDEAD_HOME=str(root / "library"))

    def call(game, tool, action=None, **args):
        cmd = [exe, "--root", str(game), "--json", tool]
        if action:
            cmd += ["--action", action]
        for field, value in args.items():
            cmd += ["--" + field, json.dumps(value) if field == "data" else str(value)]
        return json.loads(subprocess.check_output(cmd, cwd=game, env=env))

    for game in (a, b):
        (game / ".braindead").mkdir(parents=True)
        call(game, "init")

    style = call(a, "style", "save", scope="project", component="buttons", data={
        "name": "Lagoon", "rules": {
            "colors": {"accent": "#00aabb"}, "layout": {"inset": 8},
            "typography": {"font": "Gotham"}, "interactions": {"hover": "brighten"},
            "variants": {"disabled": {"colors": {"accent": "#445566"}}}
        }
    })["id"]
    source = a / "ticket.png"
    original = png("00aabb")
    source.write_bytes(original)
    first = call(a, "asset", "import", scope="project", path=source.name,
                 area="inventory", component="buttons", data={"kind": "icon"})
    assert first["style"] == style
    key = first["id"]
    call(a, "style", "save", id=style, data={"assets": [key]})
    assert call(a, "style", "search", query="lagoon", detail="ids")["items"]
    call(a, "style", "get", id=style, query="colors,variants.disabled,assets")
    call(a, "brief", query="Inventory ticket button", area="inventory",
         component="buttons", budget=700)
    assert call(a, "asset", "search", query="ticket", style=style)["items"]
    assert call(a, "asset", "similar", path=source.name)["items"]
    call(a, "asset", "get", id=key, query="dependencies", limit=5)
    call(a, "asset", "preview", id=key, path="preview.png")

    source.write_bytes(png("11ccaa"))
    call(a, "asset", "import", id=key, path=source.name)
    assert call(a, "asset", "history", id=key)["total"] == 2
    call(a, "asset", "activate", id=key, data={"version": 1})
    source.unlink()
    assert not call(b, "asset", "search", query="ticket")["items"]
    call(a, "asset", "grant", id=key, data={"project": str(b)})
    call(a, "style", "grant", id=style, data={"project": str(b)})
    call(b, "asset", "restore", id=key, path="recovered.png", data={"version": 1})
    assert (b / "recovered.png").read_bytes() == original

    panel = call(b, "style", "save", component="panels", data={
        "name": "Foundry", "rules": {"layout": {"border": 2}}
    })["id"]
    mix = call(b, "style", "compose", area="inventory", data={
        "components": {"buttons": style, "panels": panel}
    })["id"]
    assert call(b, "style", "resolve", style=mix, component="buttons")["id"] == style
    assert call(b, "style", "resolve", style=mix, component="panels")["id"] == panel
```
