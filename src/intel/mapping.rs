//! A Rojo tree can prove a require target even if the filesystem layout disagrees.
//! Only the fixed project file is opened here. Mounts are matched against the index.
use super::{
    graph::{self, Edge},
    index::Source,
};
use serde_json::Value;
use std::{collections::HashMap, fs, io::Read, path::Path};

const MAX_CONFIG: u64 = 1024 * 1024;
type Instance<'a> = Vec<&'a str>;
type Mounts<'a> = HashMap<String, Vec<Instance<'a>>>;

fn project(root: &Path) -> Option<Value> {
    let path = root.canonicalize().ok()?.join("default.project.json");
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_CONFIG {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return None;
        }
    }
    let mut bytes = vec![];
    fs::File::open(path)
        .ok()?
        .take(MAX_CONFIG + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_CONFIG {
        return None;
    }
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes)).ok()
}

fn mounts<'a>(node: &'a Value, names: &mut Instance<'a>, out: &mut Mounts<'a>) -> Option<()> {
    if names.len() > 64 {
        return None;
    }
    let obj = node.as_object()?;
    if let Some(value) = obj.get("$path") {
        let path = value.as_str()?.replace('\\', "/");
        if path.starts_with('/') || path.contains([':', '\0']) || path.is_empty() {
            return None;
        }
        let parts: Vec<_> = path
            .split('/')
            .filter(|p| !matches!(*p, "." | ""))
            .collect();
        if parts.contains(&"..") {
            return None;
        }
        out.entry(parts.join("/")).or_default().push(names.clone());
    }
    for (name, child) in obj {
        if !name.starts_with('$') {
            names.push(name);
            mounts(child, names, out)?;
            names.pop();
        }
    }
    Some(())
}

// Rojo represents init files by their directory, and strips execution suffixes.
fn stem(path: &str) -> Option<(&str, bool)> {
    let name = path.rsplit('/').next()?;
    let stem = name
        .strip_suffix(".luau")
        .or_else(|| name.strip_suffix(".lua"))?;
    for suffix in [".server", ".client", ".legacy", ".local", ".plugin"] {
        if let Some(name) = stem.strip_suffix(suffix) {
            return Some((name, false));
        }
    }
    Some((stem, true))
}

#[derive(Default)]
struct Layout<'a> {
    // None marks collisions, including identical source paths mounted twice.
    by_file: HashMap<&'a str, Option<Instance<'a>>>,
    by_name: HashMap<Instance<'a>, Option<usize>>,
}

fn layout<'a>(config: &'a Value, files: &'a [Source]) -> Option<Layout<'a>> {
    let mut roots = Mounts::new();
    mounts(config.get("tree")?, &mut vec![], &mut roots)?;
    if roots.is_empty() {
        return None;
    }
    let mut result = Layout::default();
    // Avoid expanding a large tree once for each of many repeated mounts.
    let mut remaining = 65_536usize;
    for (i, file) in files.iter().enumerate() {
        let path = file.path.as_str();
        let Some((leaf, _)) = stem(path) else {
            continue;
        };
        let prefixes = std::iter::once(0)
            .chain(path.match_indices('/').map(|(i, _)| i))
            .chain(std::iter::once(path.len()));
        for end in prefixes {
            let Some(destinations) = roots.get(&path[..end]) else {
                continue;
            };
            remaining = remaining.checked_sub(destinations.len())?;
            for dest in destinations {
                let mut name = dest.clone();
                if end != path.len() {
                    let mut children = path[end..].trim_start_matches('/').split('/');
                    children.next_back();
                    name.extend(children);
                    if leaf != "init" {
                        name.push(leaf);
                    }
                }
                result
                    .by_file
                    .entry(path)
                    .and_modify(|v| *v = None)
                    .or_insert_with(|| Some(name.clone()));
                result
                    .by_name
                    .entry(name)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(i));
            }
        }
    }
    Some(result)
}

