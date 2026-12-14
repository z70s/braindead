//! Runtime traces recorded by the optional `Trace.luau` module.
//!
//! Input is untrusted JSON: a Renium `--output-mode json` result, a `co` result or a
//! bare trace payload. Only payloads tagged `braindead.trace` v1 and console messages
//! with the `[braindead.trace] ` marker are read; every other string in the report is
//! ignored and never stored. Each event is rebuilt from an allowlist, so payloads,
//! argument values, raw log text and long digit or hex runs (user, asset, job IDs)
//! cannot reach storage. Nothing here runs a process, Luau or shell code.
//! See runtime.md for the recording path, the data format and the limits.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::HashSet,
    fs::{self, File, Metadata, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Component, Path},
};
use tempfile::NamedTempFile;

pub const FORMAT: &str = "braindead.trace";
pub const MARKER: &str = "[braindead.trace] ";
const STORE_FORMAT: &str = "braindead.runtime";
const STORE_FILE: &str = "runtime-v1.json";
const LOCK_FILE: &str = ".runtime.lock";

/// Report walk: nodes visited, nesting depth, payloads and size of one embedded JSON string.
const MAX_NODES: usize = 250_000;
const MAX_DEPTH: usize = 32;
const MAX_PAYLOADS: usize = 256;
const MAX_EMBEDDED: usize = 2 * 1024 * 1024;
/// Events read per report (accepted or not) and kept per run.
const MAX_INPUT_EVENTS: usize = 20_000;
const MAX_RUN_EVENTS: usize = 10_000;
/// Store bounds: oldest runs are evicted first.
const MAX_RUNS: usize = 50;
const MAX_STORED_EVENTS: usize = 50_000;
const MAX_FILE: u64 = 16 * 1024 * 1024;
/// One run may span at most 24 hours of server time.
const MAX_SPAN_MS: f64 = 86_400_000.0;
/// `GetServerTimeNow()` in milliseconds; anything outside is not a server clock.
const MAX_CLOCK_MS: f64 = 1.0e13;
const MAX_SEQ: u64 = 1 << 53;
const MAX_LABEL: usize = 64;
const MAX_LIMIT: usize = 500;
const MAX_QUERY_TOKENS: usize = 8;

