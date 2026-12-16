//! Contract checks for processes sharing an isolated game and local memory.
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Output, Stdio},
};

struct Game {
    root: tempfile::TempDir,
    home: tempfile::TempDir,
}

impl Game {
    fn new() -> Self {
        let game = Self {
            root: tempfile::tempdir().unwrap(),
            home: tempfile::tempdir().unwrap(),
        };
        game.json(&["init"]);
        game
    }

    fn process(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_braindead"));
        cmd.env("BRAINDEAD_HOME", self.home.path())
            .current_dir(self.root.path());
        cmd
    }

    fn cli(&self, args: &[&str]) -> Output {
        self.process()
            .arg("--root")
            .arg(self.root.path())
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.cli(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).expect("one JSON document on stdout")
    }

    fn error(&self, args: &[&str], code: &str) {
        let out = self.cli(args);
        assert!(!out.status.success(), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
        let err: Value = serde_json::from_slice(&out.stderr).expect("one JSON error on stderr");
        assert_eq!(err["code"], code, "{args:?}: {err}");
        assert!(
            err["message"].as_str().is_some_and(|s| !s.is_empty()),
            "{err}"
        );
    }

    fn plugin_reply(&self, command: &str, arguments: Value) -> Value {
        let mut child = self
            .process()
            .arg("plugin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let request = json!({
            "protocol":1, "command":command, "arguments":arguments,
            "context":{"workspace":self.root.path()}
        });
        writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
        let out = child.wait_with_output().unwrap();
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(reply["protocol"], 1);
        assert_eq!(reply["ok"], out.status.success(), "{command}: {reply}");
        reply
    }

    fn plugin(&self, command: &str, arguments: Value) -> Value {
        let reply = self.plugin_reply(command, arguments);
        assert_eq!(reply["ok"], true, "{reply}");
        reply["result"].clone()
    }

