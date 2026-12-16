//! Deterministic regression selection for Renium playtests.
//!
//! Tests are declared only in `.braindead/tests.json`. Each test names the
//! Luau files it exercises, the project memories (confirmed fixes, decisions)
//! it guards and a fixed check `shared.<check> == true`. Nothing here runs a
//! command, opens Studio or evaluates project content: `plan` reads the
//! configuration and the index and says which tests to run and why, and
//! `accept` records the evaluated snapshot as the new baseline once the caller
//! has seen those tests pass.
//!
//! Selection is conservative. Without a valid accepted baseline every test is
//! selected. Afterwards a test is selected when its own definition or a linked
//! memory changed, when one of its files changed or is reached by reverse
//! impact from a changed, added or removed file (over the current edges and
//! the baseline edges, so deletions still propagate), or, whenever anything
//! changed, when its forward dependency closure contains an unresolved or
//! dynamic edge or a file with parse diagnostics. Root project files, an
//! incomplete index and very large change sets select every test.
//!
//! Non-Luau files inside the game's source roots (models such as `.rbxm`,
//! `.rbxmx` or `*.model.json`, JSON, text and any other data) are tracked by
//! digest only. Source roots are the top-level folders of indexed Luau files
//! plus the in-project `$path` mounts of `*.project.json` files; internal,
//! vendored and build folders are skipped as in the index, Luau files are left
//! to the index, and links or junctions are never followed. Any added, removed
//! or modified data file selects every test, and an incomplete or oversized
//! data scan makes the snapshot uncertain, so it cannot become a baseline.
use crate::intel::{
    graph::{self, Edge},
    index::{Index, Source},
    mapping,
};
use crate::store::Store;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path};
use tempfile::NamedTempFile;

const SCHEMA: u32 = 1;
const CONFIG_FILE: &str = "tests.json";
const BASELINE_FILE: &str = "baseline-v1.json";
const MAX_CONFIG: u64 = 256 * 1024;
const MAX_BASELINE: u64 = 64 * 1024 * 1024;
const MAX_TESTS: usize = 256;
const MAX_PATHS: usize = 64;
const MAX_MEMORIES: usize = 32;
const MAX_NAME: usize = 64;
const MAX_PATH_LEN: usize = 512;
pub const MAX_TIMEOUT: u32 = 900;
const MAX_CHANGES: usize = 512;
const MAX_EXPLICIT: usize = 64;
const MAX_EXPLICIT_INPUT: usize = 64 * 1024;
const MAX_PROJECT_FILES: usize = 16;
const MAX_PROJECT_FILE: u64 = 1024 * 1024;
const MAX_LINKED: u64 = 16 * 1024 * 1024;
const MAX_EDGES: usize = 250_000;
const MAX_FILES: usize = 32_768;
const MAX_DEPTH: usize = MAX_FILES;
const MAX_REPORTED: usize = 200;
const MAX_REASONS: usize = 16;
/// Same per-file bound as other linked project files.
const MAX_DATA_FILE: u64 = MAX_LINKED;
/// Same total input bound as the Luau index.
const MAX_DATA_BYTES: u64 = 256 * 1024 * 1024;
/// Same directory-entry and depth bounds as the Luau index walk.
const MAX_DATA_ENTRIES: usize = 250_000;
const MAX_DATA_DEPTH: usize = 64;
const MAX_ROOTS: usize = 256;
const MAX_DATA_NOTES: usize = 16;
const MAX_DATA_REASONS: usize = 8;

// Reserved words cannot follow `shared.` in Luau.
const LUAU_RESERVED: [&str; 21] = [
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local",
    "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

// ---------------------------------------------------------------------------
// Safe file access
// ---------------------------------------------------------------------------

fn linked(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT also identifies junctions.
        meta.file_attributes() & 0x400 != 0 || meta.is_symlink()
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

/// Reads a regular, unlinked file whose path is already canonical.
fn read_regular(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file() && !linked(&meta) && meta.len() <= limit,
        "{} is linked, not a regular file or larger than {limit} bytes",
        path.file_name().unwrap_or_default().to_string_lossy()
    );
    ensure!(path.canonicalize()? == path, "Path changed or is linked");
    let file = File::open(path)?;
    ensure!(file.metadata()?.is_file(), "Not a regular file");
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "File grew past its size limit");
    Ok(bytes)
}

fn real_dir(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_dir() && !linked(&meta) && path.canonicalize()? == path,
                "Unsafe directory {}",
                path.display()
            );
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Project-relative path with forward slashes, no traversal, no internal folders.
fn valid_rel(path: &str) -> Result<()> {
    ensure!(
        !path.is_empty()
            && path.len() <= MAX_PATH_LEN
            && path.trim() == path
            && !path.starts_with('/')
            && !path.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
            && !path.chars().any(char::is_control)
            && path.split('/').all(|c| {
                !matches!(c, "" | "." | "..")
                    && c.trim_end_matches([' ', '.']) == c
                    && !c.eq_ignore_ascii_case(".git")
                    && !c.eq_ignore_ascii_case(".braindead")
            })
            && Path::new(path)
                .components()
                .all(|c| matches!(c, Component::Normal(_))),
        "Invalid project-relative path {:?}",
        path.chars().take(80).collect::<String>()
    );
    Ok(())
}

fn is_script(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".luau") || lower.ends_with(".lua")
}

/// Digest of a project file reached without following any link.
fn linked_file_digest(root: &Path, rel: &str) -> Result<String> {
    valid_rel(rel)?;
    let mut current = root.to_path_buf();
    let parts: Vec<_> = rel.split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        current.push(part);
        let meta = fs::symlink_metadata(&current)?;
        ensure!(!linked(&meta), "Linked path");
        if i + 1 < parts.len() {
            ensure!(meta.is_dir(), "Not a directory");
        }
    }
    Ok(content_digest(&read_regular(&current, MAX_LINKED)?))
}

/// Same normalisation as the store and the index.
fn content_digest(data: &[u8]) -> String {
    let hash = match std::str::from_utf8(data) {
        Ok(s) if s.contains("\r\n") => blake3::hash(s.replace("\r\n", "\n").as_bytes()),
        _ => blake3::hash(data),
    };
    hash.to_hex().to_string()
}

fn ident(value: &str) -> bool {
    let mut bytes = value.bytes();
    value.len() <= MAX_NAME
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

// Length-prefixed fields make the digest independent of JSON formatting.
fn feed(hasher: &mut blake3::Hasher, value: &str) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value.as_bytes());
}

