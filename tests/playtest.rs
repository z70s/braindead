use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

struct Game(TempDir);

impl Game {
    fn new() -> Self {
        let game = Self(tempfile::tempdir().unwrap());
        std::fs::create_dir(game.0.path().join("game")).unwrap();
        game
    }

    fn command(&self, name: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_braindead"));
        cmd.env("BRAINDEAD_HOME", self.0.path().join("local"))
            .arg("--root")
            .arg(self.0.path().join("game"))
            .args(["--json", name]);
        cmd
    }

    fn init(&self) {
        assert!(self.command("init").output().unwrap().status.success());
    }

    fn import(&self, report: Value) -> Output {
        let mut proc = self
            .command("learn")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        proc.stdin
            .take()
            .unwrap()
            .write_all(report.to_string().as_bytes())
            .unwrap();
        proc.wait_with_output().unwrap()
    }

    fn learn(&self, report: Value) -> Value {
        let output = self.import(report);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn list(&self) -> Value {
        let output = self.command("list").output().unwrap();
        assert!(output.status.success());
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn linked_note(&self) -> String {
        std::fs::write(self.0.path().join("game/Shop.luau"), "return 1").unwrap();
        let out = self
            .command("save")
            .args([
                "--kind",
                "fix",
                "--title",
                "Shop",
                "--text",
                "Original",
                "--path",
                "Shop.luau",
            ])
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

#[test]
fn import_is_offline_and_passes_never_promote_console_chatter() {
    let game = Game::new();
    assert!(!game.import(json!({"ok":true})).status.success());
    game.init();
    let report = json!({
        "ok":true, "until":{"ok":true}, "untilConsole":{"matched":true},
        "stopped":true, "clientResult":"PRIVATE_RAW", "result":17,
        "console":[{"message":"PRIVATE_RAW Infinite yield possible on WaitForChild"}],
        "consoleErrors":{"server":{"entries":[]},"clients":[{"entries":[]}]}
    });
    let result = game.learn(report.clone());
    assert_eq!(result["outcome"], "passed");
    assert_eq!(result["summary"]["kind"], "playtest");
    assert_eq!(result["summary"]["scope"], "private");
    assert_eq!(result["lessons"], json!([]));
    assert_ne!(result["summary"]["id"], game.learn(report)["summary"]["id"]);
    let list = game.list();
    assert_eq!(list["total"], 2);
    assert!(!list.to_string().contains("PRIVATE_RAW"));
}

#[test]
fn console_errors_override_success_and_produce_only_reusable_templates() {
    let game = Game::new();
    game.init();
    let report = json!({
        "ok":true, "stopped":true, "code":"PRIVATE_RAW",
        "consoleErrors":{
            "server":{"entries":[{"message":"DataStore request was added to queue PRIVATE_RAW"}]},
            "clients":[{"entries":[{"message":"PRIVATE_RAW is not a valid member of Workspace"},
                {"message":"Infinite yield possible on WaitForChild PRIVATE_RAW"}]}]
        }
    });
    let result = game.learn(report.clone());
    assert_eq!(result["outcome"], "failed");
    let lessons = result["lessons"].as_array().unwrap();
    assert_eq!(lessons.len(), 2);
    for entry in lessons {
        assert_eq!(entry["scope"], "global");
        assert_eq!(entry["kind"], "knowledge");
        assert!(entry["text"].as_str().unwrap().contains("Unverified"));
    }
    game.learn(report);
    let list = game.list();
    assert_eq!(list["total"], 4, "two summaries and two distinct lessons");
    assert!(!list.to_string().contains("PRIVATE_RAW"));
}

#[test]
fn failed_checks_override_ok_without_fabricating_a_diagnosis() {
    let game = Game::new();
    game.init();
    for report in [
        json!({"passed":false}),
        json!({"ok":true, "untilConsole":{"timedOut":true}}),
        json!({"ok":true, "until":{"ok":false}}),
        json!({"ok":true, "clientUntil":{"ok":false}}),
        json!({"ok":true, "result":{"passed":false}}),
        json!({"ok":true, "clientResult":false}),
        json!({"ok":true, "stopped":{"error":"PRIVATE_RAW"}}),
        json!({"ok":true, "errors":["PRIVATE_RAW"]}),
    ] {
        let result = game.learn(report);
        assert_eq!(result["outcome"], "failed");
        assert_eq!(result["lessons"], json!([]));
    }
    let denied = game.learn(
        json!({"ok":false,"error":"DataStoreService: StudioAccessToApisNotAllowed PRIVATE_RAW"}),
    );
    assert_eq!(denied["lessons"].as_array().unwrap().len(), 1);
    assert!(!game.list().to_string().contains("PRIVATE_RAW"));
}

#[test]
fn invalid_reports_leave_storage_untouched() {
    let game = Game::new();
    game.init();
    for report in [
        json!({}),
        json!({"command":"rbx test"}),
        json!([]),
        json!({"ok":"true"}),
        json!({"ok":true,"until":{}}),
        json!({"ok":true,"consoleErrors":{"server":"bad"}}),
    ] {
        assert!(!game.import(report).status.success());
    }
    assert_eq!(game.list()["total"], 0);
}

#[test]
fn missing_and_stale_verify_targets_are_rejected_before_resolving_renium() {
    let game = Game::new();
    game.init();
    let id = game.linked_note();
    std::fs::write(game.0.path().join("game/Shop.luau"), "return 2").unwrap();
    for (target, reason) in [
        ("p-0000000000000000", "Cannot verify requested memory"),
        (id.as_str(), "source changed"),
    ] {
        let out = game
            .command("test")
            .env("PATH", "")
            .args(["--verify", target, "--", "--until", "shared.Ready"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(reason),
            "{out:?}"
        );
    }
    let list = game.list();
    assert_eq!(list["total"], 1);
    assert_eq!(list["results"][0]["helpful"], 0);
}

#[cfg(unix)]
#[test]
fn explicit_verification_votes_once_unless_check_or_memory_changed() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let game = Game::new();
    game.init();
    let id = game.linked_note();
    let bin = game.0.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let stub = bin.join("rbx");
    fs::write(
        &stub,
        r#"#!/bin/sh
[ "$#" = 5 ] && [ "$4" = "--until" ] && [ "$5" = "shared.Ready" ] || exit 99
case "$CASE" in
    skipped) printf '{"ok":true}'; exit 0 ;;
    error) printf '{"ok":true,"until":{"ok":true},"errors":["failure"]}'; exit 0 ;;
    changed) "$CLI" update --id "$NOTE" --text "Edited" >/dev/null || exit 98 ;;
    stale) printf 'return 2' > Shop.luau ;;
esac
printf '{"ok":true,"until":{"ok":true},"clientUntil":{"ok":true}}'
if [ "$CASE" = nonzero ]; then exit 7; fi
exit 0
"#,
    )
    .unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let run = |case: &str| {
        let out = game
            .command("test")
            .env("PATH", &bin)
            .env("CASE", case)
            .env("CLI", env!("CARGO_BIN_EXE_braindead"))
            .env("NOTE", &id)
            .args(["--verify", &id, "--", "--until", "shared.Ready"])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(if case == "nonzero" { 7 } else { 0 }),
            "{out:?}"
        );
        let expected = if case == "pass" {
            "one helpful vote"
        } else {
            "no vote"
        };
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(expected),
            "{out:?}"
        );
        let view = game.command("get").args(["--id", &id]).output().unwrap();
        let note: Value = serde_json::from_slice(&view.stdout).unwrap();
        assert_eq!(note["unhelpful"], 0);
        assert_eq!(note["helpful"], if case == "pass" { 1 } else { 0 });
    };
    for case in ["skipped", "error", "nonzero", "changed", "stale"] {
        run(case);
    }
    fs::write(game.0.path().join("game/Shop.luau"), "return 1").unwrap();
    run("pass");
}

