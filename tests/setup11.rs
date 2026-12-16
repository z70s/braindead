//! Acceptance tests for `braindead setup` on synthetic games.
//!
//! Every test uses its own temporary directory for games, `BRAINDEAD_HOME`
//! and all user profile variables, so real host settings are never touched.
//! Command text written into host configs is never executed. Hook events are
//! sent only to this crate's own test binary with arguments built here.
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const BIN: &str = env!("CARGO_BIN_EXE_braindead");
const HOSTS: [&str; 2] = ["codex", "claude"];
const EVENTS: [&str; 2] = ["UserPromptSubmit", "Stop"];
const STATUSES: [&str; 5] = ["absent", "installed", "outdated", "conflict", "unmanaged"];
const ACTIVITY: [&str; 6] = [
    "observed",
    "partial",
    "never",
    "outdated",
    "unavailable",
    "not_configured",
];
const SESSION: &str = "setup-acceptance-session";
const NONE: &[&str] = &[];

type Tree = BTreeMap<PathBuf, Option<Vec<u8>>>;

struct Sandbox {
    _temp: tempfile::TempDir,
    base: PathBuf,
    home: PathBuf,
    user: PathBuf,
    user_before: Tree,
}

impl Sandbox {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let user = base.join("user profile");
        for dir in ["codex", "claude", "config", "appdata", "local"] {
            fs::create_dir_all(user.join(dir)).unwrap();
        }
        // A host environment where hooks were never enabled or trusted.
        fs::write(
            user.join("codex/config.toml"),
            "# no hook feature, no trust\n",
        )
        .unwrap();
        fs::write(user.join("claude/settings.json"), "{}\n").unwrap();
        let user_before = snapshot(&user);
        Self {
            _temp: temp,
            home: base.join("storage"),
            base,
            user,
            user_before,
        }
    }

    fn game(&self, name: &str) -> PathBuf {
        let root = self.base.join(name);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("MapleHarvest.luau"), "return {}").unwrap();
        fs::write(root.join("renium.project.jsonc"), r#"{"schemaVersion":1}"#).unwrap();
        root.canonicalize().unwrap()
    }

    fn command(&self, bin: &Path) -> Command {
        let user = &self.user;
        let mut cmd = Command::new(bin);
        cmd.current_dir(&self.base)
            .stdin(Stdio::null())
            .env("BRAINDEAD_HOME", &self.home)
            .env("HOME", user)
            .env("USERPROFILE", user)
            .env("CODEX_HOME", user.join("codex"))
            .env("CLAUDE_CONFIG_DIR", user.join("claude"))
            .env("XDG_CONFIG_HOME", user.join("config"))
            .env("APPDATA", user.join("appdata"))
            .env("LOCALAPPDATA", user.join("local"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", user.join("gitconfig"));
        cmd
    }

    fn setup_with(&self, bin: &Path, root: &Path, host: &str, flags: &[&str]) -> Output {
        self.command(bin)
            .arg("--root")
            .arg(root)
            .arg("--json")
            .args(["setup", "--host", host])
            .args(flags)
            .output()
            .unwrap()
    }

    fn setup(&self, root: &Path, host: &str, flags: &[&str]) -> Output {
        self.setup_with(Path::new(BIN), root, host, flags)
    }

    fn run(&self, root: &Path, host: &str, flags: &[&str]) -> Value {
        report(ok(self.setup(root, host, flags)), host, flags)
    }

    fn run_with(&self, bin: &Path, root: &Path, host: &str, flags: &[&str]) -> Value {
        report(ok(self.setup_with(bin, root, host, flags)), host, flags)
    }

    fn init(&self, root: &Path) {
        ok(self
            .command(Path::new(BIN))
            .arg("--root")
            .arg(root)
            .arg("--json")
            .arg("init")
            .output()
            .unwrap());
    }

    /// Send one synthetic event to the trusted test binary, never to the
    /// command text stored in a host config.
    fn hook(&self, root: &Path, host: &str, event: Value) -> Value {
        let mut child = self
            .command(Path::new(BIN))
            .current_dir(root)
            .arg("--root")
            .arg(root)
            .args(["hook", "--host", host])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(&event).unwrap())
            .unwrap();
        ok(child.wait_with_output().unwrap())
    }

    fn submit(&self, root: &Path, host: &str) {
        let event = json!({"hook_event_name":"UserPromptSubmit","session_id":SESSION,
                           "cwd":root,"prompt":"MapleHarvest"});
        let reply = self.hook(root, host, event);
        assert!(reply.get("hookSpecificOutput").is_some(), "{reply}");
    }

    fn stop(&self, root: &Path, host: &str) {
        let event = json!({"hook_event_name":"Stop","session_id":SESSION,
                           "cwd":root,"stop_hook_active":false});
        self.hook(root, host, event);
    }

    /// Setup must never write user-level host settings or grant trust.
    fn user_untouched(&self) {
        assert_eq!(
            snapshot(&self.user),
            self.user_before,
            "user settings changed"
        );
    }
}

