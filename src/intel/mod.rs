//! Rebuildable project facts, isolated from the durable memory store.
pub mod architecture;
pub mod audit;
pub mod brief;
pub mod graph;
pub mod index;
pub mod luau;
pub mod mapping;
pub mod observations;

use crate::{
    Args,
    store::{Entry, Store},
};
use anyhow::{Context, Result, ensure};
use index::{Index, Source};
use serde_json::{Value, json};

pub fn scan(store: &Store, rebuild: bool) -> Result<Index> {
    // Regression plans, accepted baselines and runtime observations use
    // source digests as evidence. Verify the bytes even on a warm cache.
    let check = if rebuild {
        index::Check::Rebuild
    } else {
        index::Check::Verify
    };
    index::build_with(&store.root, &store.auxiliary("index")?, check)
}

fn excerpt(store: &Store, path: &str, line: usize, limit: usize) -> Result<Value> {
    ensure!(
        line > 0 && (1..=100).contains(&limit),
        "Use line >= 1 and limit 1..100"
    );
    ensure!(
        store.ready(),
        "Run braindead init before requesting project source"
    );
    let text = index::verified_source(&store.root, path)?;
    let mut lines = text.lines().skip(line - 1).peekable();
    ensure!(lines.peek().is_some(), "Line outside this file");
    let mut excerpt = String::new();
    let mut end = line - 1;
    for row in lines.by_ref().take(limit) {
        if excerpt.len() + row.len() + 1 > 16384 && end >= line {
            break;
        }
        ensure!(
            row.len() <= 16384,
            "Source line exceeds the 16 KiB excerpt limit"
        );
        if end >= line {
            excerpt.push('\n');
        }
        excerpt.push_str(row);
        end += 1;
    }
    Ok(json!({"path":path,"line":line,"end_line":end,"text":excerpt}))
}

fn terms(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(str::to_lowercase)
        .take(32)
        .collect()
}

fn relevance(query: &[String], name: &str) -> usize {
    let key = name.to_lowercase();
    query
        .iter()
        .map(|t| {
            if &key == t {
                5
            } else if key.contains(t) {
                1
            } else {
                0
            }
        })
        .sum()
}

pub fn rank<'a>(files: &'a [Source], query: &str, path: Option<&str>) -> Vec<&'a Source> {
    let words = terms(query);
    let mut hits = Vec::new();
    for f in files.iter().filter(|f| path.is_none_or(|p| p == f.path)) {
        let score = if words.is_empty() {
            1
        } else {
            let facts = &f.facts;
            let markers = facts
                .symbols
                .iter()
                .map(|s| s.name.as_str())
                .chain(
                    facts
                        .remotes
                        .iter()
                        .flat_map(|r| [r.name.as_str(), r.action.as_str()]),
                )
                .map(|s| relevance(&words, s))
                .max()
                .unwrap_or(0);
            let imports = facts
                .requires
                .iter()
                .map(|r| relevance(&words, &r.expr))
                .max()
                .unwrap_or(0);
            markers * 4 + relevance(&words, &f.path) * 3 + imports
        };
        if score > 0 {
            hits.push((std::cmp::Reverse(score), f));
        }
    }
    hits.sort_by_key(|r| r.0);
    hits.into_iter().map(|r| r.1).collect()
}

