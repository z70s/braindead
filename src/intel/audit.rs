//! Read-only project audit over the Luau index and dependency graph.
//!
//! `audit` reports likely unused modules (single files or whole unreachable
//! clusters, cycles included) and likely duplicate systems (identical code,
//! strongly overlapping public API or remote surface, competing invoke
//! handlers). It never changes a file and never executes game code.
//!
//! Rules that keep it from overclaiming:
//! - Only returning, requirable modules can be "unused". Scripts with a Rojo
//!   script suffix (`.server`, `.client`, `.local`, `.legacy`, `.plugin`),
//!   test and story files, and files without a final `return` are roots.
//! - Every require edge with a target counts as a use, whatever its
//!   confidence. A dynamic require makes every module below the requiring
//!   file's folder a possible root, and an unresolved require whose last name
//!   matches a module's instance name does the same. Withheld candidates are
//!   counted under `suppressed`.
//! - Duplicates need content evidence: an equal code hash of a non-trivial
//!   file, or shared distinctive API and remote names. A shared file name is
//!   reported as evidence only and never creates a finding.
//! - Each finding carries `confidence` (`high`, `medium`, `low`), `evidence`
//!   and `uncertainty`. Output is sorted and bounded, so equal input gives
//!   equal output.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use serde_json::{Value, json};

use super::graph::{self, Edge};
use super::index::Source;

/// Page size cap, matching the other code commands.
const MAX_LIMIT: usize = 100;
/// Paths listed per finding; the rest is counted in `paths_total`.
const MAX_PATHS: usize = 50;
/// Shared names listed in the evidence of a similarity finding.
const MAX_SHARED: usize = 12;
/// Features present in more files than this do not generate candidate pairs.
const MAX_FEATURE_FILES: usize = 64;
/// Upper bound on pair counter updates during candidate generation.
const MAX_PAIR_WORK: usize = 2_000_000;
/// Upper bound on reported similarity pairs.
const MAX_SIMILAR: usize = 5_000;
/// Minimum shared distinctive features and Jaccard overlap for similar APIs.
const MIN_SHARED: usize = 3;
const MIN_JACCARD: f64 = 0.6;
const MAX_WARNINGS: usize = 10;

const HIGH: u8 = 0;
const MEDIUM: u8 = 1;
const LOW: u8 = 2;

/// Member names so common across frameworks that sharing them proves nothing.
const GENERIC: &[&str] = &[
    "new",
    "init",
    "start",
    "stop",
    "destroy",
    "get",
    "set",
    "update",
    "run",
    "setup",
    "cleanup",
    "constructor",
    "tostring",
    "__index",
    "knitinit",
    "knitstart",
    "oninit",
    "onstart",
    "load",
    "render",
    "didmount",
    "willunmount",
    "client",
    "server",
    "is",
];

const SCRIPT_SUFFIXES: &[&str] = &["server", "client", "local", "legacy", "plugin"];
const TEST_DIRS: &[&str] = &[
    "test",
    "tests",
    "__tests__",
    "spec",
    "specs",
    "testez",
    "jest",
    "stories",
    "storybook",
    "fixtures",
    "benchmarks",
    "bench",
];
const TEST_SUFFIXES: &[&str] = &[
    ".spec", ".test", "_test", "_spec", ".story", ".bench", ".stories",
];

fn level(rank: u8) -> &'static str {
    match rank {
        HIGH => "high",
        MEDIUM => "medium",
        _ => "low",
    }
}

fn kind_order(kind: &str) -> u8 {
    match kind {
        "exact_duplicate" => 0,
        "duplicate_handler" => 1,
        "similar_api" => 2,
        "orphan_cluster" => 3,
        _ => 4,
    }
}

fn norm(path: &str) -> String {
    path.replace('\\', "/")
}

/// Directory and file stem (last extension removed) of a forward-slash path.
fn split(path: &str) -> (&str, &str) {
    let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    (dir, stem)
}

fn script_suffix(stem: &str) -> Option<&'static str> {
    let (_, suffix) = stem.rsplit_once('.')?;
    SCRIPT_SUFFIXES
        .iter()
        .copied()
        .find(|s| s.eq_ignore_ascii_case(suffix))
}

/// The Rojo instance name of a file: `init.*` names its folder.
fn instance_name(path: &str) -> &str {
    let (dir, stem) = split(path);
    let base = match script_suffix(stem) {
        Some(_) => stem.rsplit_once('.').map_or(stem, |(b, _)| b),
        None => stem,
    };
    if base.eq_ignore_ascii_case("init") {
        dir.rsplit('/')
            .next()
            .filter(|d| !d.is_empty())
            .unwrap_or(base)
    } else {
        base
    }
}

fn is_test(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let (dir, stem) = split(&lower);
    dir.split('/').any(|d| TEST_DIRS.contains(&d))
        || TEST_SUFFIXES.iter().any(|s| stem.ends_with(s))
        || stem.starts_with("test_")
}

fn is_entrypoint(path: &str) -> bool {
    script_suffix(split(path).1).is_some()
}

/// Last identifier-like part of a require expression.
fn tail_name(expr: &str) -> Option<&str> {
    expr.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
        .rfind(|s| !s.is_empty())
}

