//! Acceptance tests for runtime traces (Braindead 0.5).
//!
//! Contract: target/runtime-work/runtime.md and runtime.rs (`ingest`, `timeline`) and
//! Trace.luau. CLI: `trace` reads a report as JSON on stdin, `timeline --query X --limit N
//! --offset N`, `trace-module` prints the Luau module. MCP: `trace {report}` and
//! `timeline {query, limit, offset}`. Everything runs offline on synthetic data; the
//! fixture examples/parcel-shop/parcel-trace.json models one playtest of the example
//! shop (one parcel bought, the freight crate refused with insufficient_funds).
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::mpsc,
    time::Duration,
};
use tempfile::TempDir;

const FIXTURE: &str = include_str!("../examples/parcel-shop/parcel-trace.json");
const PRIVATE: &str = "PRIVATE_RAW";

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

/// Several games share one local home, as on a developer machine.
struct Home(TempDir);

struct Game<'a> {
    home: &'a Home,
    root: PathBuf,
}

impl Home {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn game(&self, name: &str) -> Game<'_> {
        let root = self.0.path().join(name);
        std::fs::create_dir(&root).unwrap();
        let game = Game { home: self, root };
        let init = game.command("init").output().unwrap();
        assert!(
            init.status.success(),
            "{}",
            String::from_utf8_lossy(&init.stderr)
        );
        game
    }

    fn local(&self) -> PathBuf {
        self.0.path().join("local")
    }
}

impl Game<'_> {
    fn raw(&self, name: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_braindead"));
        cmd.env("BRAINDEAD_HOME", self.home.local())
            .arg("--root")
            .arg(&self.root)
            .arg(name);
        cmd
    }

    fn command(&self, name: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_braindead"));
        cmd.env("BRAINDEAD_HOME", self.home.local())
            .arg("--root")
            .arg(&self.root)
            .args(["--json", name]);
        cmd
    }

    fn trace_raw(&self, stdin: &[u8]) -> Output {
        let mut proc = self
            .command("trace")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The CLI may refuse early; a closed pipe is not a test failure.
        let _ = proc.stdin.take().unwrap().write_all(stdin);
        proc.wait_with_output().unwrap()
    }

    fn trace(&self, report: &Value) -> Value {
        let out = self.trace_raw(report.to_string().as_bytes());
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("trace prints JSON")
    }

    fn timeline_raw(&self, query: Option<&str>, limit: usize, offset: usize) -> Output {
        let mut cmd = self.command("timeline");
        if let Some(q) = query {
            cmd.args(["--query", q]);
        }
        cmd.args([
            "--limit",
            &limit.to_string(),
            "--offset",
            &offset.to_string(),
        ])
        .output()
        .unwrap()
    }

    fn timeline(&self, query: Option<&str>, limit: usize, offset: usize) -> Value {
        let out = self.timeline_raw(query, limit, offset);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("timeline prints JSON")
    }
}

/// Every file below `dir` with its content, for leak and location checks.
fn files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            out.extend(files(&path));
        } else if meta.is_file() {
            out.push((path.clone(), std::fs::read(&path).unwrap()));
        }
    }
    out
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

fn stores(dir: &Path) -> Vec<PathBuf> {
    files(dir)
        .into_iter()
        .map(|(p, _)| p)
        .filter(|p| p.file_name().is_some_and(|n| n == "runtime-v1.json"))
        .collect()
}

/// A bare `braindead.trace` v1 payload as Trace.luau's `export()` builds it.
fn payload(side: &str, events: Value) -> Value {
    json!({"format":"braindead.trace","v":1,"side":side,"dropped":0,"more":false,"events":events})
}

type Row = (u64, String, String, String, String, u64);

fn row(e: &Value) -> Row {
    (
        e["ms"].as_u64().unwrap(),
        e["side"].as_str().unwrap().into(),
        e["kind"].as_str().unwrap().into(),
        e["name"].as_str().unwrap().into(),
        e["action"].as_str().unwrap().into(),
        e["seq"].as_u64().unwrap(),
    )
}

// ------------------------------------------------------------------ CLI import

