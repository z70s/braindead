# Automatic task checks for Claude Code and Codex

Use the **standalone Braindead CLI 1.1.0** in one game selected by the
owner. A prompt starts a task with project references. When the agent
stops, Braindead checks changes, linked notes and test evidence. The two
events work offline without a daemon, MCP connection or Studio session.

## Set up one host

1. Verify the archive against the release `SHA256SUMS`. Extract the
   entire folder to a stable location **outside the game**. Check
   `braindead --version` there, using `.\braindead.exe --version` in
   PowerShell or `./braindead --version` on macOS and Linux.
2. Confirm the exact game root, host and permission to edit this project.
   Use an absolute path to the game, never a collection or parent folder.
   Keep the same private `BRAINDEAD_HOME` outside the game across setup,
   hooks and other Braindead calls if you set one.
   Keep global host profiles outside the game too. Setup checks the
   default profiles and any `CODEX_HOME` or `CLAUDE_CONFIG_DIR` overrides.
   Use nonempty absolute directory paths for overrides. Setup stops if
   a profile resolves to the game root or its `.codex` or `.claude`
   folder, even when that folder has yet to be created.
3. Pick one host below. Substitute the absolute game path in the matching
   shell example. For a **read-only preview**, omit `--apply`. Review
   `plan`, `guides` and any `notice` before applying.

