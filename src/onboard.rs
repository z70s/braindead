//! Project onboarding is a private, derived catalog. Only explicit apply and
//! refresh can import original files. No command modifies the source tree.
mod adapters;
mod hints;
mod library;
mod safe;
#[cfg(test)]
mod tests;

use crate::store::Store;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

const MAX_FILE: usize = 8 * 1024 * 1024;
const MAX_SAMPLE: usize = 256 * 1024;
const MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_ENTRIES: usize = 125_000;
const MAX_RECORDS: usize = 65_536;
const MAX_CACHE: usize = 64 * 1024 * 1024;
const MAX_IMPORTS: usize = 128;
const BOUND: &str = "Onboarding limit reached. Select a smaller project subdirectory";

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Facts {
    pub(super) purpose: String,
    pub(super) symbols: Vec<String>,
    pub(super) requires: Vec<String>,
    pub(super) tags: Vec<String>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub(super) asset: String,
    pub(super) version: u32,
    pub(super) style: Option<String>,
    #[serde(default)]
    pub(super) ambiguous: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    kind: String,
    bytes: u64,
    hash: String,
    facts: Facts,
    binding: Option<Binding>,
    #[serde(default)]
    pending: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    schema: u8,
    owner: String,
    marker: String,
    records: BTreeMap<String, Record>,
}

// Keep the common status page independent of the size of the full snapshot.
// The generation must match the canonical catalog before these rows are used.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Overview {
    generation: u128,
    total: usize,
    originals: usize,
    #[serde(default)]
    pending: usize,
    first: Catalog,
}

fn write_catalog(cache: &safe::Cache, catalog: &Catalog) -> Result<()> {
    ensure!(catalog.records.len() <= MAX_RECORDS, "{BOUND}");
    let bytes = serde_json::to_vec(catalog)?;
    ensure!(bytes.len() <= MAX_CACHE, "{BOUND}");
    cache.write("catalog.json", &bytes)?;
    hints::publish(cache, catalog)?;
    if let Some(generation) = cache.stamp("catalog.json") {
        let overview = Overview {
            generation,
            total: catalog.records.len(),
            pending: catalog.records.values().filter(|r| r.pending).count(),
            originals: catalog
                .records
                .values()
                .filter(|r| r.binding.is_some())
                .count(),
            first: Catalog {
                schema: catalog.schema,
                owner: catalog.owner.clone(),
                marker: catalog.marker.clone(),
                records: catalog
                    .records
                    .iter()
                    .take(100)
                    .map(|(k, r)| (k.clone(), r.clone()))
                    .collect(),
            },
        };
        cache.write("overview.json", &serde_json::to_vec(&overview)?)?;
    }
    Ok(())
}

fn first_status(
    cache: &safe::Cache,
    a: &Input,
    marker: &str,
    ready: bool,
) -> Result<Option<Value>> {
    if a.action != "status"
        || a.path.is_some()
        || a.offset
            .unwrap_or_default()
            .saturating_add(a.limit.unwrap_or(12))
            > 100
    {
        return Ok(None);
    }
    let Some(bytes) = cache.read("overview.json", 2 * 1024 * 1024)? else {
        return Ok(None);
    };
    let Ok(data) = serde_json::from_slice::<Overview>(&bytes) else {
        return Ok(None);
    };
    if cache.stamp("catalog.json") != Some(data.generation)
        || data.total > MAX_RECORDS
        || data.originals > data.total
        || data.pending > data.total
        || data.first.records.len() != data.total.min(100)
    {
        return Ok(None);
    }
    validate_catalog(&data.first, cache)?;
    let mut scan = Inventory::default();
    scan.counts.files = data.total;
    scan.counts.originals = data.originals;
    scan.pending(data.pending, ready);
    let states = data
        .first
        .records
        .keys()
        .map(|k| (k.clone(), State::Stored))
        .collect();
    report(a, &scan, &data.first, &states, data.first.marker != marker).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    action: String,
    path: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    budget: Option<usize>,
}

