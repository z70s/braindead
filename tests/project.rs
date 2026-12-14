//! CLI contracts against a disposable copy of the bundled Parcel Shop.
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const CATALOG: &str = "src/shared/ItemCatalog.luau";
const PRICING: &str = "src/server/Pricing.luau";
const SHOP: &str = "src/server/ShopService.luau";
const SERVER: &str = "src/server/Server.server.luau";
const CLIENT: &str = "src/client/ShopClient.client.luau";

struct Game(tempfile::TempDir);

impl Game {
    fn new() -> Self {
        let g = Self(tempfile::tempdir().unwrap());
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/parcel-shop");
        for path in [
            "default.project.json",
            CATALOG,
            PRICING,
            SHOP,
            SERVER,
            CLIENT,
            "src/server/Hooks/AuditLog.luau",
            "tests/RunTests.server.luau",
            "tests/ShopService.spec.luau",
        ] {
            let target = g.root().join(path);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::copy(example.join(path), target).unwrap();
        }
        g.run(&["init"]);
        g
    }

    fn root(&self) -> PathBuf {
        self.0.path().join("game")
    }

    fn output(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_braindead"))
            .current_dir(self.root())
            .env("BRAINDEAD_HOME", self.0.path().join("home"))
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = self.output(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        if let Some(budget) = v["budget"].as_u64() {
            let bytes = out.stdout.strip_suffix(b"\n").unwrap_or(&out.stdout);
            assert_eq!(bytes, serde_json::to_vec(&v).unwrap());
            assert!(bytes.len() <= budget as usize * 3);
            assert_eq!(v["estimated_tokens"], bytes.len().div_ceil(3));
        }
        v
    }
}

fn row<'a>(rows: &'a Value, key: &str, expected: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r[key] == expected)
        .unwrap_or_else(|| panic!("missing {key}={expected} in {rows}"))
}

#[test]
fn impact_follows_dependents_and_remote_peers_once_at_shortest_depth() {
    let g = Game::new();
    let direct = g.run(&["impact", "--path", CATALOG, "--depth", "1"]);
    for path in [PRICING, CLIENT] {
        let item = row(&direct["impact"], "path", path);
        assert_eq!(item["depth"], 1);
        assert_eq!(item["confidence"], "resolved");
        assert!(item["via"].as_str().unwrap().contains(CATALOG));
    }
    let all = g.run(&["impact", "--path", PRICING, "--limit", "100"]);
    assert_eq!(all["path"], PRICING);
    assert!(all["warnings"].is_array());
    let paths = all["impact"].as_array().unwrap();
    assert_eq!(all["total"], paths.len());
    assert!(
        !paths
            .iter()
            .any(|r| r["path"] == PRICING || r["path"] == CATALOG)
    );
    for (path, depth, via) in [(SHOP, 1, PRICING), (SERVER, 2, SHOP), (CLIENT, 3, SERVER)] {
        let item = row(&all["impact"], "path", path);
        assert_eq!(item["depth"], depth);
        assert!(item["via"].as_str().unwrap().contains(via));
        assert_eq!(paths.iter().filter(|r| r["path"] == path).count(), 1);
    }
    let page = g.run(&["impact", "--path", PRICING, "--offset", "1", "--limit", "2"]);
    assert_eq!(page["total"], all["total"]);
    assert_eq!(page["impact"].as_array().unwrap(), &paths[1..3]);
    let shortcut = g.run(&["impact", "--path", CATALOG, "--depth", "2"]);
    let server = row(&shortcut["impact"], "path", SERVER);
    assert_eq!(server["depth"], 2);
    assert!(server["via"].as_str().unwrap().contains(CLIENT));
}

#[test]
fn brief_preserves_compact_utf8_limits_and_legacy_context() {
    let g = Game::new();
    let note = "Grüße 📦 — \"Preis\"\n".repeat(34);
    g.run(&[
        "save", "--kind", "rule", "--title", "Pricing", "--text", &note, "--path", PRICING,
    ]);
    for budget in [128, 129, 300, 900, 1000, 16000] {
        let result = g.run(&[
            "brief",
            "--query",
            "Pricing",
            "--budget",
            &budget.to_string(),
        ]);
        assert_eq!(result["budget"], budget);
        if budget == 128 {
            assert_eq!(result["partial"], true);
        }
    }
    let default = g.run(&["brief", "--query", "Pricing"]);
    assert_eq!(default["budget"], 900);
    let context = g.run(&["context", "--query", "Pricing", "--budget", "900"]);
    assert_eq!(default, context);
    let legacy = g.run(&["context", "--query", "Pricing"]);
    assert!(legacy["results"].is_array() && legacy.get("budget").is_none());
}

