//! Derived, disposable Luau index. Only the live directory walk, or the
//! component-by-component check in [`verified_source`], supplies paths to open.
//!
//! A warm run reads only what it cannot vouch for. Each cache record keeps the
//! change stamp its content was hashed under (file id, size, write time and
//! status change time; see [`listing::Stamp`]). A file is trusted without a
//! read only when the live stamp equals the recorded one and the record is
//! settled: the read happened a full timestamp granule after the newest time
//! in the stamp, and the stamp seen through the open handle matched the
//! listing. Some filesystems can report stale directory metadata, including
//! NTFS after a write through another name. [`Check::Fast`] rereads a random
//! sample of trusted files. A mismatch makes the run read every file. Use
//! [`Check::Verify`] where status or content must be confirmed.
mod listing;

use self::listing::{Item, Stamp};
use super::luau::{self, Facts};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs::{self, File, Metadata, OpenOptions},
    hash::{BuildHasher, RandomState},
    io::{ErrorKind, Read, Write},
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tempfile::NamedTempFile;

// Increment when parsing semantics or the serialized facts change.
// 2: remote facts gained fields.
// 4: require paths distinguish named children from Parent properties.
// 5: records carry change stamps; facts follow the record after a tab.
const SCHEMA: u32 = 5;
// The schema lives in the header, so the file name stays the same across
// versions. Keeping the 0.3 name means an upgrade rewrites one file in place
// instead of leaving one more file per version behind; nothing is deleted.
const CACHE_FILE: &str = "luau-v1.cache";
const MAGIC: &str = "braindead-luau";
const REJECT: &str = "Not an indexed Luau file in this game";
/// Set to `verify` to read and hash every file on each run.
const CHECK_ENV: &str = "BRAINDEAD_INDEX_CHECK";
const MAX_PATH: usize = 4096;
const MAX_SOURCE: u64 = 4 * 1024 * 1024;
const MAX_INPUT: u64 = 256 * 1024 * 1024;
const MAX_CACHE: u64 = 64 * 1024 * 1024;
const MAX_FILES: usize = 32_768;
const MAX_ENTRIES: usize = 250_000;
const MAX_DEPTH: usize = 64;
/// Both full_moon and the AST visitor recurse. A nested Luau table can
/// exhaust the Windows main stack in debug builds, so every parse, including
/// destruction of its tree, runs on a worker with this stack.
const STACK: usize = 16 * 1024 * 1024;
const WORKERS: usize = 8;
/// Timestamp granule margins in nanoseconds: kernel clock ticks are at most
/// ~16 ms; FAT stores 2 s and some shares whole seconds.
const FINE_MARGIN: i64 = 100_000_000;
const COARSE_MARGIN: i64 = 3_000_000_000;
/// One in this many trusted files is reread on each fast run.
const SAMPLE: u64 = 32;
/// Rewrite an otherwise unchanged cache once this many records got new
/// stamps (a checkout or mass touch), so later runs need not reread them.
const REFRESH: usize = 64;
/// Longest pause before saving that lets just-written files settle.
const MAX_SETTLE: i64 = 250_000_000;

/// A report whose write time can be restored needs a settled change time
/// in its own right. A fine mtime cannot vouch for a coarse change clock.
pub(crate) fn report_times_settled(modified: i64, changed: i64, before: i64) -> bool {
    [modified, changed].into_iter().all(|time| {
        let margin = if time % 1_000_000_000 == 0 {
            COARSE_MARGIN
        } else {
            FINE_MARGIN
        };
        time > 0 && before.saturating_sub(time) >= margin
    })
}

/// Windows file metadata omits ChangeTime. Reuse the handle query from
/// the index for callers that must detect a restored last-write time.
#[cfg(windows)]
pub(crate) fn file_change_time(file: &File) -> Option<i64> {
    let stamp = listing::opened(file).ok()?;
    (stamp.changed > 0).then_some(stamp.changed)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    pub path: String,
    pub hash: String,
    pub side: String,
    pub facts: Facts,
}

#[derive(Debug)]
pub struct Index {
    pub files: Vec<Source>,
    pub stats: Value,
    pub warnings: Vec<String>,
}

/// How much a build may take from the cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// Trust settled stamps; read changed files and a random sample.
    Fast,
    /// Read and hash every file; reparse only changed content.
    Verify,
    /// Ignore the cache and parse every file.
    Rebuild,
}

impl Check {
    fn label(self) -> &'static str {
        match self {
            Check::Fast => "fast",
            Check::Verify => "verify",
            Check::Rebuild => "rebuild",
        }
    }
}

struct Tuning {
    fine: i64,
    coarse: i64,
    sample: u64,
}

const TUNING: Tuning = Tuning {
    fine: FINE_MARGIN,
    coarse: COARSE_MARGIN,
    sample: SAMPLE,
};

fn linked(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT also identifies directory junctions.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn side(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    let stem = lower
        .rsplit_once('.')
        .map_or(lower.as_str(), |(stem, _)| stem);
    for part in stem.rsplit('/') {
        if part.ends_with(".server") {
            return "server";
        }
        if part.ends_with(".client") {
            return "client";
        }
        match part {
            "server" | "serverscriptservice" | "serverstorage" | "serverscripts" => return "server",
            "client"
            | "starterplayer"
            | "starterplayerscripts"
            | "startercharacterscripts"
            | "startergui"
            | "playerscripts"
            | "replicatedfirst"
            | "clientscripts" => return "client",
            "shared" | "replicatedstorage" => return "shared",
            _ => {}
        }
    }
    "unknown"
}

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

/// One name rule for the walk and for targeted access.
fn portable(name: &str) -> bool {
    !name.is_empty() && !name.contains(['\\', ':', '/']) && !name.chars().any(char::is_control)
}

fn is_script(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lua") || ext.eq_ignore_ascii_case("luau"))
}

/// The exact text whose digest is stored as [`Source::hash`].
fn normalize(raw: String) -> String {
    if raw.contains("\r\n") {
        raw.replace("\r\n", "\n")
    } else {
        raw
    }
}

fn cache_path(root: &Path, dir: &Path) -> Result<PathBuf> {
    ensure!(
        dir.is_absolute() && !dir.components().any(|c| c == Component::ParentDir),
        "Expected an absolute index cache directory without '..'"
    );
    // Validate each component before traversing it. Checking only the deepest
    // existing directory misses a junction with real subfolders below it.
    let mut ancestor = None;
    for path in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => break,
            Err(err) => return Err(err.into()),
        };
        // macOS exposes temporary directories through these system aliases.
        #[cfg(target_os = "macos")]
        if path != dir && (path == Path::new("/var") || path == Path::new("/tmp")) {
            continue;
        }
        ensure!(
            meta.is_dir() && !linked(&meta),
            "Unsafe index cache directory"
        );
        ancestor = Some(path);
    }
    let ancestor = ancestor.context("No index cache ancestor")?;
    let base = ancestor.canonicalize()?.join(dir.strip_prefix(ancestor)?);
    ensure!(
        !inside(&base, root),
        "Keep the index cache outside the project"
    );
    fs::create_dir_all(&base)?;
    let folder = base.canonicalize()?;
    ensure!(
        folder == base && !linked(&fs::symlink_metadata(&folder)?) && !inside(&folder, root),
        "Unsafe index cache directory"
    );
    Ok(folder.join(CACHE_FILE))
}

fn inside(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
        || (cfg!(any(windows, target_os = "macos"))
            && path
                .ancestors()
                .any(|p| p.as_os_str().eq_ignore_ascii_case(root.as_os_str())))
}