#[derive(Debug)]
struct Finding {
    kind: &'static str,
    paths: Vec<String>,
    confidence: u8,
    reason: String,
    evidence: Value,
    uncertainty: Vec<String>,
}

impl Finding {
    fn id(&self) -> String {
        let key = format!("{}\n{}", self.kind, self.paths.join("\n"));
        blake3::hash(key.as_bytes()).to_hex()[..12].to_string()
    }
}

/// Distinctive public surface of a file: exported members and types, and
/// non-dynamic remote names together with the action used on them.
fn features(file: &Source) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for s in &file.facts.symbols {
        match s.kind.as_str() {
            "function" | "method" => {
                if let Some((_, member)) = s.name.rsplit_once(['.', ':']) {
                    let member = member.to_lowercase();
                    if !member.is_empty() && !GENERIC.contains(&member.as_str()) {
                        out.insert(format!("api:{member}"));
                    }
                }
            }
            "exported_type" | "exported_type_function" => {
                out.insert(format!("type:{}", s.name.to_lowercase()));
            }
            _ => {}
        }
    }
    for r in &file.facts.remotes {
        let name = r.name.trim();
        if !r.dynamic && !name.is_empty() && name != "?" {
            out.insert(format!("remote:{}:{name}", r.action));
        }
    }
    out
}

/// Files with too little content for an equal hash to mean a duplicated system.
fn trivial(file: &Source) -> bool {
    let f = &file.facts;
    f.symbols.iter().filter(|s| s.kind != "module").count() + f.remotes.len() < 2
}

fn words(query: Option<&str>) -> Vec<String> {
    query
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_lowercase)
        .take(32)
        .collect()
}

fn capped(paths: &[String]) -> Value {
    json!(paths.iter().take(MAX_PATHS).collect::<Vec<_>>())
}

struct Project<'a> {
    files: &'a [Source],
    paths: Vec<String>,
    by_path: HashMap<String, usize>,
    /// Require edges between indexed files, self edges dropped, deduplicated.
    requires: Vec<BTreeSet<usize>>,
    dynamic_dirs: BTreeSet<String>,
    unresolved_names: HashSet<String>,
    dynamic_requires: usize,
    unresolved_requires: usize,
    with_diagnostics: usize,
    entrypoints: usize,
}

impl<'a> Project<'a> {
    fn new(files: &'a [Source], edges: &[Edge], warnings: &mut Vec<String>) -> Self {
        let paths: Vec<String> = files.iter().map(|f| norm(&f.path)).collect();
        let mut by_path = HashMap::new();
        for (i, p) in paths.iter().enumerate() {
            if by_path.insert(p.clone(), i).is_some() {
                warnings.push(format!("Duplicate indexed path {p}; using the last entry"));
            }
        }
        let mut p = Project {
            files,
            requires: vec![BTreeSet::new(); files.len()],
            dynamic_dirs: BTreeSet::new(),
            unresolved_names: HashSet::new(),
            dynamic_requires: 0,
            unresolved_requires: 0,
            with_diagnostics: files
                .iter()
                .filter(|f| !f.facts.diagnostics.is_empty())
                .count(),
            entrypoints: paths.iter().filter(|p| is_entrypoint(p)).count(),
            paths,
            by_path,
        };
        let mut unknown = 0;
        for e in edges.iter().filter(|e| e.kind == graph::KIND_REQUIRE) {
            let Some(&from) = p.by_path.get(&norm(&e.from)) else {
                unknown += 1;
                continue;
            };
            match e.to.as_deref().map(norm) {
                Some(to) => match p.by_path.get(&to) {
                    Some(&t) if t != from => {
                        p.requires[from].insert(t);
                    }
                    Some(_) => {}
                    None => unknown += 1,
                },
                None => {
                    if e.confidence == graph::DYNAMIC {
                        p.dynamic_requires += 1;
                        p.dynamic_dirs.insert(split(&p.paths[from]).0.to_string());
                    } else {
                        p.unresolved_requires += 1;
                    }
                    if let Some(t) = tail_name(&e.name) {
                        p.unresolved_names.insert(t.to_string());
                    }
                }
            }
        }
        if unknown > 0 {
            warnings.push(format!(
                "Ignored {unknown} require edges that name files outside the index"
            ));
        }
        p
    }

    fn candidate(&self, i: usize) -> bool {
        let path = &self.paths[i];
        !is_entrypoint(path)
            && !is_test(path)
            && self.files[i]
                .facts
                .symbols
                .iter()
                .any(|s| s.kind == "module")
    }

    fn under_loader(&self, i: usize) -> bool {
        let path = &self.paths[i];
        self.dynamic_dirs
            .iter()
            .any(|d| d.is_empty() || path.starts_with(&format!("{d}/")))
    }

    fn reachable(&self, roots: impl Iterator<Item = usize>) -> Vec<bool> {
        let mut seen = vec![false; self.files.len()];
        let mut queue: VecDeque<usize> = VecDeque::new();
        for r in roots {
            if !seen[r] {
                seen[r] = true;
                queue.push_back(r);
            }
        }
        while let Some(n) = queue.pop_front() {
            for &t in &self.requires[n] {
                if !seen[t] {
                    seen[t] = true;
                    queue.push_back(t);
                }
            }
        }
        seen
    }
}

