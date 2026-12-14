//! v0.3 code intelligence through the CLI, against copies of examples/parcel-shop.
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const PRICING: &str = "src/server/Pricing.luau";
const SHOP: &str = "src/server/ShopService.luau";
const SERVER: &str = "src/server/Server.server.luau";
const CATALOG: &str = "src/shared/ItemCatalog.luau";
const AUDIT: &str = "src/server/Hooks/AuditLog.luau";
const CLIENT: &str = "src/client/ShopClient.client.luau";
const SPEC: &str = "tests/ShopService.spec.luau";
const RUNNER: &str = "tests/RunTests.server.luau";
const SCRIPTS: [&str; 8] = [CLIENT, AUDIT, PRICING, SERVER, SHOP, CATALOG, RUNNER, SPEC];
const SECRET: &str = "OutsideSecretMarker5521";

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/parcel-shop")
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for item in fs::read_dir(from).unwrap() {
        let item = item.unwrap();
        // These tests initialize their own blank games. The shipped example
        // also contains an opt-in regression definition and a linked fix.
        if item.file_name() == ".braindead" {
            continue;
        }
        let target = to.join(item.file_name());
        if item.file_type().unwrap().is_dir() {
            copy_tree(&item.path(), &target);
        } else {
            fs::copy(item.path(), target).unwrap();
        }
    }
}

fn game_files(root: &Path) -> BTreeSet<PathBuf> {
    // The memory store may keep lock files; the index must add nothing else.
    files_under(root)
        .into_iter()
        .filter(|p| !p.starts_with(root.join(".braindead")))
        .collect()
}

fn files_under(dir: &Path) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    if let Ok(items) = fs::read_dir(dir) {
        for item in items {
            let path = item.unwrap().path();
            if path.is_dir() {
                found.extend(files_under(&path));
            } else {
                found.insert(path);
            }
        }
    }
    found
}

fn success(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// One person's machine: a shared absolute BRAINDEAD_HOME and any number of games.
struct Machine(tempfile::TempDir);

impl Machine {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn home(&self) -> PathBuf {
        self.0.path().join("local")
    }

    fn bare(&self, name: &str) -> Game {
        let root = self.0.path().join(name);
        copy_tree(&example(), &root);
        Game {
            root,
            home: self.home(),
        }
    }

    fn game(&self, name: &str) -> Game {
        let game = self.bare(name);
        game.run(&["init"]);
        game
    }
}

struct Game {
    root: PathBuf,
    home: PathBuf,
}

impl Game {
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_braindead"));
        cmd.current_dir(&self.root)
            .env("BRAINDEAD_HOME", &self.home)
            .arg("--json")
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Value {
        success(self.cmd(args).output().unwrap())
    }

    fn reject(&self, args: &[&str]) -> String {
        let out = self.cmd(args).output().unwrap();
        assert!(!out.status.success(), "unexpected success: {args:?}");
        let all = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!all.contains(SECRET), "leaked outside content: {args:?}");
        all
    }

    fn write(&self, relative: &str, text: impl AsRef<[u8]>) {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.root.join(relative)).unwrap()
    }

    fn edit(&self, relative: &str, from: &str, to: &str) {
        let text = self.read(relative);
        assert!(text.contains(from), "{relative} lacks {from:?}");
        self.write(relative, text.replacen(from, to, 1));
    }

    /// 1-based line of the first line containing `needle`.
    fn line_of(&self, relative: &str, needle: &str) -> u64 {
        let position = self
            .read(relative)
            .lines()
            .position(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("{relative} lacks {needle:?}"));
        position as u64 + 1
    }

    fn file(&self, path: &str) -> Value {
        let out = self.run(&["code", "--path", path]);
        assert_eq!(out["total"], 1, "{out}");
        out["files"][0].clone()
    }

    fn graph(&self, extra: &[&str]) -> Value {
        let mut args = vec!["graph", "--limit", "100"];
        args.extend_from_slice(extra);
        self.run(&args)
    }

    fn save(&self, title: &str, scope: &str, path: &str) -> String {
        self.run(&[
            "save",
            "--kind",
            "fix",
            "--title",
            title,
            "--text",
            "Checked in a playtest",
            "--scope",
            scope,
            "--path",
            path,
        ])["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

fn paths(files: &Value) -> BTreeSet<String> {
    files
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_owned())
        .collect()
}

fn has(list: &Value, probe: Value) -> bool {
    let probe = probe.as_object().unwrap();
    list.as_array()
        .unwrap()
        .iter()
        .any(|item| probe.iter().all(|(k, v)| &item[k] == v))
}

fn edges<'a>(graph: &'a Value, from: &str, kind: &str) -> Vec<&'a Value> {
    graph["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["from"] == from && e["kind"] == kind)
        .collect()
}

