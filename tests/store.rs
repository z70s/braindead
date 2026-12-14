use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

struct Game {
    root: PathBuf,
    home: PathBuf,
}

fn success(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("one JSON document")
}

impl Game {
    fn new(base: &Path, name: &str) -> Self {
        let game = Self {
            root: base.join(name),
            home: base.join("memory"),
        };
        fs::create_dir(&game.root).unwrap();
        game.run(&["init"]);
        game
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_braindead"));
        cmd.env("BRAINDEAD_HOME", &self.home)
            .arg("--root")
            .arg(&self.root)
            .arg("--json")
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Value {
        success(self.command(args).output().unwrap())
    }

    fn reject(&self, args: &[&str]) {
        let out = self.command(args).output().unwrap();
        assert!(!out.status.success(), "unexpected success: {args:?}");
    }

    fn save(&self, kind: &str, options: &[&str]) -> Value {
        let mut args = vec![
            "save",
            "--kind",
            kind,
            "--title",
            kind,
            "--text",
            "Tested with two players",
        ];
        args.extend_from_slice(options);
        self.run(&args)
    }
}

#[test]
fn global_memory_works_without_init_and_never_implicitly_opens_game_data() {
    let tmp = tempfile::tempdir().unwrap();
    let game = Game::new(tmp.path(), "Game");
    let personal = game.save("knowledge", &["--scope", "private"]);
    let local_id = personal["id"].as_str().unwrap();
    let task = game.save("task", &[]);
    let task_id = task["id"].as_str().unwrap();
    let archive = tmp.path().join("archived");
    fs::rename(game.root.join(".braindead"), &archive).unwrap();
    assert_eq!(game.run(&["list"])["total"], 0);
    let global = game.save("knowledge", &[]);
    let id = global["id"].as_str().unwrap();
    assert_eq!(game.run(&["context"])["results"][0]["id"], id);
    game.run(&["update", "--id", id, "--text", "Reusable"]);
    assert_eq!(game.run(&["search", "--query", "reusable"])["total"], 1);
    for (scope, scoped_id) in [("private", local_id), ("project", task_id)] {
        let out = game.command(&["list", "--scope", scope]).output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("braindead init"));
        game.reject(&[
            "save", "--scope", scope, "--kind", "fix", "--title", "Shop", "--text", "Verified",
        ]);
        game.reject(&["get", "--id", scoped_id]);
        game.reject(&["update", "--id", scoped_id, "--text", "Edited"]);
        game.reject(&["delete", "--id", scoped_id, "--yes"]);
    }
    assert_eq!(fs::read_dir(&game.root).unwrap().count(), 0);
    fs::rename(archive, game.root.join(".braindead")).unwrap();
    assert_eq!(game.run(&["list"])["total"], 3);
    assert_eq!(
        game.run(&["get", "--id", local_id])["text"],
        personal["text"]
    );
}

#[test]
fn home_dotfiles_repo_and_nested_rojo_game_have_separate_boundaries() {
    let tmp = tempfile::tempdir().unwrap();
    let home = Game {
        root: tmp.path().to_owned(),
        home: tmp.path().join("local-data"),
    };
    fs::create_dir(home.root.join(".git")).unwrap();
    home.save("rule", &[]);
    assert_eq!(home.run(&["list"])["total"], 1);
    home.reject(&["init"]);
    let game = home.root.join("nested");
    let source = Game {
        root: game.join("src"),
        home: home.home.clone(),
    };
    fs::create_dir_all(&source.root).unwrap();
    fs::write(game.join("default.project.json"), "{}").unwrap();
    source.run(&["init"]);
    assert!(game.join(".braindead").is_dir());
    assert!(!home.root.join(".braindead").exists());
    assert!(!source.root.join(".braindead").exists());
    assert_eq!(source.run(&["list"])["total"], 1);
}

