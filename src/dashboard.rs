//! Offline memory dashboard served on a private loopback address.
//!
//! The server binds an ephemeral port on 127.0.0.1 and only answers under a
//! random per-launch path. It checks the exact Host header to defeat DNS
//! rebinding, rejects cross-origin requests, never runs a shell and never
//! opens a browser. The page renders every note as text, never as markup.

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::store::Store;

const PAGE: &str = include_str!("dashboard.html");
const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;
const MAX_CONNECTIONS: usize = 32;
const TIMEOUT: Duration = Duration::from_secs(10);

fn timeline_params(params: &str) -> anyhow::Result<(Option<String>, usize, usize)> {
    use crate::intel::architecture::decode;
    let (mut query, mut limit, mut offset) = (None, None, None);
    for pair in params.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("Expected key=value"))?;
        let value = decode(value)?;
        match decode(key)?.as_str() {
            "query" if query.is_none() && value.len() <= 1024 => query = Some(value),
            "limit" if limit.is_none() => limit = Some(value.parse::<usize>()?),
            "offset" if offset.is_none() => offset = Some(value.parse::<usize>()?),
            _ => anyhow::bail!("Invalid or repeated parameter"),
        }
    }
    let limit = limit.unwrap_or(50);
    anyhow::ensure!((1..=100).contains(&limit), "Use limit 1..100");
    Ok((query, limit, offset.unwrap_or_default()))
}

pub fn run(store: &Store, scope: Option<&str>) -> Result<()> {
    // Fail before listening when the scope is unknown or not initialized.
    store.all(scope)?;
    let listener =
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).context("Cannot listen on localhost")?;
    let server = Server::new(store, scope, listener.local_addr()?.port());
    let mut out = std::io::stdout().lock();
    // A launcher may close its pipe as soon as it reads this one line.
    writeln!(out, "Braindead dashboard: {}", server.url())?;
    out.flush()?;
    drop(out);
    server.serve(&listener);
    Ok(())
}

struct Server<'a> {
    store: &'a Store,
    scope: Option<&'a str>,
    host: String,
    origin: String,
    base: String,
    nonce: String,
    // Serializes the stale check and write for edits from this dashboard.
    edits: Mutex<()>,
}

struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

struct Response {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    csp: String,
    location: Option<String>,
}