/// Opens without following a final link where the platform allows it and
/// checks that the handle is a regular, unlinked file.
fn open_regular(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: open a link itself, never its target.
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file() && !linked(&meta), "Not a regular file");
    crate::library::require_single_link(&file)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // Without O_NOFOLLOW in std, compare the opened inode with the entry.
        let entry = fs::symlink_metadata(path)?;
        ensure!(
            !entry.is_symlink() && entry.dev() == meta.dev() && entry.ino() == meta.ino(),
            "File changed while opening"
        );
    }
    Ok(file)
}

/// Reads at most `limit` bytes from an open regular file.
fn read_limited(file: &File, limit: u64) -> Result<Vec<u8>> {
    let len = file.metadata()?.len();
    ensure!(len <= limit, "File exceeds size limit");
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "File grew past size limit");
    Ok(bytes)
}

fn bounded_read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    read_limited(&open_regular(path)?, limit)
}

// A digest covers the exact serialized bytes, independent of the order in which
// a future deserializer iterates maps. The header also binds the cache to its root.
fn header(root: &Path, body: &[u8]) -> String {
    let project = blake3::hash(root.as_os_str().as_encoded_bytes());
    format!("{MAGIC} {SCHEMA} {project} {}", blake3::hash(body))
}

/// The part of a cache record read eagerly. Facts stay raw until reused.
#[derive(Serialize, Deserialize)]
struct Row<'a> {
    #[serde(borrow)]
    path: std::borrow::Cow<'a, str>,
    #[serde(borrow)]
    hash: std::borrow::Cow<'a, str>,
    #[serde(default)]
    stamp: Option<Stamp>,
    #[serde(default)]
    settled: bool,
}

struct Cached {
    hash: String,
    stamp: Option<Stamp>,
    settled: bool,
    /// Serialized facts inside [`Previous::bytes`].
    facts: Range<usize>,
}

#[derive(Default)]
struct Previous {
    bytes: Vec<u8>,
    rows: HashMap<String, Cached>,
}

/// `Ok(None)` means a well-formed cache of another schema: replaced quietly.
fn load(file: &Path, root: &Path) -> Result<Option<Previous>> {
    let bytes = bounded_read(file, MAX_CACHE)?;
    let newline = bytes
        .iter()
        .position(|&b| b == b'\n')
        .context("Missing header")?;
    let mut fields = bytes[..newline].split(|&b| b == b' ');
    ensure!(
        fields.next() == Some(MAGIC.as_bytes()),
        "Not a Braindead Luau cache"
    );
    let schema = fields
        .next()
        .and_then(|s| std::str::from_utf8(s).ok()?.parse::<u32>().ok())
        .context("Invalid index version")?;
    if schema != SCHEMA {
        return Ok(None);
    }
    ensure!(
        bytes[..newline] == *header(root, &bytes[newline + 1..]).as_bytes(),
        "Invalid index project or checksum"
    );
    let mut rows = HashMap::new();
    let mut start = newline + 1;
    while start < bytes.len() {
        let end = bytes[start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |at| start + at);
        if end > start {
            ensure!(rows.len() < MAX_FILES, "Too many cache records");
            let line = &bytes[start..end];
            let tab = line
                .iter()
                .position(|&b| b == b'\t')
                .context("Malformed cache record")?;
            let row: Row = serde_json::from_slice(&line[..tab])?;
            ensure!(
                row.hash.len() == 64 && row.hash.bytes().all(|b| b.is_ascii_hexdigit()),
                "Malformed cache record"
            );
            let cached = Cached {
                hash: row.hash.into_owned(),
                stamp: row.stamp,
                settled: row.settled,
                facts: start + tab + 1..end,
            };
            ensure!(
                rows.insert(row.path.into_owned(), cached).is_none(),
                "Duplicate cache record"
            );
        }
        start = end + 1;
    }
    Ok(Some(Previous { bytes, rows }))
}

/// One indexed file as it will be returned and cached.
struct Entry {
    source: Source,
    stamp: Option<Stamp>,
    settled: bool,
    /// Raw facts in the previous cache, written back without reserializing.
    raw: Option<Range<usize>>,
    /// Read during this run, as opposed to trusted by its stamp.
    read: bool,
    len: u64,
}

fn save(file: &Path, root: &Path, entries: &[Entry], previous: &[u8]) -> Result<()> {
    let mut body = Vec::new();
    for entry in entries {
        let row = Row {
            path: entry.source.path.as_str().into(),
            hash: entry.source.hash.as_str().into(),
            stamp: entry.stamp,
            settled: entry.settled,
        };
        serde_json::to_writer(&mut body, &row)?;
        body.push(b'\t');
        match entry.raw.clone().and_then(|range| previous.get(range)) {
            Some(raw) => body.extend_from_slice(raw),
            None => serde_json::to_writer(&mut body, &entry.source.facts)?,
        }
        body.push(b'\n');
        ensure!(
            body.len() as u64 + 256 <= MAX_CACHE,
            "Index exceeds cache size limit"
        );
    }
    let mut temp = NamedTempFile::new_in(file.parent().context("Missing cache parent")?)?;
    writeln!(temp, "{}", header(root, &body))?;
    temp.write_all(&body)?;
    temp.as_file().sync_all()?;
    temp.persist(file)?;
    Ok(())
}

/// A script found by the walk.
struct Candidate {
    path: PathBuf,
    relative: String,
    stamp: Option<Stamp>,
    len: u64,
    /// Per-file read limit, so the run stays within [`MAX_INPUT`].
    limit: u64,
}

#[derive(Default)]
struct Scan {
    found: Vec<Candidate>,
    warnings: Vec<String>,
    bytes: u64,
    scanned: usize,
    skipped: usize,
    // NTFS can cache conflicting metadata for two names of the same file.
    // Even a non-script name can be a second link to a script.
    #[cfg(windows)]
    identities: HashMap<[u64; 2], bool>,
}

impl Scan {
    fn skip(&mut self, message: String) {
        self.skipped += 1;
        if self.skipped <= 64 {
            self.warnings.push(message);
        }
    }

    fn full(&self) -> bool {
        self.scanned >= MAX_ENTRIES || self.found.len() >= MAX_FILES || self.bytes >= MAX_INPUT
    }

    fn walk(&mut self, root: &Path, dir: &Path, depth: usize) -> Result<()> {
        ensure!(depth <= MAX_DEPTH, "Directory depth limit");
        let entries = listing::list(dir)?;
        ensure!(entries.len() <= MAX_ENTRIES, "Directory entry limit");
        // Check the entire directory before admitting its first script. A
        // nested marker may sort after the content it protects.
        if depth > 0
            && entries.iter().any(|entry| match entry {
                Ok(item) => item
                    .name
                    .to_str()
                    .is_some_and(|name| crate::onboard::nested_game_marker(dir, name)),
                Err(_) => true,
            })
        {
            self.scanned = self.scanned.saturating_add(entries.len());
            self.skip("Nested project or unreadable directory excluded".into());
            return Ok(());
        }
        for item in entries {
            if self.full() {
                break;
            }
            self.scanned += 1;
            let item: Item = match item {
                Ok(item) => item,
                Err(err) => {
                    self.skip(format!("Unreadable directory entry: {err}"));
                    continue;
                }
            };
            #[cfg(windows)]
            if item.file
                && let Some(stamp) = item.stamp
            {
                self.identities
                    .entry(stamp.id)
                    .and_modify(|duplicate| *duplicate = true)
                    .or_insert(false);
            }
            let Some(name) = item.name.to_str() else {
                self.skip("Skipped non-UTF-8 path".into());
                continue;
            };
            if excluded(name, depth) {
                continue;
            }
            if !portable(name) {
                self.skip("Skipped non-portable path".into());
                continue;
            }
            let path = dir.join(name);
            let relative = path
                .strip_prefix(root)?
                .to_string_lossy()
                .replace('\\', "/");
            if item.linked {
                self.skip(format!("{relative}: linked path"));
                continue;
            }
            if item.dir {
                if !path.canonicalize().is_ok_and(|p| p == path) {
                    self.skip(format!("{relative}: path changed or unavailable"));
                } else if let Err(err) = self.walk(root, &path, depth + 1) {
                    self.skip(format!("{relative}: {err}"));
                }
                continue;
            }
            if !item.file || !is_script(name) {
                continue;
            }
            let limit = MAX_SOURCE.min(MAX_INPUT - self.bytes);
            if item.len > limit {
                self.skip(format!("{relative}: File exceeds size limit"));
                continue;
            }
            self.bytes += item.len;
            self.found.push(Candidate {
                path,
                relative,
                stamp: item.stamp,
                len: item.len,
                limit,
            });
        }
        Ok(())
    }
}

