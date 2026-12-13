use serde_json::Value;
use std::{fs, path::Path, process::Command};

struct Game {
    root: std::path::PathBuf,
    home: std::path::PathBuf,
}

impl Game {
    fn new(base: &Path) -> Self {
        let game = Self {
            root: base.join("Game"),
            home: base.join("memory"),
        };
        fs::create_dir(&game.root).unwrap();
        game.run(&["init"]);
        game
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_braindead"))
            .env("BRAINDEAD_HOME", &self.home)
            .arg("--root")
            .arg(&self.root)
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("one JSON document")
    }

    fn save(&self, title: &str, text: &str) -> String {
        let v = self.run(&[
            "save", "--kind", "decision", "--title", title, "--text", text,
        ]);
        v["id"].as_str().unwrap().to_owned()
    }

    fn files(&self) -> Vec<(String, Vec<u8>)> {
        let dir = self.root.join(".braindead");
        let mut out = vec![];
        let mut stack = vec![dir];
        while let Some(d) = stack.pop() {
            for item in fs::read_dir(d).unwrap() {
                let p = item.unwrap().path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "json") {
                    out.push((p.display().to_string(), fs::read(&p).unwrap()));
                }
            }
        }
        out.sort();
        out
    }
}

fn ids(v: &Value) -> Vec<String> {
    let mut ids: Vec<String> = v["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    ids
}

#[test]
fn review_separates_conflicts_duplicates_and_unrelated_memories() {
    let tmp = tempfile::tempdir().unwrap();
    let game = Game::new(tmp.path());
    let on = game.save("Streaming", "StreamingEnabled is on for the race map.");
    let off = game.save(
        "Streaming off",
        "StreamingEnabled is not on for the race map.",
    );
    let eight = game.save("Player cap", "Max players per server is 8.");
    let twelve = game.save("Player cap raised", "Max players per server is 12.");
    let copy_a = game.save("Coins", "Save coins in ProfileStore on leave.");
    let copy_b = game.save("Coins again", "save coins in profilestore, on leave");
    game.save("Music", "Lobby music loops every 90 seconds.");
    let v = game.run(&["review"]);
    for key in ["conflicts", "duplicates", "stale", "dangling", "warnings"] {
        assert!(v[key].is_array(), "missing {key}");
    }
    let conflicts = v["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 2, "{conflicts:#?}");
    let mut found: Vec<(String, Vec<String>)> = conflicts
        .iter()
        .map(|c| (c["type"].as_str().unwrap().to_owned(), ids(c)))
        .collect();
    found.sort();
    let mut negation = vec![on, off];
    negation.sort();
    let mut numeric = vec![eight, twelve];
    numeric.sort();
    assert_eq!(
        found,
        [("negation".into(), negation), ("numeric".into(), numeric)]
    );
    assert!(
        conflicts
            .iter()
            .all(|c| !c["reason"].as_str().unwrap().is_empty())
    );
    let duplicates = v["duplicates"].as_array().unwrap();
    assert_eq!(duplicates.len(), 1);
    let mut copies = vec![copy_a, copy_b];
    copies.sort();
    assert_eq!(ids(&duplicates[0]), copies);
    assert_eq!(duplicates[0]["match"], "exact");
    assert!(copies.contains(&duplicates[0]["keep"].as_str().unwrap().to_owned()));
}

#[test]
fn review_reports_stale_sources_and_dangling_links() {
    let tmp = tempfile::tempdir().unwrap();
    let game = Game::new(tmp.path());
    fs::write(game.root.join("Shop.lua"), "return 1\n").unwrap();
    let linked = game.run(&[
        "save",
        "--kind",
        "fix",
        "--title",
        "Shop",
        "--text",
        "Receipt retried once",
        "--path",
        "Shop.lua",
    ])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let a = game.save("Door", "Doors open on touch.");
    let b = game.save("Gate", "Gates open with a key.");
    game.run(&["link", "--id", &a, "--other", &b]);
    game.run(&["delete", "--id", &b, "--yes"]);
    fs::write(game.root.join("Shop.lua"), "return 2\n").unwrap();
    let v = game.run(&["review", "--scope", "project"]);
    assert_eq!(v["stale"][0]["id"], linked);
    assert_eq!(v["stale"][0]["source_status"], "changed");
    assert_eq!(v["dangling"][0]["id"], a);
    assert_eq!(v["dangling"][0]["missing"], b);
}

#[test]
fn consolidate_never_changes_files_and_recall_hides_only_safe_copies() {
    let tmp = tempfile::tempdir().unwrap();
    let game = Game::new(tmp.path());
    let first = game.save("Coins", "Save coins on leave.");
    game.save("Coins", "Save coins on leave");
    game.save("Different title", "Save coins on leave");
    game.save("Pets", "Pets need a separate DataStore key.");
    game.run(&[
        "save",
        "--scope",
        "private",
        "--kind",
        "decision",
        "--title",
        "Coins",
        "--text",
        "Save coins on leave",
    ]);
    game.run(&["feedback", "--id", &first, "--vote", "helpful"]);
    let before = game.files();
    let dry = game.run(&["consolidate"]);
    assert_eq!(dry["changed"], 0);
    assert_eq!(dry["clusters"].as_array().unwrap().len(), 1);
    assert_eq!(dry["clusters"][0]["keep"], first);
    assert_eq!(game.run(&["list"])["total"], 5);
    assert_eq!(game.run(&["context"])["total"], 4);
    let search = game.run(&["search", "--query", "coins"]);
    assert_eq!(search["total"], 3);
    assert_eq!(search["results"][0]["id"], first);
    assert_eq!(game.files(), before);
}
