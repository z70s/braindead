//! Graph resolution through the CLI for a project with many equally named modules.
//!
//! Every package holds a `Config` module, so a lookup by that name alone has
//! thousands of candidates, while exact and Rojo-mapped paths stay unique.
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

const PACKAGES: usize = 1200;
const SHARED: &str = "src/shared/Config.luau";
const PROJECT: &str = r#"{"name":"Scale","tree":{"$className":"DataModel",
  "ReplicatedStorage":{"Shared":{"$path":"src/shared"},"Packages":{"$path":"src/packages"}},
  "ServerScriptService":{"Server":{"$path":"src/server"}}}}"#;

struct Game(tempfile::TempDir);

impl Game {
    fn new() -> Self {
        let g = Self(tempfile::tempdir().unwrap());
        let root = g.root();
        for dir in ["src/shared", "src/server"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(root.join("default.project.json"), PROJECT).unwrap();
        fs::write(root.join(SHARED), "return {}\n").unwrap();
        for k in 0..PACKAGES {
            let pkg = root.join(format!("src/packages/Pkg{k}"));
            fs::create_dir_all(&pkg).unwrap();
            fs::write(pkg.join("Config.luau"), "return {}\n").unwrap();
            fs::write(
                pkg.join("init.luau"),
                "local Config = require(script.Config)\nreturn {}\n",
            )
            .unwrap();
            fs::write(
                root.join(format!("src/server/Service{k}.luau")),
                format!(
                    "local Shared = require(game:GetService(\"ReplicatedStorage\").Shared.Config)\n\
                     local Pkg = require(game:GetService(\"ReplicatedStorage\").Packages[\"Pkg{k}\"])\n\
                     local Any = require(\"@pkg/Config\")\n\
                     return {{}}\n"
                ),
            )
            .unwrap();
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

fn targets(view: &Value) -> Vec<(u64, Value, String)> {
    view["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["line"].as_u64().unwrap(),
                e["to"].clone(),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn many_equal_names_keep_exact_mapped_and_ambiguous_edges_apart() {
    let g = Game::new();
    for k in [0, 7, PACKAGES - 1] {
        let service = format!("src/server/Service{k}.luau");
        let view = g.run(&["graph", "--path", &service, "--limit", "100"]);
        assert_eq!(view["total"], 3, "{view}");
        assert_eq!(
            targets(&view),
            vec![
                (1, json!(SHARED), "resolved".to_string()),
                (
                    2,
                    json!(format!("src/packages/Pkg{k}/init.luau")),
                    "resolved".to_string()
                ),
                // More than MAX_CANDIDATES modules named Config: one edge, no target.
                (3, Value::Null, "ambiguous".to_string()),
            ],
            "{view}"
        );
        // The package init requires exactly its own Config, never a namesake.
        let init = format!("src/packages/Pkg{k}/init.luau");
        let view = g.run(&["graph", "--path", &init, "--limit", "100"]);
        let own: Vec<_> = view["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["from"] == json!(init))
            .collect();
        assert_eq!(own.len(), 1, "{view}");
        assert_eq!(
            own[0]["to"],
            json!(format!("src/packages/Pkg{k}/Config.luau"))
        );
        assert_eq!(own[0]["confidence"], "resolved");
    }
}

#[test]
fn impact_and_paging_are_deterministic_at_scale() {
    let g = Game::new();
    let all = g.run(&["impact", "--path", SHARED, "--limit", "100"]);
    assert_eq!(all["total"], PACKAGES, "{all}");
    let first = &all["impact"][0];
    assert_eq!(first["path"], "src/server/Service0.luau");
    assert_eq!(first["depth"], 1);
    assert_eq!(first["confidence"], "resolved");
    // Equal input gives equal output, also across pages.
    assert_eq!(all, g.run(&["impact", "--path", SHARED, "--limit", "100"]));
    let second = g.run(&[
        "impact", "--path", SHARED, "--limit", "100", "--offset", "100",
    ]);
    let paths = |v: &Value| -> Vec<String> {
        v["impact"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["path"].as_str().unwrap().to_string())
            .collect()
    };
    let (a, b) = (paths(&all), paths(&second));
    assert_eq!(a.len(), 100);
    assert_eq!(b.len(), 100);
    let mut joined = a.clone();
    joined.extend(b);
    let mut sorted = joined.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(joined, sorted, "impact pages overlap or are unsorted");

    let config = "src/packages/Pkg42/Config.luau";
    let chain = g.run(&["impact", "--path", config, "--limit", "100"]);
    let rows: Vec<_> = chain["impact"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["path"].clone(), i["depth"].clone()))
        .collect();
    assert_eq!(
        rows,
        vec![
            (json!("src/packages/Pkg42/init.luau"), json!(1)),
            (json!("src/server/Service42.luau"), json!(2)),
        ],
        "{chain}"
    );

    let graph = g.run(&["graph", "--limit", "100"]);
    assert_eq!(graph, g.run(&["graph", "--limit", "100"]));
    // Per package: init -> Config; per service: three requires.
    assert_eq!(graph["total"], PACKAGES * 4, "{}", graph["total"]);
}
