//! Acceptance tests for the 1.1 agent workflow: `begin`, `sync` and `finish`.
//!
//! Every test builds synthetic games inside its own temporary directory and
//! points `BRAINDEAD_HOME` at a private folder there. `PATH` is an empty
//! directory, so no `rbx`, Studio or other tool can ever be reached. The tests
//! talk only to the CLI and its JSON output. Internal field names beyond the
//! published result shape are avoided on purpose: item rows are matched by
//! the paths and IDs they mention, not by their exact layout.
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

const RAW: &str = "RAW_REPORT_SENTINEL_7f3e";

/// A passing Renium `rbx test` result in the shape `learn` accepts. The
/// sentinel stands in for raw data that must never reach memory.
fn passing_report() -> Value {
    json!({
        "ok": true, "until": {"ok": true}, "stopped": true, "clientResult": RAW,
        "consoleErrors": {"server": {"entries": []}, "clients": [{"entries": []}]}
    })
}

/// A lab is one private home shared by one or more synthetic games.
struct Lab {
    dir: TempDir,
}

impl Lab {
    fn new() -> Self {
        let lab = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        fs::create_dir(lab.dir.path().join("empty-bin")).unwrap();
        lab
    }

    fn game(&self, name: &str, files: &[(&str, &str)]) -> Game {
        let root = self.dir.path().join(name);
        for (path, text) in files {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        fs::create_dir_all(&root).unwrap();
        let game = Game {
            root,
            home: self.dir.path().join("home"),
            bin: self.dir.path().join("empty-bin"),
        };
        game.ok(&["init"]);
        game
    }
}

struct Game {
    root: PathBuf,
    home: PathBuf,
    bin: PathBuf,
}

impl Game {
    fn call(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_braindead"))
            .current_dir(&self.root)
            .env("BRAINDEAD_HOME", &self.home)
            .env("PATH", &self.bin)
            .arg("--root")
            .arg(&self.root)
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    }