fn orphans(p: &Project, out: &mut Vec<Finding>, suppressed: &mut BTreeMap<&'static str, usize>) {
    let n = p.files.len();
    let strict = p.reachable((0..n).filter(|&i| !p.candidate(i)));
    let possible: Vec<usize> = (0..n)
        .filter(|&i| {
            p.candidate(i)
                && !strict[i]
                && (p.under_loader(i) || p.unresolved_names.contains(instance_name(&p.paths[i])))
        })
        .collect();
    let seen = p.reachable(
        (0..n)
            .filter(|&i| strict[i])
            .chain(possible.iter().copied()),
    );
    let withheld = (0..n).filter(|&i| !strict[i] && seen[i]).count();
    if withheld > 0 {
        *suppressed.entry("possibly_referenced_modules").or_default() += withheld;
    }
    let unused: Vec<usize> = (0..n).filter(|&i| !seen[i]).collect();
    if unused.is_empty() {
        return;
    }

    // Weak components of the unreachable part; members only reach each other.
    let mut undirected: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut inbound = vec![0usize; n];
    for &a in &unused {
        for &b in &p.requires[a] {
            undirected.entry(a).or_default().push(b);
            undirected.entry(b).or_default().push(a);
            inbound[b] += 1;
        }
    }
    let mut done = vec![false; n];
    let total_unused = unused.len();
    for &start in &unused {
        if done[start] {
            continue;
        }
        let mut members = vec![start];
        done[start] = true;
        let mut k = 0;
        while k < members.len() {
            for &m in undirected.get(&members[k]).map_or(&[][..], Vec::as_slice) {
                if !done[m] {
                    done[m] = true;
                    members.push(m);
                }
            }
            k += 1;
        }
        members.sort_by(|a, b| p.paths[*a].cmp(&p.paths[*b]));
        let cyclic = cycle_members(p, &members);
        let mut heads: Vec<&String> = members
            .iter()
            .filter(|&&m| inbound[m] == 0)
            .map(|&m| &p.paths[m])
            .collect();
        if heads.is_empty() {
            heads = cyclic.iter().map(|&m| &p.paths[m]).collect();
        }

        let mut confidence = HIGH;
        let mut uncertainty = vec![
            "Only indexed files were checked; Studio-only instances, model files, plugins, packages and the command bar are not visible.".to_string(),
        ];
        if p.entrypoints == 0 {
            confidence = LOW;
            uncertainty.push("No Script entrypoints (.server/.client) were found; the scripts that load modules may live outside the synced files.".into());
        } else if p.dynamic_requires > 0 || p.unresolved_requires > 0 {
            confidence = MEDIUM;
            uncertainty.push(format!(
                "{} dynamic and {} unresolved requires elsewhere could not be followed.",
                p.dynamic_requires, p.unresolved_requires
            ));
        }
        if p.with_diagnostics > 0 {
            confidence = (confidence + 1).min(LOW);
            uncertainty.push(format!(
                "{} files have parse errors; requires in them may be missing.",
                p.with_diagnostics
            ));
        }
        if total_unused * 2 > p.files.len() && p.files.len() >= 4 {
            confidence = LOW;
            uncertainty.push("More than half of all files look unused, which suggests missing entrypoints rather than dead code.".into());
        }
        let paths: Vec<String> = members.iter().map(|&m| p.paths[m].clone()).collect();
        let single = members.len() == 1;
        let reason = if single {
            "No indexed script, test or reachable module requires this module, and no dynamic loader or unresolved require could reach it.".to_string()
        } else {
            format!(
                "These {} modules only require each other{}; nothing reachable from an entrypoint, test or dynamic loader requires any of them.",
                members.len(),
                if cyclic.is_empty() {
                    ""
                } else {
                    " (including a require cycle)"
                }
            )
        };
        out.push(Finding {
            kind: if single { "unused_module" } else { "orphan_cluster" },
            confidence,
            reason,
            evidence: json!({
                "inbound_requires_from_outside": 0,
                "members": members.len(),
                "heads": heads.iter().take(MAX_PATHS).collect::<Vec<_>>(),
                "cycle": !cyclic.is_empty(),
                "cycle_paths": cyclic.iter().take(MAX_PATHS).map(|&m| &p.paths[m]).collect::<Vec<_>>(),
                "entrypoints_in_project": p.entrypoints,
                "dynamic_requires_in_project": p.dynamic_requires,
                "unresolved_requires_in_project": p.unresolved_requires,
            }),
            uncertainty,
            paths,
        });
    }
}

