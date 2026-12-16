//! Never point setup tests at the developer's data home or host settings.
use super::*;
use std::fs;

struct Game {
    _tmp: tempfile::TempDir,
    store: Store,
}

impl Game {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("game");
        fs::create_dir(&root).unwrap();
        let store = Store::open_in(&root, false, Some(temp.path().join("home"))).unwrap();
        Self { _tmp: temp, store }
    }
    fn read(&self, host: &str) -> Installation {
        Installation::read(&self.store, host).unwrap()
    }
    fn apply(&self, host: &str, remove: bool) -> usize {
        let mut changes = Vec::new();
        self.read(host).plan(remove, &mut changes).unwrap();
        let n = changes.len();
        files::commit(&self.store.root, self.store.local_home(), changes, &[]).unwrap();
        n
    }
}

#[test]
fn global_profile_collision_is_refused_before_creation_and_for_existing_profiles() {
    let temp = tempfile::tempdir().unwrap();
    let user = temp.path().canonicalize().unwrap();
    let root = user.join("Projects").join("Game");
    fs::create_dir_all(&root).unwrap();
    let check = |key: &str, value: &Path| {
        managed::check_profiles(
            &root,
            |name| (name == key).then(|| value.to_owned()),
            Some(user.clone()),
        )
    };
    assert!(check("HOME", &user).is_ok());
    assert!(check("USERPROFILE", &user).is_ok());
    assert!(check("HOME", &root).is_err());
    assert!(check("USERPROFILE", &root).is_err());
    assert!(managed::check_profiles(&root, |_| None, Some(root.clone())).is_err());
    for (variable, name) in [("CODEX_HOME", ".codex"), ("CLAUDE_CONFIG_DIR", ".claude")] {
        let profile = root.join(name);
        assert!(check(variable, &user.join(name)).is_ok());
        assert!(check(variable, &root).is_err());
        assert!(check(variable, &profile).is_err());
        assert!(!profile.exists());
        fs::create_dir(&profile).unwrap();
        assert!(check(variable, &profile).is_err());
        #[cfg(windows)]
        assert!(check(variable, &root.join(name.to_ascii_uppercase())).is_err());
        #[cfg(unix)]
        {
            let alias = user.join(name);
            std::os::unix::fs::symlink(&profile, &alias).unwrap();
            assert!(check(variable, &alias).is_err());
            fs::remove_file(alias).unwrap();
        }
    }
}

#[test]
fn creates_and_removes_only_the_handlers_it_owns() {
    for host in ["codex", "claude"] {
        let game = Game::new();
        let config = game.store.root.join(game.read(host).config);
        assert!(binding(&game.store, host).unwrap().is_none());
        assert!(!game.store.local_home().exists());
        assert_eq!(game.apply(host, false), 2);
        let installed = binding(&game.store, host).unwrap().unwrap();
        assert_eq!(game.apply(host, false), 0);
        assert_eq!(binding(&game.store, host).unwrap().unwrap(), installed);
        let manual = fs::read(&config).unwrap();
        assert_eq!(game.apply(host, true), 2);
        assert!(!config.exists());
        assert_eq!(game.apply(host, true), 0);
        fs::write(&config, manual).unwrap();
        let current = game.read(host);
        assert_eq!(current.status, "unmanaged");
        assert!(current.plan(true, &mut Vec::new()).is_err());
    }
}

#[test]
fn preserves_unknown_fields_whitespace_foreign_handlers_and_empty_containers() {
    let game = Game::new();
    let file = game.store.root.join(".claude").join("settings.local.json");
    fs::create_dir(file.parent().unwrap()).unwrap();
    let original = concat!(
        "\u{feff}",
        r#"{
      "permissions":{"allow":["example"]}, "amount": 1.23000000000000000000000000001,
      "hooks": { "UserPromptSubmit" : [ {"hooks":[{"type":"command","command":"echo } ] \\"}]} ], "Stop" : [] }
    }"#,
        "\r\n"
    );
    fs::write(&file, original).unwrap();
    game.apply("claude", false);
    let mut doc = fs::read_to_string(&file).unwrap();
    assert!(doc.contains("1.23000000000000000000000000001"));
    doc = doc.replace("example", "user edit");
    fs::write(&file, doc).unwrap();
    game.apply("claude", true);
    assert_eq!(
        fs::read_to_string(file).unwrap(),
        original.replace("example", "user edit")
    );
}

#[test]
fn conflict_if_group_edited_missing_or_duplicated() {
    let game = Game::new();
    game.apply("codex", false);
    let file = game.store.root.join(".codex").join("hooks.json");
    let original: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    for change in ["edited", "missing", "duplicate"] {
        let mut settings = original.clone();
        let groups = settings["hooks"]["Stop"].as_array_mut().unwrap();
        match change {
            "edited" => groups[0]["hooks"][0]["timeout"] = json!(45),
            "missing" => groups.clear(),
            _ => groups.push(groups[0].clone()),
        }
        let bytes = settings.to_string();
        fs::write(&file, &bytes).unwrap();
        assert_eq!(game.read("codex").status, "conflict");
        for remove in [true, false] {
            assert!(game.read("codex").plan(remove, &mut Vec::new()).is_err());
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), bytes);
        assert!(binding(&game.store, "codex").unwrap().is_none());
    }
}

#[test]
fn rejects_duplicate_keys_without_modifying_the_file() {
    let game = Game::new();
    let file = game.store.root.join(".codex").join("hooks.json");
    fs::create_dir(file.parent().unwrap()).unwrap();
    for raw in [
        r#"{"a":{"x":1,"\u0078":true}}"#,
        r#"{"hooks":{},"hooks":{}}"#,
        r#"{"hooks":{"Stop":["bad"]}}"#,
        "{}{}",
        "null",
    ] {
        fs::write(&file, raw).unwrap();
        assert!(Installation::read(&game.store, "codex").is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), raw);
    }
}