    /// Runs a command that must succeed. Workflow results are shape-checked.
    fn ok(&self, args: &[&str]) -> Value {
        let out = self.call(args);
        assert!(
            out.status.success(),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let value: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{args:?} printed no JSON ({e}): {out:?}"));
        if matches!(args[0], "begin" | "sync" | "finish") {
            check_shape(args[0], &value);
        }
        value
    }

    /// Runs a command that may be refused. `None` means it failed cleanly.
    fn attempt(&self, args: &[&str]) -> Option<Value> {
        let out = self.call(args);
        if !out.status.success() {
            assert!(
                !String::from_utf8_lossy(&out.stderr).contains("panicked"),
                "{args:?} panicked: {out:?}"
            );
            return None;
        }
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        if matches!(args[0], "begin" | "sync" | "finish") {
            check_shape(args[0], &value);
        }
        Some(value)
    }

    fn write(&self, path: &str, text: &str) {
        let file = self.root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn report(&self, name: &str, text: &str) {
        self.write(&format!(".braindead/reports/{name}"), text);
    }

    fn memory_total(&self) -> u64 {
        self.ok(&["list", "--limit", "50"])["total"]
            .as_u64()
            .unwrap()
    }

    fn memory_dump(&self) -> String {
        self.ok(&["list", "--limit", "50"]).to_string()
    }

    fn save_linked(&self, path: &str, title: &str, text: &str) -> String {
        let note = self.ok(&[
            "save", "--scope", "project", "--kind", "decision", "--title", title, "--text", text,
            "--path", path,
        ]);
        note["id"].as_str().unwrap().to_owned()
    }

    /// Every file outside Braindead's own storage, plus the report folder,
    /// which the workflow may read but never rewrite or remove.
    fn sources(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(dir: &Path, base: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let rel = path.strip_prefix(base).unwrap().to_path_buf();
                let inside = rel.starts_with(".braindead");
                if path.is_dir() {
                    if !inside
                        || rel == Path::new(".braindead")
                        || rel.starts_with(".braindead/reports")
                    {
                        walk(&path, base, out);
                    }
                } else if !inside || rel.starts_with(".braindead/reports") {
                    out.insert(rel, fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.root, &self.root, &mut out);
        out
    }
}

fn count(value: &Value) -> u64 {
    value
        .as_u64()
        .unwrap_or_else(|| panic!("expected a count, got {value}"))
}

fn list<'a>(section: &'a Value, key: &str) -> &'a Vec<Value> {
    section[key]
        .as_array()
        .unwrap_or_else(|| panic!("expected {key} array in {section}"))
}

/// The published result shape. Item layout is deliberately left open.
fn check_shape(command: &str, r: &Value) {
    assert!(r["task"].is_string(), "{r}");
    assert_eq!(r["command"], command, "{r}");
    let open = list(r, "open");
    assert!(open.iter().all(Value::is_string), "open holds codes: {r}");
    assert!(r["partial"].is_boolean(), "{r}");
    // complete is only ever true on a finish without open items.
    assert_eq!(
        r["complete"],
        json!(command == "finish" && open.is_empty()),
        "{r}"
    );
    for key in ["changes", "stale"] {
        let section = &r[key];
        let total = count(&section["total"]);
        let items = list(section, "items");
        assert!(items.len() as u64 <= total, "{key}: {r}");
        assert!(section["partial"].is_boolean(), "{key}: {r}");
        if (items.len() as u64) < total {
            assert_eq!(section["partial"], true, "{key} truncated silently: {r}");
        }
    }
    assert!(r["catalog"].is_object(), "{r}");
    assert!(r.get("tests").is_some_and(|t| !t.is_null()), "{r}");
    let reports = &r["reports"];
    for key in ["imported", "duplicates", "invalid"] {
        count(&reports[key]);
    }
    assert!(reports["partial"].is_boolean(), "{r}");
    list(reports, "items");
    if command == "begin" {
        assert!(r.get("brief").is_some_and(|b| !b.is_null()), "{r}");
    } else {
        assert!(r.get("brief").is_none(), "brief belongs to begin: {r}");
    }
    if let Some(decision) = r.get("decision") {
        assert!(decision.is_null() || decision.is_object(), "{r}");
    }
    if [&r["changes"], &r["stale"], &r["reports"]]
        .iter()
        .any(|s| s["partial"] == true)
    {
        assert_eq!(
            r["partial"], true,
            "section partial without top-level partial: {r}"
        );
    }
}

fn mentions(value: &Value, needle: &str) -> bool {
    value.to_string().contains(needle)
}

/// Reports were imported, possibly again: the comparable parts of a result.
fn stable(r: &Value) -> Value {
    json!([
        r["task"],
        r["complete"],
        r["open"],
        r["changes"],
        r["stale"],
        r["tests"],
        r["catalog"]
    ])
}

const DOC: &str = "--- Documented module.\n";

fn shop_game(lab: &Lab, name: &str) -> Game {
    lab.game(
        name,
        &[
            ("src/Shop.luau", format!("{DOC}local Shop = {{}}\nfunction Shop.buy() return 1 end\nreturn Shop\n").as_str()),
            ("src/Lantern.luau", format!("{DOC}local Lantern = {{}}\nfunction Lantern.lit() return true end\nreturn Lantern\n").as_str()),
            ("src/Bridge.luau", format!("{DOC}return {{}}\n").as_str()),
            ("src/Plain.luau", "return 0\n"),
            ("tests/ShopTest.luau", "local Shop = require(script.Parent.Parent.src.Shop)\nreturn Shop\n"),
        ],
    )
}

#[test]
fn begin_uses_the_default_task_and_reports_an_unchanged_game() {
    let lab = Lab::new();
    let g = shop_game(&lab, "harbor");
    let before = g.sources();
    let b = g.ok(&["begin", "--query", "shop purchase"]);
    assert_eq!(b["task"], "default");
    assert_eq!(b["changes"]["total"], 0, "{b}");
    assert_eq!(b["stale"]["total"], 0, "{b}");
    assert!(!b["brief"].to_string().is_empty());
    assert_eq!(b["catalog"]["scripts"], 5);
    assert_eq!(b["catalog"]["trusted"], false);
    let s = g.ok(&["sync"]);
    assert_eq!(s["task"], "default");
    assert_eq!(s["changes"]["total"], 0, "{s}");
    let f = g.ok(&["finish"]);
    assert_eq!(f["complete"], true, "{f}");
    assert_eq!(f["open"], json!([]));
    assert_eq!(g.sources(), before, "the workflow changed project files");
}

#[test]
fn edits_and_deletions_after_begin_require_tests_and_block_completion() {
    let lab = Lab::new();
    let g = shop_game(&lab, "harbor");
    // An edit before begin belongs to an earlier task.
    g.write(
        "src/Bridge.luau",
        format!("{DOC}return {{span = 2}}\n").as_str(),
    );
    g.ok(&["begin", "--task", "shop-fix"]);
    g.write(
        "src/Shop.luau",
        format!("{DOC}local Shop = {{}}\nfunction Shop.buy() return 2 end\nreturn Shop\n").as_str(),
    );
    fs::remove_file(g.root.join("src/Lantern.luau")).unwrap();
    let before = g.sources();

    let s = g.ok(&["sync", "--task", "shop-fix"]);
    assert_eq!(s["task"], "shop-fix");
    assert_eq!(count(&s["changes"]["total"]), 2, "{s}");
    assert!(mentions(&s["changes"], "src/Shop.luau"), "{s}");
    assert!(
        mentions(&s["changes"], "src/Lantern.luau"),
        "deletion missed: {s}"
    );
    assert!(
        !mentions(&s["changes"], "src/Bridge.luau"),
        "pre-begin edit leaked: {s}"
    );
    assert!(
        mentions(&s["tests"], "tests/ShopTest.luau"),
        "no test need: {s}"
    );

    let f = g.ok(&["finish", "--task", "shop-fix"]);
    assert_eq!(
        f["complete"], false,
        "untested changes cannot complete: {f}"
    );
    assert!(!f["open"].as_array().unwrap().is_empty());
    assert_eq!(f["changes"], s["changes"]);
    assert_eq!(g.sources(), before, "sync or finish touched project files");
}

#[test]
fn repeated_sync_and_finish_are_idempotent() {
    let lab = Lab::new();
    let g = shop_game(&lab, "harbor");
    g.ok(&["begin"]);
    g.write("src/Plain.luau", "return 1\n");
    g.report("run-1.json", &passing_report().to_string());

    let first = g.ok(&["sync"]);
    assert_eq!(first["reports"]["imported"], 1, "{first}");
    let memories = g.memory_total();
    let second = g.ok(&["sync"]);
    assert_eq!(stable(&second), stable(&first));
    assert_eq!(second["reports"]["imported"], 0, "{second}");
    assert_eq!(second["reports"]["duplicates"], 1, "{second}");

    let f1 = g.ok(&["finish"]);
    let f2 = g.ok(&["finish"]);
    assert_eq!(stable(&f1), stable(&f2));
    assert_eq!(f2["reports"]["imported"], 0);
    assert_eq!(g.memory_total(), memories, "repeats created memory");
    // A finished task can still be checked again without errors.
    assert_eq!(stable(&g.ok(&["sync"]))[3], first["changes"]);
}

#[test]
fn a_changed_source_makes_its_decision_stale_without_rewriting_it() {
    let lab = Lab::new();
    let g = shop_game(&lab, "harbor");
    let shop = g.save_linked(
        "src/Shop.luau",
        "Shop buys stay server side",
        "Price checks run on the server.",
    );
    let lantern = g.save_linked(
        "src/Lantern.luau",
        "Lanterns stay lit",
        "Lanterns never turn off.",
    );
    g.ok(&["begin", "--query", "shop"]);
    g.write(
        "src/Shop.luau",
        format!("{DOC}return {{buy = function() return 3 end}}\n").as_str(),
    );

    let s = g.ok(&["sync"]);
    assert!(mentions(&s["stale"], &shop), "{s}");
    assert!(
        !mentions(&s["stale"], &lantern),
        "unchanged note marked stale: {s}"
    );
    let f = g.ok(&["finish"]);
    assert_eq!(f["complete"], false);
    let note = g.ok(&["get", "--id", &shop]);
    assert_eq!(note["text"], "Price checks run on the server.");
    assert_eq!(note["source_status"], "changed");

    // An outdated revision is refused and leaves the note alone.
    let old = note["updated"].as_str().unwrap().to_owned();
    let stale_data = json!({"confirmed": true, "id": shop, "revision": "1999-01-01T00:00:00Z",
        "path": "src/Shop.luau", "text": "Overwritten."});
    let refused = g.attempt(&["finish", "--data", &stale_data.to_string()]);
    assert!(
        refused
            .as_ref()
            .is_none_or(|r| r.get("decision").is_none_or(Value::is_null)),
        "a stale revision was accepted: {refused:?}"
    );
    assert_eq!(
        g.ok(&["get", "--id", &shop])["text"],
        "Price checks run on the server."
    );

    // After review the current revision revalidates the source.
    let data = json!({"confirmed": true, "id": shop, "revision": old, "path": "src/Shop.luau",
        "text": "Price checks run on the server, including bundles."});
    let reviewed = g.ok(&["finish", "--data", &data.to_string()]);
    assert!(mentions(&reviewed["decision"], &shop), "{reviewed}");
    let note = g.ok(&["get", "--id", &shop]);
    assert_eq!(note["source_status"], "unchanged", "{note}");
    assert!(note["text"].as_str().unwrap().contains("bundles"));
    assert!(!mentions(&g.ok(&["sync"])["stale"], &shop));
}

#[test]
fn a_confirmed_private_decision_survives_a_restart_without_duplicates() {
    let lab = Lab::new();
    let g = shop_game(&lab, "harbor");
    let other = shop_game(&lab, "orchard");
    g.ok(&["begin", "--task", "lights"]);
    let total = g.memory_total();
    let data = json!({"confirmed": true, "title": "Lantern relay uses one remote",
        "text": "All lantern toggles go through one RemoteEvent.", "path": "src/Lantern.luau"});

    for refused in [
        json!({"title": "Lantern relay unconfirmed", "text": "Not confirmed."}),
        json!({"confirmed": false, "title": "Lantern relay unconfirmed", "text": "Not confirmed."}),
        json!({"confirmed": "true", "title": "Lantern relay unconfirmed", "text": "Not confirmed."}),
        json!({"confirmed": true, "title": "Lantern relay without text"}),
    ] {
        let r = g.attempt(&["finish", "--task", "lights", "--data", &refused.to_string()]);
        assert!(
            r.as_ref()
                .is_none_or(|r| r.get("decision").is_none_or(Value::is_null)),
            "{refused}"
        );
    }
    assert_eq!(
        g.memory_total(),
        total,
        "an unconfirmed decision was stored"
    );

    let r = g.ok(&["finish", "--task", "lights", "--data", &data.to_string()]);
    let id = r["decision"]["id"]
        .as_str()
        .expect("decision id")
        .to_owned();
    assert_eq!(g.memory_total(), total + 1);
    let note = g.ok(&["get", "--id", &id]);
    assert_eq!(note["scope"], "private", "{note}");
    assert_eq!(note["source_status"], "unchanged");

    // Sending the same decision again is not a second entry.
    let again = g.attempt(&["finish", "--task", "lights", "--data", &data.to_string()]);
    if let Some(again) = again.and_then(|r| r.get("decision").cloned()) {
        assert!(again.is_null() || mentions(&again, &id), "{again}");
    }
    assert_eq!(g.memory_total(), total + 1, "duplicate decision");

    // A new process and a new task find it. The second game does not.
    let b = g.ok(&["begin", "--task", "next", "--query", "lantern relay remote"]);
    assert!(
        mentions(&b["brief"], &id) || mentions(&b["brief"], "Lantern relay"),
        "{b}"
    );
    let o = other.ok(&["begin", "--query", "lantern relay remote"]);
    assert!(!mentions(&o, &id) && !mentions(&o, "Lantern relay"), "{o}");
    assert!(!other.memory_dump().contains("Lantern relay"));
}

#[test]
fn parallel_tasks_track_their_own_starting_points() {
    let lab = Lab::new();
    let g = shop_game(&lab, "harbor");
    g.ok(&["begin", "--task", "alpha"]);
    g.write("src/Shop.luau", "return 'alpha'\n");
    g.ok(&["begin", "--task", "beta"]);
    g.write("src/Bridge.luau", "return 'beta'\n");

    let beta = g.ok(&["sync", "--task", "beta"]);
    assert!(mentions(&beta["changes"], "src/Bridge.luau"), "{beta}");
    assert!(!mentions(&beta["changes"], "src/Shop.luau"), "{beta}");
    let alpha = g.ok(&["sync", "--task", "alpha"]);
    assert_eq!(alpha["changes"]["total"], 2, "{alpha}");

    g.ok(&["finish", "--task", "beta"]);
    assert_eq!(stable(&g.ok(&["sync", "--task", "alpha"])), stable(&alpha));

    // Concurrent processes for different tasks neither fail nor mix results.
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| g.ok(&["sync", "--task", "alpha"]));
        let b = s.spawn(|| g.ok(&["sync", "--task", "beta"]));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_eq!(a["changes"], alpha["changes"]);
    assert_eq!(b["changes"], beta["changes"]);
}

#[test]
fn two_games_in_one_home_stay_separate() {
    let lab = Lab::new();
    let harbor = shop_game(&lab, "harbor");
    let orchard = shop_game(&lab, "orchard");
    let (h, o) = std::thread::scope(|s| {
        let h = s.spawn(|| harbor.ok(&["begin"]));
        let o = s.spawn(|| orchard.ok(&["begin"]));
        (h.join().unwrap(), o.join().unwrap())
    });
    assert_eq!(h["task"], o["task"]);
    harbor.write("src/Shop.luau", "return 'harbor'\n");
    harbor.report("run.json", &passing_report().to_string());
    assert_eq!(harbor.ok(&["sync"])["changes"]["total"], 1);
    let o = orchard.ok(&["finish"]);
    assert_eq!(o["changes"]["total"], 0, "{o}");
    assert_eq!(o["reports"]["imported"], 0, "{o}");
    assert_eq!(o["complete"], true, "{o}");
}

#[test]
fn small_budgets_truncate_lists_but_keep_exact_totals() {
    let lab = Lab::new();
    let files: Vec<(String, String)> = (0..40)
        .map(|i| (format!("src/Part{i:02}.luau"), format!("{DOC}return {i}\n")))
        .collect();
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let g = lab.game("quarry", &refs);
    let b = g.ok(&["begin", "--budget", "128", "--query", "quarry parts"]);
    assert!(b.to_string().len() <= 128 * 3, "{b}");
    for (path, _) in &files {
        g.write(path, "return -1\n");
    }
    for budget in ["128", "300"] {
        let s = g.ok(&["sync", "--budget", budget]);
        assert!(
            s.to_string().len() <= budget.parse::<usize>().unwrap() * 3,
            "{s}"
        );
        assert_eq!(s["changes"]["total"], 40, "{s}");
        assert!(list(&s["changes"], "items").len() < 40, "{s}");
        assert_eq!(s["changes"]["partial"], true);
        assert_eq!(s["partial"], true);
    }
    for bad in ["0", "127", "16001"] {
        assert!(
            g.attempt(&["sync", "--budget", bad]).is_none(),
            "budget {bad}"
        );
    }
}

#[test]
fn reports_are_imported_once_and_bad_ones_are_counted_not_stored() {
    let lab = Lab::new();
    let g = shop_game(&lab, "harbor");
    g.ok(&["begin"]);
    let memories = g.memory_total();
    g.report("good.json", &passing_report().to_string());
    // Whitespace and a second file name cannot turn a replay into a new run.
    g.report(
        "replay.json",
        &serde_json::to_string_pretty(&passing_report()).unwrap(),
    );
    g.report(
        "unknown.json",
        &json!({"command": "rbx test", "note": RAW}).to_string(),
    );
    g.report("broken.json", "{ not json");
    let mut extra = passing_report();
    extra["durationMs"] = json!(123);
    g.write("out/extra.json", &extra.to_string());
    let before = g.sources();

    let s = g.ok(&["sync", "--report", "out/extra.json"]);
    let reports = &s["reports"];
    assert_eq!(reports["imported"], 2, "{s}");
    assert_eq!(reports["invalid"], 2, "{s}");
    assert_eq!(reports["duplicates"], 1, "{s}");
    assert!(
        !s.to_string().contains(RAW),
        "raw report data in the result"
    );
    assert_eq!(
        g.memory_total(),
        memories + 2,
        "one summary per real report"
    );
    let dump = g.memory_dump();
    assert!(!dump.contains(RAW), "raw report data reached memory");
    assert_eq!(g.sources(), before, "reports were rewritten or removed");

    let again = g.ok(&["finish", "--report", "out/extra.json"]);
    assert_eq!(again["reports"]["imported"], 0, "{again}");
    assert_eq!(again["reports"]["duplicates"], 3, "{again}");
    assert_eq!(g.memory_total(), memories + 2);

    // Missing, outside and absolute explicit reports never import anything.
    fs::write(
        lab.dir.path().join("outside.json"),
        passing_report().to_string(),
    )
    .unwrap();
    let absolute = lab.dir.path().join("outside.json");
    for path in [
        "out/missing.json",
        "../outside.json",
        absolute.to_str().unwrap(),
    ] {
        if let Some(r) = g.attempt(&["finish", "--report", path]) {
            assert_eq!(r["reports"]["imported"], 0, "{path}: {r}");
            assert!(count(&r["reports"]["invalid"]) >= 1, "{path}: {r}");
            assert_eq!(r["complete"], false, "{path}: {r}");
        }
    }
    assert_eq!(g.memory_total(), memories + 2);
}

#[test]
fn a_passing_report_is_not_proof_for_later_edits() {
    let lab = Lab::new();
    let g = shop_game(&lab, "harbor");
    g.ok(&["begin"]);
    g.report("early.json", &passing_report().to_string());
    assert_eq!(g.ok(&["sync"])["reports"]["imported"], 1);
    g.write("src/Shop.luau", "return 'after the report'\n");
    let f = g.ok(&["finish"]);
    assert!(mentions(&f["changes"], "src/Shop.luau"), "{f}");
    assert_eq!(
        f["complete"], false,
        "an older report cannot cover a later edit: {f}"
    );
}

#[test]
fn sync_and_finish_without_begin_do_not_invent_a_task() {
    let lab = Lab::new();
    let g = shop_game(&lab, "harbor");
    let before = g.sources();
    for command in ["sync", "finish"] {
        if let Some(r) = g.attempt(&[command, "--task", "never-started"]) {
            assert_eq!(r["complete"], false, "{r}");
            assert!(!r["open"].as_array().unwrap().is_empty(), "{r}");
        }
    }
    assert_eq!(g.sources(), before);
}