fn suspicious(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("private key-----") || lower.contains("roblosecurity") {
        return true;
    }
    if lower.lines().any(|line| {
        let Some((key, _)) = line.split_once(['=', ':']) else {
            return false;
        };
        let key = key.trim_end_matches([' ', '\t', '"', '\'']);
        [
            "password",
            "passwd",
            "apikey",
            "api_key",
            "api-key",
            "access_token",
            "secret_key",
            "private_key",
            "auth_token",
            "authorization",
            "client_secret",
            "bearer_token",
        ]
        .iter()
        .any(|name| key.ends_with(name))
    }) {
        return true;
    }
    [
        "-----begin private key",
        "-----begin rsa private key",
        "-----begin openssh private key",
        ".roblosecurity",
        "authorization: bearer",
        "github_pat_",
        "ghp_",
        "aws_secret_access_key",
        "api_key=",
        "apikey=",
        "password=",
        "secret_key=",
        "access_token=",
        "xoxb-",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn safe_text(kind: &str, bytes: &[u8]) -> bool {
    if !matches!(kind, "script" | "document") {
        return true;
    }
    !bytes.contains(&0) && !suspicious(&String::from_utf8_lossy(bytes))
}

fn sanitized(value: &str, limit: usize) -> bool {
    value.chars().count() <= limit
        && !value.chars().any(char::is_control)
        && !value.contains(['\\', '@'])
        && !value.contains("://")
        && !value.starts_with('/')
        && !suspicious(value)
}

fn facts(path: &str, kind: &str, bytes: &[u8]) -> Facts {
    let mut hints = adapters::describe(path, kind, &bytes[..bytes.len().min(MAX_SAMPLE)]);
    if !sanitized(&hints.purpose, 120) {
        hints.purpose.clear();
    }
    for list in [&mut hints.symbols, &mut hints.requires, &mut hints.tags] {
        list.retain(|v| !v.is_empty() && sanitized(v, 96));
        list.truncate(8);
    }
    hints
}

fn within(path: &str, folder: &str) -> bool {
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|s| s.starts_with('/'))
}

fn validate_catalog(data: &Catalog, cache: &safe::Cache) -> Result<()> {
    ensure!(
        data.schema == 1 && data.owner == cache.owner && data.records.len() <= MAX_RECORDS,
        "Invalid private catalog"
    );
    for (path, r) in &data.records {
        ensure!(
            safe::relative(path)
                && adapters::classify(path) == Some(r.kind.as_str())
                && blake3::Hash::from_hex(&r.hash).is_ok()
                && r.bytes <= MAX_FILE as u64
                && sanitized(&r.facts.purpose, 120)
                && [&r.facts.symbols, &r.facts.tags, &r.facts.requires]
                    .iter()
                    .all(|v| v.len() <= 8 && v.iter().all(|s| sanitized(s, 96))),
            "Invalid catalog record"
        );
        if let Some(b) = &r.binding {
            let valid = |id: &str| {
                id.len() <= 100 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            };
            ensure!(
                b.version > 0 && valid(&b.asset) && b.style.as_deref().is_none_or(valid),
                "Invalid private binding"
            );
        }
    }
    Ok(())
}

#[derive(Default, Serialize)]
struct Counts {
    files: usize,
    new: usize,
    changed: usize,
    unchanged: usize,
    removed: usize,
    originals: usize,
    imported: usize,
    deferred: usize,
    skipped: usize,
    issues: usize,
}

#[derive(Clone, Copy)]
enum State {
    New,
    Changed,
    Unchanged,
    Removed,
    Stored,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Changed => "changed",
            Self::Unchanged => "unchanged",
            Self::Removed => "removed",
            Self::Stored => "stored",
        }
    }
}

#[derive(Default)]
struct Inventory {
    seen: usize,
    bytes: u64,
    paths: BTreeMap<String, &'static str>,
    counts: Counts,
    reasons: BTreeMap<&'static str, usize>,
}

impl Inventory {
    fn pending(&mut self, count: usize, ready: bool) {
        if count > 0 {
            self.counts.deferred += count;
            self.counts.issues += count;
            *self
                .reasons
                .entry(if ready {
                    "import_batch"
                } else {
                    "init_required"
                })
                .or_default() += count;
        }
    }

    fn issue(&mut self, reason: &'static str) {
        self.counts.issues += 1;
        *self.reasons.entry(reason).or_default() += 1;
    }