const VIA: &[&str] = &["RemoteEvent", "UnreliableRemoteEvent", "RemoteFunction"];
const REMOTE_ACTIONS: &[&str] = &["fire", "receive", "invoke", "return", "error"];
const STATE_ACTIONS: &[&str] = &["property", "attribute"];
// typeof() names; anything else is stored as "other".
const VALUE_TYPES: &[&str] = &[
    "nil",
    "boolean",
    "number",
    "string",
    "table",
    "buffer",
    "EnumItem",
    "Instance",
    "Vector2",
    "Vector3",
    "CFrame",
    "Color3",
    "BrickColor",
    "UDim",
    "UDim2",
    "Rect",
    "NumberRange",
    "NumberSequence",
    "ColorSequence",
    "Font",
    "Content",
    "other",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    ms: u64,
    side: String,
    kind: String,
    name: String,
    action: String,
    seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    argc: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prop: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vt: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sources {
    payload: u64,
    console: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Run {
    run: u64,
    imported_at: String,
    digest: String,
    reported_dropped: u64,
    sources: Sources,
    warnings: Vec<String>,
    events: Vec<Event>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Stored {
    format: String,
    v: u32,
    next_run: u64,
    runs: Vec<Run>,
}

impl Default for Stored {
    fn default() -> Self {
        Self {
            format: STORE_FORMAT.into(),
            v: 1,
            next_run: 1,
            runs: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------- sanitizing

/// Keep `[A-Za-z0-9_.:/#-]` and turn every other character into `_`, mask IDs in each
/// `[A-Za-z0-9-]` word (see `mask`), collapse repeated `_`, trim `_` at both ends and
/// cut to `MAX_LABEL` characters. Returns None when nothing is left.
fn label(raw: &str) -> Option<String> {
    // Cutting can expose a new hex word, so repeat until stable; each pass only shrinks.
    let mut current = pass(raw);
    for _ in 0..4 {
        let next = pass(&current);
        if next == current {
            break;
        }
        current = next;
    }
    (!current.is_empty() && pass(&current) == current).then_some(current)
}

fn pass(raw: &str) -> String {
    let mapped: String = raw
        .chars()
        .take(MAX_LABEL * 4)
        .map(|c| {
            if c.is_ascii_alphanumeric() || "_.:/-#".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut out = String::new();
    let mut word = String::new();
    for c in mapped.chars() {
        if c.is_ascii_alphanumeric() || c == '-' {
            word.push(c);
            continue;
        }
        mask(&mut word, &mut out);
        if !(c == '_' && out.ends_with('_')) {
            out.push(c);
        }
    }
    mask(&mut word, &mut out);
    let cut: String = out.trim_matches('_').chars().take(MAX_LABEL).collect();
    cut.trim_matches('_').to_owned()
}

/// Mask one word of `[A-Za-z0-9-]`. A word that is hex once `-` is removed, at least
/// 8 long and has a digit (a GUID or hash) becomes `#`; otherwise each `-` part keeps
/// its letters and short digit runs, and runs of 5+ digits become `#`.
fn mask(word: &mut String, out: &mut String) {
    let compact: String = word.chars().filter(|c| *c != '-').collect();
    if compact.len() >= 8
        && compact.bytes().all(|b| b.is_ascii_hexdigit())
        && compact.bytes().any(|b| b.is_ascii_digit())
    {
        out.push('#');
        word.clear();
        return;
    }
    for (i, part) in word.split('-').enumerate() {
        if i > 0 {
            out.push('-');
        }
        let hex = part.len() >= 8
            && part.bytes().all(|b| b.is_ascii_hexdigit())
            && part.bytes().any(|b| b.is_ascii_digit());
        if hex {
            out.push('#');
            continue;
        }
        let mut digits = String::new();
        for c in part.chars() {
            if c.is_ascii_digit() {
                digits.push(c);
                continue;
            }
            out.push_str(if digits.len() >= 5 { "#" } else { &digits });
            digits.clear();
            out.push(c);
        }
        out.push_str(if digits.len() >= 5 { "#" } else { &digits });
    }
    word.clear();
}

fn one_of(value: &Value, allowed: &[&str]) -> Option<String> {
    let s = value.as_str()?;
    allowed.iter().find(|a| **a == s).map(|a| (*a).to_owned())
}

fn side_of(value: &Value) -> Option<String> {
    one_of(value, &["server", "client"])
}

fn kind_of(value: &Value) -> Option<&'static str> {
    match value.as_str()? {
        "r" | "remote" => Some("remote"),
        "s" | "state" => Some("state"),
        "m" | "marker" => Some("marker"),
        _ => None,
    }
}

/// An event before `ms` is made relative to the start of its run.
struct Raw {
    t: f64,
    event: Event,
}

#[derive(Default)]
struct Scan {
    raws: Vec<Raw>,
    seen: HashSet<(String, u64, u64)>,
    nodes: usize,
    payloads: usize,
    read: usize,
    duplicates: u64,
    dropped: u64,
    sources: Sources,
    rejected: std::collections::BTreeMap<&'static str, u64>,
    warnings: std::collections::BTreeSet<&'static str>,
}

impl Scan {
    fn reject(&mut self, reason: &'static str) {
        *self.rejected.entry(reason).or_default() += 1;
    }

    /// Rebuild one `[seq, ms, kind, name, action, detail?]` record.
    fn event(&mut self, side: &str, record: &Value, console: bool) {
        if self.read >= MAX_INPUT_EVENTS {
            self.warnings.insert("input event limit reached");
            return self.reject("limit");
        }
        self.read += 1;
        let Some(fields) = record.as_array().filter(|a| (5..=6).contains(&a.len())) else {
            return self.reject("shape");
        };
        let Some(seq) = fields[0].as_u64().filter(|n| *n < MAX_SEQ) else {
            return self.reject("shape");
        };
        let Some(t) = fields[1]
            .as_f64()
            .filter(|t| t.is_finite() && *t >= 0.0 && *t < MAX_CLOCK_MS)
        else {
            return self.reject("time");
        };
        let Some(kind) = kind_of(&fields[2]) else {
            return self.reject("kind");
        };
        let Some(name) = fields[3].as_str().and_then(label) else {
            return self.reject("name");
        };
        let none = Value::Null;
        let detail = fields.get(5).unwrap_or(&none);
        if !(detail.is_null() || detail.is_object()) {
            return self.reject("detail");
        }
        let mut event = Event {
            ms: 0,
            side: side.to_owned(),
            kind: kind.to_owned(),
            name,
            action: String::new(),
            seq,
            dir: None,
            via: None,
            argc: None,
            prop: None,
            vt: None,
        };
        let action = match kind {
            "remote" => one_of(&fields[4], REMOTE_ACTIONS),
            "state" => one_of(&fields[4], STATE_ACTIONS),
            _ => fields[4].as_str().and_then(label),
        };
        let Some(action) = action else {
            return self.reject("action");
        };
        event.action = action;
        match kind {
            "remote" => {
                event.dir = one_of(&detail["d"], &["c2s", "s2c"]);
                event.via = one_of(&detail["via"], VIA);
                if event.dir.is_none() || event.via.is_none() {
                    return self.reject("detail");
                }
                if !detail["n"].is_null() {
                    let Some(n) = detail["n"].as_u64().and_then(|n| u8::try_from(n).ok()) else {
                        return self.reject("detail");
                    };
                    event.argc = Some(n);
                }
            }
            "state" => {
                let Some(prop) = detail["p"].as_str().and_then(label) else {
                    return self.reject("detail");
                };
                event.prop = Some(prop);
                if !detail["vt"].is_null() {
                    event.vt =
                        Some(one_of(&detail["vt"], VALUE_TYPES).unwrap_or_else(|| "other".into()));
                }
            }
            _ => {}
        }
        // The same event may arrive both as a result and as a console line.
        if !self
            .seen
            .insert((event.side.clone(), event.seq, t.to_bits()))
        {
            self.duplicates += 1;
            return;
        }
        if console {
            self.sources.console += 1;
        } else {
            self.sources.payload += 1;
        }
        self.raws.push(Raw { t, event });
    }

    fn payload(&mut self, payload: &Map<String, Value>, console: bool) {
        if self.payloads >= MAX_PAYLOADS {
            self.warnings.insert("payload limit reached");
            return self.reject("limit");
        }
        self.payloads += 1;
        if payload.get("v").and_then(Value::as_u64) != Some(1) {
            self.warnings.insert("unsupported trace version");
            return self.reject("version");
        }
        let Some(side) = payload.get("side").and_then(side_of) else {
            return self.reject("side");
        };
        if let Some(n) = payload.get("dropped").and_then(Value::as_u64) {
            self.dropped = self.dropped.saturating_add(n.min(MAX_SEQ));
        }
        if payload.get("more").and_then(Value::as_bool) == Some(true) {
            self.warnings.insert("trace export has more pages");
        }
        let Some(events) = payload.get("events").and_then(Value::as_array) else {
            return self.reject("shape");
        };
        for record in events {
            self.event(&side, record, console);
        }
    }

    /// Parse JSON at the start of `text`; text after the value is ignored.
    fn embedded(&mut self, text: &str, console: bool) {
        if text.len() > MAX_EMBEDDED {
            return self.reject("size");
        }
        let mut stream = serde_json::Deserializer::from_str(text).into_iter::<Value>();
        match stream.next() {
            Some(Ok(Value::Object(map)))
                if map.get("format").and_then(Value::as_str) == Some(FORMAT) =>
            {
                let rest = text[stream.byte_offset()..].trim();
                // Renium text output folds repeats as " (xN)" and near repeats as " (+N similar)".
                if rest.starts_with("(x") || rest.contains("similar)") {
                    self.warnings
                        .insert("console lines were folded; some events may be missing");
                }
                self.payload(&map, console)
            }
            _ => self.reject("unparsable"),
        }
    }

    fn walk(&mut self, value: &Value, depth: usize) -> Result<()> {
        self.nodes += 1;
        ensure!(
            self.nodes <= MAX_NODES,
            "Report has more than {MAX_NODES} JSON values"
        );
        ensure!(
            depth <= MAX_DEPTH,
            "Report is nested deeper than {MAX_DEPTH} levels"
        );
        match value {
            Value::Object(map) => {
                if map.get("format").and_then(Value::as_str) == Some(FORMAT) {
                    self.payload(map, false);
                    return Ok(());
                }
                if map.contains_key("_truncated") {
                    self.warnings.insert("Renium truncated a returned table");
                }
                for child in map.values() {
                    self.walk(child, depth + 1)?;
                }
            }
            Value::Array(items) => {
                for child in items {
                    self.walk(child, depth + 1)?;
                }
            }
            Value::String(text) => {
                if let Some(at) = text.find(MARKER) {
                    self.embedded(&text[at + MARKER.len()..], true);
                } else if text.trim_start().starts_with('{') && text.contains(FORMAT) {
                    self.embedded(text.trim_start(), false);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- storage

fn linked(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT also covers junctions.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

/// Validate `dir` without following links. Creates it only when `create` is set.
/// Returns false when it does not exist and was not created.
fn storage_dir(dir: &Path, create: bool) -> Result<bool> {
    ensure!(dir.is_absolute(), "Runtime storage path must be absolute");
    ensure!(
        !dir.components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir)),
        "Runtime storage path must not contain . or .."
    );
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            ensure!(
                meta.is_dir() && !linked(&meta),
                "Unsafe runtime storage directory"
            );
            return Ok(true);
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    if !create {
        return Ok(false);
    }
    // The nearest existing ancestor must be a real directory, not a link.
    let ancestor = dir
        .ancestors()
        .skip(1)
        .find(|p| fs::symlink_metadata(p).is_ok())
        .context("No existing ancestor for runtime storage")?;
    let meta = fs::symlink_metadata(ancestor)?;
    ensure!(
        meta.is_dir() && !linked(&meta),
        "Unsafe runtime storage ancestor"
    );
    fs::create_dir_all(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    ensure!(
        meta.is_dir() && !linked(&meta),
        "Unsafe runtime storage directory"
    );
    Ok(true)
}

/// A storage file must be absent or a plain file.
fn plain_file(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_file() && !linked(&meta),
                "Refusing linked or special runtime file"
            );
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn lock(dir: &Path) -> Result<File> {
    let path = dir.join(LOCK_FILE);
    plain_file(&path)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    file.lock()?;
    Ok(file)
}

fn valid_stored(e: &Event) -> bool {
    let kind_ok = match e.kind.as_str() {
        "remote" => {
            REMOTE_ACTIONS.contains(&e.action.as_str())
                && matches!(e.dir.as_deref(), Some("c2s" | "s2c"))
                && e.via.as_deref().is_some_and(|v| VIA.contains(&v))
                && e.prop.is_none()
                && e.vt.is_none()
        }
        "state" => {
            STATE_ACTIONS.contains(&e.action.as_str())
                && e.prop
                    .as_deref()
                    .is_some_and(|p| label(p).as_deref() == Some(p))
                && e.vt.as_deref().is_none_or(|v| VALUE_TYPES.contains(&v))
                && e.dir.is_none()
                && e.via.is_none()
                && e.argc.is_none()
        }
        "marker" => {
            label(&e.action).as_deref() == Some(e.action.as_str())
                && e.dir.is_none()
                && e.via.is_none()
                && e.argc.is_none()
                && e.prop.is_none()
                && e.vt.is_none()
        }
        _ => false,
    };
    kind_ok
        && matches!(e.side.as_str(), "server" | "client")
        && label(&e.name).as_deref() == Some(e.name.as_str())
        && e.seq < MAX_SEQ
        && (e.ms as f64) <= MAX_SPAN_MS
}

fn load(dir: &Path) -> Result<Stored> {
    let path = dir.join(STORE_FILE);
    if !plain_file(&path)? {
        return Ok(Stored::default());
    }
    let mut body = Vec::new();
    File::open(&path)?
        .take(MAX_FILE + 1)
        .read_to_end(&mut body)?;
    ensure!(
        body.len() as u64 <= MAX_FILE,
        "Runtime store exceeds {MAX_FILE} bytes"
    );
    let stored: Stored = serde_json::from_slice(&body).context("Runtime store is corrupt")?;
    ensure!(
        stored.format == STORE_FORMAT && stored.v == 1,
        "Unsupported runtime store"
    );
    let mut total = 0;
    for run in &stored.runs {
        total += run.events.len();
        ensure!(
            run.run < stored.next_run
                && run.events.len() <= MAX_RUN_EVENTS
                && run.digest.len() == 64
                && run.digest.bytes().all(|b| b.is_ascii_hexdigit())
                && run.warnings.len() <= 16
                && run.events.iter().all(valid_stored),
            "Runtime store contains an invalid run"
        );
    }
    ensure!(
        stored.runs.len() <= MAX_RUNS && total <= MAX_STORED_EVENTS,
        "Runtime store exceeds its limits"
    );
    Ok(stored)
}

fn save(dir: &Path, stored: &Stored) -> Result<()> {
    let body = serde_json::to_vec(stored)?;
    ensure!(
        body.len() as u64 <= MAX_FILE,
        "Runtime store would exceed {MAX_FILE} bytes"
    );
    plain_file(&dir.join(STORE_FILE))?;
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(&body)?;
    temp.as_file().sync_all()?;
    temp.persist(dir.join(STORE_FILE))?;
    Ok(())
}

// ---------------------------------------------------------------- public API

/// Extract trace events from `report` and store them as one new run in `dir`.
/// Storage is created only when at least one event is accepted.
pub fn ingest(dir: &Path, report: &Value) -> Result<Value> {
    let mut scan = Scan::default();
    scan.walk(report, 0)?;
    if scan.payloads == 0 {
        scan.warnings
            .insert("no braindead.trace payload or marked console entry found");
    }
    // Order by server time, then side and sequence; measure from the earliest event.
    scan.raws.sort_by(|a, b| {
        a.t.total_cmp(&b.t)
            .then_with(|| a.event.side.cmp(&b.event.side))
            .then_with(|| a.event.seq.cmp(&b.event.seq))
    });
    let start = scan.raws.first().map(|r| r.t).unwrap_or(0.0);
    let mut events = Vec::new();
    for raw in std::mem::take(&mut scan.raws) {
        let offset = (raw.t - start).round();
        if offset > MAX_SPAN_MS {
            scan.reject("time");
            continue;
        }
        if events.len() >= MAX_RUN_EVENTS {
            scan.warnings.insert("run event limit reached");
            scan.reject("limit");
            continue;
        }
        events.push(Event {
            ms: offset as u64,
            ..raw.event
        });
    }
    let rejected: Map<String, Value> = scan
        .rejected
        .iter()
        .map(|(k, v)| ((*k).to_owned(), json!(v)))
        .collect();
    let warnings: Vec<String> = scan.warnings.iter().map(|w| (*w).to_owned()).collect();
    let mut result = json!({
        "run": null,
        "imported": 0,
        "duplicates": scan.duplicates,
        "rejected": rejected,
        "reportedDropped": scan.dropped,
        "sources": scan.sources,
        "warnings": warnings,
    });
    if events.is_empty() {
        return Ok(result);
    }
    let digest = blake3::hash(&serde_json::to_vec(&events)?)
        .to_hex()
        .to_string();
    storage_dir(dir, true)?;
    let _lock = lock(dir)?;
    let mut stored = load(dir)?;
    if let Some(prior) = stored.runs.iter().find(|r| r.digest == digest) {
        result["duplicateOf"] = json!(prior.run);
        result["totalEvents"] = json!(stored.runs.iter().map(|r| r.events.len()).sum::<usize>());
        return Ok(result);
    }
    let run = stored.next_run;
    stored.next_run += 1;
    let imported = events.len();
    stored.runs.push(Run {
        run,
        imported_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        digest,
        reported_dropped: scan.dropped,
        sources: scan.sources.clone(),
        warnings: warnings.clone(),
        events,
    });
    let mut evicted = 0;
    while stored.runs.len() > MAX_RUNS
        || stored.runs.iter().map(|r| r.events.len()).sum::<usize>() > MAX_STORED_EVENTS
    {
        stored.runs.remove(0);
        evicted += 1;
    }
    save(dir, &stored)?;
    result["run"] = json!(run);
    result["imported"] = json!(imported);
    result["evictedRuns"] = json!(evicted);
    result["totalEvents"] = json!(stored.runs.iter().map(|r| r.events.len()).sum::<usize>());
    Ok(result)
}

enum Filter {
    Side(String),
    Kind(String),
    Run(u64),
    Name(String),
    Action(String),
    Text(String),
}

fn parse_query(query: Option<&str>) -> Result<Vec<Filter>> {
    let Some(query) = query else {
        return Ok(Vec::new());
    };
    let tokens: Vec<&str> = query.split_whitespace().collect();
    ensure!(
        tokens.len() <= MAX_QUERY_TOKENS,
        "Use at most {MAX_QUERY_TOKENS} query terms"
    );
    let mut filters = Vec::new();
    for token in tokens {
        ensure!(token.len() <= 2 * MAX_LABEL, "Query term is too long");
        let lower = token.to_ascii_lowercase();
        let filter = match lower.split_once(':') {
            Some(("side", v)) => {
                ensure!(
                    matches!(v, "server" | "client"),
                    "side must be server or client"
                );
                Filter::Side(v.into())
            }
            Some(("kind", v)) => {
                ensure!(
                    matches!(v, "remote" | "state" | "marker"),
                    "kind must be remote, state or marker"
                );
                Filter::Kind(v.into())
            }
            Some(("run", v)) => Filter::Run(v.parse().context("run must be a number")?),
            Some(("name", v)) => Filter::Name(v.into()),
            Some(("action", v)) => Filter::Action(v.into()),
            _ => Filter::Text(lower),
        };
        filters.push(filter);
    }
    Ok(filters)
}

fn matches(run: u64, e: &Event, filters: &[Filter]) -> bool {
    filters.iter().all(|f| match f {
        Filter::Side(s) => e.side == *s,
        Filter::Kind(k) => e.kind == *k,
        Filter::Run(r) => run == *r,
        Filter::Name(n) => e.name.eq_ignore_ascii_case(n),
        Filter::Action(a) => e.action.eq_ignore_ascii_case(a),
        Filter::Text(t) => [Some(&e.name), Some(&e.action), e.prop.as_ref()]
            .into_iter()
            .flatten()
            .any(|s| s.to_ascii_lowercase().contains(t.as_str())),
    })
}

/// Return stored events oldest run first, each run ordered by `ms`, side and `seq`.
/// Never creates storage. `limit` is capped at 500; 0 returns only the counts.
pub fn timeline(dir: &Path, query: Option<&str>, limit: usize, offset: usize) -> Result<Value> {
    let filters = parse_query(query)?;
    let limit = limit.min(MAX_LIMIT);
    let stored = if storage_dir(dir, false)? {
        load(dir)?
    } else {
        Stored::default()
    };
    let mut total = 0usize;
    let mut events = Vec::new();
    for run in &stored.runs {
        for e in run.events.iter().filter(|e| matches(run.run, e, &filters)) {
            if total >= offset && events.len() < limit {
                let mut item = serde_json::to_value(e)?;
                item["run"] = json!(run.run);
                events.push(item);
            }
            total += 1;
        }
    }
    let runs: Vec<Value> = stored
        .runs
        .iter()
        .map(|r| {
            json!({
                "run": r.run,
                "importedAt": r.imported_at,
                "events": r.events.len(),
                "spanMs": r.events.last().map_or(0, |e| e.ms),
                "reportedDropped": r.reported_dropped,
                "sources": r.sources,
                "warnings": r.warnings,
            })
        })
        .collect();
    let next = offset.saturating_add(events.len());
    Ok(json!({
        "events": events,
        "total": total,
        "offset": offset,
        "limit": limit,
        "nextOffset": if next < total && limit > 0 { json!(next) } else { Value::Null },
        "runs": runs,
    }))
}

#[cfg(test)]
mod tests {
    use super::{ingest, timeline};
    use serde_json::{Value, json};
    use std::{fs, path::PathBuf};

    const T0: f64 = 1_765_700_000_000.0;

    fn store() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("private").join("game-a").join("runtime");
        (temp, dir)
    }

    fn payload(side: &str, events: Value) -> String {
        json!({"format":"braindead.trace","v":1,"side":side,"dropped":0,"more":false,"next":0,"events":events})
        .to_string()
    }

    /// Shape of `rbx --output-mode json test` with --result/--client-result chunks that
    /// return `shared.BraindeadTrace.export()` (a JSON string) and marked console lines.
    fn renium_report() -> Value {
        json!({
            "ok": true,
            "until": {"ok": true, "value": "true"},
            "untilSeconds": 1.2,
            "result": payload("server", json!([
                [1, T0, "m", "Round", "begin"],
                [2, T0 + 160.4, "s", "Door", "attribute", {"p":"Locked","vt":"boolean"}],
                [3, T0 + 150.0, "r", "BuyItem", "receive", {"d":"c2s","via":"RemoteEvent","n":2}]
            ])),
            "clientResult": payload("client", json!([
                [1, T0 + 120.0, "r", "BuyItem", "fire", {"d":"c2s","via":"RemoteEvent","n":2}]
            ])),
            "console": [
                {"level":"output","message":"Player joined 1234567 secret text","time":1.0},
                {"level":"output","time":2.0,
                 "message": format!("[braindead.trace] {}", payload("server", json!([[4, T0 + 400.0, "m", "Round", "end"]])))},
                // The same event as in `result`: counted once.
                {"level":"output","time":2.0,
                 "message": format!("[braindead.trace] {}", payload("server", json!([[1, T0, "m", "Round", "begin"]])))}
            ],
            "clientConsole": {"error": "collection failed"}
        })
    }

    #[test]
    fn imports_renium_results_and_console_markers_in_server_time_order() {
        let (_t, dir) = store();
        let out = ingest(&dir, &renium_report()).unwrap();
        assert_eq!(out["run"], 1);
        assert_eq!(out["imported"], 5);
        assert_eq!(out["duplicates"], 1);
        // Whichever copy of a duplicated event is read first is counted for its source.
        let sources = &out["sources"];
        assert_eq!(
            sources["payload"].as_u64().unwrap() + sources["console"].as_u64().unwrap(),
            5
        );
        assert!(sources["console"].as_u64().unwrap() >= 1);
        let line = timeline(&dir, None, 50, 0).unwrap();
        assert_eq!(line["total"], 5);
        let got: Vec<(u64, &str, &str, &str)> = line["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["ms"].as_u64().unwrap(),
                    e["side"].as_str().unwrap(),
                    e["name"].as_str().unwrap(),
                    e["action"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (0, "server", "Round", "begin"),
                (120, "client", "BuyItem", "fire"),
                (150, "server", "BuyItem", "receive"),
                (160, "server", "Door", "attribute"),
                (400, "server", "Round", "end"),
            ]
        );
        let fire = &line["events"][1];
        assert_eq!(fire["kind"], "remote");
        assert_eq!(fire["dir"], "c2s");
        assert_eq!(fire["via"], "RemoteEvent");
        assert_eq!(fire["argc"], 2);
        assert_eq!(fire["run"], 1);
        assert_eq!(line["events"][3]["prop"], "Locked");
        assert_eq!(line["events"][3]["vt"], "boolean");
        // Unmarked console text never reaches storage.
        let raw = fs::read_to_string(dir.join("runtime-v1.json")).unwrap();
        assert!(
            !raw.contains("secret") && !raw.contains("1234567") && !raw.contains(&T0.to_string())
        );
    }

    #[test]
    fn offline_payload_objects_import_and_reimport_is_detected() {
        let (_t, dir) = store();
        let report: Value = serde_json::from_str(&payload(
            "client",
            json!([[7, T0, "m", "Checkpoint", "reached"]]),
        ))
        .unwrap();
        assert_eq!(ingest(&dir, &report).unwrap()["imported"], 1);
        let again = ingest(&dir, &report).unwrap();
        assert_eq!(again["imported"], 0);
        assert_eq!(again["duplicateOf"], 1);
        assert_eq!(
            timeline(&dir, None, 10, 0).unwrap()["runs"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn renium_table_entries_and_detached_runner_state_are_scanned() {
        let (_t, dir) = store();
        // `{"_type":"Table","entries":[{key,value}]}` and an `lc --collect` result's `state`.
        let report = json!({
            "results": [{"_type":"Table","entries":[{"key":1,"value": payload("server", json!([[1, T0, "m", "A", "x"]]))}]}],
            "state": {"trace": serde_json::from_str::<Value>(&payload("client", json!([[1, T0 + 5.0, "m", "B", "y"]]))).unwrap()},
            "done": true
        });
        let out = ingest(&dir, &report).unwrap();
        assert_eq!(out["imported"], 2);
    }

    #[test]
    fn sanitizes_labels_and_drops_payload_fields() {
        let (_t, dir) = store();
        let report = json!({"result": payload("server", json!([
            [1, T0, "m", "Player_1234567890 bought <script>", "buy for 99999 Robux"],
            [2, T0, "m", "Job 6f1c2a3b-9d4e-4c1a-8b2f-0123456789ab", "x"],
            [3, T0, "r", "Shop", "fire", {"d":"s2c","via":"RemoteEvent","n":3,"args":["card 4111111111111111"]}],
            [4, T0, "s", "Coins", "attribute", {"p":"Value","vt":"number","value":1000000}],
            [5, T0, "s", "Coins", "attribute", {"p":"Value","vt":"Mystery"}],
            [6, T0, "m", "_____", "x"],
            [7, T0, "r", "Shop", "explode", {"d":"s2c","via":"RemoteEvent"}],
            [8, T0, "r", "Shop", "fire", {"d":"sideways","via":"RemoteEvent"}],
            [9, T0, "r", "Shop", "fire", {"d":"c2s","via":"BindableEvent"}],
            [10, T0, "x", "Shop", "fire"],
            [11, -5, "m", "Neg", "x"],
            [12, T0, "m", "Ok"],
            ["13", T0, "m", "Ok", "x"],
            [14, T0, "r", "Shop", "fire", {"d":"c2s","via":"RemoteEvent","n":300}]
        ]))});
        let out = ingest(&dir, &report).unwrap();
        assert_eq!(out["imported"], 5);
        assert_eq!(
            out["rejected"],
            json!({"action":1,"detail":3,"kind":1,"name":1,"shape":2,"time":1})
        );
        let events = timeline(&dir, None, 50, 0).unwrap()["events"].clone();
        let names: Vec<&str> = events
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"Player_#_bought_script"), "{names:?}");
        assert!(names.contains(&"Job_#"), "{names:?}");
        let raw = fs::read_to_string(dir.join("runtime-v1.json")).unwrap();
        for secret in [
            "1234567890",
            "4111",
            "1000000",
            "99999",
            "args",
            "\"value\"",
            "6f1c2a3b",
            "script>",
        ] {
            assert!(!raw.contains(secret), "{secret} leaked: {raw}");
        }
        assert!(raw.contains("\"vt\":\"other\""));
        assert!(raw.contains("buy_for_#_Robux"));
    }

    #[test]
    fn query_filters_and_paging() {
        let (_t, dir) = store();
        ingest(&dir, &renium_report()).unwrap();
        let remote = timeline(&dir, Some("kind:remote"), 50, 0).unwrap();
        assert_eq!(remote["total"], 2);
        let client = timeline(&dir, Some("side:client buy"), 50, 0).unwrap();
        assert_eq!(client["total"], 1);
        assert_eq!(timeline(&dir, Some("locked"), 50, 0).unwrap()["total"], 1);
        assert_eq!(
            timeline(&dir, Some("name:round action:end run:1"), 50, 0).unwrap()["total"],
            1
        );
        assert_eq!(timeline(&dir, Some("run:2"), 50, 0).unwrap()["total"], 0);
        let page = timeline(&dir, None, 2, 2).unwrap();
        assert_eq!(page["events"].as_array().unwrap().len(), 2);
        assert_eq!(page["events"][0]["ms"], 150);
        assert_eq!(page["nextOffset"], 4);
        assert_eq!(
            timeline(&dir, None, 2, 4).unwrap()["nextOffset"],
            Value::Null
        );
        let counts = timeline(&dir, None, 0, 0).unwrap();
        assert_eq!(counts["total"], 5);
        assert!(counts["events"].as_array().unwrap().is_empty());
        assert_eq!(timeline(&dir, None, 100_000, 0).unwrap()["limit"], 500);
        assert!(timeline(&dir, Some("side:moon"), 1, 0).is_err());
        assert!(timeline(&dir, Some("a b c d e f g h i"), 1, 0).is_err());
    }

    #[test]
    fn nothing_is_created_without_events_and_timeline_never_creates() {
        let (_t, dir) = store();
        let empty = timeline(&dir, None, 10, 0).unwrap();
        assert_eq!(empty["total"], 0);
        let out = ingest(&dir, &json!({"ok":true,"console":[{"message":"hello"}]})).unwrap();
        assert_eq!(out["imported"], 0);
        assert_eq!(out["run"], Value::Null);
        assert!(out["warnings"].to_string().contains("no braindead.trace"));
        assert!(!dir.exists());
        assert!(ingest(&PathBuf::from("relative/dir"), &renium_report()).is_err());
        let (_t2, dir2) = store();
        assert!(ingest(&dir2.join("..").join("x"), &renium_report()).is_err());
    }

    #[test]
    fn reports_folding_truncation_more_pages_and_unknown_versions() {
        let (_t, dir) = store();
        let report = json!({
            "console": [
                {"message": format!("[braindead.trace] {} (x3)", payload("server", json!([[1, T0, "m", "A", "x"]])))},
                {"message": "[braindead.trace] {\"format\":\"braindead.trace\",\"v\":2,\"side\":\"server\",\"events\":[]}"},
                {"message": "[braindead.trace] {\"format\":\"braindead.tr"}
            ],
            "result": {"_truncated": {"kept": 128, "total": 400}},
            "clientResult": json!({"format":"braindead.trace","v":1,"side":"client","more":true,"dropped":7,"events":[[1, T0, "m", "B", "y"]]}).to_string()
        });
        let out = ingest(&dir, &report).unwrap();
        assert_eq!(out["imported"], 2);
        assert_eq!(out["reportedDropped"], 7);
        let warnings = out["warnings"].to_string();
        for w in [
            "folded",
            "truncated",
            "more pages",
            "unsupported trace version",
        ] {
            assert!(warnings.contains(w), "{w}: {warnings}");
        }
        assert_eq!(out["rejected"]["unparsable"], 1);
    }

    #[test]
    fn enforces_report_and_store_limits() {
        let (_t, dir) = store();
        let mut deep = json!(1);
        for _ in 0..40 {
            deep = json!([deep]);
        }
        assert!(ingest(&dir, &deep).is_err());
        // One payload with too many events: the run is capped.
        let many: Vec<Value> = (0..10_050)
            .map(|i| json!([i, T0 + i as f64, "m", "M", "x"]))
            .collect();
        let out = ingest(&dir, &json!({"result": payload("server", json!(many))})).unwrap();
        assert_eq!(out["imported"], 10_000);
        assert_eq!(out["rejected"]["limit"], 50);
        // Events more than 24 h after the first are rejected.
        let span = json!({"result": payload("server", json!([[1, T0, "m", "A", "x"], [2, T0 + 90_000_000.0, "m", "B", "x"]]))});
        assert_eq!(ingest(&dir, &span).unwrap()["rejected"]["time"], 1);
        // Old runs are evicted: at most 50 runs and 50,000 events.
        for i in 0..55u64 {
            let one =
                json!({"result": payload("client", json!([[i, T0, "m", format!("Run{i}"), "x"]]))});
            ingest(&dir, &one).unwrap();
        }
        let line = timeline(&dir, None, 1, 0).unwrap();
        let runs = line["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 50);
        assert_eq!(runs[0]["run"], 8);
        assert!(fs::metadata(dir.join("runtime-v1.json")).unwrap().len() < 16 * 1024 * 1024);
    }

    #[test]
    fn rejects_tampered_store_files() {
        let (_t, dir) = store();
        ingest(&dir, &renium_report()).unwrap();
        let file = dir.join("runtime-v1.json");
        let raw = fs::read_to_string(&file).unwrap();
        fs::write(&file, raw.replace("\"Door\"", "\"Door 1234567\"")).unwrap();
        assert!(timeline(&dir, None, 10, 0).is_err());
        fs::write(
            &file,
            raw.replace("\"vt\":\"boolean\"", "\"vt\":\"boolean\",\"value\":true"),
        )
        .unwrap();
        assert!(timeline(&dir, None, 10, 0).is_err());
        fs::write(&file, "{").unwrap();
        assert!(ingest(&dir, &renium_report()).is_err());
    }

    #[test]
    fn refuses_linked_storage() {
        #[cfg(unix)]
        use std::os::unix::fs::{symlink as link_dir, symlink as link_file};
        #[cfg(windows)]
        use std::os::windows::fs::{symlink_dir as link_dir, symlink_file as link_file};
        let temp = tempfile::tempdir().unwrap();
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let redirected = temp.path().join("redirected");
        let mut file_links = true;
        if link_dir(&outside, &redirected).is_err() {
            // Unprivileged Windows: a directory junction is the link that needs no rights.
            file_links = false;
            #[cfg(windows)]
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&redirected)
                .arg(&outside)
                .output()
                .is_ok_and(|o| o.status.success());
            #[cfg(not(windows))]
            let made = false;
            if !made {
                eprintln!("skipping: creating links needs privileges here");
                return;
            }
        }
        assert!(ingest(&redirected, &renium_report()).is_err());
        assert!(timeline(&redirected, None, 1, 0).is_err());
        assert!(ingest(&redirected.join("sub"), &renium_report()).is_err());
        assert!(!outside.join("sub").exists());
        if !file_links {
            return;
        }
        let real = temp.path().join("real");
        fs::create_dir(&real).unwrap();
        link_file(outside.join("target.json"), real.join("runtime-v1.json")).unwrap();
        assert!(ingest(&real, &renium_report()).is_err());
        assert!(!outside.join("target.json").exists());
    }

    /// `fixture-report.json` is written by `lune run instrumentation/trace_harness.luau instrumentation/Trace.luau
    /// tests/fixtures/lune-trace.json`: real Trace.luau output under mocked Roblox globals,
    /// wrapped in the fields of a Renium test result.
    #[test]
    fn imports_output_of_the_luau_module() {
        let (_t, dir) = store();
        let report: Value =
            serde_json::from_str(include_str!("../tests/fixtures/lune-trace.json")).unwrap();
        let out = ingest(&dir, &report).unwrap();
        assert_eq!(out["imported"], 10, "{out}");
        assert_eq!(out["rejected"], json!({}));
        let line = timeline(&dir, Some("kind:remote side:client"), 50, 0).unwrap();
        let actions: Vec<&str> = line["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["action"].as_str().unwrap())
            .collect();
        assert_eq!(actions, ["fire", "invoke", "return", "invoke", "error"]);
        let all = timeline(&dir, None, 50, 0).unwrap();
        let ms: Vec<u64> = all["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["ms"].as_u64().unwrap())
            .collect();
        assert!(ms.windows(2).all(|w| w[0] <= w[1]) && ms[0] == 0, "{ms:?}");
    }
}