/// Members on or between require cycles: what remains after repeatedly
/// removing nodes without inbound and nodes without outbound edges.
fn cycle_members(p: &Project, members: &[usize]) -> Vec<usize> {
    let set: HashSet<usize> = members.iter().copied().collect();
    let mut back: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut indeg: HashMap<usize, usize> = members.iter().map(|&m| (m, 0)).collect();
    let mut outdeg = indeg.clone();
    for &a in members {
        for &b in p.requires[a].iter().filter(|b| set.contains(b)) {
            back.entry(b).or_default().push(a);
            *indeg.get_mut(&b).unwrap() += 1;
            *outdeg.get_mut(&a).unwrap() += 1;
        }
    }
    // Linear trimming: each node leaves once, each edge is visited twice at most.
    let mut removed: HashSet<usize> = HashSet::new();
    let mut queue: VecDeque<usize> = members
        .iter()
        .copied()
        .filter(|m| indeg[m] == 0 || outdeg[m] == 0)
        .collect();
    while let Some(n) = queue.pop_front() {
        if !removed.insert(n) {
            continue;
        }
        for &b in p.requires[n].iter().filter(|b| set.contains(b)) {
            let d = indeg.get_mut(&b).unwrap();
            *d -= 1;
            if *d == 0 && !removed.contains(&b) {
                queue.push_back(b);
            }
        }
        for &a in back.get(&n).map_or(&[][..], Vec::as_slice) {
            let d = outdeg.get_mut(&a).unwrap();
            *d -= 1;
            if *d == 0 && !removed.contains(&a) {
                queue.push_back(a);
            }
        }
    }
    // `members` is sorted by path already.
    members
        .iter()
        .copied()
        .filter(|m| !removed.contains(m))
        .collect()
}

fn sides(p: &Project, members: &[usize]) -> BTreeSet<String> {
    members.iter().map(|&m| p.files[m].side.clone()).collect()
}

