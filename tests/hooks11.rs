//! Drive the real CLI and generated hook handlers in isolated game roots.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const BIN: &str = env!("CARGO_BIN_EXE_braindead");
const SESSION: &str = "session-sentinel-123";
const PROMPT: &str = "prompt-sentinel";
const MESSAGE: &str = "final-message-sentinel";

struct Game {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl Game {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Player's game");
        let home = temp.path().join("storage");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("MapleHarvest.luau"), "return {}").unwrap();
        Self {
            _temp: temp,
            root: root.canonicalize().unwrap(),
            home,
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.current_dir(&self.root)
            .env("BRAINDEAD_HOME", &self.home);
        cmd
    }

    fn hook(&self, host: &str) -> Command {
        let mut cmd = self.command();
        cmd.arg("--root")
            .arg(&self.root)
            .args(["hook", "--host", host]);
        cmd
    }

    fn init(&self) {
        ok(self.command().arg("init").output().unwrap());
    }

    fn submit(&self) -> Value {
        json!({
            "hook_event_name":"UserPromptSubmit", "session_id":SESSION, "cwd":self.root,
            "prompt":"MapleHarvest", "transcript_path":"transcript-sentinel", "turn_id":"turn-123",
            "model":"fixture", "permission_mode":"default"
        })
    }

    fn stop(&self, active: bool) -> Value {
        json!({"hook_event_name":"Stop","session_id":SESSION,"cwd":self.root,
               "turn_id":"turn-123","transcript_path":null,"stop_hook_active":active,
               "last_assistant_message":MESSAGE})
    }
}

fn send(cmd: &mut Command, raw: &[u8]) -> Output {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(raw).unwrap();
    let out = child.wait_with_output().unwrap();
    private(&out.stdout);
    private(&out.stderr);
    out
}

fn private(data: &[u8]) {
    let content = String::from_utf8_lossy(data);
    for marker in [SESSION, PROMPT, MESSAGE, "transcript-sentinel"] {
        assert!(!content.contains(marker), "hook leaked {marker}");
    }
}

fn check_storage(root: &Path) {
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            check_storage(&path);
        } else {
            private(&fs::read(path).unwrap());
        }
    }
}