pub fn node(store: &Store, file: &Source, memories: &[Entry], query: &str, cap: usize) -> Value {
    let f = &file.facts;
    let words = terms(query);
    let mut syms: Vec<_> = f.symbols.iter().collect();
    let mut remotes: Vec<_> = f.remotes.iter().collect();
    let mut imports: Vec<_> = f.requires.iter().collect();
    if !words.is_empty() {
        syms.sort_by_key(|s| std::cmp::Reverse(relevance(&words, &s.name)));
        remotes.sort_by_key(|s| {
            std::cmp::Reverse(relevance(&words, &s.name) + relevance(&words, &s.action))
        });
        imports.sort_by_key(|s| std::cmp::Reverse(relevance(&words, &s.expr)));
    }
    let mut linked = memories
        .iter()
        .filter(|e| e.path.as_ref() == Some(&file.path));
    let notes: Vec<_> = linked
        .by_ref()
        .take(cap)
        .map(|e| json!({"id":e.id,"scope":e.scope,"title":e.title,"source_status":e.status(&store.root)}))
        .collect();
    let more =
        syms.len() > cap || remotes.len() > cap || imports.len() > cap || linked.next().is_some();
    syms.truncate(cap);
    remotes.truncate(cap);
    imports.truncate(cap);
    let mut result = json!({"path":file.path,"side":file.side,"symbols":syms,"remotes":remotes,
        "requires":imports,"diagnostics":f.diagnostics,"memories":notes});
    if more {
        result["truncated"] = json!(true);
    }
    result
}

/// Keep entire serialized pages inside the same byte ceiling as brief.
/// The full response remains unchanged unless the caller asked for a budget.
pub(crate) fn fit_page(
    mut page: Value,
    section: &str,
    budget: usize,
    offset: usize,
) -> Result<Value> {
    ensure!(
        (128..=16_000).contains(&budget),
        "Use a budget between 128 and 16000"
    );
    let max = budget * 3;
    let items = std::mem::replace(&mut page[section], json!([]));
    let rows = items.as_array().expect("paged section");
    page["budget"] = json!(budget);
    page["estimated_tokens"] = json!(budget);
    page["partial"] = json!(false);
    page["next_offset"] = json!(offset.saturating_add(rows.len()));
    let mut partial = false;
    if serde_json::to_vec(&page)?.len() + 100 > max {
        let warnings = page["warnings"].as_array().map_or(0, Vec::len);
        if warnings > 0 {
            page["warning_count"] =
                json!(warnings.max(page["warning_count"].as_u64().unwrap_or(0) as usize));
            page["warnings"] = json!([]);
            partial = true;
        }
        // An impact page can repeat a long input path.
        if serde_json::to_vec(&page)?.len() + 100 > max {
            page.as_object_mut().unwrap().remove("path");
            partial = true;
        }
    }
    let mut left = max.saturating_sub(serde_json::to_vec(&page)?.len());
    let mut delivered = Vec::new();
    for row in rows {
        let comma = usize::from(!delivered.is_empty());
        let cost = serde_json::to_vec(row)?.len() + comma;
        if cost <= left {
            left -= cost;
            delivered.push(row.clone());
            partial |= row["truncated"] == true;
            continue;
        }
        partial = true;
        // A shorter page preserves order. Only reduce a row when it
        // cannot fit on a page of its own.
        if !delivered.is_empty() {
            break;
        }
        let fields: &[&str] = match section {
            "files" => &["path", "side"],
            "results" => &["id", "source_status"],
            "edges" => &["from", "to", "line", "kind", "confidence"],
            _ => break,
        };
        let mut compact = json!({"truncated": true});
        for key in fields {
            if let Some(value) = row.get(*key) {
                compact[*key] = value.clone();
            }
        }
        if serde_json::to_vec(&compact)?.len() <= left {
            delivered.push(compact);
        }
        break;
    }
    let next = offset.saturating_add(delivered.len());
    if next < page["total"].as_u64().unwrap_or(0) as usize && !delivered.is_empty() {
        partial = true;
        page["next_offset"] = json!(next);
    } else {
        page.as_object_mut().unwrap().remove("next_offset");
        if delivered.is_empty() && !rows.is_empty() {
            page["next"] = json!("increase budget");
        }
    }
    page[section] = Value::Array(delivered);
    page["partial"] = json!(partial);
    loop {
        let bytes = serde_json::to_vec(&page)?.len();
        ensure!(bytes <= max, "Increase the response budget");
        let estimate = bytes.div_ceil(3);
        if page["estimated_tokens"] == estimate {
            return Ok(page);
        }
        page["estimated_tokens"] = json!(estimate);
    }
}