#[cfg(unix)]
#[test]
fn wrapper_forwards_literal_flags_and_status_using_only_a_trusted_stub() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let game = Game::new();
    game.init();
    let root = game.0.path().join("game");
    let bin = game.0.path().join("bin");
    fs::create_dir(&bin).unwrap();
    for (dir, script) in [
        (&root, "#!/bin/sh\nexit 99\n"),
        (
            &bin,
            r#"#!/bin/sh
[ "$1" = "--output-mode" ] && [ "$2" = "json" ] && [ "$3" = "test" ] || exit 98
[ "$4" = "--until" ] && [ "$5" = 'PRIVATE_RAW $(exit 91)' ] || exit 97
[ -d .braindead ] || exit 96
printf '{"ok":true}'
printf 'PRIVATE_RAW' >&2
exit 7
"#,
        ),
    ] {
        fs::write(dir.join("rbx"), script).unwrap();
        fs::set_permissions(dir.join("rbx"), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = game
        .command("test")
        .env("PATH", std::env::join_paths([root, bin]).unwrap())
        .args(["--", "--until", "PRIVATE_RAW $(exit 91)"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(out.stdout, br#"{"ok":true}"#);
    assert_eq!(out.stderr, b"PRIVATE_RAW");
    let list = game.list();
    assert_eq!(list["total"], 1);
    assert!(
        list["results"][0]["title"]
            .as_str()
            .unwrap()
            .contains("failed")
    );
    assert!(!list.to_string().contains("PRIVATE_RAW"));
}

#[test]
fn studio_console_types_override_a_successful_wait() {
    let game = Game::new();
    game.init();
    for channel in ["console", "clientConsole"] {
        let mut report = json!({"ok":true,"until":{"ok":true}});
        report[channel] =
            json!([{"type":"MessageError","message":"raw_private_error","level":"info"}]);
        let result = game.learn(report);
        assert_eq!(result["outcome"], "failed", "{result}");
        assert!(!game.list().to_string().contains("raw_private_error"));
    }
    let warning =
        game.learn(json!({"ok":true,"console":[{"type":"MessageWarning","message":"warmup"}]}));
    assert_eq!(warning["outcome"], "passed");
}

#[test]
fn capture_does_not_override_result_options() {
    let game = Game::new();
    game.init();
    for param in ["--result=custom", "--client-result"] {
        let out = game
            .command("test")
            .env("PATH", "")
            .args(["--trace", "--", param])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("supplies both result flags"));
    }
}