enum Outcome {
    /// The content hashes to the cached value; cached facts stay valid.
    Same {
        hash: String,
        settled: bool,
        len: u64,
    },
    Parsed {
        hash: String,
        facts: Facts,
        settled: bool,
        len: u64,
    },
    Failed(String),
}

/// Reads one script and decides whether its listing stamp may stand in for
/// this read next time: only if the handle saw the same state after the read
/// and the read started a full granule after the stamp's newest time.
fn read_source(c: &Candidate, tuning: &Tuning) -> Result<(String, bool, u64)> {
    // A folder swapped for a link changes the canonical path.
    ensure!(
        c.path.canonicalize().is_ok_and(|p| p == c.path),
        "path changed or unavailable"
    );
    let now = listing::now();
    let file = open_regular(&c.path)?;
    let bytes = read_limited(&file, c.limit)?;
    let len = bytes.len() as u64;
    let settled = match (c.stamp, listing::opened(&file)) {
        (Some(seen), Ok(after)) => {
            seen.same_state(&after)
                && after.len == len
                && seen.settled(now, tuning.fine, tuning.coarse)
        }
        _ => false,
    };
    let text = normalize(String::from_utf8(bytes).context("Not UTF-8")?);
    Ok((text, settled, len))
}

/// Hashes one script and parses it unless the content hashes to `known`.
fn inspect(c: &Candidate, known: Option<&str>, tuning: &Tuning) -> Outcome {
    match read_source(c, tuning) {
        Ok((text, settled, len)) => {
            let hash = blake3::hash(text.as_bytes()).to_hex().to_string();
            if known == Some(hash.as_str()) {
                Outcome::Same { hash, settled, len }
            } else {
                let facts = luau::parse(&c.relative, text.trim_start_matches('\u{feff}'));
                Outcome::Parsed {
                    hash,
                    facts,
                    settled,
                    len,
                }
            }
        }
        Err(err) => Outcome::Failed(format!("{}: {err}", c.relative)),
    }
}

// All workers share one queue. Even one can finish the job. A temporary
// shortage before the first spawn gets a retry, never a recursive parse
// on the caller's small stack.
fn start_workers<T>(
    workers: usize,
    mut spawn: impl FnMut() -> std::io::Result<T>,
) -> Result<Vec<T>> {
    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        match spawn() {
            Ok(handle) => handles.push(handle),
            Err(_) if !handles.is_empty() => break,
            Err(_) => {
                std::thread::yield_now();
                handles.push(spawn().context("Cannot start even one Luau indexing worker")?);
                break;
            }
        }
    }
    Ok(handles)
}

/// Runs `work` on every item across large-stack workers; results keep the
/// order of `items`.
fn pool<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Result<Vec<R>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let workers = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, WORKERS)
        .min(items.len());
    let next = AtomicUsize::new(0);
    let slots: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    let (work, next, slots) = (&work, &next, &slots);
    std::thread::scope(|scope| -> Result<()> {
        let handles = start_workers(workers, || {
            std::thread::Builder::new()
                .name("luau-index".into())
                .stack_size(STACK)
                .spawn_scoped(scope, move || {
                    loop {
                        let at = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(at) else { break };
                        let result = work(item);
                        *slots[at].lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
                    }
                })
        })?;
        let mut panicked = false;
        for handle in handles {
            panicked |= handle.join().is_err();
        }
        ensure!(!panicked, "Luau indexing worker panicked");
        Ok(())
    })?;
    let mut results = Vec::with_capacity(items.len());
    for slot in slots.iter() {
        let value = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
        results.push(value.context("Luau indexing worker stopped early")?);
    }
    Ok(results)
}

pub fn build(root: &Path, cache_dir: &Path, rebuild: bool) -> Result<Index> {
    let strict = std::env::var_os(CHECK_ENV).is_some_and(|v| v.to_str() == Some("verify"));
    let check = if rebuild {
        Check::Rebuild
    } else if strict {
        Check::Verify
    } else {
        Check::Fast
    };
    build_with(root, cache_dir, check)
}

/// [`build`] with an explicit trust level. Use [`Check::Verify`] where the
/// returned hashes serve as evidence and a stamp must not stand in for a read.
pub fn build_with(root: &Path, cache_dir: &Path, check: Check) -> Result<Index> {
    run(root, cache_dir, check, &TUNING)
}

