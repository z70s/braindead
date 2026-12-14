//! End-to-end tests of the paged public `plan` preview through the CLI.
//!
//! The preview pages `selected`, `skipped`, `changed`, `impacted`, `warnings`
//! and `uncertain` with one shared offset, while `regress --run` keeps working
//! on the complete plan. Renium is replaced by the clearly marked test double
//! `fixtures/rbx_stub.rs`, compiled into its own temporary bin directory that
//! is the only entry on PATH, so a real `rbx` can never be reached.
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
};
use tempfile::TempDir;

const STUB_SOURCE: &str = include_str!("fixtures/rbx_stub.rs");
const EXE: &str = if cfg!(windows) { "rbx.exe" } else { "rbx" };
/// More tests than the default page of 8, so every list needs a second page.
const COUNT: usize = 13;

fn stub_bin() -> &'static Path {
    static BIN: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    &BIN.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("rbx_stub.rs");
        std::fs::write(&src, STUB_SOURCE).unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let out = Command::new(rustc)
            .args(["--edition", "2021", "-o"])
            .arg(bin.join(EXE))
            .arg(&src)
            .output()
            .expect("rustc is needed to build the rbx test double");
        assert!(
            out.status.success(),
            "building the rbx test double failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        (dir, bin)
    })
    .1
}

fn write(root: &Path, rel: &str, data: &str) {
    let file = root.join(rel);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, data).unwrap();
}

fn test_id(i: usize) -> String {
    format!("t{i:02}")
}

fn test_path(i: usize) -> String {
    format!("tests/T{i:02}Test.luau")
}

struct Game {
    temp: TempDir,
}

impl Game {
    /// A game with `COUNT` independent tests, each guarding its own file.
    fn new() -> Self {
        let game = Self {
            temp: tempfile::tempdir().unwrap(),
        };
        let root = game.root();
        std::fs::create_dir_all(game.temp.path().join("stub")).unwrap();
        let mut tests = Vec::new();
        for i in 0..COUNT {
            write(&root, &test_path(i), &format!("return {i}"));
            tests.push(json!({"id":test_id(i),"paths":[test_path(i)],
                "check":format!("Check{i:02}"),"timeout":30}));
        }
        let ok_init = game.cmd(&["init"]);
        assert!(
            ok_init.status.success(),
            "{}",
            String::from_utf8_lossy(&ok_init.stderr)
        );
        write(
            &root,
            ".braindead/tests.json",
            &json!({"schema":1,"tests":tests}).to_string(),
        );
        game
    }

    fn root(&self) -> PathBuf {
        self.temp.path().join("game")
    }

    fn log_path(&self) -> PathBuf {
        self.temp.path().join("stub/calls.log")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_braindead"));
        cmd.env("BRAINDEAD_HOME", self.temp.path().join("local"))
            .env("PATH", stub_bin())
            .env("BRAINDEAD_RBX_TEST_DOUBLE", "1")
            .env("BRAINDEAD_STUB_LOG", self.log_path())
            .env_remove("BRAINDEAD_STUB_TOUCH")
            .arg("--root")
            .arg(self.root())
            .arg("--json")
            .args(args);
        cmd
    }

    fn cmd(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn plan(&self, args: &[&str]) -> Value {
        let mut all = vec!["plan"];
        all.extend_from_slice(args);
        ok(self.cmd(&all))
    }

    fn calls(&self) -> usize {
        std::fs::read_to_string(self.log_path())
            .unwrap_or_default()
            .lines()
            .count()
    }
}

fn ok(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn ids(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_owned())
        .collect()
}

fn paths(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|t| t["path"].as_str().unwrap().to_owned())
        .collect()
}

fn all_ids() -> Vec<String> {
    (0..COUNT).map(test_id).collect()
}

/// Every test file as one explicit `--changed` list.
fn all_changed() -> String {
    (0..COUNT).map(test_path).collect::<Vec<_>>().join("\n")
}

