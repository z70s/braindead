# Memory dashboard

`braindead dashboard` serves an offline web view of your memories from the
Braindead binary. The page loads no external scripts, fonts or stylesheets.

```sh
braindead dashboard                 # every scope this folder can read
braindead dashboard --scope global  # only cross-game knowledge
```

The command prints a private link and keeps running until you press Ctrl+C:

```text
Braindead dashboard: http://127.0.0.1:53817/6f1c0f0e-2b0a-4c43-9a51-3d5e8b7a1c2d/
```

Open the link in your browser. Braindead never opens a browser by itself. The
port and the random path change on every launch, so an old link stops working
once you restart the dashboard.

## What you can do

- **Search** titles, text, tags, file paths and ids. Separate words narrow the
  result. `#tag` matches one tag exactly. Press `/` to focus search.
- **Filter** by scope, kind, source status and feedback. Each filter shows how
  many memories it holds. A scope shows `—` when this dashboard cannot read it,
  either because of `--scope` or because the game is not initialized.
- **Review stale notes.** A memory linked to a file that changed or disappeared
  carries an orange *File changed* or *File missing* badge. A banner offers a
  shortcut to all of them. Recheck these before relying on them.
- **Read feedback.** Helpful and unhelpful votes appear on every card and as a
  ratio bar in the detail view.
- **Follow links.** The detail view lists outgoing and incoming links and draws
  the neighbourhood as a small graph. Click a node or row to move to it. The
  breadcrumb trail returns to earlier memories. Missing targets are marked.
  **Graph** in the header shows every linked memory in the current filter.
- **Edit title and text.** Choose *Edit* (or press `e`), change the title or
  text and save with *Save changes* or Ctrl+Enter. Tags, kind, scope and file
  links stay as they are. Use the CLI for those.
- **Copy** an id or a `braindead get --id …` command.

Keyboard: `/` search, `j`/`k` next and previous, `Enter` open, `e` edit,
`r` reload, `Esc` close.

Outside the editor, the page refreshes from disk when you return to its tab.
Use *Reload* to fetch the latest data. The page does not watch files in the
background.

## Editing rules

- Only the title and text of an existing memory can change, addressed by its id.
  The dashboard cannot create, delete, move or relink memories, and it never
  writes any other file.
- An edit includes the timestamp the page last saw. If the memory changed since
  then, from another tab, the CLI or an agent, the save is refused with a
  conflict and the page offers to reload. The store repeats this check while it
  holds its lock, so no update is lost.
- A dashboard started with `--scope` refuses edits to memories in other scopes.
- When a memory has feedback votes, changing its title or text resets them,
  exactly like `braindead update`. The editor warns you first. Saving without a
  real change keeps the votes.
- The same length and character limits apply as in the CLI: titles up to 140
  characters on one line, text up to 8000 characters.

## Security

The dashboard treats every note as untrusted text and is built to be safe to
leave running on a developer machine.

- It listens only on `127.0.0.1` on a port the system picks.
- Every request must use the random UUID v4 path printed at launch and the
  exact `Host: 127.0.0.1:<port>`. Other host names, including `localhost`, are
  refused, which blocks DNS rebinding.
- Requests with a foreign `Origin` or a cross-site `Sec-Fetch-Site` are
  refused. No CORS headers are ever sent. Edits additionally require the exact
  origin, a JSON body and a custom header, so other sites cannot forge them.
- Notes are rendered with DOM text nodes only, never as HTML. A strict Content
  Security Policy with a per-launch nonce allows only the page's own inline
  script and style, and blocks framing, forms and external connections.
- Requests have a 10 second timeout, headers are capped at 16 KiB, bodies at
  64 KiB, chunked bodies are refused and at most 32 connections are handled at
  once. Responses are never cached.
- The server runs no shell commands. It reads linked project files to check
  their fingerprints. Only the status and relative path appear in the dashboard.

Anyone who can run programs as your user on the same computer can already read
your memory files, so the dashboard does not try to defend against that.
