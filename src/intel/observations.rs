//! Runtime observations next to the current static Luau index.
//!
//! Every event field outside `graph` was observed in an imported trace. `graph` is
//! a comparison with the code as it is now: inferred, never observed. Nothing from a
//! report, no argument or value and no source text is returned; source evidence is
//! limited to a path, a line and the static facts of that line.
use super::{
    graph::{self, Edge},
    index::{Index, Source},
    luau::Remote,
};
use crate::store::Store;
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
};

/// Every value `graph.status` can take, strongest static support first.
pub const STATUSES: [&str; 8] = [
    "matched",
    "inferred",
    "ambiguous",
    "mismatch",
    "dynamic",
    "unmatched",
    "runtime_only",
    "unavailable",
];
const MAX_SOURCES: usize = 3;
const MAX_PARTNERS: usize = 3;
const MAX_INDEX_WARNINGS: usize = 5;
/// `hints` looks at the newest events only, one page of the runtime store.
const HINT_WINDOW: usize = 500;
const MAX_HINTS: usize = 12;
/// Groups whose static status is computed for `hints`.
const MAX_HINT_GROUPS: usize = 64;
/// Below the 180 bytes at which the brief marks an observation as clipped.
const SUMMARY: usize = 176;

/// Timeline of the project's runtime traces, each event compared with the static index.
pub fn timeline(store: &Store, query: Option<&str>, limit: usize, offset: usize) -> Result<Value> {
    timeline_at(
        &store.auxiliary("runtime")?,
        &store.root,
        || super::scan(store, false),
        query,
        limit,
        offset,
    )
}

/// Compact `{reference,status,summary}` items for the brief. Reads only this project's
/// private runtime store and never fails the brief over runtime data.
pub fn hints(
    store: &Store,
    snapshot: &Index,
    query: Option<&str>,
    path: Option<&str>,
    limit: usize,
) -> Result<Vec<Value>> {
    if !store.ready() || limit == 0 {
        return Ok(Vec::new());
    }
    hints_at(
        &store.auxiliary("runtime")?,
        &store.root,
        || Ok(snapshot),
        query,
        path.and_then(|p| snapshot.files.iter().find(|f| f.path == p)),
        limit,
    )
}

// ---------------------------------------------------------------- static lookup

/// The label rule of the trace importer without ID masking, so a static name and an
/// observed label compare in the same alphabet.
fn normalize(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.trim().chars() {
        let c = if c.is_ascii_alphanumeric() || "_.:/#-".contains(c) {
            c
        } else {
            '_'
        };
        if !(c == '_' && out.ends_with('_')) {
            out.push(c);
        }
    }
    let out = out.trim_matches('_');
    out.chars().take(64).collect()
}

/// Static call sites that correspond to one observed remote event, and whether the
/// observing side sends.
fn expected(
    side: &str,
    action: &str,
    dir: &str,
    via: &str,
) -> Option<(&'static [&'static str], bool)> {
    let function = via == "RemoteFunction";
    let (actions, sends): (&'static [&'static str], bool) = match (side, action, function) {
        ("client", "fire", false) => (&["FireServer"], true),
        ("server", "fire", false) => (&["FireClient", "FireAllClients"], true),
        ("server", "receive", false) => (&["OnServerEvent"], false),
        ("client", "receive", false) => (&["OnClientEvent"], false),
        ("client", "invoke" | "return" | "error", true) => (&["InvokeServer"], true),
        ("server", "receive" | "return" | "error", true) => (&["OnServerInvoke"], false),
        ("server", "invoke", true) => (&["InvokeClient"], true),
        ("client", "receive", true) => (&["OnClientInvoke"], false),
        _ => return None,
    };
    let flow = if (side == "client") == sends {
        "c2s"
    } else {
        "s2c"
    };
    (dir == flow).then_some((actions, sends))
}

fn class_fits(via: &str, class: &str) -> bool {
    let class = class.trim();
    class.is_empty() || class == via || (via == "UnreliableRemoteEvent" && class == "RemoteEvent")
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    Exact,
    Weak,
    Opposite,
}

fn fit(file_side: &str, side: &str) -> Fit {
    if file_side == side {
        Fit::Exact
    } else if matches!(file_side, "server" | "client") {
        Fit::Opposite
    } else {
        Fit::Weak
    }
}

#[derive(Clone)]
struct Verdict {
    status: &'static str,
    graph: Value,
}

fn verdict(status: &'static str, note: &str) -> Verdict {
    Verdict {
        status,
        graph: json!({"status":status,"sources":[],"note":note}),
    }
}

fn severity(status: &str) -> u8 {
    match status {
        "mismatch" => 0,
        "ambiguous" => 1,
        "dynamic" => 2,
        "unmatched" => 3,
        "unavailable" => 4,
        "inferred" => 5,
        "matched" => 6,
        _ => 7,
    }
}

type Site<'a> = (usize, &'a Remote);

struct Sites<'a> {
    root: &'a Path,
    files: &'a [Source],
    by_name: HashMap<String, Vec<Site<'a>>>,
    dynamic: Vec<Site<'a>>,
    edges: Option<RemoteEdges>,
    cache: HashMap<(String, String, String, String, String), Verdict>,
}

/// The graph of one `Sites`, built at most once, with its remote edges that
/// have a target grouped by channel name. Both come from the same immutable
/// files, so the grouping cannot go stale.
struct RemoteEdges {
    edges: Vec<Edge>,
    by_name: HashMap<String, Vec<usize>>,
}

impl RemoteEdges {
    fn new(edges: Vec<Edge>) -> Self {
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, edge) in edges.iter().enumerate() {
            if edge.kind == graph::KIND_REMOTE && edge.to.is_some() {
                by_name.entry(edge.name.clone()).or_default().push(i);
            }
        }
        Self { edges, by_name }
    }

    fn named<'s>(&'s self, name: &str) -> impl Iterator<Item = &'s Edge> + use<'s> {
        let edges = &self.edges;
        self.by_name
            .get(name)
            .into_iter()
            .flatten()
            .map(move |&i| &edges[i])
    }
}

