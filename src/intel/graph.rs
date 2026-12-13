//! Cross-file dependency graph for Luau sources.
//!
//! `resolve` turns the per-file facts of the index into edges between files:
//! `require` edges point from the requiring file to the required module, and
//! `remote` edges point from the file that sends on a channel (FireServer,
//! FireClient, Invoke, ...) to the file that receives on it.
//!
//! Conventions:
//! - Paths are compared with forward slashes. Edge paths are the `Source.path`
//!   values as given; `impact` normalises `\` to `/` on both sides.
//! - The instance model follows Rojo: a directory is an instance, a file
//!   `Name.luau` / `Name.lua` is the instance `Name`, `.server`, `.client`,
//!   `.plugin`, `.local` and `.legacy` suffixes mark scripts that cannot be
//!   required, and `init.*` makes the directory itself the script.
//! - Confidence, strongest first: `resolved` (the path exists exactly in the
//!   file tree), `inferred` (one candidate found by a heuristic: name suffix,
//!   service mapping, alias or remote channel name), `ambiguous` (several
//!   candidates, or a candidate that contradicts the code or the side),
//!   `dynamic` (the target is computed at run time), `unresolved` (no
//!   candidate). Nothing heuristic is ever reported as `resolved`.
//! - An ambiguous require produces one edge per candidate (up to
//!   `MAX_CANDIDATES`, beyond that a single edge with `to: None`), so impact
//!   analysis can still follow every possibility while carrying the doubt.
//! - Output is sorted and free of duplicates, so equal input gives equal output.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::index::Source;
use super::luau::{Remote, Require};

pub const RESOLVED: &str = "resolved";
pub const INFERRED: &str = "inferred";
pub const AMBIGUOUS: &str = "ambiguous";
pub const DYNAMIC: &str = "dynamic";
pub const UNRESOLVED: &str = "unresolved";

pub const KIND_REQUIRE: &str = "require";
pub const KIND_REMOTE: &str = "remote";

