use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

struct Game(tempfile::TempDir);

fn success(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

impl Game {
    fn new() -> Self {
        let game = Self(tempfile::tempdir().unwrap());
        fs::create_dir(game.root()).unwrap();
        game.run(&["init"]);
        game
    }

    fn root(&self) -> PathBuf {
        self.0.path().join("game")
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_braindead"));
        cmd.current_dir(self.root())
            .env("BRAINDEAD_HOME", self.0.path().join("local"))
            .arg("--json")
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Value {
        success(self.cmd(args).output().unwrap())
    }

    fn reject(&self, args: &[&str]) -> String {
        let out = self.cmd(args).output().unwrap();
        assert!(!out.status.success(), "unexpected success: {args:?}");
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    fn save(&self, extra: &[&str]) -> String {
        let mut args = vec!["save", "--text", "Secret body marker"];
        args.extend_from_slice(extra);
        self.run(&args)["id"].as_str().unwrap().to_owned()
    }

    fn inspect(&self, extra: &[&str]) -> Value {
        let mut args = vec!["inspect"];
        args.extend_from_slice(extra);
        self.run(&args)
    }
}

fn ids(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn list_filters_page_and_hide_bodies() {
    let game = Game::new();
    fs::write(game.root().join("shop.luau"), "return 1\n").unwrap();
    fs::write(game.root().join("gone.luau"), "return 2\n").unwrap();
    let fix = game.save(&[
        "--kind",
        "decision",
        "--title",
        "Receipt retries",
        "--tags",
        "shop,Receipts",
        "--path",
        "shop.luau",
        "--scope",
        "project",
    ]);
    let gone = game.save(&[
        "--kind",
        "fix",
        "--title",
        "Old spawn fix",
        "--path",
        "gone.luau",
        "--scope",
        "project",
    ]);
    let rule = game.save(&[
        "--kind",
        "rule",
        "--title",
        "Server owns coins",
        "--scope",
        "project",
    ]);
    let mixed = game.save(&[
        "--kind",
        "task",
        "--title",
        "Mixed feedback",
        "--scope",
        "project",
    ]);
    let private = game.save(&[
        "--kind",
        "handoff",
        "--title",
        "Private shop note",
        "--scope",
        "private",
    ]);
    fs::remove_file(game.root().join("gone.luau")).unwrap();
    game.run(&["feedback", "--id", &rule, "--vote", "helpful"]);
    game.run(&["feedback", "--id", &mixed, "--vote", "helpful"]);
    game.run(&["feedback", "--id", &mixed, "--vote", "unhelpful"]);

    let all = game.inspect(&[]);
    assert_eq!(all["mode"], "list");
    assert_eq!(all["total"], 5);
    assert!(!all.to_string().contains("Secret body marker"), "{all}");
    let first = &all["entries"][0];
    for key in [
        "id",
        "scope",
        "kind",
        "title",
        "tags",
        "revision",
        "source_status",
        "vote",
        "links_in",
    ] {
        assert!(first.get(key).is_some(), "missing {key} in {first}");
    }
    assert!(first.get("text").is_none());

    // Tags are lowercased, prefixed and searchable like in the dashboard.
    let tagged = game.inspect(&["--query", "#receipts"]);
    assert_eq!(ids(&tagged, "entries"), std::slice::from_ref(&fix));
    assert_eq!(
        tagged["entries"][0]["tags"],
        serde_json::json!(["#receipts", "#shop"])
    );
    // Plain terms search the body too, without returning it.
    assert_eq!(game.inspect(&["--query", "body MARKER"])["total"], 5);
    assert_eq!(
        game.inspect(&["--query", "shop", "--scope", "private"])["total"],
        1
    );
    assert_eq!(
        ids(&game.inspect(&["--scope", "private"]), "entries"),
        [private]
    );

    assert_eq!(
        ids(&game.inspect(&["--kind", "rule"]), "entries"),
        std::slice::from_ref(&rule)
    );
    assert_eq!(
        ids(&game.inspect(&["--status", "unchanged"]), "entries"),
        std::slice::from_ref(&fix)
    );
    assert_eq!(
        ids(&game.inspect(&["--status", "unavailable"]), "entries"),
        [gone]
    );
    assert_eq!(game.inspect(&["--status", "unlinked"])["total"], 3);
    fs::write(game.root().join("shop.luau"), "return 3\n").unwrap();
    assert_eq!(
        ids(&game.inspect(&["--status", "changed"]), "entries"),
        [fix]
    );

    assert_eq!(
        ids(&game.inspect(&["--vote", "helpful"]), "entries"),
        [rule]
    );
    assert_eq!(ids(&game.inspect(&["--vote", "mixed"]), "entries"), [mixed]);
    assert_eq!(game.inspect(&["--vote", "unhelpful"])["total"], 0);
    assert_eq!(game.inspect(&["--vote", "unrated"])["total"], 3);

    let page = game.inspect(&["--limit", "2", "--offset", "1"]);
    assert_eq!(page["total"], 5);
    assert_eq!(page["returned"], 2);
    assert_eq!(page["next_offset"], 3);
    assert_eq!(ids(&page, "entries"), ids(&all, "entries")[1..3]);
    let tail = game.inspect(&["--limit", "2", "--offset", "4"]);
    assert_eq!(tail["returned"], 1);
    assert!(tail["next_offset"].is_null());

    game.reject(&["inspect", "--status", "stale"]);
    game.reject(&["inspect", "--vote", "reset"]);
    game.reject(&["inspect", "--kind", "idea"]);
    game.reject(&["inspect", "--limit", "0"]);
    assert_eq!(game.inspect(&["--limit", "50"])["limit"], 50);
    game.reject(&["inspect", "--limit", "51"]);
}

#[test]
fn neighbourhood_shows_edges_and_missing_targets_within_scope() {
    let game = Game::new();
    let focus = game.save(&[
        "--kind", "decision", "--title", "Focus", "--scope", "project",
    ]);
    let target = game.save(&["--kind", "fix", "--title", "Target", "--scope", "project"]);
    let doomed = game.save(&["--kind", "fix", "--title", "Doomed", "--scope", "project"]);
    let linker = game.save(&["--kind", "task", "--title", "Linker", "--scope", "project"]);
    let unrelated = game.save(&[
        "--kind",
        "task",
        "--title",
        "Unrelated",
        "--scope",
        "project",
    ]);
    let other = game.save(&["--kind", "rule", "--title", "Other", "--scope", "project"]);
    let private = game.save(&[
        "--kind", "handoff", "--title", "Private", "--scope", "private",
    ]);
    game.run(&["link", "--id", &focus, "--other", &target]);
    game.run(&["link", "--id", &focus, "--other", &doomed]);
    game.run(&["link", "--id", &linker, "--other", &focus]);
    game.run(&["link", "--id", &target, "--other", &focus]);
    // Dangling links elsewhere in the scope are not part of this neighbourhood.
    game.run(&["link", "--id", &unrelated, "--other", &other]);
    game.run(&["delete", "--id", &doomed, "--yes"]);
    game.run(&["delete", "--id", &other, "--yes"]);

    let v = game.inspect(&["--id", &focus]);
    assert_eq!(v["mode"], "neighbourhood");
    assert_eq!(v["scope"], "project");
    assert!(!v.to_string().contains("Secret body marker"), "{v}");
    assert_eq!(v["focus"]["id"], focus.as_str());
    assert!(v["focus"].get("text").is_none());
    assert!(v["focus"]["revision"].is_string());
    assert_eq!(v["focus"]["links_out"], 2);
    assert_eq!(v["focus"]["links_in"], 2);
    assert_eq!(v["focus"]["links_missing"], 1);
    assert_eq!(ids(&v, "outgoing"), std::slice::from_ref(&target));
    assert_eq!(v["outgoing"][0]["title"], "Target");
    assert!(v["outgoing"][0]["revision"].is_string());
    assert_eq!(v["missing"], serde_json::json!([doomed]));
    let mut incoming = ids(&v, "incoming");
    incoming.sort();
    let mut expected = vec![linker.clone(), target.clone()];
    expected.sort();
    assert_eq!(incoming, expected);
    assert_eq!(v["incoming_total"], 2);
    assert!(!v.to_string().contains(&private));
    assert!(v["warnings"].as_array().unwrap().is_empty(), "{v}");

    // A page of incoming edges keeps the complete outgoing list.
    let page = game.inspect(&["--id", &focus, "--limit", "1"]);
    assert_eq!(page["incoming"].as_array().unwrap().len(), 1);
    assert_eq!(page["incoming_total"], 2);
    assert_eq!(page["next_offset"], 1);
    assert_eq!(ids(&page, "outgoing"), [target]);
    let last = game.inspect(&["--id", &focus, "--limit", "1", "--offset", "1"]);
    assert_eq!(last["incoming_total"], 2);
    assert_eq!(last["incoming"].as_array().unwrap().len(), 1);
    assert_ne!(last["incoming"][0]["id"], page["incoming"][0]["id"]);
    assert_eq!(last["outgoing"], page["outgoing"]);
    assert!(last["next_offset"].is_null());

    assert_eq!(
        game.inspect(&["--id", &focus, "--scope", "project"])["focus"]["id"],
        focus.as_str()
    );
    game.reject(&["inspect", "--id", &focus, "--scope", "private"]);
    game.reject(&["inspect", "--id", &private, "--scope", "project"]);
    game.reject(&["inspect", "--id", &focus, "--query", "x"]);
    game.reject(&["inspect", "--id", &focus, "--vote", "helpful"]);
    game.reject(&["inspect", "--id", "p-0000000000000000"]);
    game.reject(&["inspect", "--id", "not-an-id"]);
}

#[test]
fn uninitialized_folder_sees_only_global_memories() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("plain");
    fs::create_dir(&root).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_braindead"))
            .current_dir(&root)
            .env("BRAINDEAD_HOME", dir.path().join("local"))
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    };
    let saved = success(run(&[
        "save",
        "--kind",
        "knowledge",
        "--title",
        "Global note",
        "--text",
        "Body",
    ]));
    let v = success(run(&["inspect"]));
    assert_eq!(v["ready"], false);
    assert_eq!(v["total"], 1);
    assert_eq!(v["entries"][0]["id"], saved["id"]);
    let detail = success(run(&["inspect", "--id", saved["id"].as_str().unwrap()]));
    assert_eq!(detail["scope"], "global");
    assert!(!run(&["inspect", "--scope", "project"]).status.success());
    assert!(
        !run(&["inspect", "--id", "p-0000000000000000"])
            .status
            .success()
    );
    assert!(!root.join(".braindead").exists());
}
