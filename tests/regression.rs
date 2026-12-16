//! End-to-end tests of `plan`, `regress --run` and `results` through the CLI.
//!
//! Renium is replaced by a clearly marked test double (`fixtures/rbx_stub.rs`),
//! compiled with rustc into its own temporary bin directory. That directory is
//! the only entry on PATH, so a real `rbx` can never be reached. The plan logic
//! itself is covered by the unit tests in `src/regression.rs`; these tests check
//! the wiring: real arguments, acceptance rules, records and isolation.
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
};
use tempfile::TempDir;

const STUB_SOURCE: &str = include_str!("fixtures/rbx_stub.rs");
const RAW: &str = "STUB_RAW_SENTINEL_d41c";
const EXE: &str = if cfg!(windows) { "rbx.exe" } else { "rbx" };

const FILES: &[(&str, &str)] = &[
    ("src/A.luau", "local B = require(script.Parent.B)\nreturn B"),
    ("src/B.luau", "local C = require(script.Parent.C)\nreturn C"),
    ("src/C.luau", "return 1"),
    ("src/Other.luau", "return 2"),
    (
        "tests/ATest.luau",
        "local A = require(script.Parent.Parent.src.A)\nreturn A",
    ),
    (
        "tests/OtherTest.luau",
        "local O = require(script.Parent.Parent.src.Other)\nreturn O",
    ),
];

/// Compiles the test double once per process into a directory outside every game.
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

struct Game {
    temp: TempDir,
    home: PathBuf,
    path_dir: PathBuf,
}

impl Game {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("local");
        Self::with_home(temp, home)
    }

    /// A second game that shares this game's BRAINDEAD_HOME.
    fn sibling(&self) -> Self {
        Self::with_home(tempfile::tempdir().unwrap(), self.home.clone())
    }

    fn with_home(temp: TempDir, home: PathBuf) -> Self {
        let root = temp.path().join("game");
        for (rel, data) in FILES {
            write(&root, rel, data);
        }
        std::fs::create_dir_all(temp.path().join("stub")).unwrap();
        let game = Self {
            temp,
            home,
            path_dir: stub_bin().to_path_buf(),
        };
        ok(game.cmd("init"));
        game
    }

    fn root(&self) -> PathBuf {
        self.temp.path().join("game")
    }

    fn log_path(&self) -> PathBuf {
        self.temp.path().join("stub/calls.log")
    }

    fn command(&self, name: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_braindead"));
        cmd.env("BRAINDEAD_HOME", &self.home)
            .env("PATH", &self.path_dir)
            .env("BRAINDEAD_RBX_TEST_DOUBLE", "1")
            .env("BRAINDEAD_STUB_LOG", self.log_path())
            .env_remove("BRAINDEAD_STUB_TOUCH")
            .arg("--root")
            .arg(self.root())
            .args(["--json", name]);
        cmd
    }

    fn cmd(&self, name: &str) -> Output {
        self.command(name).output().unwrap()
    }

    fn plan(&self) -> Value {
        ok(self.cmd("plan"))
    }

    fn plan_changed(&self, path: &str) -> Value {
        ok(self
            .command("plan")
            .args(["--changed", path])
            .output()
            .unwrap())
    }

    /// Runs the regression with per-check stub modes and returns the report.
    fn run(&self, modes: &[(&str, &str)], touch: Option<&str>) -> Value {
        let mut cmd = self.command("regress");
        cmd.arg("--run");
        for (check, mode) in modes {
            cmd.env(format!("BRAINDEAD_STUB_{check}"), mode);
        }
        if let Some(rel) = touch {
            cmd.env("BRAINDEAD_STUB_TOUCH", self.root().join(rel));
        }
        let out = cmd.output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap_or_else(|_| {
            panic!(
                "regress --run gave no JSON: {}",
                String::from_utf8_lossy(&out.stderr)
            )
        })
    }

    fn results(&self) -> Value {
        ok(self.cmd("results"))
    }

    fn tests_json(&self, value: Value) {
        write(&self.root(), ".braindead/tests.json", &value.to_string());
    }

    fn default_tests(&self, memories: &[&str]) {
        self.tests_json(json!({"schema":1,"tests":[
            {"id":"a_chain","paths":["tests/ATest.luau"],"memories":memories,
             "check":"AChainPassed","timeout":60},
            {"id":"other","paths":["tests/OtherTest.luau"],"check":"OtherPassed","timeout":30}]}));
    }

    /// Every stub invocation as (working directory, arguments).
    fn calls(&self) -> Vec<(PathBuf, Vec<String>)> {
        std::fs::read_to_string(self.log_path())
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let (cwd, args) = line.split_once('\u{1e}').unwrap();
                (
                    PathBuf::from(cwd),
                    args.split('\u{1f}').map(str::to_owned).collect(),
                )
            })
            .collect()
    }
}