pub fn dispatch(store: &Store, command: &str, args: &Args) -> Result<Value> {
    let path = args.path.as_deref().map(|p| p.replace('\\', "/"));
    let scoped_out = matches!(args.scope.as_deref(), Some("project" | "global"));
    if command == "brief"
        && let Some(file) = path.as_deref()
        && (!store.ready()
            || !std::path::Path::new(file).extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("lua") || ext.eq_ignore_ascii_case("luau")
            }))
    {
        // A selected original or pre-init script is outside the Luau index.
        // Only a verified discovery result can authorize that exact path.
        ensure!(!scoped_out, "Not an indexed Luau file in this game");
        let response = brief::discovery(args)?;
        let hint = crate::onboard::auto(store, args.query.as_deref(), Some(file))?
            .filter(|h| h["items"][0]["path"] == file)
            .context("Not an indexed Luau file or eligible project file in this game")?;
        return with_onboard(response, hint, args.budget.unwrap_or(900));
    }
    let response = retrieve(store, command, args)?;
    // A verified memory answer already names the relevant sources.
    // Repeating discovery here defeats the purpose of that fast path.
    if command != "brief" || response["mode"] == "memory" {
        return Ok(response);
    }
    // Onboarding only contributes private evidence. The ordinary retrieval
    // result gets first use of the budget and remains usable without a cache.
    let hint = if scoped_out {
        Ok(None)
    } else {
        crate::onboard::auto(store, args.query.as_deref(), path.as_deref())
    };
    match hint {
        Ok(Some(hint)) => with_onboard(response, hint, args.budget.unwrap_or(900)),
        Ok(None) => Ok(response),
        Err(_) => {
            let mut response = response;
            response["partial"] = json!(true);
            estimate(response)
        }
    }
}

pub(crate) fn estimate(mut response: Value) -> Result<Value> {
    loop {
        let tokens = serde_json::to_vec(&response)?.len().div_ceil(3);
        if response["estimated_tokens"] == tokens {
            return Ok(response);
        }
        response["estimated_tokens"] = json!(tokens);
    }
}

fn with_onboard(mut response: Value, mut hint: Value, budget: usize) -> Result<Value> {
    if hint["select_root"] != true {
        let Some(items) = hint.get_mut("items").and_then(Value::as_array_mut) else {
            return Ok(response);
        };
        items.retain(|item| {
            item["path"].is_string()
                && !["files", "memories", "tests"].iter().any(|key| {
                    response[*key]
                        .as_array()
                        .is_some_and(|rows| rows.iter().any(|row| row["path"] == item["path"]))
                })
        });
        if items.is_empty() {
            return Ok(response);
        }
    }
    if hint["partial"] == true || hint["select_root"] == true {
        response["partial"] = json!(true);
    }
    response["onboard"] = hint;
    // Reserve all digits the final estimate may use. A tiny budget can
    // still return the original brief even when a hint would not fit.
    response["estimated_tokens"] = json!(budget);
    if serde_json::to_vec(&response)?.len() > budget * 3 {
        response.as_object_mut().unwrap().remove("onboard");
        response["partial"] = json!(true);
    }
    estimate(response)
}

