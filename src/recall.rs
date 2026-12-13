use crate::{
    Args,
    store::{Entry, Store},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

fn score(e: &Entry, terms: &[&str]) -> usize {
    if terms.is_empty() {
        return 0;
    }
    let title = e.title.to_lowercase();
    let text = e.text.to_lowercase();
    let path = e.path.as_deref().unwrap_or("").to_lowercase();
    let mut points = 0;
    for t in terms {
        let weight = if e.tags.iter().any(|tag| tag == t) {
            10
        } else if title.contains(t) {
            8
        } else if path.contains(t) || e.tags.iter().any(|tag| tag.contains(t)) {
            6
        } else if text.contains(t) || e.kind == *t {
            3
        } else {
            0
        };
        if weight > 0 {
            points += 100 + weight;
        }
    }
    points
}

pub fn recall(store: &Store, command: &str, args: &Args) -> Result<Value> {
    let context = command == "context";
    let limit = args.limit.unwrap_or(if context { 8 } else { 15 });
    ensure!((1..=50).contains(&limit), "Use a limit between 1 and 50");
    let query = args.query.as_deref().unwrap_or("").to_lowercase();
    ensure!(query.len() <= 1024, "Query too long");
    let mut terms: Vec<_> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    terms.sort_unstable();
    terms.dedup();
    ensure!(
        command != "search" || !terms.is_empty(),
        "Supply a search term"
    );
    let (mut entries, warnings) = store.all(args.scope.as_deref())?;
    entries.retain(|e| args.kind.as_ref().is_none_or(|k| k == &e.kind));
    // The store returns newest first. A global handoff must not hide this game's.
    let handoff = entries
        .iter()
        .find(|e| e.kind == "handoff" && e.scope != "global");
    let mut seen = std::collections::HashSet::new();
    let mut ranked = Vec::new();
    for e in &entries {
        let relevance = score(e, &terms);
        if command == "search" && relevance == 0 {
            continue;
        }
        let mut priority = 0;
        if context {
            let first = seen.insert((e.scope == "global", e.kind.as_str()));
            priority = match (e.kind.as_str(), first) {
                ("handoff", true) if e.scope != "global" => 12,
                ("task", true) => 10,
                ("rule", true) => 8,
                ("handoff", false) if relevance == 0 => continue,
                (_, true) => 1,
                _ => 0,
            };
        }
        ranked.push(((relevance, priority), e));
    }
    ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    if context && !ranked.is_empty() {
        // Keep the best hit first, then make room for the current handoff and
        // the best reusable and project-specific notes. Search stays purely ranked.
        let ((best_score, _), best) = ranked[0];
        let mut candidates = ranked
            .iter()
            .filter(|((points, _), _)| best_score == 0 || *points > 0)
            .map(|(_, e)| *e);
        let lesson = candidates.clone().find(|e| {
            e.scope == "global" && matches!(e.kind.as_str(), "knowledge" | "rule" | "fix")
        });
        let project = candidates.find(|e| e.scope == "project" && e.kind != "handoff");
        let pinned = [Some(best), handoff, lesson, project].map(|entry| entry.map(|e| &e.id));
        ranked.sort_by_key(|(_, e)| {
            pinned
                .iter()
                .position(|id| *id == Some(&e.id))
                .unwrap_or(pinned.len())
        });
    }
    let results: Vec<_> = ranked
        .iter()
        .skip(args.offset.unwrap_or_default())
        .take(limit)
        .map(|(_, e)| e.view(&store.root, if context { 400 } else { 600 }))
        .collect();
    Ok(json!({"results":results,"total":ranked.len(),"warnings":warnings}))
}