fn run(root: &Path, cache_dir: &Path, check: Check, tuning: &Tuning) -> Result<Index> {
    let meta = fs::symlink_metadata(root)?;
    ensure!(
        meta.is_dir() && !linked(&meta),
        "Expected a real project directory"
    );
    let root = root.canonicalize()?;
    let check = if check == Check::Fast && !listing::local_stamps(&root) {
        Check::Verify
    } else {
        check
    };
    let cache = cache_path(&root, cache_dir)?;
    let mut scan = Scan::default();
    let mut dirty = true;
    let mut previous = Previous::default();
    // A damaged cache is rewritten from the live scan. An entry that is not a
    // plain file (a folder, a link) is left alone and neither read nor written.
    let mut state = match fs::symlink_metadata(&cache) {
        Ok(meta) if meta.is_file() && !linked(&meta) => "rebuilt",
        Err(e) if e.kind() == ErrorKind::NotFound => "created",
        _ => "ignored",
    };
    if state == "ignored" {
        scan.warnings
            .push("Index cache entry is not a regular file; results are not cached".into());
    } else if state == "rebuilt" && check != Check::Rebuild {
        match load(&cache, &root) {
            Ok(Some(loaded)) => {
                previous = loaded;
                dirty = false;
                state = "loaded";
            }
            Ok(None) => state = "upgraded",
            Err(err) => {
                state = "recovered";
                scan.warnings
                    .push(format!("Rebuilding unreadable Luau cache: {err}"));
            }
        }
    }
    scan.walk(&root, &root, 0)?;
    if scan.full() {
        scan.warnings
            .push("Project scan limit reached; results may be incomplete".into());
    }
    let found = std::mem::take(&mut scan.found);
    let known = |c: &Candidate| previous.rows.get(&c.relative);
    let job = |c: &&Candidate| inspect(c, known(c).map(|k| k.hash.as_str()), tuning);

    // Candidates: a settled record with the same stamp may skip its read.
    let seed = RandomState::new();
    let mut outcomes: Vec<Option<Outcome>> = found.iter().map(|_| None).collect();
    let mut trusted = vec![false; found.len()];
    let mut sample = Vec::new();
    for (at, c) in found.iter().enumerate() {
        let Some(stamp) = c.stamp else { continue };
        if check != Check::Fast || stamp.changed <= 0 || stamp.id[1] == 0 {
            continue;
        }
        #[cfg(windows)]
        if scan.identities.get(&stamp.id) != Some(&false) {
            continue;
        }
        trusted[at] = known(c).is_some_and(|k| k.settled && k.stamp == c.stamp);
        if trusted[at] && seed.hash_one(&c.relative) % tuning.sample.max(1) == 0 {
            sample.push(at);
        }
    }
    // Targeted verification: a sampled file that changed behind an equal
    // stamp proves stamps unreliable here, so this run reads everything.
    let picked: Vec<&Candidate> = sample.iter().map(|&at| &found[at]).collect();
    for (&at, outcome) in sample.iter().zip(pool(&picked, job)?) {
        outcomes[at] = Some(outcome);
    }
    let distrust = sample
        .iter()
        .any(|&at| !matches!(outcomes[at], Some(Outcome::Same { settled: true, .. })));
    if distrust {
        scan.warnings
            .push("A sampled file did not confirm its cached state; verified every file".into());
    }
    let reading: Vec<usize> = (0..found.len())
        .filter(|&at| outcomes[at].is_none() && (!trusted[at] || distrust))
        .collect();
    let picked: Vec<&Candidate> = reading.iter().map(|&at| &found[at]).collect();
    for (&at, outcome) in reading.iter().zip(pool(&picked, job)?) {
        outcomes[at] = Some(outcome);
    }

    // Collect entries; reused facts stay raw for now.
    let mut entries: Vec<Entry> = Vec::with_capacity(found.len());
    let mut origin: Vec<usize> = Vec::with_capacity(found.len());
    let mut fresh: Vec<Option<Facts>> = Vec::with_capacity(found.len());
    for (at, (c, outcome)) in found.iter().zip(outcomes).enumerate() {
        let cached = known(c);
        let (hash, settled, raw, facts, read, len) = match outcome {
            None => match cached {
                Some(k) => (
                    k.hash.clone(),
                    k.settled,
                    Some(k.facts.clone()),
                    None,
                    false,
                    c.len,
                ),
                None => continue,
            },
            Some(Outcome::Same { hash, settled, len }) => (
                hash,
                settled,
                cached.map(|k| k.facts.clone()),
                None,
                true,
                len,
            ),
            Some(Outcome::Parsed {
                hash,
                facts,
                settled,
                len,
            }) => (hash, settled, None, Some(facts), true, len),
            Some(Outcome::Failed(message)) => {
                scan.skip(message);
                continue;
            }
        };
        entries.push(Entry {
            source: Source {
                side: side(&c.relative).to_owned(),
                path: c.relative.clone(),
                hash,
                facts: Facts::default(),
            },
            stamp: c.stamp,
            settled,
            raw,
            read,
            len,
        });
        origin.push(at);
        fresh.push(facts);
    }

    // Deserialize reused facts in parallel. A record that no longer decodes
    // is reparsed from the live file and the cache rewritten.
    let cached: Vec<usize> = (0..entries.len()).filter(|&i| fresh[i].is_none()).collect();
    let ranges: Vec<Range<usize>> = cached
        .iter()
        .map(|&i| entries[i].raw.clone().unwrap_or(0..0))
        .collect();
    let bytes = &previous.bytes;
    let decoded = pool(&ranges, |range| {
        bytes
            .get(range.clone())
            .and_then(|raw| serde_json::from_slice::<Facts>(raw).ok())
    })?;
    let mut damaged = Vec::new();
    for (&i, facts) in cached.iter().zip(decoded) {
        match facts {
            Some(facts) => fresh[i] = Some(facts),
            None => damaged.push(i),
        }
    }
    if !damaged.is_empty() {
        dirty = true;
        scan.warnings.push(format!(
            "Reparsed {} damaged Luau cache records",
            damaged.len()
        ));
        let picked: Vec<&Candidate> = damaged.iter().map(|&i| &found[origin[i]]).collect();
        let repaired = pool(&picked, |c| inspect(c, None, tuning))?;
        for (&i, outcome) in damaged.iter().zip(repaired) {
            match outcome {
                Outcome::Parsed {
                    hash,
                    facts,
                    settled,
                    len,
                } => {
                    let entry = &mut entries[i];
                    (entry.source.hash, entry.settled, entry.len) = (hash, settled, len);
                    (entry.raw, entry.read) = (None, true);
                    fresh[i] = Some(facts);
                }
                Outcome::Same { .. } => {}
                Outcome::Failed(message) => scan.skip(message),
            }
        }
    }
    let mut kept = Vec::with_capacity(entries.len());
    let mut kept_origin = Vec::with_capacity(entries.len());
    for ((mut entry, facts), at) in entries.into_iter().zip(fresh).zip(origin) {
        // Only a failed repair leaves no facts; that file was reported skipped.
        if let Some(facts) = facts {
            entry.source.facts = facts;
            kept.push(entry);
            kept_origin.push(at);
        }
    }
    let mut entries = kept;

    let removed = previous.rows.len()
        - entries
            .iter()
            .filter(|e| previous.rows.contains_key(&e.source.path))
            .count();
    let parsed = entries.iter().filter(|e| e.raw.is_none()).count();
    let restamped = entries
        .iter()
        .filter(|e| {
            previous
                .rows
                .get(&e.source.path)
                .is_some_and(|k| (k.stamp, k.settled) != (e.stamp, e.settled))
        })
        .count();
    let persist =
        state != "ignored" && (dirty || parsed > 0 || removed > 0 || restamped >= REFRESH);

    // Files written moments ago cannot be trusted by stamp yet. Before a
    // write after a bulk change, wait out one fine granule and reread them
    // once, so the next run can skip them.
    if persist {
        let now = listing::now();
        let mut longest = 0;
        let mut settle = Vec::new();
        for (i, entry) in entries.iter().enumerate() {
            if entry.read
                && !entry.settled
                && let Some(wait) = entry.stamp.and_then(|s| s.wait(now, tuning.fine))
                && wait <= MAX_SETTLE
            {
                longest = longest.max(wait);
                settle.push(i);
            }
        }
        // Measure the size of the change, not just its still-recent tail.
        // A slow mass write may span several clock granules. Without a
        // second read the tail would stay untrusted on every later lookup.
        if !settle.is_empty() && (parsed >= REFRESH || restamped >= REFRESH) {
            std::thread::sleep(Duration::from_nanos(longest as u64 + 1_000_000));
            let picked: Vec<(&Candidate, &str)> = settle
                .iter()
                .map(|&i| (&found[kept_origin[i]], entries[i].source.hash.as_str()))
                .collect();
            let again = pool(&picked, |&(c, hash)| inspect(c, Some(hash), tuning))?;
            for (&i, outcome) in settle.iter().zip(again) {
                let entry = &mut entries[i];
                match outcome {
                    Outcome::Same { settled, .. } => entry.settled = settled,
                    Outcome::Parsed {
                        hash,
                        facts,
                        settled,
                        len,
                    } => {
                        (entry.source.hash, entry.source.facts) = (hash, facts);
                        (entry.settled, entry.len, entry.raw) = (settled, len, None);
                    }
                    Outcome::Failed(_) => {}
                }
            }
        }
    }

    entries.sort_unstable_by(|a, b| a.source.path.cmp(&b.source.path));

    if scan.skipped > 64 {
        scan.warnings
            .push(format!("{} more paths skipped", scan.skipped - 64));
    }
    let mut written = false;
    if persist {
        match save(&cache, &root, &entries, &previous.bytes) {
            Ok(()) => written = true,
            Err(err) => scan
                .warnings
                .push(format!("Could not persist Luau cache: {err}")),
        }
    }
    let parsed = entries.iter().filter(|e| e.raw.is_none()).count();
    let read = entries.iter().filter(|e| e.read).count();
    let bytes: u64 = entries.iter().map(|e| e.len).sum();
    let stats = json!({"schema":SCHEMA,"files":entries.len(),"parsed":parsed,
        "reused":entries.len() - parsed,"removed":removed,"skipped":scan.skipped,"bytes":bytes,
        "cache":state,"cache_written":written,"check":check.label(),"read":read,
        "trusted":entries.len() - read});
    Ok(Index {
        files: entries.into_iter().map(|e| e.source).collect(),
        stats,
        warnings: scan.warnings,
    })
}