    fn visit(&mut self, root: &std::path::Path, folder: &str, selected: bool) -> Result<()> {
        let path = if folder.is_empty() {
            root.to_path_buf()
        } else {
            root.join(folder)
        };
        ensure!(
            path.canonicalize()? == path && safe::plain(&path.symlink_metadata()?),
            "Unsafe project directory"
        );
        let mut children = Vec::new();
        for entry in fs::read_dir(&path)? {
            self.seen += 1;
            ensure!(self.seen <= MAX_ENTRIES, "{BOUND}");
            let entry = entry?;
            let component = entry.file_name();
            let Some(name) = component.to_str() else {
                self.counts.skipped += 1;
                continue;
            };
            if !folder.is_empty() && safe::nested(&path, name) {
                ensure!(!selected, "Select the nested game separately");
                self.issue("nested_project");
                return Ok(());
            }
            if !safe::allowed(name) || safe::marker_name(name) {
                continue;
            }
            let rel = if folder.is_empty() {
                name.to_owned()
            } else {
                format!("{folder}/{name}")
            };
            if !safe::relative(&rel) {
                self.issue("path_limit");
                continue;
            }
            let kind = entry.file_type()?;
            if !kind.is_dir() && !kind.is_file() {
                self.issue("unsafe_entry");
                continue;
            }
            if kind.is_file() && adapters::classify(&rel).is_none() {
                continue;
            }
            let meta = entry.metadata()?;
            if !safe::plain(&meta) {
                self.issue("unsafe_entry");
                continue;
            }
            children.push((rel, kind.is_dir(), meta.len()));
        }
        children.sort_unstable();
        for (rel, is_dir, length) in children {
            if is_dir {
                self.visit(root, &rel, false)?;
            } else if let Some(kind) = adapters::classify(&rel) {
                if length > MAX_FILE as u64 {
                    self.counts.skipped += 1;
                    self.issue("unsafe_or_oversized");
                    continue;
                }
                self.bytes += length;
                ensure!(self.bytes <= MAX_BYTES as u64, "{BOUND}");
                self.paths.insert(rel, kind);
                ensure!(self.paths.len() <= MAX_RECORDS, "{BOUND}");
            }
        }
        Ok(())
    }
}

fn item(path: &str, r: Option<&Record>, state: State, compact: bool) -> Value {
    let mut out = json!({"path":path,"status":state.name()});
    let Some(r) = r else { return out };
    out["kind"] = json!(r.kind);
    if r.pending {
        out["deferred"] = json!(true);
    }
    if let Some(b) = &r.binding {
        out["asset"] = json!(b.asset);
        out["version"] = json!(b.version);
        if b.ambiguous {
            out["style_ambiguous"] = json!(true);
        }
        if let Some(style) = &b.style {
            out["style"] = json!(style);
        }
    }
    if compact {
        return out;
    }
    out["bytes"] = json!(r.bytes);
    if !r.facts.purpose.is_empty() {
        out["purpose"] = json!(r.facts.purpose);
    }
    for (name, list) in [
        ("symbols", &r.facts.symbols),
        ("requires", &r.facts.requires),
        ("tags", &r.facts.tags),
    ] {
        if !list.is_empty() {
            out[name] = json!(list);
        }
    }
    if r.bytes > MAX_SAMPLE as u64 {
        out["sampled"] = json!(true);
    }
    out
}

fn cost(value: &Value) -> usize {
    (value.to_string().len() + 1).div_ceil(3)
}

fn report(
    a: &Input,
    scan: &Inventory,
    catalog: &Catalog,
    states: &BTreeMap<String, State>,
    stale: bool,
) -> Result<Value> {
    let limit = a.limit.unwrap_or(12);
    let offset = a.offset.unwrap_or(0);
    let budget = a.budget.unwrap_or(900);
    let total = if a.action == "status" {
        scan.counts.files
    } else {
        states.len()
    };
    let mut out = json!({"action":a.action,"scope":"private","derived":true,"untrusted":true,
                       "counts":scan.counts,"issues":scan.reasons,"offset":offset,"limit":limit,
                       "total":total,"items":[],"next_offset":null,"partial":false,
                       "budget":budget,"estimated_tokens":16000});
    if stale {
        out["stale"] = json!(true);
    }
    if scan.counts.deferred > 0 {
        let mut next = json!({"action":"refresh","remaining":scan.counts.deferred});
        if scan.reasons.contains_key("init_required") {
            next["requires_init"] = json!(true);
        }
        if a.path.is_some() {
            next["same_path"] = json!(true);
        }
        out["continuation"] = next;
    }
    if cost(&out) > budget.saturating_sub(12) {
        out["issues"] = json!(scan.counts.issues);
        out["counts"] = json!({"files":scan.counts.files,"removed":scan.counts.removed,
                             "originals":scan.counts.originals,"skipped":scan.counts.skipped,
                             "deferred":scan.counts.deferred});
        out["partial"] = json!(true);
    }
    let mut cursor = offset.min(total);
    for (path, state) in states.iter().skip(offset).take(limit) {
        let r = catalog.records.get(path);
        if cursor + 1 < total {
            out["next_offset"] = json!(cursor + 1);
        } else {
            out["next_offset"] = Value::Null;
        }
        let mut added = false;
        for compact in [false, true] {
            out["items"]
                .as_array_mut()
                .unwrap()
                .push(item(path, r, *state, compact));
            if cost(&out) <= budget {
                if compact {
                    out["partial"] = json!(true);
                }
                added = true;
                break;
            }
            out["items"].as_array_mut().unwrap().pop();
        }
        if !added {
            if cursor == offset {
                let mut larger = out.clone();
                larger["items"] = json!([item(path, r, *state, false)]);
                out["required_budget"] = json!(cost(&larger) + 8);
            }
            break;
        }
        cursor += 1;
    }
    out["next_offset"] = if cursor < total && cursor > offset {
        json!(cursor)
    } else {
        Value::Null
    };
    if cursor < total || offset > 0 || scan.counts.issues > 0 {
        out["partial"] = json!(true);
    }
    if cost(&out) > budget {
        let mut tiny = json!({"action":a.action,"budget":budget,"estimated_tokens":16000,
                   "partial":true,"required_budget":cost(&out),"items":[],"next_offset":null});
        if let Some(next) = out.get("continuation") {
            tiny["continuation"] = next.clone();
        }
        out = tiny;
    }
    for _ in 0..3 {
        out["estimated_tokens"] = json!(cost(&out));
    }
    ensure!(cost(&out) <= budget, "Increase the response budget");
    Ok(out)
}