fn exact_duplicates(
    p: &Project,
    out: &mut Vec<Finding>,
    suppressed: &mut BTreeMap<&'static str, usize>,
) {
    let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, f) in p.files.iter().enumerate() {
        if !f.hash.is_empty() {
            groups.entry(f.hash.as_str()).or_default().push(i);
        }
    }
    for (hash, mut members) in groups {
        if members.len() < 2 {
            continue;
        }
        if trivial(&p.files[members[0]]) {
            *suppressed.entry("trivial_identical_files").or_default() += members.len();
            continue;
        }
        let tests = members.iter().filter(|&&m| is_test(&p.paths[m])).count();
        if tests == members.len() {
            *suppressed.entry("identical_test_files").or_default() += members.len();
            continue;
        }
        members.sort_by(|a, b| p.paths[*a].cmp(&p.paths[*b]));
        let mut uncertainty = vec![
            "Copies can be intentional (a vendored library or a mirrored client/server copy); compare their callers before merging.".to_string(),
        ];
        let side_set = sides(p, &members);
        if side_set.len() > 1 {
            uncertainty.push(format!(
                "Copies sit on different sides ({}); one may exist because a shared location was not available.",
                side_set.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        if tests > 0 {
            uncertainty.push(format!("{tests} of the copies are test files."));
        }
        let names: BTreeSet<&str> = members
            .iter()
            .map(|&m| instance_name(&p.paths[m]))
            .collect();
        out.push(Finding {
            kind: "exact_duplicate",
            confidence: if tests > 0 { MEDIUM } else { HIGH },
            reason: format!(
                "{} files have the same content hash after line-ending normalization.",
                members.len()
            ),
            evidence: json!({
                "hash": hash,
                "same_name": names.len() == 1,
                "sides": side_set,
                "symbols": p.files[members[0]].facts.symbols.len(),
            }),
            uncertainty,
            paths: members.iter().map(|&m| p.paths[m].clone()).collect(),
        });
    }
}

fn similar_apis(
    p: &Project,
    out: &mut Vec<Finding>,
    suppressed: &mut BTreeMap<&'static str, usize>,
    warnings: &mut Vec<String>,
) {
    let feats: Vec<BTreeSet<String>> = p
        .files
        .iter()
        .enumerate()
        .map(|(i, f)| {
            if is_test(&p.paths[i]) {
                BTreeSet::new()
            } else {
                features(f)
            }
        })
        .collect();
    let mut postings: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, set) in feats.iter().enumerate() {
        if set.len() >= MIN_SHARED {
            for f in set {
                postings.entry(f.as_str()).or_default().push(i);
            }
        }
    }
    let mut counts: HashMap<(usize, usize), usize> = HashMap::new();
    let mut work = 0usize;
    let mut generic = 0usize;
    'outer: for list in postings.values() {
        if list.len() > MAX_FEATURE_FILES {
            generic += 1;
            continue;
        }
        for (x, &a) in list.iter().enumerate() {
            for &b in &list[x + 1..] {
                work += 1;
                if work > MAX_PAIR_WORK {
                    warnings.push("Similarity search reached its work limit; some similar pairs may be missing.".into());
                    break 'outer;
                }
                *counts.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
    }
    if generic > 0 {
        *suppressed.entry("widespread_api_names").or_default() += generic;
    }
    let mut pairs: Vec<(usize, usize)> = counts
        .into_iter()
        .filter(|&(_, c)| c >= MIN_SHARED)
        .map(|((a, b), _)| {
            if p.paths[a] <= p.paths[b] {
                (a, b)
            } else {
                (b, a)
            }
        })
        .collect();
    pairs.sort_by(|x, y| (&p.paths[x.0], &p.paths[x.1]).cmp(&(&p.paths[y.0], &p.paths[y.1])));
    let mut found = Vec::new();
    for (a, b) in pairs {
        let (fa, fb) = (&p.files[a], &p.files[b]);
        if !fa.hash.is_empty() && fa.hash == fb.hash {
            continue; // reported as an exact duplicate
        }
        let shared: Vec<&String> = feats[a].intersection(&feats[b]).collect();
        let union = feats[a].len() + feats[b].len() - shared.len();
        let jaccard = shared.len() as f64 / union as f64;
        if shared.len() < MIN_SHARED || jaccard < MIN_JACCARD {
            continue;
        }
        let mut confidence = if jaccard >= 0.9 && shared.len() >= 5 {
            HIGH
        } else if jaccard >= 0.75 {
            MEDIUM
        } else {
            LOW
        };
        let mut uncertainty =
            vec!["Matched by names only; the implementations may differ in behaviour.".to_string()];
        let linked = p.requires[a].contains(&b) || p.requires[b].contains(&a);
        if linked {
            confidence = (confidence + 1).min(LOW);
            uncertainty
                .push("One module requires the other, so it may be a facade or wrapper.".into());
        }
        if fa.side != fb.side {
            uncertainty.push(format!(
                "The files sit on different sides ({} and {}); they may be deliberate client and server variants.",
                fa.side, fb.side
            ));
        }
        let remotes = shared.iter().filter(|s| s.starts_with("remote:")).count();
        let name_a = instance_name(&p.paths[a]);
        found.push(Finding {
            kind: "similar_api",
            confidence,
            reason: format!(
                "{} of {} distinctive public names are shared (Jaccard {:.2}); the file names were not used as evidence.",
                shared.len(),
                union,
                jaccard
            ),
            evidence: json!({
                "jaccard": (jaccard * 100.0).round() / 100.0,
                "shared": shared.len(),
                "shared_remotes": remotes,
                "shared_names": shared.iter().take(MAX_SHARED).collect::<Vec<_>>(),
                "only_first": feats[a].difference(&feats[b]).take(MAX_SHARED).collect::<Vec<_>>(),
                "only_second": feats[b].difference(&feats[a]).take(MAX_SHARED).collect::<Vec<_>>(),
                "same_name": name_a == instance_name(&p.paths[b]),
                "require_each_other": linked,
            }),
            uncertainty,
            paths: vec![p.paths[a].clone(), p.paths[b].clone()],
        });
    }
    if found.len() > MAX_SIMILAR {
        found.sort_by(|x, y| {
            x.confidence
                .cmp(&y.confidence)
                .then_with(|| x.paths.cmp(&y.paths))
        });
        warnings.push(format!(
            "Kept the strongest {MAX_SIMILAR} of {} similar API pairs.",
            found.len()
        ));
        found.truncate(MAX_SIMILAR);
    }
    out.extend(found);
}

/// Several files install a callback for the same RemoteFunction; Roblox keeps
/// only the last one, so at most one of them can work.
fn duplicate_handlers(p: &Project, out: &mut Vec<Finding>) {
    let mut groups: BTreeMap<(&str, &str), BTreeSet<usize>> = BTreeMap::new();
    for (i, f) in p.files.iter().enumerate() {
        if is_test(&p.paths[i]) {
            continue;
        }
        for r in &f.facts.remotes {
            let name = r.name.trim();
            if !r.dynamic
                && !name.is_empty()
                && name != "?"
                && matches!(r.action.as_str(), "OnServerInvoke" | "OnClientInvoke")
            {
                groups
                    .entry((r.action.as_str(), name))
                    .or_default()
                    .insert(i);
            }
        }
    }
    for ((action, name), members) in groups {
        if members.len() < 2 {
            continue;
        }
        let mut members: Vec<usize> = members.into_iter().collect();
        members.sort_by(|a, b| p.paths[*a].cmp(&p.paths[*b]));
        let same_hash = members
            .windows(2)
            .all(|w| p.files[w[0]].hash == p.files[w[1]].hash);
        if same_hash {
            continue; // the exact duplicate finding already covers it
        }
        out.push(Finding {
            kind: "duplicate_handler",
            confidence: MEDIUM,
            reason: format!(
                "{} files assign {action} for a remote named {name}; only the last assignment stays active.",
                members.len()
            ),
            evidence: json!({"remote": name, "action": action, "files": members.len(), "sides": sides(p, &members)}),
            uncertainty: vec![
                "Matched by the remote's instance name; different RemoteFunctions with the same name in different folders would be a false positive.".to_string(),
            ],
            paths: members.iter().map(|&m| p.paths[m].clone()).collect(),
        });
    }
}

fn score(p: &Project, finding: &Finding, terms: &[String]) -> usize {
    let members: Vec<&Source> = finding
        .paths
        .iter()
        .filter_map(|path| p.by_path.get(path).map(|&i| &p.files[i]))
        .collect();
    terms
        .iter()
        .map(|t| {
            let mut best = if finding.kind.contains(t.as_str()) {
                2
            } else {
                0
            };
            for path in &finding.paths {
                if instance_name(path).to_lowercase() == *t {
                    best = best.max(5);
                } else if path.to_lowercase().contains(t.as_str()) {
                    best = best.max(3);
                }
            }
            for f in &members {
                let names = f
                    .facts
                    .symbols
                    .iter()
                    .map(|s| s.name.as_str())
                    .chain(f.facts.remotes.iter().map(|r| r.name.as_str()));
                for n in names {
                    let n = n.to_lowercase();
                    let member = n.rsplit([':', '.']).next().unwrap_or(&n);
                    if member == t || n == *t {
                        best = best.max(4);
                    } else if n.contains(t.as_str()) {
                        best = best.max(1);
                    }
                }
            }
            best
        })
        .sum()
}

/// Audits indexed files for likely unused modules and duplicate systems.
///
/// Returns `{findings, total, warnings, suppressed}`; `total` counts the
/// findings that match `query` before `offset` and `limit` (capped at 100)
/// are applied. Read-only: it suggests, it never edits.
pub fn audit(
    files: &[Source],
    edges: &[Edge],
    query: Option<&str>,
    limit: usize,
    offset: usize,
) -> Value {
    let mut warnings = Vec::new();
    let mut suppressed: BTreeMap<&'static str, usize> = BTreeMap::new();
    let project = Project::new(files, edges, &mut warnings);
    if project.entrypoints == 0 && !files.is_empty() {
        warnings.push(
            "No .server/.client/.local scripts found; unused-module findings are low confidence."
                .into(),
        );
    }
    let mut findings = Vec::new();
    orphans(&project, &mut findings, &mut suppressed);
    exact_duplicates(&project, &mut findings, &mut suppressed);
    similar_apis(&project, &mut findings, &mut suppressed, &mut warnings);
    duplicate_handlers(&project, &mut findings);

    let terms = words(query);
    let mut ranked: Vec<(usize, String, Finding)> = findings
        .into_iter()
        .map(|f| (score(&project, &f, &terms), f.id(), f))
        .filter(|(s, _, _)| terms.is_empty() || *s > 0)
        .collect();
    ranked.sort_by(|(sa, ia, a), (sb, ib, b)| {
        sb.cmp(sa)
            .then(a.confidence.cmp(&b.confidence))
            .then(kind_order(a.kind).cmp(&kind_order(b.kind)))
            .then(b.paths.len().cmp(&a.paths.len()))
            .then_with(|| a.paths.cmp(&b.paths))
            .then_with(|| ia.cmp(ib))
    });
    let total = ranked.len();
    let mut by_kind: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, _, f) in &ranked {
        *by_kind.entry(f.kind).or_default() += 1;
    }
    let page: Vec<Value> = ranked
        .into_iter()
        .skip(offset)
        .take(limit.min(MAX_LIMIT))
        .map(|(s, id, f)| {
            let mut v = json!({
                "id": id,
                "kind": f.kind,
                "paths": capped(&f.paths),
                "confidence": level(f.confidence),
                "reason": f.reason,
                "evidence": f.evidence,
                "uncertainty": f.uncertainty,
            });
            if f.paths.len() > MAX_PATHS {
                v["paths_total"] = json!(f.paths.len());
            }
            if !terms.is_empty() {
                v["score"] = json!(s);
            }
            v
        })
        .collect();
    let mut result = json!({
        "findings": page,
        "total": total,
        "by_kind": by_kind,
        "suppressed": suppressed,
        "files": files.len(),
    });
    if warnings.len() > MAX_WARNINGS {
        result["warning_count"] = json!(warnings.len());
        warnings.truncate(MAX_WARNINGS);
    }
    result["warnings"] = json!(warnings);
    result
}

#[cfg(test)]
mod tests {
    use super::super::luau;
    use super::*;

    fn file(path: &str, code: &str) -> Source {
        let lower = path.to_ascii_lowercase();
        let side = if lower.contains("server") {
            "server"
        } else if lower.contains("client") {
            "client"
        } else {
            "shared"
        };
        Source {
            path: path.into(),
            hash: blake3::hash(code.as_bytes()).to_hex().to_string(),
            side: side.into(),
            facts: luau::parse(path, code),
        }
    }

    fn run(files: &[Source], query: Option<&str>) -> Value {
        let edges = graph::resolve(files);
        audit(files, &edges, query, 100, 0)
    }

    fn kinds(v: &Value) -> Vec<(String, Vec<String>, String)> {
        v["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                (
                    f["kind"].as_str().unwrap().to_string(),
                    f["paths"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|p| p.as_str().unwrap().to_string())
                        .collect(),
                    f["confidence"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    const MODULE: &str = "local M = {}\nfunction M.Run() end\nreturn M\n";

    #[test]
    fn unrequired_module_is_reported_but_used_ones_scripts_and_tests_are_not() {
        let files = vec![
            file(
                "src/server/Main.server.luau",
                "local A = require(script.Parent.A)\nA.Run()\n",
            ),
            file("src/server/A.luau", MODULE),
            file(
                "src/server/B.luau",
                "local B = {}\nfunction B.Old() end\nreturn B\n",
            ),
            file("src/client/Hud.client.luau", "print('hi')\n"),
            file("src/shared/tests/A.spec.luau", "return function() end\n"),
            file("src/shared/Thing.spec.luau", "return function() end\n"),
        ];
        let v = run(&files, None);
        assert_eq!(
            kinds(&v),
            vec![(
                "unused_module".into(),
                vec!["src/server/B.luau".into()],
                "high".into()
            )]
        );
        assert_eq!(v["total"], 1);
    }

    #[test]
    fn isolated_require_cycle_is_one_cluster() {
        let files = vec![
            file("src/server/Main.server.luau", "print(1)\n"),
            file(
                "src/shared/C.luau",
                "local D = require(script.Parent.D)\nreturn {}\n",
            ),
            file(
                "src/shared/D.luau",
                "local C = require(script.Parent.C)\nreturn {}\n",
            ),
            file(
                "src/shared/E.luau",
                "local C = require(script.Parent.C)\nreturn {}\n",
            ),
        ];
        let v = run(&files, None);
        let f = &v["findings"][0];
        assert_eq!(f["kind"], "orphan_cluster");
        assert_eq!(f["paths"].as_array().unwrap().len(), 3);
        assert_eq!(f["evidence"]["cycle"], true);
        assert_eq!(f["evidence"]["heads"], json!(["src/shared/E.luau"]));
        assert_eq!(
            f["evidence"]["cycle_paths"],
            json!(["src/shared/C.luau", "src/shared/D.luau"])
        );
        assert_eq!(v["total"], 1);
    }

    #[test]
    fn dynamic_loader_folder_withholds_findings_and_lowers_others() {
        let files = vec![
            file(
                "src/server/Systems/init.server.luau",
                "for _, m in script:GetChildren() do require(m) end\n",
            ),
            file("src/server/Systems/Shop.luau", MODULE),
            file("src/server/Main.server.luau", "print(1)\n"),
            file(
                "src/shared/Lonely.luau",
                "local L = {}\nfunction L.Go() end\nreturn L\n",
            ),
        ];
        let v = run(&files, None);
        assert_eq!(
            kinds(&v),
            vec![(
                "unused_module".into(),
                vec!["src/shared/Lonely.luau".into()],
                "medium".into()
            )]
        );
        assert_eq!(v["suppressed"]["possibly_referenced_modules"], 1);
    }

    #[test]
    fn unresolved_require_with_matching_name_is_not_called_unused() {
        let files = vec![
            file(
                "src/server/Main.server.luau",
                "local P = require(game:GetService('ServerStorage').Missing.Folder.Pricing)\n",
            ),
            file("lib/Pricing.luau", MODULE),
        ];
        let v = run(&files, None);
        assert_eq!(v["total"], 0, "{v}");
    }

    #[test]
    fn without_entrypoints_everything_is_low_and_warned() {
        let files = vec![file("src/shared/A.luau", MODULE)];
        let v = run(&files, None);
        assert_eq!(kinds(&v)[0].2, "low");
        assert!(v["warnings"][0].as_str().unwrap().contains("No .server"));
    }

    #[test]
    fn identical_code_is_a_duplicate_but_trivial_copies_and_equal_names_are_not() {
        let code = "local S = {}\nfunction S.Buy() end\nfunction S.Sell() end\nreturn S\n";
        let mut files = vec![
            file(
                "src/server/Main.server.luau",
                "local a = require(script.Parent.Shop)\n",
            ),
            file("src/server/Shop.luau", code),
            file("src/server/Legacy/ShopCopy.luau", code),
            file("src/shared/Empty.luau", "return {}\n"),
            file("src/client/Empty.luau", "return {}\n"),
            // Same file name, unrelated content.
            file(
                "src/client/Shop.luau",
                "local X = {}\nfunction X.Open() end\nreturn X\n",
            ),
        ];
        files.push(file(
            "src/client/Main.client.luau",
            "local e = require(script.Parent.Empty)\nlocal s = require(script.Parent.Shop)\nlocal c = require(game.ServerScriptService.Legacy.ShopCopy)\n",
        ));
        let v = run(&files, None);
        let dup: Vec<_> = kinds(&v)
            .into_iter()
            .filter(|k| k.0.contains("duplicate"))
            .collect();
        assert_eq!(
            dup,
            vec![(
                "exact_duplicate".into(),
                vec![
                    "src/server/Legacy/ShopCopy.luau".into(),
                    "src/server/Shop.luau".into()
                ],
                "high".into()
            )]
        );
        assert!(!kinds(&v).iter().any(|k| k.0 == "similar_api"));
        assert_eq!(v["suppressed"]["trivial_identical_files"], 2);
    }

    #[test]
    fn overlapping_public_api_is_similar_but_remote_counterparts_are_not() {
        let a = "local I = {}\nfunction I.AddItem() end\nfunction I.RemoveItem() end\nfunction I.CountItems() end\nfunction I:Save() end\nfunction I.Clear() end\nfunction I.new() end\nreturn I\n";
        let b = "local Inv = {}\nfunction Inv.AddItem(x) return x end\nfunction Inv.RemoveItem() end\nfunction Inv.CountItems() end\nfunction Inv:Save() end\nfunction Inv.Clear() end\nreturn Inv\n";
        let rs = "local RS = game:GetService('ReplicatedStorage')\n";
        let server = format!(
            "{rs}RS.Buy.OnServerEvent:Connect(print)\nRS.Sell.OnServerEvent:Connect(print)\nRS.Trade.OnServerEvent:Connect(print)\n"
        );
        let client =
            format!("{rs}RS.Buy:FireServer()\nRS.Sell:FireServer()\nRS.Trade:FireServer()\n");
        let files = vec![
            file("src/server/Inventory.luau", a),
            file("src/server/Bag.luau", b),
            file("src/server/Shop.server.luau", &server),
            file("src/client/Shop.client.luau", &client),
        ];
        let v = run(&files, Some("additem"));
        let ks: Vec<_> = kinds(&v)
            .into_iter()
            .filter(|k| k.0 != "unused_module")
            .collect();
        assert_eq!(ks.len(), 1, "{v}");
        assert_eq!(ks[0].0, "similar_api");
        assert_eq!(
            ks[0].1,
            vec![
                "src/server/Bag.luau".to_string(),
                "src/server/Inventory.luau".into()
            ]
        );
        assert_eq!(ks[0].2, "high");
        assert_eq!(v["findings"][0]["evidence"]["same_name"], false);
        assert!(v["findings"][0]["score"].as_u64().unwrap() > 0);
        let all = run(&files, None);
        assert!(
            !kinds(&all)
                .iter()
                .any(|k| k.1.iter().any(|p| p.contains("Shop"))),
            "{all}"
        );
    }

    #[test]
    fn two_invoke_handlers_for_one_remote_are_flagged() {
        let rs = "local RS = game:GetService('ReplicatedStorage')\n";
        let files = vec![
            file(
                "src/server/A.server.luau",
                &format!("{rs}RS.GetCoins.OnServerInvoke = function() return 1 end\n"),
            ),
            file(
                "src/server/B.server.luau",
                &format!("{rs}RS.GetCoins.OnServerInvoke = function() return 2 end\n"),
            ),
        ];
        let v = run(&files, None);
        assert_eq!(kinds(&v)[0].0, "duplicate_handler");
        assert_eq!(kinds(&v)[0].2, "medium");
    }

    #[test]
    fn deterministic_order_independent_paged_and_bounded() {
        let mut files = vec![file("src/server/Main.server.luau", "print(1)\n")];
        for i in 0..3000 {
            // Every module shares the generic API and a widespread name.
            files.push(file(
                &format!("src/shared/m{i:04}/Mod{i}.luau"),
                &format!("local M = {{}}\nfunction M.new() end\nfunction M:Destroy() end\nfunction M.Common() end\nfunction M.Own{i}() end\nreturn M\n"),
            ));
        }
        let edges = graph::resolve(&files);
        let a = audit(&files, &edges, None, 5, 10);
        let mut rev = files.clone();
        rev.reverse();
        let mut rev_edges = edges.clone();
        rev_edges.reverse();
        let b = audit(&rev, &rev_edges, None, 5, 10);
        assert_eq!(a["findings"], b["findings"]);
        assert_eq!(a["findings"].as_array().unwrap().len(), 5);
        assert_eq!(a["total"], 3000);
        assert_eq!(a["findings"][0]["confidence"], "low");
        let capped = audit(&files, &edges, None, 1000, 0);
        assert!(capped["findings"].as_array().unwrap().len() <= MAX_LIMIT);
        assert!(!kinds(&capped).iter().any(|k| k.0 == "similar_api"));
    }

    #[test]
    fn long_unused_chain_with_tail_cycle_stays_one_bounded_finding() {
        let n = 20_000;
        let mut files = vec![file(
            "src/server/Main.server.luau",
            "print(1)
",
        )];
        let mut edges = Vec::new();
        for i in 0..n {
            files.push(file(
                &format!("src/shared/c/N{i:05}.luau"),
                "return {}
",
            ));
            let to = if i + 1 < n { i + 1 } else { n - 2 };
            edges.push(Edge {
                from: format!("src/shared/c/N{i:05}.luau"),
                to: Some(format!("src/shared/c/N{to:05}.luau")),
                kind: graph::KIND_REQUIRE.into(),
                name: "x".into(),
                line: 1,
                confidence: graph::RESOLVED.into(),
            });
        }
        let v = audit(&files, &edges, Some("orphan"), 10, 0);
        assert_eq!(v["total"], 1);
        let f = &v["findings"][0];
        assert_eq!(f["paths_total"], n);
        assert_eq!(f["paths"].as_array().unwrap().len(), MAX_PATHS);
        assert_eq!(f["evidence"]["cycle_paths"].as_array().unwrap().len(), 2);
        assert_eq!(f["evidence"]["heads"], json!(["src/shared/c/N00000.luau"]));
    }

    #[test]
    fn path_helpers_follow_rojo_names() {
        assert_eq!(instance_name("src/Mods/init.server.luau"), "Mods");
        assert_eq!(instance_name("src/Mods/Shop.client.lua"), "Shop");
        assert!(is_entrypoint("a/init.server.luau"));
        assert!(!is_entrypoint("a/Config.luau"));
        assert!(is_test("src/tests/Foo.luau") && is_test("src/Foo.spec.luau"));
        assert!(!is_test("src/Contest.luau"));
        assert_eq!(
            tail_name("game:GetService(\"X\").Folder[\"Pricing\"]"),
            Some("Pricing")
        );
    }
}
