//! Read-only Git preview for the local host config and private reports.
//!
//! `plan` never changes a repository. It inspects the game root, asks Git
//! read-only questions and, only for a game with its own `.git/` directory,
//! queues one append to `.git/info/exclude` for the caller to apply.
//!
//! Result codes:
//! - `not_git`: no `.git` marker at the root or above it.
//! - `local`: the game owns its repository and the local excludes are planned
//!   or already present.
//! - `ignored`: the game sits inside another work tree (parent repository,
//!   linked worktree, submodule) and Git already ignores every path.
//! - `blocked`: anything uncertain, tracked or overridden by ignore rules.

use std::ffi::OsString;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};

/// Host configs the setup may write, relative to the game root.
const CONFIGS: [&str; 2] = [".codex/hooks.json", ".claude/settings.local.json"];
/// Directory with private workflow reports.
const REPORTS: &str = ".braindead/reports/";
/// A file inside `REPORTS`, so file-only rules are seen as well.
const REPORT_PROBE: &str = ".braindead/reports/report.json";
/// Local exclude file of a repository whose `.git/` sits at the game root.
const EXCLUDE: &str = ".git/info/exclude";
const HEADER: &str = "# braindead: local host config and private reports";
const MAX_EXCLUDE: usize = 1 << 20;
const MAX_OUTPUT: usize = 1 << 16;
const TIMEOUT: Duration = Duration::from_secs(10);

/// Plans the Git protection for `config` below `root`.
///
/// `config` is project-relative without a leading slash and must be one of
/// [`CONFIGS`]. Changes are only appended to `changes`; nothing is written.
pub(super) fn plan(
    root: &Path,
    config: &str,
    changes: &mut Vec<super::files::Change>,
) -> Result<&'static str> {
    if !CONFIGS.contains(&config) {
        bail!("unsupported host config path {config:?}");
    }
    let root = std::path::absolute(root)?;
    if !is_plain_dir(&root) {
        return Ok("blocked");
    }
    // files::read requires a canonical base, including Windows verbatim prefixes.
    let root = root.canonicalize()?;
    match std::fs::symlink_metadata(root.join(".git")) {
        Ok(meta) if meta.file_type().is_dir() => own(&root, config, changes),
        // A gitfile: linked worktree or submodule, the real Git dir lives elsewhere.
        Ok(meta) if meta.file_type().is_file() => nested(&root, config),
        Ok(_) => Ok("blocked"),
        Err(error) if error.kind() == ErrorKind::NotFound => match ancestor_marker(&root) {
            Some(true) => nested(&root, config),
            Some(false) => Ok("not_git"),
            None => Ok("blocked"),
        },
        Err(_) => Ok("blocked"),
    }
}

/// The game root owns a plain `.git/` directory.
fn own(root: &Path, config: &str, changes: &mut Vec<super::files::Change>) -> Result<&'static str> {
    let git_dir = root.join(".git");
    if !is_plain_file(&git_dir.join("HEAD")) || exists(&git_dir.join("commondir")) != Some(false) {
        return Ok("blocked");
    }
    match exists(&git_dir.join("info")) {
        Some(false) => {}
        Some(true) if is_plain_dir(&git_dir.join("info")) => {}
        _ => return Ok("blocked"),
    }
    let Some(probe) = probe(root, config) else {
        return Ok("blocked");
    };
    // The repository must be exactly this root, not a configured core.worktree elsewhere.
    if !probe.prefix.is_empty() || probe.git_dir != ".git" || probe.tracked {
        return Ok("blocked");
    }
    // Shared or higher ranked negations would win over a local exclude.
    if probe.rules.iter().any(|rule| rule.negated()) {
        return Ok("blocked");
    }
    let target: PathBuf = EXCLUDE
        .split('/')
        .fold(root.to_path_buf(), |path, part| path.join(part));
    let old = match super::files::read(root, &target) {
        Ok(old) => old,
        Err(_) => return Ok("blocked"),
    };
    if old.as_ref().is_some_and(|bytes| bytes.len() > MAX_EXCLUDE) {
        return Ok("blocked");
    }
    let entries = [format!("/{config}"), format!("/{REPORTS}")];
    let entries: Vec<&str> = entries.iter().map(String::as_str).collect();
    if let Some(new) = append_entries(old.as_deref().unwrap_or_default(), &entries) {
        changes.push((target, old, Some(new)));
    }
    Ok("local")
}