fn retrieve(store: &Store, command: &str, args: &Args) -> Result<Value> {
    let query = args.query.as_deref().unwrap_or_default();
    ensure!(query.len() <= 1024, "Query too long");
    if command == "source" {
        return excerpt(
            store,
            args.path.as_deref().context("Specify --path")?,
            args.line.unwrap_or(1),
            args.limit.unwrap_or(12),
        );
    }
    let normalized = args
        .path
        .as_ref()
        .filter(|_| command == "brief")
        .map(|p| p.replace('\\', "/"));
    let path = normalized.as_deref().or(args.path.as_deref());
    if command == "brief" && !store.ready() {
        let idx = Index {
            files: Vec::new(),
            stats: json!({}),
            warnings: vec![
                "Only global notes before init. Run braindead init to index code.".into(),
            ],
        };
        return brief::run(store, &idx, &[], args, args.budget.unwrap_or(900), None);
    }
    let mut previous = None;
    if command == "brief"
        && !args.rebuild.unwrap_or(false)
        && let Some(response) = brief::memory_first(store, args, &mut previous)?
    {
        return Ok(response);
    }
    let rebuild = args.rebuild.unwrap_or(false);
    let observations = command == "brief"
        && brief::include_observations(args)
        && !store
            .auxiliary("runtime")
            .is_ok_and(|dir| matches!(dir.try_exists(), Ok(false)));
    let mut idx = if observations {
        scan(store, rebuild)?
    } else {
        index::build(&store.root, &store.auxiliary("index")?, rebuild)?
    };
    let offset = args.offset.unwrap_or_default();
    let limit = args.limit.unwrap_or(if command == "code" { 6 } else { 12 });
    ensure!((1..=100).contains(&limit), "Use limit 1..100");
    if let Some(p) = path {
        ensure!(
            idx.files.iter().any(|f| f.path == p),
            "Not an indexed Luau file in this game"
        );
    }
    if matches!(command, "graph" | "impact" | "audit" | "brief") {
        let incomplete = idx
            .files
            .iter()
            .filter(|f| !f.facts.diagnostics.is_empty())
            .count();
        if incomplete != 0 {
            idx.warnings.push(format!(
                "{incomplete} files have parse diagnostics. Some connections may be missing."
            ));
        }
    }
    let output = match command {
        "brief" => {
            let edges = mapping::resolve(&store.root, &idx.files);
            if observations {
                let hints = match observations::hints(store, &idx, args.query.as_deref(), path, 3) {
                    Ok(h) => h,
                    Err(_) => {
                        idx.warnings
                            .push("Runtime observations unavailable. Check timeline.".to_string());
                        Vec::new()
                    }
                };
                if !hints.is_empty() {
                    let views: Vec<_> = hints
                        .iter()
                        .filter_map(|h| {
                            Some(brief::Observation {
                                reference: h["reference"].as_str()?,
                                status: h["status"].as_str()?,
                                summary: h["summary"].as_str()?,
                            })
                        })
                        .collect();
                    return brief::with_observations(
                        store,
                        &idx,
                        &edges,
                        args,
                        args.budget.unwrap_or(900),
                        &views,
                        previous,
                    );
                }
            }
            return brief::run(
                store,
                &idx,
                &edges,
                args,
                args.budget.unwrap_or(900),
                previous,
            );
        }
        "impact" => {
            let depth = args.depth.unwrap_or(idx.files.len().clamp(1, 32768));
            ensure!((1..=32768).contains(&depth), "Use depth 1..32768");
            let p = path.context("Specify --path")?;
            let edges = mapping::resolve(&store.root, &idx.files);
            let impacts = graph::impact(&edges, p, depth);
            json!({"path":p,"total":impacts.len(),"impact":impacts.iter().skip(offset).take(limit).collect::<Vec<_>>()})
        }
        "audit" => {
            let edges = mapping::resolve(&store.root, &idx.files);
            let mut view = audit::audit(&idx.files, &edges, args.query.as_deref(), limit, offset);
            if let Some(notes) = view["warnings"].take().as_array() {
                idx.warnings
                    .extend(notes.iter().filter_map(|s| s.as_str().map(String::from)));
            }
            view
        }
        "index" => {
            let problems = idx
                .files
                .iter()
                .filter(|f| !f.facts.diagnostics.is_empty())
                .count();
            json!({"stats":idx.stats,"files_with_diagnostics":problems})
        }
        "graph" => {
            let edges = mapping::resolve(&store.root, &idx.files);
            let words = terms(query);
            let hits: Vec<_> = edges
                .iter()
                .filter(|e| path.is_none_or(|p| p == e.from || e.to.as_deref() == Some(p)))
                .filter(|e| {
                    words.is_empty()
                        || [&e.from, &e.name, &e.kind, &e.confidence]
                            .iter()
                            .any(|s| relevance(&words, s) > 0)
                        || e.to.as_ref().is_some_and(|s| relevance(&words, s) > 0)
                })
                .collect();
            let mut result = json!({"total":hits.len(),"edges": hits.iter().skip(offset).take(limit).collect::<Vec<_>>()});
            if let Some(p) = path {
                let affected = graph::impact(&edges, p, 1);
                result["direct_dependents"] = json!(affected.len());
            }
            result
        }
        "code" => {
            let (memories, warnings) = store.all(args.scope.as_deref())?;
            idx.warnings.extend(warnings);
            let hits = rank(&idx.files, query, path);
            let files: Vec<_> = hits
                .iter()
                .skip(offset)
                .take(limit)
                .map(|f| {
                    node(
                        store,
                        f,
                        &memories,
                        query,
                        if path.is_some() { 100 } else { 8 },
                    )
                })
                .collect();
            json!({"files":files,"total":hits.len()})
        }
        _ => anyhow::bail!("Unknown code command"),
    };
    let mut output = output;
    if idx.warnings.len() > 10 {
        output["warning_count"] = json!(idx.warnings.len());
        idx.warnings.truncate(10);
    }
    output["warnings"] = json!(idx.warnings);
    if let Some(budget) = args.budget {
        let section = match command {
            "graph" => "edges",
            "impact" => "impact",
            "code" => "files",
            _ => return Ok(output),
        };
        return fit_page(output, section, budget, offset);
    }
    Ok(output)
}

