use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};

use serde_json::{Value, json};

#[test]
fn workflow_continues_across_stdio_and_cli_without_revalidating_implicitly() {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let file = "FreightLedger.luau";
    let source = game.path().join(file);
    std::fs::write(&source, "return { fee = 7 }\n").unwrap();
    let task = "freight:42";
    let cli = |name, args: &[&str]| {
        let out = command(game.path(), home.path(), name)
            .args(["--json", "--task", task, "--budget", "4000"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    run_server(game.path(), home.path(), false, |call| {
        let before = content(call, "begin", json!({"task":task}));
        assert_eq!(before, cli("begin", &[]));
        assert_eq!(before["complete"], false);
        assert!(!game.path().join(".braindead").exists());
    });
    with_server(game.path(), home.path(), true, |call| {
        let args = json!({"task":task,"path":file,"budget":4000});
        let mut start = args.clone();
        start["query"] = json!("freight");
        let initial = content(call, "begin", start);
        assert_eq!(initial["task"], task);
        assert!(initial["brief"].is_object());
        assert_eq!(initial["changes"]["total"], 0);

        for (command, invalid) in [
            ("begin", json!({"task":"../game"})),
            ("sync", json!({"budget":127})),
            ("finish", json!({"path":"../outside"})),
            (
                "sync",
                json!({"data":{"confirmed":false,"title":"Rejected","text":"Unconfirmed."}}),
            ),
        ] {
            let failure = call(command, invalid);
            assert_eq!(failure["isError"], true, "{failure}");
            assert_eq!(failure["structuredContent"]["code"], "request_failed");
        }

        let mut save = args.clone();
        save["data"] = json!({"confirmed":true, "title":"Freight fee",
            "text":"Charge one fee per shipment.", "path":file});
        let synced = content(call, "sync", save);
        let decision = &synced["decision"];
        assert_eq!(decision["scope"], "private", "{synced}");
        let id = decision["id"].as_str().unwrap();
        std::fs::write(&source, "return { fee = 8 }\n").unwrap();
        let changed = cli("sync", &["--path", file]);
        assert_eq!(changed["stale"]["items"][0]["id"], id);
        assert_eq!(changed, content(call, "sync", args.clone()));

        let mut check = args.clone();
        check["data"] = json!({"confirmed":true,"id":id,"revision":"old","path":file});
        let failed = call("finish", check.clone());
        assert_eq!(failed["structuredContent"]["code"], "revision_conflict");
        check["data"]["revision"] = decision["revision"].clone();
        let reviewed = content(call, "finish", check);
        assert_eq!(reviewed["decision"]["id"], id);
        assert_eq!(reviewed["stale"]["total"], 0);
        assert_eq!(reviewed["complete"], false, "Missing test evidence");
        let result = cli("finish", &["--path", file]);
        assert_eq!(result, content(call, "finish", args));
        assert_eq!(
            std::fs::read_to_string(&source).unwrap(),
            "return { fee = 8 }\n"
        );
    });
}

#[test]
fn supplied_failure_replayed_by_cli_can_be_reviewed_over_mcp() {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let export = "failed check.json";
    std::fs::write(
        game.path().join(export),
        r#"{"ok":false,"until":{"ok":false,"timedOut":true}}"#,
    )
    .unwrap();
    with_server(game.path(), home.path(), false, |call| {
        content(call, "begin", json!({}));
        let failed = content(call, "sync", json!({"report":export}));
        let id = failed["reports"]["explicit"]["id"].as_str().unwrap();
        let out = command(game.path(), home.path(), "finish")
            .args(["--report", export])
            .output()
            .unwrap();
        assert!(out.status.success());
        let again: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(again["complete"], false);
        assert_eq!(again["reports"]["explicit"]["id"], id);
        assert_eq!(again["reports"]["duplicates"], 1);
        let checked = content(
            call,
            "finish",
            json!({"data":{"confirmed":true,"reviewed_failure":id}}),
        );
        assert_eq!(checked["complete"], true, "{checked}");
        assert_ne!(checked["tests"]["status"], "passed");
        assert_eq!(content(call, "list", json!({}))["total"], 1);
    });
}

#[test]
fn private_project_discovery_over_stdio() {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let src = game.path().join("src");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(
        game.path().join("default.project.json"),
        r#"{"name":"Harbor","tree":{"$className":"DataModel","ServerScriptService":{"$path":"src"}}}"#,
    )
    .unwrap();
    let source = src.join("FreightLedger.luau");
    let original = "local M = {}\nfunction M.freightDue() return 7 end\nreturn M\n";
    std::fs::write(&source, original).unwrap();
    run_server(game.path(), home.path(), false, |call| {
        let report = content(
            call,
            "onboard",
            json!({"action":"preview","path":"src","limit":1,"offset":0,"budget":600}),
        );
        assert!(report.to_string().len() <= 1800);
        assert_eq!(
            report["items"][0]["path"], "src/FreightLedger.luau",
            "{report}"
        );
        assert_eq!(report["scope"], "private");
        for args in [
            json!({"action":"preview","path":"../outside"}),
            json!({"action":"status","budget":127}),
            json!({"action":"apply","limit":0}),
        ] {
            let failure = call("onboard", args);
            assert_eq!(failure["isError"], true, "{failure}");
            assert_eq!(failure["structuredContent"]["code"], "request_failed");
        }
        let request = json!({"query":"FreightLedger", "path":"src/FreightLedger.luau"});
        let brief = content(call, "brief", request);
        assert_eq!(
            brief["onboard"]["items"][0]["path"], "src/FreightLedger.luau",
            "{brief}"
        );
        assert_eq!(
            brief["estimated_tokens"],
            brief.to_string().len().div_ceil(3)
        );
        assert!(!game.path().join(".braindead").exists());
    });
    with_server(game.path(), home.path(), true, |call| {
        for action in ["apply", "status", "refresh"] {
            let page = content(call, "onboard", json!({"action":action,"budget":600}));
            assert_eq!(page["action"], action, "{page}");
            assert_eq!(page["scope"], "private");
            assert!(page.to_string().len() <= 1800);
        }
        for budget in [128, 400, 900] {
            let result = content(
                call,
                "brief",
                json!({"query":"FreightLedger","budget":budget}),
            );
            assert!(result.to_string().len() <= budget * 3);
            assert_eq!(
                result["estimated_tokens"],
                result.to_string().len().div_ceil(3)
            );
            let path = "src/FreightLedger.luau";
            assert!(result.to_string().matches(path).count() <= 1, "{result}");
        }
        let global = content(
            call,
            "brief",
            json!({"query":"FreightLedger","scope":"global"}),
        );
        assert!(global.get("onboard").is_none());
        let full = content(
            call,
            "brief",
            json!({"query":"FreightLedger","detail":"full"}),
        );
        assert_ne!(full["mode"], "memory");
        let invalid = call("brief", json!({"query":"FreightLedger","detail":"unknown"}));
        assert_eq!(invalid["isError"], true, "{invalid}");
    });
    assert_eq!(std::fs::read_to_string(source).unwrap(), original);
}

#[test]
fn selected_vault_folder_over_stdio() {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    std::fs::create_dir(vault.path().join("approved")).unwrap();
    std::fs::write(
        vault.path().join("approved/hud.md"),
        "# Inventory\nSlot cap 8.",
    )
    .unwrap();
    std::fs::write(vault.path().join("excluded.md"), "# Do not copy").unwrap();
    with_server(game.path(), home.path(), false, |call| {
        let mut args = json!({
            "action":"preview","path":vault.path().canonicalize().unwrap(),"data":{"folder":"approved"}
        });
        let preview = content(call, "obsidian", args.clone());
        assert_eq!(preview["summary"]["notes"], 1, "{preview}");
        assert_eq!(content(call, "list", json!({}))["total"], 0);
        args["action"] = json!("import");
        let imported = content(call, "obsidian", args.clone());
        assert_eq!(imported["scope"], "private");
        assert_eq!(imported["summary"]["created"], 1, "{imported}");
        let again = content(call, "obsidian", args);
        assert_eq!(again["summary"]["unchanged"], 1, "{again}");
        assert_eq!(
            content(call, "list", json!({"scope":"private"}))["total"],
            1
        );
        assert_eq!(
            content(call, "list", json!({"scope":"project"}))["total"],
            0
        );
    });
}

#[test]
fn original_and_design_over_stdio() {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let path = game.path().join("coin.png");
    image::RgbImage::from_pixel(8, 8, image::Rgb([250, 192, 36]))
        .save(&path)
        .unwrap();
    let original = std::fs::read(&path).unwrap();
    with_server(game.path(), home.path(), false, |call| {
        let asset = content(
            call,
            "asset",
            json!({
                "action":"import","path":"coin.png","data":{"name":"Gold coin","kind":"icon"}
            }),
        );
        assert!(asset["id"].is_string());
        std::fs::remove_file(&path).unwrap();
        let style = content(
            call,
            "style",
            json!({
                "action":"save", "component":"counter",
                "data":{"name":"Gold HUD","active":true,"assets":[asset["id"]],
                    "rules":{"colors":{"foreground":"#fac024"}}}
            }),
        );
        assert!(style["id"].is_string());
        let brief = content(
            call,
            "brief",
            json!({
                "style":style["id"],"component":"counter","budget":900
            }),
        );
        assert!(
            brief["design"]
                .to_string()
                .contains(style["id"].as_str().unwrap()),
            "{brief}"
        );
        assert!(brief.to_string().len() <= 2700);
        assert_eq!(
            brief["estimated_tokens"],
            brief.to_string().len().div_ceil(3)
        );
        let cached = content(
            call,
            "brief",
            json!({"style":style["id"], "known":style["id"]}),
        );
        assert_eq!(cached["design"]["known"], true, "{cached}");
        assert!(!cached.to_string().contains("#fac024"));
        for budget in [128, 150, 200, 400] {
            let small = content(call, "brief", json!({"style":style["id"],"budget":budget}));
            assert!(small.to_string().len() <= budget * 3, "{small}");
        }
        let restored = content(
            call,
            "asset",
            json!({
                "action":"restore","id":asset["id"],"path":"copy.png"
            }),
        );
        assert!(!restored.to_string().contains("iVBOR"));
        assert_eq!(
            std::fs::read(game.path().join("copy.png")).unwrap(),
            original
        );
        let refuse = call(
            "asset",
            json!({
                "action":"restore","id":asset["id"],"path":"copy.png"
            }),
        );
        assert_eq!(refuse["isError"], true, "{refuse}");
    });
}

#[test]
fn budgeted_project_tools_over_stdio() {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        game.path().join("Prices.luau"),
        "local Prices = {}\nfunction Prices.quote() return 10 end\nreturn Prices",
    )
    .unwrap();
    std::fs::write(
        game.path().join("Shop.server.luau"),
        "local Prices = require(script.Parent.Prices)",
    )
    .unwrap();
    with_server(game.path(), home.path(), false, |call| {
        let reply = call("brief", json!({"query":"Prices.quote","budget":600}));
        assert_eq!(reply["isError"], false, "{reply}");
        let result = &reply["structuredContent"];
        assert_eq!(
            serde_json::from_str::<Value>(reply["content"][0]["text"].as_str().unwrap()).unwrap(),
            *result
        );
        assert!(result.to_string().len() <= 1800);
        assert!(result.to_string().contains("Prices.luau"));
        let impact = call("impact", json!({"path":"Prices.luau","depth":1}));
        assert_eq!(impact["structuredContent"]["total"], 1, "{impact}");
        assert!(
            impact["structuredContent"]["impact"]
                .to_string()
                .contains("Shop.server.luau")
        );
        let audit = call("audit", json!({"limit":2}));
        assert!(audit["structuredContent"]["findings"].is_array(), "{audit}");
        for command in ["code", "graph", "impact"] {
            let page = content(call, command, json!({"path":"Prices.luau", "budget":128}));
            assert_eq!(page["budget"], 128, "{page}");
            assert!(page.to_string().len() <= 384, "{page}");
        }
        let note = content(
            call,
            "save",
            json!({
                "title":"Prices.quote","text":"Quote server prices.","kind":"rule","scope":"private"
            }),
        );
        let ids = content(
            call,
            "search",
            json!({
                "query":"Prices.quote","detail":"ids","budget":200,"offset":0
            }),
        );
        assert_eq!(ids["results"][0]["id"], note["id"], "{ids}");
        assert!(ids["results"][0].get("text").is_none());
        let empty = content(
            call,
            "search",
            json!({
                "query":"Prices.quote","detail":"compact","known":note["id"]
            }),
        );
        assert_eq!(empty["results"], json!([]));
    });
}

#[test]
fn stdio_with_initialize() {
    agent_round_trip(false);
}

#[test]
fn stdio_with_per_request_metadata() {
    agent_round_trip(true);
}

fn agent_round_trip(modern: bool) {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    with_server(game.path(), home.path(), modern, round_trip);
}

type Call<'a> = dyn FnMut(&str, Value) -> Value + 'a;

fn content(call: &mut Call<'_>, name: &str, args: Value) -> Value {
    let reply = call(name, args);
    assert_eq!(reply["isError"], false, "{name}: {reply}");
    assert!(reply["structuredContent"].is_object(), "{name}: {reply}");
    reply["structuredContent"].clone()
}

fn command(game: &Path, home: &Path, name: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_braindead"));
    cmd.env("BRAINDEAD_HOME", home)
        .arg("--root")
        .arg(game)
        .arg(name);
    cmd
}

fn with_server(game: &Path, home: &Path, modern: bool, test: impl FnOnce(&mut Call<'_>)) {
    assert!(
        command(game, home, "init")
            .output()
            .unwrap()
            .status
            .success()
    );
    run_server(game, home, modern, test);
}

fn run_server(game: &Path, home: &Path, modern: bool, test: impl FnOnce(&mut Call<'_>)) {
    let mut server = command(game, home, "mcp")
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
    let mut request = |method: &str, mut params: Value| {
        id += 1;
        if modern {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientInfo":{"name":"test","version":"1"},
                "io.modelcontextprotocol/clientCapabilities":{}
            });
        }
        let msg = json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params});
        writeln!(input, "{msg}").unwrap();
        let line = rx.recv_timeout(Duration::from_secs(15)).unwrap();
        let reply: Value = serde_json::from_str(&line).expect("only JSON-RPC on stdout");
        assert_eq!(reply["id"], id, "{reply}");
        assert!(reply.get("error").is_none(), "{reply}");
        if method == "initialize" {
            let ready = json!({"jsonrpc":"2.0", "method":"notifications/initialized"});
            writeln!(input, "{ready}").unwrap();
        }
        reply["result"].clone()
    };

    if modern {
        let info = request("server/discover", json!({}));
        assert_eq!(
            info["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
            "braindead"
        );
    } else {
        let init = request(
            "initialize",
            json!({
                "protocolVersion":"2025-11-25",
                "clientInfo":{"name":"test","version":"1"},
                "capabilities":{}
            }),
        );
        assert_eq!(init["serverInfo"]["name"], "braindead");
    }
    let list = request("tools/list", json!({}));
    let tools = list["tools"].as_array().unwrap();
    let expected = [
        "begin",
        "sync",
        "finish",
        "obsidian",
        "onboard",
        "asset",
        "style",
        "context",
        "search",
        "save",
        "update",
        "get",
        "link",
        "unlink",
        "feedback",
        "review",
        "learn",
        "index",
        "code",
        "graph",
        "source",
        "impact",
        "audit",
        "brief",
        "trace",
        "timeline",
        "plan",
        "results",
        "list",
        "inspect",
        "architecture",
    ];
    assert_eq!(tools.len(), expected.len());
    for name in expected {
        assert!(tools.iter().any(|tool| tool["name"] == name));
    }
    for tool in tools {
        assert_ne!(
            tool["inputSchema"]["$schema"], "https://json-schema.org/draft/2020-12/schema",
            "{tool}"
        );
    }
    let learn = tools.iter().find(|t| t["name"] == "learn").unwrap();
    let fields = &learn["inputSchema"]["properties"];
    assert_eq!(fields.as_object().unwrap().len(), 1);
    assert_eq!(fields["report"]["type"], "object");

    // Keep single-use enums inline without losing optional null values.
    let fields = |name: &str| {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        &tool["inputSchema"]["properties"]
    };
    let manifest: Value = serde_json::from_str(include_str!("../renium-plugin.json")).unwrap();
    for name in ["begin", "sync", "finish"] {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], false);
        let schema = &tool["inputSchema"];
        assert_eq!(schema["additionalProperties"], false);
        assert!(schema.get("required").is_none_or(|r| r == &json!([])));
        let params = manifest["commands"][name]["arguments"].as_array().unwrap();
        assert_eq!(params.len(), fields(name).as_object().unwrap().len());
        for param in params {
            assert_ne!(param["required"], true);
            assert!(fields(name).get(param["name"].as_str().unwrap()).is_some());
        }
        assert_eq!(fields(name)["budget"]["minimum"], 128);
        assert_eq!(fields(name)["budget"]["maximum"], 16000);
    }
    assert_eq!(fields("sync"), fields("finish"));
    let data = &fields("sync")["data"];
    assert_eq!(data["type"], json!(["object", "null"]));
    assert_eq!(data["required"], json!(["confirmed"]));
    assert_eq!(data["properties"]["confirmed"]["type"], "boolean");
    assert_eq!(
        data["properties"]["reviewed_failure"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(data["additionalProperties"], false);
    assert_eq!(
        fields("brief")["scope"]["enum"],
        json!(["project", "private", "global", null])
    );
    assert_eq!(
        fields("onboard")["action"]["enum"],
        json!(["preview", "apply", "refresh", "status"])
    );
    assert_eq!(
        fields("save")["kind"]["enum"],
        json!([
            "decision",
            "fix",
            "playtest",
            "handoff",
            "task",
            "rule",
            "knowledge"
        ])
    );
    assert_eq!(
        fields("feedback")["vote"]["enum"],
        json!(["helpful", "unhelpful", "reset"])
    );

    test(&mut |name, args| request("tools/call", json!({"name":name, "arguments":args})));
    drop(input);
    assert!(server.wait().unwrap().success());
}

#[test]
fn global_memory_works_without_initializing_or_writing_to_the_game() {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    run_server(game.path(), home.path(), false, |call| {
        let saved = call(
            "save",
            json!({
                "title":"Character lifecycle", "kind":"knowledge", "text":"Handle CharacterAdded on each respawn."
            }),
        );
        let entry = &saved["structuredContent"];
        assert_eq!(entry["scope"], "global", "{saved}");
        let read = call("get", json!({"id":entry["id"]}));
        assert_eq!(read["structuredContent"]["text"], entry["text"]);
        let global = call("context", json!({"query":"CharacterAdded", "budget":400}));
        assert_eq!(global["isError"], false, "{global}");
        let content = &global["structuredContent"];
        assert_eq!(content["files"], json!([]));
        assert_eq!(content["memories"][0]["id"], entry["id"]);
        assert!(!content["warnings"].as_array().unwrap().is_empty());
        let denied = call(
            "save",
            json!({
                "title":"Shop layout", "kind":"decision", "scope":"project", "text":"Show upgrades first."
            }),
        );
        assert_eq!(denied["isError"], true, "{denied}");
        assert!(
            denied["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("braindead init"),
            "{denied}"
        );
        let hits = call("search", json!({"query":"Shop"}));
        assert_eq!(hits["structuredContent"]["total"], 0, "{hits}");
        for (op, args) in [
            ("context", json!({"scope":"project"})),
            ("search", json!({"scope":"private","query":"Shop"})),
            ("review", json!({"scope":"private"})),
            ("learn", json!({"report":{"ok":true}})),
        ] {
            let denied = call(op, args);
            assert_eq!(denied["isError"], true, "{op}: {denied}");
        }
    });
    assert_eq!(game.path().read_dir().unwrap().count(), 0);
}

#[test]
fn learn_accepts_an_existing_renium_report_and_keeps_its_summary_private() {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    with_server(game.path(), home.path(), false, |call| {
        let denied = call("learn", json!({"report":{"command":"rbx test"}}));
        assert_eq!(denied["isError"], true, "{denied}");
        let learned = call("learn", json!({"report":{"ok":true}}));
        assert_eq!(learned["isError"], false, "{learned}");
        let result = &learned["structuredContent"];
        assert_eq!(result["outcome"], "passed");
        assert_eq!(result["summary"]["scope"], "private");
        let id = result["summary"]["id"].as_str().unwrap();
        let detail = call("get", json!({"id":id}));
        assert_eq!(detail["structuredContent"]["kind"], "playtest", "{detail}");
        let shared = call("context", json!({"scope":"project"}));
        assert_eq!(shared["structuredContent"]["total"], 0, "{shared}");
    });
}

#[test]
fn inspect_luau_and_fetch_only_the_requested_evidence() {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        game.path().join("Prices.luau"),
        "local Prices = {}\nfunction Prices.quote() return 10 end\nreturn Prices",
    )
    .unwrap();
    std::fs::write(
        game.path().join("Store.server.luau"),
        "local Prices = require(script.Parent.Prices)",
    )
    .unwrap();
    with_server(game.path(), home.path(), false, |call| {
        let index = call("index", json!({"rebuild":true}));
        assert_eq!(index["structuredContent"]["stats"]["parsed"], 2, "{index}");
        let code = call("code", json!({"query":"Prices.quote"}));
        assert!(code.to_string().contains("Prices.quote"));
        assert!(!code.to_string().contains("return 10"));
        let graph = call("graph", json!({"path":"Prices.luau"}));
        assert_eq!(
            graph["structuredContent"]["edges"][0]["to"], "Prices.luau",
            "{graph}"
        );
        let sample = call("source", json!({"path":"Prices.luau","line":2,"limit":1}));
        assert_eq!(
            sample["structuredContent"]["text"],
            "function Prices.quote() return 10 end"
        );
        assert_eq!(
            call("source", json!({"path":"../other.luau"}))["isError"],
            true
        );

        let mut save = |scope: &str, title: &str| {
            content(call, "save", json!({
                "scope":scope,"kind":"decision","title":title,"text":"Hidden note body","path":"Prices.luau"
            }))["id"].clone()
        };
        let shared = save("project", "Server owns prices");
        let secret = save("private", "Personal price experiment");
        let architecture = content(
            call,
            "architecture",
            json!({"path":"Prices.luau","limit":2}),
        );
        assert_eq!(architecture["scope"], "project");
        assert_eq!(architecture["nodes"][0]["path"], "Prices.luau");
        assert_eq!(
            architecture["nodes"][0]["memories"],
            json!([{"id":shared,"title":"Server owns prices"}])
        );
        assert_eq!(architecture["impact"][0]["path"], "Store.server.luau");
        let encoded = architecture.to_string();
        assert!(!encoded.contains(secret.as_str().unwrap()));
        assert!(!encoded.contains("Personal price experiment"));
        assert!(!encoded.contains("Hidden note body"));
    });
}

#[test]
fn agent_can_filter_metadata_follow_incoming_links_and_page_scoped_notes() {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(game.path().join("Prices.luau"), "return 10").unwrap();
    with_server(game.path(), home.path(), false, |call| {
        let mut save = |scope: &str, kind: &str, title: &str| {
            content(
                call,
                "save",
                json!({
                    "scope":scope,"kind":kind,"title":title,"text":"Recalculate on checkout.",
                    "path":"Prices.luau","tags":"Shop,prices"
                }),
            )["id"]
                .clone()
        };
        let target = save("project", "fix", "Round only the discount");
        let other = save("project", "fix", "Reject fractional quantities");
        let source = save("project", "decision", "Server owns prices");
        let secret = save("private", "fix", "Personal price experiment");
        content(call, "link", json!({"id":source,"other":target}));
        content(call, "feedback", json!({"id":target,"vote":"helpful"}));
        content(call, "feedback", json!({"id":secret,"vote":"helpful"}));

        let hits = content(
            call,
            "inspect",
            json!({
                "scope":"project","kind":"fix","query":"#SHOP checkout","status":"unchanged","vote":"helpful"
            }),
        );
        assert_eq!(hits["total"], 1, "{hits}");
        let summary = &hits["entries"][0];
        assert_eq!(summary["id"], target);
        assert_eq!(summary["links_in"], 1);
        assert!(summary.get("text").is_none());
        let links = content(call, "inspect", json!({"id":target,"scope":"project"}));
        assert_eq!(links["focus"]["revision"], summary["revision"]);
        assert_eq!(links["incoming_total"], 1);
        assert_eq!(links["incoming"][0]["id"], source);
        assert_eq!(links["outgoing"], json!([]));
        assert!(!links.to_string().contains(secret.as_str().unwrap()));
        assert!(!links.to_string().contains("Recalculate on checkout"));
        for params in [
            json!({"id":target,"scope":"private"}),
            json!({"id":secret,"scope":"project"}),
            json!({"id":secret,"scope":"global"}),
        ] {
            let denied = call("inspect", params);
            assert_eq!(denied["isError"], true, "{denied}");
            assert_eq!(denied["structuredContent"]["code"], "request_failed");
            assert!(denied["structuredContent"].get("focus").is_none());
            assert!(!denied.to_string().contains("Personal price experiment"));
        }

        let mut seen = Vec::new();
        for offset in 0..2 {
            let page = content(
                call,
                "list",
                json!({"scope":"project","kind":"fix","limit":1,"offset":offset}),
            );
            assert_eq!(page["total"], 2, "{page}");
            assert_eq!(page["results"].as_array().unwrap().len(), 1);
            seen.push(page["results"][0]["id"].clone());
        }
        assert!(seen.contains(&target) && seen.contains(&other));
        for tool in ["context", "brief"] {
            let brief = content(
                call,
                tool,
                json!({"kind":"decision","scope":"project","budget":400}),
            );
            assert_eq!(brief["memories"].as_array().unwrap().len(), 1, "{brief}");
            assert_eq!(brief["memories"][0]["id"], source);
            assert_eq!(brief["tests"], json!([]));
            assert!(serde_json::to_vec(&brief).unwrap().len() <= 1200);
        }
    });
}

#[test]
fn mcp_rejects_an_outdated_revision_after_a_cli_edit_and_can_retry() {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    with_server(game.path(), home.path(), true, |call| {
        let note = content(
            call,
            "save",
            json!({
                "kind":"decision","title":"Starting wallet","text":"Start at 50 coins."
            }),
        );
        let id = note["id"].as_str().unwrap();
        let before = content(call, "inspect", json!({"id":id}));
        let revision = before["focus"]["revision"].as_str().unwrap();
        let edited = command(game.path(), home.path(), "update")
            .args([
                "--json",
                "--id",
                id,
                "--revision",
                revision,
                "--text",
                "Start at 100 coins.",
            ])
            .output()
            .unwrap();
        assert!(
            edited.status.success(),
            "{}",
            String::from_utf8_lossy(&edited.stderr)
        );
        let current: Value = serde_json::from_slice(&edited.stdout).unwrap();
        assert_ne!(current["updated"], revision);

        content(call, "feedback", json!({"id":id,"vote":"helpful"}));
        let conflict = call(
            "update",
            json!({"id":id,"revision":revision,"text":"Lost edit"}),
        );
        assert_eq!(conflict["isError"], true, "{conflict}");
        assert_eq!(conflict["structuredContent"]["code"], "revision_conflict");
        let fresh = content(call, "get", json!({"id":id}));
        assert_eq!(fresh["text"], "Start at 100 coins.");
        assert_eq!(fresh["updated"], current["updated"]);
        assert_eq!(fresh["helpful"], 1, "The rejected edit must preserve votes");
        let retry = content(
            call,
            "update",
            json!({"id":id,"revision":fresh["updated"],"title":"Initial balance"}),
        );
        assert_eq!(retry["title"], "Initial balance");
        assert_eq!(retry["text"], fresh["text"]);
        assert_eq!(retry["helpful"], 0);
    });
}

#[test]
fn missing_memory_errors_are_stable_and_create_no_local_storage() {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    with_server(game.path(), home.path(), false, |call| {
        let id = "l-0000000000000000";
        for (command, args) in [
            ("get", json!({"id":id})),
            ("feedback", json!({"id":id,"vote":"helpful"})),
            ("update", json!({"id":id,"title":"Missing"})),
            ("link", json!({"id":id,"other":"l-1111111111111111"})),
            ("unlink", json!({"id":id,"other":"l-1111111111111111"})),
        ] {
            let reply = call(command, args);
            assert_eq!(reply["isError"], true, "{reply}");
            assert_eq!(reply["structuredContent"]["code"], "not_found", "{reply}");
            assert!(!reply.to_string().contains("os error"));
        }
        assert_eq!(home.path().read_dir().unwrap().count(), 0);
    });
}

#[test]
fn scoped_feedback_and_links_never_expand_to_personal_notes() {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    with_server(game.path(), home.path(), true, |call| {
        let mut save = |scope: &str, title: &str| {
            let result = call(
                "save",
                json!({"kind":"decision","scope":scope,"title":title,"text":"Verify shop receipts."}),
            );
            assert_eq!(result["isError"], false, "{result}");
            result["structuredContent"]["id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let a = save("project", "Shop receipts");
        let b = save("project", "Shop replay");
        let secret = save("private", "Personal testing notes");
        let voted = call("feedback", json!({"id":a,"vote":"helpful"}));
        assert_eq!(voted["structuredContent"]["helpful"], 1, "{voted}");
        let linked = call("link", json!({"id":a,"other":b}));
        assert_eq!(linked["structuredContent"]["links"], json!([b]), "{linked}");
        let denied = call("link", json!({"id":a,"other":secret}));
        assert_eq!(denied["isError"], true, "{denied}");
        let filtered = call("search", json!({"scope":"private","query":"shop"}));
        assert_eq!(filtered["structuredContent"]["total"], 1, "{filtered}");
        assert_eq!(filtered["structuredContent"]["results"][0]["id"], secret);
        for op in ["context", "review"] {
            let response = call(op, json!({"scope":"project"}));
            assert_eq!(response["isError"], false, "{response}");
            let output = response.to_string();
            assert!(!output.contains(&secret) && !output.contains("Personal testing notes"));
        }
        let undone = call("unlink", json!({"id":a,"other":b}));
        assert_eq!(undone["structuredContent"]["links"], json!([]), "{undone}");
        let reset = call("feedback", json!({"id":a,"vote":"reset"}));
        assert_eq!(reset["structuredContent"]["helpful"], 0, "{reset}");
    });
}

fn round_trip(call: &mut Call<'_>) {
    let saved = call(
        "save",
        json!({
            "title":"Respawn timing", "text":"Wait for CharacterAdded.", "kind":"fix", "tags":"spawn,player"
        }),
    );
    let id = saved["structuredContent"]["id"].as_str().expect("saved id");
    let found = call("search", json!({"query":"Respawn", "limit":1}));
    assert!(found["content"][0]["text"].as_str().unwrap().contains(id));
    let edited = call(
        "update",
        json!({"id":id, "text":"Reset health after spawning."}),
    );
    assert_eq!(edited["isError"], false, "{edited}");
    let detail = call("get", json!({"id":id}));
    let text = detail["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Reset health") && text.contains("Respawn timing"));
    let missing = call("get", json!({"id":"missing-id"}));
    assert_eq!(missing["isError"], true, "{missing}");
    let context = call("context", json!({}));
    assert_eq!(context["isError"], false, "{context}");
}

#[test]
fn reuse_lessons_across_games_and_keep_game_notes_isolated() {
    let home = tempfile::tempdir().unwrap();
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    std::fs::write(first.path().join("Shop.luau"), "return {}").unwrap();
    let mut isolated = vec![];
    with_server(first.path(), home.path(), false, |call| {
        for (fields, scope) in [
            (json!({"kind":"knowledge"}), "global"),
            (json!({"kind":"rule"}), "global"),
            (json!({"kind":"fix"}), "global"),
            (json!({"kind":"fix","path":"Shop.luau"}), "project"),
            (json!({"kind":"decision"}), "project"),
            (json!({"kind":"knowledge","scope":"private"}), "private"),
        ] {
            let mut args = fields;
            args["title"] = json!("Receipt validation");
            args["text"] = json!("Check purchase IDs.");
            let saved = call("save", args);
            assert_eq!(saved["structuredContent"]["scope"], scope, "{saved}");
            if scope != "global" {
                isolated.push(saved["structuredContent"]["id"].clone());
            }
        }
    });
    with_server(second.path(), home.path(), true, |call| {
        let hits = call("search", json!({"query":"receipt"}));
        let results = hits["structuredContent"]["results"].as_array().unwrap();
        assert_eq!(results.len(), 3);
        assert!(results.iter().all(|e| e["scope"] == "global"));
        for id in isolated {
            let reply = call("get", json!({"id":id}));
            assert_eq!(reply["isError"], true);
            assert_eq!(reply["structuredContent"]["code"], "not_found");
        }
    });
}

#[test]
fn context_balances_lesson_and_handoff_while_search_keeps_only_hits() {
    let game = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    with_server(game.path(), home.path(), false, |call| {
        let mut save = |kind, scope, title: &str, text| {
            let saved = call(
                "save",
                json!({"kind":kind,"scope":scope,"title":title,"text":text}),
            );
            assert_eq!(saved["isError"], false, "{saved}");
        };
        save(
            "knowledge",
            "global",
            "Cross-game lesson",
            "Use receipt IDs.",
        );
        save("handoff", "project", "Next step", "Check audio.");
        for i in 0..10 {
            save(
                "knowledge",
                "project",
                &format!("Receipt {i}"),
                "Game only.",
            );
        }
        for args in [json!({"limit":3}), json!({"query":"receipt","limit":3})] {
            let context = call("context", args);
            let entries = context["structuredContent"]["results"].as_array().unwrap();
            assert_eq!(entries.len(), 3);
            assert!(entries.iter().any(|e| e["title"] == "Cross-game lesson"));
            assert!(entries.iter().any(|e| e["title"] == "Next step"));
            assert!(entries.iter().any(|e| e["text"] == "Game only."));
        }
        let search = call("search", json!({"query":"receipt","limit":3}));
        let entries = search["structuredContent"]["results"].as_array().unwrap();
        assert_eq!(entries.len(), 3);
        assert!(entries.iter().all(|e| e["text"] == "Game only."));
    });
}
