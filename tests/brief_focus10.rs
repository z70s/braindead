//! A location alone does not establish a task. Exercise cold discovery,
//! indexed lookup and explicit drill-down against an isolated synthetic game.
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};

struct Game(tempfile::TempDir);

impl Game {
    fn new() -> Self {
        let g = Self(tempfile::tempdir().unwrap());
        g.write("default.project.json", r#"{"name":"Sample","tree":{"$className":"DataModel","ServerScriptService":{"$path":"src"}}}"#);
        g
    }

    fn root(&self) -> PathBuf {
        self.0.path().join("game")
    }

    fn write(&self, path: &str, body: &str) {
        let file = self.root().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, body).unwrap();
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

#[test]
fn directory_and_repeated_owner_do_not_explain_an_unrelated_task() {
    let g = Game::new();
    let path = "src/Maple/MapleHarvest.luau";
    g.write(
        path,
        "local MapleHarvest = {}\nfunction MapleHarvest.prune() end\nreturn MapleHarvest",
    );
    g.write("src/Maple/Storage.luau", "return {}");
    let miss = "Maple orbital docking";
    for stage in 0..3 {
        if stage == 1 {
            g.run(&["init"]);
        }
        let args = ["brief", "--query", miss, "--detail", "full"];
        let b = g.run(if stage == 2 { &args } else { &args[..3] });
        for key in ["files", "graph", "memories"] {
            assert_eq!(b[key], json!([]), "{b}");
        }
        assert!(b.get("onboard").is_none(), "{b}");
    }
    for query in ["Maple", "Maple prune", "MapleHarvest docking"] {
        let b = g.run(&["brief", "--query", query]);
        assert!(b["files"].to_string().contains(path), "{b}");
    }
    let direct = g.run(&["brief", "--query", miss, "--path", path]);
    assert_eq!(direct["files"][0]["path"], path);
}

#[test]
fn complete_rule_displaces_a_partial_match_but_keeps_an_explicit_link() {
    let g = Game::new();
    let files = ["src/Garden/Measure.luau", "src/Garden/Weather.luau"];
    for path in files {
        g.write(path, "return {}");
    }
    g.run(&["init"]);
    let query = "Saffron winter fertilizer";
    let save = |path: &str, title: &str, text: &str| {
        g.run(&[
            "save", "--kind", "rule", "--scope", "project", "--path", path, "--title", title,
            "--text", text,
        ])["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let primary = save(files[0], query, "Use three bags on the first day.");
    let other = save(
        files[1],
        "Saffron winter frost",
        "Protect the crop with straw.",
    );
    let b = g.run(&["brief", "--query", query]);
    assert_eq!(b["memories"].as_array().unwrap().len(), 1, "{b}");
    assert_eq!(b["memories"][0]["id"], primary);
    assert!(b["memories"][0].get("title").is_none());
    let direct = g.run(&["brief", "--query", query, "--path", files[1]]);
    assert_eq!(direct["memories"][0]["id"], other);
    g.run(&["link", "--id", &primary, "--other", &other]);
    let linked = g.run(&["brief", "--query", query]);
    assert_eq!(linked["memories"].as_array().unwrap().len(), 2, "{linked}");
}
