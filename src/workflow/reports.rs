//! Safe, idempotent ingestion of local Renium playtest JSON reports.
//!
//! Automatically inspects direct `*.json` children of `.braindead/reports/` in
//! the bound game and optionally one explicit project-relative `.json` report.
//! Source files are never modified, no other directories are scanned, and no
//! network, Studio or shell commands are executed. Valid reports are recorded
//! through [`Evidence::save_private`]: one private playtest summary per report,
//! without raw data, votes, baselines or global/project lessons (manual
//! `learn` and `test` keep their own behavior). Reports are deduplicated by
//! canonical JSON content digest in a locked ledger under
//! `Store::auxiliary("reports")`. Only stamps settled before a read can skip
//! later reads. A cursor advances through large inboxes even when stamps are
//! too fresh or unreliable. Unverified reports never count as
//! proof of a current revision.

use crate::library::require_single_link;
use crate::onboard::check_ancestors;
use crate::playtest::Evidence;
use crate::store::{Store, scope_of};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;
use tempfile::NamedTempFile;

/// Maximum size of a single Renium report (matches `playtest` and `runner`).
const MAX_REPORT_BYTES: usize = 8 * 1024 * 1024;
/// Maximum total report bytes read during one `ingest` call.
const MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;
/// Maximum direct directory entries inspected in `.braindead/reports/`.
const MAX_INBOX_ENTRIES: usize = 256;
/// Maximum inbox report bodies read per call. Checking metadata alone does
/// not consume a read, even when Windows requires a file handle.
const MAX_REPORTS_PER_CALL: usize = 32;
/// Maximum items returned in the compact response.
const MAX_ITEMS: usize = 5;
/// Maximum path length for an explicit project-relative report.
const MAX_PATH_LEN: usize = 512;
/// Maximum path depth for an explicit project-relative report.
const MAX_PATH_DEPTH: usize = 32;
/// Maximum content digests retained in the private deduplication ledger.
const MAX_LEDGER_ENTRIES: usize = 4096;
/// Maximum size of the private deduplication ledger on disk.
const MAX_LEDGER_BYTES: u64 = 2 * 1024 * 1024;

const LEDGER_SCHEMA: u8 = 2;
const LEDGER_FILE: &str = "ledger-v2.json";
const LOCK_FILE: &str = ".lock";
const ENTRY_LIMIT_NOTICE: &str = "More than 256 entries in .braindead/reports. \
     Move processed reports out of the inbox so the remaining ones can be read.";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    digest: String,
    id: String,
}

/// Last verdict for one inbox file, keyed by a hash of its name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRecord {
    /// Hash of the file metadata the verdict applies to.
    stamp: String,
    /// Private summary id, or `None` for content that is no valid report.
    id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LedgerData {
    schema: u8,
    owner: String,
    entries: Vec<Record>,
    files: BTreeMap<String, FileRecord>,
    /// Name key of the last file read when the per-call limit was reached.
    cursor: Option<String>,
}

struct Ledger {
    dir: PathBuf,
    _lock: File,
    data: LedgerData,
    index: HashMap<String, String>,
    dirty: bool,
}

enum ReadReport {
    /// Report bytes and the stamp of the file they were read from.
    Bytes(Vec<u8>, Option<String>),
    /// The content can never be a report (oversized). Stable for this stamp.
    Invalid(Option<String>),
    /// Safety or I/O failure. Never remembered, checked again next call.
    Unavailable,
    /// Does not fit the remaining byte budget of this call.
    BudgetExceeded,
}

struct InboxFile {
    key: String,
    stamp: Option<String>,
    path: PathBuf,
}

struct InboxScan {
    files: Vec<InboxFile>,
    invalid: usize,
    truncated: bool,
}

#[derive(Default)]
struct Outcome {
    imported: usize,
    duplicates: usize,
    failed: Vec<Value>,
    passed: Vec<Value>,
    duplicate: Vec<Value>,
}

impl Outcome {
    fn duplicate(&mut self, id: &str) {
        self.duplicates += 1;
        self.duplicate
            .push(json!({"id": id, "status": "duplicate"}));
    }

    /// Record one valid report and return its private summary id.
    fn accept(
        &mut self,
        store: &Store,
        ledger: &mut Ledger,
        digest: String,
        evidence: &Evidence,
    ) -> Result<String> {
        if let Some(existing) = ledger.get(&digest) {
            let id = existing.to_owned();
            self.duplicate(&id);
            return Ok(id);
        }
        let saved = evidence.save_private(store, &digest)?;
        let id = saved["summary"]["id"]
            .as_str()
            .context("Playtest summary without id")?
            .to_owned();
        ensure!(
            scope_of(&id).is_ok_and(|scope| scope == "private"),
            "Imported playtest summary must stay private"
        );
        let status = match saved["outcome"].as_str() {
            Some("passed") => "passed",
            Some("failed") => "failed",
            _ => bail!("Unexpected playtest outcome"),
        };
        // Persist before reporting. A crash before this point leaves a private
        // note that the deterministic summary text lets the retry reuse.
        ledger.record(digest, id.clone())?;
        self.imported += 1;
        let item = json!({"id": id, "status": status});
        if status == "failed" {
            self.failed.push(item);
        } else {
            self.passed.push(item);
        }
        Ok(id)
    }
}

/// Ingest direct `*.json` Renium playtest reports from `.braindead/reports/`
/// and optionally one explicit project-relative `.json` report file.
///
/// Returns `{checked, imported, duplicates, invalid, pending, partial, notice,
/// items: [{id, status}]}` with at most 5 items. Failed newly imported reports
/// come first, then passed ones, then duplicates. `partial` only means that
/// `items` was shortened. `pending` means inbox reports were left unread
/// because of a per-call limit; call again to continue. `notice` explains a
/// limit that repeated calls cannot resolve, otherwise it is `null`.
/// `explicit` preserves the supplied report's verdict even on replay.
/// `inbox_failures` contains all newly imported failure IDs from the inbox,
/// including entries outside the compact item page. `inbox_failure` is the first.
pub(crate) fn ingest(store: &Store, report: Option<&str>) -> Result<Value> {
    check_store(store)?;
    let explicit = report.map(|raw| resolve_explicit(store, raw)).transpose()?;
    let before = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
    ingest_scan(store, explicit, collect_inbox(store, before)?)
}

