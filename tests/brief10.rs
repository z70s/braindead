//! End-to-end checks for the first stage of a task brief.
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};

struct Game(tempfile::TempDir);

impl Game {
    fn new() -> Self {
        let g = Self(tempfile::tempdir().unwrap());
        fs::create_dir_all(g.root().join("src")).unwrap();
        fs::create_dir(g.root().join(".braindead")).unwrap();
        g.run(&["init"]);
        g
    }

    fn root(&self) -> PathBuf {
        self.0.path().join("game")
    }

    fn run(&self, args: &[&str]) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_braindead"))
            .current_dir(self.root())
            .env("BRAINDEAD_HOME", self.0.path().join("home"))
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        if args[0] == "brief" {
            let bytes = serde_json::to_vec(&result).unwrap().len();
            let budget = result["budget"].as_u64().unwrap() as usize;
            assert!(bytes <= budget * 3);
            assert_eq!(result["estimated_tokens"], bytes.div_ceil(3));
        }
        result
    }

    fn linked(&self, file: &str, title: &str, text: &str) -> Value {
        self.run(&[
            "save", "--scope", "project", "--kind", "rule", "--title", title, "--text", text,
            "--path", file,
        ])
    }

    fn indexed(&self) -> bool {
        fs::read_dir(self.0.path().join("home"))
            .into_iter()
            .flatten()
            .flatten()
            .any(|dir| dir.file_name().to_string_lossy().starts_with("index-"))
    }
}

const ANCHOR: &str = "src/Orchid.luau";
const SCRIPT: &str = "local Orchid = {}\nfunction Orchid.prune() end\nreturn Orchid\n";

#[test]
fn first_brief_checks_the_exact_source_and_skips_an_unrequested_project_scan() {
    let g = Game::new();
    fs::write(g.root().join(ANCHOR), SCRIPT).unwrap();
    let text = "Keep the old bloom until the new bud opens. "
        .repeat(15)
        .trim()
        .to_owned();
    let note = g.linked(ANCHOR, "Orchid prune cycle", &text);
    // The fingerprint is newline insensitive. Read the actual symbol from
    // this exact file even with a cold or absent project index.
    fs::write(g.root().join(ANCHOR), SCRIPT.replace('\n', "\r\n")).unwrap();
    let b = g.run(&["brief", "--query", "Orchid prune cycle"]);
    assert_eq!(b["mode"], "memory", "{b}");
    assert_eq!(b["partial"], true);
    assert_eq!(b["graph"], json!([]));
    let hit = &b["memories"][0];
    assert_eq!(hit["id"], note["id"]);
    assert_eq!(hit["path"], ANCHOR);
    assert_eq!(hit["symbol"], "Orchid.prune");
    assert_eq!(hit["line"], 2);
    assert_eq!(hit["source_status"], "unchanged");
    assert_eq!(hit["text"].as_str().unwrap(), text.trim());
    assert_eq!(b.to_string().matches(ANCHOR).count(), 1);
    assert!(!g.indexed());
    assert!(b["next"].to_string().contains("--detail full"));
    let expanded = g.run(&["brief", "--query", "Orchid prune cycle", "--detail", "full"]);
    assert!(expanded.get("mode").is_none());
    assert!(g.indexed());

    // A previous full query should not force another graph scan. A new
    // diagnostic in an unrelated file belongs to the explicit full brief.
    fs::write(g.root().join("src/Other.luau"), "local =").unwrap();
    let warm = g.run(&["brief", "--query", "Orchid prune cycle"]);
    assert_eq!(warm["mode"], "memory");
    assert_eq!(warm["memories"], b["memories"]);
    assert_eq!(warm["warnings"], json!([]));
    let full = g.run(&["brief", "--query", "Orchid prune cycle", "--detail", "full"]);
    assert!(full.get("mode").is_none());
    assert!(!full["warnings"].as_array().unwrap().is_empty());
    let explicit_limit = g.run(&["brief", "--query", "Orchid prune cycle", "--limit", "3"]);
    assert!(explicit_limit.get("mode").is_none());
}

