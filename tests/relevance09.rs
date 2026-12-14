//! Public CLI checks for staged recall. Every source and note is synthetic.
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};

struct Game(tempfile::TempDir);

impl Game {
    fn new() -> Self {
        let game = Self(tempfile::tempdir().unwrap());
        fs::create_dir(game.root()).unwrap();
        fs::write(game.root().join("default.project.json"), r#"{"name":"Sample","tree":{"$className":"DataModel","ServerScriptService":{"$path":"src"}}}"#).unwrap();
        fs::create_dir(game.root().join("src")).unwrap();
        game.run(&["init"]);
        game
    }

    fn root(&self) -> PathBuf {
        self.0.path().join("game")
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_braindead"))
            .current_dir(self.root())
            .env("BRAINDEAD_HOME", self.0.path().join("home"))
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?} {out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

fn within(value: &Value, budget: usize) {
    let bytes = serde_json::to_vec(value).unwrap().len();
    assert!(bytes <= budget * 3, "{bytes} bytes: {value}");
    assert_eq!(value["estimated_tokens"], bytes.div_ceil(3));
}

#[test]
fn staged_hits_preserve_staleness_and_avoid_known_records() {
    let game = Game::new();
    let path = "src/Altitude.luau";
    game.run(&[
        "save",
        "--scope",
        "project",
        "--kind",
        "rule",
        "--title",
        "Altitude compass",
        "--text",
        "Use the last reliable altitude reading.",
    ]);
    fs::write(game.root().join(path), "return {}").unwrap();
    let note = game.run(&[
        "save",
        "--scope",
        "project",
        "--kind",
        "rule",
        "--path",
        path,
        "--title",
        "Altitude beacon",
        "--text",
        "Only update altitude while the beacon is active.",
    ]);
    let id = note["id"].as_str().unwrap();
    fs::write(game.root().join(path), "return { updated = true }").unwrap();
    let full = game.run(&["search", "--query", "altitude beacon"]);
    assert_eq!(
        full,
        game.run(&["search", "--query", "altitude beacon", "--detail", "full"])
    );
    assert!(full["results"][0]["match_reasons"].is_array());
    let ids = game.run(&["search", "--query", "altitude beacon", "--detail", "ids"]);
    assert_eq!(
        ids["results"][0],
        json!({"id":id,"source_status":"changed"})
    );
    let compact = game.run(&[
        "search",
        "--query",
        "altitude beacon",
        "--detail",
        "compact",
        "--budget",
        "300",
    ]);
    within(&compact, 300);
    let first = &compact["results"][0];
    assert_eq!(first["id"], id);
    assert_eq!(first["path"], path);
    assert_eq!(first["source_status"], "changed");
    assert!(first["text"].is_string() && first.get("match_reasons").is_none());
    for (command, key) in [("search", "results"), ("brief", "memories")] {
        let result = game.run(&[
            command, "--query", "altitude", "--known", id, "--limit", "1",
        ]);
        assert_eq!(result[key].as_array().unwrap().len(), 1);
        assert_ne!(result[key][0]["id"], id);
        assert!(!result.to_string().contains(id));
    }
    let negative = game.run(&[
        "search",
        "--query",
        "unrelated desert altitude snowfall",
        "--detail",
        "compact",
    ]);
    assert_eq!(negative["results"], json!([]));
    assert_eq!(negative["total"], 0);
}

#[test]
fn one_code_location_is_attached_to_the_rule_once() {
    let game = Game::new();
    let path = "src/Relays.luau";
    fs::write(
        game.root().join(path),
        "local Relays = {}\nfunction Relays.rebroadcast() end\nreturn Relays\n",
    )
    .unwrap();
    game.run(&[
        "save",
        "--scope",
        "project",
        "--kind",
        "rule",
        "--title",
        "Rebroadcast",
        "--text",
        "Rebroadcast exactly once.",
        "--path",
        path,
    ]);
    let result = game.run(&["brief", "--query", "rebroadcast"]);
    assert_eq!(result["memories"][0]["path"], path);
    assert_eq!(result["memories"][0]["line"], 2);
    assert_eq!(result.to_string().matches(path).count(), 1);
    let targeted = game.run(&["brief", "--path", path, "--query", "rebroadcast"]);
    assert_eq!(targeted["files"][0]["line"], 2);
}

#[test]
fn budgets_cover_all_escaped_bytes_and_pagination_makes_progress() {
    let game = Game::new();
    fs::write(game.root().join("src/Beacon.luau"), "return {}").unwrap();
    for i in 0..10 {
        fs::write(
            game.root().join(format!("src/Observer{i}.luau")),
            "return require(script.Parent.Beacon)",
        )
        .unwrap();
    }
    for i in 0..4 {
        game.run(&[
            "save",
            "--kind",
            "rule",
            "--scope",
            "project",
            "--title",
            &format!("Orbit {i}"),
            "--text",
            &format!("Orbit {i}: {}", "🌙\\\"".repeat(90)),
        ]);
    }
    for (command, section, filter) in [
        ("graph", "edges", ["--path", "src/Beacon.luau"]),
        ("impact", "impact", ["--path", "src/Beacon.luau"]),
        ("code", "files", ["--query", "Observer"]),
        ("search", "results", ["--query", "Orbit"]),
    ] {
        let first = game.run(&[command, filter[0], filter[1], "--budget", "128"]);
        within(&first, 128);
        assert!(first["total"].as_u64().unwrap() >= 4, "{first}");
        assert_eq!(first["partial"], true, "{first}");
        let count = first[section].as_array().unwrap().len();
        assert!(count > 0, "{first}");
        assert_eq!(first["next_offset"], count);
        let next = game.run(&[
            command,
            filter[0],
            filter[1],
            "--budget",
            "128",
            "--offset",
            &count.to_string(),
        ]);
        within(&next, 128);
        assert_ne!(first[section][0], next[section][0]);
    }
}