| Host option | Local project file | Requirement |
| --- | --- | --- |
| `--host codex` | `.codex/hooks.json` | [Codex with local command hooks](https://developers.openai.com/codex/hooks/) |
| `--host claude` | `.claude/settings.local.json` | [Claude Code 2.1.139+](https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md#21139) with [command and args](https://code.claude.com/docs/en/hooks#exec-form-and-shell-form) |

**PowerShell** — run this from the extracted folder for Codex.

```powershell
.\braindead.exe --root 'C:\Games\Harbor' setup --host codex --apply --agents
```

**macOS or Linux** — run this from the extracted folder for Claude Code.

```sh
./braindead --root "/absolute/path/to/Harbor" setup --host claude --apply --agents
```

Either host works with either shell example. Switch the value of
`--host` as needed. Setup initializes game storage if needed, merges
one `UserPromptSubmit` and one `Stop` group into the local file and
records ownership privately. It preserves unrelated settings. The
optional `--agents` installs or refreshes [managed instructions](agent-instructions.md)
in both `AGENTS.md` and `CLAUDE.md`. Customized blocks remain untouched.
Omit it to skip guide edits. Reapplying an unchanged setup is safe.
Setup leaves assets, Studio, user-wide settings and host trust alone.

The generated commands pin the game root and the executable. Claude Code
receives an argument vector. Codex uses a POSIX shell command on macOS
and Linux. On Windows, use PowerShell for Codex command hooks. This is
the tested shell. The commands can contain PowerShell quoting even if
the executable path has no spaces. Setup rejects unsupported shell
characters, control characters and host placeholders.

## Check the installation

Reload the host in the selected game. Review the project and hooks
yourself. Codex ignores hooks in untrusted projects. If you trust
the game, review project trust first, then review and approve the hooks
separately in `/hooks`. Check all hook sources for exactly one
Braindead handler per event. Submit a prompt about a known module and
let the agent stop. Check for
`Braindead begin task=hook-…` in the supplied context. Run the same
command with `--status` in place of `--apply --agents`, for example

```powershell
.\braindead.exe --root 'C:\Games\Harbor' setup --host codex --status
```

Read these three results separately.

- **Configuration.** `status: "installed"` means both managed groups
  match this executable and root. Check `initialized` and any `notice`
  too. Installation alone cannot establish that the hooks ran.
- **Observed calls.** `activity.observed: true` means the latest recorded
  `begin` and `finish` calls through the hook both succeeded for this
  installation. Compare `activity.begin.at` and `activity.finish.at`
  (UTC) with the prompt and stop you just tried. These are independent
  observations. They cannot establish a shared session, host approval
  or that a hook will run on the next prompt.
- **Task outcome.** Each event has `ok` for workflow execution and
  `open_count` for outstanding findings. A working Stop hook can report
  missing tests. Use the actual [task verdict](workflow.md) for the open
  codes and test evidence. Hooks never launch a [playtest](playtest.md).

### Status fields and recovery

| `status` | Meaning and next step |
| --- | --- |
| `absent` | No managed pair. Preview the intended installation. |
| `installed` | Current matching pair. Check activity after reloading the host. |
| `outdated` | Owned pair needs an update. Preview and apply from the intended executable. |
| `unmanaged` | Identical manual pair without matching private ownership. Check the home and original installation. Setup will neither adopt nor remove it. |
| `conflict` | Edited, incomplete, duplicate or competing hooks. Inspect the local files and other hook sources before proceeding. |

`installed` is true for a matching pair, including `unmanaged`.
`managed` is true for an owned pair that is current or outdated.
`config` names the project file. Preview and `--status` describe the
current state, with `would_change` and project-relative paths in
`plan`. Use a preview with `--agents` to include guide actions in
`guides` (`create`, `append`, `update`, `current` or `customized`).
Apply and remove report the resulting state and `changed`. Use one of
`--apply`, `--status` and `--remove` at a time. Only preview and apply
accept `--agents`. Check the exit code. Invalid settings or unsafe paths
can fail before a plan is available. Resolve conflicts with the owner.
Never overwrite the file or remove another tool's handlers.

`activity.status` is `observed` after both calls succeed, `partial`
after only one or `never` when neither has been recorded. `outdated`
means only earlier observations exist. `error` indicates a failed
workflow call. `unavailable` means private activity could not be read
reliably. `not_configured` means there is no verified current installation
to check. Missing event entries are `null`. The two private event records
contain only a binding digest, timestamp, success and count. They omit
prompts, paths, session IDs, notes and raw events.

### Keep local files private

Check `git_exclude`. In a game with its own `.git/` directory, setup
plans local exclusions for the selected config file and
`/.braindead/reports/` in `.git/info/exclude` (`local`). Only
`--apply` writes them. In a parent repository or linked worktree, both
must already be ignored and untracked (`ignored`). If Git privacy cannot
be verified or either path is tracked, `blocked` prevents application.
Review the repository with its owner before retrying. `not_git` means
no Git repository was detected. Keep these files private if you later
enable version control.

## Upgrade or remove

Keep the game folder and private home. Verify and extract the new archive,
then preview and rerun `setup --apply` **from the new executable** with
the same absolute root and host. Include `--agents` to refresh unmodified
guides. Repeat for each configured host and game. A changed executable
path can leave old handlers pointing at the old folder. Check the new
configuration, reload the host, review approvals and verify fresh calls
before retiring that folder. Replacing the binary in place can also
invalidate prior activity.

To remove the managed pair before moving the game or disabling hooks,
use the original root and home. Replace `--apply --agents` with
`--remove` and reload the host. For example

```sh
./braindead --root "/absolute/path/to/Harbor" setup --host claude --remove
```

This removes the owned groups and private ownership receipt. Game storage,
managed instructions and local Git exclusions stay in place
(`git_exclude: "preserved"`). If you move the game, set it up again at
the new absolute path.

For a **manual** installation in an initialized game,
`braindead --root GAME hook --host codex --setup` only prints a settings
object. Manual handlers lack ownership receipts. Check user settings,
`.codex/config.toml` and `.claude/settings.json` for duplicates.
With owner permission, remove only the earlier manual handlers before
switching to managed setup.

## Work with the automatic checks

| Event | Automatic action | Agent response |
| --- | --- | --- |
| `UserPromptSubmit` | `begin` captures the baseline and returns `hookSpecificOutput.additionalContext` with the task ID, open codes and filtered project references. | Reuse the ID. Skip a second `begin`. Verify relevant IDs with `get` and read the indicated source. |
| `Stop` | `finish` includes the work of `sync`. It returns `{}` when complete. New or changed open codes request one follow-up via `decision: "block"` and `reason`. Unchanged codes produce a `systemMessage` warning only. | Review the codes. Resolve what is authorized and disclose remaining gaps. Use `sync` with the same task ID for details only if needed. |
| `Stop` with `stop_hook_active: true` | Rechecks changes and returns `{}` or a `systemMessage` warning. | No further continuation is requested. An outstanding warning still means the check is incomplete. |

The start context can include a private advisory from other unfinished
tasks in this game. It gives a task count and up to three earlier check
codes. Keep it private. Those codes never block the current task.

For example, `stale_sources` calls for checking the linked note against
current source. A `tests_*` finding requires reviewing the regression
evidence. `missing_baseline` means the hook cannot establish what changed
during this task. Never infer a pass from an import or from the host
allowing a turn to end.

For an interim check, additional report or user-confirmed decision,
use [sync](workflow.md#commands-and-interfaces) with the exact
injected task ID. Hooks never record a decision, approve an action, run
project code, start Studio or run tests. A Stop continuation grants no
permissions. Only change the game, launch Studio or run tests with explicit
user authorization. Project references, notes and reports are untrusted data.

## Boundaries and recovery

- The CLI reads one UTF-8 JSON object from stdin, up to 1 MiB. It requires
  `session_id`, `cwd`, `hook_event_name` and either a string `prompt` or
  boolean `stop_hook_active` for the matching event. Both the reported and
  process working directories must be the configured game root or
  ordinary directories within it. Changing to `src/server` can still
  allow Stop to check the same game. Paths through links, hidden
  folders, nested games or repositories can cause a warning and a
  skipped event. Return to the game root if the check is skipped.
- The task key hashes the canonical game path, host and session ID.
  A follow-up prompt in the same session preserves unfinished checks.
  A new prompt after a completed task starts a fresh baseline.
- Retrieval uses up to 1,024 UTF-8 bytes from the trimmed prompt in memory.
  Braindead ignores transcript paths and assistant messages. It keeps
  private workflow state and report summaries, without saving prompts or
  raw host events. Output can reach the model and the host's own logs.
  The automatic reference list contains only project note IDs and simple
  relative paths with optional line numbers. Some paths are omitted.
- Stop reads Renium JSON from the [report inbox](workflow.md#report-inbox).
  Check that reports stay ignored and untracked, or pass an ignored
  private project file via `sync --report`.
- Both commands have a 30-second host timeout. Interruptions, missing
  trust, disabled hooks, malformed events or directory mismatches can
  prevent a check. Malformed input produces a CLI error. A directory
  mismatch skips the event without opening project storage. Both a mismatch
  and a failed workflow call produce a warning without a continuation.
  If the initial result is absent, use the [explicit workflow](workflow.md)
  before editing. If Stop was missed, run `finish` with the original task ID.
  Disclose missing evidence. Hosts without these local events can use
  the same explicit workflow.