#[test]
fn related_rules_stay_together_but_ambiguous_alternatives_fall_back() {
    let g = Game::new();
    for (name, rule) in [
        ("Gates", "Close the gate when the stream freezes."),
        ("Boats", "Moor all boats before departure."),
    ] {
        let path = format!("src/{name}.luau");
        fs::write(g.root().join(&path), "return {}").unwrap();
        g.linked(&path, &format!("Willow channel {name}"), rule);
    }
    let b = g.run(&["brief", "--query", "Willow channel gates boats"]);
    assert_eq!(b["mode"], "memory", "{b}");
    assert_eq!(b["memories"].as_array().unwrap().len(), 2);
    let ambiguous = g.run(&["brief", "--query", "Willow channel"]);
    assert!(ambiguous.get("mode").is_none(), "{ambiguous}");
    assert_eq!(ambiguous["memories"].as_array().unwrap().len(), 2);
}

#[test]
fn stale_missing_or_broken_sources_use_the_full_brief() {
    let g = Game::new();
    let file = g.root().join(ANCHOR);
    fs::write(&file, SCRIPT).unwrap();
    g.linked(ANCHOR, "Orchid prune cycle", "Keep the first bloom.");
    let query = ["brief", "--query", "Orchid prune cycle"];
    fs::write(&file, "return {}").unwrap();
    let changed = g.run(&query);
    assert!(changed.get("mode").is_none());
    assert_eq!(changed["memories"][0]["source_status"], "changed");
    fs::remove_file(&file).unwrap();
    let missing = g.run(&query);
    assert!(missing.get("mode").is_none());
    assert_eq!(missing["memories"][0]["source_status"], "unavailable");

    let other = Game::new();
    fs::write(other.root().join(ANCHOR), "local =").unwrap();
    other.linked(ANCHOR, "Orchid prune cycle", "Keep the second bloom.");
    let broken = other.run(&query);
    assert!(broken.get("mode").is_none());
    assert!(!broken["warnings"].as_array().unwrap().is_empty());
}

#[test]
fn requested_source_coverage_scope_and_known_records_survive_the_shortcut() {
    let g = Game::new();
    fs::write(g.root().join(ANCHOR), SCRIPT).unwrap();
    let note = g.linked(ANCHOR, "Orchid prune cycle", "Keep the newest bloom.");
    let id = note["id"].as_str().unwrap();
    g.run(&[
        "save",
        "--scope",
        "private",
        "--kind",
        "rule",
        "--title",
        "Orchid prune cycle",
        "--text",
        "Personal dormant specimen",
        "--path",
        ANCHOR,
    ]);
    let project = g.run(&[
        "brief",
        "--scope",
        "project",
        "--query",
        "Orchid prune cycle",
    ]);
    assert_eq!(project["mode"], "memory");
    assert!(!project.to_string().contains("Personal"));
    let known = g.run(&[
        "brief",
        "--scope",
        "project",
        "--query",
        "Orchid prune cycle",
        "--known",
        id,
    ]);
    assert!(!known.to_string().contains(id));
    assert_eq!(known["memories"], json!([]));
    let explicit = g.run(&["brief", "--path", ANCHOR, "--query", "Orchid prune cycle"]);
    assert_eq!(explicit["files"][0]["path"], ANCHOR);
    for query in [
        "Orchid prune cycle dependencies",
        "Orchid.prune cycle",
        "Orchid prune cycle graph",
    ] {
        let full = g.run(&["brief", "--scope", "project", "--query", query]);
        assert!(full.get("mode").is_none());
    }
    let empty = g.run(&["brief", "--query", "quartz bicycle semaphore"]);
    assert_eq!(empty["memories"], json!([]));
    assert_eq!(empty["files"], json!([]));
}