/// Reads one script by its exact relative path without scanning the project.
///
/// Accepts the paths a full [`build`] indexes, apart from its global scan
/// limits: `/`-separated, no empty, `.` or `..` part, no backslash, colon or
/// control character, no excluded folder at its depth, a `.lua`/`.luau`
/// regular file of at most 4 MiB in valid UTF-8. Each part must be listed
/// under exactly that name by its parent directory, so case variants, Windows
/// 8.3 short names, trailing dots or spaces and stream names never match, and
/// no part may be a symlink or junction. Path rejections share one message
/// and never echo the absolute path.
///
/// Returns the text with CRLF as LF and any BOM kept, so its blake3 hex digest
/// equals the [`Source::hash`] a scan would store for the same content.
pub fn verified_source(root: &Path, path: &str) -> Result<String> {
    let meta = fs::symlink_metadata(root)?;
    ensure!(
        meta.is_dir() && !linked(&meta),
        "Expected a real project directory"
    );
    let root = root.canonicalize()?;
    let parts: Vec<&str> = path.split('/').collect();
    ensure!(
        path.len() <= MAX_PATH
            && parts.len() <= MAX_DEPTH + 1
            && parts.last().is_some_and(|name| is_script(name))
            && parts.iter().enumerate().all(|(depth, name)| {
                portable(name) && *name != "." && *name != ".." && !excluded(name, depth)
            }),
        REJECT
    );
    let mut current = root.clone();
    for (depth, name) in parts.iter().enumerate() {
        let last = depth + 1 == parts.len();
        current = listed(&current, name).context(REJECT)?;
        let meta = fs::symlink_metadata(&current).context(REJECT)?;
        ensure!(
            !linked(&meta) && if last { meta.is_file() } else { meta.is_dir() },
            REJECT
        );
        ensure!(current.canonicalize().is_ok_and(|p| p == current), REJECT);
    }
    if let Some((parent, _)) = path.rsplit_once('/') {
        crate::onboard::check_ancestors(&root, parent).context(REJECT)?;
    }
    let bytes = match bounded_read(&current, MAX_SOURCE) {
        Ok(bytes) => bytes,
        Err(_) if fs::symlink_metadata(&current).is_ok_and(|m| m.len() > MAX_SOURCE) => {
            anyhow::bail!("Source exceeds the 4 MiB limit")
        }
        Err(_) => anyhow::bail!(REJECT),
    };
    // A folder swapped for a link during the read changes the canonical path.
    ensure!(
        current.canonicalize().is_ok_and(|p| p == current),
        "Source moved or linked. Retry the request."
    );
    let raw = String::from_utf8(bytes)
        .ok()
        .context("Source is not UTF-8")?;
    Ok(normalize(raw))
}