fn ingest_scan(store: &Store, explicit: Option<PathBuf>, scan: InboxScan) -> Result<Value> {
    let mut invalid = scan.invalid;
    let mut pending = scan.truncated;
    let notice = scan.truncated.then_some(ENTRY_LIMIT_NOTICE);
    let mut outcome = Outcome::default();
    let mut supplied = None;
    let mut inbox_failures = Vec::new();

    if explicit.is_some() || !scan.files.is_empty() {
        let mut ledger = Ledger::open(store)?;
        let mut total_bytes = 0usize;

        if let Some(path) = &explicit {
            match read_report(&store.root, path, MAX_TOTAL_BYTES, true)? {
                ReadReport::Bytes(bytes, _) => {
                    total_bytes = total_bytes.saturating_add(bytes.len());
                    match parse_report(&bytes) {
                        Some((digest, evidence)) => {
                            let id = outcome.accept(store, &mut ledger, digest, &evidence)?;
                            supplied = Some(json!({"id": id, "status": evidence.outcome()}));
                        }
                        None => invalid += 1,
                    }
                }
                _ => invalid += 1,
            }
        }

        let prior_failures = outcome.failed.len();
        // Continue after the file where the previous call stopped, so files
        // that keep failing to open cannot starve the rest of the inbox.
        let start = ledger.data.cursor.as_deref().map_or(0, |cursor| {
            scan.files
                .partition_point(|file| file.key.as_str() <= cursor)
        });
        let (tail, head) = scan.files.split_at(start);
        let mut live = HashSet::with_capacity(scan.files.len());
        let mut opened = 0usize;
        let mut stopped_at = None;
        for file in head.iter().chain(tail) {
            if file.stamp.is_some() {
                live.insert(file.key.clone());
            }
            if explicit.as_ref() == Some(&file.path) {
                continue;
            }
            if let Some(stamp) = &file.stamp
                && let Some(known) = ledger.file(&file.key, stamp)
            {
                match known {
                    Some(id) => outcome.duplicate(&id),
                    None => invalid += 1,
                }
                continue;
            }
            if opened >= MAX_REPORTS_PER_CALL {
                pending = true;
                continue;
            }
            let remaining = MAX_TOTAL_BYTES.saturating_sub(total_bytes);
            let verdict = match read_report(&store.root, &file.path, remaining, false)? {
                ReadReport::BudgetExceeded => {
                    pending = true;
                    continue;
                }
                ReadReport::Unavailable => {
                    invalid += 1;
                    None
                }
                ReadReport::Invalid(stamp) => {
                    invalid += 1;
                    Some((stamp, None))
                }
                ReadReport::Bytes(bytes, stamp) => {
                    total_bytes = total_bytes.saturating_add(bytes.len());
                    match parse_report(&bytes) {
                        Some((digest, evidence)) => {
                            let id = outcome.accept(store, &mut ledger, digest, &evidence)?;
                            Some((stamp, Some(id)))
                        }
                        None => {
                            invalid += 1;
                            Some((stamp, None))
                        }
                    }
                }
            };
            opened += 1;
            stopped_at = Some(file.key.clone());
            // A file can change after the listing. Only bind the verdict to
            // the very same stamp that was already settled before the read.
            if let Some((Some(stamp), id)) = verdict
                && file.stamp.as_ref() == Some(&stamp)
            {
                ledger.remember(file.key.clone(), stamp, id);
            }
        }
        inbox_failures = outcome
            .failed
            .iter()
            .skip(prior_failures)
            .map(|row| row["id"].clone())
            .collect();
        ledger.finish(&live, pending.then_some(stopped_at).flatten())?;
    }

    let total_items = outcome.failed.len() + outcome.passed.len() + outcome.duplicate.len();
    let items: Vec<Value> = outcome
        .failed
        .into_iter()
        .chain(outcome.passed)
        .chain(outcome.duplicate)
        .take(MAX_ITEMS)
        .collect();

    let mut page = json!({
        "checked": true,
        "imported": outcome.imported,
        "duplicates": outcome.duplicates,
        "invalid": invalid,
        "pending": pending,
        "partial": total_items > MAX_ITEMS,
        "notice": notice,
        "items": items,
    });
    if let Some(report) = supplied {
        page["explicit"] = report;
    }
    if let Some(id) = inbox_failures.first() {
        page["inbox_failure"] = id.clone();
        page["inbox_failures"] = Value::Array(inbox_failures);
    }
    Ok(page)
}

fn project_key(store: &Store) -> String {
    blake3::hash(store.root.as_os_str().as_encoded_bytes())
        .to_hex()
        .to_string()
}

/// Hash of a file name, so the private ledger holds no report names.
fn name_key(name: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"braindead-report-name\0");
    hasher.update(name.as_bytes());
    hasher.finalize().to_hex().to_string()
}

/// Use the same handle for the read and its change time. If Windows cannot
/// supply a ChangeTime, a restored modification time could hide a rewrite.
/// For cache lookups require both times to have settled before scanning.
/// During a read compare raw stamps even when they are too fresh to cache.
fn stamp_of(meta: &Metadata, _handle: Option<&File>, before: Option<i64>) -> Option<String> {
    let mut hasher = blake3::Hasher::new();
    // Verdicts from earlier ledgers had no proof of settlement at read time.
    hasher.update(b"braindead-report-settled-stamp\0");
    hasher.update(&meta.len().to_le_bytes());
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_nanos()).ok())
        .unwrap_or_default();
    hasher.update(&modified.to_le_bytes());
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt;
        hasher.update(&meta.dev().to_le_bytes());
        hasher.update(&meta.ino().to_le_bytes());
        meta.ctime()
            .checked_mul(1_000_000_000)?
            .checked_add(meta.ctime_nsec())?
    };
    #[cfg(windows)]
    let changed = {
        use std::os::windows::fs::MetadataExt;
        hasher.update(&meta.creation_time().to_le_bytes());
        hasher.update(&meta.last_write_time().to_le_bytes());
        crate::intel::index::file_change_time(_handle?)?
    };
    #[cfg(not(any(windows, unix)))]
    let changed = 0i64;
    if let Some(before) = before
        && !crate::intel::index::report_times_settled(modified, changed, before)
    {
        return None;
    }
    hasher.update(&changed.to_le_bytes());
    Some(hasher.finalize().to_hex().to_string())
}

fn inbox_stamp(_path: &Path, _meta: &Metadata, before: i64) -> Option<String> {
    #[cfg(windows)]
    {
        let file = open_plain_readonly(_path).ok()?;
        require_single_link(&file).ok()?;
        let meta = file.metadata().ok()?;
        (meta.is_file() && is_plain(&meta)).then_some(())?;
        stamp_of(&meta, Some(&file), Some(before))
    }
    #[cfg(not(windows))]
    {
        stamp_of(_meta, None, Some(before))
    }
}

fn is_plain(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT rejects symlinks and directory junctions.
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

fn check_dir(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_dir() && is_plain(&meta) && path.canonicalize()? == path,
                "Unsafe directory"
            );
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn check_store(store: &Store) -> Result<()> {
    ensure!(
        store.ready(),
        "Run braindead init before importing playtest reports"
    );
    let root = &store.root;
    let home = store.local_home();
    ensure!(
        root.is_absolute()
            && root.parent().is_some()
            && home.is_absolute()
            && !home.starts_with(root)
            && !root.starts_with(home),
        "Keep game and local data separate"
    );
    ensure!(check_dir(root)?, "Missing game root");
    ensure!(
        check_dir(&root.join(".braindead"))?,
        "Missing .braindead directory"
    );
    Ok(())
}

fn is_reserved_windows_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))
}

fn safe_component(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with(['.', '$'])
        && !part.ends_with(['.', ' '])
        && !part.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !part.chars().any(char::is_control)
        && !is_reserved_windows_name(part)
}

fn is_json_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".json") && lower.len() > ".json".len()
}