fn project_key(store: &Store) -> String {
    blake3::hash(store.root.as_os_str().as_encoded_bytes())
        .to_hex()
        .to_string()
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    schema: u32,
    tests: Vec<RawTest>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTest {
    id: String,
    paths: Vec<String>,
    #[serde(default)]
    memories: Vec<String>,
    check: String,
    timeout: u32,
}

struct Memory {
    id: String,
    kind: String,
    status: &'static str,
    confirmed: bool,
    path: Option<String>,
}

struct Test {
    id: String,
    paths: Vec<String>,
    memories: Vec<Memory>,
    check: String,
    timeout: u32,
    fingerprint: String,
}

struct Config {
    tests: Vec<Test>,
    digest: String,
    /// Reasons the evaluated state cannot be trusted as a baseline.
    uncertain: Vec<String>,
    warnings: Vec<String>,
}

fn config_path(store: &Store) -> Result<std::path::PathBuf> {
    ensure!(
        store.ready(),
        "Run braindead init before planning regressions"
    );
    let dir = store.root.join(".braindead");
    ensure!(real_dir(&dir)?, "Missing .braindead directory");
    Ok(dir.join(CONFIG_FILE))
}

fn load_config(store: &Store, idx: &Index) -> Result<Config> {
    let path = config_path(store)?;
    let bytes = match read_regular(&path, MAX_CONFIG) {
        Ok(bytes) => bytes,
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == ErrorKind::NotFound) =>
        {
            bail!("No .braindead/tests.json. Declare the regression tests first")
        }
        Err(e) => return Err(e.context("Unsafe .braindead/tests.json")),
    };
    ensure!(
        !bytes.starts_with(b"\xef\xbb\xbf"),
        "Save .braindead/tests.json as UTF-8 without BOM"
    );
    let raw: RawConfig = serde_json::from_slice(&bytes).context("Invalid .braindead/tests.json")?;
    ensure!(raw.schema == SCHEMA, "Unsupported tests.json schema");
    ensure!(
        (1..=MAX_TESTS).contains(&raw.tests.len()),
        "Declare 1–{MAX_TESTS} tests"
    );
    let indexed: HashMap<&str, &Source> = idx.files.iter().map(|f| (f.path.as_str(), f)).collect();
    let mut ids = BTreeSet::new();
    let mut checks = BTreeSet::new();
    let mut tests = Vec::with_capacity(raw.tests.len());
    let mut uncertain = Vec::new();
    let mut warnings = Vec::new();
    for t in raw.tests {
        let id = t.id;
        ensure!(
            ident(&id) && id.as_bytes()[0].is_ascii_alphabetic(),
            "Test id must be an ASCII letter followed by up to {} letters, digits or '_'",
            MAX_NAME - 1
        );
        ensure!(
            ids.insert(id.to_ascii_lowercase()),
            "Duplicate test id {id}"
        );
        let ctx = |what: &str| format!("Test {id}: {what}");
        ensure!(
            ident(&t.check) && !LUAU_RESERVED.contains(&t.check.as_str()),
            "{}",
            ctx("check must be an ASCII identifier that is not a Luau keyword")
        );
        ensure!(
            checks.insert(t.check.clone()),
            "{}",
            ctx("check is already used by another test")
        );
        ensure!(
            (1..=MAX_TIMEOUT).contains(&t.timeout),
            "{}",
            ctx(&format!("timeout must be 1–{MAX_TIMEOUT} seconds"))
        );
        ensure!(
            (1..=MAX_PATHS).contains(&t.paths.len()),
            "{}",
            ctx(&format!("list 1–{MAX_PATHS} paths"))
        );
        let mut seen = BTreeSet::new();
        for p in &t.paths {
            valid_rel(p).with_context(|| ctx("invalid path"))?;
            ensure!(is_script(p), "{}", ctx("paths must be .lua or .luau files"));
            ensure!(
                indexed.contains_key(p.as_str()),
                "{}",
                ctx(&format!("{p} is not an indexed Luau file"))
            );
            ensure!(seen.insert(p), "{}", ctx(&format!("duplicate path {p}")));
        }
        ensure!(
            t.memories.len() <= MAX_MEMORIES,
            "{}",
            ctx(&format!("link at most {MAX_MEMORIES} memories"))
        );
        let mut hasher = blake3::Hasher::new();
        feed(&mut hasher, "test");
        feed(&mut hasher, &id);
        feed(&mut hasher, &t.check);
        feed(&mut hasher, &t.timeout.to_string());
        for p in &t.paths {
            feed(&mut hasher, p);
        }
        let mut memories = Vec::new();
        let mut linked_ids = BTreeSet::new();
        for m in &t.memories {
            ensure!(
                m.len() == 18
                    && m.starts_with("p-")
                    && m[2..]
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                "{}",
                ctx("memories must be project ids like p-0123456789abcdef")
            );
            ensure!(
                linked_ids.insert(m),
                "{}",
                ctx(&format!("duplicate memory {m}"))
            );
            let entry = store
                .read(m)
                .with_context(|| ctx(&format!("memory {m} is unavailable")))?;
            ensure!(
                entry.scope == "project",
                "{}",
                ctx("memory must be in project scope")
            );
            // Votes and timestamps describe use, not the guarded claim.
            let mut view = json!(entry);
            if let Some(obj) = view.as_object_mut() {
                for key in ["helpful", "unhelpful", "updated", "links"] {
                    obj.remove(key);
                }
            }
            let current = match &entry.path {
                None => "unlinked".to_owned(),
                Some(p) if is_script(p) => match indexed.get(p.as_str()) {
                    Some(src) => src.hash.clone(),
                    None => "missing".to_owned(),
                },
                Some(p) => {
                    linked_file_digest(&store.root, p).unwrap_or_else(|_| "unavailable".to_owned())
                }
            };
            let status = entry.status(&store.root);
            if status == "unavailable" || current == "unavailable" {
                uncertain.push(format!("memory_unavailable:{m}"));
            }
            let confirmed = entry.helpful > entry.unhelpful;
            if !confirmed {
                warnings.push(format!(
                    "Test {id}: memory {m} is not confirmed helpful yet"
                ));
            }
            feed(&mut hasher, m);
            feed(&mut hasher, &serde_json::to_string(&view)?);
            feed(&mut hasher, &current);
            memories.push(Memory {
                id: m.clone(),
                kind: entry.kind.clone(),
                status,
                confirmed,
                path: entry.path.clone(),
            });
        }
        tests.push(Test {
            id,
            paths: t.paths,
            memories,
            check: t.check,
            timeout: t.timeout,
            fingerprint: hasher.finalize().to_hex().to_string(),
        });
    }
    tests.sort_by(|a, b| a.id.cmp(&b.id));
    let mut hasher = blake3::Hasher::new();
    feed(&mut hasher, "config");
    for t in &tests {
        feed(&mut hasher, &t.id);
        feed(&mut hasher, &t.fingerprint);
    }
    Ok(Config {
        tests,
        digest: hasher.finalize().to_hex().to_string(),
        uncertain,
        warnings,
    })
}

// ---------------------------------------------------------------------------
// Snapshot
// ---------------------------------------------------------------------------

struct Snapshot {
    files: BTreeMap<String, String>,
    /// Digests of non-Luau files in source roots; never their contents.
    data: BTreeMap<String, String>,
    project: BTreeMap<String, String>,
    config: String,
    uncertain: Vec<String>,
}

impl Snapshot {
    fn digest(&self) -> String {
        let mut h = blake3::Hasher::new();
        feed(&mut h, &format!("braindead-regression-snapshot {SCHEMA}"));
        feed(&mut h, &self.config);
        feed(&mut h, &self.files.len().to_string());
        for (path, hash) in &self.files {
            feed(&mut h, path);
            feed(&mut h, hash);
        }
        feed(&mut h, &self.project.len().to_string());
        for (name, hash) in &self.project {
            feed(&mut h, name);
            feed(&mut h, hash);
        }
        feed(&mut h, "data");
        feed(&mut h, &self.data.len().to_string());
        for (path, hash) in &self.data {
            feed(&mut h, path);
            feed(&mut h, hash);
        }
        h.finalize().to_hex().to_string()
    }
}

/// Internal, vendored and build folders, matching the Luau index walk.
fn excluded(name: &str, depth: usize) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        ".git"
            | ".hg"
            | ".svn"
            | ".braindead"
            | ".renium"
            | ".cache"
            | ".idea"
            | ".vscode"
            | "node_modules"
            | "vendor"
            | "_index"
            | ".venv"
    ) || depth == 0
        && matches!(
            name.as_str(),
            "packages"
                | "serverpackages"
                | "devpackages"
                | "target"
                | "dist"
                | "build"
                | "coverage"
        )
}

/// A usable top-level source root name.
fn root_name(name: &str) -> bool {
    !name.contains('/') && valid_rel(name).is_ok() && !excluded(name, 0)
}

/// Collects the first component of every in-project `$path` mount. Paths that
/// leave the project are ignored: external files are never read. Returns false
/// when the tree exceeds the depth or root limit.
fn mount_roots(node: &Value, depth: usize, out: &mut BTreeSet<String>) -> bool {
    if depth > MAX_DATA_DEPTH {
        return false;
    }
    let Some(obj) = node.as_object() else {
        return true;
    };
    let mount = match obj.get("$path") {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Object(o)) => o.get("optional").and_then(Value::as_str),
        _ => None,
    };
    if let Some(path) = mount {
        let path = path.replace('\\', "/");
        let parts: Vec<_> = path
            .split('/')
            .filter(|p| !matches!(*p, "." | ""))
            .collect();
        if !path.starts_with('/')
            && !path.contains([':', '\0'])
            && !parts.contains(&"..")
            && let Some(first) = parts.first()
            && root_name(first)
        {
            out.insert((*first).to_owned());
            if out.len() > MAX_ROOTS {
                return false;
            }
        }
    }
    obj.iter()
        .filter(|(k, _)| !k.starts_with('$'))
        .all(|(_, child)| mount_roots(child, depth + 1, out))
}

/// Bounded, link-refusing walk over the source roots for non-Luau files.
struct DataScan<'a> {
    root: &'a Path,
    indexed: Option<&'a Index>,
    files: BTreeMap<String, String>,
    limit: usize,
    entries: usize,
    bytes: u64,
    notes: usize,
    stopped: bool,
    uncertain: Vec<String>,
}

impl DataScan<'_> {
    fn note(&mut self, reason: String) {
        self.notes += 1;
        if self.notes <= MAX_DATA_NOTES {
            self.uncertain.push(reason);
        } else if self.notes == MAX_DATA_NOTES + 1 {
            self.uncertain.push("data_uncertain_more".into());
        }
    }

    fn stop(&mut self) {
        if !self.stopped {
            self.stopped = true;
            self.uncertain.push("data_limit".into());
        }
    }

    /// Visits `rel` (already a valid project-relative path) at `depth`, where
    /// depth 0 is a top-level source root.
    fn visit(&mut self, rel: &str, depth: usize) {
        if self.stopped {
            return;
        }
        self.entries += 1;
        if self.entries > MAX_DATA_ENTRIES {
            return self.stop();
        }
        // The workflow index just visited these exact files.
        // Still count each entry and inspect directories ending in .lua.
        if is_script(rel)
            && self.indexed.is_some_and(|idx| {
                idx.files
                    .binary_search_by(|f| f.path.as_str().cmp(rel))
                    .is_ok()
            })
        {
            return;
        }
        // Push each component: a verbatim Windows root does not split on '/'.
        let mut path = self.root.to_path_buf();
        for part in rel.split('/') {
            path.push(part);
        }
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound && depth == 0 => return,
            Err(_) => return self.note(format!("data_unreadable:{rel}")),
        };
        if linked(&meta) {
            return self.note(format!("data_linked:{rel}"));
        }
        if !path.canonicalize().is_ok_and(|p| p == path) {
            return self.note(format!("data_path_changed:{rel}"));
        }
        if meta.is_dir() {
            if depth >= MAX_DATA_DEPTH {
                return self.note(format!("data_depth:{rel}"));
            }
            let items = match fs::read_dir(&path) {
                Ok(items) => items,
                Err(_) => return self.note(format!("data_unreadable:{rel}")),
            };
            let mut children = BTreeSet::new();
            for item in items {
                let name = match item {
                    Ok(item) => item.file_name(),
                    Err(_) => {
                        self.note(format!("data_unreadable:{rel}"));
                        continue;
                    }
                };
                let Some(name) = name.to_str() else {
                    self.note(format!("data_invalid_name:{rel}"));
                    continue;
                };
                if self.indexed.is_some() && crate::onboard::nested_game_marker(&path, name) {
                    return self.note("nested_project".into());
                }
                if excluded(name, depth + 1) {
                    continue;
                }
                let child = format!("{rel}/{name}");
                if valid_rel(&child).is_err() {
                    self.note(format!("data_invalid_name:{rel}"));
                    continue;
                }
                children.insert(child);
                if children.len() > MAX_DATA_ENTRIES {
                    return self.stop();
                }
            }
            // Sorted so that limits cut the same files on every run.
            for child in children {
                self.visit(&child, depth + 1);
            }
            return;
        }
        if !meta.is_file() {
            return self.note(format!("data_not_regular:{rel}"));
        }
        // Luau files are hashed by the index; root project files separately.
        if is_script(rel) || (depth == 0 && project_file(rel)) {
            return;
        }
        if self.files.len() >= self.limit {
            return self.stop();
        }
        if meta.len() > MAX_DATA_FILE {
            self.note(format!("data_file_too_large:{rel}"));
            self.files.insert(rel.to_owned(), "too_large".into());
            return;
        }
        if self.bytes + meta.len() > MAX_DATA_BYTES {
            return self.stop();
        }
        match read_regular(&path, MAX_DATA_FILE) {
            Ok(bytes) => {
                self.bytes += bytes.len() as u64;
                self.files.insert(rel.to_owned(), content_digest(&bytes));
            }
            Err(_) => {
                self.note(format!("data_unreadable:{rel}"));
                self.files.insert(rel.to_owned(), "unreadable".into());
            }
        }
    }
}

