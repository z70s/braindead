use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};

use serde_json::{Value, json};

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
    assert_eq!(tools.len(), 5);
    for name in ["context", "search", "save", "update", "get"] {
        assert!(tools.iter().any(|tool| tool["name"] == name));
    }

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
    });
    assert_eq!(game.path().read_dir().unwrap().count(), 0);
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
            assert_eq!(call("get", json!({"id":id}))["isError"], true);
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