/// The entry of `dir` listed under exactly `name`.
fn listed(dir: &Path, name: &str) -> Option<PathBuf> {
    // A cheap miss first. Existence alone never proves the spelling.
    fs::symlink_metadata(dir.join(name)).ok()?;
    let wanted = OsStr::new(name);
    fs::read_dir(dir)
        .ok()?
        .take(MAX_ENTRIES)
        .filter_map(Result::ok)
        .find(|item| item.file_name() == wanted)
        .map(|item| item.path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_shortage_keeps_existing_workers_and_retries_the_first() {
        let shortage = || std::io::Error::from(ErrorKind::WouldBlock);
        let mut available = [Ok(1), Ok(2), Err(shortage())].into_iter();
        let handles = start_workers(8, || available.next().unwrap()).unwrap();
        assert_eq!(handles, [1, 2]);
        let mut transient = [Err(shortage()), Ok(3)].into_iter();
        assert_eq!(start_workers(8, || transient.next().unwrap()).unwrap(), [3]);
        assert!(start_workers::<usize>(8, || Err(shortage())).is_err());
    }

    fn game() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Test place");
        let cache = temp.path().join("home/game-key");
        fs::create_dir(&root).unwrap();
        (temp, root, cache)
    }

    fn script(root: &Path, relative: &str, data: &[u8]) {
        let file = root.join(relative);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data).unwrap();
    }

    /// Trusts a stamp as soon as a read follows the write and never samples,
    /// so each test decides itself which reads happen.
    const EAGER: Tuning = Tuning {
        fine: 0,
        coarse: 0,
        sample: u64::MAX,
    };

    fn stat(index: &Index, key: &str) -> u64 {
        index.stats[key].as_u64().unwrap()
    }

    fn digest(data: &[u8]) -> String {
        blake3::hash(data).to_hex().to_string()
    }

    fn entries(sources: Vec<Source>) -> Vec<Entry> {
        sources
            .into_iter()
            .map(|source| Entry {
                source,
                stamp: None,
                settled: false,
                raw: None,
                read: true,
                len: 0,
            })
            .collect()
    }

    /// Rewrites every cache record line through `edit` and reseals the header,
    /// as a stale writer or a damaged disk could leave a valid-looking cache.
    fn reseal(root: &Path, cache: &Path, edit: impl Fn(&str) -> String) {
        let root = root.canonicalize().unwrap();
        let file = cache_path(&root, cache).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        let (_, body) = text.split_once('\n').unwrap();
        let body: String = body.lines().map(|line| edit(line) + "\n").collect();
        fs::write(&file, format!("{}\n{body}", header(&root, body.as_bytes()))).unwrap();
    }

    fn stale_hash(root: &Path, cache: &Path, path: &str) {
        let wrong = digest(b"stale");
        reseal(root, cache, |line| {
            let (row, facts) = line.split_once('\t').unwrap();
            let mut row: Value = serde_json::from_str(row).unwrap();
            if row["path"] == path {
                row["hash"] = json!(wrong);
            }
            format!("{row}\t{facts}")
        });
    }

    #[test]
    fn scans_services_and_rojo_names_but_skips_dependencies() {
        let (_temp, root, cache) = game();
        let expected = [
            ("ServerScriptService/Shop/init.luau", "server"),
            ("StarterPlayer/StarterPlayerScripts/HUD.lua", "client"),
            ("Workspace/Jump.client.lua", "client"),
            ("misc/Other.LUAU", "unknown"),
            ("src/ReplicatedStorage/SharedData.luau", "shared"),
            ("src/client/Views/Menu.lua", "client"),
            ("src/server/Wallet.luau", "server"),
            ("src/shared/Test.server.luau", "server"),
        ];
        for (path, _) in expected {
            script(&root, path, b"return {}");
        }
        for path in [
            ".git/skip.lua",
            ".braindead/skip.luau",
            ".renium/cache.lua",
            "Packages/dep.luau",
            "src/VENDOR/skip.lua",
            "src/node_modules/skip.lua",
            "readme.md",
        ] {
            script(&root, path, b"ignored");
        }
        let index = build(&root, &cache, false).unwrap();
        let files = index
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.side.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(files, expected);
        assert!(index.warnings.is_empty());
        assert_eq!(index.stats["parsed"], expected.len());
        assert_eq!(index.stats["reused"], 0);
        assert_eq!(index.stats["cache"], "created");
    }

    #[test]
    fn unchanged_files_reuse_facts_even_if_line_endings_change() {
        let (_temp, root, cache) = game();
        script(&root, "A.lua", b"-- RawSourceMarker8041\r\nreturn 1\r\n");
        script(&root, "B.luau", b"return 2");
        let initial = build(&root, &cache, false).unwrap();
        assert_eq!(initial.stats["cache_written"], true);
        let file = cache_path(&root.canonicalize().unwrap(), &cache).unwrap();
        assert!(
            !fs::read_to_string(file)
                .unwrap()
                .contains("RawSourceMarker8041")
        );
        script(&root, "A.lua", b"-- RawSourceMarker8041\nreturn 1\n");
        let same = build(&root, &cache, false).unwrap();
        assert_eq!(same.stats["reused"], 2);
        assert_eq!(same.stats["parsed"], 0);
        assert_eq!(same.stats["cache_written"], false);
        assert_eq!(same.stats["cache"], "loaded");
        assert_eq!(same.files[0].hash, initial.files[0].hash);
        script(&root, "B.luau", b"return 3");
        let edit = build(&root, &cache, false).unwrap();
        assert_eq!(edit.stats["parsed"], 1);
        assert_eq!(edit.stats["reused"], 1);
        assert_eq!(edit.stats["removed"], 0);
        assert_ne!(edit.files[1].hash, same.files[1].hash);
        assert_eq!(build(&root, &cache, true).unwrap().stats["parsed"], 2);
    }

    #[test]
    fn renamed_scripts_reparse_with_new_side_and_deleted_scripts_disappear() {
        let (_temp, root, cache) = game();
        script(&root, "Ui.client.lua", b"return true");
        script(&root, "Old.lua", b"return nil");
        build(&root, &cache, false).unwrap();
        fs::rename(root.join("Ui.client.lua"), root.join("Ui.server.lua")).unwrap();
        fs::remove_file(root.join("Old.lua")).unwrap();
        let changed = build(&root, &cache, false).unwrap();
        assert_eq!(changed.stats["removed"], 2);
        assert_eq!(changed.stats["parsed"], 1);
        assert_eq!(changed.files[0].side, "server");
        assert_eq!(changed.files.len(), 1);
        let again = build(&root, &cache, false).unwrap();
        assert_eq!(again.stats["reused"], 1);
        assert_eq!(again.stats["removed"], 0);
    }

    #[test]
    fn corrupted_foreign_and_untrusted_cache_records_do_not_supply_paths() {
        let (temp, root, cache) = game();
        let normalized = root.canonicalize().unwrap();
        let file = cache_path(&normalized, &cache).unwrap();
        script(&root, "Main.lua", b"return true");
        fs::write(&file, b"broken").unwrap();
        let rebuilt = build(&root, &cache, false).unwrap();
        assert!(!rebuilt.warnings.is_empty());
        assert_eq!(rebuilt.stats["parsed"], 1);
        assert_eq!(rebuilt.stats["cache"], "recovered");
        assert_eq!(build(&root, &cache, false).unwrap().stats["reused"], 1);
        let other = temp.path().join("Other Place");
        script(&other, "Main.lua", b"return true");
        let different = build(&other, &cache, false).unwrap();
        assert_eq!(different.stats["reused"], 0);
        assert_eq!(different.stats["parsed"], 1);
        script(temp.path(), "outside.lua", b"return false");
        let mut untrusted = rebuilt.files;
        untrusted[0].path = "../outside.lua".to_owned();
        save(&file, &normalized, &entries(untrusted), &[]).unwrap();
        let clean = build(&root, &cache, false).unwrap();
        assert_eq!(clean.stats["removed"], 1);
        assert_eq!(clean.files[0].path, "Main.lua");
        assert_eq!(clean.files.len(), 1);
        assert_eq!(fs::read_dir(cache).unwrap().count(), 1);
    }

    #[test]
    fn older_schema_cache_is_replaced_in_place_and_other_files_stay() {
        let (_temp, root, cache) = game();
        script(&root, "Main.lua", b"return true");
        let file = cache_path(&root.canonicalize().unwrap(), &cache).unwrap();
        // A 0.3 cache: same name, schema 1, record shape that may no longer parse.
        fs::write(
            &file,
            b"braindead-luau 1 abc def\n{\"path\":\"Main.lua\"}\n",
        )
        .unwrap();
        let unrelated = cache.join("luau-v0.cache");
        fs::write(&unrelated, b"kept").unwrap();
        let upgraded = build(&root, &cache, false).unwrap();
        assert_eq!(upgraded.stats["cache"], "upgraded");
        assert_eq!(upgraded.stats["parsed"], 1);
        assert_eq!(upgraded.stats["cache_written"], true);
        assert!(upgraded.warnings.is_empty(), "{:?}", upgraded.warnings);
        let head = fs::read_to_string(&file).unwrap();
        assert!(head.starts_with(&format!("{MAGIC} {SCHEMA} ")));
        let loaded = build(&root, &cache, false).unwrap();
        assert_eq!(loaded.stats["cache"], "loaded");
        assert_eq!(loaded.stats["reused"], 1);
        assert_eq!(fs::read(&unrelated).unwrap(), b"kept");
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 2);
    }

    #[test]
    fn a_folder_in_place_of_the_cache_is_left_alone() {
        let (_temp, root, cache) = game();
        script(&root, "Main.lua", b"return true");
        let file = cache_path(&root.canonicalize().unwrap(), &cache).unwrap();
        fs::create_dir(&file).unwrap();
        fs::write(file.join("inside"), b"kept").unwrap();
        let index = build(&root, &cache, false).unwrap();
        assert_eq!(index.files.len(), 1);
        assert_eq!(index.stats["cache"], "ignored");
        assert_eq!(index.stats["cache_written"], false);
        assert!(!index.warnings.is_empty());
        assert_eq!(fs::read(file.join("inside")).unwrap(), b"kept");
    }

    #[test]
    fn settled_stamps_skip_reads_and_same_length_edits_with_old_mtime_are_found() {
        let (_temp, root, cache) = game();
        for i in 0..5 {
            script(
                &root,
                &format!("src/M{i}.luau"),
                format!("return {i}").as_bytes(),
            );
        }
        let cold = run(&root, &cache, Check::Fast, &EAGER).unwrap();
        assert_eq!((stat(&cold, "parsed"), stat(&cold, "read")), (5, 5));
        let warm = run(&root, &cache, Check::Fast, &EAGER).unwrap();
        assert_eq!(
            (
                stat(&warm, "read"),
                stat(&warm, "trusted"),
                stat(&warm, "parsed")
            ),
            (0, 5, 0)
        );
        assert_eq!(warm.stats["cache_written"], false);
        assert_eq!(warm.stats["bytes"], cold.stats["bytes"]);
        for (a, b) in warm.files.iter().zip(&cold.files) {
            assert_eq!((&a.path, &a.hash, &a.side), (&b.path, &b.hash, &b.side));
            assert_eq!(a.facts.symbols.len(), b.facts.symbols.len());
        }
        let strict = run(&root, &cache, Check::Verify, &EAGER).unwrap();
        assert_eq!((stat(&strict, "read"), stat(&strict, "parsed")), (5, 0));
        assert_eq!(strict.stats["check"], "verify");

        // Same length, write time put back: the status change time still moves.
        std::thread::sleep(Duration::from_millis(50));
        let file = root.join("src/M3.luau");
        let before = fs::metadata(&file).unwrap();
        fs::write(&file, b"return 7").unwrap();
        File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(before.modified().unwrap())
            .unwrap();
        let after = fs::metadata(&file).unwrap();
        assert_eq!(before.len(), after.len());
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());
        let edited = run(&root, &cache, Check::Fast, &EAGER).unwrap();
        assert_eq!((stat(&edited, "read"), stat(&edited, "parsed")), (1, 1));
        assert_eq!(edited.files[3].hash, digest(b"return 7"));

        fs::remove_file(root.join("src/M0.luau")).unwrap();
        fs::create_dir_all(root.join("src/server")).unwrap();
        fs::rename(root.join("src/M1.luau"), root.join("src/server/M1.luau")).unwrap();
        let moved = run(&root, &cache, Check::Fast, &EAGER).unwrap();
        assert_eq!(stat(&moved, "files"), 4);
        assert_eq!((stat(&moved, "removed"), stat(&moved, "parsed")), (2, 1));
        let server = moved.files.iter().find(|f| f.path == "src/server/M1.luau");
        assert_eq!(server.unwrap().side, "server");
        let quiet = run(&root, &cache, Check::Fast, &EAGER).unwrap();
        assert_eq!(stat(&quiet, "read"), 0);
    }

    #[test]
    fn verify_and_sampling_catch_a_change_behind_an_equal_stamp() {
        let (_temp, root, cache) = game();
        for i in 0..4 {
            script(
                &root,
                &format!("src/M{i}.luau"),
                format!("return {i}").as_bytes(),
            );
        }
        run(&root, &cache, Check::Fast, &EAGER).unwrap();
        stale_hash(&root, &cache, "src/M2.luau");
        // Without a sample, fast mode takes the equal stamp at its word.
        let blind = run(&root, &cache, Check::Fast, &EAGER).unwrap();
        assert_eq!(stat(&blind, "read"), 0);
        assert_eq!(blind.files[2].hash, digest(b"stale"));
        let strict = run(&root, &cache, Check::Verify, &EAGER).unwrap();
        assert_eq!((stat(&strict, "read"), stat(&strict, "parsed")), (4, 1));
        assert_eq!(strict.files[2].hash, digest(b"return 2"));
        assert!(strict.warnings.is_empty(), "{:?}", strict.warnings);

        stale_hash(&root, &cache, "src/M2.luau");
        let always = Tuning { sample: 1, ..EAGER };
        let sampled = run(&root, &cache, Check::Fast, &always).unwrap();
        assert_eq!((stat(&sampled, "read"), stat(&sampled, "parsed")), (4, 1));
        assert_eq!(sampled.files[2].hash, digest(b"return 2"));
        assert!(
            sampled
                .warnings
                .iter()
                .any(|w| w.contains("verified every file"))
        );
        let clean = run(&root, &cache, Check::Fast, &always).unwrap();
        assert!(clean.warnings.is_empty(), "{:?}", clean.warnings);
        assert_eq!(stat(&clean, "parsed"), 0);
    }

    #[test]
    fn a_record_whose_facts_no_longer_decode_is_reparsed_and_rewritten() {
        let (_temp, root, cache) = game();
        script(&root, "A.luau", b"local function a() end\nreturn a");
        script(&root, "B.luau", b"return 2");
        let cold = run(&root, &cache, Check::Fast, &EAGER).unwrap();
        reseal(&root, &cache, |line| {
            let (row, facts) = line.split_once('\t').unwrap();
            if row.contains("\"A.luau\"") {
                format!("{row}\t\"damaged\"")
            } else {
                format!("{row}\t{facts}")
            }
        });
        let healed = run(&root, &cache, Check::Fast, &EAGER).unwrap();
        assert_eq!(healed.stats["cache"], "loaded");
        assert_eq!((stat(&healed, "parsed"), stat(&healed, "reused")), (1, 1));
        assert_eq!(healed.stats["cache_written"], true);
        assert!(healed.warnings.iter().any(|w| w.contains("damaged")));
        assert_eq!(
            healed.files[0].facts.symbols.len(),
            cold.files[0].facts.symbols.len()
        );
        let again = run(&root, &cache, Check::Fast, &EAGER).unwrap();
        assert!(again.warnings.is_empty(), "{:?}", again.warnings);
        assert_eq!(stat(&again, "parsed"), 0);
    }

    #[test]
    fn bulk_changes_settle_before_saving_so_the_next_run_reads_little() {
        let (_temp, root, cache) = game();
        let count = REFRESH as u64;
        for i in 0..REFRESH {
            script(&root, &format!("src/M{i:03}.luau"), b"return 1");
        }
        let cold = build_with(&root, &cache, Check::Fast).unwrap();
        assert_eq!(stat(&cold, "parsed"), count);
        // A random sample of about one in 32 is still read.
        let warm = build_with(&root, &cache, Check::Fast).unwrap();
        assert!(stat(&warm, "read") < count / 2, "{}", warm.stats);
        assert_eq!((stat(&warm, "parsed"), stat(&warm, "reused")), (0, count));
        assert_eq!(warm.stats["cache_written"], false);
        // A checkout that rewrites every file with the same content: one read
        // each and one cache write, then quiet again.
        for i in 0..REFRESH {
            if i == REFRESH / 4 {
                // The first quarter is old enough by the end of the batch.
                // The rest must still settle before the new cache is saved.
                std::thread::sleep(Duration::from_millis(120));
            }
            script(&root, &format!("src/M{i:03}.luau"), b"return 1");
        }
        let touched = build_with(&root, &cache, Check::Fast).unwrap();
        assert_eq!(
            (stat(&touched, "read"), stat(&touched, "parsed")),
            (count, 0)
        );
        assert_eq!(touched.stats["cache_written"], true);
        let calm = build_with(&root, &cache, Check::Fast).unwrap();
        assert!(stat(&calm, "read") < count / 2, "{}", calm.stats);
        assert_eq!(calm.stats["cache_written"], false);
    }

    #[test]
    fn parallel_readers_and_a_writer_leave_a_valid_cache() {
        let (_temp, root, cache) = game();
        for i in 0..40 {
            script(&root, &format!("src/M{i:03}.luau"), b"return 0");
        }
        let results: Vec<Result<Index>> = std::thread::scope(|scope| {
            let runs: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| build_with(&root, &cache, Check::Fast)))
                .collect();
            for round in 1..=5 {
                script(&root, "src/M000.luau", format!("return {round}").as_bytes());
            }
            runs.into_iter().map(|run| run.join().unwrap()).collect()
        });
        for result in results {
            assert_eq!(result.unwrap().files.len(), 40);
        }
        let settled = build_with(&root, &cache, Check::Fast).unwrap();
        assert!(settled.warnings.is_empty(), "{:?}", settled.warnings);
        assert_eq!(settled.files[0].hash, digest(b"return 5"));
        let strict = build_with(&root, &cache, Check::Verify).unwrap();
        assert_eq!(stat(&strict, "parsed"), 0);
        assert!(strict.warnings.is_empty(), "{:?}", strict.warnings);
    }

    #[test]
    fn rejects_internal_cache_before_writing_and_skips_invalid_scripts() {
        let (_temp, root, cache) = game();
        let internal = root.join("internal").join("index");
        assert!(build(&root, &internal, false).is_err());
        assert!(!root.join("internal").exists());
        script(&root, "not-text.lua", &[0xff, 0xff]);
        File::create(root.join("large.luau"))
            .unwrap()
            .set_len(MAX_SOURCE + 1)
            .unwrap();
        script(&root, "good.lua", b"return 1");
        let index = build(&root, &cache, false).unwrap();
        assert_eq!(index.stats["skipped"], 2);
        assert_eq!(index.files.len(), 1);
        assert_eq!(index.files[0].path, "good.lua");
        assert_eq!(index.warnings.len(), 2);
    }

    #[test]
    fn verified_source_matches_the_index_for_every_indexed_file() {
        let (_temp, root, cache) = game();
        for (path, data) in [
            ("src/server/Shop.server.luau", &b"return {}\r\n"[..]),
            (
                "src/shared/Bom.luau",
                "\u{feff}--!strict\nreturn 1\n".as_bytes(),
            ),
            ("src/packages/Nested.lua", b"return 2"),
            ("misc/Other.LUAU", b"-- a\r\n-- b\r\nreturn 3"),
            ("Empty.lua", b""),
            ("Big.luau", &vec![b'-'; MAX_SOURCE as usize]),
        ] {
            script(&root, path, data);
        }
        let index = build(&root, &cache, false).unwrap();
        assert_eq!(index.files.len(), 6);
        for file in &index.files {
            let text = verified_source(&root, &file.path).unwrap();
            assert!(!text.contains("\r\n"));
            assert_eq!(blake3::hash(text.as_bytes()).to_hex().as_str(), file.hash);
        }
        assert!(
            verified_source(&root, "src/shared/Bom.luau")
                .unwrap()
                .starts_with('\u{feff}')
        );
    }

    #[test]
    fn verified_source_rejects_everything_the_index_would_not_supply() {
        let (temp, root, cache) = game();
        script(&root, "src/server/Pricing.luau", b"return 1");
        script(&temp.path().join("outside"), "x.lua", b"return 0");
        for path in [
            "Packages/Dep.luau",
            "Packages/Nested/Dep.luau",
            "src/node_modules/Dep.lua",
            "src/VENDOR/Dep.lua",
            ".git/Hook.lua",
            ".braindead/Leak.luau",
            "src/.vscode/x.lua",
            "readme.md",
            "src/Folder.lua/Inner.lua",
        ] {
            script(&root, path, b"return {}");
        }
        script(&root, "not-text.lua", &[0xff, 0xfe]);
        File::create(root.join("large.luau"))
            .unwrap()
            .set_len(MAX_SOURCE + 1)
            .unwrap();
        let indexed: Vec<_> = build(&root, &cache, false)
            .unwrap()
            .files
            .into_iter()
            .map(|f| f.path)
            .collect();
        assert_eq!(
            indexed,
            ["src/Folder.lua/Inner.lua", "src/server/Pricing.luau"]
        );
        let absolute = root.join("src/server/Pricing.luau").display().to_string();
        let slashed = absolute.replace('\\', "/");
        let deep = "a/".repeat(MAX_DEPTH + 1) + "x.lua";
        let long = format!("{}.lua", "a".repeat(MAX_PATH));
        for path in [
            "",
            "/",
            "/src/server/Pricing.luau",
            "../outside/x.lua",
            "src/../../outside/x.lua",
            "src/server/../server/Pricing.luau",
            "./src/server/Pricing.luau",
            "src/./server/Pricing.luau",
            "src//server/Pricing.luau",
            "src/server/Pricing.luau/",
            "src\\server\\Pricing.luau",
            "src/server\\Pricing.luau",
            &absolute,
            &slashed,
            "C:src/server/Pricing.luau",
            "src/server/Pricing.luau:stream",
            "src/server/Pricing.luau::$DATA",
            "src/server/Pricing.luau.",
            "src/server/Pricing.luau ",
            "src/server/Pricing.luau\0",
            "src/server/Pricing.luau\n",
            "SRC/server/Pricing.luau",
            "src/server/pricing.luau",
            "src/server/Pricing.LUAU",
            "src/server/Missing.luau",
            "src/server",
            "src/Folder.lua",
            "Packages/Dep.luau",
            "Packages/Nested/Dep.luau",
            "PACKAGES/Dep.luau",
            "src/node_modules/Dep.lua",
            "src/VENDOR/Dep.lua",
            "src/vendor/Dep.lua",
            ".git/Hook.lua",
            ".braindead/Leak.luau",
            "src/.vscode/x.lua",
            "readme.md",
            &deep,
            &long,
        ] {
            let err = verified_source(&root, path).unwrap_err().to_string();
            assert_eq!(err, REJECT, "{path:?}");
        }
        let err = verified_source(&root, "not-text.lua")
            .unwrap_err()
            .to_string();
        assert!(err.contains("UTF-8"), "{err}");
        let err = verified_source(&root, "large.luau")
            .unwrap_err()
            .to_string();
        assert!(err.contains("4 MiB"), "{err}");
        assert!(verified_source(&root.join("missing"), "x.lua").is_err());
        assert_eq!(
            verified_source(&root, "src/Folder.lua/Inner.lua").unwrap(),
            "return {}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn verified_source_refuses_short_names_and_junctions_on_windows() {
        use std::process::Command;
        let (temp, root, _cache) = game();
        script(&root, "LongDirectoryName/LongScriptName.luau", b"return 1");
        assert!(verified_source(&root, "LongDirectoryName/LongScriptName.luau").is_ok());
        // 8.3 names exist only where the volume generates them.
        if root.join("LONGDI~1").exists() {
            for path in [
                "LONGDI~1/LongScriptName.luau",
                "LongDirectoryName/LONGSC~1.LUA",
            ] {
                assert_eq!(
                    verified_source(&root, path).unwrap_err().to_string(),
                    REJECT
                );
            }
        }
        let outside = temp.path().join("outside");
        script(&outside, "deep/Secret.lua", b"return 0");
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("Joined"))
            .arg(&outside)
            .output()
            .unwrap();
        assert!(status.status.success());
        for path in ["Joined/deep/Secret.lua", "Joined/deep/../deep/Secret.lua"] {
            assert_eq!(
                verified_source(&root, path).unwrap_err().to_string(),
                REJECT
            );
        }
        let (_t2, root2, _c2) = game();
        assert!(
            Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(root2.join("src"))
                .arg(&outside)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(verified_source(&root2, "src/deep/Secret.lua").is_err());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn verified_source_refuses_linked_folders_and_files_at_any_depth() {
        #[cfg(unix)]
        use std::os::unix::fs::{symlink as symlink_dir, symlink as symlink_file};
        #[cfg(windows)]
        use std::os::windows::fs::{symlink_dir, symlink_file};
        let (temp, root, _cache) = game();
        let outside = temp.path().join("outside");
        script(&outside, "deep/Secret.lua", b"return 0");
        fs::create_dir_all(root.join("src/server")).unwrap();
        let result = symlink_dir(&outside, root.join("src/server/link"));
        #[cfg(windows)]
        if result
            .as_ref()
            .is_err_and(|e| e.raw_os_error() == Some(1314))
        {
            return;
        }
        result.unwrap();
        symlink_file(outside.join("deep/Secret.lua"), root.join("src/Alias.lua")).unwrap();
        let real = temp.path().join("real");
        script(&real, "Inner.lua", b"return 1");
        symlink_dir(&real, root.join("top")).unwrap();
        for path in [
            "src/server/link/deep/Secret.lua",
            "src/Alias.lua",
            "top/Inner.lua",
        ] {
            assert_eq!(
                verified_source(&root, path).unwrap_err().to_string(),
                REJECT
            );
        }
        let redirect = temp.path().join("redirect");
        symlink_dir(&root, &redirect).unwrap();
        assert!(verified_source(&redirect, "src/Alias.lua").is_err());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn ignores_linked_directories_and_rejects_redirected_cache() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink as symlink_dir;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_dir;
        let (temp, root, cache) = game();
        let outside = temp.path().join("outside");
        script(&outside, "foreign.lua", b"return 1");
        let result = symlink_dir(&outside, root.join("link"));
        #[cfg(windows)]
        if result
            .as_ref()
            .is_err_and(|e| e.raw_os_error() == Some(1314))
        {
            return;
        }
        result.unwrap();
        let found = build(&root, &cache, false).unwrap();
        assert!(found.files.is_empty());
        assert_eq!(found.stats["skipped"], 1);
        let redirect = temp.path().join("redirect");
        symlink_dir(&root, &redirect).unwrap();
        assert!(build(&root, &redirect.join("next"), false).is_err());
        assert!(!root.join("next").exists());
        fs::create_dir(outside.join("existing")).unwrap();
        let alias = temp.path().join("alias");
        symlink_dir(&outside, &alias).unwrap();
        assert!(build(&root, &alias.join("existing/cache"), false).is_err());
        assert!(!outside.join("existing/cache").exists());
    }
}
