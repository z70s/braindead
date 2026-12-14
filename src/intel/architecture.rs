//! Shared project-only graph projection for agent queries and the dashboard.
use super::{graph, index::Source, mapping, node, rank, scan};
use crate::store::Store;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

struct Params {
    query: String,
    path: Option<String>,
    limit: usize,
}

fn validate_path(value: &str) -> Result<()> {
    ensure!(
        value.len() <= 4096
            && !value.contains(['\\', ':'])
            && !value.chars().any(char::is_control)
            && value.split('/').all(|p| !matches!(p, "." | ".." | "")),
        "Expected a project-relative source path"
    );
    Ok(())
}

pub(crate) fn decode(encoded: &str) -> Result<String> {
    let mut bytes = encoded.bytes();
    let mut out = Vec::with_capacity(encoded.len());
    while let Some(c) = bytes.next() {
        out.push(match c {
            b'+' => b' ',
            b'%' => {
                let mut digit = || {
                    bytes
                        .next()
                        .and_then(|b| (b as char).to_digit(16))
                        .context("Invalid percent escape")
                };
                (digit()? * 16 + digit()?) as u8
            }
            _ => c,
        });
    }
    let text = String::from_utf8(out).context("Expected UTF-8")?;
    ensure!(
        !text.chars().any(char::is_control),
        "Invalid control character"
    );
    Ok(text)
}

fn parse(params: &str) -> Result<Params> {
    ensure!(params.len() <= 16_384, "Request too long");
    let (mut query, mut path, mut limit) = (None, None, None);
    for pair in params.split('&').filter(|s| !s.is_empty()) {
        let (key, value) = pair.split_once('=').context("Expected key=value")?;
        let value = decode(value)?;
        match decode(key)?.as_str() {
            "query" if query.is_none() => {
                ensure!(value.len() <= 1024, "Query too long");
                query = Some(value);
            }
            "path" if path.is_none() => {
                validate_path(&value)?;
                path = Some(value);
            }
            "limit" if limit.is_none() => {
                limit = value
                    .parse::<usize>()
                    .ok()
                    .filter(|n| (1..=100).contains(n));
                ensure!(limit.is_some(), "Use limit 1..100");
            }
            _ => bail!("Unknown or duplicate architecture parameter"),
        }
    }
    Ok(Params {
        query: query.unwrap_or_default(),
        path,
        limit: limit.unwrap_or(80),
    })
}

// Focus, both directions of its immediate neighbourhood, then dependants in
// breadth-first order. A query without a focus selects hits plus their neighbours.
fn select<'a>(
    files: &'a [Source],
    edges: &[graph::Edge],
    impact: &[graph::Impact],
    params: &Params,
) -> Vec<&'a Source> {
    let focus = params.path.as_deref();
    let search = !params.query.trim().is_empty();
    let hits: HashMap<_, _> = if search {
        rank(files, &params.query, None)
            .into_iter()
            .enumerate()
            .map(|(i, file)| (file.path.as_str(), i))
            .collect()
    } else {
        HashMap::new()
    };
    let anchor = |path: &str| focus.map_or_else(|| hits.contains_key(path), |p| p == path);
    let mut neighbours = HashSet::new();
    let mut degree = HashMap::<_, usize>::new();
    for edge in edges {
        let Some(to) = edge.to.as_deref() else {
            continue;
        };
        for (a, b) in [(edge.from.as_str(), to), (to, edge.from.as_str())] {
            if anchor(a) {
                neighbours.insert(b);
            }
            *degree.entry(a).or_default() += 1;
        }
    }
    let depths: HashMap<_, _> = impact.iter().map(|i| (i.path.as_str(), i.depth)).collect();
    let mut result = Vec::new();
    for file in files {
        let path = file.path.as_str();
        let tier = if anchor(path) || (!search && focus.is_none()) {
            0
        } else if neighbours.contains(path) {
            1
        } else if let Some(depth) = depths.get(path) {
            *depth
        } else {
            continue;
        };
        let score = hits.get(path).copied().unwrap_or(usize::MAX);
        let links = degree.get(path).copied().unwrap_or_default();
        result.push(((tier, score, std::cmp::Reverse(links), path), file));
    }
    result.sort_unstable_by_key(|row| row.0);
    result.into_iter().map(|(_, f)| f).collect()
}