impl Response {
    fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            content_type: "application/json; charset=utf-8",
            body: value.to_string().into_bytes(),
            csp: "default-src 'none'; frame-ancestors 'none'".into(),
            location: None,
        }
    }

    fn error(status: u16, message: &str) -> Self {
        Self::json(status, &json!({ "error": message }))
    }

    fn write(&self, stream: &mut TcpStream) -> std::io::Result<()> {
        let reason = match self.status {
            200 => "OK",
            308 => "Permanent Redirect",
            400 => "Bad Request",
            403 => "Forbidden",
            404 => "Not Found",
            405 => "Method Not Allowed",
            409 => "Conflict",
            413 => "Content Too Large",
            415 => "Unsupported Media Type",
            421 => "Misdirected Request",
            422 => "Unprocessable Content",
            431 => "Request Header Fields Too Large",
            503 => "Service Unavailable",
            _ => "Internal Server Error",
        };
        let mut head = format!(
            "HTTP/1.1 {} {reason}\r\n\
             Content-Type: {}\r\n\
             Content-Length: {}\r\n\
             Content-Security-Policy: {}\r\n\
             Cache-Control: no-store\r\n\
             X-Content-Type-Options: nosniff\r\n\
             X-Frame-Options: DENY\r\n\
             Referrer-Policy: no-referrer\r\n\
             Cross-Origin-Opener-Policy: same-origin\r\n\
             Cross-Origin-Resource-Policy: same-origin\r\n\
             Connection: close\r\n",
            self.status,
            self.content_type,
            self.body.len(),
            self.csp
        );
        if self.status == 405 {
            head.push_str("Allow: GET, POST\r\n");
        }
        if let Some(location) = &self.location {
            head.push_str(&format!("Location: {location}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())?;
        stream.write_all(&self.body)?;
        stream.flush()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    id: String,
    updated: String,
    title: Option<String>,
    text: Option<String>,
}

fn same(a: &[u8], b: &[u8]) -> bool {
    // Constant time for equal lengths, so the secret path cannot be guessed
    // byte by byte from response timing.
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn read_request(stream: &mut TcpStream) -> Result<Request, Response> {
    let bad = |message: &str| Response::error(400, message);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(i) = find(&buf, b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return Err(Response::error(431, "Request headers too large"));
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return Err(bad("Incomplete request")),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    if end > MAX_HEAD {
        return Err(Response::error(431, "Request headers too large"));
    }
    let head = std::str::from_utf8(&buf[..end]).map_err(|_| bad("Invalid request"))?;
    let mut lines = head.split("\r\n");
    let mut parts = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad("Invalid request line"));
    };
    if !matches!(version, "HTTP/1.1" | "HTTP/1.0") || !target.starts_with('/') {
        return Err(bad("Invalid request line"));
    }
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':').ok_or_else(|| bad("Invalid header"))?;
        let name = name.to_ascii_lowercase();
        if name.is_empty() || name.contains(|c: char| c.is_whitespace()) {
            return Err(bad("Invalid header"));
        }
        // Repeated framing or routing headers are a smuggling signal.
        if matches!(name.as_str(), "host" | "content-length" | "origin")
            && headers.iter().any(|(k, _)| *k == name)
        {
            return Err(bad("Duplicate header"));
        }
        headers.push((name, value.trim().to_owned()));
    }
    let mut request = Request {
        method: method.to_owned(),
        target: target.to_owned(),
        headers,
        body: Vec::new(),
    };
    if request.header("transfer-encoding").is_some() {
        return Err(bad("Chunked bodies are not supported"));
    }
    let length = match request.header("content-length") {
        None => 0,
        Some(v) => v
            .parse::<usize>()
            .map_err(|_| bad("Invalid Content-Length"))?,
    };
    if length > MAX_BODY {
        return Err(Response::error(413, "Request body too large"));
    }
    let mut body = buf[end + 4..].to_vec();
    if body.len() > length {
        return Err(bad("Unexpected data after body"));
    }
    let missing = length - body.len();
    if missing > 0 {
        let mut rest = Vec::with_capacity(missing);
        stream
            .take(missing as u64)
            .read_to_end(&mut rest)
            .map_err(|_| bad("Incomplete body"))?;
        if rest.len() != missing {
            return Err(bad("Incomplete body"));
        }
        body.extend_from_slice(&rest);
    }
    request.body = body;
    Ok(request)
}

struct Slot<'a>(&'a AtomicUsize);
impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl<'a> Server<'a> {
    fn new(store: &'a Store, scope: Option<&'a str>, port: u16) -> Self {
        let host = format!("127.0.0.1:{port}");
        Self {
            store,
            scope,
            origin: format!("http://{host}"),
            host,
            base: format!("/{}", uuid::Uuid::new_v4()),
            nonce: uuid::Uuid::new_v4().simple().to_string(),
            edits: Mutex::new(()),
        }
    }

    fn url(&self) -> String {
        format!("{}{}/", self.origin, self.base)
    }

    fn serve(&self, listener: &TcpListener) {
        let active = AtomicUsize::new(0);
        std::thread::scope(|threads| {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    // Back off when the system runs out of sockets.
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                };
                let slot = Slot(&active);
                if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                    let _ = stream.set_write_timeout(Some(TIMEOUT));
                    let _ = Response::error(503, "Too many connections").write(&mut stream);
                    continue;
                }
                threads.spawn(move || {
                    let _slot = slot;
                    self.connection(stream);
                });
            }
        });
    }

    fn connection(&self, mut stream: TcpStream) {
        if stream.set_read_timeout(Some(TIMEOUT)).is_err()
            || stream.set_write_timeout(Some(TIMEOUT)).is_err()
        {
            return;
        }
        let response = match read_request(&mut stream) {
            Ok(request) => self.route(&request),
            Err(response) => response,
        };
        let _ = response.write(&mut stream);
        let _ = stream.shutdown(std::net::Shutdown::Write);
        // Closing with unread input sends a reset that can destroy the
        // response, so briefly discard what a rejected client still sends.
        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
        let _ = std::io::copy(&mut (&stream).take(1 << 20), &mut std::io::sink());
    }

    fn route(&self, req: &Request) -> Response {
        // An exact Host stops DNS rebinding from other sites.
        if req.header("host") != Some(self.host.as_str()) {
            return Response::error(421, "Unexpected Host header");
        }
        if req.header("origin").is_some_and(|o| o != self.origin)
            || req
                .header("sec-fetch-site")
                .is_some_and(|s| !matches!(s, "same-origin" | "none"))
        {
            return Response::error(403, "Cross-origin requests are not allowed");
        }
        let target = req.target.as_bytes();
        let base = self.base.as_bytes();
        if target.len() < base.len() || !same(&target[..base.len()], base) {
            return Response::error(404, "Not found");
        }
        let rest = &req.target[self.base.len()..];
        let path = rest.split_once('?').map_or(rest, |(p, _)| p);
        match (req.method.as_str(), path) {
            ("GET", "") => Response {
                location: Some(format!("{}/", self.base)),
                ..Response::error(308, "Moved")
            },
            ("GET", "/") => self.page(),
            ("GET", "/api/entries") => self.entries(),
            ("GET", "/api/timeline") => {
                if !matches!(self.scope, None | Some("private")) || !self.store.ready() {
                    return Response::error(403, "Timeline requires a private game workspace");
                }
                let params = rest.split_once('?').map_or("", |(_, q)| q);
                match timeline_params(params).and_then(|(q, limit, offset)| {
                    crate::intel::observations::timeline(self.store, q.as_deref(), limit, offset)
                }) {
                    Ok(value) => Response::json(200, &value),
                    Err(err) => Response::error(400, &err.to_string()),
                }
            }
            ("GET", "/api/architecture") => {
                if !matches!(self.scope, None | Some("project")) || !self.store.ready() {
                    return Response::error(403, "Architecture requires an initialized project");
                }
                let params = rest.split_once('?').map_or("", |(_, q)| q);
                match crate::intel::architecture::view(self.store, self.scope, params) {
                    Ok(value) => Response::json(200, &value),
                    Err(err) => Response::error(400, &err.to_string()),
                }
            }
            ("POST", "/api/update") => self.update(req),
            (
                _,
                "" | "/" | "/api/entries" | "/api/update" | "/api/architecture" | "/api/timeline",
            ) => Response::error(405, "Method not allowed"),
            _ => Response::error(404, "Not found"),
        }
    }

    fn page(&self) -> Response {
        let n = &self.nonce;
        Response {
            status: 200,
            content_type: "text/html; charset=utf-8",
            body: PAGE
                .replace("__NONCE__", n)
                .replace(
                    "__BRAINDEAD_LOGO__",
                    include_str!("../assets/astra/logo.svg"),
                )
                .into_bytes(),
            csp: format!(
                "default-src 'none'; script-src 'nonce-{n}'; style-src 'nonce-{n}'; \
                 connect-src 'self'; img-src 'self' data:; base-uri 'none'; \
                 form-action 'none'; frame-ancestors 'none'"
            ),
            location: None,
        }
    }

    fn entries(&self) -> Response {
        match self.store.all(self.scope) {
            Ok((entries, warnings)) => Response::json(
                200,
                &json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "root": crate::display_root(&self.store.root),
                    "ready": self.store.ready(),
                    "scope": self.scope,
                    "editable": true,
                    "entries": entries
                        .iter()
                        .map(|e| e.view(&self.store.root, 8000))
                        .collect::<Vec<_>>(),
                    "warnings": warnings,
                }),
            ),
            Err(e) => Response::error(500, &format!("{e:#}")),
        }
    }

    fn update(&self, req: &Request) -> Response {
        // A JSON body and a custom header force a CORS preflight, which this
        // server never grants. The Origin must also match exactly.
        if req.header("origin") != Some(self.origin.as_str())
            || req.header("x-braindead-dashboard") != Some("1")
        {
            return Response::error(403, "Edits must come from the dashboard page");
        }
        if !req
            .header("content-type")
            .is_some_and(|t| t.split(';').next().unwrap_or_default().trim() == "application/json")
        {
            return Response::error(415, "Send JSON");
        }
        let edit: Edit = match serde_json::from_slice(&req.body) {
            Ok(edit) => edit,
            Err(e) => return Response::error(400, &format!("Invalid edit: {e}")),
        };
        if edit.id.len() > 32
            || !edit
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Response::error(400, "Invalid memory id");
        }
        let _guard = self.edits.lock().unwrap_or_else(|e| e.into_inner());
        let current = match self.store.read(&edit.id) {
            Ok(e) => e,
            Err(_) => return Response::error(404, "Memory not found"),
        };
        if self.scope.is_some_and(|s| s != current.scope) {
            return Response::error(403, "This dashboard does not show that scope");
        }
        if current.updated != edit.updated {
            return Response::json(
                409,
                &json!({
                    "error": "This memory changed since you opened it. Reload and edit again.",
                    "entry": current.view(&self.store.root, 8000),
                }),
            );
        }
        // Send only changed fields, so an unchanged field never resets votes.
        let title = edit.title.filter(|t| t.trim() != current.title);
        let text = edit.text.filter(|t| t.trim() != current.text);
        if title.is_none() && text.is_none() {
            let mut view = current.view(&self.store.root, 8000);
            view["unchanged"] = json!(true);
            return Response::json(200, &view);
        }
        let input = crate::Args {
            id: Some(edit.id),
            expected_updated: Some(edit.updated),
            title,
            text,
            ..Default::default()
        };
        match self.store.write(&input, true) {
            Ok(_) => match self.store.read(input.id.as_deref().unwrap_or_default()) {
                Ok(e) => Response::json(200, &e.view(&self.store.root, 8000)),
                Err(e) => Response::error(500, &format!("{e:#}")),
            },
            // The store repeats the stale check under its scope lock, so a CLI
            // or agent write after our check still ends as a conflict.
            Err(e) => match self.store.read(input.id.as_deref().unwrap_or_default()) {
                Ok(now) if input.expected_updated.as_ref() != Some(&now.updated) => Response::json(
                    409,
                    &json!({
                        "error": "This memory changed since you opened it. Reload and edit again.",
                        "entry": now.view(&self.store.root, 8000),
                    }),
                ),
                _ => Response::error(422, &format!("{e:#}")),
            },
        }
    }
}