fn resolve_explicit(store: &Store, raw: &str) -> Result<PathBuf> {
    ensure!(
        !raw.is_empty()
            && raw.len() <= MAX_PATH_LEN
            && raw.trim() == raw
            && !raw.starts_with(['/', '\\'])
            && !raw.contains([':', '*', '?', '"', '<', '>', '|'])
            && !raw.chars().any(char::is_control),
        "Use a safe project-relative .json report path"
    );
    let normalized = raw.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').collect();
    ensure!(
        !parts.is_empty() && parts.len() <= MAX_PATH_DEPTH,
        "Use a safe project-relative .json report path"
    );

    // Allow either a normal project-relative path (no dot components) or a
    // direct child of the game's `.braindead/reports/` inbox.
    let in_inbox = parts.len() == 3
        && parts[0].eq_ignore_ascii_case(".braindead")
        && parts[1].eq_ignore_ascii_case("reports")
        && safe_component(parts[2])
        && is_json_name(parts[2]);
    if in_inbox {
        let inbox = store.root.join(".braindead").join("reports");
        ensure!(check_dir(&inbox)?, "Missing .braindead/reports directory");
        return Ok(inbox.join(parts[2]));
    }

    ensure!(
        parts.iter().all(|part| safe_component(part))
            && Path::new(&normalized)
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
            && is_json_name(parts[parts.len() - 1]),
        "Use a safe project-relative .json report path"
    );

    let mut current = store.root.clone();
    for (i, part) in parts.iter().enumerate() {
        current.push(part);
        if i + 1 < parts.len() {
            ensure!(check_dir(&current)?, "Report directory unavailable");
            for marker in [".braindead", ".git"] {
                ensure!(
                    current
                        .join(marker)
                        .symlink_metadata()
                        .is_err_and(|e| e.kind() == ErrorKind::NotFound),
                    "Select the nested game separately"
                );
            }
        }
    }
    if let Some((parent, _)) = normalized.rsplit_once('/') {
        check_ancestors(&store.root, parent)?;
    }
    Ok(current)
}

/// List direct `*.json` children of the inbox with their metadata stamps,
/// sorted by name key. Directories, links and unsafe names are counted as
/// invalid here without opening them.
fn collect_inbox(store: &Store, before: i64) -> Result<InboxScan> {
    let inbox = store.root.join(".braindead").join("reports");
    let mut scan = InboxScan {
        files: Vec::new(),
        invalid: 0,
        truncated: false,
    };
    if !check_dir(&inbox)? {
        return Ok(scan);
    }
    for (seen, item) in fs::read_dir(&inbox)?.enumerate() {
        if seen >= MAX_INBOX_ENTRIES {
            scan.truncated = true;
            break;
        }
        let Ok(entry) = item else {
            scan.invalid += 1;
            continue;
        };
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            if Path::new(&file_name)
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            {
                scan.invalid += 1;
            }
            continue;
        };
        if !name.to_ascii_lowercase().ends_with(".json") {
            continue;
        }
        if !safe_component(name) || !is_json_name(name) {
            scan.invalid += 1;
            continue;
        }
        let path = inbox.join(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && is_plain(&meta) => scan.files.push(InboxFile {
                key: name_key(name),
                stamp: inbox_stamp(&path, &meta, before),
                path,
            }),
            _ => scan.invalid += 1,
        }
    }

    scan.files.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(scan)
}

fn open_plain_readonly(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    options.open(path)
}

fn read_report(
    root: &Path,
    path: &Path,
    remaining_budget: usize,
    explicit: bool,
) -> Result<ReadReport> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if explicit => {
            return Err(anyhow::Error::new(e).context("Report file unavailable"));
        }
        Err(_) => return Ok(ReadReport::Unavailable),
    };
    if !meta.is_file() || !is_plain(&meta) {
        ensure!(!explicit, "Unsafe report file");
        return Ok(ReadReport::Unavailable);
    }
    let canonical = match path.canonicalize() {
        Ok(canonical) => canonical,
        Err(e) if explicit => {
            return Err(anyhow::Error::new(e).context("Report file unavailable"));
        }
        Err(_) => return Ok(ReadReport::Unavailable),
    };
    if canonical != path || !canonical.starts_with(root) {
        ensure!(!explicit, "Report file must stay inside this project");
        return Ok(ReadReport::Unavailable);
    }
    let file = match open_plain_readonly(path) {
        Ok(file) => file,
        Err(_) => return Ok(ReadReport::Unavailable),
    };
    if let Err(err) = require_single_link(&file) {
        if explicit {
            return Err(err);
        }
        return Ok(ReadReport::Unavailable);
    }
    let opened = match file.metadata() {
        Ok(opened) => opened,
        Err(_) => return Ok(ReadReport::Unavailable),
    };
    if !opened.is_file() || !is_plain(&opened) || path.canonicalize().ok().as_deref() != Some(path)
    {
        ensure!(!explicit, "Unsafe report file");
        return Ok(ReadReport::Unavailable);
    }
    // The stamp must describe exactly the file that is read, or a later
    // rewrite could be mistaken for the remembered verdict.
    if opened.len() != meta.len() || opened.modified().ok() != meta.modified().ok() {
        return Ok(ReadReport::Unavailable);
    }
    let stamp = stamp_of(&opened, Some(&file), None);
    if opened.len() > MAX_REPORT_BYTES as u64 {
        return Ok(ReadReport::Invalid(stamp));
    }
    let expected = opened.len() as usize;
    if !explicit && expected > remaining_budget {
        return Ok(ReadReport::BudgetExceeded);
    }
    let mut bytes = Vec::with_capacity(expected);
    if (&file)
        .take((MAX_REPORT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Ok(ReadReport::Unavailable);
    }
    if bytes.len() > MAX_REPORT_BYTES {
        return Ok(ReadReport::Unavailable);
    }
    let Ok(after) = file.metadata() else {
        return Ok(ReadReport::Unavailable);
    };
    if bytes.len() as u64 != after.len()
        || after.len() != opened.len()
        || after.modified().ok() != opened.modified().ok()
        || stamp_of(&after, Some(&file), None) != stamp
        || path.canonicalize().ok().as_deref() != Some(path)
    {
        return Ok(ReadReport::Unavailable);
    }
    Ok(ReadReport::Bytes(bytes, stamp))
}

// The inbox can contain unrelated JSON. Unlike an explicit manual learn,
// require a recognizable playtest field in addition to an outcome.
fn playtest_shape(report: &Value) -> bool {
    let error = |v: &Value| v.is_string() || v["message"].is_string();
    let mut recognized = report["serverReady"].is_boolean() || report["playersReady"].is_boolean();
    if let Some(stop) = report.get("stopped") {
        if !stop.is_boolean() && !error(&stop["error"]) {
            return false;
        }
        recognized = true;
    }
    for (name, signal) in [
        ("until", "ok"),
        ("clientUntil", "ok"),
        ("untilConsole", "matched"),
    ] {
        if let Some(wait) = report.get(name) {
            if wait.get(signal).is_some_and(|v| !v.is_boolean())
                || wait.get("timedOut").is_some_and(|v| !v.is_boolean())
                || !(wait[signal].is_boolean() || wait["timedOut"] == true || error(&wait["error"]))
            {
                return false;
            }
            recognized = true;
        }
    }
    if let Some(console) = report.get("consoleErrors") {
        for side in console
            .get("server")
            .into_iter()
            .chain(console["clients"].as_array().into_iter().flatten())
        {
            if !side["entries"].is_array() && !error(&side["error"]) {
                return false;
            }
            recognized = true;
        }
        recognized |= error(&console["error"]);
    }
    recognized
}