fn require_edge<'a>(graph: &'a Value, from: &str, line: u64) -> &'a Value {
    let found: Vec<_> = edges(graph, from, "require")
        .into_iter()
        .filter(|e| e["line"] == line)
        .collect();
    assert_eq!(found.len(), 1, "require edge {from}:{line} in {graph}");
    found[0]
}

const CONFIDENCE: [&str; 5] = ["resolved", "inferred", "ambiguous", "dynamic", "unresolved"];

fn check_edge_shape(graph: &Value) {
    for e in graph["edges"].as_array().unwrap() {
        assert!(e["from"].is_string(), "{e}");
        assert!(e["to"].is_null() || e["to"].is_string(), "{e}");
        assert!(
            ["require", "remote"].contains(&e["kind"].as_str().unwrap()),
            "{e}"
        );
        assert!(
            CONFIDENCE.contains(&e["confidence"].as_str().unwrap()),
            "{e}"
        );
        assert!(e["name"].is_string(), "{e}");
        assert!(e["line"].as_u64().unwrap() >= 1, "{e}");
        if ["dynamic", "unresolved"].contains(&e["confidence"].as_str().unwrap()) {
            assert!(e["to"].is_null(), "{e}");
        }
    }
    assert!(graph["total"].as_u64().unwrap() >= graph["edges"].as_array().unwrap().len() as u64);
    assert!(graph["warnings"].is_array());
}

