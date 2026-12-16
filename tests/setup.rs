use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};
use tempfile::TempDir;

struct Workspace(TempDir);

impl Workspace {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("repo/.git")).unwrap();
        Self(dir)
    }

    fn game(&self, name: &str) -> PathBuf {
        let game = self.0.path().join("repo").join(name);
        fs::create_dir_all(game.join("src/ServerScriptService")).unwrap();
        fs::write(game.join("renium.project.jsonc"), r#"{"schemaVersion":1}"#).unwrap();
        game
    }

    fn cli(&self, root: &std::path::Path, args: &[&str]) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_braindead"))
            .env("BRAINDEAD_HOME", self.0.path().join("personal"))
            .arg("--root")
            .arg(root)
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?} failed in {root:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

#[test]
fn new_games_ignore_local_reports_and_existing_ignore_files_are_preserved() {
    let workspace = Workspace::new();
    let game = workspace.game("Reports");
    workspace.cli(&game, &["init"]);
    let ignore = game.join(".braindead/.gitignore");
    assert_eq!(
        fs::read_to_string(&ignore).unwrap(),
        ".lock\n.tmp*\n/reports/\n"
    );
    assert!(!game.join(".braindead/reports").exists());
    let custom = ".lock\r\n# Team rules\r\n";
    fs::write(&ignore, custom).unwrap();
    workspace.cli(&game, &["init"]);
    assert_eq!(fs::read_to_string(&ignore).unwrap(), custom);
}

#[test]
fn agent_setup_preserves_renium_instructions_and_appends_once() {
    let workspace = Workspace::new();
    let game = workspace.game("First Game");
    let guides = [game.join("AGENTS.md"), game.join("CLAUDE.md")];
    let original = "\u{2063}Read and follow RENIUM.md.\u{2063}\r\nKeep this line.";
    for guide in &guides {
        fs::write(guide, original).unwrap();
    }
    workspace.cli(&game, &["init", "--agents"]);
    let first = guides
        .each_ref()
        .map(|file| fs::read_to_string(file).unwrap());
    workspace.cli(&game, &["init", "--agents"]);
    let template = include_str!("../docs/agent-instructions.md").trim();
    assert!(include_str!("../AGENTS.md").contains(template));
    for (guide, text) in guides.iter().zip(first) {
        assert!(text.starts_with(original));
        assert!(text.trim_end().ends_with(template));
        assert_eq!(text.matches("<!-- braindead:memory -->").count(), 1);
        assert_eq!(fs::read_to_string(guide).unwrap(), text);
    }
}

#[test]
fn upgrades_original_agent_block_and_preserves_custom_guides() {
    let workspace = Workspace::new();
    for old in [
        include_str!("fixtures/agent-v010.md"),
        include_str!("fixtures/agent-v020.md"),
        include_str!("fixtures/agent-v030.md"),
        include_str!("fixtures/agent-v040.md"),
        include_str!("fixtures/agent-v050.md"),
        include_str!("fixtures/agent-v060.md"),
        include_str!("fixtures/agent-v070.md"),
        include_str!("fixtures/agent-v090.md"),
        include_str!("fixtures/agent-v100.md"),
    ] {
        let game = workspace.game(&format!("Upgrade-{}", old.len()));
        let customized = old.replace("Braindead memory", "Personal notes");
        fs::write(game.join("AGENTS.md"), format!("keep me\n{old}keep me too")).unwrap();
        fs::write(game.join("CLAUDE.md"), &customized).unwrap();
        workspace.cli(&game, &["init", "--agents"]);
        assert_eq!(
            fs::read_to_string(game.join("AGENTS.md")).unwrap(),
            format!(
                "keep me\n{}\nkeep me too",
                include_str!("../docs/agent-instructions.md").trim()
            )
        );
        assert_eq!(
            fs::read_to_string(game.join("CLAUDE.md")).unwrap(),
            customized
        );
    }
}

#[test]
fn selected_custom_rojo_game_does_not_initialize_the_parent_repo() {
    let workspace = Workspace::new();
    let repo = workspace.0.path().join("repo");
    let game = repo.join("games/Harbor");
    fs::create_dir_all(game.join("src")).unwrap();
    fs::write(
        game.join("Harbor.project.json"),
        r#"{"name":"Harbor","tree":{"$className":"DataModel","ServerScriptService":{"$path":"src"}}}"#,
    )
    .unwrap();
    let other = workspace.game("Island");
    fs::write(
        other.join("renium.project.jsonc"),
        r#"{"schemaVersion":1,"name":"Island"}"#,
    )
    .unwrap();
    let preview = workspace.cli(&repo, &["onboard", "--action", "preview"]);
    assert_eq!(preview["select_root"], true, "{preview}");
    assert!(
        preview["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "games/Harbor")
    );
    workspace.cli(&game.join("src"), &["init"]);
    assert!(game.join(".braindead").is_dir());
    assert!(!repo.join(".braindead").exists());
    assert!(!game.join("src/.braindead").exists());
    assert!(!other.join(".braindead").exists());
}

#[test]
fn initialized_collection_cannot_read_game_contents_or_cross_new_boundaries() {
    let workspace = Workspace::new();
    let repo = workspace.0.path().join("repo");
    let harbor = repo.join("games/Harbor");
    let island = workspace.game("Island");
    let fragment = repo.join("src/Widgets");
    for dir in [&harbor, &fragment] {
        fs::create_dir_all(dir.join("src")).unwrap();
    }
    let hidden = "games/Harbor/src/PrivateFerry.luau";
    let local = "src/Widgets/src/Panel.luau";
    fs::write(repo.join(hidden), "return 'private receipt'").unwrap();
    fs::write(island.join("PrivateIsland.luau"), "return 'island'").unwrap();
    fs::write(repo.join(local), "return 'public panel'").unwrap();
    fs::write(
        fragment.join("default.project.json"),
        r#"{"name":"Widgets","tree":{"$className":"Folder","$path":"src"}}"#,
    )
    .unwrap();
    workspace.cli(&repo, &["init"]);
    assert_eq!(workspace.cli(&repo, &["index"])["stats"]["files"], 2);
    // The marker arrives *after* a warm cache already holds the script.
    fs::write(
        harbor.join("Harbor.project.json"),
        r#"{"name":"Harbor","tree":{"$className":"DataModel","ServerScriptService":{"$path":"src"}}}"#,
    )
    .unwrap();
    let index = workspace.cli(&repo, &["index"]);
    assert_eq!(index["stats"]["files"], 1, "{index}");
    assert_eq!(index["stats"]["removed"], 1, "{index}");
    let answer = workspace.cli(&repo, &["brief", "--query", "PrivateFerry"]);
    assert_eq!(answer["onboard"]["select_root"], true, "{answer}");
    assert!(!answer.to_string().contains("PrivateFerry.luau"));
    let code = workspace.cli(&repo, &["code", "--query", "PrivateFerry"]);
    assert_eq!(code["total"], 0, "{code}");
    for action in ["source", "brief", "code", "graph"] {
        let out = Command::new(env!("CARGO_BIN_EXE_braindead"))
            .env("BRAINDEAD_HOME", workspace.0.path().join("personal"))
            .arg("--root")
            .arg(&repo)
            .args(["--json", action, "--path", hidden])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{action} crossed a game boundary");
    }
    let linked = Command::new(env!("CARGO_BIN_EXE_braindead"))
        .env("BRAINDEAD_HOME", workspace.0.path().join("personal"))
        .arg("--root")
        .arg(&repo)
        .args([
            "--json", "save", "--kind", "rule", "--title", "Ferry", "--text", "Hidden", "--path",
            hidden,
        ])
        .output()
        .unwrap();
    assert!(!linked.status.success(), "A note linked into another game");
    let panel = workspace.cli(&fragment.join("src"), &["source", "--path", local]);
    assert_eq!(panel["text"], "return 'public panel'");
}

#[test]
fn nearest_renium_game_takes_precedence_over_a_shared_git_root() {
    let workspace = Workspace::new();
    let first = workspace.game("A");
    let second = workspace.game("B");
    let nested = first.join("src/ServerScriptService");
    workspace.cli(&nested, &["init"]);
    workspace.cli(&second, &["init"]);
    assert!(first.join(".braindead").is_dir());
    assert!(!nested.join(".braindead").exists());
    assert!(!first.parent().unwrap().join(".braindead").exists());
    workspace.cli(
        &nested,
        &[
            "save",
            "--kind",
            "decision",
            "--title",
            "Shop",
            "--text",
            "Use server pricing.",
        ],
    );
    assert_eq!(workspace.cli(&first, &["list"])["total"], 1);
    assert_eq!(workspace.cli(&second.join("src"), &["list"])["total"], 0);
}

#[test]
fn scope_and_kind_filters_apply_before_pagination() {
    let workspace = Workspace::new();
    let game = workspace.game("Shop");
    workspace.cli(&game, &["init"]);
    for (scope, kind, title) in [
        ("project", "task", "Check A"),
        ("private", "task", "Check B"),
        ("project", "task", "Check C"),
        ("project", "decision", "Check D"),
    ] {
        workspace.cli(
            &game,
            &[
                "save",
                "--scope",
                scope,
                "--kind",
                kind,
                "--title",
                title,
                "--text",
                "Shop receipts",
            ],
        );
    }
    let page = |offset: &str| {
        workspace.cli(
            &game,
            &[
                "list", "--scope", "project", "--kind", "task", "--limit", "1", "--offset", offset,
            ],
        )
    };
    let mut titles = Vec::new();
    for offset in ["0", "1"] {
        let result = page(offset);
        assert_eq!(result["total"], 2);
        assert_eq!(result["results"].as_array().unwrap().len(), 1);
        titles.push(result["results"][0]["title"].as_str().unwrap().to_owned());
    }
    titles.sort();
    assert_eq!(titles, ["Check A", "Check C"]);
    assert!(page("2")["results"].as_array().unwrap().is_empty());
    for command in ["search", "context"] {
        let result = workspace.cli(
            &game,
            &[
                command, "--query", "Shop", "--scope", "private", "--kind", "task",
            ],
        );
        assert_eq!(result["total"], 1);
        assert_eq!(result["results"][0]["title"], "Check B");
    }
}