/// Parse and validate a report before writing any note.
fn parse_report(bytes: &[u8]) -> Option<(String, Evidence)> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    playtest_shape(&value).then_some(())?;
    let evidence = Evidence::analyze(&value).ok()?;
    let canonical = serde_json::to_vec(&value).ok()?;
    let digest = blake3::hash(&canonical).to_hex().to_string();
    Some((digest, evidence))
}

fn make_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if let Err(e) = builder.create(path)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    ensure!(check_dir(path)?, "Unsafe report ledger directory");
    Ok(())
}

fn ensure_ledger_dir(store: &Store) -> Result<PathBuf> {
    let home = store.local_home();
    let dir = store.auxiliary("reports")?;
    ensure!(dir.parent() == Some(home), "Unsafe report ledger directory");
    let mut missing = Vec::new();
    for ancestor in home.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(meta) => {
                ensure!(
                    meta.is_dir() && is_plain(&meta) && ancestor.canonicalize()? == ancestor,
                    "Unsafe local data directory"
                );
                break;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => missing.push(ancestor),
            Err(e) => return Err(e.into()),
        }
    }
    for path in missing.into_iter().rev() {
        make_dir(path)?;
    }
    make_dir(home)?;
    make_dir(&dir)?;
    Ok(dir)
}

fn check_storage_file(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_file() && is_plain(&meta) && path.canonicalize()? == path,
                "Unsafe report ledger file"
            );
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn open_storage_file(path: &Path, write: bool) -> Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(write)
        .create(write)
        .truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    require_single_link(&file)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && is_plain(&meta) && check_storage_file(path)?,
        "Unsafe report ledger file"
    );
    Ok(file)
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_ledger(data: &LedgerData, expected_owner: &str) -> Result<()> {
    ensure!(
        data.schema == LEDGER_SCHEMA && data.owner == expected_owner,
        "Invalid private report ledger"
    );
    ensure!(
        data.entries.len() <= MAX_LEDGER_ENTRIES && data.files.len() <= MAX_INBOX_ENTRIES,
        "Private report ledger exceeds its limit"
    );
    let private = |id: &str| scope_of(id).is_ok_and(|scope| scope == "private");
    let mut seen = HashSet::with_capacity(data.entries.len());
    for entry in &data.entries {
        ensure!(
            is_hex64(&entry.digest)
                && private(entry.id.as_str())
                && seen.insert(entry.digest.as_str()),
            "Invalid private report ledger entry"
        );
    }
    for (key, file) in &data.files {
        ensure!(
            is_hex64(key) && is_hex64(&file.stamp) && file.id.as_deref().is_none_or(private),
            "Invalid private report ledger entry"
        );
    }
    ensure!(
        data.cursor.as_deref().is_none_or(is_hex64),
        "Invalid private report ledger entry"
    );
    Ok(())
}

impl Ledger {
    fn open(store: &Store) -> Result<Self> {
        let dir = ensure_ledger_dir(store)?;
        let lock_path = dir.join(LOCK_FILE);
        check_storage_file(&lock_path)?;
        let lock = open_storage_file(&lock_path, true)?;
        lock.lock().context("Cannot lock private report ledger")?;
        ensure!(check_dir(&dir)?, "Unsafe report ledger directory");

        let owner = project_key(store);
        let path = dir.join(LEDGER_FILE);
        let data = if check_storage_file(&path)? {
            let file = open_storage_file(&path, false)?;
            let mut raw = Vec::new();
            file.take(MAX_LEDGER_BYTES + 1).read_to_end(&mut raw)?;
            ensure!(
                raw.len() as u64 <= MAX_LEDGER_BYTES,
                "Private report ledger exceeds its size limit"
            );
            let data: LedgerData =
                serde_json::from_slice(&raw).context("Invalid private report ledger")?;
            validate_ledger(&data, &owner)?;
            data
        } else {
            LedgerData {
                schema: LEDGER_SCHEMA,
                owner,
                entries: Vec::new(),
                files: BTreeMap::new(),
                cursor: None,
            }
        };
        let index = data
            .entries
            .iter()
            .map(|entry| (entry.digest.clone(), entry.id.clone()))
            .collect();
        Ok(Self {
            dir,
            _lock: lock,
            data,
            index,
            dirty: false,
        })
    }

    fn get(&self, digest: &str) -> Option<&str> {
        self.index.get(digest).map(String::as_str)
    }

    /// Remembered verdict for an inbox file whose stamp is unchanged:
    /// `Some(Some(id))` for a known report, `Some(None)` for invalid content.
    fn file(&self, key: &str, stamp: &str) -> Option<Option<String>> {
        self.data
            .files
            .get(key)
            .filter(|file| file.stamp == stamp)
            .map(|file| file.id.clone())
    }

    fn remember(&mut self, key: String, stamp: String, id: Option<String>) {
        let file = FileRecord { stamp, id };
        if self.data.files.get(&key) != Some(&file) {
            self.data.files.insert(key, file);
            self.dirty = true;
        }
    }

    fn record(&mut self, digest: String, id: String) -> Result<()> {
        if self.index.contains_key(&digest) {
            return Ok(());
        }
        while self.data.entries.len() >= MAX_LEDGER_ENTRIES {
            let evicted = self.data.entries.remove(0);
            self.index.remove(&evicted.digest);
        }
        self.index.insert(digest.clone(), id.clone());
        self.data.entries.push(Record { digest, id });
        self.save()
    }

    /// Forget files that left the inbox, keep the resume position and save
    /// once if anything changed.
    fn finish(mut self, live: &HashSet<String>, cursor: Option<String>) -> Result<()> {
        let before = self.data.files.len();
        self.data.files.retain(|key, _| live.contains(key));
        if self.data.files.len() != before || self.data.cursor != cursor {
            self.data.cursor = cursor;
            self.dirty = true;
        }
        if self.dirty {
            self.save()?;
        }
        Ok(())
    }

    fn save(&mut self) -> Result<()> {
        ensure!(check_dir(&self.dir)?, "Unsafe report ledger directory");
        let path = self.dir.join(LEDGER_FILE);
        check_storage_file(&path)?;
        let raw = serde_json::to_vec(&self.data)?;
        ensure!(
            raw.len() as u64 <= MAX_LEDGER_BYTES,
            "Private report ledger exceeds its size limit"
        );
        let mut temp = NamedTempFile::new_in(&self.dir)?;
        temp.write_all(&raw)?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        self.dirty = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};
    use tempfile::TempDir;

    fn fixture() -> Result<(TempDir, TempDir, Store)> {
        let root = tempfile::tempdir()?;
        let home = tempfile::tempdir()?;
        let store = Store::open_in(root.path(), true, Some(home.path().to_owned()))?;
        Ok((root, home, store))
    }

