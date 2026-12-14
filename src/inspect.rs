//! Machine-readable memory inspection: the dashboard's filters and link
//! neighbourhood without the browser. Output carries compact metadata only;
//! memory bodies stay behind `get`.

use crate::{
    Args,
    store::{Entry, KINDS, Store},
};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const STATUSES: [&str; 4] = ["changed", "unchanged", "unavailable", "unlinked"];
const VOTES: [&str; 4] = ["helpful", "unhelpful", "unrated", "mixed"];
const DEFAULT_LIMIT: usize = 5;
const DEFAULT_EDGES: usize = 8;
const MAX_LIMIT: usize = 50;
const MAX_QUERY: usize = 500;
const MAX_TOKENS: usize = 32;
const MAX_WARNINGS: usize = 20;
const MAX_WARNING_CHARS: usize = 240;

/// Votes partition memories into exactly one class each.
fn vote_class(e: &Entry) -> &'static str {
    match (e.helpful > 0, e.unhelpful > 0) {
        (false, false) => "unrated",
        (true, false) => "helpful",
        (false, true) => "unhelpful",
        (true, true) => "mixed",
    }
}

fn limit(args: &Args, default: usize) -> Result<usize> {
    let limit = args.limit.unwrap_or(default);
    ensure!((1..=MAX_LIMIT).contains(&limit), "Use limit 1..{MAX_LIMIT}");
    Ok(limit)
}

fn choice<'a>(value: Option<&'a str>, allowed: &[&str], name: &str) -> Result<Option<&'a str>> {
    if let Some(v) = value {
        ensure!(allowed.contains(&v), "Choose {name} {}", allowed.join(", "));
    }
    Ok(value)
}

/// Lowercased search tokens. `#tag` matches a tag exactly, every other token
/// is a substring of title, body, id, kind, scope, path or tags (as in the
/// dashboard). All tokens must match.
fn tokens(query: Option<&str>) -> Result<Vec<String>> {
    let Some(q) = query else { return Ok(vec![]) };
    ensure!(
        q.chars().count() <= MAX_QUERY,
        "Query must contain at most {MAX_QUERY} characters"
    );
    ensure!(
        !q.chars().any(|c| c.is_control() && !c.is_whitespace()),
        "Invalid control character in query"
    );
    let tokens: Vec<String> = q.split_whitespace().map(str::to_lowercase).collect();
    ensure!(
        tokens.len() <= MAX_TOKENS,
        "Use at most {MAX_TOKENS} query terms"
    );
    Ok(tokens)
}

fn matches_query(e: &Entry, tokens: &[String]) -> bool {
    if tokens.is_empty() {
        return true;
    }
    let mut hay = vec![
        e.title.as_str(),
        e.text.as_str(),
        e.id.as_str(),
        e.kind.as_str(),
        e.scope.as_str(),
        e.path.as_deref().unwrap_or(""),
    ];
    hay.extend(e.tags.iter().map(String::as_str));
    let hay = hay.join("\n").to_lowercase();
    tokens.iter().all(|t| match t.strip_prefix('#') {
        Some(tag) => e.tags.iter().any(|have| have == tag),
        None => hay.contains(t.as_str()),
    })
}

/// Shortest useful reference to a neighbour.
fn reference(store: &Store, e: &Entry) -> Value {
    json!({
        "id": e.id,
        "kind": e.kind,
        "title": e.title,
        "revision": e.updated,
        "source_status": e.status(&store.root),
    })
}

/// Compact metadata: never the body.
fn summary(
    store: &Store,
    e: &Entry,
    status: Option<&'static str>,
    incoming: usize,
    missing: usize,
) -> Value {
    json!({
        "id": e.id,
        "scope": e.scope,
        "kind": e.kind,
        "title": e.title,
        "tags": e.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>(),
        "path": e.path,
        "source_status": status.unwrap_or_else(|| e.status(&store.root)),
        "revision": e.updated,
        "helpful": e.helpful,
        "unhelpful": e.unhelpful,
        "vote": vote_class(e),
        "links_out": e.links.len(),
        "links_in": incoming,
        "links_missing": missing,
    })
}

fn bounded(warnings: Vec<String>) -> (Vec<String>, usize) {
    let total = warnings.len();
    let shown = warnings
        .into_iter()
        .take(MAX_WARNINGS)
        .map(|w| {
            if w.chars().count() > MAX_WARNING_CHARS {
                format!("{}…", w.chars().take(MAX_WARNING_CHARS).collect::<String>())
            } else {
                w
            }
        })
        .collect();
    (shown, total)
}

fn next_offset(offset: usize, returned: usize, total: usize) -> Option<usize> {
    let next = offset.saturating_add(returned);
    (returned > 0 && next < total).then_some(next)
}

