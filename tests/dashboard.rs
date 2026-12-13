use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Shutdown, TcpStream},
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    time::Duration,
};

struct Game(tempfile::TempDir);

fn success(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

impl Game {
    fn new() -> Self {
        let game = Self(tempfile::tempdir().unwrap());
        fs::create_dir(game.root()).unwrap();
        game.run(&["init"]);
        game
    }

    fn root(&self) -> PathBuf {
        self.0.path().join("game")
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_braindead"));
        cmd.current_dir(self.root())
            .env("BRAINDEAD_HOME", self.0.path().join("local"))
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        success(self.cmd(&all).output().unwrap())
    }

    fn save(&self, title: &str, scope: &str) -> Value {
        self.run(&[
            "save",
            "--kind",
            "decision",
            "--title",
            title,
            "--text",
            "Body <script>alert(1)</script>",
            "--scope",
            scope,
        ])
    }

    fn dashboard(&self, extra: &[&str]) -> Dashboard {
        let mut args = vec!["dashboard"];
        args.extend_from_slice(extra);
        let mut child = self
            .cmd(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let rest = line
            .trim_end()
            .strip_prefix("Braindead dashboard: http://")
            .unwrap_or_else(|| panic!("no URL in {line:?}"));
        let (host, path) = rest.split_once('/').unwrap();
        Dashboard {
            child,
            host: host.to_owned(),
            base: format!("/{}", path.trim_end_matches('/')),
        }
    }
}

struct Dashboard {
    child: Child,
    host: String,
    base: String,
}

impl Drop for Dashboard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

impl Dashboard {
    fn origin(&self) -> String {
        format!("http://{}", self.host)
    }

    fn raw(&self, request: &[u8]) -> Reply {
        let mut s = TcpStream::connect(&self.host).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        s.write_all(request).unwrap();
        s.shutdown(Shutdown::Write).unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        let lengths: Vec<usize> = head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(name, _)| name.eq_ignore_ascii_case("Content-Length"))
            .map(|(_, value)| value.trim().parse().expect("invalid Content-Length"))
            .collect();
        assert_eq!(lengths, [body.len()], "expected one exact Content-Length");
        Reply {
            status: head.split(' ').nth(1).unwrap().parse().unwrap(),
            head: head.to_ascii_lowercase(),
            body: body.to_owned(),
        }
    }

    fn get(&self, path: &str) -> Reply {
        self.raw(
            format!(
                "GET {}{path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
                self.base, self.host
            )
            .as_bytes(),
        )
    }

    fn post(&self, body: &Value, origin: &str, marker: bool) -> Reply {
        let body = body.to_string();
        self.raw(
            format!(
                "POST {}/api/update HTTP/1.1\r\nHost: {}\r\nOrigin: {origin}\r\n\
                 Content-Type: application/json\r\n{}Content-Length: {}\r\n\r\n{body}",
                self.base,
                self.host,
                if marker {
                    "X-Braindead-Dashboard: 1\r\n"
                } else {
                    ""
                },
                body.len()
            )
            .as_bytes(),
        )
    }

    fn edit(&self, body: &Value) -> Reply {
        self.post(body, &self.origin(), true)
    }
}

#[test]
fn serves_private_page_on_loopback() {
    let game = Game::new();
    let d = game.dashboard(&[]);
    assert!(d.host.starts_with("127.0.0.1:"));
    let token = d.base.trim_start_matches('/');
    assert_eq!(token.len(), 36, "expected a UUID path, got {token}");
    assert_eq!(token.as_bytes()[14], b'4', "expected UUID v4");

    let page = d.get("/");
    assert_eq!(page.status, 200);
    assert!(
        page.head
            .contains("content-security-policy: default-src 'none'")
    );
    assert!(page.head.contains("x-frame-options: deny"));
    assert!(page.head.contains("cache-control: no-store"));
    assert!(!page.body.contains("__NONCE__"));
    assert!(!page.body.contains("innerHTML"));
    // Everything ships inline. No CDN, no external script or stylesheet.
    assert!(!page.body.contains("src=\"http"));
    assert!(!page.body.contains("href=\"http"));
    assert!(!page.body.contains("@import"));

    assert_eq!(d.get("").status, 308);
    assert_eq!(d.get("/nope").status, 404);
}

#[test]
fn rejects_wrong_host_token_and_origin() {
    let game = Game::new();
    let d = game.dashboard(&[]);
    let wrong_host = format!(
        "GET {}/ HTTP/1.1\r\nHost: evil.example:{}\r\n\r\n",
        d.base,
        d.host.rsplit(':').next().unwrap()
    );
    assert_eq!(d.raw(wrong_host.as_bytes()).status, 421);
    let localhost = format!(
        "GET {}/ HTTP/1.1\r\nHost: localhost:{}\r\n\r\n",
        d.base,
        d.host.rsplit(':').next().unwrap()
    );
    assert_eq!(d.raw(localhost.as_bytes()).status, 421);
    let no_host = format!("GET {}/ HTTP/1.1\r\n\r\n", d.base);
    assert_eq!(d.raw(no_host.as_bytes()).status, 421);

    let guess = format!(
        "GET /00000000-0000-4000-8000-000000000000/ HTTP/1.1\r\nHost: {}\r\n\r\n",
        d.host
    );
    assert_eq!(d.raw(guess.as_bytes()).status, 404);
    let root = format!("GET / HTTP/1.1\r\nHost: {}\r\n\r\n", d.host);
    assert_eq!(d.raw(root.as_bytes()).status, 404);

    let cross = format!(
        "GET {}/api/entries HTTP/1.1\r\nHost: {}\r\nOrigin: http://evil.example\r\n\r\n",
        d.base, d.host
    );
    let reply = d.raw(cross.as_bytes());
    assert_eq!(reply.status, 403);
    assert!(!reply.head.contains("access-control-allow-origin"));
    let site = format!(
        "GET {}/api/entries HTTP/1.1\r\nHost: {}\r\nSec-Fetch-Site: cross-site\r\n\r\n",
        d.base, d.host
    );
    assert_eq!(d.raw(site.as_bytes()).status, 403);

    let options = format!(
        "OPTIONS {}/api/update HTTP/1.1\r\nHost: {}\r\n\r\n",
        d.base, d.host
    );
    let reply = d.raw(options.as_bytes());
    assert_eq!(reply.status, 405);
    assert!(!reply.head.contains("access-control-allow"));
}

#[test]
fn lists_entries_with_votes_links_and_stale_sources() {
    let game = Game::new();
    let a = game.save("Shop receipts", "project");
    let b = game.save("Coin grant", "project");
    let g = game.save("Reusable rule", "global");
    let (a, b) = (a["id"].as_str().unwrap(), b["id"].as_str().unwrap());
    game.run(&["link", "--id", a, "--other", b]);
    game.run(&["feedback", "--id", a, "--vote", "helpful"]);
    fs::write(game.root().join("shop.luau"), "return 1\n").unwrap();
    let linked = game.run(&[
        "save",
        "--kind",
        "fix",
        "--title",
        "Linked fix",
        "--text",
        "Check the shop",
        "--path",
        "shop.luau",
    ]);
    fs::write(game.root().join("shop.luau"), "return 2\n").unwrap();

    let d = game.dashboard(&[]);
    let reply = d.get("/api/entries");
    assert_eq!(reply.status, 200);
    assert!(reply.head.contains("application/json"));
    let data = reply.json();
    assert_eq!(data["ready"], json!(true));
    let entries = data["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 4);
    let find = |id: &str| entries.iter().find(|e| e["id"] == id).unwrap().clone();
    let first = find(a);
    assert_eq!(first["helpful"], json!(1));
    assert_eq!(first["unhelpful"], json!(0));
    assert_eq!(first["links"], json!([b]));
    // Untrusted text reaches the page as data, never as markup.
    assert_eq!(first["text"], json!("Body <script>alert(1)</script>"));
    assert!(first.get("digest").is_none());
    let fix = find(linked["id"].as_str().unwrap());
    assert_eq!(fix["source_status"], json!("changed"));
    assert!(entries.iter().any(|e| e["id"] == g["id"]));

    let scoped = game.dashboard(&["--scope", "global"]);
    let data = scoped.get("/api/entries").json();
    assert_eq!(data["scope"], json!("global"));
    let entries = data["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["id"], g["id"]);
}

#[test]
fn edits_title_and_text_only_when_current() {
    let game = Game::new();
    let saved = game.save("Old title", "project");
    let id = saved["id"].as_str().unwrap();
    let d = game.dashboard(&[]);
    let seen = d.get("/api/entries").json()["entries"][0]["updated"].clone();

    // Same-origin page requests need the marker header and exact Origin.
    let body = json!({"id": id, "updated": seen, "title": "New title"});
    assert_eq!(d.post(&body, "http://evil.example", true).status, 403);
    assert_eq!(d.post(&body, &d.origin(), false).status, 403);
    assert_eq!(
        d.edit(&json!({"id": id, "updated": seen, "path": "x"}))
            .status,
        400
    );
    assert_eq!(
        d.edit(&json!({"id": "../../etc", "updated": seen, "title": "x"}))
            .status,
        400
    );
    assert_eq!(
        d.edit(&json!({"id": "p-0000000000000000", "updated": seen, "title": "x"}))
            .status,
        404
    );
    assert_eq!(
        d.edit(&json!({"id": id, "updated": seen, "title": "bad\u{7}title"}))
            .status,
        422
    );

    let reply = d.edit(&body);
    assert_eq!(reply.status, 200, "{}", reply.body);
    let after = reply.json();
    assert_eq!(after["title"], json!("New title"));
    assert_eq!(after["text"], saved["text"]);
    assert_ne!(after["updated"], seen);
    assert_eq!(game.run(&["get", "--id", id])["title"], json!("New title"));

    // The browser still holds the old timestamp, so a second save conflicts.
    let stale = d.edit(&json!({"id": id, "updated": seen, "text": "Lost update"}));
    assert_eq!(stale.status, 409);
    assert_eq!(stale.json()["entry"]["title"], json!("New title"));
    assert_eq!(game.run(&["get", "--id", id])["text"], saved["text"]);

    // A CLI edit made while the page is open also turns into a conflict.
    let current = after["updated"].clone();
    game.run(&["update", "--id", id, "--text", "Changed in the terminal"]);
    let reply = d.edit(&json!({"id": id, "updated": current, "title": "Web"}));
    assert_eq!(reply.status, 409);
    assert_eq!(game.run(&["get", "--id", id])["title"], json!("New title"));
}

#[test]
fn unchanged_fields_keep_feedback_votes() {
    let game = Game::new();
    let saved = game.save("Voted", "project");
    let id = saved["id"].as_str().unwrap();
    game.run(&["feedback", "--id", id, "--vote", "helpful"]);
    let d = game.dashboard(&[]);
    let entry = d.get("/api/entries").json()["entries"][0].clone();
    let reply = d.edit(&json!({
        "id": id, "updated": entry["updated"], "title": "Voted", "text": entry["text"]
    }));
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json()["unchanged"], json!(true));
    assert_eq!(game.run(&["get", "--id", id])["helpful"], json!(1));
}

#[test]
fn scoped_dashboard_refuses_other_scopes() {
    let game = Game::new();
    let project = game.save("Project note", "project");
    let d = game.dashboard(&["--scope", "global"]);
    let reply = d.edit(&json!({
        "id": project["id"], "updated": project["updated"], "title": "Hijack"
    }));
    assert_eq!(reply.status, 403);
    assert_eq!(
        game.run(&["get", "--id", project["id"].as_str().unwrap()])["title"],
        json!("Project note")
    );
}

#[test]
fn bounds_requests() {
    let game = Game::new();
    let d = game.dashboard(&[]);
    let big = format!(
        "POST {}/api/update HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nX-Braindead-Dashboard: 1\r\n\
         Content-Type: application/json\r\nContent-Length: 10000000\r\n\r\n",
        d.base,
        d.host,
        d.origin()
    );
    assert_eq!(d.raw(big.as_bytes()).status, 413);
    let chunked = format!(
        "POST {}/api/update HTTP/1.1\r\nHost: {}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        d.base, d.host
    );
    assert_eq!(d.raw(chunked.as_bytes()).status, 400);
    let huge = format!(
        "GET {}/ HTTP/1.1\r\nHost: {}\r\nX-Pad: {}\r\n\r\n",
        d.base,
        d.host,
        "a".repeat(40_000)
    );
    assert_eq!(d.raw(huge.as_bytes()).status, 431);
    let twice = format!(
        "GET {}/ HTTP/1.1\r\nHost: {}\r\nHost: evil.example\r\n\r\n",
        d.base, d.host
    );
    assert_eq!(d.raw(twice.as_bytes()).status, 400);
    // The server still answers after rejecting malformed requests.
    assert_eq!(d.get("/").status, 200);
}

#[test]
fn refuses_project_scope_before_init() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_braindead"))
        .current_dir(dir.path())
        .env("BRAINDEAD_HOME", dir.path().join("local"))
        .args(["dashboard", "--scope", "project"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stdout).contains("http://"));
}