/// The game root lies inside a work tree it does not own. Never write here.
fn nested(root: &Path, config: &str) -> Result<&'static str> {
    let Some(probe) = probe(root, config) else {
        return Ok("blocked");
    };
    if probe.tracked || probe.rules.is_empty() {
        return Ok("blocked");
    }
    if probe
        .rules
        .iter()
        .all(|rule| !rule.pattern.is_empty() && !rule.negated())
    {
        Ok("ignored")
    } else {
        Ok("blocked")
    }
}

/// Read-only facts Git reports for the protected paths.
struct Probe {
    git_dir: String,
    prefix: String,
    tracked: bool,
    rules: Vec<Rule>,
}

/// The decisive ignore rule for one path; an empty pattern means no match.
struct Rule {
    pattern: String,
}

impl Rule {
    fn negated(&self) -> bool {
        self.pattern.starts_with('!')
    }
}

fn probe(root: &Path, config: &str) -> Option<Probe> {
    let (code, out) = git(
        root,
        &[
            "rev-parse",
            "--is-bare-repository",
            "--is-inside-work-tree",
            "--git-dir",
            "--show-prefix",
        ],
        b"",
    )?;
    if code != 0 {
        return None;
    }
    let text = String::from_utf8(out).ok()?;
    let lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    let [bare, inside, git_dir, prefix, ..] = lines.as_slice() else {
        return None;
    };
    if *bare != "false" || *inside != "true" {
        return None;
    }

    let config_spec = format!(":(icase,literal){config}");
    let reports_spec = format!(":(icase,literal){}", REPORTS.trim_end_matches('/'));
    let (code, out) = git(
        root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--",
            &config_spec,
            &reports_spec,
        ],
        b"",
    )?;
    if code != 0 {
        return None;
    }
    let tracked = !out.is_empty();

    let paths = [config, REPORTS, REPORT_PROBE];
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    let (code, out) = git(
        root,
        &["check-ignore", "--stdin", "-z", "-v", "-n", "--no-index"],
        &input,
    )?;
    if code != 0 && code != 1 {
        return None;
    }
    let rules = parse_check_ignore(&out, &paths)?;
    Some(Probe {
        git_dir: git_dir.to_string(),
        prefix: prefix.to_string(),
        tracked,
        rules,
    })
}

/// Parses `check-ignore -z -v -n` records: source, line, pattern, path.
fn parse_check_ignore(out: &[u8], paths: &[&str]) -> Option<Vec<Rule>> {
    let mut fields: Vec<&[u8]> = out.split(|byte| *byte == 0).collect();
    if fields.last().is_some_and(|last| last.is_empty()) {
        fields.pop();
    }
    if fields.len() != paths.len() * 4 {
        return None;
    }
    fields
        .chunks(4)
        .zip(paths)
        .map(|(record, path)| {
            if record[3] != path.as_bytes() {
                return None;
            }
            let pattern = String::from_utf8(record[2].to_vec()).ok()?;
            Some(Rule { pattern })
        })
        .collect()
}

/// Appends missing entries to exclude bytes; `None` when all are present.
fn append_entries(old: &[u8], entries: &[&str]) -> Option<Vec<u8>> {
    let lines: Vec<&[u8]> = old.split(|byte| *byte == b'\n').map(trim_line).collect();
    let missing: Vec<&str> = entries
        .iter()
        .copied()
        .filter(|entry| !lines.contains(&entry.as_bytes()))
        .collect();
    if missing.is_empty() {
        return None;
    }
    let eol: &[u8] = if old.windows(2).any(|pair| pair == b"\r\n") {
        b"\r\n"
    } else {
        b"\n"
    };
    let mut new = old.to_vec();
    if !new.is_empty() && !new.ends_with(b"\n") {
        new.extend_from_slice(eol);
    }
    if !lines.contains(&HEADER.as_bytes()) {
        new.extend_from_slice(HEADER.as_bytes());
        new.extend_from_slice(eol);
    }
    for entry in missing {
        new.extend_from_slice(entry.as_bytes());
        new.extend_from_slice(eol);
    }
    Some(new)
}