fn ok(out: Output) -> Value {
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn event(cmd: &mut Command, input: Value) -> Value {
    ok(send(cmd, &serde_json::to_vec(&input).unwrap()))
}

fn rejected(out: Output) {
    assert!(!out.status.success(), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let err: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert!(err["message"].is_string());
}

fn warning(reply: &Value, message: &str) {
    assert_eq!(reply.as_object().unwrap().len(), 1, "{reply}");
    assert!(
        reply["systemMessage"].as_str().unwrap().contains(message),
        "{reply}"
    );
}

fn context(reply: &Value) -> &str {
    assert_eq!(
        reply["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );
    assert!(reply.get("decision").is_none());
    reply["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
}

fn task(reply: &Value) -> &str {
    let key = context(reply)
        .strip_prefix("Braindead begin task=")
        .unwrap()
        .split('.')
        .next()
        .unwrap();
    assert_eq!(key.len(), 37);
    assert!(key.starts_with("hook-"));
    key
}

#[test]
fn setup_only_prints_ready_to_run_project_handlers() {
    let game = Game::new();
    game.init();
    for host in ["claude", "codex"] {
        let config = ok(game.hook(host).arg("--setup").output().unwrap());
        let hooks = config["hooks"].as_object().unwrap();
        assert_eq!(hooks.len(), 2);
        assert_eq!(hooks["UserPromptSubmit"], hooks["Stop"]);
        let handler = &hooks["UserPromptSubmit"][0]["hooks"][0];
        assert_eq!(handler["type"], "command");
        assert_eq!(handler["timeout"], 30);
        assert!(!game.root.join(".claude").exists() && !game.root.join(".codex").exists());
        let cmd = handler["command"].as_str().unwrap();
        let mut command = if host == "claude" {
            assert_eq!(
                Path::new(cmd).canonicalize().unwrap(),
                Path::new(BIN).canonicalize().unwrap()
            );
            let mut command = Command::new(cmd);
            command.args(
                handler["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap()),
            );
            command
        } else {
            assert!(handler.get("args").is_none());
            #[cfg(windows)]
            let mut command = {
                let ps = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                    .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
                let mut ps = Command::new(ps);
                ps.args(["-NoProfile", "-NonInteractive", "-Command"]);
                ps
            };
            #[cfg(not(windows))]
            let mut command = {
                let mut sh = Command::new("/bin/sh");
                sh.arg("-c");
                sh
            };
            command.arg(cmd);
            command
        };
        command
            .current_dir(&game.root)
            .env("BRAINDEAD_HOME", &game.home);
        let reply = event(&mut command, game.submit());
        assert!(context(&reply).contains("MapleHarvest.luau"), "{reply}");
        assert_eq!(event(&mut command, game.stop(false)), json!({}));
    }
}

#[test]
fn checks_live_changes_once_and_rechecks_after_the_continuation() {
    for host in ["codex", "claude"] {
        let game = Game::new();
        game.init();
        let mut cmd = game.hook(host);
        let start = event(&mut cmd, game.submit());
        fs::write(
            game.root.join("MapleHarvest.luau"),
            "return {edited = true}",
        )
        .unwrap();
        let block = event(&mut cmd, game.stop(false));
        assert_eq!(block["decision"], "block", "{block}");
        assert!(block["reason"].as_str().unwrap().contains(task(&start)));
        assert!(
            block["reason"]
                .as_str()
                .unwrap()
                .contains("without explicit user authorization")
        );
        assert!(
            block["reason"].as_str().unwrap().contains("tests_missing"),
            "{block}"
        );
        warning(&event(&mut cmd, game.stop(true)), "tests_missing");
        // A new prompt must not request another continuation for the same edit.
        let repeat = event(&mut cmd, game.submit());
        assert_eq!(task(&start), task(&repeat));
        warning(&event(&mut cmd, game.stop(false)), "tests_missing");
        // A different open code can request a new, bounded follow-up.
        event(&mut cmd, game.submit());
        let inbox = game.root.join(".braindead/reports");
        fs::create_dir(&inbox).unwrap();
        let report = inbox.join("broken.json");
        fs::write(&report, "invalid").unwrap();
        let changed = event(&mut cmd, game.stop(false));
        assert_eq!(changed["decision"], "block", "{changed}");
        assert!(
            changed["reason"]
                .as_str()
                .unwrap()
                .contains("invalid_reports")
        );
        fs::remove_file(report).unwrap();
        fs::write(game.root.join("MapleHarvest.luau"), "return {}").unwrap();
        assert_eq!(event(&mut cmd, game.stop(true)), json!({}));
    }
}

#[test]
fn workflow_errors_warn_without_continuation_or_disclosure() {
    let game = Game::new();
    game.init();
    let mut cmd = game.hook("codex");
    event(&mut cmd, game.submit());
    let state = fs::read_dir(&game.home)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("workflow-")
        })
        .unwrap();
    fs::write(state.join("state-v1.json"), MESSAGE).unwrap();
    warning(&event(&mut cmd, game.stop(false)), "finish failed");
    warning(&event(&mut cmd, game.submit()), "begin failed");
    warning(&event(&mut cmd, game.stop(false)), "finish failed");
}

#[test]
fn previous_open_checks_are_private_advice_and_never_block_a_new_task() {
    let game = Game::new();
    game.init();
    let mut first = game.hook("codex");
    let mut second = game.hook("claude");
    let prior = event(&mut first, game.submit());
    fs::write(game.root.join("MapleHarvest.luau"), "return 2").unwrap();
    let current = event(&mut second, game.submit());
    assert!(!context(&current).contains("Private advisory"));
    let block = event(&mut first, game.stop(false));
    assert_eq!(block["decision"], "block");
    let next = event(&mut second, game.submit());
    let hint = context(&next);
    assert!(
        hint.contains("Open checks []. Private advisory from other tasks (count 1)"),
        "{hint}"
    );
    assert!(hint.contains("tests_missing"));
    assert!(!hint.contains(task(&prior)));
    assert_eq!(event(&mut second, game.stop(false)), json!({}));
}

#[test]
fn project_references_exclude_note_contents_and_private_ids() {
    let game = Game::new();
    game.init();
    let note = |scope: &str| {
        let out = game
            .command()
            .args([
                "save",
                "--scope",
                scope,
                "--kind",
                "rule",
                "--title",
                "MapleHarvest",
                "--text",
                "Never relay this text",
                "--path",
                "MapleHarvest.luau",
            ])
            .output()
            .unwrap();
        ok(out)["id"].as_str().unwrap().to_owned()
    };
    let project = note("project");
    let mut cmd = game.hook("claude");
    let reply = event(&mut cmd, game.submit());
    assert!(context(&reply).contains(&project), "{reply}");
    let private = note("private");
    let reply = event(&mut cmd, game.submit());
    assert!(!context(&reply).contains(&private));
    assert!(!context(&reply).contains("Never relay"));
    let mut prompt = game.submit();
    prompt["prompt"] = json!(format!("{PROMPT}{}", "界".repeat(900)));
    let reply = event(&mut cmd, prompt);
    assert_eq!(task(&reply).len(), 37);
    event(&mut cmd, game.stop(false));
    check_storage(&game.home);
    check_storage(&game.root);
}

#[test]
fn same_host_session_and_game_share_the_task_only_with_each_other() {
    let a = Game::new();
    let b = Game::new();
    a.init();
    b.init();
    let mut cmd = a.hook("codex");
    let first = event(&mut cmd, a.submit());
    let mut other = a.submit();
    other["session_id"] = json!("other");
    assert_ne!(task(&first), task(&event(&mut cmd, other)));
    assert_ne!(
        task(&first),
        task(&event(&mut a.hook("claude"), a.submit()))
    );
    assert_ne!(task(&first), task(&event(&mut b.hook("codex"), b.submit())));
    let mut wrong = b.stop(false);
    wrong["session_id"] = json!("never-started");
    let stop = event(&mut b.hook("codex"), wrong);
    assert!(
        stop["reason"]
            .as_str()
            .unwrap()
            .contains("missing_baseline")
    );
}

#[test]
fn rejects_unbound_games_and_mismatched_host_or_process_directories() {
    let a = Game::new();
    let b = Game::new();
    let mut cmd = a.hook("codex");
    let submit = serde_json::to_vec(&a.submit()).unwrap();
    rejected(send(&mut cmd, &submit));
    rejected(a.hook("claude").arg("--setup").output().unwrap());
    assert!(!a.root.join(".braindead").exists());
    a.init();
    b.init();
    rejected(
        a.command()
            .args(["hook", "--host", "codex", "--setup"])
            .output()
            .unwrap(),
    );
    rejected(
        a.command()
            .args(["--root", ".", "hook", "--host", "codex", "--setup"])
            .output()
            .unwrap(),
    );
    let mismatch = "configured game directory";
    warning(&event(&mut cmd, b.submit()), mismatch);
    warning(&event(&mut cmd, b.stop(false)), mismatch);
    warning(&event(cmd.current_dir(&b.root), a.submit()), mismatch);
    warning(&event(&mut cmd, a.stop(false)), mismatch);
    let child = a.root.join("nested");
    fs::create_dir(&child).unwrap();
    rejected(
        a.command()
            .arg("--root")
            .arg(&child)
            .args(["hook", "--host", "codex", "--setup"])
            .output()
            .unwrap(),
    );
    let mut nested = a.submit();
    nested["cwd"] = json!(child);
    fs::create_dir(child.join(".git")).unwrap();
    warning(&event(cmd.current_dir(&child), nested), mismatch);
    assert!(!a.home.exists());
    assert!(!b.home.exists());
}

#[test]
fn ordinary_subdirectories_keep_the_same_project_and_task() {
    let game = Game::new();
    game.init();
    let child = game.root.join("src");
    fs::create_dir(&child).unwrap();
    let mut cmd = game.hook("codex");
    let first = event(&mut cmd, game.submit());
    let mut nested = game.submit();
    nested["cwd"] = json!(child);
    let next = event(cmd.current_dir(&child), nested);
    assert_eq!(task(&first), task(&next));
    let mut stop = game.stop(false);
    stop["cwd"] = json!(child);
    assert_eq!(event(&mut cmd, stop), json!({}));
}

#[test]
fn malformed_or_unsupported_events_never_invoke_the_workflow() {
    let game = Game::new();
    game.init();
    let mut cmd = game.hook("claude");
    for (field, invalid) in [
        ("cwd", json!(".")),
        ("session_id", json!("../x")),
        ("hook_event_name", json!("PreToolUse")),
        ("prompt", json!({})),
        ("prompt", Value::Null),
        ("stop_hook_active", json!(false)),
    ] {
        let mut input = game.submit();
        input[field] = invalid;
        rejected(send(&mut cmd, &serde_json::to_vec(&input).unwrap()));
    }
    for value in [Value::Null, json!("false"), json!(1)] {
        let mut stop = game.stop(false);
        stop["stop_hook_active"] = value;
        rejected(send(&mut cmd, &serde_json::to_vec(&stop).unwrap()));
    }
    let duplicate = format!(
        r#"{{"session_id":"{SESSION}",{}"#,
        &game.submit().to_string()[1..]
    );
    rejected(send(&mut cmd, duplicate.as_bytes()));
    rejected(send(
        &mut cmd,
        &serde_json::to_vec(&json!([SESSION, game.root, "Stop", null, true])).unwrap(),
    ));
    rejected(send(&mut cmd, &vec![b' '; 1024 * 1024 + 1]));
    assert!(!game.home.exists());
}