    fn inbox(store: &Store) -> Result<PathBuf> {
        let dir = store.root.join(".braindead").join("reports");
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    #[test]
    fn requires_init_and_leaves_empty_game_untouched() -> Result<()> {
        let root = tempfile::tempdir()?;
        let home = tempfile::tempdir()?;
        let uninit = Store::open_in(root.path(), false, Some(home.path().to_owned()))?;
        assert!(ingest(&uninit, None).is_err());

        let store = Store::open_in(root.path(), true, Some(home.path().to_owned()))?;
        let res = ingest(&store, None)?;
        assert_eq!(
            res,
            json!({
                "checked": true,
                "imported": 0,
                "duplicates": 0,
                "invalid": 0,
                "pending": false,
                "partial": false,
                "notice": null,
                "items": [],
            })
        );
        assert!(!store.root.join(".braindead").join("reports").exists());
        assert!(!store.auxiliary("reports")?.exists());
        Ok(())
    }

    #[test]
    fn workflow_requires_a_typed_playtest_signal_before_import() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let dir = inbox(&store)?;
        let unrelated = [
            json!({"ok":true}),
            json!({"passed":true,"durationMs":123,"name":"Inventory"}),
            json!({"ok":false,"error":"Build failed"}),
            json!({"ok":true,"stopped":"yes"}),
            json!({"ok":true,"stopped":{}}),
            json!({"ok":true,"until":{"ok":"true"}}),
            json!({"ok":true,"serverReady":1}),
            json!({"ok":true,"consoleErrors":{}}),
            json!({"ok":true,"consoleErrors":{"server":{"entries":"none"}}}),
        ];
        for (i, report) in unrelated.iter().enumerate() {
            fs::write(dir.join(format!("{i}.json")), report.to_string())?;
        }
        fs::write(
            store.root.join("unrelated.json"),
            r#"{"ok":true,"value":7}"#,
        )?;
        let page = ingest(&store, Some("unrelated.json"))?;
        assert_eq!(page["invalid"], unrelated.len() + 1);
        assert_eq!(page["imported"], 0);
        assert!(store.all(None)?.0.is_empty());
        for report in [
            json!({"ok":true,"serverReady":true}),
            json!({"ok":true,"clientUntil":{"ok":true}}),
            json!({"ok":true,"untilConsole":{"matched":false}}),
            json!({"ok":false,"until":{"timedOut":true}}),
            json!({"ok":true,"consoleErrors":{"server":{"entries":[]}}}),
        ] {
            assert!(
                parse_report(&serde_json::to_vec(&report)?).is_some(),
                "{report}"
            );
        }
        Ok(())
    }