fn visible_edges<'a>(
    edges: &'a [graph::Edge],
    visible: &HashSet<&str>,
    params: &Params,
    warnings: &mut Vec<String>,
) -> Vec<&'a graph::Edge> {
    let mut result = vec![];
    let mut cut = false;
    let cap = params.limit * 6;
    // Keep links touching the selected file first. Never turn a hidden target
    // into a null target, which denotes an actual unresolved or dynamic edge.
    for focused in [true, false] {
        for edge in edges {
            let selected = params
                .path
                .as_deref()
                .is_some_and(|p| p == edge.from || Some(p) == edge.to.as_deref());
            if selected != focused || !visible.contains(edge.from.as_str()) {
                continue;
            }
            if result.len() >= cap || edge.to.as_deref().is_some_and(|p| !visible.contains(p)) {
                cut = true;
                continue;
            }
            result.push(edge);
        }
    }
    if cut {
        warnings.push(
            "Some links are outside this view. Focus a file to inspect its neighbours.".into(),
        );
    }
    result
}

pub fn view(store: &Store, scope: Option<&str>, params: &str) -> Result<Value> {
    ensure!(
        matches!(scope, None | Some("project")),
        "Architecture requires project scope"
    );
    project_view(store, parse(params)?, false)
}

/// All totals except `total` describe the selected neighbourhood before caps.
/// The scope is fixed even when invoked by an agent with personal memory access.
pub fn agent_view(
    store: &Store,
    query: Option<&str>,
    path: Option<&str>,
    limit: usize,
) -> Result<Value> {
    ensure!((1..=50).contains(&limit), "Use limit 1..50");
    let query = query.unwrap_or_default();
    ensure!(query.len() <= 1024, "Query too long");
    ensure!(
        !query.chars().any(char::is_control),
        "Invalid control character"
    );
    let path = path.map(|p| p.replace('\\', "/"));
    if let Some(p) = &path {
        validate_path(p)?;
    }
    project_view(
        store,
        Params {
            query: query.into(),
            path,
            limit,
        },
        true,
    )
}

// Keep complete rows. In particular, never turn a clipped path into a different
// valid-looking file name. Account for escaping and the separator between rows.
fn bound_rows<T: serde::Serialize>(rows: &mut Vec<T>, mut bytes: usize) -> Result<()> {
    for (i, row) in rows.iter().enumerate() {
        let cost = serde_json::to_vec(row)?.len() + 1;
        if cost > bytes {
            rows.truncate(i);
            break;
        }
        bytes -= cost;
    }
    Ok(())
}

fn edge_counts(edges: &[graph::Edge], candidates: &[&Source]) -> (usize, usize) {
    let paths: HashSet<_> = candidates.iter().map(|f| f.path.as_str()).collect();
    let mut total = 0;
    let mut uncertain = 0;
    for edge in edges {
        if paths.contains(edge.from.as_str())
            && edge.to.as_deref().is_none_or(|p| paths.contains(p))
        {
            total += 1;
            uncertain += usize::from(edge.confidence != graph::RESOLVED || edge.to.is_none());
        }
    }
    (total, uncertain)
}

