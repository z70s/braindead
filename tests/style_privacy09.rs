//! Public CLI checks for isolated style composition, scope and automatic assignment.
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};
use tempfile::TempDir;

struct Games(TempDir);

impl Games {
    fn new() -> Self {
        let games = Self(tempfile::tempdir().unwrap());
        for project in ["origin", "guest"] {
            let root = games.path(project);
            fs::create_dir(&root).unwrap();
            fs::write(
                root.join("default.project.json"),
                r#"{"name":"Test","tree":{"$className":"DataModel"}}"#,
            )
            .unwrap();
            games.run(project, &["init"]);
        }
        games
    }

    fn path(&self, project: &str) -> PathBuf {
        self.0.path().join(project)
    }

    fn run(&self, project: &str, args: &[&str]) -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_braindead"))
            .current_dir(self.path(project))
            .env("BRAINDEAD_HOME", self.path("home"))
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{project} {args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn style(&self, project: &str, action: &str, options: &[&str], data: Value) -> Value {
        let mut args = vec!["style", "--action", action];
        args.extend_from_slice(options);
        let encoded = data.to_string();
        if !data.is_null() {
            args.extend(["--data", &encoded]);
        }
        self.run(project, &args)
    }

    fn grant(&self, id: &str, global: bool) {
        let data = if global {
            json!({"global":true})
        } else {
            json!({"project":self.path("guest")})
        };
        self.style("origin", "grant", &["--id", id], data);
    }
}

fn id(value: Value) -> String {
    value["id"].as_str().unwrap().to_owned()
}

#[test]
fn shared_composition_does_not_disclose_a_private_label_or_component() {
    let games = Games::new();
    fs::write(games.path("origin").join("Private.luau"), b"return {}\n").unwrap();
    let asset = id(games.run(
        "origin",
        &["asset", "--action", "import", "--path", "Private.luau"],
    ));
    let secret = id(games.style(
        "origin",
        "save",
        &[],
        json!({
            "name":"CinderSecret", "active":false, "rules":{"colors":{"ink":"ultrasecret"}}
        }),
    ));
    let public = id(games.style(
        "origin",
        "save",
        &["--scope", "project"],
        json!({
            "name":"Ocean", "active":false, "assets":[asset], "rules":{"colors":{"ink":"azure"}}
        }),
    ));
    let mix = id(games.style(
        "origin",
        "compose",
        &["--scope", "project"],
        json!({
            "components":{"inkslot":secret,"panels":public}
        }),
    ));
    games.grant(&public, false);
    games.grant(&mix, false);
    let own = games.style("origin", "get", &["--id", &mix], Value::Null);
    assert_eq!(own["components"]["inkslot"]["id"], secret);
    assert_eq!(own["partial"], false);
    let panels = games.style(
        "guest",
        "resolve",
        &["--style", &mix, "--component", "panels"],
        Value::Null,
    );
    assert_eq!(panels["rules"]["colors"]["ink"], "azure");
    assert!(panels.get("assets").is_none());
    for result in [
        games.style("guest", "get", &["--id", &mix], Value::Null),
        games.style("guest", "resolve", &["--style", &mix], Value::Null),
        games.style("guest", "resolve", &[], Value::Null),
        games.style("guest", "search", &["--detail", "full"], Value::Null),
    ] {
        let text = result.to_string();
        let entry = if let Some(items) = result["items"].as_array() {
            items.iter().find(|row| row["id"] == mix).unwrap()
        } else {
            &result
        };
        assert_eq!(entry["partial"], true, "{text}");
        assert!(text.contains(&mix) && text.contains(&public), "{text}");
        for hidden in [
            secret.as_str(),
            asset.as_str(),
            "CinderSecret",
            "ultrasecret",
            "inkslot",
            "asset_count",
        ] {
            assert!(!text.contains(hidden), "{text}");
        }
    }
    for (flag, term) in [
        ("--query", "CinderSecret"),
        ("--query", "inkslot"),
        ("--component", "inkslot"),
    ] {
        assert_eq!(
            games.style("guest", "search", &[flag, term], Value::Null)["total"],
            0
        );
    }
    assert_eq!(
        games.style(
            "guest",
            "resolve",
            &["--style", &mix, "--component", "inkslot"],
            Value::Null
        )["status"],
        "empty"
    );
}

#[test]
fn explicit_scope_applies_to_id_name_and_composed_targets() {
    let games = Games::new();
    let priv_id = id(games.style(
        "origin",
        "save",
        &[],
        json!({"name":"Steel","active":false}),
    ));
    let project = id(games.style(
        "origin",
        "save",
        &["--scope", "project"],
        json!({"name":"Steel","active":false}),
    ));
    let mix = id(games.style(
        "origin",
        "compose",
        &["--scope", "project"],
        json!({"components":{"buttons":priv_id,"panels":project}}),
    ));
    let resolve = |extra: &[&str]| {
        let mut args = vec!["--scope", "project"];
        args.extend_from_slice(extra);
        games.style("origin", "resolve", &args, Value::Null)
    };
    assert_eq!(resolve(&["--style", "Steel"])["id"], project);
    assert_eq!(resolve(&["--style", &priv_id])["status"], "empty");
    assert_eq!(
        resolve(&["--style", &mix, "--component", "buttons"])["status"],
        "empty"
    );
    assert_eq!(resolve(&["--component", "buttons"])["status"], "empty");
    assert_eq!(resolve(&["--component", "panels"])["id"], project);
    let whole = resolve(&["--style", &mix]);
    assert_eq!(whole["components"]["panels"]["id"], project);
    assert!(!whole.to_string().contains(&priv_id));
}

#[test]
fn local_default_beats_a_more_specific_global_style_including_for_imports() {
    let games = Games::new();
    let target = &["--area", "shop", "--component", "buttons"];
    let global = id(games.style(
        "origin",
        "save",
        &[
            "--scope",
            "project",
            "--area",
            "shop",
            "--component",
            "buttons",
        ],
        json!({"name":"Global teal"}),
    ));
    games.grant(&global, true);
    let granted = id(games.style(
        "origin",
        "save",
        &["--scope", "project"],
        json!({"name":"Granted blue"}),
    ));
    games.grant(&granted, false);
    assert_eq!(
        games.style("guest", "resolve", target, Value::Null)["id"],
        granted
    );
    let local = id(games.style("guest", "save", &[], json!({"name":"Local pink"})));
    assert_eq!(
        games.style("guest", "resolve", target, Value::Null)["id"],
        local
    );
    assert_eq!(
        games.style("guest", "resolve", &["--style", &global], Value::Null)["id"],
        global
    );
    assert_eq!(
        games.style(
            "guest",
            "resolve",
            &[
                "--scope",
                "global",
                "--area",
                "shop",
                "--component",
                "buttons"
            ],
            Value::Null
        )["id"],
        global
    );
    fs::write(games.path("guest").join("Theme.luau"), b"return {}\n").unwrap();
    let imported = games.run(
        "guest",
        &[
            "asset",
            "--action",
            "import",
            "--path",
            "Theme.luau",
            "--area",
            "shop",
            "--component",
            "buttons",
        ],
    );
    assert_eq!(imported["style"], local);
}