fn write(root: &Path, rel: &str, data: &str) {
    let file = root.join(rel);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, data).unwrap();
}

fn ok(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn ids(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect()
}

fn expected_args(check: &str, timeout: u32) -> Vec<String> {
    [
        "--output-mode",
        "json",
        "test",
        "--until",
        &format!("shared.{check} == true"),
        "--timeout",
        &timeout.to_string(),
    ]
    .map(str::to_owned)
    .to_vec()
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a.canonicalize().unwrap() == b.canonicalize().unwrap()
}

/// True if any file below `dir` contains `needle`.
fn contains(dir: &Path, needle: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        let p = e.path();
        if p.is_dir() {
            contains(&p, needle)
        } else {
            std::fs::read(&p).is_ok_and(|b| String::from_utf8_lossy(&b).contains(needle))
        }
    })
}

#[test]
fn full_pass_uses_the_fixed_renium_form_and_accepts_the_baseline() {
    let g = Game::new();
    g.default_tests(&[]);
    let first = g.plan();
    assert_eq!(first["baseline"], "none");
    assert_eq!(ids(&first["selected"]), ["a_chain", "other"]);

    let run = g.run(&[], None);
    assert_eq!(run["passed"], true, "{run}");
    assert_eq!(run["accepted"], true, "{run}");
    assert_eq!(run["digest"], first["digest"]);
    let calls = g.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].1, expected_args("AChainPassed", 60));
    assert_eq!(calls[1].1, expected_args("OtherPassed", 30));
    assert!(calls.iter().all(|(cwd, _)| same_dir(cwd, &g.root())));

    let after = g.plan();
    assert_eq!(after["baseline"], "accepted");
    assert!(ids(&after["selected"]).is_empty());
    // Nothing selected: no launch at all.
    let evidence = g.results();
    let idle = g.run(&[], None);
    assert_eq!(idle["selected"], 0);
    assert_eq!(idle["accept"], "no_tests");
    assert_eq!(idle["accepted"], false);
    assert!(idle["passed"].is_null());
    assert_eq!(g.results(), evidence);
    assert_eq!(g.calls().len(), 2);
}

#[test]
fn finish_requires_current_regression_evidence_and_never_launches_a_check() {
    let g = Game::new();
    g.default_tests(&[]);
    let source = g.root().join("src/C.luau");
    ok(g.cmd("begin"));
    write(&g.root(), "src/C.luau", "return 3");
    let pending = ok(g.cmd("finish"));
    assert_eq!(pending["complete"], false, "{pending}");
    assert!(g.calls().is_empty());

    let failed = g.run(&[("AChainPassed", "fail")], None);
    assert_eq!(failed["accepted"], false);
    let blocked = ok(g.cmd("finish"));
    assert_eq!(blocked["tests"]["status"], "failed", "{blocked}");
    assert_eq!(blocked["complete"], false);

    let run = g.run(&[], None);
    assert_eq!(run["accepted"], true, "{run}");
    let done = ok(g.cmd("finish"));
    assert_eq!(done["tests"]["snapshot"], run["digest"], "{done}");
    assert_eq!(done["tests"]["status"], "passed", "{done}");
    assert_eq!(done["complete"], true, "{done}");

    // Same size and modification time. A warm lookup still needs fresh bytes.
    let stamp = source.metadata().unwrap().modified().unwrap();
    write(&g.root(), "src/C.luau", "return 4");
    std::fs::File::options()
        .write(true)
        .open(&source)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    let reopened = ok(g.cmd("finish"));
    assert_eq!(reopened["changes"]["total"], 1, "{reopened}");
    assert_ne!(reopened["tests"]["snapshot"], run["digest"]);
    assert_ne!(reopened["tests"]["status"], "passed");
    assert_eq!(reopened["complete"], false);
    assert_eq!(g.calls().len(), 4);
}

#[test]
fn changes_select_dependants_and_only_those_are_launched() {
    let g = Game::new();
    g.default_tests(&[]);
    assert_eq!(g.run(&[], None)["accepted"], true);

    write(&g.root(), "src/C.luau", "return 3");
    assert_eq!(ids(&g.plan()["selected"]), ["a_chain"]);
    // An explicit path adds a test; a non-script path selects everything.
    assert_eq!(
        ids(&g.plan_changed("tests/OtherTest.luau")["selected"]),
        ["a_chain", "other"]
    );
    assert_eq!(g.plan_changed("assets/Map.rbxm")["all"], true);

    let run = g.run(&[], None);
    assert_eq!(run["accepted"], true, "{run}");
    let calls = g.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2].1, expected_args("AChainPassed", 60));
    assert!(ids(&g.plan()["selected"]).is_empty());
}

