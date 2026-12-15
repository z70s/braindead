//! 1.0 Luau index at game scale through the CLI. Warm runs trust settled
//! change stamps, read every changed file and a sample of the rest, and still
//! see same-length edits whose write time was put back. Caches stay private.
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread::sleep,
    time::Duration,
};

const FILES: usize = 1500;

fn success(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn relative(i: usize) -> String {
    let side = ["server", "client", "shared"][i % 3];
    format!("src/{side}/Group{:02}/Module{i:05}.luau", i % 40)
}

/// Same length for every tag of the same length.
fn module(i: usize, tag: &str) -> String {
    format!(
        "local M{i:05} = {{}}\n\nfunction M{i:05}.{tag}(value: number): number\n\treturn value + {i}\nend\n\nreturn M{i:05}\n"
    )
}

fn caches(home: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![home.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for item in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = item.path();
            if path.is_dir() {
                stack.push(path);
            } else if item.file_name() == "luau-v1.cache" {
                found.push(path);
            }
        }
    }
    found
}

struct Game {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl Game {
    fn new(files: usize) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Scale place");
        let home = temp.path().join("home");
        for i in 0..files {
            let path = root.join(relative(i));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, module(i, "alpha")).unwrap();
        }
        let game = Self {
            _temp: temp,
            root,
            home,
        };
        game.run(&["init"]);
        game
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_braindead"));
        cmd.current_dir(&self.root)
            .env("BRAINDEAD_HOME", &self.home)
            .env_remove("BRAINDEAD_INDEX_CHECK")
            .arg("--json")
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Value {
        success(self.cmd(args).output().unwrap())
    }

    fn index(&self) -> Value {
        self.run(&["index"])
    }

    fn symbols(&self, path: &str) -> String {
        let out = self.run(&["code", "--path", path]);
        assert_eq!(out["total"], 1, "{out}");
        out["files"][0]["symbols"].to_string()
    }
}

fn stat(result: &Value, key: &str) -> u64 {
    result["stats"][key]
        .as_u64()
        .unwrap_or_else(|| panic!("{key} missing: {result}"))
}

#[test]
fn warm_runs_read_little_and_still_catch_every_change() {
    let game = Game::new(FILES);
    let total = FILES as u64;
    let cold = game.index();
    assert_eq!(
        (stat(&cold, "files"), stat(&cold, "parsed")),
        (total, total)
    );
    assert_eq!(cold["stats"]["cache_written"], true);
    assert_eq!(cold["stats"]["schema"], 5);
    assert_eq!(cold["warnings"], json!([]));

    let warm = game.index();
    assert_eq!(
        (stat(&warm, "parsed"), stat(&warm, "reused")),
        (0, total),
        "{warm}"
    );
    assert_eq!(warm["stats"]["cache_written"], false);
    assert_eq!(warm["stats"]["cache"], "loaded");
    assert_eq!(warm["stats"]["check"], "fast");
    assert_eq!(warm["stats"]["bytes"], cold["stats"]["bytes"]);
    // About one in 32 settled files is reread as a sample.
    assert!(stat(&warm, "read") < total / 4, "{warm}");
    assert_eq!(stat(&warm, "read") + stat(&warm, "trusted"), total);
    assert_eq!(warm["warnings"], json!([]));

    // A same-length edit with its write time put back.
    sleep(Duration::from_millis(50));
    let target = relative(7);
    let file = game.root.join(&target);
    let before = fs::metadata(&file).unwrap();
    fs::write(&file, module(7, "bravo")).unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(before.modified().unwrap())
        .unwrap();
    let after = fs::metadata(&file).unwrap();
    assert_eq!(before.len(), after.len());
    assert_eq!(before.modified().unwrap(), after.modified().unwrap());
    let edited = game.index();
    assert_eq!(
        (stat(&edited, "parsed"), stat(&edited, "reused")),
        (1, total - 1),
        "{edited}"
    );
    let symbols = game.symbols(&target);
    assert!(symbols.contains("M00007.bravo"), "{symbols}");
    assert!(!symbols.contains("M00007.alpha"), "{symbols}");

    // Delete one script, move another to the other side of the game.
    fs::remove_file(game.root.join(relative(10))).unwrap();
    let moved = "src/client/Moved/Module00011.luau";
    fs::create_dir_all(game.root.join("src/client/Moved")).unwrap();
    fs::rename(game.root.join(relative(11)), game.root.join(moved)).unwrap();
    let changed = game.index();
    assert_eq!(stat(&changed, "files"), total - 1);
    assert_eq!(
        (stat(&changed, "removed"), stat(&changed, "parsed")),
        (2, 1),
        "{changed}"
    );
    assert_eq!(
        game.run(&["code", "--path", moved])["files"][0]["side"],
        "client"
    );
    let gone = game
        .cmd(&["code", "--path", &relative(10)])
        .output()
        .unwrap();
    assert!(!gone.status.success(), "deleted script still indexed");

    // Strict evidence: every file read and hashed, nothing reparsed.
    let strict = success(
        game.cmd(&["index"])
            .env("BRAINDEAD_INDEX_CHECK", "verify")
            .output()
            .unwrap(),
    );
    assert_eq!(strict["stats"]["check"], "verify");
    assert_eq!(
        (stat(&strict, "read"), stat(&strict, "parsed")),
        (total - 1, 0),
        "{strict}"
    );
    let rebuilt = game.run(&["index", "--rebuild"]);
    assert_eq!(stat(&rebuilt, "parsed"), total - 1);
    assert_eq!(stat(&game.index(), "parsed"), 0);
}