#[test]
fn example_is_a_complete_rojo_project() {
    let root = example();
    let project: Value =
        serde_json::from_slice(&fs::read(root.join("default.project.json")).unwrap()).unwrap();
    let tree = &project["tree"];
    assert_eq!(tree["ReplicatedStorage"]["Shared"]["$path"], "src/shared");
    assert_eq!(tree["ServerScriptService"]["Server"]["$path"], "src/server");
    assert_eq!(tree["ServerScriptService"]["Tests"]["$path"], "tests");
    assert_eq!(
        tree["StarterPlayer"]["StarterPlayerScripts"]["Client"]["$path"],
        "src/client"
    );
    let scripts: BTreeSet<_> = files_under(&root)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "luau" || e == "lua"))
        .map(|p| {
            p.strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    assert_eq!(scripts, SCRIPTS.iter().map(|s| s.to_string()).collect());
    assert!(root.join("README.md").is_file());
}

#[test]
fn parcel_shop_brief_leads_to_the_same_fix_in_architecture_and_the_test_plan() {
    let m = Machine::new();
    let g = m.bare("shop");
    copy_tree(&example().join(".braindead"), &g.root.join(".braindead"));
    g.run(&["init"]);

    let brief = g.run(&[
        "brief",
        "--query",
        "Pricing.quote bulk discount",
        "--budget",
        "900",
    ]);
    let fix = &brief["memories"][0];
    assert_eq!(fix["title"], "Bulk discount rounds down");
    assert_eq!(fix["path"], PRICING);
    assert!(has(&brief["graph"], json!({"from":SHOP, "to":PRICING})));

    let view = g.run(&["architecture", "--path", PRICING]);
    assert_eq!(
        view["nodes"][0]["memories"],
        json!([{"id":fix["id"], "title":fix["title"]}])
    );
    let id = fix["id"].as_str().unwrap();
    let detail = g.run(&["inspect", "--scope", "project", "--id", id]);
    assert_eq!(detail["focus"]["source_status"], "unchanged");
    let plan = g.run(&["plan", "--changed", CATALOG]);
    assert_eq!(plan["selected"][0]["id"], "parcel_shop");
    assert_eq!(plan["selected"][0]["memories"], json!([id]));
    assert_eq!(g.run(&["results"])["total"], 0);
}

#[test]
fn index_requires_init_and_stays_outside_the_game() {
    let m = Machine::new();
    let g = m.bare("game");
    g.reject(&["index"]);
    g.reject(&["code"]);
    assert!(files_under(&m.home()).is_empty());
    g.run(&["init"]);
    let before = game_files(&g.root);
    let home_before = files_under(&m.home());
    let first = g.run(&["index"]);
    assert_eq!(first["stats"]["files"], 8);
    assert_eq!(first["stats"]["parsed"], 8);
    assert_eq!(first["stats"]["reused"], 0);
    assert_eq!(first["stats"]["removed"], 0);
    assert_eq!(first["warnings"], json!([]));
    assert_eq!(game_files(&g.root), before, "index wrote into the game");
    assert!(
        files_under(&m.home()).len() > home_before.len(),
        "index cache missing in BRAINDEAD_HOME"
    );
}

#[test]
fn repeated_indexing_reuses_facts_and_tracks_edits_renames_and_deletes() {
    let m = Machine::new();
    let g = m.game("game");
    g.run(&["index"]);
    let again = g.run(&["index"]);
    assert_eq!(again["stats"]["files"], 8);
    assert_eq!(again["stats"]["parsed"], 0);
    assert_eq!(again["stats"]["reused"], 8);

    // A pure line-ending change keeps the cached facts.
    let crlf = g.read(CATALOG).replace('\n', "\r\n");
    g.write(CATALOG, crlf);
    assert_eq!(g.run(&["index"])["stats"]["reused"], 8);

    g.edit(
        PRICING,
        "return Pricing",
        "function Pricing.refund(total: number): number\n\treturn total\nend\n\nreturn Pricing",
    );
    fs::remove_file(g.root.join(AUDIT)).unwrap();
    fs::rename(
        g.root.join(RUNNER),
        g.root.join("tests/RunTests.client.luau"),
    )
    .unwrap();
    let changed = g.run(&["index"]);
    assert_eq!(changed["stats"]["files"], 7);
    assert_eq!(changed["stats"]["parsed"], 2);
    assert_eq!(changed["stats"]["reused"], 5);
    assert_eq!(changed["stats"]["removed"], 2);

    let pricing = g.file(PRICING);
    assert!(has(
        &pricing["symbols"],
        json!({"name":"Pricing.refund","kind":"function","line":g.line_of(PRICING, "Pricing.refund")})
    ));
    assert_eq!(g.file("tests/RunTests.client.luau")["side"], "client");
    g.reject(&["code", "--path", AUDIT]);
    assert!(edges(&g.graph(&[]), AUDIT, "require").is_empty());

    let rebuilt = g.run(&["index", "--rebuild"]);
    assert_eq!(rebuilt["stats"]["files"], 7);
    assert_eq!(rebuilt["stats"]["parsed"], 7);
    assert_eq!(rebuilt["stats"]["reused"], 0);
    assert_eq!(g.run(&["index"])["stats"]["reused"], 7);
}

#[test]
fn code_reports_sides_symbols_requires_and_remotes() {
    let m = Machine::new();
    let g = m.game("parcel shop");
    let all = g.run(&["code", "--limit", "100"]);
    assert_eq!(all["total"], 8);
    assert_eq!(
        paths(&all["files"]),
        SCRIPTS.iter().map(|s| s.to_string()).collect()
    );
    for (path, side) in [
        (CATALOG, "shared"),
        (PRICING, "server"),
        (SHOP, "server"),
        (SERVER, "server"),
        (AUDIT, "server"),
        (CLIENT, "client"),
    ] {
        assert_eq!(g.file(path)["side"], side, "{path}");
    }
    for file in all["files"].as_array().unwrap() {
        for key in ["symbols", "remotes", "requires", "memories", "diagnostics"] {
            assert!(file[key].is_array(), "{key} in {file}");
        }
        assert_eq!(file["diagnostics"], json!([]), "{}", file["path"]);
    }

    let pricing = g.file(PRICING);
    for (name, kind) in [
        ("Quote", "exported_type"),
        ("QuoteError", "exported_type"),
        ("Pricing.quote", "function"),
        ("Pricing", "module"),
    ] {
        assert!(
            has(&pricing["symbols"], json!({"name":name,"kind":kind})),
            "{name}"
        );
    }
    let quote = pricing["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "Pricing.quote")
        .unwrap();
    assert_eq!(quote["line"], g.line_of(PRICING, "function Pricing.quote"));
    assert_eq!(quote["end_line"], g.line_of(PRICING, "return Pricing") - 2);
    assert_eq!(
        pricing["requires"],
        json!([{"expr":"game:GetService(\"ReplicatedStorage\").Shared.ItemCatalog",
            "line":g.line_of(PRICING, "require("),"dynamic":false}])
    );
    assert!(has(
        &g.file(SHOP)["symbols"],
        json!({"name":"Receipt","kind":"exported_type"})
    ));
    assert!(has(
        &g.file(AUDIT)["symbols"],
        json!({"name":"Receipt","kind":"type"})
    ));
    assert!(has(
        &g.file(CLIENT)["symbols"],
        json!({"name":"buy","kind":"local_function"})
    ));

    let server = g.file(SERVER);
    assert!(has(
        &server["requires"],
        json!({"expr":"script.Parent.ShopService","dynamic":false,"line":g.line_of(SERVER, "require(script")})
    ));
    assert!(has(
        &server["requires"],
        json!({"dynamic":true,"line":g.line_of(SERVER, "require(module)")})
    ));
    for (name, class, action, needle) in [
        (
            "PurchaseParcel",
            "RemoteFunction",
            "new",
            "Instance.new(\"RemoteFunction\")",
        ),
        (
            "ReceiptIssued",
            "RemoteEvent",
            "new",
            "Instance.new(\"RemoteEvent\")",
        ),
        (
            "PurchaseParcel",
            "RemoteFunction",
            "OnServerInvoke",
            "OnServerInvoke",
        ),
        ("ReceiptIssued", "RemoteEvent", "FireClient", ":FireClient("),
    ] {
        assert!(
            has(
                &server["remotes"],
                json!({"name":name,"class":class,"action":action,"dynamic":false,"line":g.line_of(SERVER, needle)})
            ),
            "{name} {action} in {}",
            server["remotes"]
        );
    }
    let client = g.file(CLIENT);
    assert!(has(
        &client["remotes"],
        json!({"name":"PurchaseParcel","class":"RemoteFunction","action":"InvokeServer","dynamic":false})
    ));
    assert!(has(
        &client["remotes"],
        json!({"name":"ReceiptIssued","class":"RemoteEvent","action":"OnClientEvent","dynamic":false})
    ));
    assert!(has(
        &client["requires"],
        json!({"expr":"game:GetService(\"ReplicatedStorage\").Shared.ItemCatalog","dynamic":false})
    ));

    let quoted = g.run(&["code", "--query", "quote"]);
    assert_eq!(quoted["files"][0]["path"], PRICING);
    assert!(
        paths(&g.run(&["code", "--query", "purchase", "--limit", "100"])["files"]).contains(SHOP)
    );
    assert_eq!(
        g.run(&["code", "--query", "NoSuchIdentifier4417"])["total"],
        0
    );

    let mut seen = BTreeSet::new();
    for offset in ["0", "3", "6"] {
        let page = g.run(&["code", "--limit", "3", "--offset", offset]);
        assert_eq!(page["total"], 8);
        for path in paths(&page["files"]) {
            assert!(seen.insert(path), "page overlap at offset {offset}");
        }
    }
    assert_eq!(seen.len(), 8);
    assert_eq!(g.run(&["code", "--offset", "50"])["files"], json!([]));
    g.reject(&["code", "--limit", "0"]);
    g.reject(&["code", "--path", "src/server/Missing.luau"]);
    g.reject(&["code", "--path", "../game/src/server/Pricing.luau"]);
}

#[test]
fn graph_resolves_the_static_chain_and_labels_dynamic_links() {
    let m = Machine::new();
    let g = m.game("game");
    let graph = g.graph(&[]);
    check_edge_shape(&graph);

    for (from, to, needle) in [
        (SERVER, SHOP, "require(script"),
        (SHOP, PRICING, "require("),
        (PRICING, CATALOG, "require("),
        (AUDIT, SHOP, "require("),
        (CLIENT, CATALOG, "require("),
        (SPEC, SHOP, "require("),
        (RUNNER, SPEC, "require("),
    ] {
        let e = require_edge(&graph, from, g.line_of(from, needle));
        assert_eq!(e["to"], to, "{from}: {e}");
        assert_eq!(e["confidence"], "resolved", "{from}: {e}");
    }
    let hooks = require_edge(&graph, SERVER, g.line_of(SERVER, "require(module)"));
    assert_eq!(hooks["confidence"], "dynamic");
    assert_eq!(hooks["to"], Value::Null);

    for name in ["PurchaseParcel", "ReceiptIssued"] {
        let linked: Vec<_> = graph["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "remote" && e["name"] == name)
            .filter(|e| {
                let ends = [e["from"].as_str(), e["to"].as_str()];
                ends.contains(&Some(CLIENT)) && ends.contains(&Some(SERVER))
            })
            .collect();
        assert!(!linked.is_empty(), "{name} not linked in {graph}");
        for e in linked {
            assert!(
                ["resolved", "inferred"].contains(&e["confidence"].as_str().unwrap()),
                "{e}"
            );
        }
    }

    let around = g.graph(&["--path", PRICING]);
    check_edge_shape(&around);
    for e in around["edges"].as_array().unwrap() {
        assert!(e["from"] == PRICING || e["to"] == PRICING, "{e}");
    }
    assert!(!edges(&around, SHOP, "require").is_empty());
    assert!(!edges(&around, PRICING, "require").is_empty());

    let named = g.graph(&["--query", "PurchaseParcel"]);
    assert!(named["total"].as_u64().unwrap() > 0);
    for e in named["edges"].as_array().unwrap() {
        assert!(
            e.to_string().to_lowercase().contains("purchaseparcel"),
            "{e}"
        );
    }

    let total = graph["total"].as_u64().unwrap();
    let first = g.run(&["graph", "--limit", "2"]);
    let second = g.run(&["graph", "--limit", "2", "--offset", "2"]);
    assert_eq!(first["total"], total);
    assert_eq!(first["edges"].as_array().unwrap().len(), 2);
    assert_ne!(first["edges"], second["edges"]);
    g.reject(&["graph", "--path", "../outside.luau"]);
}

#[test]
fn graph_follows_edits_between_index_runs() {
    let m = Machine::new();
    let g = m.game("game");
    let line = g.line_of(SHOP, "require(");
    assert_eq!(require_edge(&g.graph(&[]), SHOP, line)["to"], PRICING);

    g.edit(SHOP, "script.Parent.Pricing", "script.Parent.PricingV2");
    g.run(&["index"]);
    let missing = g.graph(&[]);
    let e = require_edge(&missing, SHOP, line);
    assert_eq!(e["confidence"], "unresolved");
    assert_eq!(e["to"], Value::Null);
    assert!(
        g.graph(&["--path", PRICING])["edges"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["from"] != SHOP)
    );

    g.write("src/server/PricingV2.luau", g.read(PRICING));
    let stats = g.run(&["index"])["stats"].clone();
    assert_eq!(stats["parsed"], 1);
    let e = require_edge(&g.graph(&[]), SHOP, line).clone();
    assert_eq!(e["to"], "src/server/PricingV2.luau");
    assert_eq!(e["confidence"], "resolved");

    // Rojo cannot tell Pricing.lua from Pricing.luau; neither may the index.
    g.edit(SHOP, "script.Parent.PricingV2", "script.Parent.Pricing");
    g.write("src/server/Pricing.lua", g.read(PRICING));
    let ambiguous = g.graph(&[]);
    let candidates: Vec<_> = edges(&ambiguous, SHOP, "require")
        .into_iter()
        .filter(|e| e["line"] == line)
        .collect();
    assert_eq!(candidates.len(), 2, "{ambiguous}");
    assert!(candidates.iter().all(|e| e["confidence"] == "ambiguous"));
    for path in [PRICING, "src/server/Pricing.lua"] {
        assert!(candidates.iter().any(|e| e["to"] == path));
    }

    // A runtime-computed module name is dynamic, not a guess.
    fs::remove_file(g.root.join("src/server/Pricing.lua")).unwrap();
    g.edit(
        SHOP,
        "require(script.Parent.Pricing)",
        "require(script.Parent:FindFirstChild(\"Pri\" .. \"cing\"))",
    );
    let e = require_edge(&g.graph(&[]), SHOP, line).clone();
    assert_eq!(e["confidence"], "dynamic", "{e}");
    assert_eq!(e["to"], Value::Null);
    assert!(has(
        &g.file(SHOP)["requires"],
        json!({"line":line,"dynamic":true})
    ));
}

#[test]
fn linked_memories_follow_their_file_and_stay_in_their_game() {
    let m = Machine::new();
    let a = m.game("shop a");
    let b = m.game("shop b");
    let note = a.save("Bulk discount rounds down", "project", PRICING);
    let personal = a.save("My pricing scratch", "private", SHOP);
    a.reject(&[
        "save", "--kind", "fix", "--title", "Global", "--text", "x", "--scope", "global", "--path",
        PRICING,
    ]);

    assert_eq!(
        a.file(PRICING)["memories"],
        json!([{"id":note,"scope":"project","title":"Bulk discount rounds down","source_status":"unchanged"}])
    );
    let shop = a.file(SHOP);
    assert_eq!(shop["memories"].as_array().unwrap().len(), 1);
    assert_eq!(shop["memories"][0]["id"], personal);
    assert_eq!(shop["memories"][0]["scope"], "private");
    let filtered = a.run(&["code", "--path", SHOP, "--scope", "project"]);
    assert_eq!(filtered["files"][0]["memories"], json!([]));
    assert_eq!(a.file(CATALOG)["memories"], json!([]));

    // Same home, same relative paths, different game: nothing crosses over.
    let fresh = b.run(&["index"]);
    assert_eq!(fresh["stats"]["reused"], 0);
    assert_eq!(fresh["stats"]["parsed"], 8);
    assert_eq!(b.file(PRICING)["memories"], json!([]));
    assert_eq!(b.file(SHOP)["memories"], json!([]));
    assert!(
        !b.run(&["code", "--limit", "100"])
            .to_string()
            .contains(&note)
    );

    a.edit(
        PRICING,
        "Pricing.BULK_DISCOUNT = 0.1",
        "Pricing.BULK_DISCOUNT = 0.2",
    );
    assert_eq!(a.file(PRICING)["memories"][0]["source_status"], "changed");
    assert_eq!(b.file(PRICING)["memories"], json!([]));

    fs::remove_file(a.root.join(PRICING)).unwrap();
    a.reject(&["code", "--path", PRICING]);
    assert_eq!(
        a.run(&["get", "--id", &note])["source_status"],
        "unavailable"
    );
    let deleted = a.save("Removed later", "project", CATALOG);
    a.run(&["delete", "--id", &deleted, "--yes"]);
    assert_eq!(a.file(CATALOG)["memories"], json!([]));
}

#[test]
fn source_reads_bounded_excerpts_of_indexed_files_only() {
    let m = Machine::new();
    let g = m.game("game");
    let lines: Vec<String> = g.read(PRICING).lines().map(str::to_owned).collect();

    let head = g.run(&["source", "--path", PRICING]);
    assert_eq!(head["path"], PRICING);
    assert_eq!(head["line"], 1);
    assert_eq!(head["text"], lines[..12].join("\n"));

    let start = g.line_of(PRICING, "function Pricing.quote") as usize;
    let part = g.run(&[
        "source",
        "--path",
        PRICING,
        "--line",
        &start.to_string(),
        "--limit",
        "3",
    ]);
    assert_eq!(part["line"], start);
    assert_eq!(part["text"], lines[start - 1..start + 2].join("\n"));

    let last = lines.len();
    let tail = g.run(&[
        "source",
        "--path",
        PRICING,
        "--line",
        &last.to_string(),
        "--limit",
        "50",
    ]);
    assert_eq!(tail["text"], lines[last - 1]);

    let crlf = g.read(CATALOG).replace('\n', "\r\n");
    g.write(CATALOG, crlf);
    let text = g.run(&["source", "--path", CATALOG, "--limit", "100"])["text"].clone();
    assert!(!text.as_str().unwrap().contains('\r'));

    fs::write(
        m.0.path().join("outside.luau"),
        format!("return \"{SECRET}\""),
    )
    .unwrap();
    g.write("Packages/Leak.luau", format!("return \"{SECRET}\""));
    g.write(".braindead/Leak.luau", format!("return \"{SECRET}\""));
    let absolute =
        m.0.path()
            .join("outside.luau")
            .to_string_lossy()
            .into_owned();
    for path in [
        "../outside.luau",
        "src/../../outside.luau",
        "src/server/../server/Pricing.luau",
        "./src/server/Pricing.luau",
        "src\\server\\Pricing.luau",
        "/src/server/Pricing.luau",
        &absolute,
        "Packages/Leak.luau",
        ".braindead/Leak.luau",
        "default.project.json",
        "README.md",
        "src/server/Missing.luau",
        "",
    ] {
        g.reject(&["source", "--path", path]);
    }
    g.reject(&["source"]);
    for (line, limit) in [("0", "1"), ("9999", "1"), ("1", "0"), ("1", "101")] {
        g.reject(&[
            "source", "--path", PRICING, "--line", line, "--limit", limit,
        ]);
    }
}

#[test]
fn nested_luau_tables_survive_a_cold_cli_index() {
    let m = Machine::new();
    let g = m.game("nested");
    let table = format!("{}true{}", "{nested = ".repeat(32), "}".repeat(32));
    g.write(
        "src/shared/Rules.luau",
        format!("local Rules = {{}}\nfunction Rules.quote()\n return {table}\nend\nreturn Rules"),
    );
    let index = g.run(&["index"]);
    assert_eq!(index["files_with_diagnostics"], 0);
    assert!(has(
        &g.file("src/shared/Rules.luau")["symbols"],
        json!({"name":"Rules.quote","line":2})
    ));
}

#[test]
fn broken_odd_and_hostile_inputs_do_not_break_the_index() {
    let m = Machine::new();
    let g = m.game("game");
    g.write(
        "src/server/Broken.luau",
        "local function broken(\n\treturn 1\nend\n\nlocal function after()\nend\n\nreturn {}\n",
    );
    g.write("src/server/Binary.luau", [0xffu8, 0xfe, 0x00, 0x41]);
    g.write("src/shared/Empty.luau", "");
    g.write(
        "src/shared/Bom.luau",
        "\u{feff}--!strict\nexport type Id = string\nreturn {}\n",
    );
    g.write("src/server/Notes.txt", "require(script.Parent.Pricing)");

    let index = g.run(&["index"]);
    assert_eq!(index["stats"]["files"], 11);
    assert!(!index["warnings"].as_array().unwrap().is_empty());
    let broken = g.file("src/server/Broken.luau");
    assert!(!broken["diagnostics"].as_array().unwrap().is_empty());
    assert!(has(
        &g.file("src/shared/Bom.luau")["symbols"],
        json!({"name":"Id","line":2})
    ));
    assert_eq!(g.file("src/shared/Empty.luau")["symbols"], json!([]));
    g.reject(&["code", "--path", "src/server/Binary.luau"]);
    g.reject(&["code", "--path", "src/server/Notes.txt"]);
    assert_eq!(
        require_edge(&g.graph(&[]), PRICING, g.line_of(PRICING, "require("))["to"],
        CATALOG
    );

    // A damaged cache is rebuilt instead of trusted.
    let caches: Vec<_> = files_under(&m.home())
        .into_iter()
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("luau-v")
        })
        .collect();
    assert_eq!(caches.len(), 1, "{caches:?}");
    fs::write(&caches[0], b"not a cache\n{\"path\":\"../outside.luau\"}").unwrap();
    let healed = g.run(&["index"]);
    assert_eq!(healed["stats"]["parsed"], 11);
    assert!(!healed["warnings"].as_array().unwrap().is_empty());
    assert_eq!(g.run(&["index"])["stats"]["reused"], 11);

    g.reject(&["code", "--query", &"x".repeat(2000)]);
    assert_eq!(g.run(&["code", "--query", "../../ ; --"])["total"], 0);
}

#[test]
fn concurrent_index_runs_agree() {
    let m = Machine::new();
    let g = m.game("game");
    let runs: Vec<_> = (0..4)
        .map(|_| {
            g.cmd(&["index"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for run in runs {
        assert_eq!(
            success(run.wait_with_output().unwrap())["stats"]["files"],
            8
        );
    }
    let settled = g.run(&["index"]);
    assert_eq!(settled["stats"]["reused"], 8);
    assert_eq!(settled["warnings"], json!([]));
}