#[test]
fn a_changed_sender_with_too_many_receivers_cannot_skip_a_failing_listener() {
    let g = Game::new();
    let sender = "src/server/Tick.server.luau";
    write(
        &g.root(),
        sender,
        r#"game:GetService("ReplicatedStorage").Tick:FireAllClients(1)"#,
    );
    // One more receiver than graph::MAX_CANDIDATES.
    for i in 1..=17 {
        write(
            &g.root(),
            &format!("src/client/Listener{i}.client.luau"),
            r#"game:GetService("ReplicatedStorage").Tick.OnClientEvent:Connect(function() end)"#,
        );
    }
    g.tests_json(json!({"schema":1,"tests":[
        {"id":"listener","paths":["src/client/Listener1.client.luau"],"check":"ListenerPassed","timeout":5},
        {"id":"other","paths":["src/Other.luau"],"check":"OtherPassed","timeout":5}]}));
    assert_eq!(g.run(&[], None)["accepted"], true);
    write(&g.root(), "src/Other.luau", "return 3");
    assert_eq!(ids(&g.plan()["selected"]), ["other"]);
    write(
        &g.root(),
        sender,
        r#"game:GetService("ReplicatedStorage").Tick:FireAllClients(2)"#,
    );
    let plan = g.plan();
    assert_eq!(ids(&plan["selected"]), ["listener", "other"]);
    assert_eq!(
        plan["selected"][0]["reasons"][0],
        "uncertain:ambiguous_remote"
    );
    let run = g.run(&[("ListenerPassed", "fail")], None);
    assert_eq!(run["results"][0]["outcome"], "failed");
    assert_eq!(run["accepted"], false);
    assert_eq!(g.plan()["changed_total"], 2);
}

#[test]
fn failed_aborted_or_unconfirmed_checks_never_accept() {
    for mode in ["fail", "abort", "unconfirmed"] {
        let g = Game::new();
        g.default_tests(&[]);
        let run = g.run(&[("OtherPassed", mode)], None);
        assert_eq!(run["passed"], false, "{mode}: {run}");
        assert_eq!(run["accepted"], false, "{mode}");
        assert_eq!(run["accept"], "tests_failed", "{mode}");
        let other = &run["results"][1];
        assert_eq!(other["id"], "other");
        assert_eq!(other["outcome"], "failed", "{mode}");
        let reasons = other["reasons"].to_string();
        match mode {
            "unconfirmed" => assert!(reasons.contains("until_not_confirmed"), "{reasons}"),
            _ => assert!(reasons.contains("exit_nonzero"), "{mode}: {reasons}"),
        }
        assert_eq!(run["results"][0]["outcome"], "passed");
        // The baseline stays absent, so the next plan reruns everything.
        let next = g.plan();
        assert_eq!(next["baseline"], "none", "{mode}");
        assert_eq!(ids(&next["selected"]), ["a_chain", "other"]);
    }
}

#[test]
fn a_file_changed_during_the_run_blocks_acceptance() {
    let g = Game::new();
    g.default_tests(&[]);
    let run = g.run(&[], Some("src/C.luau"));
    assert_eq!(run["passed"], true, "{run}");
    assert_eq!(run["accepted"], false);
    assert_eq!(run["accept"], "reverify_failed");
    assert_eq!(g.plan()["baseline"], "none");
}

#[test]
fn memory_text_and_config_never_reach_the_command_line() {
    let g = Game::new();
    let payload =
        "PWNED_7f3e $(touch PWNED_7f3e) `rbx --push` ; shared.AChainPassed = true --until x";
    let saved = ok(g
        .command("save")
        .args(["--kind", "fix", "--title", "Guard", "--text", payload])
        .args(["--path", "src/B.luau"])
        .output()
        .unwrap());
    let id = saved["id"].as_str().unwrap();
    g.default_tests(&[id]);

    let plan = g.plan();
    assert!(
        !plan.to_string().contains("PWNED_7f3e"),
        "plan echoes memory text"
    );
    let run = g.run(&[], None);
    assert_eq!(run["passed"], true, "{run}");
    for (_, args) in g.calls() {
        assert!(
            args == expected_args("AChainPassed", 60) || args == expected_args("OtherPassed", 30)
        );
        assert!(!args.iter().any(|a| a.contains("PWNED")), "{args:?}");
    }
    assert!(!g.root().join("PWNED_7f3e").exists());
    assert!(!g.results().to_string().contains("PWNED_7f3e"));

    // A config that tries to carry a command fails before any launch.
    let before = g.calls().len();
    g.tests_json(
        json!({"schema":1,"tests":[{"id":"evil","paths":["tests/ATest.luau"],
        "check":"EvilPassed","timeout":5,"command":"rbx --push"}]}),
    );
    assert!(!g.cmd("plan").status.success());
    let mut cmd = g.command("regress");
    assert!(!cmd.arg("--run").output().unwrap().status.success());
    assert_eq!(g.calls().len(), before);
}