fn trim_line(line: &[u8]) -> &[u8] {
    let end = line
        .iter()
        .rposition(|byte| !matches!(byte, b'\r' | b' ' | b'\t'))
        .map_or(0, |at| at + 1);
    &line[..end]
}

// Never select a game-local git executable or resolve a relative PATH entry.
fn git_executable(root: &Path) -> Option<PathBuf> {
    let root = root.canonicalize().ok()?;
    let repo = root
        .ancestors()
        .find(|p| p.join(".git").exists())
        .unwrap_or(&root);
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .filter_map(|dir| dir.join(name).canonicalize().ok())
        .find(|exe| {
            exe.is_file()
                && !exe.starts_with(repo)
                && (!cfg!(windows)
                    || exe
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")))
        })
}

/// Runs Git strictly read-only with a timeout. `None` on any failure.
fn git(root: &Path, args: &[&str], input: &[u8]) -> Option<(i32, Vec<u8>)> {
    let mut argv: Vec<OsString> = [
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.untrackedCache=false",
        "-C",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    argv.push(OsString::from(crate::display_root(root)));
    argv.extend(args.iter().map(OsString::from));

    let mut command = Command::new(git_executable(root)?);
    command
        .args(&argv)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command.spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let input = input.to_vec();
    let writer = thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let stdout = child.stdout.take()?;
    let reader = thread::spawn(move || {
        let mut out = Vec::new();
        stdout
            .take(MAX_OUTPUT as u64 + 1)
            .read_to_end(&mut out)
            .map(|_| out)
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if start.elapsed() < TIMEOUT => thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let _ = writer.join();
    let out = reader.join().ok()?.ok()?;
    let code = status?.code()?;
    (out.len() <= MAX_OUTPUT).then_some((code, out))
}

/// Looks for a `.git` marker above `root`. `None` when a parent is unreadable.
fn ancestor_marker(root: &Path) -> Option<bool> {
    for dir in root.ancestors().skip(1) {
        match exists(&dir.join(".git")) {
            Some(true) => return Some(true),
            Some(false) => {}
            None => return None,
        }
    }
    Some(false)
}

fn exists(path: &Path) -> Option<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Some(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

fn is_plain_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir())
}

fn is_plain_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Runs Git for test setup inside a synthetic temporary repository only.
    fn setup_git(dir: &Path, args: &[&str]) -> bool {
        let Some(exe) = git_executable(dir) else {
            return false;
        };
        let mut command = Command::new(exe);
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                command.env_remove(key);
            }
        }
        command
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgsign=false",
            ])
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// A temporary directory outside any work tree, or `None` to skip.
    fn sandbox() -> Option<tempfile::TempDir> {
        let dir = tempfile::tempdir().ok()?;
        if ancestor_marker(dir.path()) != Some(false) {
            eprintln!("skipped: temporary directory lies below a .git marker");
            return None;
        }
        if git(dir.path(), &["--version"], b"").is_none() {
            eprintln!("skipped: git is not available");
            return None;
        }
        Some(dir)
    }

    fn init(dir: &Path) {
        assert!(setup_git(dir, &["init", "-q", "."]));
    }

    fn apply(changes: &[super::super::files::Change]) {
        for (path, _, new) in changes {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, new.as_ref().unwrap()).unwrap();
        }
    }

    #[test]
    fn rejects_unknown_config() {
        let dir = tempfile::tempdir().unwrap();
        let mut changes = Vec::new();
        assert!(plan(dir.path(), "/.codex/hooks.json", &mut changes).is_err());
        assert!(plan(dir.path(), "../hooks.json", &mut changes).is_err());
        assert!(changes.is_empty());
    }

    #[test]
    fn plain_directory_is_not_git() {
        let Some(dir) = sandbox() else { return };
        let mut changes = Vec::new();
        assert_eq!(
            plan(dir.path(), ".codex/hooks.json", &mut changes).unwrap(),
            "not_git"
        );
        assert!(changes.is_empty());
    }

    #[test]
    fn own_repository_plans_idempotent_local_excludes() {
        let Some(dir) = sandbox() else { return };
        init(dir.path());
        let exclude = dir.path().join(".git").join("info").join("exclude");
        let before = fs::read(&exclude).ok();

        let mut changes = Vec::new();
        assert_eq!(
            plan(dir.path(), ".claude/settings.local.json", &mut changes).unwrap(),
            "local"
        );
        assert_eq!(changes.len(), 1);
        let (path, old, new) = &changes[0];
        assert_eq!(
            path,
            &dir.path()
                .canonicalize()
                .unwrap()
                .join(".git")
                .join("info")
                .join("exclude")
        );
        assert_eq!(old, &before);
        let new = String::from_utf8(new.clone().unwrap()).unwrap();
        assert!(new.contains("\n/.claude/settings.local.json\n"));
        assert!(new.ends_with("/.braindead/reports/\n"));
        if let Some(before) = &before {
            assert!(new.as_bytes().starts_with(before));
        }
        // The plan wrote nothing by itself.
        assert_eq!(fs::read(&exclude).ok(), before);

        apply(&changes);
        let mut again = Vec::new();
        assert_eq!(
            plan(dir.path(), ".claude/settings.local.json", &mut again).unwrap(),
            "local"
        );
        assert!(again.is_empty());

        // The other host config adds only its own line.
        assert_eq!(
            plan(dir.path(), ".codex/hooks.json", &mut again).unwrap(),
            "local"
        );
        let added = again[0].2.as_ref().unwrap();
        let tail = &added[again[0].1.as_ref().unwrap().len()..];
        assert_eq!(tail, b"/.codex/hooks.json\n");
    }

    #[test]
    fn tracked_config_is_blocked() {
        let Some(dir) = sandbox() else { return };
        init(dir.path());
        fs::create_dir_all(dir.path().join(".codex")).unwrap();
        fs::write(dir.path().join(".codex").join("hooks.json"), b"{}").unwrap();
        assert!(setup_git(dir.path(), &["add", "--", ".codex/hooks.json"]));
        let mut changes = Vec::new();
        assert_eq!(
            plan(dir.path(), ".codex/hooks.json", &mut changes).unwrap(),
            "blocked"
        );
        assert!(changes.is_empty());
    }

    #[test]
    fn tracked_report_is_blocked() {
        let Some(dir) = sandbox() else { return };
        init(dir.path());
        let reports = dir.path().join(".braindead").join("reports");
        fs::create_dir_all(&reports).unwrap();
        fs::write(reports.join("run.json"), b"{}").unwrap();
        assert!(setup_git(
            dir.path(),
            &["add", "--", ".braindead/reports/run.json"]
        ));
        let mut changes = Vec::new();
        assert_eq!(
            plan(dir.path(), ".codex/hooks.json", &mut changes).unwrap(),
            "blocked"
        );
        assert!(changes.is_empty());
    }

    #[test]
    fn shared_negation_is_blocked() {
        let Some(dir) = sandbox() else { return };
        init(dir.path());
        fs::write(dir.path().join(".gitignore"), b"!/.codex/hooks.json\n").unwrap();
        let mut changes = Vec::new();
        assert_eq!(
            plan(dir.path(), ".codex/hooks.json", &mut changes).unwrap(),
            "blocked"
        );
        assert!(changes.is_empty());
    }

    #[test]
    fn shared_ignore_still_plans_local_excludes() {
        let Some(dir) = sandbox() else { return };
        init(dir.path());
        fs::write(dir.path().join(".gitignore"), b"/.codex/\n").unwrap();
        let mut changes = Vec::new();
        assert_eq!(
            plan(dir.path(), ".codex/hooks.json", &mut changes).unwrap(),
            "local"
        );
        assert_eq!(changes.len(), 1);
    }

    #[test]
    fn nested_game_reports_ignored_or_blocked() {
        let Some(dir) = sandbox() else { return };
        init(dir.path());
        let game = dir.path().join("game");
        fs::create_dir_all(&game).unwrap();

        let mut changes = Vec::new();
        assert_eq!(
            plan(&game, ".codex/hooks.json", &mut changes).unwrap(),
            "blocked"
        );

        fs::write(
            dir.path().join(".gitignore"),
            b"/game/.codex/hooks.json\n/game/.braindead/reports/\n",
        )
        .unwrap();
        assert_eq!(
            plan(&game, ".codex/hooks.json", &mut changes).unwrap(),
            "ignored"
        );
        // Only one of the paths ignored is not enough.
        assert_eq!(
            plan(&game, ".claude/settings.local.json", &mut changes).unwrap(),
            "blocked"
        );
        assert!(changes.is_empty());
    }

    #[test]
    fn linked_worktree_never_writes() {
        let Some(dir) = sandbox() else { return };
        let main = dir.path().join("main");
        fs::create_dir_all(&main).unwrap();
        init(&main);
        fs::write(
            main.join(".gitignore"),
            b"/.codex/hooks.json\n/.braindead/reports/\n",
        )
        .unwrap();
        assert!(setup_git(&main, &["add", "--", ".gitignore"]));
        assert!(setup_git(
            &main,
            &["commit", "-q", "--no-verify", "-m", "init"]
        ));
        let tree = dir.path().join("tree");
        assert!(setup_git(
            &main,
            &["worktree", "add", "-q", tree.to_str().unwrap()]
        ));

        let mut changes = Vec::new();
        assert_eq!(
            plan(&tree, ".codex/hooks.json", &mut changes).unwrap(),
            "ignored"
        );
        assert_eq!(
            plan(&tree, ".claude/settings.local.json", &mut changes).unwrap(),
            "blocked"
        );
        assert!(changes.is_empty());
    }

    #[test]
    fn broken_marker_is_blocked() {
        let Some(dir) = sandbox() else { return };
        fs::create_dir_all(dir.path().join(".git")).unwrap();
        let mut changes = Vec::new();
        assert_eq!(
            plan(dir.path(), ".codex/hooks.json", &mut changes).unwrap(),
            "blocked"
        );
        assert!(changes.is_empty());
    }

    #[test]
    fn append_keeps_existing_bytes() {
        let entries = ["/.codex/hooks.json", "/.braindead/reports/"];
        let fresh = append_entries(b"", &entries).unwrap();
        assert_eq!(
            fresh,
            format!("{HEADER}\n/.codex/hooks.json\n/.braindead/reports/\n").into_bytes()
        );

        let crlf = append_entries(b"# mine\r\n*.log", &entries).unwrap();
        assert_eq!(
            crlf,
            format!(
                "# mine\r\n*.log\r\n{HEADER}\r\n/.codex/hooks.json\r\n/.braindead/reports/\r\n"
            )
            .into_bytes()
        );

        let partial = b"/.codex/hooks.json  \r\n".to_vec();
        let added = append_entries(&partial, &entries).unwrap();
        assert!(added.starts_with(&partial));
        assert!(added.ends_with(b"/.braindead/reports/\r\n"));
        assert_eq!(
            added
                .windows(entries[0].len())
                .filter(|w| *w == entries[0].as_bytes())
                .count(),
            1
        );

        assert!(append_entries(&fresh, &entries).is_none());
    }

    #[test]
    fn parses_check_ignore_records() {
        let paths = ["a", "b/"];
        let out = b".gitignore\x001\x00!/a\x00a\x00\x00\x00\x00b/\x00";
        let rules = parse_check_ignore(out, &paths).unwrap();
        assert!(rules[0].negated());
        assert!(rules[1].pattern.is_empty());
        assert!(parse_check_ignore(b"x\x00", &paths).is_none());
        assert!(parse_check_ignore(b"s\x001\x00p\x00z\x00\x00\x00\x00b/\x00", &paths).is_none());
    }
}