fn snapshot(path: &Path) -> Tree {
    fn walk(path: &Path, tree: &mut Tree) {
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                tree.insert(path.clone(), None);
                walk(&path, tree);
            } else {
                tree.insert(path.clone(), Some(fs::read(&path).unwrap()));
            }
        }
    }
    let mut tree = Tree::new();
    walk(path, &mut tree);
    tree
}

fn ok(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn rejected(out: &Output) {
    assert!(!out.status.success(), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let err: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert!(err["message"].is_string(), "{err}");
}

fn report(value: Value, host: &str, flags: &[&str]) -> Value {
    let action = ["apply", "status", "remove"]
        .into_iter()
        .find(|a| flags.contains(&format!("--{a}").as_str()))
        .unwrap_or("preview");
    assert_eq!(value["host"], host, "{value}");
    assert_eq!(value["action"], action, "{value}");
    assert!(
        STATUSES.contains(&value["status"].as_str().unwrap()),
        "{value}"
    );
    for key in [
        "installed",
        "managed",
        "changed",
        "would_change",
        "initialized",
    ] {
        assert!(value[key].is_boolean(), "{key}: {value}");
    }
    let activity = &value["activity"];
    assert!(
        ACTIVITY.contains(&activity["status"].as_str().unwrap()),
        "{value}"
    );
    assert!(activity["observed"].is_boolean(), "{value}");
    assert_eq!(
        activity["observed"],
        activity["status"] == "observed",
        "{value}"
    );
    assert_eq!(value["config"], config_name(host), "{value}");
    assert!(value.get("guides").is_some(), "{value}");
    assert!(value.get("git_exclude").is_some(), "{value}");
    assert!(value["plan"].is_array(), "{value}");
    if action == "preview" || action == "status" {
        assert_eq!(value["changed"], false, "{value}");
    }
    value
}

fn config_name(host: &str) -> &'static str {
    match host {
        "codex" => ".codex/hooks.json",
        _ => ".claude/settings.local.json",
    }
}

fn config_file(root: &Path, host: &str) -> PathBuf {
    root.join(config_name(host))
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn write_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

/// The path as it appears in generated configs (no Windows verbatim prefix).
fn display(path: &Path) -> String {
    let text = path.to_string_lossy().into_owned();
    match text.strip_prefix(r"\\?\") {
        Some(short) if short.as_bytes().get(1) == Some(&b':') => short.to_owned(),
        _ => text,
    }
}

fn handler_text(handler: &Value) -> String {
    let mut text = handler["command"].as_str().unwrap_or_default().to_owned();
    for arg in handler["args"].as_array().into_iter().flatten() {
        text.push(' ');
        text.push_str(arg.as_str().unwrap_or_default());
    }
    text
}

fn handlers<'a>(config: &'a Value, event: &str) -> Vec<&'a Value> {
    config["hooks"][event]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|group| group["hooks"].as_array().into_iter().flatten())
        .collect()
}

/// Handlers that look like a Braindead hook for this host, edited or not.
fn own<'a>(config: &'a Value, host: &str, event: &str) -> Vec<&'a Value> {
    handlers(config, event)
        .into_iter()
        .filter(|h| {
            let text = handler_text(h);
            text.contains("hook") && text.contains("--host") && text.contains(host)
        })
        .collect()
}

