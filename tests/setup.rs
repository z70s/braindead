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
    for (guide, text) in guides.iter().zip(first) {
        assert!(text.starts_with(original));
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