    #[test]
    fn imports_inbox_pass_and_fail_idempotently_across_restarts_without_mutating_sources()
    -> Result<()> {
        let (root, home, store) = fixture()?;
        let dir = inbox(&store)?;
        let pass_path = dir.join("a-pass.json");
        let fail_path = dir.join("b-fail.json");
        let pass_raw = br#"{"ok":true,"until":{"ok":true},"secret":"raw-player-token"}"#;
        let fail_raw =
            br#"{"stopped":true,"ok":false,"error":"Studio bridge failed for player 987654"}"#;
        fs::write(&pass_path, pass_raw)?;
        fs::write(&fail_path, fail_raw)?;
        // Non-JSON and nested directories must be ignored without scanning.
        fs::write(dir.join("notes.txt"), "ignore me")?;
        let nested = dir.join("nested");
        fs::create_dir_all(&nested)?;
        fs::write(nested.join("ignored.json"), r#"{"stopped":true,"ok":true}"#)?;

        let first = ingest(&store, None)?;
        assert_eq!(first["imported"], 2);
        assert_eq!(first["duplicates"], 0);
        assert_eq!(first["invalid"], 0);
        assert_eq!(first["partial"], false);
        let items = first["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["status"], "failed");
        assert_eq!(items[1]["status"], "passed");

        // Source files remain untouched.
        assert_eq!(fs::read(&pass_path)?, pass_raw);
        assert_eq!(fs::read(&fail_path)?, fail_raw);

        // Nothing written to project scope; private notes keep out raw text,
        // votes, linked source revisions and regression markers.
        let (project_entries, _) = store.all(Some("project"))?;
        assert!(project_entries.is_empty());
        assert!(store.all(Some("global"))?.0.is_empty());
        let (private_entries, _) = store.all(Some("private"))?;
        assert_eq!(private_entries.len(), 2);
        for entry in &private_entries {
            assert_eq!(entry.kind, "playtest");
            assert_eq!(entry.scope, "private");
            assert_eq!(entry.helpful, 0);
            assert_eq!(entry.unhelpful, 0);
            assert!(entry.path.is_none());
            assert!(!entry.text.contains("raw-player-token"));
            assert!(!entry.text.contains("987654"));
            assert!(!entry.text.starts_with(crate::runner::MARKER));
        }

        // Simulate restart with a fresh Store handle.
        let reopened = Store::open_in(root.path(), false, Some(home.path().to_owned()))?;
        let second = ingest(&reopened, None)?;
        assert_eq!(second["imported"], 0);
        assert_eq!(second["duplicates"], 2);
        assert_eq!(second["invalid"], 0);
        assert_eq!(second["partial"], false);
        let dup_items = second["items"].as_array().unwrap();
        assert_eq!(dup_items.len(), 2);
        assert!(dup_items.iter().all(|item| item["status"] == "duplicate"));
        let first_ids: HashSet<&str> = items
            .iter()
            .filter_map(|item| item["id"].as_str())
            .collect();
        let second_ids: HashSet<&str> = dup_items
            .iter()
            .filter_map(|item| item["id"].as_str())
            .collect();
        assert_eq!(first_ids, second_ids);
        let (private_after, _) = reopened.all(Some("private"))?;
        assert_eq!(private_after.len(), 2);
        Ok(())
    }

    #[test]
    fn deduplicates_identical_json_content_across_filenames_and_formatting() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let dir = inbox(&store)?;
        fs::write(
            dir.join("01.json"),
            "{\"ok\":true,\"until\":{\"ok\":true}}\n",
        )?;
        fs::write(
            dir.join("02.json"),
            "{\r\n  \"until\": {\r\n    \"ok\": true\r\n  },\r\n  \"ok\": true\r\n}",
        )?;

        let res = ingest(&store, None)?;
        assert_eq!(res["imported"], 1);
        assert_eq!(res["duplicates"], 1);
        assert_eq!(res["invalid"], 0);
        assert_eq!(res["partial"], false);
        let items = res["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["status"], "passed");
        assert_eq!(items[1]["status"], "duplicate");
        assert_eq!(items[0]["id"], items[1]["id"]);
        let (private_entries, _) = store.all(Some("private"))?;
        assert_eq!(private_entries.len(), 1);
        Ok(())
    }

    #[test]
    fn imports_explicit_project_relative_report_and_dedupes_inbox_overlap() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let exports = store.root.join("exports");
        fs::create_dir_all(&exports)?;
        fs::write(
            exports.join("run.json"),
            r#"{"ok":true,"until":{"ok":true}}"#,
        )?;

        let first = ingest(&store, Some("exports/run.json"))?;
        assert_eq!(first["imported"], 1);
        assert_eq!(first["duplicates"], 0);
        assert_eq!(first["invalid"], 0);
        assert_eq!(first["explicit"], first["items"][0]);

        let second = ingest(&store, Some("exports/run.json"))?;
        assert_eq!(second["imported"], 0);
        assert_eq!(second["duplicates"], 1);
        assert_eq!(second["items"][0]["id"], first["items"][0]["id"]);
        assert_eq!(second["explicit"], first["explicit"]);

        let dir = inbox(&store)?;
        fs::write(
            dir.join("in.json"),
            r#"{"stopped":true,"ok":false,"timedOut":true}"#,
        )?;
        let overlap = ingest(&store, Some(".braindead/reports/in.json"))?;
        assert_eq!(overlap["imported"], 1);
        assert_eq!(overlap["duplicates"], 0);
        assert_eq!(overlap["items"][0]["status"], "failed");
        assert_eq!(overlap["explicit"], overlap["items"][0]);
        assert!(overlap.get("inbox_failure").is_none());
        assert!(overlap.get("inbox_failures").is_none());
        Ok(())
    }

    #[test]
    fn supplied_report_and_inbox_verdicts_survive_truncation_and_replay() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let dir = inbox(&store)?;
        fs::write(
            store.root.join("run.json"),
            r#"{"ok":true,"until":{"ok":true}}"#,
        )?;
        for i in 0..=MAX_ITEMS {
            let failure = json!({"ok":false, "stopped":true, "durationMs":i});
            fs::write(dir.join(format!("{i}.json")), failure.to_string())?;
        }
        let first = ingest(&store, Some("run.json"))?;
        assert_eq!(first["explicit"]["status"], "passed");
        assert_eq!(first["inbox_failure"], first["items"][0]["id"]);
        let failures = first["inbox_failures"].as_array().unwrap();
        assert_eq!(failures.len(), MAX_ITEMS + 1);
        assert_eq!(failures[0], first["inbox_failure"]);
        assert!(
            failures
                .iter()
                .all(|id| id.as_str().unwrap().starts_with("l-"))
        );
        assert!(!failures.contains(&first["explicit"]["id"]));
        assert!(
            first["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["status"] == "failed")
        );
        let later = ingest(&store, Some(".braindead/reports/0.json"))?;
        assert_eq!(later["explicit"]["status"], "failed");
        assert_eq!(later["imported"], 0);
        assert!(later.get("inbox_failure").is_none());
        assert!(later.get("inbox_failures").is_none());
        Ok(())
    }

    #[test]
    fn rejects_unsafe_explicit_paths_and_protects_against_links() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let outside = tempfile::tempdir()?;
        let outside_file = outside.path().join("outside.json");
        fs::write(&outside_file, r#"{"stopped":true,"ok":true}"#)?;

        fs::write(
            store.root.join("plain.txt"),
            r#"{"stopped":true,"ok":true}"#,
        )?;
        fs::write(
            store.root.join(".braindead").join("tests.json"),
            r#"{"stopped":true,"ok":true}"#,
        )?;
        let nested_game = store.root.join("subgame");
        fs::create_dir_all(nested_game.join(".braindead"))?;
        fs::write(
            nested_game.join("report.json"),
            r#"{"stopped":true,"ok":true}"#,
        )?;

        for bad in [
            "",
            "../outside.json",
            "/etc/report.json",
            "C:\\temp\\report.json",
            "plain.txt",
            ".git/config.json",
            ".braindead/tests.json",
            ".braindead/entries/p-0000000000000000.json",
            ".braindead/reports/sub/a.json",
            "missing.json",
            "CON.json",
            "subgame/report.json",
        ] {
            assert!(
                ingest(&store, Some(bad)).is_err(),
                "expected error for {bad}"
            );
        }

        // Hardlink protection for both explicit report and inbox.
        let original = store.root.join("origin.json");
        let hard = store.root.join("hard.json");
        fs::write(&original, r#"{"stopped":true,"ok":true}"#)?;
        fs::hard_link(&original, &hard)?;
        assert!(ingest(&store, Some("hard.json")).is_err());

        let dir = inbox(&store)?;
        let inbox_hard = dir.join("hard.json");
        fs::hard_link(&original, &inbox_hard)?;
        let res = ingest(&store, None)?;
        assert_eq!(res["imported"], 0);
        assert_eq!(res["invalid"], 1);
        fs::remove_file(&inbox_hard)?;

        // Symlink protection where supported by OS permissions.
        let explicit_sym = store.root.join("sym.json");
        let inbox_sym = dir.join("sym.json");
        #[cfg(unix)]
        let sym_ok = std::os::unix::fs::symlink(&outside_file, &explicit_sym).is_ok()
            && std::os::unix::fs::symlink(&outside_file, &inbox_sym).is_ok();
        #[cfg(windows)]
        let sym_ok = std::os::windows::fs::symlink_file(&outside_file, &explicit_sym).is_ok()
            && std::os::windows::fs::symlink_file(&outside_file, &inbox_sym).is_ok();
        if sym_ok {
            assert!(ingest(&store, Some("sym.json")).is_err());
            let sym_res = ingest(&store, None)?;
            assert_eq!(sym_res["imported"], 0);
            assert_eq!(sym_res["invalid"], 1);
        }
        Ok(())
    }

    #[test]
    fn handles_invalid_unsupported_and_oversized_exports_transparently() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let dir = inbox(&store)?;
        fs::write(dir.join("01-corrupt.json"), "{not json")?;
        fs::write(
            dir.join("02-rojo.json"),
            r#"{"name":"Game","tree":{"$className":"DataModel"}}"#,
        )?;
        fs::write(dir.join("03-empty.json"), "{}")?;
        fs::create_dir(dir.join("04-dir.json"))?;
        let huge = dir.join("05-huge.json");
        File::create(&huge)?.set_len((MAX_REPORT_BYTES + 16) as u64)?;
        fs::write(
            dir.join("06-good.json"),
            r#"{"ok":true,"until":{"ok":true}}"#,
        )?;

        let res = ingest(&store, None)?;
        assert_eq!(res["imported"], 1);
        assert_eq!(res["duplicates"], 0);
        assert_eq!(res["invalid"], 5);
        assert_eq!(res["partial"], false);
        let items = res["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["status"], "passed");

        let big_explicit = store.root.join("oversized.json");
        File::create(&big_explicit)?.set_len((MAX_REPORT_BYTES + 32) as u64)?;
        let big_res = ingest(&store, Some("oversized.json"))?;
        assert_eq!(big_res["imported"], 0);
        assert_eq!(big_res["duplicates"], 1);
        assert_eq!(big_res["invalid"], 6);
        Ok(())
    }

    #[test]
    fn caps_items_at_five_and_prioritizes_failures_with_partial_flag() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let dir = inbox(&store)?;
        for i in 1..=6 {
            fs::write(
                dir.join(format!("0{i}-pass.json")),
                format!(r#"{{"stopped":true,"ok":true,"durationMs":{i}}}"#),
            )?;
        }
        fs::write(
            dir.join("07-fail.json"),
            r#"{"stopped":true,"ok":false,"durationMs":7,"error":"assertion failed"}"#,
        )?;

        let res = ingest(&store, None)?;
        assert_eq!(res["imported"], 7);
        assert_eq!(res["duplicates"], 0);
        assert_eq!(res["invalid"], 0);
        assert_eq!(res["partial"], true);
        assert_eq!(res["pending"], false);
        let items = res["items"].as_array().unwrap();
        assert_eq!(items.len(), 5);
        assert_eq!(items[0]["status"], "failed");
        assert!(items[1..].iter().all(|item| item["status"] == "passed"));
        Ok(())
    }

    #[test]
    fn concurrent_ingest_creates_exactly_one_private_entry() -> Result<()> {
        let (root, home, store) = fixture()?;
        let dir = inbox(&store)?;
        fs::write(
            dir.join("shared.json"),
            r#"{"ok":true,"until":{"ok":true},"durationMs":42}"#,
        )?;

        let workers = 4usize;
        let barrier = Arc::new(Barrier::new(workers));
        let root_path = root.path().to_path_buf();
        let home_path = home.path().to_path_buf();

        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let barrier = Arc::clone(&barrier);
            let root_path = root_path.clone();
            let home_path = home_path.clone();
            handles.push(std::thread::spawn(move || -> Result<Value> {
                let s = Store::open_in(&root_path, false, Some(home_path))?;
                barrier.wait();
                ingest(&s, None)
            }));
        }

        let mut total_imported = 0u64;
        let mut total_duplicates = 0u64;
        let mut ids = HashSet::new();
        for handle in handles {
            let value = handle.join().expect("worker thread panicked")?;
            total_imported += value["imported"].as_u64().unwrap();
            total_duplicates += value["duplicates"].as_u64().unwrap();
            let id = value["items"][0]["id"].as_str().unwrap().to_owned();
            ids.insert(id);
        }

        assert_eq!(total_imported, 1);
        assert_eq!(total_duplicates, (workers - 1) as u64);
        assert_eq!(ids.len(), 1);
        let (private_entries, _) = store.all(Some("private"))?;
        assert_eq!(private_entries.len(), 1);
        Ok(())
    }

    fn ledger_file(store: &Store) -> Result<PathBuf> {
        Ok(store.auxiliary("reports")?.join(LEDGER_FILE))
    }

    #[test]
    fn automatic_import_of_template_error_writes_no_global_notes() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let dir = inbox(&store)?;
        // This message matches the DataStore lesson template that manual
        // `learn` would store globally.
        fs::write(
            dir.join("throttle.json"),
            r#"{"stopped":true,"ok":false,"error":"DataStore request throttled: queue is full for player 4242"}"#,
        )?;
        let res = ingest(&store, None)?;
        assert_eq!(res["imported"], 1);
        assert_eq!(res["items"][0]["status"], "failed");
        assert!(store.all(Some("global"))?.0.is_empty());
        assert!(store.all(Some("project"))?.0.is_empty());
        let (private, _) = store.all(Some("private"))?;
        assert_eq!(private.len(), 1);
        assert!(private[0].text.contains("Possible cause"));
        assert!(!private[0].text.contains("4242"));

        // The explicit report path behaves the same.
        fs::write(
            store.root.join("explicit.json"),
            r#"{"stopped":true,"ok":false,"error":"Workspace.Map is not a valid member of Workspace"}"#,
        )?;
        assert_eq!(ingest(&store, Some("explicit.json"))?["imported"], 1);
        assert!(store.all(Some("global"))?.0.is_empty());
        Ok(())
    }