#[test]
fn brief_distinguishes_stale_advice_from_tests_and_honors_scope() {
    let g = Game::new();
    let saved = g.run(&[
        "save",
        "--kind",
        "fix",
        "--title",
        "Pricing fix",
        "--text",
        "Pricing rounds down 🪙",
        "--path",
        PRICING,
    ]);
    for (scope, title) in [
        ("private", "Pricing PrivateMarker"),
        ("global", "Pricing GlobalMarker"),
    ] {
        g.run(&[
            "save",
            "--kind",
            "knowledge",
            "--scope",
            scope,
            "--title",
            title,
            "--text",
            title,
        ]);
    }
    let test = g.run(&[
        "save",
        "--kind",
        "playtest",
        "--scope",
        "project",
        "--title",
        "Pricing check",
        "--text",
        "Pricing returns 68 coins",
    ]);
    let script = g.root().join(PRICING);
    let mut body = fs::read_to_string(&script).unwrap();
    body.push_str("\n-- DoNotCopyThisSourceMarker\n");
    fs::write(script, body).unwrap();
    let brief = g.run(&[
        "brief", "--query", "Pricing", "--path", PRICING, "--scope", "project", "--budget", "16000",
    ]);
    let fix = row(&brief["memories"], "id", saved["id"].as_str().unwrap());
    assert_eq!(fix["source_status"], "changed");
    assert!(fix["text"].as_str().unwrap().contains('🪙'));
    row(&brief["tests"], "id", test["id"].as_str().unwrap());
    row(&brief["files"], "path", PRICING);
    for marker in ["PrivateMarker", "GlobalMarker", "DoNotCopyThisSourceMarker"] {
        assert!(!brief.to_string().contains(marker));
    }
    for (scope, marker) in [("global", "GlobalMarker"), ("private", "PrivateMarker")] {
        let closed = g.run(&[
            "brief", "--query", "Pricing", "--scope", scope, "--budget", "16000",
        ]);
        assert!(closed.to_string().contains(marker));
        assert!(
            closed["memories"]
                .as_array()
                .unwrap()
                .iter()
                .all(|n| n["scope"] == scope)
        );
        assert!(closed["tests"].as_array().unwrap().is_empty());
    }
}

#[test]
fn audit_ranks_duplicate_evidence_and_pages_without_editing_sources() {
    let g = Game::new();
    let original = fs::read(g.root().join(PRICING)).unwrap();
    let copy = "src/server/ArchiveRates.luau";
    fs::write(g.root().join(copy), &original).unwrap();
    fs::copy(
        g.root().join(SHOP),
        g.root().join("src/server/ArchiveStore.luau"),
    )
    .unwrap();
    let all = g.run(&["audit", "--limit", "100"]);
    let findings = all["findings"].as_array().unwrap();
    assert!(findings.len() >= 2, "{all}");
    let page = g.run(&["audit", "--offset", "1", "--limit", "1"]);
    assert_eq!(page["total"], all["total"]);
    assert_eq!(page["findings"][0], findings[1]);
    let focused = g.run(&["audit", "--query", "ArchiveRates"]);
    let duplicate = row(&focused["findings"], "kind", "exact_duplicate");
    let paths = duplicate["paths"].as_array().unwrap();
    assert!(paths.iter().any(|p| p == PRICING) && paths.iter().any(|p| p == copy));
    assert_eq!(duplicate["confidence"], "high");
    assert!(duplicate["evidence"].is_object());
    assert!(duplicate["score"].as_u64().unwrap() > 0);
    assert_eq!(fs::read(g.root().join(copy)).unwrap(), original);
    assert_eq!(fs::read(g.root().join(PRICING)).unwrap(), original);
}

#[test]
fn invalid_limits_and_paths_never_expose_files_outside_the_game() {
    let g = Game::new();
    fs::write(g.0.path().join("outside.luau"), "return 'OutsideMarker'").unwrap();
    for args in [
        &["impact", "--path", "../outside.luau"][..],
        &["brief", "--query", "Pricing", "--path", "../outside.luau"],
        &["brief", "--query", "Pricing", "--budget", "127"],
        &["context", "--query", "Pricing", "--budget", "16001"],
        &["impact", "--path", PRICING, "--depth", "0"],
        &["audit", "--limit", "0"],
    ] {
        let out = g.output(args);
        assert!(!out.status.success(), "{args:?}");
        for stream in [&out.stdout, &out.stderr] {
            assert!(!String::from_utf8_lossy(stream).contains("OutsideMarker"));
        }
    }
}