fn project_view(store: &Store, params: Params, agent: bool) -> Result<Value> {
    let idx = scan(store, false)?;
    let files = &idx.files;
    let focus = params.path.as_deref();
    if let Some(p) = focus {
        ensure!(
            files.iter().any(|f| f.path == p),
            "Not an indexed Luau file in this game"
        );
    }
    let edges = mapping::resolve(&store.root, files);
    let mut impact = focus
        .map(|p| graph::impact(&edges, p, files.len()))
        .unwrap_or_default();
    let mut selected = select(files, &edges, &impact, &params);
    let matched = selected.len();
    let counts = agent.then(|| edge_counts(&edges, &selected));
    let mut warnings = Vec::new();
    selected.truncate(params.limit);
    let (memories, memory_warnings) = store.all(Some("project"))?;
    let mut nodes = Vec::new();
    let mut shortened = false;
    let mut node_bytes = 12 * 1024;
    for f in &selected {
        let cap = match (agent, focus == Some(&f.path)) {
            (true, true) => 8,
            (true, false) => 3,
            (false, true) => 64,
            (false, false) => 12,
        };
        // Both views need only project IDs and titles. Skip status hashing
        // for every attached memory and omit the duplicated require expressions.
        let mut item = node(store, f, &[], &params.query, cap);
        let obj = item.as_object_mut().context("Expected source object")?;
        obj.remove("requires");
        obj.remove("truncated");
        let mut notes = memories.iter().filter(|m| m.path.as_ref() == Some(&f.path));
        let titles: Vec<_> = notes
            .by_ref()
            .take(cap)
            .map(|m| json!({"id":m.id, "title":m.title}))
            .collect();
        obj.insert("memories".into(), Value::Array(titles));
        let mut cut =
            notes.next().is_some() || f.facts.symbols.len() > cap || f.facts.remotes.len() > cap;
        if let Some(Value::Array(diagnostics)) = obj.get_mut("diagnostics") {
            cut |= diagnostics.len() > cap;
            diagnostics.truncate(cap);
        }
        if agent && cut {
            obj.insert("truncated".into(), Value::Bool(true));
        }
        if agent {
            let mut size = serde_json::to_vec(&item)?.len() + 1;
            if size > node_bytes && nodes.is_empty() {
                // Even a single oversized symbol must not push the focus file out.
                item = json!({"path":f.path,"side":f.side,"truncated":true});
                size = serde_json::to_vec(&item)?.len() + 1;
                cut = true;
            }
            if size > node_bytes {
                break;
            }
            node_bytes -= size;
        }
        shortened |= cut;
        nodes.push(item);
    }
    selected.truncate(nodes.len());
    if selected.len() < matched {
        warnings.push(format!(
            "Showing {} of {matched} candidate files. Narrow the search or focus a file.",
            selected.len()
        ));
    }
    let visible: HashSet<_> = selected.iter().map(|f| f.path.as_str()).collect();
    let affected = impact.len();
    impact.retain(|i| visible.contains(i.path.as_str()));
    if agent {
        bound_rows(&mut impact, 6 * 1024)?;
    }
    if affected > impact.len() {
        warnings.push(format!(
            "Showing {} of {} affected files in the current view.",
            impact.len(),
            affected
        ));
    }
    let mut links = visible_edges(&edges, &visible, &params, &mut warnings);
    if agent {
        let before = links.len();
        bound_rows(&mut links, 8 * 1024)?;
        if before > links.len() {
            warnings.push(
                "Link details reached the response size limit. Use graph --path to inspect more."
                    .into(),
            );
        }
    }
    if shortened {
        warnings.push("Some file details were shortened. Use code --path for more.".into());
    }
    warnings.extend(idx.warnings);
    warnings.extend(memory_warnings);
    if let Some((edge_total, uncertain)) = counts {
        if uncertain > 0 {
            warnings.insert(
                0,
                "Some links are uncertain. Check edge confidence before relying on them.".into(),
            );
        }
        let warning_count = warnings.len();
        warnings.truncate(8);
        bound_rows(&mut warnings, 2048)?;
        let truncated = shortened
            || nodes.len() < matched
            || impact.len() < affected
            || links.len() < edge_total
            || warnings.len() < warning_count;
        return Ok(json!({
            "scope":"project", "path":focus, "total":files.len(), "matched_total":matched,
            "edge_total":edge_total, "uncertain_edges":uncertain, "impact_total":affected,
            "nodes":nodes, "edges":links, "impact":impact, "truncated":truncated,
            "warnings":warnings, "warning_count":warning_count
        }));
    }
    if warnings.len() > 12 {
        let count = warnings.len() - 11;
        warnings.truncate(11);
        warnings.push(format!("{count} more warnings omitted."));
    }
    Ok(
        json!({"nodes":nodes, "edges":links, "impact":impact, "warnings":warnings, "total":files.len()}),
    )
}

#[cfg(test)]
mod tests {
    use super::super::luau::Require;
    use super::*;