/// More candidates than this are reported as one ambiguous edge without a target.
pub const MAX_CANDIDATES: usize = 16;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Edge {
    pub from: String,
    pub to: Option<String>,
    /// `require` or `remote`.
    pub kind: String,
    /// The require expression as written, or the remote channel name.
    pub name: String,
    /// 1-based line in `from`.
    pub line: usize,
    pub confidence: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Impact {
    pub path: String,
    /// 1 for direct dependants, more for transitive ones.
    pub depth: usize,
    /// `"<file reached before> [<kind>: <name>]"`: the already affected file
    /// this one is reached through and the edge that connects them.
    pub via: String,
    /// The weakest confidence along the chosen path.
    pub confidence: String,
}

/// Rank of a confidence value; higher is weaker. Unknown values count as unresolved.
pub fn confidence_rank(confidence: &str) -> u8 {
    match confidence {
        RESOLVED => 0,
        INFERRED => 1,
        AMBIGUOUS => 2,
        DYNAMIC => 3,
        _ => 4,
    }
}

fn weakest(a: &'static str, b: &str) -> &'static str {
    if confidence_rank(b) > confidence_rank(a) {
        match confidence_rank(b) {
            0 => RESOLVED,
            1 => INFERRED,
            2 => AMBIGUOUS,
            3 => DYNAMIC,
            _ => UNRESOLVED,
        }
    } else {
        a
    }
}

/// Builds require and remote edges for all files.
pub fn resolve(files: &[Source]) -> Vec<Edge> {
    let index = Index::new(files);
    let mut edges = Vec::new();
    for (i, file) in files.iter().enumerate() {
        for req in &file.facts.requires {
            for (target, confidence) in resolve_require(&index, i, req) {
                edges.push(Edge {
                    from: file.path.clone(),
                    to: target.map(|t| files[t].path.clone()),
                    kind: KIND_REQUIRE.to_string(),
                    name: req.expr.trim().to_string(),
                    line: req.line,
                    confidence: confidence.to_string(),
                });
            }
        }
    }
    resolve_remotes(files, &index, &mut edges);
    edges.sort_by(|a, b| {
        (&a.from, &a.kind, a.line, &a.name, &a.to, &a.confidence).cmp(&(
            &b.from,
            &b.kind,
            b.line,
            &b.name,
            &b.to,
            &b.confidence,
        ))
    });
    edges.dedup();
    edges
}

/// Files affected when `path` changes, found by a breadth-first walk against
/// the edge direction: files that require `path`, files that require those,
/// and so on. Remote edges count in both directions because a change on either
/// side of a channel can break the other. Each file appears once, at its
/// smallest depth; among paths of equal depth the strongest one wins. The
/// changed file itself is not listed. `max_depth` 0 returns nothing.
pub fn impact(edges: &[Edge], path: &str, max_depth: usize) -> Vec<Impact> {
    let mut adjacency: HashMap<String, Vec<(String, &Edge)>> = HashMap::new();
    for edge in edges {
        let Some(to) = &edge.to else { continue };
        let from = normalize(&edge.from);
        let to = normalize(to);
        if from == to {
            continue;
        }
        if edge.kind == KIND_REMOTE {
            adjacency
                .entry(from.clone())
                .or_default()
                .push((to.clone(), edge));
        }
        adjacency.entry(to).or_default().push((from, edge));
    }

    let start = normalize(path);
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(start.clone());
    let mut frontier: Vec<(String, &'static str)> = vec![(start, RESOLVED)];
    let mut out = Vec::new();

    for depth in 1..=max_depth {
        // BTreeMap keeps the level sorted by path.
        let mut next: BTreeMap<String, (&'static str, String)> = BTreeMap::new();
        for (node, node_confidence) in &frontier {
            let Some(neighbours) = adjacency.get(node) else {
                continue;
            };
            for (neighbour, edge) in neighbours {
                if visited.contains(neighbour) {
                    continue;
                }
                let confidence = weakest(node_confidence, &edge.confidence);
                let via = format!("{node} [{}: {}]", edge.kind, edge.name);
                let better = match next.get(neighbour) {
                    None => true,
                    Some((c, v)) => (confidence_rank(confidence), &via) < (confidence_rank(c), v),
                };
                if better {
                    next.insert(neighbour.clone(), (confidence, via));
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = Vec::with_capacity(next.len());
        for (node, (confidence, via)) in next {
            visited.insert(node.clone());
            out.push(Impact {
                path: node.clone(),
                depth,
                via,
                confidence: confidence.to_string(),
            });
            frontier.push((node, confidence));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// File index
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Side {
    Server,
    Client,
    Any,
}

fn side_of(side: &str) -> Side {
    match side.trim().to_ascii_lowercase().as_str() {
        "server" => Side::Server,
        "client" => Side::Client,
        _ => Side::Any,
    }
}

fn sides_compatible(a: Side, b: Side) -> bool {
    a == Side::Any || b == Side::Any || a == b
}

struct Node {
    segs: Vec<String>,
    lower: Vec<String>,
    module: bool,
    init: bool,
    side: Side,
}

struct Index {
    nodes: Vec<Node>,
    by_segs: HashMap<Vec<String>, Vec<usize>>,
    by_name: HashMap<String, Vec<usize>>,
    by_path: HashMap<String, usize>,
}

fn normalize(path: &str) -> String {
    let p = path.replace('\\', "/");
    let mut p = p.as_str();
    while let Some(rest) = p.strip_prefix("./") {
        p = rest;
    }
    p.trim_start_matches('/').to_string()
}

fn strip_luau_ext(name: &str) -> Option<&str> {
    name.strip_suffix(".luau")
        .or_else(|| name.strip_suffix(".lua"))
}

/// Instance path of a file plus whether it is a ModuleScript and an init file.
fn instance_of(path: &str) -> (Vec<String>, bool, bool) {
    let norm = normalize(path);
    let mut parts: Vec<String> = norm
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .map(str::to_string)
        .collect();
    let Some(file) = parts.pop() else {
        return (parts, false, false);
    };
    let stem = strip_luau_ext(&file).unwrap_or(&file).to_string();
    let mut module = true;
    let mut stem = stem.as_str();
    for script_suffix in [".server", ".client", ".plugin", ".local", ".legacy"] {
        if let Some(s) = stem.strip_suffix(script_suffix) {
            stem = s;
            module = false;
            break;
        }
    }
    let init = stem == "init";
    if !init {
        parts.push(stem.to_string());
    }
    (parts, module, init)
}

impl Index {
    fn new(files: &[Source]) -> Self {
        let mut nodes = Vec::with_capacity(files.len());
        let mut by_segs: HashMap<Vec<String>, Vec<usize>> = HashMap::new();
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_path = HashMap::new();
        for (i, file) in files.iter().enumerate() {
            let (segs, module, init) = instance_of(&file.path);
            let lower: Vec<String> = segs.iter().map(|s| s.to_lowercase()).collect();
            by_segs.entry(segs.clone()).or_default().push(i);
            if let Some(last) = lower.last() {
                by_name.entry(last.clone()).or_default().push(i);
            }
            let norm = normalize(&file.path);
            if let Some(stem) = strip_luau_ext(&norm) {
                by_path.entry(stem.to_string()).or_insert(i);
                if let Some(dir) = stem.strip_suffix("/init") {
                    by_path.entry(dir.to_string()).or_insert(i);
                }
            }
            by_path.entry(norm).or_insert(i);
            nodes.push(Node {
                segs,
                lower,
                module,
                init,
                side: side_of(&file.side),
            });
        }
        // Keep candidate lists in path order for deterministic output.
        let order = |v: &mut Vec<usize>| v.sort_by(|a, b| files[*a].path.cmp(&files[*b].path));
        by_segs.values_mut().for_each(order);
        by_name.values_mut().for_each(order);
        Index {
            nodes,
            by_segs,
            by_name,
            by_path,
        }
    }

    fn exact(&self, segs: &[String]) -> &[usize] {
        self.by_segs.get(segs).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Modules whose instance path ends with `suffix` (exact case first, then
    /// case-insensitive), optionally below `prefix`.
    fn suffix(&self, suffix: &[String], prefix: Option<&[String]>, exclude: usize) -> Vec<usize> {
        let Some(last) = suffix.last() else {
            return Vec::new();
        };
        let Some(pool) = self.by_name.get(&last.to_lowercase()) else {
            return Vec::new();
        };
        let lower: Vec<String> = suffix.iter().map(|s| s.to_lowercase()).collect();
        let fits = |n: &Node| {
            n.module
                && n.segs.len() >= suffix.len()
                && match prefix {
                    Some(p) => n.segs.len() >= p.len() + suffix.len() && n.segs.starts_with(p),
                    None => true,
                }
        };
        let exact: Vec<usize> = pool
            .iter()
            .copied()
            .filter(|&i| {
                i != exclude && fits(&self.nodes[i]) && self.nodes[i].segs.ends_with(suffix)
            })
            .collect();
        if !exact.is_empty() {
            return exact;
        }
        pool.iter()
            .copied()
            .filter(|&i| {
                i != exclude && fits(&self.nodes[i]) && self.nodes[i].lower.ends_with(&lower)
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Require expressions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    Num,
    Dot,
    Colon,
    LParen,
    RParen,
    LBrack,
    RBrack,
    Comma,
}

/// Tokenises a require argument. `None` means it uses syntax beyond a plain
/// instance path (concatenation, interpolation, operators): treat as dynamic.
fn lex(src: &str) -> Option<Vec<Tok>> {
    let chars: Vec<char> = src.chars().collect();
    let mut toks = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            c if c.is_whitespace() => i += 1,
            '.' => {
                if chars.get(i + 1) == Some(&'.') {
                    return None;
                }
                toks.push(Tok::Dot);
                i += 1;
            }
            ':' => {
                toks.push(Tok::Colon);
                i += 1;
            }
            '(' => {
                toks.push(Tok::LParen);
                i += 1;
            }
            ')' => {
                toks.push(Tok::RParen);
                i += 1;
            }
            '[' => {
                if matches!(chars.get(i + 1), Some('[') | Some('=')) {
                    return None;
                }
                toks.push(Tok::LBrack);
                i += 1;
            }
            ']' => {
                toks.push(Tok::RBrack);
                i += 1;
            }
            ',' => {
                toks.push(Tok::Comma);
                i += 1;
            }
            '"' | '\'' | '`' => {
                let quote = c;
                let mut s = String::new();
                i += 1;
                loop {
                    let ch = *chars.get(i)?;
                    i += 1;
                    if ch == quote {
                        break;
                    }
                    if ch == '\\' {
                        s.push(*chars.get(i)?);
                        i += 1;
                    } else if quote == '`' && ch == '{' {
                        return None;
                    } else {
                        s.push(ch);
                    }
                }
                toks.push(Tok::Str(s));
            }
            c if c.is_ascii_digit() => {
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                toks.push(Tok::Num);
            }
            c if c.is_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                toks.push(Tok::Ident(chars[start..i].iter().collect()));
            }
            _ => return None,
        }
    }
    Some(toks)
}

#[derive(Debug, Clone, PartialEq)]
enum Base {
    Script,
    Game,
    Service(String),
    Ident(String),
    Str(String),
    Num,
}

#[derive(Debug, Clone, PartialEq)]
enum Step {
    Child(String),
    Parent,
    Descendant(String),
    Ancestor(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Arg {
    Str(String),
    Bool(bool),
    Other,
}

/// Services that can hold scripts; used to read `ReplicatedStorage.X` style
/// globals and `game.X` as service lookups.
const CONTAINER_SERVICES: &[&str] = &[
    "Workspace",
    "ReplicatedStorage",
    "ReplicatedFirst",
    "ServerScriptService",
    "ServerStorage",
    "StarterGui",
    "StarterPack",
    "StarterPlayer",
    "Players",
    "Lighting",
    "SoundService",
    "Chat",
    "Teams",
    "TextChatService",
];

fn is_container_service(name: &str) -> bool {
    CONTAINER_SERVICES.contains(&name)
}

fn service_side(name: &str) -> Side {
    match name {
        "ServerScriptService" | "ServerStorage" => Side::Server,
        "ReplicatedFirst" | "StarterGui" | "StarterPack" | "StarterPlayer" | "Players" => {
            Side::Client
        }
        _ => Side::Any,
    }
}

fn service_hints(name: &str) -> Vec<String> {
    let word = match service_side(name) {
        Side::Server => "server",
        Side::Client => "client",
        Side::Any => "shared",
    };
    vec![name.to_lowercase(), word.to_string()]
}

fn strip_wrapper(toks: &mut Vec<Tok>) {
    if toks.first() == Some(&Tok::Ident("require".into())) && toks.get(1) == Some(&Tok::LParen) {
        toks.remove(0);
    }
    while toks.len() >= 2 && toks[0] == Tok::LParen && toks[toks.len() - 1] == Tok::RParen {
        // Only strip when the first parenthesis closes at the very end.
        let mut depth = 0usize;
        let mut closes_at_end = false;
        for (i, t) in toks.iter().enumerate() {
            match t {
                Tok::LParen => depth += 1,
                Tok::RParen => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        closes_at_end = i == toks.len() - 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        if !closes_at_end {
            break;
        }
        toks.remove(0);
        toks.pop();
    }
}

fn parse(expr: &str) -> Option<(Base, Vec<Step>)> {
    let mut toks = lex(expr)?;
    strip_wrapper(&mut toks);
    let mut it = toks.into_iter().peekable();
    let mut base = match it.next()? {
        Tok::Ident(n) if n == "script" => Base::Script,
        Tok::Ident(n) if n == "game" => Base::Game,
        Tok::Ident(n) if n == "workspace" => Base::Service("Workspace".into()),
        Tok::Ident(n) => Base::Ident(n),
        Tok::Str(s) => {
            return if it.next().is_none() {
                Some((Base::Str(s), Vec::new()))
            } else {
                None
            };
        }
        Tok::Num => {
            return if it.next().is_none() {
                Some((Base::Num, Vec::new()))
            } else {
                None
            };
        }
        _ => return None,
    };
    let mut steps = Vec::new();
    let child = |base: &mut Base, steps: &mut Vec<Step>, name: String| {
        if *base == Base::Game && steps.is_empty() {
            *base = Base::Service(name);
        } else if name == "Parent" {
            steps.push(Step::Parent);
        } else {
            steps.push(Step::Child(name));
        }
    };
    while let Some(tok) = it.next() {
        match tok {
            Tok::Dot => match it.next()? {
                Tok::Ident(name) => child(&mut base, &mut steps, name),
                _ => return None,
            },
            Tok::LBrack => {
                let Tok::Str(name) = it.next()? else {
                    return None;
                };
                if it.next()? != Tok::RBrack {
                    return None;
                }
                if base == Base::Game && steps.is_empty() {
                    base = Base::Service(name);
                } else {
                    steps.push(Step::Child(name));
                }
            }
            Tok::Colon => {
                let Tok::Ident(method) = it.next()? else {
                    return None;
                };
                if it.next()? != Tok::LParen {
                    return None;
                }
                let mut args = Vec::new();
                loop {
                    match it.next()? {
                        Tok::RParen => break,
                        Tok::Comma => {}
                        Tok::Str(s) => args.push(Arg::Str(s)),
                        Tok::Ident(b) if b == "true" => args.push(Arg::Bool(true)),
                        Tok::Ident(b) if b == "false" => args.push(Arg::Bool(false)),
                        Tok::Num => args.push(Arg::Other),
                        _ => return None,
                    }
                }
                let Some(Arg::Str(name)) = args.first().cloned() else {
                    return None;
                };
                match method.as_str() {
                    "GetService" if base == Base::Game && steps.is_empty() => {
                        base = Base::Service(name)
                    }
                    "WaitForChild" => steps.push(Step::Child(name)),
                    "FindFirstChild" => {
                        if args.get(1) == Some(&Arg::Bool(true)) {
                            steps.push(Step::Descendant(name))
                        } else {
                            steps.push(Step::Child(name))
                        }
                    }
                    "FindFirstDescendant" => steps.push(Step::Descendant(name)),
                    "FindFirstAncestor" => steps.push(Step::Ancestor(name)),
                    _ => return None,
                }
            }
            _ => return None,
        }
    }
    Some((base, steps))
}

type Target = (Option<usize>, &'static str);

/// A string require whose quotes the extractor already removed, such as
/// `./Util` or `@shared/Util`.
fn is_bare_path(expr: &str) -> bool {
    let e = expr.trim();
    (e.contains('/') || e.starts_with('@'))
        && !e.contains(['"', '\'', '`', '(', ')', '[', ']', '{', ':', '+'])
        && !e.contains(char::is_whitespace)
        && e.split('/').all(|seg| seg == ".." || !seg.contains(".."))
}

fn resolve_require(index: &Index, from: usize, req: &Require) -> Vec<Target> {
    if req.dynamic {
        return vec![(None, DYNAMIC)];
    }
    match parse(&req.expr) {
        None if is_bare_path(&req.expr) => resolve_string(index, from, req.expr.trim()),
        None => vec![(None, DYNAMIC)],
        Some((Base::Num, _)) => vec![(None, UNRESOLVED)],
        Some((Base::Str(s), _)) => resolve_string(index, from, &s),
        Some((base, steps)) => {
            let start = match base {
                Base::Script => Start::Known(index.nodes[from].segs.clone()),
                Base::Game => return vec![(None, UNRESOLVED)],
                Base::Service(name) => Start::service(&name),
                Base::Ident(name) if is_container_service(&name) => Start::service(&name),
                Base::Ident(name) => Start::Anchored {
                    lead: Some(name),
                    hints: Vec::new(),
                    side: Side::Any,
                },
                Base::Str(_) | Base::Num => unreachable!(),
            };
            walk(index, from, start, &steps, false)
        }
    }
}

enum Start {
    /// Exact position in the file tree.
    Known(Vec<String>),
    /// Somewhere unknown; `lead` is an optional first path segment (a service
    /// folder or a variable named after an instance) tried before dropping it.
    Anchored {
        lead: Option<String>,
        hints: Vec<String>,
        side: Side,
    },
}

impl Start {
    fn service(name: &str) -> Self {
        Start::Anchored {
            lead: Some(name.to_string()),
            hints: service_hints(name),
            side: service_side(name),
        }
    }
}

fn walk(
    index: &Index,
    from: usize,
    start: Start,
    steps: &[Step],
    force_ambiguous: bool,
) -> Vec<Target> {
    let (mut known, mut lead, mut hints, service) = match start {
        Start::Known(segs) => (Some(segs), None, Vec::new(), Side::Any),
        Start::Anchored { lead, hints, side } => (None, lead, hints, side),
    };
    let mut tail: Vec<String> = Vec::new();
    let mut suffix: Vec<String> = Vec::new();
    let mut prefix: Option<Vec<String>> = None;

    for step in steps {
        if let Some(k) = known.as_mut() {
            match step {
                Step::Parent => {
                    if k.pop().is_none() {
                        // Above the file tree: only names from here on are known.
                        known = None;
                    }
                    tail.clear();
                }
                Step::Child(n) => {
                    k.push(n.clone());
                    tail.push(n.clone());
                }
                Step::Ancestor(n) => {
                    let pos = k[..k.len().saturating_sub(1)].iter().rposition(|s| s == n);
                    match pos {
                        Some(p) => {
                            k.truncate(p + 1);
                            tail.clear();
                        }
                        None => {
                            known = None;
                            suffix = vec![n.clone()];
                        }
                    }
                }
                Step::Descendant(n) => {
                    prefix = Some(k.clone());
                    known = None;
                    suffix = vec![n.clone()];
                }
            }
        } else {
            match step {
                Step::Parent => {
                    if suffix.pop().is_none() {
                        lead = None;
                    }
                }
                Step::Child(n) => suffix.push(n.clone()),
                Step::Ancestor(n) | Step::Descendant(n) => {
                    if matches!(step, Step::Ancestor(_)) {
                        prefix = None;
                    }
                    hints.extend(lead.take().map(|l| l.to_lowercase()));
                    hints.extend(suffix.drain(..).map(|s| s.to_lowercase()));
                    suffix.push(n.clone());
                }
            }
        }
    }

    if let Some(k) = known {
        let hits = index.exact(&k);
        match hits {
            [one] => {
                let confidence = if force_ambiguous || !index.nodes[*one].module {
                    AMBIGUOUS
                } else {
                    RESOLVED
                };
                return vec![(Some(*one), confidence)];
            }
            [] => {}
            many => return many.iter().map(|&i| (Some(i), AMBIGUOUS)).collect(),
        }
        // The exact path does not exist: offer same-named modules elsewhere,
        // but never as a confident match.
        let mut candidates = index.suffix(&tail, None, from);
        if candidates.is_empty() && tail.len() > 1 {
            candidates = index.suffix(&tail[tail.len() - 1..], None, from);
        }
        return finish(index, from, candidates, &[], Side::Any, true);
    }

    if let Some(l) = &lead {
        let mut with_lead = vec![l.clone()];
        with_lead.extend(suffix.iter().cloned());
        if !suffix.is_empty() || !is_container_service(l) {
            let candidates = index.suffix(&with_lead, prefix.as_deref(), from);
            if !candidates.is_empty() {
                return finish(index, from, candidates, &hints, service, force_ambiguous);
            }
        }
    }
    let candidates = index.suffix(&suffix, prefix.as_deref(), from);
    finish(index, from, candidates, &hints, service, force_ambiguous)
}

fn finish(
    index: &Index,
    from: usize,
    mut candidates: Vec<usize>,
    hints: &[String],
    service: Side,
    mut force_ambiguous: bool,
) -> Vec<Target> {
    if candidates.is_empty() {
        return vec![(None, UNRESOLVED)];
    }
    let requirer = index.nodes[from].side;
    let reachable: Vec<usize> = candidates
        .iter()
        .copied()
        .filter(|&c| sides_compatible(requirer, index.nodes[c].side))
        .collect();
    if reachable.is_empty() {
        // Every candidate lives on the other side: report, but flag it.
        force_ambiguous = true;
    } else {
        candidates = reachable;
    }
    if candidates.len() > 1 && service != Side::Any {
        let narrowed: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|&c| sides_compatible(service, index.nodes[c].side))
            .collect();
        if !narrowed.is_empty() {
            candidates = narrowed;
        }
    }
    if candidates.len() > 1 && !hints.is_empty() {
        let narrowed: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|&c| index.nodes[c].lower.iter().any(|s| hints.contains(s)))
            .collect();
        if !narrowed.is_empty() {
            candidates = narrowed;
        }
    }
    match candidates.len() {
        1 => vec![(
            Some(candidates[0]),
            if force_ambiguous { AMBIGUOUS } else { INFERRED },
        )],
        n if n > MAX_CANDIDATES => vec![(None, AMBIGUOUS)],
        _ => candidates
            .into_iter()
            .map(|c| (Some(c), AMBIGUOUS))
            .collect(),
    }
}

fn path_steps(path: &str) -> Vec<Step> {
    let mut parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if let Some(last) = parts.last_mut()
        && let Some(stem) = strip_luau_ext(last)
    {
        *last = stem;
    }
    if parts.last() == Some(&"init") {
        parts.pop();
    }
    parts
        .into_iter()
        .filter_map(|p| match p {
            "." => None,
            ".." => Some(Step::Parent),
            name => Some(Step::Child(name.to_string())),
        })
        .collect()
}

/// String requires: Luau require-by-string (`./`, `../`, `@self`, `@game`,
/// aliases) and Rojo-style project paths.
fn resolve_string(index: &Index, from: usize, raw: &str) -> Vec<Target> {
    let s = raw.trim().replace('\\', "/");
    let here = index.nodes[from].segs.clone();
    if s.starts_with("./") || s.starts_with("../") || s == "." || s == ".." {
        // Luau semantics: relative to the requiring script's parent instance.
        let mut steps = vec![Step::Parent];
        steps.extend(path_steps(s.strip_prefix("./").unwrap_or(&s)));
        let primary = walk(index, from, Start::Known(here.clone()), &steps, false);
        if primary.iter().any(|(_, c)| *c == RESOLVED) || !index.nodes[from].init {
            return primary;
        }
        // init files: older tools resolve relative to the directory itself.
        let alt = walk(index, from, Start::Known(here), &steps[1..], false);
        if let [(Some(t), RESOLVED)] = alt.as_slice() {
            return vec![(Some(*t), INFERRED)];
        }
        return primary;
    }
    if let Some(rest) = s.strip_prefix("@self")
        && (rest.is_empty() || rest.starts_with('/'))
    {
        return walk(index, from, Start::Known(here), &path_steps(rest), false);
    }
    if let Some(rest) = s.strip_prefix("@game/") {
        let mut parts = rest.splitn(2, '/');
        let service = parts.next().unwrap_or_default();
        let steps = path_steps(parts.next().unwrap_or_default());
        if service.is_empty() {
            return vec![(None, UNRESOLVED)];
        }
        return walk(index, from, Start::service(service), &steps, false);
    }
    if let Some(rest) = s.strip_prefix('@') {
        // Alias from .luaurc: the mapping is unknown, so match by name only.
        let mut parts = rest.splitn(2, '/');
        let alias = parts.next().unwrap_or_default().to_lowercase();
        let steps = path_steps(parts.next().unwrap_or_default());
        if steps.is_empty() {
            return vec![(None, UNRESOLVED)];
        }
        let start = Start::Anchored {
            lead: None,
            hints: vec![alias],
            side: Side::Any,
        };
        return walk(index, from, start, &steps, false);
    }
    // Rojo-style or project path.
    let norm = normalize(&s);
    let lookup = strip_luau_ext(&norm).unwrap_or(&norm).trim_end_matches('/');
    if let Some(&hit) = index
        .by_path
        .get(lookup)
        .or_else(|| index.by_path.get(norm.as_str()))
        && hit != from
    {
        let confidence = if index.nodes[hit].module {
            RESOLVED
        } else {
            AMBIGUOUS
        };
        return vec![(Some(hit), confidence)];
    }
    let path = if !norm.contains('/') && norm.contains('.') && strip_luau_ext(&norm).is_none() {
        norm.replace('.', "/")
    } else {
        norm
    };
    let mut steps = path_steps(&path);
    if steps.is_empty() {
        return vec![(None, UNRESOLVED)];
    }
    if let Step::Child(first) = &steps[0]
        && is_container_service(first)
    {
        let service = first.clone();
        steps.remove(0);
        return walk(index, from, Start::service(&service), &steps, false);
    }
    let start = Start::Anchored {
        lead: None,
        hints: Vec::new(),
        side: Side::Any,
    };
    walk(index, from, start, &steps, false)
}

// ---------------------------------------------------------------------------
// Remotes
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
enum Channel {
    ToServerEvent,
    ToServerInvoke,
    ToClientEvent,
    ToClientInvoke,
    BindEvent,
    BindInvoke,
}

impl Channel {
    fn is_invoke(self) -> bool {
        matches!(
            self,
            Channel::ToServerInvoke | Channel::ToClientInvoke | Channel::BindInvoke
        )
    }
}

/// Channel and direction (`true` = sends) of a remote action such as
/// `FireServer` or `OnServerEvent:Connect`.
fn role(action: &str) -> Option<(Channel, bool)> {
    let head = action
        .trim()
        .split(['.', ':', '('])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    Some(match head.as_str() {
        "fireserver" => (Channel::ToServerEvent, true),
        "onserverevent" => (Channel::ToServerEvent, false),
        "invokeserver" => (Channel::ToServerInvoke, true),
        "onserverinvoke" => (Channel::ToServerInvoke, false),
        "fireclient" | "fireallclients" => (Channel::ToClientEvent, true),
        "onclientevent" => (Channel::ToClientEvent, false),
        "invokeclient" => (Channel::ToClientInvoke, true),
        "onclientinvoke" => (Channel::ToClientInvoke, false),
        "fire" => (Channel::BindEvent, true),
        "event" => (Channel::BindEvent, false),
        "invoke" => (Channel::BindInvoke, true),
        "oninvoke" => (Channel::BindInvoke, false),
        _ => return None,
    })
}

fn expected_side(channel: Channel, sends: bool) -> Side {
    match (channel, sends) {
        (Channel::ToServerEvent | Channel::ToServerInvoke, true) => Side::Client,
        (Channel::ToServerEvent | Channel::ToServerInvoke, false) => Side::Server,
        (Channel::ToClientEvent | Channel::ToClientInvoke, true) => Side::Server,
        (Channel::ToClientEvent | Channel::ToClientInvoke, false) => Side::Client,
        _ => Side::Any,
    }
}

fn tail_name(name: &str) -> &str {
    name.rsplit(['.', '/', ':']).next().unwrap_or(name)
}

struct Occ<'a> {
    file: usize,
    remote: &'a Remote,
    channel: Channel,
    sends: bool,
}

fn resolve_remotes(files: &[Source], index: &Index, edges: &mut Vec<Edge>) {
    let mut occs: Vec<Occ> = Vec::new();
    for (i, file) in files.iter().enumerate() {
        for remote in &file.facts.remotes {
            let name = remote.name.trim();
            if remote.dynamic || name.is_empty() {
                edges.push(remote_edge(files, i, None, remote, DYNAMIC));
                continue;
            }
            if let Some((channel, sends)) = role(&remote.action) {
                occs.push(Occ {
                    file: i,
                    remote,
                    channel,
                    sends,
                });
            }
        }
    }

    let mut by_name: HashMap<(Channel, bool, &str), Vec<usize>> = HashMap::new();
    let mut by_tail: HashMap<(Channel, bool, &str), Vec<usize>> = HashMap::new();
    for (o, occ) in occs.iter().enumerate() {
        let name = occ.remote.name.trim();
        by_name
            .entry((occ.channel, occ.sends, name))
            .or_default()
            .push(o);
        by_tail
            .entry((occ.channel, occ.sends, tail_name(name)))
            .or_default()
            .push(o);
    }

    let side_ok = |occ: &Occ| {
        sides_compatible(
            index.nodes[occ.file].side,
            expected_side(occ.channel, occ.sends),
        )
    };

    for occ in &occs {
        let name = occ.remote.name.trim();
        let mut partners: Vec<usize> = by_name
            .get(&(occ.channel, !occ.sends, name))
            .cloned()
            .unwrap_or_default();
        let fallback = partners.is_empty();
        if fallback {
            partners = by_tail
                .get(&(occ.channel, !occ.sends, tail_name(name)))
                .cloned()
                .unwrap_or_default();
        }
        if partners.is_empty() {
            edges.push(remote_edge(files, occ.file, None, occ.remote, UNRESOLVED));
            continue;
        }
        if !occ.sends {
            // Receivers get their edges from the senders.
            continue;
        }
        let receiver_files: BTreeSet<usize> = partners.iter().map(|&p| occs[p].file).collect();
        let many_handlers = occ.channel.is_invoke() && receiver_files.len() > 1;
        let mut best: BTreeMap<usize, &'static str> = BTreeMap::new();
        for &p in &partners {
            let other = &occs[p];
            if other.file == occ.file {
                continue;
            }
            let class_clash = !occ.remote.class.trim().is_empty()
                && !other.remote.class.trim().is_empty()
                && !occ
                    .remote
                    .class
                    .trim()
                    .eq_ignore_ascii_case(other.remote.class.trim());
            let bind_cross = matches!(occ.channel, Channel::BindEvent | Channel::BindInvoke)
                && !sides_compatible(index.nodes[occ.file].side, index.nodes[other.file].side);
            let doubtful = fallback
                || many_handlers
                || class_clash
                || bind_cross
                || !side_ok(occ)
                || !side_ok(other);
            let confidence = if doubtful { AMBIGUOUS } else { INFERRED };
            let entry = best.entry(other.file).or_insert(confidence);
            if confidence_rank(confidence) < confidence_rank(entry) {
                *entry = confidence;
            }
        }
        for (target, confidence) in best {
            edges.push(remote_edge(
                files,
                occ.file,
                Some(target),
                occ.remote,
                confidence,
            ));
        }
    }
}

fn remote_edge(
    files: &[Source],
    from: usize,
    to: Option<usize>,
    remote: &Remote,
    confidence: &str,
) -> Edge {
    Edge {
        from: files[from].path.clone(),
        to: to.map(|t| files[t].path.clone()),
        kind: KIND_REMOTE.to_string(),
        name: remote.name.trim().to_string(),
        line: remote.line,
        confidence: confidence.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::super::index::Source;
    use super::super::luau::{Facts, Remote, Require};
    use super::*;

    fn src(path: &str, side: &str, requires: &[&str]) -> Source {
        Source {
            path: path.to_string(),
            hash: String::new(),
            side: side.to_string(),
            facts: Facts {
                symbols: Vec::new(),
                requires: requires
                    .iter()
                    .enumerate()
                    .map(|(i, e)| Require {
                        expr: e.to_string(),
                        line: i + 1,
                        dynamic: false,
                    })
                    .collect(),
                remotes: Vec::new(),
                diagnostics: Vec::new(),
            },
        }
    }

    fn with_remotes(mut s: Source, remotes: &[(&str, &str, &str, bool)]) -> Source {
        s.facts.remotes = remotes
            .iter()
            .enumerate()
            .map(|(i, (name, class, action, dynamic))| Remote {
                name: name.to_string(),
                class: class.to_string(),
                action: action.to_string(),
                line: 10 + i,
                dynamic: *dynamic,
            })
            .collect();
        s
    }

    fn targets<'a>(edges: &'a [Edge], from: &str, name: &str) -> Vec<(Option<&'a str>, &'a str)> {
        edges
            .iter()
            .filter(|e| e.from == from && e.name == name)
            .map(|e| (e.to.as_deref(), e.confidence.as_str()))
            .collect()
    }

    #[test]
    fn script_parent_and_wait_for_child_resolve_exactly() {
        let files = vec![
            src(
                "src/shared/Combat/init.luau",
                "shared",
                &[
                    "script.Damage",
                    "script:WaitForChild(\"Util\")",
                    "require(script.Parent.Config)",
                ],
            ),
            src(
                "src/shared/Combat/Damage.luau",
                "shared",
                &["script.Parent.Parent:FindFirstChild('Config')"],
            ),
            src("src/shared/Combat/Util.lua", "shared", &[]),
            src("src/shared/Config.luau", "shared", &[]),
        ];
        let edges = resolve(&files);
        let init = "src/shared/Combat/init.luau";
        assert_eq!(
            targets(&edges, init, "script.Damage"),
            vec![(Some("src/shared/Combat/Damage.luau"), RESOLVED)]
        );
        assert_eq!(
            targets(&edges, init, "script:WaitForChild(\"Util\")"),
            vec![(Some("src/shared/Combat/Util.lua"), RESOLVED)]
        );
        assert_eq!(
            targets(&edges, init, "require(script.Parent.Config)"),
            vec![(Some("src/shared/Config.luau"), RESOLVED)]
        );
        assert_eq!(
            targets(
                &edges,
                "src/shared/Combat/Damage.luau",
                "script.Parent.Parent:FindFirstChild('Config')"
            ),
            vec![(Some("src/shared/Config.luau"), RESOLVED)]
        );
    }

    #[test]
    fn services_are_inferred_and_ambiguity_is_honest() {
        let files = vec![
            src(
                "src/server/Main.server.luau",
                "server",
                &[
                    "game:GetService(\"ReplicatedStorage\").Shared.Config",
                    "ReplicatedStorage:WaitForChild(\"Shared\"):WaitForChild(\"Util\")",
                    "game.ServerScriptService.Server.Data",
                    "Helpers.Missing",
                ],
            ),
            src("src/server/Data.luau", "server", &[]),
            src("src/shared/Config.luau", "shared", &[]),
            src("src/shared/Util.luau", "shared", &[]),
            src("src/client/Util.luau", "client", &[]),
            src("Packages/a/Util.luau", "shared", &[]),
        ];
        let edges = resolve(&files);
        let main = "src/server/Main.server.luau";
        assert_eq!(
            targets(
                &edges,
                main,
                "game:GetService(\"ReplicatedStorage\").Shared.Config"
            ),
            vec![(Some("src/shared/Config.luau"), INFERRED)]
        );
        // Shared/Util matches case-insensitively only src/shared/Util.
        assert_eq!(
            targets(
                &edges,
                main,
                "ReplicatedStorage:WaitForChild(\"Shared\"):WaitForChild(\"Util\")"
            ),
            vec![(Some("src/shared/Util.luau"), INFERRED)]
        );
        assert_eq!(
            targets(&edges, main, "game.ServerScriptService.Server.Data"),
            vec![(Some("src/server/Data.luau"), INFERRED)]
        );
        assert_eq!(
            targets(&edges, main, "Helpers.Missing"),
            vec![(None, UNRESOLVED)]
        );
    }

    #[test]
    fn quoted_strings_init_semantics_and_game_alias() {
        let files = vec![
            src(
                "src/shared/Pkg/init.luau",
                "shared",
                &[
                    "require(\"./Sibling\")",
                    "'./Inner'",
                    "\"@game/ReplicatedStorage/Shared/Sibling\"",
                ],
            ),
            src("src/shared/Pkg/Inner.luau", "shared", &[]),
            src("src/shared/Sibling.luau", "shared", &[]),
        ];
        let edges = resolve(&files);
        let init = "src/shared/Pkg/init.luau";
        // Luau: `./` from init is relative to the folder's parent.
        assert_eq!(
            targets(&edges, init, "require(\"./Sibling\")"),
            vec![(Some("src/shared/Sibling.luau"), RESOLVED)]
        );
        // Older directory-relative reading only as inference.
        assert_eq!(
            targets(&edges, init, "'./Inner'"),
            vec![(Some("src/shared/Pkg/Inner.luau"), INFERRED)]
        );
        assert_eq!(
            targets(&edges, init, "\"@game/ReplicatedStorage/Shared/Sibling\""),
            vec![(Some("src/shared/Sibling.luau"), INFERRED)]
        );
    }

    #[test]
    fn several_candidates_are_ambiguous_and_side_filtered() {
        let files = vec![
            src(
                "src/client/Ui.client.luau",
                "client",
                &["Modules.Util", "@shared/Util"],
            ),
            src("src/a/Modules/Util.luau", "shared", &[]),
            src("src/b/Modules/Util.luau", "client", &[]),
            src("src/c/Modules/Util.luau", "server", &[]),
            src("src/shared/Util.luau", "shared", &[]),
        ];
        let edges = resolve(&files);
        let ui = "src/client/Ui.client.luau";
        assert_eq!(
            targets(&edges, ui, "Modules.Util"),
            vec![
                (Some("src/a/Modules/Util.luau"), AMBIGUOUS),
                (Some("src/b/Modules/Util.luau"), AMBIGUOUS)
            ]
        );
        // Alias hint narrows to the folder named like the alias.
        assert_eq!(
            targets(&edges, ui, "@shared/Util"),
            vec![(Some("src/shared/Util.luau"), INFERRED)]
        );
    }

    #[test]
    fn strings_dynamic_and_missing_paths() {
        let mut dynamic = src(
            "src/shared/Loader.luau",
            "shared",
            &[
                "script.Parent[name]",
                "\"./Lib/\" .. x",
                "1234567",
                "./Lib",
                "../shared/Gone",
                "src/shared/Lib.luau",
                "@self/Child",
                "script.Parent.Nope.Lib",
            ],
        );
        dynamic.facts.requires.push(Require {
            expr: "mods[k]".into(),
            line: 99,
            dynamic: true,
        });
        let files = vec![
            dynamic,
            src("src/shared/Lib.luau", "shared", &[]),
            src("src/shared/Loader/Child.luau", "shared", &[]),
            src("src/other/Gone.luau", "shared", &[]),
        ];
        let edges = resolve(&files);
        let l = "src/shared/Loader.luau";
        assert_eq!(
            targets(&edges, l, "script.Parent[name]"),
            vec![(None, DYNAMIC)]
        );
        assert_eq!(targets(&edges, l, "\"./Lib/\" .. x"), vec![(None, DYNAMIC)]);
        assert_eq!(targets(&edges, l, "mods[k]"), vec![(None, DYNAMIC)]);
        assert_eq!(targets(&edges, l, "1234567"), vec![(None, UNRESOLVED)]);
        assert_eq!(
            targets(&edges, l, "./Lib"),
            vec![(Some("src/shared/Lib.luau"), RESOLVED)]
        );
        assert_eq!(
            targets(&edges, l, "src/shared/Lib.luau"),
            vec![(Some("src/shared/Lib.luau"), RESOLVED)]
        );
        assert_eq!(
            targets(&edges, l, "@self/Child"),
            vec![(Some("src/shared/Loader/Child.luau"), RESOLVED)]
        );
        // The relative path does not exist; a same-named file elsewhere is only a guess.
        assert_eq!(
            targets(&edges, l, "../shared/Gone"),
            vec![(Some("src/other/Gone.luau"), AMBIGUOUS)]
        );
        assert_eq!(
            targets(&edges, l, "script.Parent.Nope.Lib"),
            vec![(Some("src/shared/Lib.luau"), AMBIGUOUS)]
        );
    }

    #[test]
    fn requiring_a_script_is_flagged() {
        let files = vec![
            src("src/server/A.luau", "server", &["script.Parent.Boot"]),
            src("src/server/Boot.server.luau", "server", &[]),
        ];
        let edges = resolve(&files);
        assert_eq!(
            targets(&edges, "src/server/A.luau", "script.Parent.Boot"),
            vec![(Some("src/server/Boot.server.luau"), AMBIGUOUS)]
        );
    }

    #[test]
    fn remotes_connect_sender_to_receiver() {
        let files = vec![
            with_remotes(
                src("src/client/Input.client.luau", "client", &[]),
                &[
                    ("Attack", "RemoteEvent", "FireServer", false),
                    ("Lonely", "RemoteEvent", "FireServer", false),
                    ("x", "", "FireServer", true),
                ],
            ),
            with_remotes(
                src("src/server/Combat.server.luau", "server", &[]),
                &[
                    ("Attack", "RemoteEvent", "OnServerEvent", false),
                    ("Ping", "RemoteFunction", "OnServerInvoke", false),
                ],
            ),
            with_remotes(
                src("src/server/Log.server.luau", "server", &[]),
                &[
                    (
                        "Remotes.Attack",
                        "RemoteEvent",
                        "OnServerEvent:Connect",
                        false,
                    ),
                    ("Ping", "RemoteFunction", "OnServerInvoke", false),
                ],
            ),
            with_remotes(
                src("src/server/Bad.server.luau", "server", &[]),
                &[("Ping", "RemoteFunction", "InvokeServer", false)],
            ),
        ];
        let edges = resolve(&files);
        assert_eq!(
            targets(&edges, "src/client/Input.client.luau", "Attack"),
            vec![(Some("src/server/Combat.server.luau"), INFERRED)]
        );
        assert_eq!(
            targets(&edges, "src/client/Input.client.luau", "Lonely"),
            vec![(None, UNRESOLVED)]
        );
        assert_eq!(
            targets(&edges, "src/client/Input.client.luau", "x"),
            vec![(None, DYNAMIC)]
        );
        // Channel names are kept; the tail match is only ambiguous.
        assert_eq!(
            targets(&edges, "src/server/Log.server.luau", "Remotes.Attack"),
            vec![]
        );
        // InvokeServer from a server file, with two handlers: ambiguous.
        assert_eq!(
            targets(&edges, "src/server/Bad.server.luau", "Ping"),
            vec![
                (Some("src/server/Combat.server.luau"), AMBIGUOUS),
                (Some("src/server/Log.server.luau"), AMBIGUOUS)
            ]
        );
    }

    #[test]
    fn remote_tail_fallback_is_ambiguous() {
        let files = vec![
            with_remotes(
                src("c.client.luau", "client", &[]),
                &[("Net.Hit", "RemoteEvent", "FireServer", false)],
            ),
            with_remotes(
                src("s.server.luau", "server", &[]),
                &[("Hit", "RemoteEvent", "OnServerEvent", false)],
            ),
        ];
        let edges = resolve(&files);
        assert_eq!(
            targets(&edges, "c.client.luau", "Net.Hit"),
            vec![(Some("s.server.luau"), AMBIGUOUS)]
        );
    }

    #[test]
    fn impact_walks_reverse_with_cycles_and_remotes() {
        let e = |from: &str, to: &str, kind: &str, conf: &str| Edge {
            from: from.into(),
            to: Some(to.into()),
            kind: kind.into(),
            name: "n".into(),
            line: 1,
            confidence: conf.into(),
        };
        let edges = vec![
            e("b", "a", KIND_REQUIRE, RESOLVED),
            e("c", "b", KIND_REQUIRE, AMBIGUOUS),
            e("a", "c", KIND_REQUIRE, RESOLVED), // cycle
            e("d", "c", KIND_REQUIRE, RESOLVED),
            e("a", "srv", KIND_REMOTE, INFERRED), // a sends, srv receives
            e("x", "a", KIND_REQUIRE, INFERRED),
            e("b", "y", KIND_REQUIRE, RESOLVED), // dependency, not dependant
            Edge {
                to: None,
                ..e("z", "a", KIND_REQUIRE, UNRESOLVED)
            },
        ];
        let got = impact(&edges, "a", 10);
        let view: Vec<(&str, usize, &str)> = got
            .iter()
            .map(|i| (i.path.as_str(), i.depth, i.confidence.as_str()))
            .collect();
        assert_eq!(
            view,
            vec![
                ("b", 1, RESOLVED),
                ("srv", 1, INFERRED),
                ("x", 1, INFERRED),
                ("c", 2, AMBIGUOUS),
                ("d", 3, AMBIGUOUS)
            ]
        );
        assert_eq!(got[3].via, "b [require: n]");
        // The receiver side sees the sender too.
        let back = impact(&edges, "srv", 1);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].path, "a");
        assert!(impact(&edges, "a", 0).is_empty());
        assert_eq!(impact(&edges, "a", 1).len(), 3);
        assert_eq!(impact(&edges, "a", 10), got);
    }

    #[test]
    fn output_is_sorted_and_deterministic() {
        let make = || {
            vec![
                src("z.luau", "shared", &["script.Parent.a", "script.Parent.a"]),
                src("a.luau", "shared", &["script.Parent.z"]),
            ]
        };
        let one = resolve(&make());
        let mut reversed = make();
        reversed.reverse();
        assert_eq!(one, resolve(&reversed));
        assert_eq!(one.iter().filter(|e| e.from == "z.luau").count(), 2); // two lines
        let json = serde_json::to_string(&one).unwrap_or_default();
        let back: Vec<Edge> = serde_json::from_str(&json).unwrap_or_default();
        assert_eq!(back, one);
    }

    #[test]
    fn large_projects_stay_fast() {
        let mut files = Vec::new();
        for i in 0..5000 {
            let reqs = [
                format!("script.Parent.M{}", (i + 1) % 5000),
                "game:GetService('ReplicatedStorage').Lib".to_string(),
            ];
            let refs: Vec<&str> = reqs.iter().map(String::as_str).collect();
            files.push(src(&format!("src/shared/M{i}.luau"), "shared", &refs));
        }
        files.push(src("src/shared/Lib.luau", "shared", &[]));
        let started = std::time::Instant::now();
        let edges = resolve(&files);
        let hits = impact(&edges, "src/shared/M0.luau", usize::MAX);
        assert_eq!(edges.len(), 10000);
        assert_eq!(hits.len(), 4999);
        assert!(started.elapsed().as_secs() < 20);
    }
}