/// Root files that change how sources map to instances or resolve requires.
fn project_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".project.json")
        || matches!(
            lower.as_str(),
            "renium.project.jsonc" | ".luaurc" | "wally.toml" | "wally.lock"
        )
}

fn snapshot(store: &Store, idx: &Index, config: &Config) -> Result<Snapshot> {
    let mut uncertain = config.uncertain.clone();
    match idx.stats.get("skipped").and_then(Value::as_u64) {
        Some(0) => {}
        Some(n) => uncertain.push(format!("index_skipped:{n}")),
        None => uncertain.push("index_stats_missing".into()),
    }
    if idx.files.len() >= MAX_FILES || idx.warnings.iter().any(|w| w.contains("scan limit")) {
        uncertain.push("index_limit".into());
    }
    let mut files = BTreeMap::new();
    for f in &idx.files {
        ensure!(
            valid_rel(&f.path).is_ok() && is_hex64(&f.hash),
            "Index contains an invalid record"
        );
        ensure!(
            files.insert(f.path.clone(), f.hash.clone()).is_none(),
            "Index contains duplicate paths"
        );
    }
    let (project, data) = supporting_files(store, idx, &mut uncertain, false)?;
    uncertain.sort();
    uncertain.dedup();
    Ok(Snapshot {
        files,
        data,
        project,
        config: config.digest.clone(),
        uncertain,
    })
}

type Digests = BTreeMap<String, String>;

/// Reuse the bounded source roots and mounting rules before tests have
/// been declared. This does not read or update a regression baseline.
pub(crate) fn workflow_inputs(store: &Store, idx: &Index) -> Result<(Digests, bool)> {
    let mut uncertain = Vec::new();
    let (mut files, data) = supporting_files(store, idx, &mut uncertain, true)?;
    files.extend(data);
    let path = config_path(store)?;
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        _ => match read_regular(&path, MAX_CONFIG) {
            Ok(bytes) => {
                files.insert(".braindead/tests.json".into(), content_digest(&bytes));
            }
            Err(_) => uncertain.push("test_config_unreadable".into()),
        },
    }
    files.retain(|_, hash| is_hex64(hash));
    Ok((files, !uncertain.is_empty()))
}

fn supporting_files(
    store: &Store,
    idx: &Index,
    uncertain: &mut Vec<String>,
    workflow: bool,
) -> Result<(Digests, Digests)> {
    // Source roots from the index: the top-level folder of every Luau file.
    let mut roots: BTreeSet<String> = idx
        .files
        .iter()
        .filter_map(|f| f.path.split_once('/').map(|(first, _)| first))
        .filter(|first| root_name(first))
        .map(str::to_owned)
        .collect();
    let mut project = BTreeMap::new();
    let mut names = Vec::new();
    for item in fs::read_dir(&store.root)? {
        let item = item?;
        let Some(name) = item.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if project_file(&name) {
            names.push(name);
        }
    }
    // Sorted so that the file limit cuts the same names on every run.
    names.sort();
    for name in names {
        if project.len() >= MAX_PROJECT_FILES {
            uncertain.push("project_file_limit".into());
            break;
        }
        match read_regular(&store.root.join(&name), MAX_PROJECT_FILE) {
            Ok(bytes) => {
                if name.to_ascii_lowercase().ends_with(".project.json") {
                    let body = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
                    // An unparsable tree maps nothing; its hash still guards it.
                    if let Ok(tree) = serde_json::from_slice::<Value>(body)
                        && let Some(tree) = tree.get("tree")
                        && !mount_roots(tree, 0, &mut roots)
                    {
                        uncertain.push("project_mount_limit".into());
                    }
                }
                project.insert(name, blake3::hash(&bytes).to_hex().to_string());
            }
            Err(_) => {
                uncertain.push(format!("project_file_unreadable:{}", name.escape_debug()));
                project.insert(name, "unreadable".into());
            }
        }
    }
    let mut scan = DataScan {
        root: &store.root,
        indexed: workflow.then_some(idx),
        files: BTreeMap::new(),
        // Luau and data files share the index's file limit.
        limit: MAX_FILES.saturating_sub(idx.files.len()),
        entries: 0,
        bytes: 0,
        notes: 0,
        stopped: false,
        uncertain: Vec::new(),
    };
    if roots.len() > MAX_ROOTS {
        uncertain.push("project_mount_limit".into());
    }
    for root in roots.iter().take(MAX_ROOTS) {
        scan.visit(root, 0);
    }
    uncertain.append(&mut scan.uncertain);
    Ok((project, scan.files))
}

// ---------------------------------------------------------------------------
// Baseline
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Baseline {
    schema: u32,
    project: String,
    digest: String,
    config: String,
    tests: BTreeMap<String, String>,
    files: BTreeMap<String, String>,
    /// Digests of non-Luau files in source roots. Older baselines lack it and
    /// then fail the digest check, which selects every test.
    #[serde(default)]
    data: BTreeMap<String, String>,
    project_files: BTreeMap<String, String>,
    edges: Vec<Edge>,
}

fn header(project: &str, body: &[u8]) -> String {
    format!(
        "braindead-regression {SCHEMA} {project} {}",
        blake3::hash(body)
    )
}

fn load_baseline(store: &Store) -> Result<Option<Baseline>> {
    let dir = store.auxiliary("regression")?;
    if !real_dir(&dir)? {
        return Ok(None);
    }
    let path = dir.join(BASELINE_FILE);
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(_) => {}
    }
    let bytes = read_regular(&path, MAX_BASELINE)?;
    let newline = bytes
        .iter()
        .position(|&b| b == b'\n')
        .context("Missing header")?;
    let body = &bytes[newline + 1..];
    let project = project_key(store);
    ensure!(
        bytes[..newline] == *header(&project, body).as_bytes(),
        "Baseline version, project or checksum mismatch"
    );
    let b: Baseline = serde_json::from_slice(body)?;
    ensure!(
        b.schema == SCHEMA && b.project == project,
        "Foreign baseline"
    );
    ensure!(
        b.files.len() <= MAX_FILES
            && b.data.len() <= MAX_FILES - b.files.len()
            && b.tests.len() <= MAX_TESTS
            && b.project_files.len() <= MAX_PROJECT_FILES
            && b.edges.len() <= MAX_EDGES,
        "Baseline exceeds limits"
    );
    for (path, hash) in &b.files {
        ensure!(
            valid_rel(path).is_ok() && is_hex64(hash),
            "Invalid baseline file"
        );
    }
    for (path, hash) in &b.data {
        ensure!(
            valid_rel(path).is_ok() && !is_script(path) && is_hex64(hash),
            "Invalid baseline data file"
        );
    }
    for (id, fp) in &b.tests {
        ensure!(ident(id) && is_hex64(fp), "Invalid baseline test");
    }
    for name in b.project_files.keys() {
        ensure!(
            project_file(name) && !name.contains(['/', '\\']),
            "Invalid project file"
        );
    }
    for e in &b.edges {
        ensure!(
            valid_rel(&e.from).is_ok() && e.to.as_deref().is_none_or(|t| valid_rel(t).is_ok()),
            "Invalid baseline edge"
        );
    }
    let recomputed = Snapshot {
        files: b.files.clone(),
        data: b.data.clone(),
        project: b.project_files.clone(),
        config: b.config.clone(),
        uncertain: vec![],
    }
    .digest();
    ensure!(recomputed == b.digest, "Baseline digest mismatch");
    Ok(Some(b))
}

// ---------------------------------------------------------------------------
// Plan
// ---------------------------------------------------------------------------

fn sorted_edges<'a>(edges: impl Iterator<Item = &'a Edge>) -> Vec<Edge> {
    let mut all: Vec<Edge> = edges.cloned().collect();
    let key = |e: &Edge| {
        (
            e.from.clone(),
            e.kind.clone(),
            e.line,
            e.name.clone(),
            e.to.clone(),
            e.confidence.clone(),
        )
    };
    all.sort_by_key(key);
    all.dedup();
    all
}

fn parse_explicit(changed: Option<&str>) -> Result<Vec<String>> {
    let Some(text) = changed else {
        return Ok(vec![]);
    };
    ensure!(
        text.len() <= MAX_EXPLICIT_INPUT,
        "Changed path list too long"
    );
    let mut out = BTreeSet::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.trim().is_empty() {
            continue;
        }
        valid_rel(line).context("Invalid changed path")?;
        out.insert(line.to_owned());
        ensure!(
            out.len() <= MAX_EXPLICIT,
            "List at most {MAX_EXPLICIT} changed paths"
        );
    }
    Ok(out.into_iter().collect())
}