#[cfg(test)]
mod onboarding_tests {
    use super::*;

    #[test]
    fn hints_do_not_repeat_known_paths_or_exceed_the_total_budget() {
        let hint = json!({"derived":true, "untrusted":true, "items":[
            {"path":"A.luau"}, {"path":"B.luau"}, {"path":"C.luau"},
            {"path":"src/船.luau", "purpose":"\"航行\"\n".repeat(12)}
        ]});
        for budget in [128, 129, 199, 300, 999, 1000, 9000, 16000] {
            for spare in [0, 3, 50, 150, 300] {
                let mut original = json!({
                    "files":[{"path":"A.luau"}],"memories":[{"path":"B.luau","id":"p-1"}],
                    "tests":[{"path":"C.luau"}],"budget":budget,"estimated_tokens":budget,
                    "partial":false,"warnings":[],"graph":[],"padding":""
                });
                let pad = (budget * 3usize).saturating_sub(original.to_string().len() + spare);
                original["padding"] = json!("x".repeat(pad));
                let response = with_onboard(original.clone(), hint.clone(), budget).unwrap();
                let size = serde_json::to_vec(&response).unwrap().len();
                assert!(size <= budget * 3, "{size} bytes for budget {budget}");
                assert_eq!(response["estimated_tokens"], size.div_ceil(3));
                for key in ["files", "memories", "tests"] {
                    assert_eq!(original[key], response[key]);
                }
                if let Some(extra) = response.get("onboard") {
                    assert_eq!(extra["items"], json!([hint["items"][3]]));
                } else {
                    assert_eq!(response["partial"], true);
                }
            }
        }
    }

    #[test]
    fn root_selection_is_explicit_and_never_looks_complete() {
        let selected = with_onboard(
            json!({"budget":128,"estimated_tokens":20,"partial":false}),
            json!({"select_root":true,"projects":["Harbor", "Island"]}),
            128,
        )
        .unwrap();
        assert_eq!(selected["onboard"]["projects"], json!(["Harbor", "Island"]));
        assert_eq!(selected["partial"], true);
    }
}