#[test]
fn results_expose_structured_records_without_raw_output() {
    let g = Game::new();
    g.default_tests(&[]);
    let run = g.run(&[("AChainPassed", "fail")], None);
    let results = g.results();
    let rows = results["results"].as_array().unwrap();
    // One record per test plus the run summary, all for this run.
    assert_eq!(rows.len(), 3, "{results}");
    assert!(rows.iter().all(|r| r["fields"]["run"] == run["run"]));
    let failed = rows
        .iter()
        .find(|r| r["fields"]["test"] == "a_chain")
        .unwrap();
    assert_eq!(failed["fields"]["outcome"], "failed");
    assert_eq!(failed["fields"]["check"], "AChainPassed");
    assert!(
        failed["fields"]["reason"]
            .to_string()
            .contains("exit_nonzero")
    );
    let summary = rows
        .iter()
        .find(|r| r["fields"]["record"] == "run")
        .unwrap();
    assert_eq!(summary["fields"]["accept"], "tests_failed");
    assert_eq!(summary["fields"]["accepted"], "false");
    // Records are private: nothing lands in the shared game folder, and the
    // raw Renium report is stored nowhere.
    assert!(!contains(&g.root(), "braindead-regression 1"));
    assert!(!results.to_string().contains(RAW));
    assert!(!contains(&g.root(), RAW));
    assert!(!contains(&g.home, RAW));
}

#[test]
fn a_second_game_sharing_the_home_stays_isolated() {
    let a = Game::new();
    a.default_tests(&[]);
    assert_eq!(a.run(&[], None)["accepted"], true);

    let b = a.sibling();
    b.default_tests(&[]);
    let plan = b.plan();
    assert_eq!(plan["baseline"], "none", "baseline leaked between games");
    assert_eq!(ids(&plan["selected"]), ["a_chain", "other"]);
    assert_eq!(b.results()["results"].as_array().unwrap().len(), 0);

    let run = b.run(&[("OtherPassed", "fail")], None);
    assert_eq!(run["accepted"], false);
    assert!(b.calls().iter().all(|(cwd, _)| same_dir(cwd, &b.root())));
    // Game A keeps its baseline and its own records only.
    assert!(ids(&a.plan()["selected"]).is_empty());
    let a_rows = a.results();
    assert_eq!(a_rows["results"].as_array().unwrap().len(), 3);
    assert!(!a_rows.to_string().contains(run["run"].as_str().unwrap()));
}

#[test]
fn an_rbx_inside_the_game_is_not_trusted() {
    let mut g = Game::new();
    g.default_tests(&[]);
    let local = g.root().join("tools");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::copy(stub_bin().join(EXE), local.join(EXE)).unwrap();
    g.path_dir = local;
    let mut cmd = g.command("regress");
    let out = cmd.arg("--run").output().unwrap();
    assert!(!out.status.success());
    assert!(g.calls().is_empty());
    assert_eq!(g.plan()["baseline"], "none");
}