#[test]
fn reusable_knowledge_follows_the_developer_and_scoped_notes_stay_put() {
    let tmp = tempfile::tempdir().unwrap();
    let a = Game::new(tmp.path(), "Game A");
    let b = Game::new(tmp.path(), "Game B");
    for kind in ["knowledge", "rule", "fix"] {
        assert_eq!(a.save(kind, &[])["scope"], "global");
    }
    for kind in ["decision", "handoff", "task", "playtest"] {
        assert_eq!(a.save(kind, &[])["scope"], "project");
    }
    let local = a.save("knowledge", &["--scope", "private"]);
    let project = a.save("rule", &["--scope", "project"]);
    let global = a.save("decision", &["--scope", "global"]);
    assert_eq!(local["scope"], "private");
    assert_eq!(project["scope"], "project");
    assert_eq!(global["scope"], "global");
    assert_eq!(a.run(&["list", "--scope", "project"])["total"], 5);
    assert_eq!(a.run(&["list", "--scope", "private"])["total"], 1);
    let list = b.run(&["list"]);
    assert_eq!(list["total"], 4);
    assert!(
        list["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["scope"] == "global")
    );
    for memory in [local, project] {
        b.reject(&["get", "--id", memory["id"].as_str().unwrap()]);
    }
    let shared_id = global["id"].as_str().unwrap();
    let updated = b.run(&[
        "update",
        "--id",
        shared_id,
        "--text",
        "Server-owned retry",
        "--kind",
        "task",
    ]);
    assert_eq!(updated["scope"], "global");
    assert_eq!(
        a.run(&["get", "--id", shared_id])["text"],
        "Server-owned retry"
    );
    a.reject(&["delete", "--id", shared_id]);
    a.run(&["delete", "--id", shared_id, "--yes"]);
    b.reject(&["get", "--id", shared_id]);
}

#[test]
fn linked_fix_is_project_specific_until_explicitly_reverified() {
    let tmp = tempfile::tempdir().unwrap();
    let game = Game::new(tmp.path(), "Game");
    let script = game.root.join("Shop.luau");
    fs::write(&script, "return 1\r\n").unwrap();
    let note = game.save("fix", &["--path", "Shop.luau"]);
    assert_eq!(note["scope"], "project");
    assert_eq!(note["source_status"], "unchanged");
    let id = note["id"].as_str().unwrap();
    fs::write(&script, "return 1\n").unwrap();
    assert_eq!(game.run(&["get", "--id", id])["source_status"], "unchanged");
    fs::write(&script, "return 2\n").unwrap();
    assert_eq!(
        game.run(&["update", "--id", id, "--title", "New name"])["source_status"],
        "changed"
    );
    assert_eq!(game.run(&["doctor"])["review"], json!([id]));
    assert_eq!(
        game.run(&["update", "--id", id, "--path", "Shop.luau"])["source_status"],
        "unchanged"
    );
    fs::remove_file(script).unwrap();
    assert_eq!(
        game.run(&["get", "--id", id])["source_status"],
        "unavailable"
    );
}

#[test]
fn malformed_ids_paths_and_global_file_links_are_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let mut game = Game::new(tmp.path(), "Game");
    fs::write(tmp.path().join("outside"), "outside").unwrap();
    fs::write(game.root.join("Shop.luau"), "return 1").unwrap();
    let save = [
        "save", "--kind", "fix", "--title", "Shop", "--text", "Stable", "--path",
    ];
    for path in [
        "../outside",
        r"..\outside",
        ".braindead/.gitignore",
        "/outside",
        "missing",
    ] {
        game.reject(&[save.as_slice(), &[path]].concat());
    }
    game.reject(&[save.as_slice(), &["Shop.luau", "--scope", "global"]].concat());
    game.reject(&["get", "--id", "p-../../outside"]);
    let global = game.save("rule", &[]);
    let id = global["id"].as_str().unwrap();
    game.reject(&["update", "--id", id, "--path", "Shop.luau"]);
    assert_eq!(game.run(&["get", "--id", id])["source_status"], "unlinked");
    game.home = game.root.join("data");
    game.reject(&["list"]);
    assert!(!game.home.exists());
}

#[test]
fn overlapping_saves_converge_on_one_normalized_entry() {
    let tmp = tempfile::tempdir().unwrap();
    let game = Game::new(tmp.path(), "Game");
    let children: Vec<_> = ["UI,shop,ui", "shop,ui", "Shop,UI", "ui, shop"]
        .into_iter()
        .map(|tags| {
            game.command(&[
                "save",
                "--kind",
                "knowledge",
                "--title",
                "Shop",
                "--text",
                "Tested",
                "--tags",
                tags,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
        })
        .collect();
    let notes: Vec<_> = children
        .into_iter()
        .map(|child| success(child.wait_with_output().unwrap()))
        .collect();
    assert!(notes.iter().all(|note| note["id"] == notes[0]["id"]));
    assert_eq!(notes.iter().filter(|n| n["duplicate"] == true).count(), 3);
    assert_eq!(game.run(&["list"])["total"], 1);
}

#[test]
fn mixed_timestamp_formats_sort_by_instant_and_keep_the_original_revision() {
    let tmp = tempfile::tempdir().unwrap();
    let game = Game::new(tmp.path(), "Game");
    let dates = [
        "2026-01-01T00:00:00Z",
        "2026-01-01T00:00:00.900000Z",
        "2026-01-01T01:00:00.500+01:00",
    ];
    for (i, date) in dates.iter().enumerate() {
        let id = format!("p-{i:016x}");
        let note = json!({
            "schema":1,"id":id,"scope":"project","kind":"decision","title":id,
            "text":"Imported decision","tags":[],"created":dates[0],"updated":date
        });
        fs::write(
            game.root.join(format!(".braindead/entries/{id}.json")),
            note.to_string(),
        )
        .unwrap();
    }
    let page = game.run(&["inspect", "--scope", "project"]);
    assert_eq!(page["entries"][0]["revision"], dates[1]);
    assert_eq!(page["entries"][1]["revision"], dates[2]);
    assert_eq!(page["entries"][2]["revision"], dates[0]);
}

#[test]
fn broken_git_entries_report_warnings_and_do_not_shadow_good_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let game = Game::new(tmp.path(), "Game");
    let valid = game.save("task", &[]);
    let entries = game.root.join(".braindead/entries");
    for (name, data) in [
        ("p-0000000000000000.json", "{"),
        ("g-0000000000000001.json", "{}"),
        ("broken.json", "{}"),
    ] {
        fs::write(entries.join(name), data).unwrap();
    }
    let list = game.run(&["list"]);
    assert_eq!(list["total"], 1);
    assert_eq!(list["results"][0]["id"], valid["id"]);
    assert_eq!(list["warnings"].as_array().unwrap().len(), 3);
}

#[cfg(unix)]
#[test]
fn linked_data_directories_and_scripts_cannot_escape_the_project() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let game = Game::new(tmp.path(), "Game");
    let outside = tmp.path().join("outside.luau");
    fs::write(&outside, "return 1").unwrap();
    symlink(outside, game.root.join("script.luau")).unwrap();
    symlink(".braindead/.gitignore", game.root.join("alias.luau")).unwrap();
    for path in ["script.luau", "alias.luau"] {
        game.reject(&[
            "save", "--kind", "fix", "--title", "Shop", "--text", "Verified", "--path", path,
        ]);
    }
    let dir = game.root.join(".braindead/entries");
    // Rejected writes can leave a lock file, so preserve the entire directory.
    fs::rename(&dir, tmp.path().join("original-entries")).unwrap();
    symlink(tmp.path(), dir).unwrap();
    game.reject(&["list"]);
}