    // Control the pre-scan clock, independent of host filesystem precision.
    fn scan_at(store: &Store, before: i64) -> Result<Value> {
        ingest_scan(store, None, collect_inbox(store, before)?)
    }

    #[test]
    fn settled_large_inbox_makes_progress_across_calls() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let dir = inbox(&store)?;
        let count = MAX_REPORTS_PER_CALL + 8;
        for i in 0..count {
            fs::write(
                dir.join(format!("{i:03}.json")),
                format!(r#"{{"stopped":true,"ok":true,"durationMs":{i}}}"#),
            )?;
        }

        let first = scan_at(&store, i64::MAX)?;
        assert_eq!(first["imported"], MAX_REPORTS_PER_CALL);
        assert_eq!(first["duplicates"], 0);
        assert_eq!(first["pending"], true);
        assert_eq!(first["partial"], true);
        assert_eq!(first["notice"], Value::Null);

        let second = scan_at(&store, i64::MAX)?;
        assert_eq!(second["imported"], 8);
        assert_eq!(second["duplicates"], MAX_REPORTS_PER_CALL);
        assert_eq!(second["pending"], false);

        let third = scan_at(&store, i64::MAX)?;
        assert_eq!(third["imported"], 0);
        assert_eq!(third["duplicates"], count);
        assert_eq!(third["invalid"], 0);
        assert_eq!(third["pending"], false);
        assert_eq!(store.all(Some("private"))?.0.len(), count);
        Ok(())
    }

    #[test]
    fn duplicate_content_beyond_the_limit_does_not_block_progress() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let dir = inbox(&store)?;
        let count = MAX_REPORTS_PER_CALL + 8;
        for i in 0..count {
            fs::write(
                dir.join(format!("{i:03}.json")),
                r#"{"stopped":true,"ok":true}"#,
            )?;
        }
        let first = scan_at(&store, i64::MAX)?;
        assert_eq!(first["imported"], 1);
        assert_eq!(first["duplicates"], MAX_REPORTS_PER_CALL - 1);
        assert_eq!(first["pending"], true);

