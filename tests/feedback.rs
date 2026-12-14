use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output, Stdio},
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

    fn entry(&self, id: &str) -> PathBuf {
        self.root()
            .join(".braindead/entries")
            .join(format!("{id}.json"))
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

    fn reject(&self, args: &[&str]) {
        let out = self.cmd(args).output().unwrap();
        assert!(!out.status.success(), "unexpected success: {args:?}");
    }

    fn save(&self, title: &str, scope: &str) -> String {
        self.run(&[
            "save",
            "--kind",
            "decision",
            "--title",
            title,
            "--text",
            "Tested with two players",
            "--scope",
            scope,
        ])["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

#[test]
fn legacy_memory_supports_feedback_without_changing_recency_or_losing_fields() {
    let g = Game::new();
    let id = "p-0000000000000001";
    let old = json!({
        "schema":1,"id":id,"scope":"project","kind":"fix","title":"Shop",
        "text":"Verify the receipt","tags":["shop"],"created":"2026-01-15T00:00:00Z",
        "updated":"2026-01-16T00:00:00Z"
    });
    fs::write(g.entry(id), old.to_string()).unwrap();
    let read = g.run(&["get", "--id", id]);
    assert_eq!(read["helpful"], 0);
    assert_eq!(read["unhelpful"], 0);
    assert_eq!(read["links"], json!([]));
    g.reject(&["feedback", "--id", id, "--vote", "invalid"]);
    g.run(&["feedback", "--id", id, "--vote", "helpful"]);
    let voted = g.run(&["feedback", "--id", id, "--vote", "unhelpful"]);
    assert_eq!(voted["helpful"], 1);
    assert_eq!(voted["unhelpful"], 1);
    assert_eq!(voted["updated"], old["updated"]);
    g.run(&["feedback", "--id", id, "--vote", "reset"]);
    let disk: Value = serde_json::from_slice(&fs::read(g.entry(id)).unwrap()).unwrap();
    assert_eq!(disk, old);
    g.run(&["feedback", "--id", id, "--vote", "helpful"]);
    let revision = g.run(&["inspect", "--scope", "project", "--id", id]);
    let resaved = g.run(&[
        "update",
        "--id",
        id,
        "--revision",
        revision["focus"]["revision"].as_str().unwrap(),
        "--title",
        "Shop",
        "--text",
        "Verify the receipt",
    ]);
    assert_eq!(resaved["helpful"], 1);
    let retagged = g.run(&[
        "update",
        "--id",
        id,
        "--tags",
        "purchase",
        "--text",
        "Verify the receipt",
    ]);
    assert_eq!(retagged["helpful"], 1);
    let edited = g.run(&["update", "--id", id, "--text", "Verify on the server"]);
    assert_eq!(edited["helpful"], 0);
    assert_eq!(edited["created"], old["created"]);
    assert_eq!(edited["tags"], json!(["purchase"]));
}

#[test]
fn links_are_directed_idempotent_and_can_be_removed_after_target_deletion() {
    let g = Game::new();
    let a = g.save("Shop", "project");
    let b = g.save("Receipt", "project");
    let personal = g.save("Personal", "private");
    let lesson = g.save("Rule", "global");
    for rejected in [
        &a[..],
        &personal,
        &lesson,
        "p-0000000000000000",
        "../invalid",
    ] {
        g.reject(&["link", "--id", &a, "--other", rejected]);
    }
    let old = g.run(&["feedback", "--id", &a, "--vote", "helpful"]);
    for _ in 0..2 {
        let linked = g.run(&["link", "--id", &a, "--other", &b]);
        assert_eq!(linked["links"], json!([b]));
        assert_eq!(linked["helpful"], 1);
        assert_eq!(linked["updated"], old["updated"]);
    }
    assert_eq!(g.run(&["get", "--id", &b])["links"], json!([]));
    let revised = g.run(&["update", "--id", &a, "--title", "Shop rules"]);
    assert_eq!(revised["links"], json!([b]));
    assert_eq!(revised["helpful"], 0);
    g.run(&["delete", "--id", &b, "--yes"]);
    let warnings = g.run(&["doctor"])["warnings"].to_string();
    assert!(warnings.contains(&a) && warnings.contains(&b));
    for _ in 0..2 {
        let unlinked = g.run(&["unlink", "--id", &a, "--other", &b]);
        assert_eq!(unlinked["links"], json!([]));
    }
    assert_eq!(g.run(&["doctor"])["warnings"], json!([]));
    assert!(!fs::read_to_string(g.entry(&a)).unwrap().contains(&personal));
}

#[test]
fn concurrent_feedback_is_counted_and_saturates() {
    let g = Game::new();
    let a = g.save("Retry", "project");
    let mut entry: Value = serde_json::from_slice(&fs::read(g.entry(&a)).unwrap()).unwrap();
    entry["unhelpful"] = json!(u32::MAX);
    fs::write(g.entry(&a), entry.to_string()).unwrap();
    let processes: Vec<_> = ["helpful", "unhelpful", "helpful", "helpful"]
        .into_iter()
        .map(|vote| {
            g.cmd(&["feedback", "--id", &a, "--vote", vote])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for process in processes {
        success(process.wait_with_output().unwrap());
    }
    let checked = g.run(&["get", "--id", &a]);
    assert_eq!(checked["helpful"], 3);
    assert_eq!(checked["unhelpful"], u32::MAX);
}

#[test]
fn link_limit_and_scope_apply_to_imported_json_too() {
    let g = Game::new();
    let id = g.save("Shop", "project");
    let target = g.save("Receipt", "project");
    let path = g.entry(&id);
    let mut entry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let links: Vec<_> = (0..32).map(|i| format!("p-{i:016x}")).collect();
    entry["links"] = json!(links);
    fs::write(&path, entry.to_string()).unwrap();
    assert_eq!(g.run(&["get", "--id", &id])["links"], json!(links));
    g.reject(&["link", "--id", &id, "--other", &target]);
    for invalid in [
        json!([id]),
        json!([target, target]),
        json!(["l-0000000000000001"]),
        json!(["../escape"]),
    ] {
        entry["links"] = invalid;
        fs::write(&path, entry.to_string()).unwrap();
        g.reject(&["get", "--id", &id]);
    }
}