#[test]
fn newly_linked_script_never_reuses_warm_facts_for_a_visible_alias() {
    let game = Game::new(4);
    let first = relative(1);
    let script = game.root.join(&first);
    sleep(Duration::from_millis(150));
    assert_eq!(stat(&game.index(), "files"), 4);
    let alias = game.root.join("second-name.txt");
    fs::hard_link(&script, &alias).unwrap();
    fs::write(&alias, module(1, "bravo")).unwrap();
    let index = game.index();
    assert_eq!(stat(&index, "files"), 3, "{index}");
    assert_eq!(stat(&index, "removed"), 1);
    assert!(
        !game
            .cmd(&["code", "--path", &first])
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::remove_file(alias).unwrap();
    assert!(game.symbols(&first).contains("M00001.bravo"));
}

#[test]
fn damaged_old_and_foreign_caches_recover_without_trusting_their_records() {
    let game = Game::new(60);
    game.index();
    let found = caches(&game.home);
    assert_eq!(found.len(), 1, "{found:?}");
    let cache = &found[0];

    fs::write(
        cache,
        b"braindead-luau 5 x y\n{\"path\":\"../outside.luau\"}\t{}\n",
    )
    .unwrap();
    let healed = game.index();
    assert_eq!(healed["stats"]["cache"], "recovered");
    assert_eq!(stat(&healed, "parsed"), 60);
    assert!(!healed["warnings"].as_array().unwrap().is_empty());
    let quiet = game.index();
    assert_eq!((stat(&quiet, "parsed"), stat(&quiet, "removed")), (0, 0));
    assert_eq!(quiet["warnings"], json!([]));

    // A 0.9 cache (schema 4) is replaced quietly, in place.
    fs::write(cache, b"braindead-luau 4 a b\n{\"path\":\"src/x.luau\"}\n").unwrap();
    let upgraded = game.index();
    assert_eq!(upgraded["stats"]["cache"], "upgraded");
    assert_eq!(stat(&upgraded, "parsed"), 60);
    assert_eq!(upgraded["warnings"], json!([]));
    assert_eq!(caches(&game.home).len(), 1);
    assert_eq!(game.index()["stats"]["cache"], "loaded");

    // A copy of the game is a different project: nothing is reused.
    let copy = game.root.with_file_name("Copied place");
    for i in 0..60 {
        let path = copy.join(relative(i));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(game.root.join(relative(i)), path).unwrap();
    }
    let other = Game {
        _temp: tempfile::tempdir().unwrap(),
        root: copy,
        home: game.home.clone(),
    };
    other.run(&["init"]);
    let fresh = other.index();
    assert_eq!((stat(&fresh, "reused"), stat(&fresh, "parsed")), (0, 60));
    assert_eq!(stat(&game.index(), "parsed"), 0);
}

#[test]
fn concurrent_runs_and_a_writer_leave_a_cache_that_agrees_with_the_files() {
    let game = Game::new(400);
    let runs: Vec<_> = (0..4)
        .map(|_| {
            game.cmd(&["index"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let target = relative(3);
    for tag in ["bravo", "gamma", "delta"] {
        fs::write(game.root.join(&target), module(3, tag)).unwrap();
    }
    for run in runs {
        assert_eq!(
            success(run.wait_with_output().unwrap())["stats"]["files"],
            400
        );
    }
    let settled = game.index();
    assert_eq!(settled["warnings"], json!([]));
    assert!(game.symbols(&target).contains("M00003.delta"));
    let strict = success(
        game.cmd(&["index"])
            .env("BRAINDEAD_INDEX_CHECK", "verify")
            .output()
            .unwrap(),
    );
    assert_eq!(stat(&strict, "parsed"), 0, "{strict}");
    assert_eq!(strict["warnings"], json!([]));
}