        let second = scan_at(&store, i64::MAX)?;
        assert_eq!(second["imported"], 0);
        assert_eq!(second["duplicates"], count);
        assert_eq!(second["pending"], false);
        assert_eq!(store.all(Some("private"))?.0.len(), 1);
        Ok(())
    }

    #[test]
    fn unsettled_inbox_advances_within_read_quota_then_finishes() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let dir = inbox(&store)?;
        let count = MAX_REPORTS_PER_CALL + 8;
        for i in 0..count {
            fs::write(
                dir.join(format!("{i:03}.json")),
                format!(r#"{{"stopped":true,"ok":true,"durationMs":{i}}}"#),
            )?;
        }
        let first = scan_at(&store, 0)?;
        assert_eq!(first["imported"], MAX_REPORTS_PER_CALL);
        assert_eq!(first["pending"], true);
        let second = scan_at(&store, 0)?;
        assert_eq!(second["imported"], 8);
        assert_eq!(second["duplicates"], MAX_REPORTS_PER_CALL - 8);
        assert_eq!(second["pending"], true);
        assert_eq!(store.all(Some("private"))?.0.len(), count);
        let third = scan_at(&store, i64::MAX)?;
        assert_eq!(third["duplicates"], MAX_REPORTS_PER_CALL);
        assert_eq!(third["pending"], true);
        let fourth = scan_at(&store, i64::MAX)?;
        assert_eq!(fourth["duplicates"], count);
        assert_eq!(fourth["pending"], false);
        Ok(())
    }

    #[test]
    fn a_fresh_verdict_never_skips_changed_bytes_with_the_same_stamp() -> Result<()> {
        for (original, valid) in [
            (r#"{"stopped":true,"ok":true }"#, true),
            (r#"{"stopped":true,"ok":null }"#, false),
        ] {
            let (_root, _home, store) = fixture()?;
            let path = inbox(&store)?.join("run.json");
            fs::write(&path, original)?;
            // Preserve the exact old listing to reproduce a same-tick rewrite
            // even on filesystems whose real change clock advanced meanwhile.
            let same_stamp = collect_inbox(&store, i64::MAX)?;
            assert!(same_stamp.files[0].stamp.is_some());
            let first = scan_at(&store, 0)?;
            assert_eq!(first["imported"], usize::from(valid));
            assert_eq!(first["invalid"], usize::from(!valid));
            let replacement = r#"{"stopped":true,"ok":false}"#;
            assert_eq!(replacement.len(), original.len());
            fs::write(&path, replacement)?;
            let reread = ingest_scan(&store, None, same_stamp)?;
            assert_eq!(reread["imported"], 1, "{reread}");
            assert_eq!(reread["duplicates"], 0);
            assert_eq!(reread["items"][0]["status"], "failed");
        }
        Ok(())
    }

    #[test]
    fn report_cache_requires_independently_settled_change_and_write_times() {
        use crate::intel::index::report_times_settled as settled;
        let now = 10_000_000_000;
        let old = now - 7_000_000_001;
        assert!(settled(old, old, now));
        for unsafe_time in [0, now, now - 1, now + 1, now - 1_000_000_000] {
            assert!(!settled(old, unsafe_time, now));
            assert!(!settled(unsafe_time, old, now));
        }
    }

    #[test]
    fn equal_length_report_rewritten_with_original_mtime_is_not_a_replay() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let path = inbox(&store)?.join("run.json");
        fs::write(&path, r#"{"stopped":true,"ok":true }"#)?;
        let old = path.metadata()?;
        assert_eq!(ingest(&store, None)?["imported"], 1);
        fs::write(&path, r#"{"stopped":true,"ok":false}"#)?;
        File::options()
            .write(true)
            .open(&path)?
            .set_modified(old.modified()?)?;
        assert_eq!(path.metadata()?.len(), old.len());
        let changed = ingest(&store, None)?;
        assert_eq!(changed["imported"], 1, "{changed}");
        assert_eq!(changed["items"][0]["status"], "failed");
        assert_eq!(ingest(&store, None)?["duplicates"], 1);
        Ok(())
    }

    #[test]
    fn changed_reports_are_read_again_and_removed_ones_forgotten() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let dir = inbox(&store)?;
        let path = dir.join("run.json");
        fs::write(&path, r#"{"stopped":true,"ok":true,"durationMs":1}"#)?;
        assert_eq!(ingest(&store, None)?["imported"], 1);

        // New content under the same name is a new report.
        fs::write(&path, r#"{"stopped":true,"ok":false,"durationMs":2}"#)?;
        let changed = ingest(&store, None)?;
        assert_eq!(changed["imported"], 1);
        assert_eq!(changed["items"][0]["status"], "failed");

        // Rewritten with the same content: read again, deduplicated by digest.
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        File::options()
            .write(true)
            .open(&path)?
            .set_modified(later)?;
        let rewritten = ingest(&store, None)?;
        assert_eq!(rewritten["imported"], 0);
        assert_eq!(rewritten["duplicates"], 1);
        assert_eq!(store.all(Some("private"))?.0.len(), 2);

        // Invalid content stays visible on every call without being lost.
        fs::write(&path, r#"{"name":"not a report"}"#)?;
        for _ in 0..2 {
            let res = ingest(&store, None)?;
            assert_eq!(res["invalid"], 1);
            assert_eq!(res["imported"], 0);
        }

        fs::remove_file(&path)?;
        fs::write(
            dir.join("other.json"),
            r#"{"stopped":true,"ok":true,"durationMs":3}"#,
        )?;
        assert_eq!(scan_at(&store, i64::MAX)?["imported"], 1);
        let ledger = Ledger::open(&store)?;
        assert_eq!(ledger.data.files.len(), 1);
        assert!(ledger.data.files.contains_key(&name_key("other.json")));
        Ok(())
    }

    #[test]
    fn reports_unresolvable_entry_limit_with_notice() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let dir = inbox(&store)?;
        for i in 0..MAX_INBOX_ENTRIES + 8 {
            fs::write(dir.join(format!("note-{i:03}.txt")), "x")?;
        }
        fs::write(dir.join("run.json"), r#"{"stopped":true,"ok":true}"#)?;
        for _ in 0..2 {
            let res = ingest(&store, None)?;
            assert_eq!(res["pending"], true);
            assert_eq!(res["partial"], false);
            assert_eq!(res["notice"], ENTRY_LIMIT_NOTICE);
        }
        Ok(())
    }

    #[test]
    fn rejects_foreign_or_unknown_ledger_schema_without_importing() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let dir = inbox(&store)?;
        fs::write(dir.join("run.json"), r#"{"stopped":true,"ok":true}"#)?;
        let aux = store.auxiliary("reports")?;
        fs::create_dir_all(&aux)?;
        let owner = project_key(&store);
        for raw in [
            json!({"schema":1,"owner":owner,"entries":[]}).to_string(),
            json!({"schema":2,"owner":"0".repeat(64),"entries":[],"files":{},"cursor":null})
                .to_string(),
            json!({"schema":2,"owner":owner,"entries":[],"files":{},"cursor":null,"raw":"x"})
                .to_string(),
            json!({"schema":2,"owner":owner,"entries":[],"files":{"run.json":{"stamp":"x","id":null}},"cursor":null})
                .to_string(),
            "{broken".to_owned(),
        ] {
            fs::write(ledger_file(&store)?, &raw)?;
            assert!(ingest(&store, None).is_err(), "accepted {raw}");
            assert_eq!(fs::read_to_string(ledger_file(&store)?)?, raw);
            assert!(store.all(Some("private"))?.0.is_empty());
        }
        Ok(())
    }

    #[test]
    fn interrupted_import_is_completed_without_a_second_note() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let dir = inbox(&store)?;
        let raw = br#"{"ok":true,"until":{"ok":true}}"#;
        fs::write(dir.join("run.json"), raw)?;
        // Simulate a crash after the note was written but before the ledger
        // recorded it.
        let (digest, evidence) = parse_report(raw).unwrap();
        let early = evidence.save_private(&store, &digest)?;
        assert!(!ledger_file(&store)?.exists());

        let res = ingest(&store, None)?;
        assert_eq!(res["imported"], 1);
        assert_eq!(res["items"][0]["id"], early["summary"]["id"]);
        assert_eq!(store.all(Some("private"))?.0.len(), 1);
        assert_eq!(ingest(&store, None)?["duplicates"], 1);
        Ok(())
    }

    #[test]
    fn ledger_keeps_no_raw_names_or_content() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        let dir = inbox(&store)?;
        fs::write(
            dir.join("player-alice-session.json"),
            r#"{"stopped":true,"ok":false,"error":"raw-player-token"}"#,
        )?;
        assert_eq!(ingest(&store, None)?["imported"], 1);
        let ledger = fs::read_to_string(ledger_file(&store)?)?;
        assert!(!ledger.contains("alice"));
        assert!(!ledger.contains("raw-player-token"));
        assert!(!store.root.join(".braindead").join(LEDGER_FILE).exists());
        Ok(())
    }

    #[test]
    fn rejects_non_directory_inbox_path() -> Result<()> {
        let (_root, _home, store) = fixture()?;
        fs::write(store.root.join(".braindead").join("reports"), "not a dir")?;
        assert!(ingest(&store, None).is_err());
        Ok(())
    }
}