pub fn inspect(store: &Store, args: &Args) -> Result<Value> {
    let status = choice(args.status.as_deref(), &STATUSES, "status")?;
    let vote = choice(args.vote.as_deref(), &VOTES, "vote")?;
    let kind = choice(args.kind.as_deref(), &KINDS, "kind")?;
    let tokens = tokens(args.query.as_deref())?;
    match args.id.as_deref() {
        Some(id) => {
            if args.query.is_some() || kind.is_some() || status.is_some() || vote.is_some() {
                bail!("--id cannot be combined with --query, --kind, --status or --vote");
            }
            neighbourhood(store, id, args)
        }
        None => list(store, args, &tokens, kind, status, vote),
    }
}

fn neighbourhood(store: &Store, id: &str, args: &Args) -> Result<Value> {
    // Reading validates the id and refuses project or private memories in an
    // uninitialized folder before any scan happens.
    let focus = store.read(id)?;
    ensure!(
        args.scope.as_deref().is_none_or(|s| s == focus.scope),
        "Memory {id} is not in scope {}",
        args.scope.as_deref().unwrap_or_default()
    );
    let limit = limit(args, DEFAULT_EDGES)?;
    let offset = args.offset.unwrap_or_default();
    // Links never cross scopes, so the focus scope holds every neighbour.
    let (entries, warnings) = store.all(Some(&focus.scope))?;
    let by_id: HashMap<&str, &Entry> = entries.iter().map(|e| (e.id.as_str(), e)).collect();

    let mut outgoing = vec![];
    let mut missing = vec![];
    for target in &focus.links {
        match by_id.get(target.as_str()) {
            Some(e) => outgoing.push(reference(store, e)),
            None => missing.push(target.clone()),
        }
    }
    // Newest first, as `all` returns them.
    let linkers: Vec<&Entry> = entries
        .iter()
        .filter(|e| e.id != focus.id && e.links.iter().any(|t| t == &focus.id))
        .collect();
    let incoming_total = linkers.len();
    let incoming: Vec<Value> = linkers
        .iter()
        .skip(offset)
        .take(limit)
        .map(|e| reference(store, e))
        .collect();

    // Dangling links of other memories are not about this neighbourhood; the
    // focus's own appear in `missing`.
    let (warnings, warnings_total) = bounded(
        warnings
            .into_iter()
            .filter(|w| !w.starts_with("Dangling link from "))
            .collect(),
    );
    let incoming_shown = incoming.len();
    Ok(json!({
        "mode": "neighbourhood",
        "ready": store.ready(),
        "scope": focus.scope,
        "focus": summary(store, &focus, None, incoming_total, missing.len()),
        "outgoing": outgoing,
        "missing": missing,
        "incoming": incoming,
        "incoming_total": incoming_total,
        "offset": offset,
        "limit": limit,
        "next_offset": next_offset(offset, incoming_shown, incoming_total),
        "warnings": warnings,
        "warnings_total": warnings_total,
    }))
}

fn list(
    store: &Store,
    args: &Args,
    tokens: &[String],
    kind: Option<&str>,
    status: Option<&str>,
    vote: Option<&str>,
) -> Result<Value> {
    let limit = limit(args, DEFAULT_LIMIT)?;
    let offset = args.offset.unwrap_or_default();
    let (entries, warnings) = store.all(args.scope.as_deref())?;

    let present: HashSet<&str> = entries.iter().map(|e| e.id.as_str()).collect();
    let mut incoming: HashMap<&str, usize> = HashMap::new();
    for e in &entries {
        for target in &e.links {
            *incoming.entry(target.as_str()).or_default() += 1;
        }
    }

    // Cheap filters first; source status hashes linked files.
    let mut hits: Vec<(&Entry, Option<&'static str>)> = vec![];
    for e in &entries {
        if kind.is_some_and(|k| k != e.kind)
            || vote.is_some_and(|v| v != vote_class(e))
            || !matches_query(e, tokens)
        {
            continue;
        }
        let known = match status {
            Some(wanted) => {
                let actual = e.status(&store.root);
                if actual != wanted {
                    continue;
                }
                Some(actual)
            }
            None => None,
        };
        hits.push((e, known));
    }
    let total = hits.len();
    let page: Vec<Value> = hits
        .iter()
        .skip(offset)
        .take(limit)
        .map(|(e, known)| {
            let missing = e
                .links
                .iter()
                .filter(|t| !present.contains(t.as_str()))
                .count();
            summary(
                store,
                e,
                *known,
                incoming.get(e.id.as_str()).copied().unwrap_or_default(),
                missing,
            )
        })
        .collect();
    let (warnings, warnings_total) = bounded(warnings);
    let returned = page.len();
    Ok(json!({
        "mode": "list",
        "ready": store.ready(),
        "scope": args.scope,
        "filters": {
            "query": args.query,
            "kind": kind,
            "status": status,
            "vote": vote,
        },
        "total": total,
        "offset": offset,
        "limit": limit,
        "returned": returned,
        "next_offset": next_offset(offset, returned, total),
        "entries": page,
        "warnings": warnings,
        "warnings_total": warnings_total,
    }))
}