fn assert_installed(root: &Path, host: &str, bin: &Path) {
    let config = read_json(&config_file(root, host));
    let bin = display(&bin.canonicalize().unwrap());
    for event in EVENTS {
        let own = own(&config, host, event);
        assert_eq!(own.len(), 1, "{event}: {config}");
        assert_eq!(own[0]["type"], "command");
        let text = handler_text(own[0]);
        assert!(text.contains(&display(root)), "{text}");
        assert!(text.contains(&bin), "{text}");
    }
}

/// Drop empty hook groups and events that an uninstall may leave behind.
fn normalized(mut config: Value) -> Value {
    if let Some(hooks) = config.get_mut("hooks").and_then(Value::as_object_mut) {
        for groups in hooks.values_mut() {
            if let Some(groups) = groups.as_array_mut() {
                groups.retain(|g| g["hooks"].as_array().is_none_or(|h| !h.is_empty()));
            }
        }
        hooks.retain(|_, groups| groups.as_array().is_none_or(|g| !g.is_empty()));
        if hooks.is_empty() {
            config.as_object_mut().unwrap().remove("hooks");
        }
    }
    config
}

fn foreign(host: &str) -> Value {
    match host {
        "codex" => json!({"hooks":{
            "Stop":[{"hooks":[{"type":"command","command":"foreign-stop-sentinel","timeout":7}]}],
            "SessionStart":[{"matcher":"startup","hooks":[{"type":"command","command":"foreign-start-sentinel"}]}]
        }}),
        _ => json!({
            "permissions":{"allow":["Bash(ls)"]},
            "env":{"FOREIGN_SENTINEL":"1"},
            "hooks":{
                "UserPromptSubmit":[{"hooks":[{"type":"command","command":"foreign-prompt-sentinel","timeout":5}]}],
                "PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"foreign-guard-sentinel"}]}]
            }
        }),
    }
}

#[test]
fn preview_and_status_never_create_files() {
    let s = Sandbox::new();
    let game = s.game("Preview Spiel");
    let mut before = snapshot(&s.base);
    for initialized in [false, true] {
        if initialized {
            s.init(&game);
            before = snapshot(&s.base);
        }
        for host in HOSTS {
            // --agents is an explicit preview/apply option, never a status action.
            let invalid = s.setup(&game, host, &["--status", "--agents"]);
            rejected(&invalid);
            assert_eq!(invalid.status.code(), Some(2));
            for flags in [NONE, &["--agents"], &["--status"]] {
                let r = s.run(&game, host, flags);
                assert_eq!(r["initialized"], initialized, "{r}");
                assert_eq!(r["status"], "absent", "{r}");
                assert_eq!(r["installed"], false, "{r}");
                assert_eq!(r["managed"], false, "{r}");
                assert_eq!(r["would_change"], true, "{r}");
                assert_eq!(r["activity"]["status"], "not_configured", "{r}");
                if !flags.contains(&"--status") {
                    assert!(!r["plan"].as_array().unwrap().is_empty(), "{r}");
                }
            }
        }
        assert_eq!(snapshot(&s.base), before, "preview or status wrote files");
    }
    assert!(!game.join(".codex").exists() && !game.join(".claude").exists());
}