/// Read only the canonical path expressions emitted by luau::parse. No evaluation
/// of variables or string concatenation, and no guessing a variable's service.
fn instance<'a>(expr: &'a str, origin: Option<&Instance<'a>>) -> Option<Instance<'a>> {
    let (mut rest, mut names) = if let Some(rest) = expr.strip_prefix("script") {
        (rest, origin?.clone())
    } else if let Some(rest) = expr.strip_prefix("game:GetService(\"") {
        let (service, rest) = rest.split_once("\")")?;
        (rest, vec![service])
    } else {
        (expr.strip_prefix("game")?, vec![])
    };
    let mut descending = false;
    while !rest.is_empty() {
        let child;
        if let Some(s) = rest.strip_prefix('.') {
            let end = s
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(s.len());
            (child, rest) = s.split_at(end);
            if child == "Parent" {
                if descending {
                    return None; // Do not skip over an unverified intermediate child.
                }
                names.pop()?;
                continue;
            }
        } else {
            (child, rest) = rest.strip_prefix("[\"")?.split_once("\"]")?;
        }
        if child.is_empty() || child.contains(['"', '\\']) {
            return None;
        }
        names.push(child);
        descending = true;
    }
    Some(names)
}

/// Index of the file a static require proves through the Rojo tree, if any.
fn rojo_target(
    layout: &Layout,
    files: &[Source],
    sources: &HashMap<&str, &Source>,
    edge: &Edge,
) -> Option<usize> {
    let origin = layout
        .by_file
        .get(edge.from.as_str())
        .and_then(Option::as_ref);
    let name = instance(&edge.name, origin)?;
    let i = (*layout.by_name.get(&name)?)?;
    let target = &files[i];
    if target.path == edge.from || !matches!(stem(&target.path), Some((_, true))) {
        return None;
    }
    if matches!(
        name.first(),
        Some(&"ServerScriptService" | &"ServerStorage")
    ) && sources[edge.from.as_str()].side == "client"
    {
        return None;
    }
    Some(i)
}

pub fn resolve(root: &Path, files: &[Source]) -> Vec<Edge> {
    let mut edges = graph::resolve(files);
    let Some(config) = project(root) else {
        return edges;
    };
    let Some(layout) = layout(&config, files) else {
        return edges;
    };
    let sources: HashMap<_, _> = files.iter().map(|f| (f.path.as_str(), f)).collect();
    // The Rojo target depends only on the requiring file and the expression.
    // Edges are sorted by file, and the candidates of one ambiguous call are
    // adjacent, so remembering the previous answer avoids repeating it.
    let mut previous: Option<(usize, Option<usize>)> = None;
    for at in 0..edges.len() {
        let edge = &edges[at];
        if edge.kind != graph::KIND_REQUIRE || edge.confidence == graph::DYNAMIC {
            continue;
        }
        let target = match previous {
            Some((before, target))
                if edges[before].from == edge.from && edges[before].name == edge.name =>
            {
                target
            }
            _ => rojo_target(&layout, files, &sources, edge),
        };
        previous = Some((at, target));
        let Some(i) = target else {
            continue;
        };
        let edge = &mut edges[at];
        edge.to = Some(files[i].path.clone());
        edge.confidence = graph::RESOLVED.to_string();
    }
    // The heuristic resolver may have emitted a group of candidates for one call.
    edges.dedup();
    edges
}

#[cfg(test)]
mod tests {
    use super::super::luau::{Facts, Require};
    use super::*;

    fn source(path: &str, expressions: &[&str]) -> Source {
        let requires = expressions
            .iter()
            .enumerate()
            .map(|(i, expr)| Require {
                expr: expr.to_string(),
                line: i + 1,
                dynamic: false,
            })
            .collect();
        Source {
            path: path.into(),
            hash: String::new(),
            side: "server".into(),
            facts: Facts {
                requires,
                ..Facts::default()
            },
        }
    }

