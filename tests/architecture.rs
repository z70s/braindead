//! Agent-facing architecture queries against isolated files and memory scopes.
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

const MODEL: &str = "src/Model.luau";

struct Game(tempfile::TempDir);

impl Game {
    fn new() -> Self {
        let g = Self(tempfile::tempdir().unwrap());
        fs::create_dir_all(g.root().join("src")).unwrap();
        fs::write(g.root().join("default.project.json"), "{}").unwrap();
        for (path, body) in [
            ("src/Leaf.luau", "return 1"),
            (
                MODEL,
                "local leaf = require(script.Parent.Leaf)\nlocal extra = require(pick())\nlocal Model = {}\nfunction Model.fulfillParcel() return 'SecretBodyMarker' end\nreturn Model",
            ),
            ("src/Consumer.luau", "return require(script.Parent.Model)"),
            (
                "src/Shop.server.luau",
                "local shop = require(script.Parent.Consumer)",
            ),
            ("src/Grüße + #1.luau", "return 42"),
        ] {
            fs::write(g.root().join(path), body).unwrap();
        }
        g.run(&["init"]);
        g
    }

    fn root(&self) -> PathBuf {
        self.0.path().join("game")
    }

    fn output(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_braindead"))
            .current_dir(self.root())
            .env("BRAINDEAD_HOME", self.0.path().join("home"))
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = self.output(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

#[test]
fn focused_graph_distinguishes_transitive_impact_and_unknown_targets_from_clipping() {
    let g = Game::new();
    let full = g.run(&["architecture", "--path", MODEL]);
    assert_eq!(full["total"], 5);
    assert_eq!(full["matched_total"], 4);
    assert_eq!(full["nodes"][0]["path"], MODEL);
    assert_eq!(full["edge_total"], 4);
    assert_eq!(full["uncertain_edges"], 1);
    assert_eq!(full["impact_total"], 2);
    assert_eq!(full["impact"][0]["path"], "src/Consumer.luau");
    assert_eq!(full["impact"][1]["path"], "src/Shop.server.luau");
    assert_eq!(full["impact"][1]["depth"], 2);
    assert_eq!(full["truncated"], false);
    assert!(
        full["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| { e["from"] == MODEL && e["to"].is_null() && e["confidence"] == "dynamic" })
    );
    let single = g.run(&["architecture", "--path", MODEL, "--limit", "1"]);
    assert_eq!(single["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(single["truncated"], true);
    for key in [
        "matched_total",
        "impact_total",
        "edge_total",
        "uncertain_edges",
    ] {
        assert_eq!(single[key], full[key]);
    }
    assert_eq!(single["impact"], json!([]));
    let kept = single["edges"].as_array().unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["confidence"], "dynamic");
    assert!(kept[0]["to"].is_null());
    let ranked = g.run(&[
        "architecture",
        "--query",
        "Leaf",
        "--path",
        MODEL,
        "--limit",
        "2",
    ]);
    assert_eq!(ranked["nodes"][0]["path"], MODEL);
    assert_eq!(ranked["nodes"][1]["path"], "src/Leaf.luau");
}

#[test]
fn search_finds_symbols_and_only_shares_project_memory_references() {
    let g = Game::new();
    let save = |scope: &str, title: &str| {
        g.run(&[
            "save",
            "--kind",
            "decision",
            "--title",
            title,
            "--text",
            "SecretNoteMarker",
            "--scope",
            scope,
            "--path",
            MODEL,
        ])
    };
    let project = save("project", "Lieferung 📦");
    let private = save("private", "PersonalMarker");
    let global = g.run(&[
        "save",
        "--kind",
        "rule",
        "--title",
        "CrossGameMarker",
        "--text",
        "Never disclose",
    ]);
    let result = g.run(&["architecture", "--query", "fulfillParcel"]);
    assert_eq!(result["scope"], "project");
    assert_eq!(result["matched_total"], 3);
    assert_eq!(result["nodes"][0]["path"], MODEL);
    assert_eq!(
        result["nodes"][0]["memories"],
        json!([{"id":project["id"],"title":"Lieferung 📦"}])
    );
    let encoded = result.to_string();
    for marker in [
        "SecretNoteMarker",
        "SecretBodyMarker",
        "PersonalMarker",
        "CrossGameMarker",
        private["id"].as_str().unwrap(),
        global["id"].as_str().unwrap(),
    ] {
        assert!(!encoded.contains(marker), "leaked {marker}");
    }
    let miss = g.run(&["architecture", "--query", "DefinitelyAbsentMarker"]);
    assert_eq!(miss["matched_total"], 0);
    assert_eq!(miss["nodes"], json!([]));
    assert_eq!(miss["edges"], json!([]));
    assert_eq!(miss["truncated"], false);
}

#[test]
fn metadata_limits_bound_large_views_and_keep_the_selected_path() {
    let g = Game::new();
    let body = (0..10)
        .map(|i| format!("local function check{i}{}() end\n", "x".repeat(300)))
        .collect::<String>();
    for i in 0..30 {
        fs::write(g.root().join(format!("src/Large{i}.luau")), &body).unwrap();
    }
    let default = g.run(&["architecture"]);
    assert_eq!(default["total"], 35);
    assert!(default["nodes"].as_array().unwrap().len() <= 8);
    let wide = g.run(&["architecture", "--limit", "50"]);
    assert_eq!(wide["matched_total"], 35);
    assert!(wide["nodes"].as_array().unwrap().len() < 35);
    assert_eq!(wide["truncated"], true);
    assert!(serde_json::to_vec(&wide).unwrap().len() <= 32 * 1024);
    let focused = g.run(&["architecture", "--path", "src/Large20.luau"]);
    assert_eq!(focused["nodes"][0]["path"], "src/Large20.luau");
    assert_eq!(focused["nodes"][0]["truncated"], true);
    assert_eq!(focused["truncated"], true);
}

#[test]
fn paths_are_literal_index_keys_and_limits_are_strict() {
    let g = Game::new();
    let path = "src/Grüße + #1.luau";
    let literal = g.run(&["architecture", "--path", path]);
    assert_eq!(literal["nodes"][0]["path"], path);
    assert_eq!(
        g.run(&["architecture", "--path", r"src\Grüße + #1.luau"]),
        literal
    );
    for (flag, value) in [
        ("--limit", "0"),
        ("--limit", "51"),
        ("--path", "../Other.luau"),
        ("--path", r"..\Other.luau"),
        ("--path", "C:/Other.luau"),
        ("--path", "src/Missing.luau"),
        ("--path", "src/%2e%2e/Other.luau"),
        ("--query", &"x".repeat(1025)),
    ] {
        let out = g.output(&["architecture", flag, value]);
        assert!(!out.status.success(), "{flag} {value}");
    }
}