#[test]
fn the_default_preview_shows_eight_rows_and_says_how_many_exist() {
    let g = Game::new();
    let changed = all_changed();
    let p = g.plan(&["--changed", &changed]);
    assert_eq!(p["baseline"], "none");
    assert_eq!(p["all"], true, "without a baseline every test still counts");
    assert_eq!(p["limit"], 8);
    assert_eq!(p["offset"], 0);
    assert_eq!(ids(&p["selected"]), all_ids()[..8]);
    assert_eq!(p["selected_total"], COUNT);
    assert_eq!(p["changed"].as_array().unwrap().len(), 8);
    assert_eq!(p["changed_total"], COUNT);
    assert_eq!(p["skipped_total"], 0);
    assert_eq!(p["impacted_total"], 0);
    assert_eq!(p["next_offset"], 8);
    assert_eq!(p["truncated"], true);
    assert_eq!(p["capped"], json!([]));
    // Existing fields keep their types.
    assert!(p["digest"].is_string());
    assert!(p["config_digest"].is_string());
    assert!(p["acceptable"].is_boolean());
    assert!(p["warnings"].is_array());
    assert!(p["selected"][0]["reasons"].is_array());
    assert_eq!(p["selected"][0]["expression"], "shared.Check00 == true");
}

#[test]
fn pages_share_one_offset_and_together_cover_every_row() {
    let g = Game::new();
    let changed = all_changed();
    let mut selected = Vec::new();
    let mut changed_rows = Vec::new();
    let mut offset = Some(0u64);
    let mut pages = 0;
    while let Some(o) = offset {
        let o = o.to_string();
        let p = g.plan(&["--changed", &changed, "--limit", "5", "--offset", &o]);
        assert_eq!(p["offset"].to_string(), o);
        assert_eq!(p["selected_total"], COUNT);
        assert_eq!(p["changed_total"], COUNT);
        assert_eq!(p["truncated"], true, "every page of 5 hides rows");
        selected.extend(ids(&p["selected"]));
        changed_rows.extend(paths(&p["changed"]));
        offset = p["next_offset"].as_u64();
        pages += 1;
        assert!(pages <= 3, "paging does not end");
    }
    assert_eq!(pages, 3);
    assert_eq!(selected, all_ids());
    let mut expected: Vec<String> = (0..COUNT).map(test_path).collect();
    expected.sort();
    assert_eq!(changed_rows, expected);

    let second = g.plan(&["--changed", &changed, "--offset", "8"]);
    assert_eq!(ids(&second["selected"]), all_ids()[8..]);
    assert_eq!(second["next_offset"], Value::Null);

    let beyond = g.plan(&["--changed", &changed, "--offset", "99"]);
    assert!(beyond["selected"].as_array().unwrap().is_empty());
    assert_eq!(beyond["selected_total"], COUNT);
    assert_eq!(beyond["next_offset"], Value::Null);
    assert_eq!(beyond["truncated"], true);
}

#[test]
fn limits_are_bounded_and_a_full_page_is_not_truncated() {
    let g = Game::new();
    for bad in ["0", "51"] {
        let out = g.cmd(&["plan", "--limit", bad]);
        assert!(!out.status.success(), "limit {bad} accepted");
    }
    let p = g.plan(&["--limit", "50"]);
    assert_eq!(ids(&p["selected"]), all_ids());
    assert_eq!(p["next_offset"], Value::Null);
    assert_eq!(p["truncated"], false);
}

#[test]
fn the_runner_launches_every_test_and_skipped_rows_page_too() {
    let g = Game::new();
    let preview = g.plan(&["--limit", "1"]);
    assert_eq!(preview["selected_total"], COUNT);

    // The runner works on the complete plan, never on the preview page.
    let out = g.cmd(&["regress", "--run"]);
    let run: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| {
        panic!(
            "regress --run gave no JSON: {}",
            String::from_utf8_lossy(&out.stderr)
        )
    });
    assert_eq!(run["passed"], true, "{run}");
    assert_eq!(run["accepted"], true, "{run}");
    assert_eq!(g.calls(), COUNT);

    // One changed file: one selected, the other twelve skipped over two pages.
    write(&g.root(), &test_path(4), "return 404");
    let first = g.plan(&[]);
    assert_eq!(first["baseline"], "accepted");
    assert_eq!(first["all"], false);
    assert_eq!(ids(&first["selected"]), [test_id(4)]);
    assert_eq!(first["skipped_total"], COUNT - 1);
    assert_eq!(first["skipped"].as_array().unwrap().len(), 8);
    assert_eq!(first["next_offset"], 8);
    assert_eq!(first["truncated"], true);

    let second = g.plan(&["--offset", "8"]);
    assert!(second["selected"].as_array().unwrap().is_empty());
    assert_eq!(second["selected_total"], 1);
    let mut skipped = ids(&first["skipped"]);
    skipped.extend(ids(&second["skipped"]));
    let expected: Vec<String> = all_ids()
        .into_iter()
        .filter(|id| *id != test_id(4))
        .collect();
    assert_eq!(skipped, expected);
    assert_eq!(second["next_offset"], Value::Null);
}