    #[test]
    fn maps_aliases_across_mounts_and_prefers_real_targets_over_lookalikes() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("default.project.json"),
            r#"{"tree":{
            "ReplicatedStorage":{"Shared":{"$path":"./lib"}},
            "ServerScriptService":{"Server":{"$path":"src/server"},"Tests":{"$path":"specs"},
                "Aliased":{"$path":"other/MyFile.lua"}}
        }}"#,
        )
        .unwrap();
        let files = [
            source(
                "specs/Run.server.luau",
                &[
                    r#"game:GetService("ReplicatedStorage").Shared.ItemCatalog"#,
                    "script.Parent.Parent.Server.ShopService",
                    "game.ServerScriptService.Aliased",
                    r#"script.Parent["ShopService.spec"]"#,
                ],
            ),
            source("src/server/ShopService.luau", &[]),
            source("Server/ShopService.luau", &[]),
            source("lib/ItemCatalog/init.luau", &[]),
            source("src/shared/ItemCatalog.luau", &[]),
            source("other/MyFile.lua", &[]),
            source("specs/ShopService.spec.luau", &[]),
        ];
        let edges = resolve(dir.path(), &files);
        assert_eq!(edges.len(), 4, "{edges:#?}");
        for (edge, i) in edges.iter().zip([3, 1, 5, 6]) {
            assert_eq!(edge.to.as_ref(), Some(&files[i].path), "{edge:?}");
            assert_eq!(edge.confidence, graph::RESOLVED);
        }
    }

    #[test]
    fn equal_expressions_in_adjacent_files_are_mapped_per_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("default.project.json"),
            r#"{"tree":{
            "Main":{"Server":{"$path":"src/server"},"Tests":{"$path":"specs"}},
            "Other":{"Server":{"$path":"lib/server"},"Tests":{"$path":"specs2"}}
        }}"#,
        )
        .unwrap();
        let expr = "script.Parent.Parent.Server.Svc";
        let files = [
            source("specs/Run.server.luau", &[expr, expr]),
            source("specs2/Run.server.luau", &[expr]),
            source("src/server/Svc.luau", &[]),
            source("lib/server/Svc.luau", &[]),
        ];
        // Without the project file both files see the same two candidates.
        let fallback = graph::resolve(&files);
        assert_eq!(fallback.len(), 6, "{fallback:#?}");
        assert!(fallback.iter().all(|e| e.confidence == graph::AMBIGUOUS));
        let edges = resolve(dir.path(), &files);
        let rows: Vec<_> = edges
            .iter()
            .map(|e| {
                (
                    e.from.as_str(),
                    e.line,
                    e.to.as_deref(),
                    e.confidence.as_str(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "specs/Run.server.luau",
                    1,
                    Some("src/server/Svc.luau"),
                    graph::RESOLVED
                ),
                (
                    "specs/Run.server.luau",
                    2,
                    Some("src/server/Svc.luau"),
                    graph::RESOLVED
                ),
                (
                    "specs2/Run.server.luau",
                    1,
                    Some("lib/server/Svc.luau"),
                    graph::RESOLVED
                ),
            ]
        );
    }

    #[test]
    fn collisions_dynamic_requires_and_bad_config_keep_graph_results() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("default.project.json");
        let mut files = [
            source(
                "tests/runner.lua",
                &["game.ReplicatedStorage.Lib", "game.ReplicatedStorage.Only"],
            ),
            source("modules/Lib.lua", &[]),
            source("modules/Lib.luau", &[]),
            source("modules/Only.lua", &[]),
        ];
        files[0].facts.requires[1].dynamic = true;
        let fallback = graph::resolve(&files);
        for text in [
            r#"{"tree":{"ReplicatedStorage":{"$path":"modules"}}}"#,
            r#"{"tree":{"ReplicatedStorage":{"$path":"../modules"}}}"#,
            "{",
        ] {
            fs::write(&config, text).unwrap();
            assert_eq!(resolve(dir.path(), &files), fallback);
        }
        fs::write(&config, vec![b' '; MAX_CONFIG as usize + 1]).unwrap();
        assert_eq!(resolve(dir.path(), &files), fallback);
    }
}