impl<'a> Sites<'a> {
    fn new(root: &'a Path, files: &'a [Source]) -> Self {
        let mut by_name: HashMap<String, Vec<Site<'a>>> = HashMap::new();
        let mut dynamic = Vec::new();
        for (i, file) in files.iter().enumerate() {
            for remote in &file.facts.remotes {
                let name = normalize(&remote.name);
                if remote.dynamic || name.is_empty() {
                    dynamic.push((i, remote));
                } else {
                    by_name.entry(name).or_default().push((i, remote));
                }
            }
        }
        Self {
            root,
            files,
            by_name,
            dynamic,
            edges: None,
            cache: HashMap::new(),
        }
    }

    fn remote_sites(&self) -> usize {
        self.files.iter().map(|f| f.facts.remotes.len()).sum()
    }

    fn source(&self, (file, remote): Site<'a>, how: &str) -> Value {
        let mut item = json!({"path":self.files[file].path,"line":remote.line,
            "action":remote.action,"class":remote.class,"side":self.files[file].side,"match":how});
        if let Some(path) = &remote.path {
            item["instance"] = json!(path);
        }
        item
    }

    fn sources(&self, sites: &[(Site<'a>, &str)], graph: &mut Value) {
        let list: Vec<Value> = sites
            .iter()
            .take(MAX_SOURCES)
            .map(|(site, how)| self.source(*site, how))
            .collect();
        graph["sources"] = json!(list);
        if sites.len() > MAX_SOURCES {
            graph["more"] = json!(sites.len() - MAX_SOURCES);
        }
    }

    /// Files on the other end of the channel, from the remote edges of the graph.
    fn partners(&mut self, file: usize, names: &BTreeSet<&str>, sends: bool) -> Vec<Value> {
        let (root, files) = (self.root, self.files);
        let edges: &RemoteEdges = self
            .edges
            .get_or_insert_with(|| RemoteEdges::new(super::mapping::resolve(root, files)));
        let me = files[file].path.as_str();
        let mut best: BTreeMap<&str, &str> = BTreeMap::new();
        // The best confidence per partner does not depend on the visiting order.
        for edge in names.iter().flat_map(|name| edges.named(name)) {
            let other = match (sends, edge.to.as_deref()) {
                (true, Some(to)) if edge.from == me => to,
                (false, Some(to)) if to == me => edge.from.as_str(),
                _ => continue,
            };
            let slot = best.entry(other).or_insert(edge.confidence.as_str());
            if graph::confidence_rank(&edge.confidence) < graph::confidence_rank(slot) {
                *slot = edge.confidence.as_str();
            }
        }
        let mut list: Vec<_> = best.into_iter().collect();
        list.sort_by_key(|(path, confidence)| (graph::confidence_rank(confidence), *path));
        list.into_iter()
            .take(MAX_PARTNERS)
            .map(|(path, confidence)| json!({"path":path,"confidence":confidence}))
            .collect()
    }

    fn judge(&mut self, e: &Value) -> Verdict {
        let field = |k: &str| e[k].as_str().unwrap_or_default().to_owned();
        let (kind, name, side, action) =
            (field("kind"), field("name"), field("side"), field("action"));
        match kind.as_str() {
            "marker" => {
                return verdict(
                    "runtime_only",
                    "The static index does not record trace markers",
                );
            }
            "state" => {
                return verdict(
                    "runtime_only",
                    "The static index does not record property or attribute changes",
                );
            }
            _ => {}
        }
        let key = (name, side, action, field("dir"), field("via"));
        if let Some(hit) = self.cache.get(&key) {
            return hit.clone();
        }
        let result = self.remote(&key.0, &key.1, &key.2, &key.3, &key.4);
        self.cache.insert(key, result.clone());
        result
    }

    fn remote(&mut self, name: &str, side: &str, action: &str, dir: &str, via: &str) -> Verdict {
        let Some((actions, sends)) = expected(side, action, dir, via) else {
            return verdict(
                "runtime_only",
                "This trace direction has no static counterpart",
            );
        };
        let named = self.by_name.get(name).cloned().unwrap_or_default();
        let (declared, calls): (Vec<_>, Vec<_>) =
            named.into_iter().partition(|(_, r)| r.action == "new");
        let mut good: Vec<(Site<'a>, Fit)> = Vec::new();
        let mut conflicts: Vec<(Site<'a>, &str)> = Vec::new();
        for (file, remote) in calls.iter().copied() {
            if !actions.contains(&remote.action.as_str()) {
                conflicts.push(((file, remote), "direction"));
            } else if !class_fits(via, &remote.class) {
                conflicts.push(((file, remote), "class"));
            } else {
                match fit(&self.files[file].side, side) {
                    Fit::Opposite => conflicts.push(((file, remote), "side")),
                    f => good.push(((file, remote), f)),
                }
            }
        }
        let expectation = format!("{} on the {side}", actions.join(" or "));
        if good.is_empty() {
            if !calls.is_empty() {
                let mut v = verdict(
                    "mismatch",
                    &format!("Code uses this name, but no site fits {expectation}"),
                );
                self.sources(&conflicts, &mut v.graph);
                return v;
            }
            let computed: Vec<(Site<'a>, &str)> = self
                .dynamic
                .iter()
                .copied()
                .filter(|(f, r)| {
                    actions.contains(&r.action.as_str())
                        && fit(&self.files[*f].side, side) != Fit::Opposite
                })
                .map(|s| (s, "dynamic"))
                .collect();
            if !computed.is_empty() {
                let mut v = verdict(
                    "dynamic",
                    &format!("No site names it; code computes remote names for {expectation}"),
                );
                self.sources(&computed, &mut v.graph);
                return v;
            }
            let note = if name.contains('#') {
                "No static site; the trace label was masked during import"
            } else if !declared.is_empty() {
                "Declared in code, but no call site fits"
            } else {
                "No static site uses this name; a custom trace label also causes this"
            };
            let mut v = verdict("unmatched", note);
            let decl: Vec<_> = declared.into_iter().map(|s| (s, "declaration")).collect();
            self.sources(&decl, &mut v.graph);
            return v;
        }
        good.sort_by(|a, b| {
            (a.1, &self.files[a.0.0].path, a.0.1.line).cmp(&(
                b.1,
                &self.files[b.0.0].path,
                b.0.1.line,
            ))
        });
        let files: BTreeSet<usize> = good.iter().map(|((f, _), _)| *f).collect();
        let labelled: Vec<(Site<'a>, &str)> = good
            .iter()
            .map(|(s, f)| {
                (
                    *s,
                    if *f == Fit::Exact {
                        "exact"
                    } else {
                        "weak_side"
                    },
                )
            })
            .collect();
        if files.len() > 1 {
            let mut v = verdict(
                "ambiguous",
                &format!("{} files fit {expectation}", files.len()),
            );
            self.sources(&labelled, &mut v.graph);
            return v;
        }
        let exact = good.iter().all(|(_, f)| *f == Fit::Exact);
        let status = if exact { "matched" } else { "inferred" };
        let note = if exact {
            "One file fits name, class, direction and side"
        } else {
            "One file fits, but its side is shared or unknown"
        };
        let mut v = verdict(status, note);
        self.sources(&labelled, &mut v.graph);
        let names: BTreeSet<&str> = good.iter().map(|((_, r), _)| r.name.trim()).collect();
        let file = good[0].0.0;
        let partners = self.partners(file, &names, sends);
        if !partners.is_empty() {
            v.graph["partners"] = json!(partners);
        }
        v
    }
}

fn index_warnings(idx: &Index, warnings: &mut Vec<String>) {
    for w in idx.warnings.iter().take(MAX_INDEX_WARNINGS) {
        warnings.push(format!("Index: {w}"));
    }
    if idx.warnings.len() > MAX_INDEX_WARNINGS {
        warnings.push(format!(
            "Index: {} more warnings",
            idx.warnings.len() - MAX_INDEX_WARNINGS
        ));
    }
    let incomplete = idx
        .files
        .iter()
        .filter(|f| !f.facts.diagnostics.is_empty())
        .count();
    if incomplete != 0 {
        warnings.push(format!(
            "{incomplete} files have parse diagnostics; static matches may be missing"
        ));
    }
}

fn load_index(index: impl FnOnce() -> Result<Index>, warnings: &mut Vec<String>) -> Option<Index> {
    match index() {
        Ok(idx) => {
            index_warnings(&idx, warnings);
            Some(idx)
        }
        Err(err) => {
            warnings.push(format!("Static Luau index unavailable: {err}"));
            None
        }
    }
}

// ---------------------------------------------------------------- timeline

fn timeline_at(
    dir: &Path,
    root: &Path,
    index: impl FnOnce() -> Result<Index>,
    query: Option<&str>,
    limit: usize,
    offset: usize,
) -> Result<Value> {
    let mut view = crate::runtime::timeline(dir, query, limit, offset)?;
    let mut events = match view["events"].take() {
        Value::Array(list) => list,
        _ => Vec::new(),
    };
    let mut warnings = Vec::new();
    // Only remote events can be compared; a page of markers or state never scans.
    let idx = if events.iter().any(|e| e["kind"] == "remote") {
        load_index(index, &mut warnings)
    } else {
        None
    };
    let mut sites = idx.as_ref().map(|i| Sites::new(root, &i.files));
    let mut status: BTreeMap<&str, usize> = STATUSES.iter().map(|s| (*s, 0)).collect();
    let mut kinds: BTreeMap<&str, usize> = ["remote", "state", "marker"]
        .iter()
        .map(|s| (*s, 0))
        .collect();
    for e in &mut events {
        let v = match (&mut sites, e["kind"].as_str()) {
            (Some(s), _) => s.judge(e),
            (None, Some("remote")) => {
                verdict("unavailable", "The static Luau index could not be read")
            }
            (None, _) => Sites::new(root, &[]).judge(e),
        };
        if let Some(k) = e["kind"].as_str().and_then(|k| kinds.get_mut(k)) {
            *k += 1;
        }
        *status.entry(v.status).or_default() += 1;
        e["graph"] = v.graph;
    }
    let runs = view["runs"].as_array().cloned().unwrap_or_default();
    let dropped: Vec<String> = runs
        .iter()
        .filter(|r| r["reportedDropped"].as_u64().unwrap_or(0) > 0)
        .filter_map(|r| r["run"].as_u64().map(|n| n.to_string()))
        .collect();
    if !dropped.is_empty() {
        warnings.push(format!(
            "Runs {} report events overwritten in the trace buffer; observations are incomplete",
            dropped.join(", ")
        ));
    }
    let flagged = runs
        .iter()
        .filter(|r| r["warnings"].as_array().is_some_and(|w| !w.is_empty()))
        .count();
    if flagged != 0 {
        warnings.push(format!(
            "{flagged} runs carry import warnings (see runs[].warnings)"
        ));
    }
    let page = events.len();
    view["events"] = Value::Array(events);
    view["counts"] = json!({
        "page": page,
        "total": view["total"],
        "runs": runs.len(),
        "kinds": kinds,
        "graph": status,
    });
    view["index"] = match (&idx, &sites) {
        (Some(i), Some(s)) => {
            json!({"used":true,"files":i.files.len(),"remoteSites":s.remote_sites(),
            "cache":i.stats["cache"]})
        }
        _ => json!({"used":false}),
    };
    view["evidence"] = json!({
        "observed": "Event fields outside graph come from imported traces",
        "static": "graph compares with the current Luau index; it is inferred, not observed",
    });
    view["warnings"] = json!(warnings);
    Ok(view)
}

// ---------------------------------------------------------------- hints

fn clip(text: &str) -> String {
    if text.len() <= SUMMARY {
        return text.to_owned();
    }
    let mut end = SUMMARY - 3;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", text[..end].trim_end())
}

#[derive(Default)]
struct Group<'v> {
    kind: &'v str,
    name: &'v str,
    latest: u64,
    runs: BTreeSet<u64>,
    count: usize,
    actions: BTreeMap<(&'v str, &'v str), usize>,
    props: BTreeSet<&'v str>,
    /// One representative event per distinct static question.
    probes: BTreeMap<(&'v str, &'v str, &'v str, &'v str), &'v Value>,
    score: usize,
    status: &'static str,
    evidence: Option<Value>,
}

fn terms(query: Option<&str>) -> Vec<String> {
    let mut words: Vec<String> = query
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|w| w.len() >= 2)
        .collect();
    words.sort();
    words.dedup();
    words.truncate(16);
    words
}

fn score(words: &[String], g: &Group) -> usize {
    let name = g.name.to_lowercase();
    words
        .iter()
        .map(|t| {
            let mut s = if name == *t {
                5
            } else if name.contains(t.as_str()) {
                2
            } else {
                0
            };
            if g.actions.keys().any(|(_, a)| a.contains(t.as_str()))
                || g.props
                    .iter()
                    .any(|p| p.to_lowercase().contains(t.as_str()))
            {
                s += 1;
            }
            s
        })
        .sum()
}

fn group_summary(g: &Group) -> String {
    let actions: Vec<String> = g
        .actions
        .iter()
        .take(4)
        .map(|((side, action), n)| format!("{side} {action}×{n}"))
        .collect();
    let more = if g.actions.len() > 4 { ", …" } else { "" };
    let runs = if g.runs.len() > 1 {
        format!(" ({} runs)", g.runs.len())
    } else {
        String::new()
    };
    let observed = format!(
        "{}: {}{more} in run {}{runs}",
        g.name,
        actions.join(", "),
        g.latest
    );
    let tail = match g.kind {
        "state" => {
            let props: Vec<_> = g.props.iter().take(3).copied().collect();
            format!(" [{}]; runtime only", props.join(", "))
        }
        "marker" => "; marker".into(),
        _ => {
            let graph = g.evidence.as_ref();
            let first = graph.and_then(|v| v["sources"].get(0));
            let at = first.map(|s| format!("{}:{}", s["path"].as_str().unwrap_or("?"), s["line"]));
            match (g.status, at) {
                ("matched" | "inferred", Some(at)) => {
                    let partner = graph
                        .and_then(|v| v["partners"].get(0))
                        .and_then(|p| p["path"].as_str())
                        .map(|p| format!(" -> {p}"))
                        .unwrap_or_default();
                    format!("; static {} {at}{partner}", g.status)
                }
                ("mismatch", Some(at)) => {
                    let action = first.and_then(|s| s["action"].as_str()).unwrap_or("?");
                    format!("; static mismatch: code has {action} at {at}")
                }
                ("ambiguous", _) => "; static ambiguous: several files fit".into(),
                ("dynamic", _) => "; static dynamic: code computes remote names".into(),
                ("unavailable", _) => "; static index unavailable".into(),
                _ => "; no static site".into(),
            }
        }
    };
    clip(&format!("{observed}{tail}"))
}

fn run_hint(run: &Value, window: &[Value]) -> Value {
    let id = run["run"].as_u64().unwrap_or(0);
    let total = run["events"].as_u64().unwrap_or(0);
    let mine: Vec<&Value> = window
        .iter()
        .filter(|e| e["run"].as_u64() == Some(id))
        .collect();
    let mut text = format!(
        "Run {id} ({}): {total} events over {} ms",
        run["importedAt"].as_str().unwrap_or("?"),
        run["spanMs"]
    );
    if mine.len() as u64 == total {
        let count = |k: &str| mine.iter().filter(|e| e["kind"] == k).count();
        text.push_str(&format!(
            " ({} remote, {} state, {} marker)",
            count("remote"),
            count("state"),
            count("marker")
        ));
    }
    let dropped = run["reportedDropped"].as_u64().unwrap_or(0);
    let notes = run["warnings"].as_array().map_or(0, Vec::len);
    if dropped > 0 {
        text.push_str(&format!("; {dropped} dropped"));
    }
    if notes > 0 {
        text.push_str(&format!("; {notes} import warnings"));
    }
    let status = if dropped > 0 || notes > 0 {
        "incomplete"
    } else {
        "observed"
    };
    json!({"reference":format!("runtime:run-{id}"),"status":status,"summary":clip(&text)})
}

fn hints_at<I: std::borrow::Borrow<Index>>(
    dir: &Path,
    root: &Path,
    index: impl FnOnce() -> Result<I>,
    query: Option<&str>,
    focus: Option<&Source>,
    limit: usize,
) -> Result<Vec<Value>> {
    let limit = limit.min(MAX_HINTS);
    if limit == 0 {
        return Ok(Vec::new());
    }
    // A file alone identifies named remotes, but cannot attribute arbitrary
    // markers, state changes or the latest run to that file.
    let words = terms(query);
    let names = focus.filter(|_| words.is_empty()).map(|file| {
        file.facts
            .remotes
            .iter()
            .filter(|r| !r.dynamic)
            .map(|r| normalize(&r.name))
            .collect::<BTreeSet<_>>()
    });
    if names.as_ref().is_some_and(BTreeSet::is_empty) {
        return Ok(Vec::new());
    }
    let unreadable = |err: anyhow::Error| {
        vec![json!({"reference":"runtime","status":"unavailable",
            "summary":clip(&format!("Runtime traces unreadable: {err}"))})]
    };
    let head = match crate::runtime::timeline(dir, None, 0, 0) {
        Ok(v) => v,
        Err(err) => return Ok(unreadable(err)),
    };
    let total = head["total"].as_u64().unwrap_or(0) as usize;
    if total == 0 {
        return Ok(Vec::new());
    }
    let page =
        match crate::runtime::timeline(dir, None, HINT_WINDOW, total.saturating_sub(HINT_WINDOW)) {
            Ok(v) => v,
            Err(err) => return Ok(unreadable(err)),
        };
    let window = page["events"].as_array().map_or(&[][..], Vec::as_slice);
    let runs = head["runs"].as_array().map_or(&[][..], Vec::as_slice);

    let mut groups: BTreeMap<(&str, &str), Group> = BTreeMap::new();
    for e in window {
        let (Some(kind), Some(name), Some(run)) =
            (e["kind"].as_str(), e["name"].as_str(), e["run"].as_u64())
        else {
            continue;
        };
        if let Some(names) = &names
            && (kind != "remote" || !names.contains(name))
        {
            continue;
        }
        let g = groups.entry((kind, name)).or_insert_with(|| Group {
            kind,
            name,
            status: "runtime_only",
            ..Group::default()
        });
        let side = e["side"].as_str().unwrap_or("?");
        let action = e["action"].as_str().unwrap_or("?");
        g.latest = g.latest.max(run);
        g.runs.insert(run);
        g.count += 1;
        *g.actions.entry((side, action)).or_default() += 1;
        if let Some(prop) = e["prop"].as_str() {
            g.props.insert(prop);
        }
        if kind == "remote" {
            let key = (
                side,
                action,
                e["dir"].as_str().unwrap_or(""),
                e["via"].as_str().unwrap_or(""),
            );
            g.probes.entry(key).or_insert(e);
        }
    }
    let mut chosen: Vec<Group> = groups
        .into_values()
        .map(|mut g| {
            g.score = score(&words, &g);
            g
        })
        .filter(|g| words.is_empty() || g.score > 0)
        .collect();
    let kind_order = |k: &str| match k {
        "remote" => 0,
        "state" => 1,
        _ => 2,
    };
    chosen.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then(kind_order(a.kind).cmp(&kind_order(b.kind)))
            .then(b.count.cmp(&a.count))
            .then(b.latest.cmp(&a.latest))
            .then(a.name.cmp(b.name))
    });
    chosen.truncate(MAX_HINT_GROUPS);

    // The static index is opened once, and only when a chosen group is a remote.
    let mut warnings = Vec::new();
    let idx = if chosen.iter().any(|g| g.kind == "remote") {
        match index() {
            Ok(i) => {
                index_warnings(i.borrow(), &mut warnings);
                Some(i)
            }
            Err(e) => {
                warnings.push(format!("Static Luau index unavailable: {e}"));
                None
            }
        }
    } else {
        None
    };
    let mut sites = idx.as_ref().map(|i| Sites::new(root, &i.borrow().files));
    for g in chosen.iter_mut().filter(|g| g.kind == "remote") {
        g.status = "matched";
        for e in g.probes.values() {
            let v = match &mut sites {
                Some(s) => s.judge(e),
                None => verdict("unavailable", "The static Luau index could not be read"),
            };
            // The weakest static support decides the group.
            if g.evidence.is_none() || severity(v.status) < severity(g.status) {
                g.status = v.status;
                g.evidence = Some(v.graph);
            }
        }
    }
    chosen.sort_by(|a, b| {
        let lead = if words.is_empty() {
            severity(a.status).cmp(&severity(b.status))
        } else {
            b.score
                .cmp(&a.score)
                .then(severity(a.status).cmp(&severity(b.status)))
        };
        lead.then(kind_order(a.kind).cmp(&kind_order(b.kind)))
            .then(b.count.cmp(&a.count))
            .then(a.name.cmp(b.name))
    });

    let reference = |g: &Group| format!("runtime:run-{}:{}", g.latest, g.name);
    let observation = |g: &Group| {
        let status = if g.kind == "remote" {
            g.status
        } else {
            "observed"
        };
        json!({"reference":reference(g),"status":status,"summary":group_summary(g)})
    };
    let run_of = |id: u64| runs.iter().find(|r| r["run"].as_u64() == Some(id));
    let mut out = Vec::new();
    if words.is_empty() {
        // Newest run first, then the observations whose static comparison needs attention.
        if names.is_none()
            && let Some(run) = runs.last()
        {
            out.push(run_hint(run, window));
        }
        out.extend(
            chosen
                .iter()
                .take(limit.saturating_sub(out.len()))
                .map(observation),
        );
    } else {
        let relevant: BTreeSet<u64> = chosen.iter().map(|g| g.latest).collect();
        let slots = if relevant.is_empty() {
            limit
        } else {
            limit.saturating_sub(1).max(1)
        };
        out.extend(chosen.iter().take(slots).map(observation));
        if let Some(run) = relevant.iter().next_back().and_then(|id| run_of(*id)) {
            out.push(run_hint(run, window));
        }
    }
    if let Some(w) = warnings.first()
        && sites.is_none()
    {
        out.push(json!({"reference":"runtime","status":"unavailable","summary":clip(w)}));
    }
    out.truncate(limit);
    Ok(out)
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::super::index;
    use super::*;
    use std::{cell::Cell, fs};

    const CLIENT: &str = r#"local ReplicatedStorage = game:GetService("ReplicatedStorage")
local Remotes = ReplicatedStorage:WaitForChild("Remotes")
Remotes.BuyItem:FireServer("sword", 1)
local offers = Remotes.ShopQuery:InvokeServer("list")
Remotes.Notify:FireServer()
"#;
    const SERVER: &str = r#"local Remotes = game:GetService("ReplicatedStorage").Remotes
Remotes.BuyItem.OnServerEvent:Connect(function(player, item, count) end)
Remotes.ShopQuery.OnServerInvoke = function(player, query)
    return {}
end
local function send(name)
    Remotes[name]:FireAllClients()
end
"#;
    const GRANT: &str = r#"local Remotes = game:GetService("ReplicatedStorage").Remotes
Remotes.Grant.OnServerEvent:Connect(function(player) end)
"#;

    struct Fixture {
        project: tempfile::TempDir,
        cache: tempfile::TempDir,
        runtime: tempfile::TempDir,
    }

    impl Fixture {
        fn new(files: &[(&str, &str)]) -> Self {
            let project = tempfile::tempdir().unwrap();
            for (path, text) in files {
                let full = project.path().join(path);
                fs::create_dir_all(full.parent().unwrap()).unwrap();
                fs::write(full, text).unwrap();
            }
            Self {
                project,
                cache: tempfile::tempdir().unwrap(),
                runtime: tempfile::tempdir().unwrap(),
            }
        }

        fn dir(&self) -> std::path::PathBuf {
            self.runtime.path().join("runtime")
        }

        fn index(&self) -> Result<Index> {
            index::build(self.project.path(), self.cache.path(), false)
        }

        /// The shape `rbx test --result/--client-result/--console` returns, payloads as
        /// `Trace.export()` encodes them.
        fn ingest(&self, server: Value, client: Value, console: &[Value]) -> Value {
            let payload = |side: &str, events: Value| {
                json!({"format":"braindead.trace","v":1,"side":side,"dropped":0,"more":false,
                    "next":events.as_array().map_or(0, Vec::len),"events":events})
                .to_string()
            };
            let lines: Vec<Value> = console
                .iter()
                .map(|e| {
                    json!({"level":"output","message":format!("{}{}", crate::runtime::MARKER,
                        json!({"format":"braindead.trace","v":1,"side":"server","events":[e]}))})
                })
                .collect();
            let report = json!({"ok":true,"result":payload("server", server),
                "clientResult":payload("client", client),"console":lines});
            crate::runtime::ingest(&self.dir(), &report).unwrap()
        }

        fn timeline(&self, query: Option<&str>, limit: usize, offset: usize) -> Value {
            timeline_at(
                &self.dir(),
                self.project.path(),
                || self.index(),
                query,
                limit,
                offset,
            )
            .unwrap()
        }

        fn hints(&self, query: Option<&str>, limit: usize) -> Vec<Value> {
            hints_at(
                &self.dir(),
                self.project.path(),
                || self.index(),
                query,
                None,
                limit,
            )
            .unwrap()
        }
    }

    const T: u64 = 1_765_700_000_000;

    fn shop() -> Fixture {
        let f = Fixture::new(&[
            ("src/client/Shop.client.luau", CLIENT),
            ("src/server/Shop.server.luau", SERVER),
            ("src/server/Grants.server.luau", GRANT),
            ("src/server/Admin.server.luau", GRANT),
        ]);
        let report = f.ingest(
            json!([
                [9, T + 94, "m", "Round", "begin"],
                [10, T + 104, "r", "BuyItem", "receive", {"d":"c2s","via":"RemoteEvent","n":2}],
                [11, T + 115, "s", "Door", "attribute", {"p":"Locked","vt":"boolean"}],
                [12, T + 120, "r", "ShopQuery", "receive", {"d":"c2s","via":"RemoteFunction","n":1}],
                [13, T + 121, "r", "Grant", "receive", {"d":"c2s","via":"RemoteEvent","n":0}],
                [14, T + 122, "r", "Notify", "fire", {"d":"s2c","via":"RemoteEvent","n":1}],
                [15, T + 123, "r", "Ping", "fire", {"d":"s2c","via":"RemoteEvent","n":0}],
            ]),
            json!([
                [1, T + 100, "r", "BuyItem", "fire", {"d":"c2s","via":"RemoteEvent","n":2}],
                [2, T + 110, "r", "ShopQuery", "invoke", {"d":"c2s","via":"RemoteFunction","n":1}],
                [3, T + 130, "r", "ShopQuery", "return", {"d":"c2s","via":"RemoteFunction","n":1}],
                [4, T + 131, "r", "Mystery_1234567", "fire", {"d":"c2s","via":"RemoteEvent","n":0}],
            ]),
            &[json!([16, T + 140, "m", "Round", "end"])],
        );
        assert_eq!(report["imported"], 12, "{report}");
        f
    }

    fn find<'a>(view: &'a Value, side: &str, name: &str, action: &str) -> &'a Value {
        view["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["side"] == side && e["name"] == name && e["action"] == action)
            .unwrap_or_else(|| panic!("{side} {name} {action} missing in {view:#}"))
    }

    #[test]
    fn real_traces_are_compared_with_real_static_facts() {
        let f = shop();
        let view = f.timeline(None, 50, 0);
        let fire = &find(&view, "client", "BuyItem", "fire")["graph"];
        assert_eq!(fire["status"], "matched", "{fire:#}");
        assert_eq!(fire["sources"][0]["path"], "src/client/Shop.client.luau");
        assert_eq!(fire["sources"][0]["line"], 3);
        assert_eq!(fire["sources"][0]["action"], "FireServer");
        assert_eq!(fire["partners"][0]["path"], "src/server/Shop.server.luau");
        let receive = &find(&view, "server", "BuyItem", "receive")["graph"];
        assert_eq!(receive["status"], "matched");
        assert_eq!(receive["sources"][0]["line"], 2);
        assert_eq!(
            receive["partners"][0]["path"],
            "src/client/Shop.client.luau"
        );
        for action in ["invoke", "return"] {
            let g = &find(&view, "client", "ShopQuery", action)["graph"];
            assert_eq!(g["status"], "matched");
            assert_eq!(g["sources"][0]["action"], "InvokeServer");
        }
        assert_eq!(
            find(&view, "server", "ShopQuery", "receive")["graph"]["sources"][0]["action"],
            "OnServerInvoke"
        );
        let grant = &find(&view, "server", "Grant", "receive")["graph"];
        assert_eq!(grant["status"], "ambiguous");
        assert_eq!(grant["sources"].as_array().unwrap().len(), 2);
        let notify = &find(&view, "server", "Notify", "fire")["graph"];
        assert_eq!(notify["status"], "mismatch");
        assert_eq!(notify["sources"][0]["match"], "direction");
        assert_eq!(notify["sources"][0]["action"], "FireServer");
        let ping = &find(&view, "server", "Ping", "fire")["graph"];
        assert_eq!(ping["status"], "dynamic");
        assert_eq!(ping["sources"][0]["line"], 7);
        let mystery = &find(&view, "client", "Mystery_#", "fire")["graph"];
        assert_eq!(mystery["status"], "unmatched");
        assert!(mystery["note"].as_str().unwrap().contains("masked"));
        for (name, action) in [("Round", "begin"), ("Round", "end"), ("Door", "attribute")] {
            let g = &find(&view, "server", name, action)["graph"];
            assert_eq!(g["status"], "runtime_only");
            assert_eq!(g["sources"], json!([]));
        }
        // Observed fields stay as imported; the graph is separate.
        let door = find(&view, "server", "Door", "attribute");
        assert_eq!(
            (door["prop"].as_str(), door["vt"].as_str()),
            (Some("Locked"), Some("boolean"))
        );
        let counts = &view["counts"];
        assert_eq!(counts["page"], 12);
        assert_eq!(counts["kinds"], json!({"marker":2,"remote":9,"state":1}));
        assert_eq!(counts["graph"]["matched"], 5);
        assert_eq!(counts["graph"]["runtime_only"], 3);
        assert_eq!(counts["graph"]["unavailable"], 0);
        assert_eq!(view["index"]["used"], true);
        assert_eq!(view["index"]["files"], 4);
        assert_eq!(view["warnings"], json!([]));
        let text = view.to_string();
        for raw in [
            "sword",
            "list",
            "1234567",
            "player",
            "OnServerEvent:Connect",
        ] {
            assert!(!text.contains(raw), "{raw} leaked");
        }
    }

    #[test]
    fn markers_alone_never_touch_the_index_and_empty_stores_are_fine() {
        let f = Fixture::new(&[]);
        let calls = Cell::new(0);
        let failing = || {
            calls.set(calls.get() + 1);
            anyhow::bail!("index must not be read")
        };
        let empty = timeline_at(&f.dir(), f.project.path(), failing, None, 50, 0).unwrap();
        assert_eq!(empty["events"], json!([]));
        assert_eq!(empty["warnings"], json!([]));
        assert!(!f.dir().exists(), "timeline must not create storage");
        assert!(
            hints_at(&f.dir(), f.project.path(), failing, Some("Round"), None, 4)
                .unwrap()
                .is_empty()
        );
        f.ingest(
            json!([
                [1, T, "m", "Round", "begin"],
                [2, T + 5, "m", "Round", "end"]
            ]),
            json!([]),
            &[],
        );
        let view = timeline_at(&f.dir(), f.project.path(), failing, None, 50, 0).unwrap();
        assert_eq!(view["counts"]["graph"]["runtime_only"], 2);
        assert_eq!(view["warnings"], json!([]));
        assert_eq!(view["index"]["used"], false);
        let hints = hints_at(&f.dir(), f.project.path(), failing, None, None, 4).unwrap();
        assert_eq!(hints[0]["reference"], "runtime:run-1");
        assert_eq!(hints[1]["status"], "observed");
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn an_unreadable_index_degrades_remote_events_only() {
        let f = shop();
        let view = timeline_at(
            &f.dir(),
            f.project.path(),
            || -> Result<Index> { anyhow::bail!("broken cache") },
            None,
            50,
            0,
        )
        .unwrap();
        assert_eq!(view["counts"]["graph"]["unavailable"], 9);
        assert_eq!(view["counts"]["graph"]["runtime_only"], 3);
        assert_eq!(
            view["warnings"][0],
            "Static Luau index unavailable: broken cache"
        );
        let hints = hints_at(
            &f.dir(),
            f.project.path(),
            || -> Result<Index> { anyhow::bail!("broken cache") },
            Some("BuyItem"),
            None,
            3,
        )
        .unwrap();
        assert_eq!(hints[0]["status"], "unavailable");
        // A tampered runtime store is an error for the timeline but only a hint for the brief.
        fs::write(f.dir().join("runtime-v1.json"), "{").unwrap();
        assert!(timeline_at(&f.dir(), f.project.path(), || f.index(), None, 5, 0).is_err());
        let broken = f.hints(None, 3);
        assert_eq!(broken.len(), 1);
        assert_eq!(broken[0]["status"], "unavailable");
    }

    #[test]
    fn sources_pages_and_hints_stay_within_limits() {
        let files: Vec<(String, &str)> = (0..6)
            .map(|i| (format!("src/server/Grant{i}.server.luau"), GRANT))
            .collect();
        let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), *t)).collect();
        let f = Fixture::new(&refs);
        let events: Vec<Value> = (0..40)
            .map(
                |i| json!([i + 1, T + i, "r", "Grant", "receive", {"d":"c2s","via":"RemoteEvent"}]),
            )
            .collect();
        f.ingest(json!(events), json!([]), &[]);
        let view = f.timeline(Some("name:Grant"), 2, 3);
        assert_eq!(view["events"].as_array().unwrap().len(), 2);
        assert_eq!(view["nextOffset"], 5);
        assert_eq!(view["counts"]["total"], 40);
        let g = &view["events"][0]["graph"];
        assert_eq!(g["status"], "ambiguous");
        assert_eq!(g["sources"].as_array().unwrap().len(), MAX_SOURCES);
        assert_eq!(g["more"], 3);
        let counts = f.timeline(None, 0, 0);
        assert_eq!(counts["events"], json!([]));
        assert_eq!(counts["index"]["used"], false);
        assert_eq!(f.timeline(None, 10_000, 0)["limit"], 500);
        assert!(f.hints(None, 0).is_empty());
        let hints = f.hints(None, 100);
        assert_eq!(hints.len(), 2);
        assert_eq!(hints[1]["reference"], "runtime:run-1:Grant");
        assert_eq!(hints[1]["status"], "ambiguous");
        assert!(
            hints[1]["summary"]
                .as_str()
                .unwrap()
                .contains("server receive×40")
        );
        assert!(f.hints(Some("nothing-here"), 5).is_empty());
    }

    #[test]
    fn path_only_hints_require_a_named_remote_in_the_file() {
        let f = shop();
        fs::write(f.project.path().join("Unrelated.luau"), "return 1").unwrap();
        let idx = f.index().unwrap();
        let hints = |path: &str, query: Option<&str>| {
            let file = idx.files.iter().find(|f| f.path == path).unwrap();
            hints_at(
                &f.dir(),
                f.project.path(),
                || Ok(&idx),
                query,
                Some(file),
                3,
            )
            .unwrap()
        };
        assert!(hints("Unrelated.luau", None).is_empty());
        let grant = hints("src/server/Grants.server.luau", None);
        assert_eq!(grant.len(), 1);
        assert_eq!(grant[0]["reference"], "runtime:run-1:Grant");
        let queried = hints("Unrelated.luau", Some("BuyItem"));
        assert_eq!(queried[0]["reference"], "runtime:run-1:BuyItem");
    }

    #[test]
    fn hints_rank_relevant_observations_and_stay_compact() {
        let f = shop();
        let hints = f.hints(Some("BuyItem"), 3);
        assert_eq!(hints.len(), 2, "{hints:#?}");
        assert_eq!(hints[0]["reference"], "runtime:run-1:BuyItem");
        assert_eq!(hints[0]["status"], "matched");
        let summary = hints[0]["summary"].as_str().unwrap();
        assert!(
            summary.contains("client fire×1, server receive×1"),
            "{summary}"
        );
        assert!(
            summary.contains("src/client/Shop.client.luau:3 -> src/server/Shop.server.luau"),
            "{summary}"
        );
        assert_eq!(hints[1]["reference"], "runtime:run-1");
        assert!(hints[1]["summary"].as_str().unwrap().contains("12 events"));
        let all = f.hints(None, 12);
        assert_eq!(all[0]["reference"], "runtime:run-1");
        assert_eq!(all[1]["status"], "mismatch");
        assert_eq!(all[1]["reference"], "runtime:run-1:Notify");
        let door = all
            .iter()
            .find(|h| h["reference"] == "runtime:run-1:Door")
            .unwrap();
        assert_eq!(door["status"], "observed");
        assert!(door["summary"].as_str().unwrap().contains("[Locked]"));
        for h in &all {
            let keys: Vec<_> = h.as_object().unwrap().keys().cloned().collect();
            assert_eq!(keys, ["reference", "status", "summary"]);
            assert!(h["summary"].as_str().unwrap().len() <= SUMMARY + 2);
        }
        let long = clip(&"x".repeat(400));
        assert!(long.len() <= SUMMARY && long.ends_with('…'));
        assert_eq!(f.hints(Some("Grant"), 1).len(), 1);
    }

    #[test]
    fn static_names_are_compared_in_the_trace_alphabet() {
        assert_eq!(normalize(" Buy Item!! "), "Buy_Item");
        assert_eq!(normalize("Shop/Buy.v2"), "Shop/Buy.v2");
        assert_eq!(expected("client", "fire", "s2c", "RemoteEvent"), None);
        assert_eq!(
            expected("server", "error", "c2s", "RemoteFunction")
                .unwrap()
                .0,
            ["OnServerInvoke"]
        );
        assert!(class_fits("UnreliableRemoteEvent", "RemoteEvent"));
        assert!(!class_fits("RemoteFunction", "RemoteEvent"));
    }

    /// The former partner search: one pass over every edge of the graph.
    fn scanned_partners(
        edges: &[Edge],
        me: &str,
        names: &BTreeSet<&str>,
        sends: bool,
    ) -> Vec<Value> {
        let mut best: BTreeMap<&str, &str> = BTreeMap::new();
        for edge in edges {
            if edge.kind != graph::KIND_REMOTE || !names.contains(edge.name.as_str()) {
                continue;
            }
            let other = match (sends, edge.to.as_deref()) {
                (true, Some(to)) if edge.from == me => to,
                (false, Some(to)) if to == me => edge.from.as_str(),
                _ => continue,
            };
            let slot = best.entry(other).or_insert(edge.confidence.as_str());
            if graph::confidence_rank(&edge.confidence) < graph::confidence_rank(slot) {
                *slot = edge.confidence.as_str();
            }
        }
        let mut list: Vec<_> = best.into_iter().collect();
        list.sort_by_key(|(path, confidence)| (graph::confidence_rank(confidence), *path));
        list.into_iter()
            .take(MAX_PARTNERS)
            .map(|(path, confidence)| json!({"path":path,"confidence":confidence}))
            .collect()
    }

    #[test]
    fn partners_by_channel_name_equal_a_full_edge_scan() {
        use super::super::luau::Facts;
        let dir = tempfile::tempdir().unwrap();
        let remote = |name: &str, action: &str| Remote {
            name: name.into(),
            class: "RemoteEvent".into(),
            action: action.into(),
            line: 1,
            dynamic: false,
            path: None,
        };
        let source = |path: String, side: &str, remotes: Vec<Remote>| Source {
            path,
            hash: String::new(),
            side: side.into(),
            facts: Facts {
                remotes,
                ..Facts::default()
            },
        };
        let mut files = Vec::new();
        for k in 0..5 {
            files.push(source(
                format!("src/client/C{k}.client.luau"),
                "client",
                vec![remote("Buy", "FireServer"), remote(" Ping ", "FireServer")],
            ));
        }
        for k in 0..2 {
            files.push(source(
                format!("src/server/S{k}.server.luau"),
                "server",
                vec![
                    remote("Buy", "OnServerEvent"),
                    remote("Ping", "OnServerEvent"),
                ],
            ));
        }
        files.push(source(
            "src/shared/Echo.luau".into(),
            "shared",
            vec![remote("Buy", "FireAllClients")],
        ));
        let edges = super::super::mapping::resolve(dir.path(), &files);
        let mut sites = Sites::new(dir.path(), &files);
        let sets: [BTreeSet<&str>; 4] = [
            ["Buy"].into(),
            ["Buy", "Ping"].into(),
            ["Ping"].into(),
            ["Nope"].into(),
        ];
        let mut found = 0;
        for (file, source) in files.iter().enumerate() {
            for sends in [true, false] {
                for names in &sets {
                    let want = scanned_partners(&edges, &source.path, names, sends);
                    found += want.len();
                    assert_eq!(sites.partners(file, names, sends), want, "{file} {sends}");
                }
            }
        }
        assert!(found > 0, "the fixture produced no remote edges");
        // Receivers list at most MAX_PARTNERS senders, strongest first.
        let receiver = files.iter().position(|f| f.path.contains("S0")).unwrap();
        assert_eq!(
            sites.partners(receiver, &sets[0], false).len(),
            MAX_PARTNERS
        );
    }
}