struct Closure {
    uncertain: Vec<String>,
}

/// Forward dependencies of a test: what its files require, plus both ends of
/// remote channels. Unresolved targets and parse problems make it uncertain.
fn closure(start: &[String], edges: &[Edge], diagnostics: &BTreeSet<&str>) -> Closure {
    let mut forward: HashMap<&str, Vec<&Edge>> = HashMap::new();
    let mut backward: HashMap<&str, Vec<&str>> = HashMap::new();
    for e in edges {
        forward.entry(e.from.as_str()).or_default().push(e);
        if e.kind == graph::KIND_REMOTE
            && let Some(to) = &e.to
        {
            backward
                .entry(to.as_str())
                .or_default()
                .push(e.from.as_str());
        }
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut queue: VecDeque<&str> = start.iter().map(String::as_str).collect();
    let mut uncertain = BTreeSet::new();
    while let Some(node) = queue.pop_front() {
        if !seen.insert(node) || seen.len() > MAX_FILES {
            continue;
        }
        if diagnostics.contains(node) {
            uncertain.insert(format!("parse_diagnostics:{node}"));
        }
        for e in forward.get(node).into_iter().flatten() {
            match &e.to {
                Some(to) => queue.push_back(to.as_str()),
                None => {
                    uncertain.insert(format!("{}_dependency:{}:{}", e.confidence, e.from, e.line));
                }
            }
        }
        for from in backward.get(node).into_iter().flatten() {
            queue.push_back(from);
        }
    }
    Closure {
        uncertain: uncertain.into_iter().collect(),
    }
}

fn evaluate(store: &Store, idx: &Index) -> Result<(Config, Snapshot)> {
    let config = load_config(store, idx)?;
    let snap = snapshot(store, idx, &config)?;
    Ok((config, snap))
}

/// Plans which declared tests to run. `changed` adds newline-separated
/// project-relative paths that count as changed on top of the snapshot
/// comparison; it can only add tests, never remove them.
pub fn plan(store: &Store, idx: &Index, edges: &[Edge], changed: Option<&str>) -> Result<Value> {
    ensure!(edges.len() <= MAX_EDGES, "Too many dependency edges");
    let (config, snap) = evaluate(store, idx)?;
    let digest = snap.digest();
    let explicit = parse_explicit(changed)?;
    let mut warnings = config.warnings.clone();
    let (baseline, state) = match load_baseline(store) {
        Ok(Some(b)) => (Some(b), "accepted"),
        Ok(None) => (None, "none"),
        Err(e) => {
            warnings.push(format!("Ignoring invalid regression baseline: {e}"));
            (None, "invalid")
        }
    };

    // Changes against the baseline, then the explicit extras.
    let mut changes: BTreeMap<String, &'static str> = BTreeMap::new();
    let mut global: Vec<String> = Vec::new();
    match &baseline {
        None => global.push(
            if state == "none" {
                "no_baseline"
            } else {
                "baseline_invalid"
            }
            .into(),
        ),
        Some(b) => {
            for (path, hash) in &snap.files {
                match b.files.get(path) {
                    None => {
                        changes.insert(path.clone(), "added");
                    }
                    Some(old) if old != hash => {
                        changes.insert(path.clone(), "modified");
                    }
                    _ => {}
                }
            }
            for path in b.files.keys() {
                if !snap.files.contains_key(path) {
                    changes.insert(path.clone(), "removed");
                }
            }
            // Data files are not in the dependency graph: any change selects all.
            let mut data_changed = Vec::new();
            for (path, hash) in &snap.data {
                match b.data.get(path) {
                    None => data_changed.push((path, "added")),
                    Some(old) if old != hash => data_changed.push((path, "modified")),
                    _ => {}
                }
            }
            for path in b.data.keys() {
                if !snap.data.contains_key(path) {
                    data_changed.push((path, "removed"));
                }
            }
            data_changed.sort();
            for (path, change) in &data_changed {
                changes.insert((*path).clone(), *change);
            }
            for (path, _) in data_changed.iter().take(MAX_DATA_REASONS) {
                global.push(format!("data_changed:{path}"));
            }
            if data_changed.len() > MAX_DATA_REASONS {
                global.push(format!(
                    "data_changed_more:{}",
                    data_changed.len() - MAX_DATA_REASONS
                ));
            }
            let names: BTreeSet<_> = b.project_files.keys().chain(snap.project.keys()).collect();
            for name in names {
                if b.project_files.get(name) != snap.project.get(name) {
                    global.push(format!("project_file_changed:{}", name.escape_debug()));
                }
            }
        }
    }
    for path in &explicit {
        changes.entry(path.clone()).or_insert("explicit");
        if !is_script(path) {
            global.push(format!("explicit_non_script:{path}"));
        }
    }
    for u in &snap.uncertain {
        global.push(format!("uncertain:{u}"));
    }
    if changes.len() > MAX_CHANGES {
        global.push("too_many_changes".into());
    }

    // Reverse impact over current and accepted edges, so a removed file still
    // reaches the files that used to depend on it.
    let union = sorted_edges(
        edges
            .iter()
            .chain(baseline.iter().flat_map(|b| b.edges.iter())),
    );
    let mut affected: BTreeMap<String, (usize, String, String, String)> = BTreeMap::new();
    if global.is_empty() {
        for path in changes.keys() {
            affected.insert(
                path.clone(),
                (0, path.clone(), String::new(), graph::RESOLVED.into()),
            );
        }
        let mut impact = None;
        for path in changes.keys().filter(|p| is_script(p)) {
            let query = impact.get_or_insert_with(|| graph::impact_index(&union));
            for imp in query(path, MAX_DEPTH) {
                let better = affected.get(&imp.path).is_none_or(|(d, ..)| imp.depth < *d);
                if better {
                    affected.insert(
                        imp.path.clone(),
                        (imp.depth, path.clone(), imp.via, imp.confidence),
                    );
                }
            }
        }
        // Above the receiver limit the graph keeps only the sender. A
        // listener's forward closure cannot see this edge, so fall back to
        // the full suite if the sender or one of its dependencies changed.
        if union.iter().any(|e| {
            e.kind == graph::KIND_REMOTE
                && e.confidence == graph::AMBIGUOUS
                && e.to.is_none()
                && affected.contains_key(&e.from)
        }) {
            global.push("uncertain:ambiguous_remote".into());
        }
    }

    let diagnostics: BTreeSet<&str> = idx
        .files
        .iter()
        .filter(|f| !f.facts.diagnostics.is_empty())
        .map(|f| f.path.as_str())
        .collect();
    let mut selected = Vec::new();
    let mut skipped = Vec::new();
    for t in &config.tests {
        let mut reasons: Vec<String> = global.clone();
        if global.is_empty() {
            let b = baseline
                .as_ref()
                .expect("baseline present without global reasons");
            match b.tests.get(&t.id) {
                None => reasons.push("new_test".into()),
                Some(fp) if *fp != t.fingerprint => reasons.push("config_changed".into()),
                _ => {}
            }
            for p in &t.paths {
                match affected.get(p) {
                    Some((0, ..)) => reasons.push(format!("changed:{p}")),
                    Some((d, from, _, conf)) => {
                        reasons.push(format!("impacted:{p} by {from} depth {d} ({conf})"))
                    }
                    None => {}
                }
            }
            for m in &t.memories {
                if let Some(p) = &m.path
                    && affected.contains_key(p)
                {
                    reasons.push(format!("memory_path:{}:{p}", m.id));
                }
            }
            if !changes.is_empty() {
                let mut start = t.paths.clone();
                start.extend(
                    t.memories
                        .iter()
                        .filter_map(|m| m.path.clone())
                        .filter(|p| is_script(p)),
                );
                let c = closure(&start, &union, &diagnostics);
                reasons.extend(c.uncertain.into_iter().map(|u| format!("uncertain:{u}")));
            }
        }
        if reasons.is_empty() {
            skipped.push(json!({"id":t.id,"reason":"unaffected"}));
            continue;
        }
        let total = reasons.len();
        reasons.truncate(MAX_REASONS);
        let memory_status: Vec<_> = t
            .memories
            .iter()
            .map(|m| json!({"id":m.id,"kind":m.kind,"source_status":m.status,"confirmed":m.confirmed}))
            .collect();
        let mut row = json!({
            "id":t.id,"paths":t.paths,
            "memories":t.memories.iter().map(|m| &m.id).collect::<Vec<_>>(),
            "memory_status":memory_status,"check":t.check,
            "expression":format!("shared.{} == true", t.check),
            "timeout":t.timeout,"reasons":reasons,
        });
        if total > MAX_REASONS {
            row["reasons_total"] = json!(total);
        }
        selected.push(row);
    }

    let changed_rows: Vec<_> = changes
        .iter()
        .take(MAX_REPORTED)
        .map(|(path, change)| json!({"path":path,"change":change}))
        .collect();
    let impacted: Vec<_> = affected
        .iter()
        .filter(|(_, (d, ..))| *d > 0)
        .take(MAX_REPORTED)
        .map(|(path, (d, from, via, conf))| json!({"path":path,"depth":d,"from":from,"via":via,"confidence":conf}))
        .collect();
    let impacted_total = affected.values().filter(|(d, ..)| *d > 0).count();
    let mut out = json!({
        "schema":SCHEMA,
        "baseline":state,
        "all":!global.is_empty(),
        "selected":selected,
        "skipped":skipped,
        "changed":changed_rows,
        "changed_total":changes.len(),
        "impacted":impacted,
        "impacted_total":impacted_total,
        "digest":digest,
        "config_digest":config.digest,
        "acceptable":snap.uncertain.is_empty(),
        "warnings":warnings,
    });
    if !snap.uncertain.is_empty() {
        out["uncertain"] = json!(snap.uncertain);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Agent preview
// ---------------------------------------------------------------------------

/// Default page size of the public plan preview.
pub const PAGE_DEFAULT: usize = 8;
/// Largest page size of the public plan preview.
pub const PAGE_MAX: usize = 50;
/// Lists the preview pages with one shared offset.
const PAGED: [&str; 6] = [
    "selected",
    "skipped",
    "changed",
    "impacted",
    "warnings",
    "uncertain",
];

/// Pages a full `plan` result for agent output. Only for display: the runner
/// always works on the complete result of `plan`.
///
/// Every list in `PAGED` is cut to `offset..offset + limit` with one shared
/// offset. All other fields keep their value and type. Each list gets a
/// `<list>_total` with its real size (`changed_total` and `impacted_total`
/// keep the count `plan` computed). A list `plan` already capped at
/// `MAX_REPORTED` is named in `capped` and gets `<list>_reported`, the number
/// of rows that can be paged at all. `next_offset` is the offset of the next
/// page while any list still has rows after this page, else `null`, and
/// `truncated` is true whenever a list on this page shows fewer rows than its
/// total.
pub fn page(mut plan: Value, limit: Option<usize>, offset: Option<usize>) -> Result<Value> {
    let limit = limit.unwrap_or(PAGE_DEFAULT);
    ensure!((1..=PAGE_MAX).contains(&limit), "Use limit 1..{PAGE_MAX}");
    let offset = offset.unwrap_or(0);
    let obj = plan
        .as_object_mut()
        .context("Plan result is not an object")?;
    for key in ["offset", "limit", "next_offset", "truncated", "capped"] {
        ensure!(!obj.contains_key(key), "Plan result is already paged");
    }
    let mut more = false;
    let mut truncated = false;
    let mut capped = Vec::new();
    for key in PAGED {
        let total_key = format!("{key}_total");
        let rows = match obj.remove(key) {
            Some(Value::Array(rows)) => Some(rows),
            Some(_) => bail!("Plan field {key} is not a list"),
            None if key == "uncertain" => None,
            None => bail!("Plan field {key} is missing"),
        };
        let reported = rows.as_ref().map_or(0, Vec::len);
        let total = match obj.get(&total_key) {
            Some(v) => {
                let t = v
                    .as_u64()
                    .and_then(|t| usize::try_from(t).ok())
                    .with_context(|| format!("Plan field {total_key} is not a count"))?;
                ensure!(t >= reported, "Plan field {total_key} is below its rows");
                t
            }
            None => reported,
        };
        let start = offset.min(reported);
        let end = start.saturating_add(limit).min(reported);
        if end < reported {
            more = true;
        }
        if end - start < total {
            truncated = true;
        }
        if total > reported {
            capped.push(key);
            obj.insert(format!("{key}_reported"), json!(reported));
        }
        if let Some(mut rows) = rows {
            rows.truncate(end);
            rows.drain(..start);
            obj.insert(key.into(), Value::Array(rows));
        }
        obj.insert(total_key, json!(total));
    }
    obj.insert("offset".into(), json!(offset));
    obj.insert("limit".into(), json!(limit));
    obj.insert(
        "next_offset".into(),
        if more {
            json!(offset.saturating_add(limit))
        } else {
            Value::Null
        },
    );
    obj.insert("truncated".into(), json!(truncated));
    obj.insert("capped".into(), json!(capped));
    if !capped.is_empty() {
        obj.insert("capped_at".into(), json!(MAX_REPORTED));
    }
    Ok(plan)
}

// ---------------------------------------------------------------------------
// Accept
// ---------------------------------------------------------------------------

/// Records a new baseline only if a fresh scan under the lock matches the plan.
pub fn accept(store: &Store, planned_idx: &Index, digest: &str) -> Result<()> {
    ensure!(is_hex64(digest), "Expected a plan digest");
    // Reject invalid configuration before creating regression storage.
    let (_, snap) = evaluate(store, planned_idx)?;
    ensure!(
        snap.uncertain.is_empty() && snap.digest() == digest,
        "Tests, memories or sources changed since this plan, or the snapshot is uncertain"
    );
    let dir = store.auxiliary("regression")?;
    fs::create_dir_all(&dir)?;
    ensure!(real_dir(&dir)?, "Unsafe regression storage");
    let lock_path = dir.join(".lock");
    match fs::symlink_metadata(&lock_path) {
        Ok(meta) => ensure!(
            meta.is_file() && !linked(&meta),
            "Refusing unsafe lock file"
        ),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)?;
    lock.lock()?;
    // The sources may have changed during the tests or while waiting for
    // another acceptance. Use the same fresh index for hashes and edges.
    let idx = crate::intel::scan(store, false)?;
    let (config, snap) = evaluate(store, &idx)?;
    ensure!(
        snap.uncertain.is_empty(),
        "Cannot accept an uncertain snapshot: {}",
        snap.uncertain.join(", ")
    );
    ensure!(
        snap.digest() == digest,
        "Tests, memories or sources changed since this plan. Plan and test again."
    );
    let edges = mapping::resolve(&store.root, &idx.files);
    ensure!(edges.len() <= MAX_EDGES, "Too many dependency edges");
    let project = project_key(store);
    let baseline = Baseline {
        schema: SCHEMA,
        project: project.clone(),
        digest: digest.to_owned(),
        config: config.digest.clone(),
        tests: config
            .tests
            .iter()
            .map(|t| (t.id.clone(), t.fingerprint.clone()))
            .collect(),
        files: snap.files,
        data: snap.data,
        project_files: snap.project,
        edges,
    };
    let body = serde_json::to_vec(&baseline)?;
    ensure!(
        body.len() as u64 + 256 <= MAX_BASELINE,
        "Baseline exceeds size limit"
    );
    let target = dir.join(BASELINE_FILE);
    if let Ok(meta) = fs::symlink_metadata(&target) {
        ensure!(
            meta.is_file() && !linked(&meta),
            "Refusing unsafe baseline file"
        );
    }
    let mut temp = NamedTempFile::new_in(&dir)?;
    writeln!(temp, "{}", header(&project, &body))?;
    temp.write_all(&body)?;
    temp.as_file().sync_all()?;
    temp.persist(&target)?;
    drop(lock);
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intel::index;
    use std::path::PathBuf;
    struct Game {
        _temp: tempfile::TempDir,
        root: PathBuf,
        store: Store,
    }

    impl Game {
        fn new(files: &[(&str, &str)]) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("game");
            fs::create_dir_all(root.join(".braindead")).unwrap();
            for (path, data) in files {
                write(&root, path, data);
            }
            let store = Store::open_in(&root, true, Some(temp.path().join("home"))).unwrap();
            Game {
                _temp: temp,
                root,
                store,
            }
        }

        fn idx(&self) -> Index {
            index::build(
                &self.store.root,
                &self.store.auxiliary("index").unwrap(),
                false,
            )
            .unwrap()
        }

        fn plan(&self, changed: Option<&str>) -> Value {
            let idx = self.idx();
            let edges = mapping::resolve(&self.store.root, &idx.files);
            plan(&self.store, &idx, &edges, changed).unwrap()
        }

        fn plan_err(&self) -> String {
            let idx = self.idx();
            let edges = mapping::resolve(&self.store.root, &idx.files);
            format!("{:#}", plan(&self.store, &idx, &edges, None).unwrap_err())
        }

        fn accept(&self, plan: &Value) {
            accept(&self.store, &self.idx(), plan["digest"].as_str().unwrap()).unwrap();
        }

        fn tests_json(&self, value: Value) {
            write(&self.root, ".braindead/tests.json", &value.to_string());
        }

        fn memory(&self, id: &str, kind: &str, text: &str, path: Option<&str>, helpful: u32) {
            let mut entry = json!({"schema":1,"id":id,"scope":"project","kind":kind,
                "title":"Guarded rule","text":text,"tags":[],
                "created":"2026-12-01T00:00:00.000000Z","updated":"2026-12-01T00:00:00.000000Z"});
            if let Some(p) = path {
                let raw = fs::read_to_string(self.root.join(p))
                    .unwrap()
                    .replace("\r\n", "\n");
                entry["path"] = json!(p);
                entry["digest"] = json!(blake3::hash(raw.as_bytes()).to_hex().to_string());
            }
            if helpful > 0 {
                entry["helpful"] = json!(helpful);
            }
            write(
                &self.root,
                &format!(".braindead/entries/{id}.json"),
                &entry.to_string(),
            );
        }
    }

    fn write(root: &Path, rel: &str, data: &str) {
        let file = root.join(rel);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data).unwrap();
    }

    fn ids(list: &Value) -> Vec<&str> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap())
            .collect()
    }

    fn reasons<'a>(plan: &'a Value, id: &str) -> Vec<&'a str> {
        plan["selected"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == id)
            .unwrap()["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.as_str().unwrap())
            .collect()
    }

    const CHAIN: &[(&str, &str)] = &[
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

    fn chain() -> Game {
        let g = Game::new(CHAIN);
        g.tests_json(json!({"schema":1,"tests":[
            {"id":"a_chain","paths":["tests/ATest.luau"],"check":"AChainPassed","timeout":60},
            {"id":"other","paths":["tests/OtherTest.luau"],"check":"OtherPassed","timeout":30}]}));
        g
    }

    #[test]
    fn initial_plan_selects_all_then_accepted_baseline_selects_none() {
        let g = chain();
        let first = g.plan(None);
        assert_eq!(first["baseline"], "none");
        assert_eq!(first["all"], true);
        assert_eq!(ids(&first["selected"]), ["a_chain", "other"]);
        assert_eq!(
            first["selected"][0]["expression"],
            "shared.AChainPassed == true"
        );
        assert_eq!(first["selected"][0]["timeout"], 60);
        assert_eq!(first["acceptable"], true);
        assert!(
            !g.store.auxiliary("regression").unwrap().exists(),
            "plan must not write"
        );
        g.accept(&first);
        let second = g.plan(None);
        assert_eq!(second["baseline"], "accepted");
        assert_eq!(second["all"], false);
        assert!(second["selected"].as_array().unwrap().is_empty());
        assert_eq!(ids(&second["skipped"]), ["a_chain", "other"]);
        assert_eq!(second["digest"], first["digest"]);
        // Same input, same output.
        assert_eq!(g.plan(None), second);
    }

    #[test]
    fn reverse_impact_selects_only_dependent_tests() {
        let g = chain();
        g.accept(&g.plan(None));
        write(&g.root, "src/C.luau", "return 3");
        let p = g.plan(None);
        assert_eq!(ids(&p["selected"]), ["a_chain"]);
        assert_eq!(ids(&p["skipped"]), ["other"]);
        assert!(
            reasons(&p, "a_chain")[0]
                .starts_with("impacted:tests/ATest.luau by src/C.luau depth 3")
        );
        assert_eq!(
            p["changed"],
            json!([{"path":"src/C.luau","change":"modified"}])
        );
        write(&g.root, "tests/OtherTest.luau", "return 9");
        let p = g.plan(None);
        assert_eq!(ids(&p["selected"]), ["a_chain", "other"]);
        assert_eq!(reasons(&p, "other"), ["changed:tests/OtherTest.luau"]);
    }

    #[test]
    fn deleted_file_propagates_through_baseline_edges() {
        let g = chain();
        g.accept(&g.plan(None));
        fs::remove_file(g.root.join("src/C.luau")).unwrap();
        let p = g.plan(None);
        assert_eq!(
            p["changed"],
            json!([{"path":"src/C.luau","change":"removed"}])
        );
        assert_eq!(ids(&p["selected"]), ["a_chain"]);
        assert!(
            reasons(&p, "a_chain")
                .iter()
                .any(|r| r.starts_with("impacted:tests/ATest.luau by src/C.luau"))
        );
    }

    #[test]
    fn added_unrelated_file_does_not_select_but_explicit_paths_only_add() {
        let g = chain();
        g.accept(&g.plan(None));
        write(&g.root, "src/New.luau", "return 0");
        let p = g.plan(None);
        assert_eq!(
            p["changed"],
            json!([{"path":"src/New.luau","change":"added"}])
        );
        assert!(p["selected"].as_array().unwrap().is_empty());
        let p = g.plan(Some("src/Other.luau\r\n\n"));
        assert_eq!(ids(&p["selected"]), ["other"]);
        assert!(
            p["changed"]
                .as_array()
                .unwrap()
                .contains(&json!({"path":"src/Other.luau","change":"explicit"}))
        );
        let p = g.plan(Some("assets/Map.rbxm"));
        assert_eq!(p["all"], true);
        assert_eq!(
            reasons(&p, "other"),
            ["explicit_non_script:assets/Map.rbxm"]
        );
        for bad in [
            "../x.luau",
            "/abs.luau",
            "a\\b.luau",
            "C:/x.luau",
            ".git/x.luau",
            "a/./b.luau",
        ] {
            let idx = g.idx();
            assert!(plan(&g.store, &idx, &[], Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn wally_dependency_updates_run_all_checks() {
        let g = chain();
        for path in ["wally.toml", "wally.lock"] {
            write(&g.root, path, "version1");
            g.accept(&g.plan(None));
            write(&g.root, path, "version2");
            let plan = g.plan(None);
            assert_eq!(plan["all"], true);
            assert_eq!(
                reasons(&plan, "a_chain"),
                [format!("project_file_changed:{path}")]
            );
        }
    }

    #[test]
    fn project_file_and_config_changes() {
        let g = chain();
        write(
            &g.root,
            "default.project.json",
            r#"{"name":"x","tree":{"$path":"src"}}"#,
        );
        g.accept(&g.plan(None));
        assert!(g.plan(None)["selected"].as_array().unwrap().is_empty());
        write(
            &g.root,
            "default.project.json",
            r#"{"name":"y","tree":{"$path":"src"}}"#,
        );
        let p = g.plan(None);
        assert_eq!(p["all"], true);
        assert_eq!(
            reasons(&p, "a_chain"),
            ["project_file_changed:default.project.json"]
        );
        g.accept(&p);
        g.tests_json(json!({"schema":1,"tests":[
            {"id":"a_chain","paths":["tests/ATest.luau"],"check":"AChainPassed","timeout":61},
            {"id":"other","paths":["tests/OtherTest.luau"],"check":"OtherPassed","timeout":30},
            {"id":"fresh","paths":["src/C.luau"],"check":"FreshPassed","timeout":5}]}));
        let p = g.plan(None);
        assert_eq!(ids(&p["selected"]), ["a_chain", "fresh"]);
        assert_eq!(reasons(&p, "a_chain"), ["config_changed"]);
        assert_eq!(reasons(&p, "fresh"), ["new_test"]);
    }

    #[test]
    fn memories_link_tests_and_changes_reselect() {
        let g = chain();
        g.memory(
            "p-00000000000000aa",
            "fix",
            "C returns one",
            Some("src/C.luau"),
            1,
        );
        g.memory("p-00000000000000bb", "decision", "Other stays", None, 0);
        g.tests_json(json!({"schema":1,"tests":[
            {"id":"a_chain","paths":["tests/ATest.luau"],"memories":["p-00000000000000aa"],"check":"AChainPassed","timeout":60},
            {"id":"other","paths":["tests/OtherTest.luau"],"memories":["p-00000000000000bb"],"check":"OtherPassed","timeout":30}]}));
        let p = g.plan(None);
        assert_eq!(p["selected"][0]["memories"], json!(["p-00000000000000aa"]));
        assert_eq!(p["selected"][0]["memory_status"][0]["confirmed"], true);
        assert_eq!(
            p["selected"][0]["memory_status"][0]["source_status"],
            "unchanged"
        );
        assert!(
            p["warnings"][0]
                .as_str()
                .unwrap()
                .contains("p-00000000000000bb is not confirmed")
        );
        g.accept(&p);
        // A vote changes nothing that a test guards.
        g.memory("p-00000000000000bb", "decision", "Other stays", None, 3);
        assert!(g.plan(None)["selected"].as_array().unwrap().is_empty());
        g.memory(
            "p-00000000000000bb",
            "decision",
            "Other changed its rule",
            None,
            3,
        );
        let p = g.plan(None);
        assert_eq!(ids(&p["selected"]), ["other"]);
        assert_eq!(reasons(&p, "other"), ["config_changed"]);
        g.accept(&p);
        fs::remove_file(g.root.join(".braindead/entries/p-00000000000000bb.json")).unwrap();
        assert!(
            g.plan_err()
                .contains("memory p-00000000000000bb is unavailable")
        );
    }

    #[test]
    fn rejects_unsafe_or_executable_configuration() {
        let g = Game::new(CHAIN);
        assert!(g.plan_err().contains("No .braindead/tests.json"));
        let test = |extra: Value| {
            let mut t = json!({"id":"t","paths":["src/A.luau"],"check":"Ok","timeout":5});
            for (k, v) in extra.as_object().unwrap() {
                t[k] = v.clone();
            }
            json!({"schema":1,"tests":[t]})
        };
        let cases = [
            test(json!({"command":"rbx test"})),
            test(json!({"id":"1bad"})),
            test(json!({"id":"bad-id"})),
            test(json!({"id":"x".repeat(65)})),
            test(json!({"check":"end"})),
            test(json!({"check":"a.b"})),
            test(json!({"check":"x == true or os"})),
            test(json!({"timeout":0})),
            test(json!({"timeout":MAX_TIMEOUT + 1})),
            test(json!({"timeout":1.5})),
            test(json!({"timeout":"5"})),
            test(json!({"paths":[]})),
            test(json!({"paths":["../outside.luau"]})),
            test(json!({"paths":["src\\A.luau"]})),
            test(json!({"paths":["src/A.luau","src/A.luau"]})),
            test(json!({"paths":["src/Missing.luau"]})),
            test(json!({"paths":["src/a.luau"]})),
            test(json!({"paths":["src/A.txt"]})),
            test(json!({"paths":[".braindead/x.luau"]})),
            test(json!({"memories":["l-00000000000000aa"]})),
            test(json!({"memories":["p-00000000000000AA"]})),
            test(json!({"memories":["p-00000000000000aa"]})),
            json!({"schema":2,"tests":[]}),
            json!({"schema":1,"tests":[]}),
            json!({"schema":1,"tests":[
                {"id":"t","paths":["src/A.luau"],"check":"Ok","timeout":5},
                {"id":"T","paths":["src/B.luau"],"check":"Ok2","timeout":5}]}),
            json!({"schema":1,"tests":[
                {"id":"t","paths":["src/A.luau"],"check":"Ok","timeout":5},
                {"id":"u","paths":["src/B.luau"],"check":"Ok","timeout":5}]}),
        ];
        for case in cases {
            g.tests_json(case.clone());
            assert!(plan(&g.store, &g.idx(), &[], None).is_err(), "{case}");
            assert!(accept(&g.store, &g.idx(), &"0".repeat(64)).is_err());
        }
        write(
            &g.root,
            ".braindead/tests.json",
            "\u{feff}{\"schema\":1,\"tests\":[]}",
        );
        assert!(g.plan_err().contains("BOM"));
        write(
            &g.root,
            ".braindead/tests.json",
            &" ".repeat(MAX_CONFIG as usize + 1),
        );
        assert!(g.plan_err().contains("Unsafe"));
        let many: Vec<_> = (0..=MAX_TESTS)
            .map(|i| json!({"id":format!("t{i}"),"paths":["src/A.luau"],"check":format!("C{i}"),"timeout":1}))
            .collect();
        g.tests_json(json!({"schema":1,"tests":many}));
        assert!(g.plan_err().contains("Declare"));
        assert!(!g.store.auxiliary("regression").unwrap().exists());
    }

    #[test]
    fn accept_requires_unchanged_snapshot_and_certain_index() {
        let g = chain();
        let p = g.plan(None);
        write(&g.root, "src/C.luau", "return 5");
        let err = accept(&g.store, &g.idx(), p["digest"].as_str().unwrap()).unwrap_err();
        assert!(err.to_string().contains("changed since this plan"));
        assert!(
            !g.store
                .auxiliary("regression")
                .unwrap()
                .join(BASELINE_FILE)
                .exists()
        );
        let p = g.plan(None);
        g.tests_json(json!({"schema":1,"tests":[
            {"id":"a_chain","paths":["tests/ATest.luau"],"check":"AChainPassed","timeout":59}]}));
        assert!(accept(&g.store, &g.idx(), p["digest"].as_str().unwrap()).is_err());
        assert!(accept(&g.store, &g.idx(), "not-a-digest").is_err());
        fs::write(g.root.join("src/Broken.luau"), [0xff, 0xfe]).unwrap();
        let p = g.plan(None);
        assert_eq!(p["acceptable"], false);
        assert_eq!(p["all"], true);
        assert_eq!(
            reasons(&p, "a_chain"),
            ["no_baseline", "uncertain:index_skipped:1"]
        );
        assert!(accept(&g.store, &g.idx(), p["digest"].as_str().unwrap()).is_err());
    }

    #[test]
    fn acceptance_rechecks_luau_even_when_the_supplied_index_still_matches() {
        let g = chain();
        g.accept(&g.plan(None));
        write(&g.root, "src/Other.luau", "return 3");
        let p = g.plan(None);
        assert_eq!(ids(&p["selected"]), ["other"]);
        let planned_idx = g.idx();

        // Model the edit that happens while the runner waits for the lock.
        write(&g.root, "src/C.luau", "return 5");
        let err = accept(&g.store, &planned_idx, p["digest"].as_str().unwrap()).unwrap_err();
        assert!(err.to_string().contains("changed since this plan"));
        let next = g.plan(None);
        assert_eq!(next["baseline"], "accepted");
        assert_eq!(ids(&next["selected"]), ["a_chain", "other"]);
    }

    #[test]
    fn corrupted_or_foreign_baseline_selects_everything() {
        let g = chain();
        g.accept(&g.plan(None));
        let file = g.store.auxiliary("regression").unwrap().join(BASELINE_FILE);
        let mut text = fs::read_to_string(&file).unwrap();
        text = text.replacen("\"timeout\"", "\"timeouts\"", 1).replacen(
            "tests/OtherTest.luau",
            "tests/0therTest.luau",
            1,
        );
        fs::write(&file, text).unwrap();
        let p = g.plan(None);
        assert_eq!(p["baseline"], "invalid");
        assert_eq!(p["all"], true);
        assert!(
            p["warnings"][0]
                .as_str()
                .unwrap()
                .contains("invalid regression baseline")
        );
        g.accept(&p);
        assert_eq!(g.plan(None)["baseline"], "accepted");
    }

    #[test]
    fn dynamic_dependencies_are_conservative() {
        let g = Game::new(&[
            (
                "src/Loader.luau",
                "local m = require(script.Parent:FindFirstChild(name))\nreturn m",
            ),
            ("src/Lone.luau", "return 1"),
            (
                "tests/LoaderTest.luau",
                "return require(script.Parent.Parent.src.Loader)",
            ),
            (
                "tests/LoneTest.luau",
                "return require(script.Parent.Parent.src.Lone)",
            ),
        ]);
        g.tests_json(json!({"schema":1,"tests":[
            {"id":"loader","paths":["tests/LoaderTest.luau"],"check":"LoaderPassed","timeout":5},
            {"id":"lone","paths":["tests/LoneTest.luau"],"check":"LonePassed","timeout":5}]}));
        g.accept(&g.plan(None));
        assert!(g.plan(None)["selected"].as_array().unwrap().is_empty());
        write(&g.root, "src/Unrelated.luau", "return 7");
        let p = g.plan(None);
        assert_eq!(ids(&p["selected"]), ["loader"]);
        assert!(
            reasons(&p, "loader")[0].starts_with("uncertain:dynamic_dependency:src/Loader.luau:1")
        );
    }

    #[test]
    fn data_files_in_source_roots_select_every_test() {
        let g = chain();
        write(&g.root, "src/Map.rbxm", "\u{0}binary model");
        write(&g.root, "src/Config.json", "{\"price\":5}");
        // Outside source roots, internal or vendored: never tracked.
        write(&g.root, "docs/Notes.txt", "a");
        write(&g.root, "build/Game.rbxmx", "<roblox/>");
        write(&g.root, "src/node_modules/pkg.json", "{}");
        let first = g.plan(None);
        assert_eq!(first["acceptable"], true);
        g.accept(&first);
        let file = g.store.auxiliary("regression").unwrap().join(BASELINE_FILE);
        let baseline = fs::read_to_string(file).unwrap();
        assert!(baseline.contains("src/Map.rbxm") && !baseline.contains("binary model"));
        assert!(!baseline.contains("docs/Notes.txt") && !baseline.contains("build/"));
        assert!(!baseline.contains("node_modules") && !baseline.contains("entries/"));
        assert!(g.plan(None)["selected"].as_array().unwrap().is_empty());

        for (edit, path, change) in [
            ("modify", "src/Config.json", "modified"),
            ("add", "tests/Fixture.model.json", "added"),
            ("add", "src/Readme.txt", "added"),
            ("remove", "src/Map.rbxm", "removed"),
        ] {
            match edit {
                "remove" => fs::remove_file(g.root.join(path)).unwrap(),
                "modify" => write(&g.root, path, "{\"price\":6}"),
                _ => write(&g.root, path, "{}"),
            }
            let p = g.plan(None);
            assert_eq!(p["all"], true, "{path}");
            assert_eq!(ids(&p["selected"]), ["a_chain", "other"]);
            assert_eq!(reasons(&p, "other"), [format!("data_changed:{path}")]);
            assert_eq!(p["changed"], json!([{"path":path,"change":change}]));
            assert_eq!(p["acceptable"], true);
            g.accept(&p);
            assert!(g.plan(None)["selected"].as_array().unwrap().is_empty());
        }

        // Unrelated or excluded places still select nothing.
        write(&g.root, "docs/Notes.txt", "b");
        write(&g.root, "build/Game.rbxmx", "<roblox>2</roblox>");
        write(&g.root, "src/node_modules/pkg.json", "{\"v\":2}");
        assert!(g.plan(None)["selected"].as_array().unwrap().is_empty());
        // Luau is hashed once, by the index, not again as data.
        write(&g.root, "src/C.luau", "return 4");
        let p = g.plan(None);
        assert_eq!(p["all"], false);
        assert_eq!(
            p["changed"],
            json!([{"path":"src/C.luau","change":"modified"}])
        );
    }

    #[test]
    fn project_mounts_add_data_roots_and_many_changes_are_summarised() {
        let g = chain();
        write(
            &g.root,
            "default.project.json",
            r#"{"name":"x","tree":{"$className":"DataModel",
                "ServerScriptService":{"$path":"src"},
                "ReplicatedStorage":{"Assets":{"$path":"./assets/models"},"Opt":{"$path":{"optional":"extra"}}},
                "Outside":{"$path":"../outside"},"Pkgs":{"$path":"Packages"}}}"#,
        );
        write(&g.root, "assets/models/Car.rbxmx", "<roblox/>");
        write(&g.root, "assets/Icon.png", "png");
        write(&g.root, "Packages/Dep.json", "{}");
        g.accept(&g.plan(None));
        assert!(g.plan(None)["selected"].as_array().unwrap().is_empty());
        write(&g.root, "assets/models/Car.rbxmx", "<roblox>2</roblox>");
        let p = g.plan(None);
        assert_eq!(
            reasons(&p, "a_chain"),
            ["data_changed:assets/models/Car.rbxmx"]
        );
        g.accept(&p);
        write(&g.root, "extra/Level.txt", "1");
        assert_eq!(
            reasons(&g.plan(None), "other"),
            ["data_changed:extra/Level.txt"]
        );
        write(&g.root, "Packages/Dep.json", "{\"v\":2}");
        for i in 0..10 {
            write(&g.root, &format!("assets/Bulk{i}.json"), "{}");
        }
        let p = g.plan(None);
        let r = reasons(&p, "other");
        assert_eq!(r.len(), MAX_DATA_REASONS + 1);
        assert_eq!(r[0], "data_changed:assets/Bulk0.json");
        assert_eq!(r[MAX_DATA_REASONS], "data_changed_more:3");
        assert_eq!(p["changed_total"], 11);
    }

    #[test]
    fn oversized_data_is_uncertain_and_never_accepted() {
        let g = chain();
        g.accept(&g.plan(None));
        write(
            &g.root,
            "src/Huge.bin",
            &"x".repeat(MAX_DATA_FILE as usize + 1),
        );
        let p = g.plan(None);
        assert_eq!(p["acceptable"], false);
        assert_eq!(p["all"], true);
        assert!(
            reasons(&p, "other").contains(&"uncertain:data_file_too_large:src/Huge.bin"),
            "{p}"
        );
        assert!(accept(&g.store, &g.idx(), p["digest"].as_str().unwrap()).is_err());
        fs::remove_file(g.root.join("src/Huge.bin")).unwrap();
        assert!(g.plan(None)["selected"].as_array().unwrap().is_empty());
    }

    #[test]
    fn baseline_without_data_section_selects_everything() {
        let g = chain();
        write(&g.root, "src/Config.json", "{}");
        g.accept(&g.plan(None));
        let file = g.store.auxiliary("regression").unwrap().join(BASELINE_FILE);
        let text = fs::read_to_string(&file).unwrap();
        let (_, body) = text.split_once('\n').unwrap();
        let mut b: Value = serde_json::from_str(body).unwrap();
        // A pre-data baseline: digest no longer matches, so everything runs.
        b.as_object_mut().unwrap().remove("data");
        let body = serde_json::to_vec(&b).unwrap();
        let project = project_key(&g.store);
        let mut out = format!("{}\n", header(&project, &body)).into_bytes();
        out.extend_from_slice(&body);
        fs::write(&file, out).unwrap();
        let p = g.plan(None);
        assert_eq!(p["baseline"], "invalid");
        assert_eq!(p["all"], true);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn linked_data_directories_are_not_followed() {
        let g = chain();
        let outside = g._temp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("Secret.json"), "{\"external\":true}").unwrap();
        let link = g.root.join("src").join("Linked");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&outside, &link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(&outside, &link);
        if made.is_err() {
            return; // Windows without symlink privilege.
        }
        let p = g.plan(None);
        assert_eq!(p["acceptable"], false);
        assert!(
            p["uncertain"]
                .as_array()
                .unwrap()
                .contains(&json!("data_linked:src/Linked")),
            "{p}"
        );
        assert!(accept(&g.store, &g.idx(), p["digest"].as_str().unwrap()).is_err());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn linked_configuration_is_rejected() {
        let g = chain();
        let outside = g._temp.path().join("outside.json");
        fs::write(
            &outside,
            json!({"schema":1,"tests":[
            {"id":"t","paths":["src/A.luau"],"check":"Ok","timeout":5}]})
            .to_string(),
        )
        .unwrap();
        let target = g.root.join(".braindead/tests.json");
        fs::remove_file(&target).unwrap();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&outside, &target);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&outside, &target);
        if made.is_err() {
            return; // Windows without symlink privilege.
        }
        assert!(g.plan_err().contains("Unsafe"));
    }

    /// End-to-end on the parcel-shop example: declare tests, plan, accept,
    /// change a source, plan the affected subset and accept again.
    #[test]
    fn parcel_shop_end_to_end() {
        let mut example = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        while !example
            .join("examples/parcel-shop/default.project.json")
            .is_file()
        {
            assert!(example.pop(), "examples/parcel-shop not found");
        }
        let source = example.join("examples/parcel-shop");
        let g = Game::new(&[]);
        fn copy(from: &Path, to: &Path) {
            for item in fs::read_dir(from).unwrap() {
                let item = item.unwrap();
                let target = to.join(item.file_name());
                if item.file_type().unwrap().is_dir() {
                    fs::create_dir_all(&target).unwrap();
                    copy(&item.path(), &target);
                } else {
                    fs::copy(item.path(), target).unwrap();
                }
            }
        }
        copy(&source, &g.root);
        write(
            &g.root,
            "tests/Completion.server.luau",
            "-- Minimal completion flag for the fixed Renium check.\nshared.ParcelShopTestsPassed = false\nlocal ok = pcall(require, script.Parent[\"ShopService.spec\"])\nshared.ParcelShopTestsPassed = ok\n",
        );
        g.memory(
            "p-0000000000000f1c",
            "fix",
            "Bulk discount rounds down: 5 small parcels cost 68",
            Some("src/server/Pricing.luau"),
            1,
        );
        g.tests_json(json!({"schema":1,"tests":[
            {"id":"parcel_shop","paths":["tests/ShopService.spec.luau","tests/RunTests.server.luau","tests/Completion.server.luau"],
             "memories":["p-0000000000000f1c"],"check":"ParcelShopTestsPassed","timeout":120},
            {"id":"client_flow","paths":["src/client/ShopClient.client.luau"],"check":"ClientFlowPassed","timeout":180}]}));
        let first = g.plan(None);
        assert_eq!(ids(&first["selected"]), ["client_flow", "parcel_shop"]);
        g.accept(&first);
        assert!(g.plan(None)["selected"].as_array().unwrap().is_empty());

        // The hook is only loaded dynamically by the server. The shop spec
        // never reaches it; the client reaches the server through remotes.
        write(
            &g.root,
            "src/server/Hooks/AuditLog.luau",
            "return { onReceipt = function() end }\n",
        );
        let p = g.plan(None);
        assert_eq!(ids(&p["selected"]), ["client_flow"]);
        assert_eq!(ids(&p["skipped"]), ["parcel_shop"]);
        assert!(
            reasons(&p, "client_flow")
                .iter()
                .all(|r| r.starts_with("uncertain:"))
        );
        g.accept(&p);

        let pricing = fs::read_to_string(g.root.join("src/server/Pricing.luau")).unwrap();
        write(
            &g.root,
            "src/server/Pricing.luau",
            &format!("{pricing}\n-- regression edit\n"),
        );
        let p = g.plan(None);
        let shop = reasons(&p, "parcel_shop");
        assert!(
            shop.iter().any(|r| r
                .starts_with("impacted:tests/ShopService.spec.luau by src/server/Pricing.luau")),
            "{shop:?}"
        );
        assert!(shop.contains(&"memory_path:p-0000000000000f1c:src/server/Pricing.luau"));
        assert!(shop.contains(&"config_changed"), "memory source changed");
        let row = &p["selected"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == "parcel_shop")
            .unwrap();
        assert_eq!(row["expression"], "shared.ParcelShopTestsPassed == true");
        assert_eq!(row["memory_status"][0]["source_status"], "changed");
        g.accept(&p);
        assert!(g.plan(None)["selected"].as_array().unwrap().is_empty());
    }

    fn rows(n: usize) -> Vec<Value> {
        (0..n).map(|i| json!({"id":format!("t{i:02}")})).collect()
    }

    fn sample(selected: usize, changed: usize, changed_total: usize) -> Value {
        json!({
            "schema":SCHEMA,"baseline":"none","all":true,
            "selected":rows(selected),"skipped":[],
            "changed":rows(changed),"changed_total":changed_total,
            "impacted":[],"impacted_total":0,
            "digest":"d","config_digest":"c","acceptable":true,
            "warnings":["w"],
        })
    }

    #[test]
    fn page_keeps_small_plans_whole_and_adds_only_paging_fields() {
        let full = sample(2, 1, 1);
        let p = page(full.clone(), None, None).unwrap();
        for (k, v) in full.as_object().unwrap() {
            assert_eq!(&p[k], v, "field {k} changed");
        }
        assert_eq!(p["selected_total"], 2);
        assert_eq!(p["skipped_total"], 0);
        assert_eq!(p["warnings_total"], 1);
        assert_eq!(p["uncertain_total"], 0);
        assert!(p.get("uncertain").is_none());
        assert_eq!(p["limit"], PAGE_DEFAULT);
        assert_eq!(p["offset"], 0);
        assert_eq!(p["next_offset"], Value::Null);
        assert_eq!(p["truncated"], false);
        assert_eq!(p["capped"], json!([]));
        assert!(page(p, None, None).is_err(), "paging twice");
    }

    #[test]
    fn page_cuts_every_list_with_one_offset() {
        let p = page(sample(12, 3, 3), Some(5), Some(5)).unwrap();
        assert_eq!(p["selected"], json!(rows(12)[5..10]));
        assert_eq!(p["changed"], json!([]));
        assert_eq!(p["selected_total"], 12);
        assert_eq!(p["changed_total"], 3);
        assert_eq!(p["next_offset"], 10);
        assert_eq!(p["truncated"], true);
        let last = page(sample(12, 3, 3), Some(5), Some(10)).unwrap();
        assert_eq!(last["selected"], json!(rows(12)[10..]));
        assert_eq!(last["next_offset"], Value::Null);
        assert_eq!(last["truncated"], true);
        let beyond = page(sample(12, 3, 3), Some(5), Some(usize::MAX)).unwrap();
        assert_eq!(beyond["selected"], json!([]));
        assert_eq!(beyond["next_offset"], Value::Null);
    }

    #[test]
    fn page_marks_lists_the_plan_already_capped() {
        let p = page(
            sample(1, MAX_REPORTED, MAX_REPORTED + 40),
            Some(PAGE_MAX),
            Some(MAX_REPORTED - 10),
        )
        .unwrap();
        assert_eq!(p["changed"].as_array().unwrap().len(), 10);
        assert_eq!(p["changed_total"], MAX_REPORTED + 40);
        assert_eq!(p["changed_reported"], MAX_REPORTED);
        assert_eq!(p["capped"], json!(["changed"]));
        assert_eq!(p["capped_at"], MAX_REPORTED);
        assert_eq!(p["next_offset"], Value::Null);
        assert_eq!(p["truncated"], true);
    }

    #[test]
    fn page_rejects_bad_limits_and_shapes() {
        assert!(page(sample(1, 0, 0), Some(0), None).is_err());
        assert!(page(sample(1, 0, 0), Some(PAGE_MAX + 1), None).is_err());
        assert!(page(sample(1, 0, 0), Some(PAGE_MAX), None).is_ok());
        let mut bad = sample(1, 0, 0);
        bad["selected"] = json!("x");
        assert!(page(bad, None, None).is_err());
        let mut low = sample(1, 2, 0);
        low["changed_total"] = json!(1);
        assert!(page(low, None, None).is_err());
        assert!(page(json!([]), None, None).is_err());
    }
}