    fn plugin_error(&self, command: &str, arguments: Value, code: &str) -> Value {
        let reply = self.plugin_reply(command, arguments);
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(reply["code"], code, "{reply}");
        assert!(reply["error"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(reply.get("result").is_none());
        reply
    }
}

#[test]
fn json_errors_use_stderr_for_argument_validation_lookup_and_domain_errors() {
    let game = Game::new();
    game.error(&["inspect", "--vote", "reset"], "invalid_arguments");
    game.error(&["get", "--id", "p-0000000000000000"], "not_found");
    game.error(&["list", "--limit", "51"], "request_failed");
}

#[test]
fn cli_conflict_preserves_the_plugin_edit_and_allows_a_fresh_revision() {
    let game = Game::new();
    let saved = game.json(&[
        "save",
        "--kind",
        "decision",
        "--title",
        "Wallet",
        "--text",
        "Start at 50 coins.",
    ]);
    let id = saved["id"].as_str().unwrap();
    let before = game.json(&["inspect", "--id", id]);
    let stale = before["focus"]["revision"].as_str().unwrap();
    assert_eq!(saved["updated"], stale);
    let edit = game.plugin(
        "update",
        json!({
            "id":id, "revision":stale, "text":"Start at 100 coins."
        }),
    );
    assert_ne!(edit["updated"], stale);
    game.error(
        &[
            "update",
            "--id",
            id,
            "--revision",
            stale,
            "--text",
            "Overwrite",
        ],
        "revision_conflict",
    );
    let latest = game.json(&["get", "--id", id]);
    assert_eq!(latest["text"], "Start at 100 coins.");
    assert_eq!(latest["updated"], edit["updated"]);
    let fresh = latest["updated"].as_str().unwrap();
    let changed = game.json(&[
        "update",
        "--id",
        id,
        "--revision",
        fresh,
        "--title",
        "Initial balance",
    ]);
    assert_eq!(changed["title"], "Initial balance");
    assert_eq!(changed["text"], latest["text"]);
    game.plugin_error(
        "update",
        json!({"id":id,"revision":fresh,"title":"Overwritten title"}),
        "revision_conflict",
    );
    assert_eq!(game.json(&["get", "--id", id]), changed);
}

#[test]
fn rejected_cross_scope_access_does_not_expose_notes_or_add_links() {
    let game = Game::new();
    let mut ids = Vec::new();
    for (scope, title) in [
        ("project", "Shared policy"),
        ("private", "Confidential experiment"),
        ("global", "Personal convention"),
    ] {
        let note = game.plugin(
            "save",
            json!({
                "scope":scope, "kind":"decision", "title":title, "text":"Hidden details"
            }),
        );
        ids.push(note["id"].as_str().unwrap().to_owned());
    }
    let project = &ids[0];
    game.error(
        &[
            "inspect",
            "--scope",
            "project",
            "--id",
            "l-0000000000000000",
        ],
        "request_failed",
    );
    game.plugin_error(
        "get",
        json!({"id":ids[1],"scope":"project"}),
        "request_failed",
    );
    game.plugin_error("timeline", json!({"scope":"project"}), "request_failed");
    game.plugin_error("architecture", json!({"scope":"private"}), "request_failed");
    for other in &ids[1..] {
        game.error(
            &["link", "--id", project, "--other", other],
            "request_failed",
        );
        game.plugin_error(
            "link",
            json!({"id":other,"other":project}),
            "request_failed",
        );
        let denied = game.plugin_error(
            "inspect",
            json!({"id":other,"scope":"project"}),
            "request_failed",
        );
        let message = denied["error"].as_str().unwrap();
        for excluded in [
            "Confidential experiment",
            "Personal convention",
            "Hidden details",
        ] {
            assert!(!message.contains(excluded), "{denied}");
        }
    }
    let graph = game.json(&["inspect", "--scope", "project", "--id", project]);
    assert_eq!(graph["outgoing"], json!([]));
    assert_eq!(graph["incoming_total"], 0);
    assert_eq!(graph["missing"], json!([]));
    for id in &ids[1..] {
        assert!(!graph.to_string().contains(id.as_str()));
    }
}

#[test]
fn plugin_and_cli_agree_on_scoped_filters_and_budgeted_context() {
    let game = Game::new();
    let project = game.json(&[
        "save",
        "--kind",
        "decision",
        "--title",
        "Wallet",
        "--text",
        "Use integer coins.",
        "--tags",
        "economy",
    ]);
    for (scope, kind) in [("private", "decision"), ("project", "task")] {
        game.json(&[
            "save",
            "--scope",
            scope,
            "--kind",
            kind,
            "--title",
            "Other",
            "--text",
            "Excluded note",
            "--tags",
            "economy",
        ]);
    }
    let args = ["--kind", "decision", "--scope", "project"];
    let scoped = json!({"kind":"decision","scope":"project"});
    let list = game.json(&[&["list"][..], &args].concat());
    assert_eq!(list["total"], 1);
    assert_eq!(list["results"][0]["id"], project["id"]);
    assert_eq!(game.plugin("list", scoped.clone()), list);

    let inspect = game.json(&[&["inspect", "--query", "#economy"][..], &args].concat());
    assert_eq!(inspect["total"], 1);
    assert_eq!(inspect["entries"][0]["id"], project["id"]);
    let mut filters = scoped.clone();
    filters["query"] = json!("#economy");
    assert_eq!(game.plugin("inspect", filters), inspect);
    for name in ["context", "brief"] {
        let brief = game.json(&[&[name, "--budget", "400"][..], &args].concat());
        assert_eq!(brief["memories"].as_array().unwrap().len(), 1, "{brief}");
        assert_eq!(brief["memories"][0]["id"], project["id"]);
        assert!(!brief.to_string().contains("Excluded note"));
        assert!(serde_json::to_vec(&brief).unwrap().len() <= 1200);
        let mut query = scoped.clone();
        query["budget"] = json!(400);
        assert_eq!(game.plugin(name, query), brief);
    }
}

#[test]
fn malformed_hook_arguments_are_nonblocking_only_for_hook() {
    let game = Game::new();
    for args in [
        &["hook"][..],
        &["--json", "hook", "--host", "unknown"],
        &["--root=game", "hook", "--host", "claude", "--typo"],
        &["--root", "game", "--json", "hook", "--host"],
    ] {
        let out = game.process().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(out.stdout.is_empty());
        let error: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(error["code"], "invalid_arguments");
    }
    for args in [
        &["--root", "hook", "sync", "--typo"][..],
        &["begin", "--query", "hook", "--typo"],
    ] {
        let out = game.process().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn removed_dashboard_command_is_a_json_usage_error() {
    let game = Game::new();
    // --help also keeps a reintroduced command from starting a server in CI.
    game.error(&["dashboard", "--help"], "invalid_arguments");
}

#[test]
fn setup_requires_an_explicit_host_root_and_compatible_actions() {
    let game = Game::new();
    for args in [
        &["setup"][..],
        &["setup", "--host", "other"],
        &["setup", "--host", "codex", "--apply", "--remove"],
        &["setup", "--host", "claude", "--apply", "--status"],
        &["setup", "--host", "claude", "--status", "--remove"],
        &["setup", "--host", "codex", "--status", "--agents"],
        &["setup", "--host", "codex", "--remove", "--agents"],
    ] {
        game.error(args, "invalid_arguments");
    }
    for extra in [&[][..], &["--root", "."]] {
        let out = game
            .process()
            .args(extra)
            .args(["setup", "--host", "codex", "--apply"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["code"], "request_failed");
        assert!(err["message"].as_str().unwrap().contains("absolute --root"));
    }
    for name in [".claude", ".codex", "AGENTS.md", "CLAUDE.md"] {
        assert!(!game.root.path().join(name).exists());
    }
}

#[test]
fn default_data_output_matches_compact_json() {
    let game = Game::new();
    let run = |args: &[&str]| {
        let out = game.process().args(args).output().unwrap();
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "{args:?}: {out:?}"
        );
        let expected = game.json(args);
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("{expected}\n")
        );
        expected
    };
    assert_eq!(run(&["init"])["next"], "braindead brief");
    let saved = game.json(&[
        "save",
        "--kind",
        "decision",
        "--title",
        "Wallet",
        "--text",
        "Use integer coins.",
    ]);
    assert_eq!(run(&["doctor"])["next"], "braindead brief");
    for args in [
        &["list"][..],
        &["search", "--query", "coins"],
        &["context", "--query", "coins"],
    ] {
        let page = run(args);
        assert_eq!(page["results"][0]["id"], saved["id"]);
        assert_eq!(page["results"][0]["updated"], saved["updated"]);
        assert_eq!(page["warnings"], json!([]));
    }
}

#[test]
fn default_errors_are_json_but_help_and_version_remain_text() {
    let game = Game::new();
    for (args, code, exit, hint) in [
        (&[][..], "invalid_arguments", 2, "--help"),
        (&["--json"], "invalid_arguments", 2, "--help"),
        (&["get"], "invalid_arguments", 2, "--id"),
        (&["get", "--id", "p-0000000000000000"], "not_found", 1, ""),
    ] {
        let out = game.process().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(exit), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty());
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["code"], code, "{err}");
        let message = err["message"].as_str().unwrap();
        assert!(!message.is_empty() && message.contains(hint), "{err}");
    }
    for (flag, expected) in [
        ("--help", "Usage:"),
        ("--version", env!("CARGO_PKG_VERSION")),
    ] {
        let out = game.process().arg(flag).output().unwrap();
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        assert!(String::from_utf8(out.stdout).unwrap().contains(expected));
    }
}