#[test]
fn apply_initializes_and_installs_only_the_selected_game_once() {
    let s = Sandbox::new();
    let game = s.game("Mäple Spiel 界");
    let sibling = s.game("Sibling Game");
    let sibling_before = snapshot(&sibling);
    let r = s.run(&game, "codex", &["--apply"]);
    assert_eq!(r["changed"], true, "{r}");
    assert_eq!(r["initialized"], true, "{r}");
    assert_eq!(r["status"], "installed", "{r}");
    assert_eq!(r["installed"], true, "{r}");
    assert_eq!(r["managed"], true, "{r}");
    assert!(game.join(".braindead/entries").is_dir());
    assert_installed(&game, "codex", Path::new(BIN));
    // Guides are opt-in and the other host stays untouched.
    for guide in ["AGENTS.md", "CLAUDE.md"] {
        assert!(
            !game.join(guide).exists(),
            "{guide} created without --agents"
        );
    }
    assert!(!config_file(&game, "claude").exists());
    assert_eq!(snapshot(&sibling), sibling_before);

    let first = snapshot(&game);
    let again = s.run(&game, "codex", &["--apply"]);
    assert_eq!(again["changed"], false, "{again}");
    assert_eq!(again["would_change"], false, "{again}");
    assert_eq!(again["status"], "installed", "{again}");
    let status = s.run(&game, "codex", &["--status"]);
    assert_eq!(status["would_change"], false, "{status}");
    assert_eq!(status["installed"], true, "{status}");
    assert_eq!(
        snapshot(&game).get(&config_file(&game, "codex")),
        first.get(&config_file(&game, "codex"))
    );
    assert_eq!(snapshot(&sibling), sibling_before);
    s.user_untouched();
}

#[test]
fn both_hosts_coexist_and_are_removed_independently() {
    let s = Sandbox::new();
    let game = s.game("Two Hosts 界");
    for host in HOSTS {
        s.run(&game, host, &["--apply"]);
    }
    let codex = fs::read(config_file(&game, "codex")).unwrap();
    for host in HOSTS {
        assert_installed(&game, host, Path::new(BIN));
        assert_eq!(s.run(&game, host, &["--status"])["status"], "installed");
    }
    let removed = s.run(&game, "claude", &["--remove"]);
    assert_eq!(removed["changed"], true, "{removed}");
    assert_eq!(removed["status"], "absent", "{removed}");
    assert_eq!(fs::read(config_file(&game, "codex")).unwrap(), codex);
    assert_eq!(s.run(&game, "codex", &["--status"])["status"], "installed");
    let claude = config_file(&game, "claude");
    if claude.exists() {
        let config = read_json(&claude);
        for event in EVENTS {
            assert!(own(&config, "claude", event).is_empty(), "{config}");
        }
    }
    let again = s.run(&game, "claude", &["--remove"]);
    assert_eq!(again["changed"], false, "{again}");
    // Uninstall removes hooks, never the game's memory.
    assert!(game.join(".braindead/entries").is_dir());
    s.user_untouched();
}