    #[test]
    fn query_string_roundtrips_unicode_and_encoded_separators_once() {
        let p = parse("query=%E2%9C%93+%2B+%26%3D%252F&path=src%2FGr%C3%BC%C3%9Fe+%23.lua&limit=1")
            .unwrap();
        assert_eq!(p.query, "✓ + &=%2F");
        assert_eq!(p.path.as_deref(), Some("src/Grüße #.lua"));
        assert_eq!(p.limit, 1);
        assert_eq!(parse("").unwrap().limit, 80);
        for bad in [
            "limit=0",
            "limit=101",
            "limit=-1",
            "limit=1&%6Cimit=1",
            "scope=project",
            "path=%2E.%2Fsecret",
            "path=C%3A%5Cdir",
            "path=%2Froot",
            "path=",
            "query=%",
            "query=%F",
            "query=%G7",
            "query=%C0%A0",
            "query=%00",
            "query=%🧪",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse(&format!("query={}", "x".repeat(1025))).is_err());
    }

    fn source(path: &str, dependency: Option<&str>) -> Source {
        let mut f = Source {
            path: path.into(),
            side: "shared".into(),
            hash: String::new(),
            facts: Default::default(),
        };
        if let Some(name) = dependency {
            f.facts.requires.push(Require {
                expr: format!("script.Parent.{name}"),
                line: 1,
                dynamic: false,
            });
        }
        f
    }

    #[test]
    fn agent_totals_include_unknown_targets_but_exclude_other_neighbourhoods() {
        let files = [
            source("Leaf.lua", None),
            source("Model.lua", Some("Leaf")),
            source("Other.lua", Some("Model")),
        ];
        let mut edges = graph::resolve(&files);
        edges.push(graph::Edge {
            from: "Model.lua".into(),
            to: None,
            kind: "require".into(),
            name: "?".into(),
            line: 3,
            confidence: graph::DYNAMIC.into(),
        });
        assert_eq!(edge_counts(&edges, &[&files[0], &files[1]]), (2, 1));
        assert_eq!(edge_counts(&edges, &[&files[1]]), (1, 1));
        assert_eq!(edge_counts(&edges, &[]), (0, 0));
    }

    #[test]
    fn byte_limits_keep_escaped_unicode_rows_whole() {
        let first = "Grüße\n\"📦\"";
        let cost = serde_json::to_vec(first).unwrap().len() + 1;
        let mut rows = vec![first, "tail"];
        bound_rows(&mut rows, cost).unwrap();
        assert_eq!(rows, [first]);
        bound_rows(&mut rows, cost - 1).unwrap();
        assert!(rows.is_empty());
    }

    #[test]
    fn drilldown_keeps_focus_direct_and_transitive_impact_and_omits_dangling_edges() {
        let files = [
            source("Leaf.lua", None),
            source("Model.lua", Some("Leaf")),
            source("Consumer.lua", Some("Model")),
            source("UI.lua", Some("Consumer")),
            source("Unrelated.lua", None),
        ];
        let edges = graph::resolve(&files);
        let impact = graph::impact(&edges, "Model.lua", files.len());
        let params = parse("path=Model.lua&query=Leaf&limit=2").unwrap();
        let selected = select(&files, &edges, &impact, &params);
        let paths: Vec<_> = selected.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["Model.lua", "Leaf.lua", "Consumer.lua", "UI.lua"]);
        assert_eq!(impact.len(), 2);
        assert_eq!(impact[1].depth, 2);
        let mut warnings = vec![];
        let visible = ["Model.lua", "Consumer.lua"].into_iter().collect();
        let subset = visible_edges(&edges, &visible, &params, &mut warnings);
        assert_eq!(subset.len(), 1);
        assert_eq!(subset[0].to.as_deref(), Some("Model.lua"));
        assert!(!warnings.is_empty());
        let none = parse("query=Absent").unwrap();
        assert!(select(&files, &edges, &[], &none).is_empty());
        let found = select(&files, &edges, &[], &parse("query=UI.lua").unwrap());
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].path, "UI.lua");
        assert_eq!(found[1].path, "Consumer.lua");
    }
}