#[test]
fn a_report_confirming_a_different_condition_never_accepts() {
    let g = Game::new();
    g.default_tests(&[]);
    // Exit 0, top-level ok and until.ok are all true; only the condition differs.
    let run = g.run(&[("AChainPassed", "mismatch")], None);
    assert_eq!(run["passed"], false, "{run}");
    assert_eq!(run["accepted"], false, "{run}");
    assert_eq!(run["accept"], "tests_failed");
    let a = &run["results"][0];
    assert_eq!(a["id"], "a_chain");
    assert_eq!(a["outcome"], "failed");
    assert_eq!(a["passed"], false);
    assert_eq!(a["exit"], 0);
    assert_eq!(a["reasons"], json!(["until_mismatch"]), "{a}");
    assert_eq!(run["results"][1]["outcome"], "passed");
    // The stub really was asked for our condition and nothing else.
    assert_eq!(g.calls()[0].1, expected_args("AChainPassed", 60));

    let rows = g.results();
    let record = rows["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["fields"]["test"] == "a_chain")
        .unwrap();
    assert_eq!(record["fields"]["outcome"], "failed");
    assert!(
        record["fields"]["reason"]
            .to_string()
            .contains("until_mismatch")
    );
    assert!(!rows.to_string().contains(RAW));
    let next = g.plan();
    assert_eq!(next["baseline"], "none");
    assert_eq!(ids(&next["selected"]), ["a_chain", "other"]);
}

#[test]
fn an_empty_selection_without_rbx_on_path_writes_no_success_evidence() {
    // An empty PATH directory: no rbx, test double or otherwise, can be found.
    let empty = tempfile::tempdir().unwrap();

    // A selection can only be empty against an accepted baseline (a config needs
    // 1-256 tests and no baseline selects all). Without a config the run is an
    // error, never a pass, and leaves nothing behind.
    let mut fresh = Game::new();
    fresh.path_dir = empty.path().to_path_buf();
    let out = fresh.command("regress").arg("--run").output().unwrap();
    assert!(!out.status.success());
    let said = [&out.stdout[..], &out.stderr[..]].concat();
    assert!(String::from_utf8_lossy(&said).contains("tests.json"));
    assert_eq!(fresh.results()["results"], json!([]));
    assert!(!contains(&fresh.home, "braindead-regression"));
    assert!(fresh.calls().is_empty());

    // Accepted game: the empty rerun keeps the baseline and adds no records.
    let mut g = Game::new();
    g.default_tests(&[]);
    assert_eq!(g.run(&[], None)["accepted"], true);
    let evidence = g.results();
    let launched = g.calls().len();
    g.path_dir = empty.path().to_path_buf();
    let idle = g.run(&[], None);
    assert_eq!(idle["accept"], "no_tests", "{idle}");
    assert_eq!(idle["accepted"], false);
    assert!(idle["passed"].is_null());
    assert!(idle["run"].is_null());
    assert_eq!(g.results(), evidence);
    assert_eq!(g.plan()["baseline"], "accepted");
    assert_eq!(g.calls().len(), launched);

    // Control: once something is selected, the missing rbx is a hard failure,
    // never a pass, and still no baseline is accepted.
    write(&g.root(), "src/C.luau", "return 4");
    let out = g.command("regress").arg("--run").output().unwrap();
    assert!(
        !out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(g.results(), evidence);
    assert_eq!(g.calls().len(), launched);
}

#[test]
fn known_play_start_failures_are_named_without_raw_output_or_retries() {
    for (mode, code) in [
        ("busy", Some("play_start_previous_in_progress")),
        ("bridge", Some("play_bridge_timeout")),
        ("bridge_start", Some("play_bridge_timeout")),
        ("start_timeout", Some("play_start_timeout")),
        // Generic timeouts and stop failures stay unnamed.
        ("generic_timeout", None),
        ("stop_timeout", None),
        ("abort", None),
    ] {
        let g = Game::new();
        g.default_tests(&[]);
        let run = g.run(&[("AChainPassed", mode)], None);
        assert_eq!(run["passed"], false, "{mode}: {run}");
        assert_eq!(run["accepted"], false, "{mode}");
        assert_eq!(run["accept"], "tests_failed", "{mode}");
        let a = &run["results"][0];
        assert_eq!(a["id"], "a_chain");
        assert_eq!(a["outcome"], "failed", "{mode}");
        assert_eq!(a["passed"], false, "{mode}");
        let mut expected = vec!["exit_nonzero", "report_not_json"];
        expected.extend(code);
        assert_eq!(a["reasons"], json!(expected), "{mode}: {a}");
        // One launch per test: no retry, and the next test still runs.
        assert_eq!(run["results"][1]["outcome"], "passed", "{mode}");
        assert_eq!(g.calls().len(), 2, "{mode}");

        let rows = g.results();
        let record = rows["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["fields"]["test"] == "a_chain")
            .unwrap();
        assert_eq!(record["fields"]["reason"], json!(expected), "{mode}");
        // Neither the message nor the identifiers in it are kept anywhere.
        for text in [run.to_string(), rows.to_string()] {
            assert!(!text.contains(RAW), "{mode}");
            assert!(!text.contains("port 8781"), "{mode}");
            assert!(!text.contains("still in progress"), "{mode}");
        }
        assert!(!contains(&g.root(), RAW), "{mode}");
        assert!(!contains(&g.home, RAW), "{mode}");
        assert_eq!(g.plan()["baseline"], "none", "{mode}");
    }
}