#[test]
fn parcel_trace_imports_onto_one_server_time_axis() {
    let home = Home::new();
    let game = home.game("parcel");
    let result = game.trace(&fixture());
    assert_eq!(result["run"], 1, "{result}");
    assert_eq!(result["imported"], 15, "{result}");
    // Server seq 1 arrives as result and as console line; counted once.
    assert_eq!(result["duplicates"], 1, "{result}");
    assert_eq!(result["rejected"], json!({}), "{result}");
    assert_eq!(result["reportedDropped"], 0);
    assert_eq!(result["warnings"], json!([]), "{result}");
    assert_eq!(result["evictedRuns"], 0);
    assert_eq!(result["totalEvents"], 15);
    let sources = &result["sources"];
    assert_eq!(
        sources["payload"].as_u64().unwrap() + sources["console"].as_u64().unwrap(),
        15,
        "{result}"
    );

    let t = game.timeline(None, 50, 0);
    assert_eq!(t["total"], 15);
    assert_eq!(t["offset"], 0);
    assert_eq!(t["limit"], 50);
    assert_eq!(t["nextOffset"], Value::Null);
    let rows: Vec<_> = t["events"].as_array().unwrap().iter().map(row).collect();
    let expected: Vec<(u64, &str, &str, &str, &str, u64)> = vec![
        (0, "server", "marker", "Shop", "ready", 1),
        (3, "server", "state", "PurchaseParcel", "property", 2),
        (4, "server", "state", "ReceiptIssued", "property", 3),
        (205, "client", "remote", "PurchaseParcel", "invoke", 1),
        (210, "server", "remote", "PurchaseParcel", "receive", 4),
        (214, "server", "remote", "ReceiptIssued", "fire", 5),
        // Equal ms: client before server.
        (215, "client", "remote", "ReceiptIssued", "receive", 2),
        (215, "server", "remote", "PurchaseParcel", "return", 6),
        (219, "client", "remote", "PurchaseParcel", "return", 3),
        (222, "client", "marker", "Receipt", "R-0001", 4),
        (255, "client", "remote", "PurchaseParcel", "invoke", 5),
        (260, "server", "remote", "PurchaseParcel", "receive", 7),
        (262, "server", "remote", "PurchaseParcel", "return", 8),
        (263, "server", "marker", "Purchase", "insufficient_funds", 9),
        (265, "client", "remote", "PurchaseParcel", "return", 6),
    ];
    let expected: Vec<_> = expected
        .into_iter()
        .map(|(ms, s, k, n, a, q)| (ms, s.into(), k.into(), n.into(), a.into(), q))
        .collect::<Vec<Row>>();
    assert_eq!(rows, expected);

    let events = t["events"].as_array().unwrap();
    for e in events {
        assert_eq!(e["run"], 1);
    }
    assert_eq!(events[1]["prop"], "Parent");
    assert_eq!(events[1]["vt"], "Instance");
    assert!(events[1].get("dir").is_none() && events[1].get("argc").is_none());
    assert_eq!(events[3]["dir"], "c2s");
    assert_eq!(events[3]["via"], "RemoteFunction");
    assert_eq!(events[3]["argc"], 2);
    assert_eq!(events[5]["dir"], "s2c");
    assert_eq!(events[5]["via"], "RemoteEvent");
    assert!(events[0].get("prop").is_none() && events[0].get("via").is_none());

    let runs = t["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["run"], 1);
    assert_eq!(runs[0]["events"], 15);
    assert_eq!(runs[0]["spanMs"], 265);
    assert_eq!(runs[0]["reportedDropped"], 0);
    assert!(runs[0]["importedAt"].as_str().unwrap().ends_with('Z'));

    // Console chatter, values and absolute times never reach the timeline or the disk.
    let text = t.to_string();
    for absent in [
        "coins",
        "with 3 items",
        "1765700000",
        "small_parcel",
        "level",
    ] {
        assert!(!text.contains(absent), "{absent} leaked: {text}");
    }
    for (path, body) in files(home.0.path()) {
        if path.ends_with("parcel-trace.json") {
            continue;
        }
        assert!(!contains(&body, "coins"), "{}", path.display());
        assert!(!contains(&body, "1765700000"), "{}", path.display());
    }
}

#[test]
fn repeated_and_time_shifted_reports_are_not_stored_twice() {
    let home = Home::new();
    let game = home.game("parcel");
    assert_eq!(game.trace(&fixture())["run"], 1);
    let again = game.trace(&fixture());
    assert_eq!(again["run"], Value::Null, "{again}");
    assert_eq!(again["duplicateOf"], 1, "{again}");
    assert_eq!(again["totalEvents"], 15);

    // The same playtest one hour later normalizes to the same relative events.
    let shifted = FIXTURE.replace("17657000", "17657036");
    assert_ne!(shifted, FIXTURE);
    let later = game.trace(&serde_json::from_str(&shifted).unwrap());
    assert_eq!(later["duplicateOf"], 1, "{later}");

    // A different playtest becomes run 2; runs stay separate in the timeline.
    let changed = FIXTURE.replace("insufficient_funds\\\"", "refused\\\"");
    assert_ne!(changed, FIXTURE);
    let second = game.trace(&serde_json::from_str(&changed).unwrap());
    assert_eq!(second["run"], 2, "{second}");
    assert_eq!(second["totalEvents"], 30);
    let t = game.timeline(None, 500, 0);
    assert_eq!(t["total"], 30);
    assert_eq!(t["runs"].as_array().unwrap().len(), 2);
    let runs: Vec<u64> = t["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["run"].as_u64().unwrap())
        .collect();
    assert!(runs.windows(2).all(|w| w[0] <= w[1]), "oldest run first");
    assert_eq!(game.timeline(Some("run:2"), 500, 0)["total"], 15);
    assert_eq!(game.timeline(Some("action:refused"), 500, 0)["total"], 1);
}

#[test]
fn reports_without_events_create_no_storage() {
    let home = Home::new();
    let game = home.game("parcel");
    let before = files(home.0.path());
    for report in [
        json!({"ok":true,"console":[{"message":"Shop ready with 3 items"}]}),
        json!({"result":"{\"not\":\"a trace\"}"}),
        payload("server", json!([])),
    ] {
        let result = game.trace(&report);
        assert_eq!(result["run"], Value::Null, "{result}");
        assert_eq!(result["imported"], 0, "{result}");
    }
    let warned = game.trace(&json!({"ok":true}));
    assert!(
        warned["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("no braindead.trace payload")),
        "{warned}"
    );
    assert_eq!(files(home.0.path()).len(), before.len());
    assert!(stores(home.0.path()).is_empty());
    let t = game.timeline(None, 50, 0);
    assert_eq!(t["total"], 0);
    assert_eq!(t["events"], json!([]));
    assert_eq!(t["runs"], json!([]));
    assert!(
        stores(home.0.path()).is_empty(),
        "timeline never creates storage"
    );
}

#[test]
fn invalid_stdin_is_an_error() {
    let home = Home::new();
    let game = home.game("parcel");
    assert!(!game.trace_raw(b"{not json").status.success());
    assert!(stores(home.0.path()).is_empty());
}

// ------------------------------------------------------------------ sanitizing

#[test]
fn events_are_rebuilt_from_allowlists_and_ids_are_masked() {
    let home = Home::new();
    let game = home.game("parcel");
    let server = payload(
        "server",
        json!([
            // Remote with argument values and unknown fields: only the allowlist survives.
            [1, 1000, "r", "PurchaseParcel", "receive",
                {"d":"c2s","via":"RemoteFunction","n":2,"args":[PRIVATE,"freight_crate"],"player":PRIVATE}],
            // A label with a user ID and markup.
            [2, 1001, "m", "Player_1234567890 bought <script>", "join"],
            // GUID and job ID words are masked; short receipt numbers are not.
            [3, 1002, "m", "Job", "b3f1c9e2-4a7d-4e1b-9c3a-2f6d8e0a1b7c"],
            [4, 1003, "m", "Receipt", "R-0001"],
            // Unknown value type is stored as other; the value itself is never stored.
            [5, 1004, "s", "Wallet", "attribute", {"p":"Coins","vt":"SecretType","value":PRIVATE}],
            // Long names: nonstandard characters become _, 64 characters at most.
            [6, 1005, "m", "x".repeat(200), "mark"],
            // Rejections, one per reason.
            [7, 1006, "r", "PurchaseParcel"],
            [8, -1, "m", "Shop", "ready"],
            [9, 1008, "q", "Shop", "ready"],
            [10, 1009, "m", "<>!", "ready"],
            [11, 1010, "r", "PurchaseParcel", "steal", {"d":"c2s","via":"RemoteFunction"}],
            [12, 1011, "r", "PurchaseParcel", "fire", {"d":"sideways","via":"RemoteFunction"}],
            [13, 1012, "r", "PurchaseParcel", "fire", {"d":"c2s","via":"RemoteFunction","n":256}],
            [14, 1013, "s", "Wallet", "attribute", {"vt":"number"}],
            [15, 1014, "m", "Shop", "ready", [PRIVATE]]
        ]),
    );
    let report = json!({
        "result": server.to_string(),
        "clientResult": {"format":"braindead.trace","v":1,"side":"spectator","events":[[1,1000,"m","Shop","x"]]},
        "extra": {"format":"braindead.trace","v":2,"side":"client","events":[[1,1000,"m","Shop","x"]]},
        "console": [{"message": format!("{PRIVATE} Bought 1 x small_parcel for 15 coins")}]
    });
    let result = game.trace(&report);
    assert_eq!(result["imported"], 6, "{result}");
    assert_eq!(
        result["rejected"],
        json!({"shape":1,"time":1,"kind":1,"name":1,"action":1,"detail":4,"side":1,"version":1}),
        "{result}"
    );
    assert!(
        result["warnings"]
            .to_string()
            .contains("unsupported trace version")
    );

    let t = game.timeline(None, 50, 0);
    let events = t["events"].as_array().unwrap();
    let names: Vec<&str> = events.iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"Player_#_bought_script"), "{names:?}");
    let job = events.iter().find(|e| e["name"] == "Job").unwrap();
    assert!(!job["action"].as_str().unwrap().contains("4a7d"), "{job}");
    assert!(events.iter().any(|e| e["action"] == "R-0001"));
    let wallet = events.iter().find(|e| e["name"] == "Wallet").unwrap();
    assert_eq!(wallet["vt"], "other");
    assert_eq!(wallet["prop"], "Coins");
    let long = events.iter().find(|e| e["action"] == "mark").unwrap();
    assert!(long["name"].as_str().unwrap().len() <= 64);
    let remote = events.iter().find(|e| e["kind"] == "remote").unwrap();
    assert_eq!(remote["graph"]["status"], "unmatched");
    assert_eq!(remote["graph"]["sources"], json!([]));
    let keys: Vec<&String> = remote.as_object().unwrap().keys().collect();
    for key in &keys {
        assert!(
            [
                "run", "ms", "side", "kind", "name", "action", "seq", "dir", "via", "argc", "graph"
            ]
            .contains(&key.as_str()),
            "unexpected field {key}"
        );
    }
    let text = t.to_string();
    for absent in [
        PRIVATE,
        "1234567890",
        "freight_crate",
        "coins",
        "<script>",
        "SecretType",
    ] {
        assert!(!text.contains(absent), "{absent} leaked: {text}");
    }
    for (path, body) in files(home.0.path()) {
        for absent in [PRIVATE, "1234567890", "SecretType"] {
            assert!(!contains(&body, absent), "{absent} in {}", path.display());
        }
    }
}

#[test]
fn tampered_store_is_an_error_not_trusted() {
    let home = Home::new();
    let game = home.game("parcel");
    game.trace(&fixture());
    let store = stores(home.0.path());
    assert_eq!(store.len(), 1, "{store:?}");
    let body = std::fs::read_to_string(&store[0]).unwrap();
    assert!(body.contains("\"PurchaseParcel\""));
    std::fs::write(
        &store[0],
        body.replacen("\"PurchaseParcel\"", "\"<b>PurchaseParcel</b>\"", 1),
    )
    .unwrap();
    assert!(!game.timeline_raw(None, 50, 0).status.success());
    // Unknown stored fields are refused as well.
    std::fs::write(
        &store[0],
        body.replacen("\"seq\":", "\"secret\":\"x\",\"seq\":", 1),
    )
    .unwrap();
    assert!(!game.timeline_raw(None, 50, 0).status.success());
    std::fs::write(&store[0], "{").unwrap();
    assert!(!game.timeline_raw(None, 50, 0).status.success());
    let out = game.trace_raw(fixture().to_string().as_bytes());
    assert!(!out.status.success(), "a corrupt store is not overwritten");
    assert_eq!(std::fs::read_to_string(&store[0]).unwrap(), "{");
}

// ------------------------------------------------------------------ timeline

#[test]
fn timeline_filters_combine_and_are_case_insensitive() {
    let home = Home::new();
    let game = home.game("parcel");
    game.trace(&fixture());
    let total = |q: &str| game.timeline(Some(q), 500, 0)["total"].as_u64().unwrap();
    assert_eq!(total("side:client"), 6);
    assert_eq!(total("side:server"), 9);
    assert_eq!(total("kind:state"), 2);
    assert_eq!(total("kind:marker"), 3);
    assert_eq!(total("kind:remote"), 10);
    assert_eq!(total("run:1"), 15);
    assert_eq!(total("run:2"), 0);
    assert_eq!(total("name:PurchaseParcel"), 9);
    assert_eq!(total("name:purchaseparcel"), 9);
    // name: is exact, a bare term is a substring of name, action or prop.
    assert_eq!(total("name:Purchase"), 1);
    assert_eq!(total("purchase"), 10);
    assert_eq!(total("name:PurchaseParcel action:return"), 4);
    assert_eq!(total("side:client action:RETURN"), 2);
    assert_eq!(total("kind:remote side:server receipt"), 1);
    assert_eq!(total("RECEIPT"), 4);
    assert_eq!(total("parent"), 2, "prop is searched");
    assert_eq!(total("insufficient"), 1);
    assert_eq!(total("coins"), 0);
    assert_eq!(total("  side:client   kind:marker "), 1);
    let only = game.timeline(Some("side:client kind:marker"), 500, 0);
    assert_eq!(only["events"][0]["action"], "R-0001");
    // Filters do not change the run summary.
    assert_eq!(only["runs"][0]["events"], 15);

    let long = "a".repeat(129);
    let nine = "a b c d e f g h i";
    for bad in ["side:both", "kind:event", "run:one", nine, long.as_str()] {
        let out = game.timeline_raw(Some(bad), 50, 0);
        assert!(!out.status.success(), "{bad} must be refused");
    }
    assert_eq!(total(&"a".repeat(128)), 0);
    assert_eq!(total("a b c d e f g h"), 0);
}

#[test]
fn timeline_pages_with_limit_and_offset() {
    let home = Home::new();
    let game = home.game("parcel");
    game.trace(&fixture());
    let all = game.timeline(None, 500, 0)["events"].clone();
    let mut paged = Vec::new();
    let mut offset = 0;
    loop {
        let page = game.timeline(None, 4, offset);
        assert_eq!(page["total"], 15);
        assert_eq!(page["offset"], offset);
        assert_eq!(page["limit"], 4);
        let events = page["events"].as_array().unwrap();
        assert!(events.len() <= 4);
        paged.extend(events.iter().cloned());
        match page["nextOffset"].as_u64() {
            Some(next) => {
                assert_eq!(next as usize, offset + events.len());
                offset = next as usize;
            }
            None => break,
        }
    }
    assert_eq!(Value::Array(paged), all);
    let last = game.timeline(None, 4, 12);
    assert_eq!(last["events"].as_array().unwrap().len(), 3);
    assert_eq!(last["nextOffset"], Value::Null);

    let counts = game.timeline(None, 0, 0);
    assert_eq!(counts["events"], json!([]));
    assert_eq!(counts["total"], 15);
    assert_eq!(counts["nextOffset"], Value::Null);
    assert_eq!(counts["runs"].as_array().unwrap().len(), 1);

    let beyond = game.timeline(None, 50, 100);
    assert_eq!(beyond["events"], json!([]));
    assert_eq!(beyond["total"], 15);
    assert_eq!(beyond["nextOffset"], Value::Null);

    assert_eq!(game.timeline(None, 100_000, 0)["limit"], 500);
    let filtered = game.timeline(Some("side:client"), 2, 2);
    assert_eq!(filtered["total"], 6);
    assert_eq!(filtered["nextOffset"], 4);
    assert_eq!(filtered["events"][0]["seq"], 3);
}

// ------------------------------------------------------------------ limits

#[test]
fn report_walk_limits_are_errors_or_counted_rejections() {
    let home = Home::new();
    let game = home.game("parcel");
    // Nesting deeper than 32 levels is an error.
    let mut deep = payload("server", json!([[1, 1000, "m", "Shop", "ready"]]));
    for _ in 0..40 {
        deep = json!([deep]);
    }
    assert!(!game.trace_raw(deep.to_string().as_bytes()).status.success());
    // More than 250,000 JSON values is an error.
    let wide = format!("[{}0]", "0,".repeat(250_001));
    assert!(!game.trace_raw(wide.as_bytes()).status.success());
    assert!(stores(home.0.path()).is_empty());

    // An embedded string above 2 MiB is rejected by size, not parsed.
    let big = format!(
        "{{\"format\":\"braindead.trace\",\"pad\":\"{}\"}}",
        "x".repeat(2 * 1024 * 1024 + 1)
    );
    let result = game.trace(&json!({"result": big}));
    assert_eq!(result["rejected"]["size"], 1, "{result}");
    assert_eq!(result["run"], Value::Null);

    // More than 256 payloads: the rest are counted as limit.
    let many: Vec<Value> = (0..260u64)
        .map(|i| payload("server", json!([[i + 1, 1000 + i, "m", "Shop", "tick"]])))
        .collect();
    let result = game.trace(&json!({"console": many}));
    assert_eq!(result["imported"], 256, "{result}");
    assert_eq!(result["rejected"]["limit"], 4, "{result}");
    assert!(
        result["warnings"]
            .to_string()
            .contains("payload limit reached")
    );

    // A run spans at most 24 hours of server time.
    let span = payload(
        "server",
        json!([
            [1, 1000, "m", "Shop", "ready"],
            [2, 1000 + 86_400_000, "m", "Shop", "edge"],
            [3, 1001 + 86_400_000, "m", "Shop", "late"]
        ]),
    );
    let result = game.trace(&span);
    assert_eq!(result["imported"], 2, "{result}");
    assert_eq!(result["rejected"]["time"], 1, "{result}");
    // Times outside a server clock are rejected.
    let clock = payload("server", json!([[1, 1.0e13, "m", "Shop", "ready"]]));
    assert_eq!(game.trace(&clock)["rejected"]["time"], 1);
    let seq = payload(
        "server",
        json!([[9_007_199_254_740_992u64, 1000, "m", "Shop", "ready"]]),
    );
    assert_eq!(game.trace(&seq)["rejected"]["shape"], 1);
}

#[test]
fn paging_folding_and_dropped_events_are_reported() {
    let home = Home::new();
    let game = home.game("parcel");
    let mut first = payload("server", json!([[1, 1000, "m", "Shop", "ready"]]));
    first["more"] = json!(true);
    first["next"] = json!(1);
    first["dropped"] = json!(7);
    let folded = format!(
        "[braindead.trace] {} (x3)",
        payload("client", json!([[1, 1001, "m", "Receipt", "R-0001"]]))
    );
    let result =
        game.trace(&json!({"result": first.to_string(), "clientConsole":[{"message":folded}]}));
    assert_eq!(result["imported"], 2, "{result}");
    assert_eq!(result["reportedDropped"], 7);
    assert_eq!(result["sources"]["console"], 1);
    assert_eq!(result["sources"]["payload"], 1);
    let warnings = result["warnings"].to_string();
    assert!(
        warnings.contains("trace export has more pages"),
        "{warnings}"
    );
    assert!(warnings.contains("folded"), "{warnings}");
    let t = game.timeline(None, 50, 0);
    assert_eq!(t["runs"][0]["reportedDropped"], 7);
    assert!(t["runs"][0]["warnings"].to_string().contains("more pages"));
}

#[test]
fn input_and_run_event_limits() {
    let home = Home::new();
    let game = home.game("parcel");
    let events: Vec<Value> = (0..10_050u64)
        .map(|i| json!([i + 1, 1000 + i, "m", "Shop", "tick"]))
        .collect();
    let result = game.trace(&payload("server", Value::Array(events)));
    assert_eq!(result["imported"], 10_000, "{result}");
    assert_eq!(result["rejected"]["limit"], 50, "{result}");
    assert!(
        result["warnings"]
            .to_string()
            .contains("run event limit reached")
    );

    let events: Vec<Value> = (0..20_010u64)
        .map(|i| json!([i + 1, 2000 + i, "m", "Shop", "tock"]))
        .collect();
    let result = game.trace(&payload("client", Value::Array(events)));
    assert_eq!(result["imported"], 10_000, "{result}");
    // 10 beyond the input limit, 10,000 beyond the run limit.
    assert_eq!(result["rejected"]["limit"], 10_010, "{result}");
    assert!(
        result["warnings"]
            .to_string()
            .contains("input event limit reached")
    );
    assert_eq!(game.timeline(None, 0, 0)["total"], 20_000);
}

#[test]
fn store_keeps_fifty_runs_and_evicts_the_oldest() {
    let home = Home::new();
    let game = home.game("parcel");
    for i in 0..51u64 {
        let result = game.trace(&payload(
            "server",
            json!([
                [1, 1000, "m", "Shop", "ready"],
                [2, 1001 + i, "m", "Shop", "done"]
            ]),
        ));
        assert_eq!(result["run"], i + 1, "{result}");
        assert_eq!(result["evictedRuns"], u64::from(i == 50), "{result}");
    }
    let t = game.timeline(None, 0, 0);
    let runs = t["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 50);
    assert_eq!(runs[0]["run"], 2);
    assert_eq!(runs[49]["run"], 51);
    assert_eq!(t["total"], 100);
    assert_eq!(game.timeline(Some("run:1"), 50, 0)["total"], 0);

    // 50,000 events in total: a large run evicts older runs.
    let events: Vec<Value> = (0..10_000u64)
        .map(|i| json!([i + 1, 5000 + i, "m", "Shop", "bulk"]))
        .collect();
    let mut last = Value::Null;
    for (i, side) in ["server", "client", "server", "client", "server"]
        .iter()
        .enumerate()
    {
        let mut evs = events.clone();
        evs[0][4] = json!(format!("bulk{i}"));
        last = game.trace(&payload(side, Value::Array(evs)));
        assert_eq!(last["imported"], 10_000, "{last}");
    }
    // 46 small runs remain before the fifth import; all of them must go.
    assert_eq!(last["totalEvents"], 50_000, "{last}");
    assert_eq!(last["evictedRuns"], 46, "{last}");
    let t = game.timeline(None, 0, 0);
    assert_eq!(t["runs"].as_array().unwrap().len(), 5);
    assert_eq!(t["total"], 50_000);
}

// ------------------------------------------------------------------ privacy between games

#[test]
fn traces_of_two_games_stay_private_and_outside_the_game_folders() {
    let home = Home::new();
    let parcel = home.game("parcel");
    let other = home.game("obby");
    parcel.trace(&fixture());
    let obby = payload(
        "server",
        json!([[1, 1000, "m", "Checkpoint", "reached"], [2, 1010, "s", "Door", "attribute", {"p":"Locked","vt":"boolean"}]]),
    );
    let mine = other.trace(&obby);
    assert_eq!(mine["run"], 1, "run numbers are per game: {mine}");
    assert_eq!(mine["totalEvents"], 2, "{mine}");

    let a = parcel.timeline(None, 500, 0);
    let b = other.timeline(None, 500, 0);
    assert_eq!(a["total"], 15);
    assert_eq!(b["total"], 2);
    assert!(!a.to_string().contains("Checkpoint"));
    assert!(!b.to_string().contains("PurchaseParcel"));
    assert_eq!(parcel.timeline(Some("checkpoint"), 50, 0)["total"], 0);
    // Importing the parcel trace into the other game is not a duplicate there.
    assert_eq!(other.trace(&fixture())["run"], 2);
    assert_eq!(parcel.timeline(None, 0, 0)["total"], 15);

    // Stores live in the private home, never in a game folder (which is shared through Git).
    for game in [&parcel, &other] {
        assert!(stores(&game.root).is_empty(), "{}", game.root.display());
        for (path, body) in files(&game.root) {
            assert!(!contains(&body, "PurchaseParcel"), "{}", path.display());
            assert!(!contains(&body, "Checkpoint"), "{}", path.display());
        }
    }
    assert_eq!(stores(&home.local()).len(), 2);
}

// ------------------------------------------------------------------ trace-module

#[test]
fn trace_module_prints_plain_luau() {
    let home = Home::new();
    let game = home.game("parcel");
    let out = game.raw("trace-module").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("UTF-8 Luau");
    assert!(
        serde_json::from_str::<Value>(&text).is_err(),
        "not wrapped in JSON"
    );
    assert!(!text.contains('\u{1b}'), "no terminal colors");
    assert!(!text.starts_with("```"), "no Markdown fence");
    for api in [
        "function Trace.start(",
        "function Trace.stop(",
        "function Trace.mark(",
        "function Trace.watch(",
        "function Trace.observe(",
        "function Trace.invokeServer(",
        "function Trace.handleInvoke(",
        "function Trace.export(",
        "\"braindead.trace\"",
        "shared.BraindeadTrace = Trace",
    ] {
        assert!(text.contains(api), "missing {api}");
    }
    assert_eq!(text.trim_end().lines().last(), Some("return Trace"));
    // Printing the module writes nothing to the game folder.
    assert!(
        files(&game.root)
            .iter()
            .all(|(p, _)| !p.extension().is_some_and(|e| e == "luau"))
    );
}

// ------------------------------------------------------------------ source evidence

#[test]
fn parcel_trace_labels_are_backed_by_the_example_sources() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/parcel-shop/src");
    let server = std::fs::read_to_string(root.join("server/Server.server.luau")).unwrap();
    let client = std::fs::read_to_string(root.join("client/ShopClient.client.luau")).unwrap();
    let shop = std::fs::read_to_string(root.join("server/ShopService.luau")).unwrap();
    // Remote labels and kinds as the server creates them.
    assert!(server.contains("Instance.new(\"RemoteFunction\")"));
    assert!(server.contains("purchaseParcel.Name = \"PurchaseParcel\""));
    assert!(server.contains("Instance.new(\"RemoteEvent\")"));
    assert!(server.contains("receiptIssued.Name = \"ReceiptIssued\""));
    // The watched property and the server-to-client receipt.
    assert!(server.contains("purchaseParcel.Parent = ReplicatedStorage"));
    assert!(server.contains("receiptIssued:FireClient(player, result.receipt)"));
    // Two purchases with two arguments each; the second fails.
    assert_eq!(
        client.matches("buy(").count(),
        3,
        "one definition, two calls"
    );
    assert!(client.contains("purchaseParcel:InvokeServer(itemId, quantity)"));
    assert!(shop.contains("\"insufficient_funds\""));
    assert!(
        shop.contains("\"R-%04d\""),
        "receipt IDs are short and not masked"
    );

    let t = fixture();
    let server_trace: Value = serde_json::from_str(t["result"].as_str().unwrap()).unwrap();
    let client_trace: Value = serde_json::from_str(t["clientResult"].as_str().unwrap()).unwrap();
    assert_eq!(server_trace["side"], "server");
    assert_eq!(client_trace["side"], "client");
    for events in [&server_trace["events"], &client_trace["events"]] {
        for e in events.as_array().unwrap() {
            let name = e[3].as_str().unwrap();
            if e[2] == "r" {
                assert!(
                    server.contains(&format!("\"{name}\"")),
                    "{name} not in source"
                );
                let via = e[5]["via"].as_str().unwrap();
                assert!(
                    server.contains(&format!("Instance.new(\"{via}\")")),
                    "{via}"
                );
                if via == "RemoteFunction" {
                    assert_eq!(e[5]["d"], "c2s", "Trace.luau records calls as c2s");
                }
            }
            if e[2] == "s" {
                let prop = e[5]["p"].as_str().unwrap();
                assert!(server.contains(&format!("{prop} = ")), "{prop}");
            }
        }
    }
}

// ------------------------------------------------------------------ MCP over stdio

fn mcp(game: &Game<'_>, test: impl FnOnce(&mut dyn FnMut(&str, Value) -> Value)) {
    let mut server = game
        .raw("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = BufReader::new(server.stdout.take().unwrap());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in stdout.lines() {
            if tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let mut input = server.stdin.take().unwrap();
    let mut id = 0;
    let mut request = |method: &str, params: Value| -> Value {
        id += 1;
        let msg = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        writeln!(input, "{msg}").unwrap();
        let line = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let reply: Value = serde_json::from_str(&line).expect("only JSON-RPC on stdout");
        assert_eq!(reply["id"], id, "{reply}");
        assert!(reply.get("error").is_none(), "{reply}");
        if method == "initialize" {
            writeln!(
                input,
                "{}",
                json!({"jsonrpc":"2.0","method":"notifications/initialized"})
            )
            .unwrap();
        }
        reply["result"].clone()
    };
    let init = request(
        "initialize",
        json!({"protocolVersion":"2025-11-25","clientInfo":{"name":"test","version":"1"},"capabilities":{}}),
    );
    assert_eq!(init["serverInfo"]["name"], "braindead");
    let list = request("tools/list", json!({}));
    let tools = list["tools"].as_array().unwrap();
    let trace = tools
        .iter()
        .find(|t| t["name"] == "trace")
        .expect("trace tool");
    let props = trace["inputSchema"]["properties"].as_object().unwrap();
    assert_eq!(props.len(), 1, "{trace}");
    assert_eq!(props["report"]["type"], "object");
    let timeline = tools
        .iter()
        .find(|t| t["name"] == "timeline")
        .expect("timeline tool");
    let props = timeline["inputSchema"]["properties"].as_object().unwrap();
    let mut keys: Vec<&str> = props.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["limit", "offset", "query"], "{timeline}");
    test(&mut |name, args| request("tools/call", json!({"name":name,"arguments":args})));
    drop(input);
    assert!(server.wait().unwrap().success());
}

#[test]
fn mcp_trace_and_timeline_match_the_cli() {
    let home = Home::new();
    let game = home.game("parcel");
    let other = home.game("obby");
    mcp(&game, |call| {
        let empty = call("timeline", json!({}));
        assert_eq!(empty["isError"], false, "{empty}");
        assert_eq!(empty["structuredContent"]["total"], 0);

        let reply = call("trace", json!({"report": fixture()}));
        assert_eq!(reply["isError"], false, "{reply}");
        let result = &reply["structuredContent"];
        assert_eq!(result["run"], 1, "{result}");
        assert_eq!(result["imported"], 15);
        assert_eq!(result["duplicates"], 1);

        let again = call("trace", json!({"report": fixture()}));
        assert_eq!(again["structuredContent"]["duplicateOf"], 1, "{again}");

        let page = call(
            "timeline",
            json!({"query":"side:server","limit":2,"offset":0}),
        );
        assert_eq!(page["isError"], false, "{page}");
        let page = &page["structuredContent"];
        assert_eq!(page["total"], 9);
        assert_eq!(page["nextOffset"], 2);
        assert_eq!(page["events"][0]["name"], "Shop");
        assert_eq!(page["events"][1]["prop"], "Parent");
        let next = call(
            "timeline",
            json!({"query":"side:server","limit":2,"offset":2}),
        );
        assert_eq!(next["structuredContent"]["events"][0]["seq"], 3, "{next}");

        let capped = call("timeline", json!({"limit":100000}));
        assert_eq!(capped["structuredContent"]["limit"], 500, "{capped}");

        for bad in [
            json!({"query":"side:both"}),
            json!({"query":"a b c d e f g h i"}),
        ] {
            let denied = call("timeline", bad.clone());
            assert_eq!(denied["isError"], true, "{bad}: {denied}");
        }
        let private = call(
            "trace",
            json!({"report":{"console":[{"message": format!("{PRIVATE} Bought 1 x small_parcel")}]}}),
        );
        assert_eq!(private["isError"], false, "{private}");
        assert_eq!(private["structuredContent"]["run"], Value::Null);
        assert!(!private.to_string().contains(PRIVATE));
    });
    // The MCP import is the same store the CLI reads, and only for this game.
    let cli = game.timeline(None, 500, 0);
    assert_eq!(cli["total"], 15);
    assert_eq!(cli["runs"].as_array().unwrap().len(), 1);
    assert_eq!(other.timeline(None, 0, 0)["total"], 0);
    mcp(&other, |call| {
        let t = call("timeline", json!({"limit":50}));
        assert_eq!(t["structuredContent"]["total"], 0, "{t}");
    });
    for (path, body) in files(home.0.path()) {
        assert!(!contains(&body, PRIVATE), "{}", path.display());
    }
}