fn run(store: &Store, a: Input) -> Result<Value> {
    let persist = matches!(a.action.as_str(), "apply" | "refresh");
    ensure!(
        persist || matches!(a.action.as_str(), "preview" | "status"),
        "Use preview, apply, refresh or status"
    );
    ensure!(
        (128..=16_000).contains(&a.budget.unwrap_or(900))
            && (1..=100).contains(&a.limit.unwrap_or(12)),
        "Use budget 128..16000 and limit 1..100"
    );
    let selection = a.path.as_deref().unwrap_or("");
    if a.path.is_some() {
        ensure!(
            safe::relative(selection),
            "Expected a safe project-relative directory"
        );
        safe::folder(&store.root, selection)?;
        safe::check_ancestors(&store.root, selection)?;
    }
    let marker = match safe::marker(store) {
        Ok(marker) => marker,
        Err(e) if !persist && a.path.is_none() => {
            let choices = safe::choices(store)?;
            if choices.is_empty() {
                return Err(e);
            }
            let budget = a.budget.unwrap_or(900);
            let offset = a.offset.unwrap_or(0);
            let mut result = json!({"action":a.action,"scope":"private","select_root":true,
                                  "items":[],"projects":[],"offset":offset,"total":choices.len(),
                                  "budget":budget,"estimated_tokens":16000,
                                  "partial":true,"next_offset":null});
            let mut cursor = offset;
            for name in choices.iter().skip(offset).take(a.limit.unwrap_or(12)) {
                result["projects"].as_array_mut().unwrap().push(json!(name));
                if cost(&result) > budget {
                    result["projects"].as_array_mut().unwrap().pop();
                    break;
                }
                cursor += 1;
            }
            if cursor < choices.len() && cursor > offset {
                result["next_offset"] = json!(cursor);
            }
            for _ in 0..3 {
                result["estimated_tokens"] = json!(cost(&result));
            }
            ensure!(cost(&result) <= budget, "Increase the response budget");
            return Ok(result);
        }
        Err(e) => return Err(e),
    };
    let cache = safe::Cache::open(store, persist)?;
    if let Some(result) = first_status(&cache, &a, &marker, store.ready())? {
        return Ok(result);
    }
    let _guard = if persist { Some(cache.lock()?) } else { None };
    let mut catalog = match cache.read("catalog.json", MAX_CACHE)? {
        Some(bytes) => {
            serde_json::from_slice::<Catalog>(&bytes).context("Invalid private catalog")?
        }
        None => Catalog {
            schema: 1,
            owner: cache.owner.clone(),
            marker: marker.clone(),
            records: BTreeMap::new(),
        },
    };
    validate_catalog(&catalog, &cache)?;
    let mut scan = Inventory::default();
    let mut states = BTreeMap::new();
    if a.action == "status" {
        for (path, r) in &catalog.records {
            if within(path, selection) {
                states.insert(path.clone(), State::Stored);
                scan.counts.files += 1;
                scan.counts.originals += usize::from(r.binding.is_some());
                scan.pending(usize::from(r.pending), store.ready());
            }
        }
        return report(&a, &scan, &catalog, &states, catalog.marker != marker);
    }
    if catalog.marker != marker && !selection.is_empty() {
        bail!("Project configuration changed. Refresh the full game first");
    }
    catalog.marker = marker;
    scan.visit(&store.root, selection, true)?;
    let mut previous: BTreeSet<_> = catalog
        .records
        .keys()
        .filter(|p| within(p, selection))
        .cloned()
        .collect();
    let mut bytes = 0;
    let mut styles = library::Styles::default();
    for (path, kind) in std::mem::take(&mut scan.paths) {
        let Ok((data, len)) = safe::read_file(&store.root.join(&path), MAX_FILE, false) else {
            scan.counts.skipped += 1;
            scan.issue("unsafe_or_oversized");
            continue;
        };
        bytes += data.len();
        ensure!(bytes <= MAX_BYTES, "{BOUND}");
        if !safe_text(kind, &data) {
            scan.counts.skipped += 1;
            scan.issue("sensitive_or_invalid");
            continue;
        }
        let hash = blake3::hash(&data).to_hex().to_string();
        let old = catalog.records.get(&path);
        let same = old.is_some_and(|r| r.hash == hash);
        let state = if same {
            scan.counts.unchanged += 1;
            State::Unchanged
        } else if old.is_some() {
            scan.counts.changed += 1;
            State::Changed
        } else {
            scan.counts.new += 1;
            State::New
        };
        let info = if same {
            old.unwrap().facts.clone()
        } else {
            facts(&path, kind, &data)
        };
        let prior = old.and_then(|r| r.binding.as_ref());
        let mut binding = prior
            .filter(|b| {
                same && store.ready()
                    && crate::asset::attachment_intact(store, "private", &b.asset, b.version, &data)
            })
            .cloned();
        let mut pending = false;
        if persist
            && let Some(bound) = &mut binding
            && styles.refresh(store, &path, kind, bound).is_err()
        {
            // A valid byte hash alone does not prove that the private
            // asset still belongs to this managed source path.
            binding = None;
            scan.issue("style_unavailable");
        }
        if !matches!(kind, "script" | "document") && binding.is_none() {
            if !store.ready() || (persist && scan.counts.imported >= MAX_IMPORTS) {
                scan.pending(1, store.ready());
                pending = true;
            } else if persist {
                match library::ingest(store, &path, kind, &info, &data, prior, &mut styles) {
                    Ok(value) => {
                        scan.counts.imported += usize::from(value.is_some());
                        if value.is_none() {
                            scan.issue("original_declined");
                        }
                        binding = value;
                    }
                    Err(_) => scan.issue("import_failed"),
                }
            }
        }
        scan.counts.files += 1;
        if binding.as_ref().is_some_and(|b| b.ambiguous) {
            scan.issue("style_ambiguous");
        }
        scan.counts.originals += usize::from(binding.is_some());
        previous.remove(&path);
        catalog.records.insert(
            path.clone(),
            Record {
                kind: kind.to_owned(),
                bytes: len,
                hash,
                facts: info,
                binding,
                pending,
            },
        );
        states.insert(path, state);
    }
    for path in previous {
        catalog.records.remove(&path);
        states.insert(path, State::Removed);
        scan.counts.removed += 1;
    }
    if persist {
        write_catalog(&cache, &catalog)?;
    }
    report(&a, &scan, &catalog, &states, false)
}