#[test]
fn concurrent_applies_for_both_hosts_both_succeed() {
    let s = Sandbox::new();
    let game = s.game("Parallel Spiel");
    let children: Vec<_> = HOSTS
        .iter()
        .map(|&host| {
            s.command(Path::new(BIN))
                .arg("--root")
                .arg(&game)
                .arg("--json")
                .args(["setup", "--host", host, "--apply"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for (host, child) in HOSTS.into_iter().zip(children) {
        report(ok(child.wait_with_output().unwrap()), host, &["--apply"]);
    }
    for host in HOSTS {
        assert_installed(&game, host, Path::new(BIN));
        let r = s.run(&game, host, &["--status"]);
        assert_eq!(r["status"], "installed", "{r}");
        assert_eq!(r["initialized"], true, "{r}");
    }
    s.user_untouched();
}

#[test]
fn overlapping_applies_preserve_both_excludes_and_share_one_guide_update() {
    let s = Sandbox::new();
    let game = s.game("Parallel shared files");
    let git = s
        .command(Path::new("git"))
        .current_dir(&game)
        .env("GIT_CEILING_DIRECTORIES", &s.base)
        .args(["init", "-q"])
        .output();
    if !git.is_ok_and(|out| out.status.success()) {
        eprintln!("skipped: git unavailable");
        return;
    }
    let exclude = game.join(".git/info/exclude");
    fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    fs::write(&exclude, b"# existing local rule\n/local-tools/\n").unwrap();
    fs::write(game.join("AGENTS.md"), "# Existing instructions\n").unwrap();
    fs::write(
        game.join("CLAUDE.md"),
        include_str!("fixtures/agent-v100.md"),
    )
    .unwrap();
    let children: Vec<_> = HOSTS
        .into_iter()
        .cycle()
        .take(6)
        .map(|host| {
            let process = s
                .command(Path::new(BIN))
                .arg("--root")
                .arg(&game)
                .args(["setup", "--host", host, "--apply", "--agents"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            (host, process)
        })
        .collect();
    let mut changed = Vec::new();
    let results: Vec<_> = children
        .into_iter()
        .map(|(host, child)| (host, child.wait_with_output().unwrap()))
        .collect();
    for (host, out) in results {
        let r = report(ok(out), host, &["--apply", "--agents"]);
        assert_eq!(r["status"], "installed", "{r}");
        if r["changed"] == true {
            changed.push(host);
        }
    }
    changed.sort_unstable();
    assert_eq!(changed, ["claude", "codex"]);
    let rules = fs::read_to_string(&exclude).unwrap();
    assert!(rules.starts_with("# existing local rule\n/local-tools/\n"));
    for rule in [
        "/.claude/settings.local.json",
        "/.codex/hooks.json",
        "/.braindead/reports/",
    ] {
        assert_eq!(rules.lines().filter(|line| *line == rule).count(), 1);
    }
    for host in HOSTS {
        assert_installed(&game, host, Path::new(BIN));
    }
    for name in ["AGENTS.md", "CLAUDE.md"] {
        let guide = fs::read_to_string(game.join(name)).unwrap();
        assert_eq!(guide.matches("<!-- braindead:memory -->").count(), 1);
        assert!(guide.contains(include_str!("../docs/agent-instructions.md").trim()));
        if name == "AGENTS.md" {
            assert!(guide.starts_with("# Existing instructions\n"));
        }
    }
    s.user_untouched();
}

#[test]
fn fresh_install_differs_from_observed_hooks() {
    let s = Sandbox::new();
    let game = s.game("Beobachtet Spiel 界");
    for host in HOSTS {
        let r = s.run(&game, host, &["--apply"]);
        // Installed but the host never fired: no trust or feature flag is
        // assumed, and nothing is reported as observed.
        assert_eq!(r["activity"]["status"], "never", "{r}");
        assert_eq!(r["activity"]["observed"], false, "{r}");
    }
    s.submit(&game, "codex");
    let partial = s.run(&game, "codex", &["--status"]);
    assert!(
        ["partial", "observed"].contains(&partial["activity"]["status"].as_str().unwrap()),
        "{partial}"
    );
    s.stop(&game, "codex");
    let codex = s.run(&game, "codex", &["--status"]);
    assert_eq!(codex["activity"]["status"], "observed", "{codex}");
    assert_eq!(codex["activity"]["observed"], true, "{codex}");
    // Activity is tracked per host.
    let claude = s.run(&game, "claude", &["--status"]);
    assert_eq!(claude["activity"]["status"], "never", "{claude}");
    s.submit(&game, "claude");
    s.stop(&game, "claude");
    let claude = s.run(&game, "claude", &["--status"]);
    assert_eq!(claude["activity"]["status"], "observed", "{claude}");
    // Re-checking after observation must not mutate the installation.
    let before = snapshot(&game.join(".codex"));
    let again = s.run(&game, "codex", &["--apply"]);
    assert_eq!(again["changed"], false, "{again}");
    assert_eq!(snapshot(&game.join(".codex")), before);
    s.user_untouched();
}

#[test]
fn moved_binary_marks_handlers_outdated_and_apply_updates_them() {
    let s = Sandbox::new();
    let game = s.game("Moved Binary Spiel");
    let copy_dir = s.base.join("bin copy");
    fs::create_dir(&copy_dir).unwrap();
    let copy = copy_dir.join(Path::new(BIN).file_name().unwrap());
    fs::copy(BIN, &copy).unwrap();
    for host in HOSTS {
        write_json(&config_file(&game, host), &foreign(host));
        let r = s.run_with(&copy, &game, host, &["--apply"]);
        assert_eq!(r["status"], "installed", "{r}");
        assert_installed(&game, host, &copy);

        let unchanged = (snapshot(&game), snapshot(&s.home));
        let stale = s.run(&game, host, &["--status"]);
        assert_eq!(stale["status"], "outdated", "{stale}");
        assert_eq!(stale["would_change"], true, "{stale}");
        let preview = s.run(&game, host, NONE);
        assert_eq!(preview["would_change"], true, "{preview}");
        assert_eq!((snapshot(&game), snapshot(&s.home)), unchanged);

        let updated = s.run(&game, host, &["--apply"]);
        assert_eq!(updated["changed"], true, "{updated}");
        assert_eq!(updated["status"], "installed", "{updated}");
        assert_installed(&game, host, Path::new(BIN));
        let text = fs::read_to_string(config_file(&game, host)).unwrap();
        assert!(!text.contains("bin copy"), "{text}");
        let config = read_json(&config_file(&game, host));
        for (event, groups) in foreign(host)["hooks"].as_object().unwrap() {
            for handler in groups[0]["hooks"].as_array().unwrap() {
                assert!(handlers(&config, event).contains(&handler), "{config}");
            }
        }
        assert_eq!(
            s.run_with(&copy, &game, host, &["--status"])["status"],
            "outdated"
        );
        // A rollback to a different executable may remove the intact, locally
        // owned groups, but must not remove settings from another tool.
        let removed = s.run_with(&copy, &game, host, &["--remove"]);
        assert_eq!(removed["status"], "absent", "{removed}");
        assert_eq!(
            normalized(read_json(&config_file(&game, host))),
            foreign(host)
        );
    }
    s.user_untouched();
}

#[test]
fn moved_binary_does_not_replace_or_remove_an_edited_group() {
    let s = Sandbox::new();
    let game = s.game("Edited after move");
    let copy = s.base.join(Path::new(BIN).file_name().unwrap());
    fs::copy(BIN, &copy).unwrap();
    for host in HOSTS {
        s.run_with(&copy, &game, host, &["--apply"]);
        let path = config_file(&game, host);
        let mut settings = read_json(&path);
        settings["hooks"]["Stop"][0]["hooks"][0]["timeout"] = json!(17);
        write_json(&path, &settings);
        let unchanged = (snapshot(&game), snapshot(&s.home));
        let status = s.run(&game, host, &["--status"]);
        assert_eq!(status["status"], "conflict", "{status}");
        assert_eq!(status["managed"], false, "{status}");
        assert_eq!(status["would_change"], false, "{status}");
        for flags in [&["--apply"][..], &["--remove"], &["--apply", "--agents"]] {
            rejected(&s.setup(&game, host, flags));
            assert_eq!((snapshot(&game), snapshot(&s.home)), unchanged);
        }
    }
    s.user_untouched();
}

#[test]
fn foreign_settings_survive_apply_and_remove() {
    let s = Sandbox::new();
    let game = s.game("Foreign Settings 界");
    for host in HOSTS {
        let path = config_file(&game, host);
        write_json(&path, &foreign(host));
        let r = s.run(&game, host, &["--status"]);
        assert_eq!(r["status"], "absent", "{r}");
        s.run(&game, host, &["--apply"]);
        assert_installed(&game, host, Path::new(BIN));
        let config = read_json(&path);
        let original = foreign(host);
        for (key, value) in original.as_object().unwrap() {
            if key != "hooks" {
                assert_eq!(&config[key], value, "{config}");
            }
        }
        let removed = s.run(&game, host, &["--remove"]);
        assert_eq!(removed["changed"], true, "{removed}");
        assert_eq!(removed["status"], "absent", "{removed}");
        assert_eq!(normalized(read_json(&path)), original);
    }
    s.user_untouched();
}

#[test]
fn manually_edited_handlers_are_kept() {
    let s = Sandbox::new();
    let game = s.game("Edited Handler");
    for host in HOSTS {
        let path = config_file(&game, host);
        s.run(&game, host, &["--apply"]);
        let mut config = read_json(&path);
        let groups = config["hooks"]["UserPromptSubmit"].as_array_mut().unwrap();
        let handler = groups
            .iter_mut()
            .flat_map(|g| g["hooks"].as_array_mut().unwrap().iter_mut())
            .find(|h| {
                let t = handler_text(h);
                t.contains("--host") && t.contains(host)
            })
            .unwrap();
        handler["timeout"] = json!(99);
        write_json(&path, &config);
        let bytes = fs::read(&path).unwrap();

        let r = s.run(&game, host, &["--status"]);
        assert!(
            ["conflict", "unmanaged"].contains(&r["status"].as_str().unwrap()),
            "{r}"
        );
        assert_eq!(r["managed"], false, "{r}");
        let kept = |config: &Value| {
            own(config, host, "UserPromptSubmit")
                .iter()
                .any(|h| h["timeout"] == 99)
        };
        let out = s.setup(&game, host, &["--remove"]);
        if out.status.success() {
            report(ok(out), host, &["--remove"]);
        }
        assert!(kept(&read_json(&path)), "remove dropped an edited handler");
        let out = s.setup(&game, host, &["--apply"]);
        if out.status.success() {
            report(ok(out), host, &["--apply"]);
            assert!(kept(&read_json(&path)), "apply replaced an edited handler");
        } else {
            rejected(&out);
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }
    s.user_untouched();
}

#[test]
fn malformed_configs_block_every_mutation() {
    for broken in ["{\"hooks\": {", "[]", "{\"hooks\": []}", "\u{feff}{,}"] {
        let s = Sandbox::new();
        let game = s.game("Broken Config 界");
        for host in HOSTS {
            let path = config_file(&game, host);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, broken).unwrap();
        }
        let before = snapshot(&game);
        for host in HOSTS {
            // A malformed document can be rejected before there is enough
            // structure to produce a semantic conflict report.
            for flags in [NONE, &["--status"]] {
                let out = s.setup(&game, host, flags);
                if out.status.success() {
                    let r = report(ok(out), host, flags);
                    assert_eq!(r["status"], "conflict", "{broken}: {r}");
                    assert_eq!(r["installed"], false, "{r}");
                    assert_eq!(r["changed"], false, "{r}");
                } else {
                    rejected(&out);
                    assert_eq!(out.status.code(), Some(1));
                    let err: Value = serde_json::from_slice(&out.stderr).unwrap();
                    assert_eq!(err["code"], "request_failed");
                    let message = err["message"].as_str().unwrap().to_ascii_lowercase();
                    assert!(
                        ["json", "settings", "hook", "object", "config"]
                            .iter()
                            .any(|term| message.contains(term)),
                        "{err}"
                    );
                }
                assert_eq!(snapshot(&game), before, "{broken} {flags:?}");
                assert!(!s.home.exists());
            }
            for flags in [&["--apply"][..], &["--apply", "--agents"], &["--remove"]] {
                let out = s.setup(&game, host, flags);
                if out.status.success() {
                    let r = report(ok(out), host, flags);
                    assert_eq!(r["changed"], false, "{broken}: {r}");
                    assert_eq!(r["status"], "conflict", "{broken}: {r}");
                } else {
                    rejected(&out);
                }
                // No initialization, guide or config write on a conflict.
                assert_eq!(snapshot(&game), before, "{broken} {flags:?}");
            }
        }
        s.user_untouched();
    }
}

#[test]
fn guides_are_optional_preserved_and_idempotent() {
    let s = Sandbox::new();
    let game = s.game("Guide Spiel 界");
    let team = "# Team rules\r\nKeep this line.\r\n";
    fs::write(game.join("AGENTS.md"), team).unwrap();
    s.run(&game, "codex", &["--apply"]);
    assert_eq!(fs::read_to_string(game.join("AGENTS.md")).unwrap(), team);
    assert!(!game.join("CLAUDE.md").exists());
    let preview = s.run(&game, "codex", &["--agents"]);
    assert_eq!(preview["would_change"], true, "{preview}");
    for (host, guide) in [("codex", "AGENTS.md"), ("claude", "CLAUDE.md")] {
        let r = s.run(&game, host, &["--apply", "--agents"]);
        assert_eq!(r["changed"], true, "{r}");
        let text = fs::read_to_string(game.join(guide)).unwrap();
        assert_eq!(
            text.matches("<!-- braindead:memory -->").count(),
            1,
            "{text}"
        );
        if guide == "AGENTS.md" {
            assert!(text.starts_with(team), "{text}");
        }
        let before = snapshot(&game);
        let again = s.run(&game, host, &["--apply", "--agents"]);
        assert_eq!(again["changed"], false, "{again}");
        assert_eq!(again["would_change"], false, "{again}");
        assert_eq!(snapshot(&game), before);
    }
    s.user_untouched();
}

#[test]
fn rejects_relative_nested_and_unrelated_roots() {
    let s = Sandbox::new();
    let game = s.game("Root Check");
    s.init(&game);
    let nested = game.join("nested");
    fs::create_dir(&nested).unwrap();
    let before = snapshot(&s.base);
    for host in HOSTS {
        rejected(&s.setup(Path::new("Root Check"), host, &["--apply"]));
        rejected(&s.setup(Path::new("."), host, &["--status"]));
        rejected(&s.setup(&nested, host, &["--apply"]));
        let missing = s.base.join("missing game");
        let out = s.setup(&missing, host, &["--apply"]);
        rejected(&out);
        assert!(!missing.exists());
    }
    assert_eq!(snapshot(&s.base), before);
    s.user_untouched();
}

#[test]
fn configs_copied_from_another_game_are_not_treated_as_installed() {
    let s = Sandbox::new();
    let a = s.game("Game Alpha");
    let b = s.game("Game Beta");
    s.init(&b);
    for host in HOSTS {
        s.run(&a, host, &["--apply"]);
        let copied = config_file(&b, host);
        fs::create_dir_all(copied.parent().unwrap()).unwrap();
        fs::copy(config_file(&a, host), &copied).unwrap();
        let bytes = fs::read(&copied).unwrap();

        let r = s.run(&b, host, &["--status"]);
        assert_eq!(r["installed"], false, "{r}");
        assert!(
            ["conflict", "outdated", "unmanaged"].contains(&r["status"].as_str().unwrap()),
            "{r}"
        );
        // The original game stays installed and unchanged.
        assert_eq!(s.run(&a, host, &["--status"])["status"], "installed");
        let out = s.setup(&b, host, &["--apply"]);
        if r["status"] == "conflict" || !out.status.success() {
            assert_eq!(fs::read(&copied).unwrap(), bytes, "{r}");
        } else {
            report(ok(out), host, &["--apply"]);
            let text = fs::read_to_string(&copied).unwrap();
            assert!(!text.contains("Game Alpha"), "{text}");
            assert_installed(&b, host, Path::new(BIN));
        }
        assert_installed(&a, host, Path::new(BIN));
    }
    s.user_untouched();
}

/// Optional: only runs when Git is available and only inside the sandbox.
#[test]
fn local_configs_stay_out_of_git_without_touching_tracked_files() {
    let s = Sandbox::new();
    let game = s.game("Git Spiel");
    let git = |args: &[&str]| {
        s.command(Path::new("git"))
            .current_dir(&game)
            .env("GIT_CEILING_DIRECTORIES", &s.base)
            .args(args)
            .output()
    };
    match git(&["init", "-q"]) {
        Ok(out) if out.status.success() => {}
        _ => {
            eprintln!("skipped: git unavailable");
            return;
        }
    }
    let ignore = "# team\n/build/\n";
    fs::write(game.join(".gitignore"), ignore).unwrap();
    for host in HOSTS {
        let r = s.run(&game, host, &["--apply"]);
        assert!(!r["git_exclude"].is_null(), "{r}");
        let out = git(&["check-ignore", "-q", config_name(host)]).unwrap();
        assert!(out.status.success(), "{} is not ignored", config_name(host));
        let again = s.run(&game, host, &["--apply"]);
        assert_eq!(again["changed"], false, "{again}");
    }
    assert_eq!(fs::read_to_string(game.join(".gitignore")).unwrap(), ignore);
    let status = git(&["status", "--porcelain", "--untracked-files=all"]).unwrap();
    let listed = String::from_utf8_lossy(&status.stdout);
    assert!(!listed.contains(".codex/hooks.json"), "{listed}");
    assert!(!listed.contains("settings.local.json"), "{listed}");
    s.user_untouched();
}