pub(crate) fn dispatch(store: &Store, args: Value) -> Result<Value> {
    ensure!(
        args.is_object() && args.as_object().unwrap().values().all(|v| !v.is_null()),
        "Expected onboarding arguments"
    );
    run(store, serde_json::from_value(args)?)
}

pub(crate) use safe::{check_ancestors, nested as nested_game_marker};

/// A manually selected game can lack a project marker. Reuse discovery's
/// root, storage and collection checks without importing or caching anything.
pub(crate) fn check_setup_root(store: &Store) -> Result<()> {
    ensure!(
        safe::choices(store)?.is_empty(),
        "Select an individual game root, not a collection"
    );
    Ok(())
}

/// Validate a specifically selected game with a non-default Rojo file name.
pub(crate) fn game_marker(root: &std::path::Path) -> bool {
    safe::project_marker(root).is_ok()
}

pub(crate) fn auto(
    store: &Store,
    query: Option<&str>,
    path: Option<&str>,
) -> Result<Option<Value>> {
    // A missing, ambiguous or unavailable project should not break a normal brief.
    match hints::select(store, query, path) {
        Ok(value) => Ok(value),
        Err(_) if path.is_none() => {
            let mut projects = safe::choices(store).unwrap_or_default();
            projects.truncate(4);
            while !projects.is_empty() {
                let result = json!({"select_root":true,"projects":projects});
                if result.to_string().len() <= 360 {
                    return Ok(Some(result));
                }
                projects.pop();
            }
            Ok(None)
        }
        Err(_) => Ok(None),
    }
}
