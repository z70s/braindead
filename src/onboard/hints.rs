//! Small, on-demand private hints. Never trust a cached summary as live source.
//! A warm request checks just its bounded candidate set, even on large games.
use super::{Catalog, MAX_SAMPLE, Store, adapters, facts, safe, safe_text};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

const MAX_TERMS: usize = 8192;
const MAX_TABLE: usize = 4 * 1024 * 1024;
const MAX_CANDIDATES: usize = 8;
const MAX_VISITS: usize = 20;
const MAX_NAMES: usize = 768;
const MAX_QUICK: usize = 32 * 1024;
const TABLE: &str = "terms.json";

type Names = BTreeSet<String>;

fn words(input: &str) -> Names {
    let mut list = BTreeSet::new();
    let mut word = String::new();
    let mut lower = false;
    let mut take = |word: &mut String| {
        if (word.chars().count() >= 3 || matches!(word.as_str(), "ui" | "ux" | "3d" | "xp" | "hp"))
            && word.len() <= 96
            && !matches!(
                word.as_str(),
                "src"
                    | "luau"
                    | "lua"
                    | "game"
                    | "server"
                    | "client"
                    | "shared"
                    | "script"
                    | "module"
                    | "find"
                    | "fix"
                    | "the"
                    | "and"
                    | "for"
                    | "with"
                    | "that"
                    | "this"
                    | "from"
                    | "please"
                    | "where"
                    | "how"
                    | "what"
                    | "show"
                    | "check"
                    | "code"
                    | "file"
                    | "project"
                    | "roblox"
                    | "der"
                    | "die"
                    | "das"
                    | "und"
                    | "den"
                    | "mit"
                    | "für"
                    | "wie"
                    | "bitte"
                    | "ist"
                    | "von"
                    | "ein"
            )
        {
            if word.len() > 4 && word.ends_with('s') && !word.ends_with("ss") {
                word.pop();
            }
            list.insert(std::mem::take(word));
        }
        word.clear();
    };
    for c in input.chars() {
        if !c.is_alphanumeric() || (lower && c.is_uppercase()) {
            take(&mut word);
        }
        if c.is_alphanumeric() {
            word.extend(c.to_lowercase());
        }
        lower = c.is_lowercase();
    }
    take(&mut word);
    list
}

#[derive(Serialize, Deserialize)]
struct Table {
    marker: String,
    data: BTreeMap<String, Vec<String>>,
}

pub(super) fn publish(cache: &safe::Cache, catalog: &Catalog) -> Result<()> {
    let mut table = Table {
        marker: catalog.marker.clone(),
        data: BTreeMap::new(),
    };
    let mut size = 128;
    for (path, row) in &catalog.records {
        let mut keys = words(path);
        if row.kind == "document" {
            keys.extend(words(&row.facts.purpose));
        }
        for term in row.facts.symbols.iter().chain(&row.facts.tags) {
            keys.extend(words(term));
        }
        for word in keys {
            if table.data.len() >= MAX_TERMS || size + path.len() + word.len() + 16 >= MAX_TABLE {
                break;
            }
            let n = word.len();
            let matches = table.data.entry(word).or_default();
            if matches.len() < MAX_CANDIDATES {
                size += path.len() + n + 16;
                matches.push(path.clone());
            }
        }
        if table.data.len() >= MAX_TERMS {
            break;
        }
    }
    let bytes = serde_json::to_vec(&table)?;
    ensure!(bytes.len() <= MAX_TABLE, "Search summary too large");
    cache.write(TABLE, &bytes)
}

fn stamp(path: &Path) -> Option<u128> {
    path.symlink_metadata()
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos())
}

#[derive(Serialize, Deserialize)]
struct Quick {
    query: String,
    marker: String,
    generation: Option<u128>,
    folders: Vec<(String, u128)>,
    paths: Vec<String>,
}

fn overlap(query: &Names, names: &Names) -> usize {
    query.intersection(names).count()
}

fn rank(query: &Names, path: &str) -> usize {
    let name = path.rsplit('/').next().unwrap_or(path);
    4 * overlap(query, &words(path)) + overlap(query, &words(name))
}

fn source_dir(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "src"
            | "source"
            | "docs"
            | "design"
            | "scripts"
            | "game"
            | "assets"
            | "art"
            | "models"
            | "shared"
            | "server"
            | "client"
            | "modules"
            | "ui"
            | "components"
            | "maps"
            | "replicatedstorage"
            | "serverscriptservice"
            | "serverstorage"
            | "startergui"
            | "starterplayer"
            | "workspace"
            | "systems"
            | "lib"
            | "tests"
    )
}

fn gather(root: &Path, query: &Names, quick: &mut Quick, pool: &mut Names) -> Result<()> {
    let mut queue = vec![(0, String::new())];
    let mut seen = 0;
    for _ in 0..MAX_VISITS {
        let Some((_, folder)) = queue.pop() else {
            break;
        };
        let Ok(dir) = safe::folder(root, &folder) else {
            continue;
        };
        let Some(time) = stamp(&dir) else { continue };
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        let mut excluded = false;
        for entry in fs::read_dir(&dir)? {
            seen += 1;
            if seen > MAX_NAMES {
                break;
            }
            let entry = entry?;
            let component = entry.file_name();
            let Some(name) = component.to_str() else {
                continue;
            };
            if !folder.is_empty() && safe::nested(&dir, name) {
                excluded = true;
                break;
            }
            if !safe::allowed(name) || safe::marker_name(name) {
                continue;
            }
            let path = if folder.is_empty() {
                name.to_owned()
            } else {
                format!("{folder}/{name}")
            };
            if !safe::relative(&path) {
                continue;
            }
            let ty = entry.file_type()?;
            if ty.is_dir() {
                let score = rank(query, &path);
                if !folder.is_empty() || source_dir(name) || score > 0 {
                    dirs.push((score + usize::from(source_dir(name)), path));
                }
            } else if ty.is_file()
                && adapters::classify(&path)
                    .is_some_and(|kind| kind != "document" || rank(query, &path) > 0)
            {
                files.push(path);
            }
        }
        if !excluded {
            quick.folders.push((folder, time));
            queue.extend(dirs);
            queue.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
            pool.extend(files);
        }
        if seen > MAX_NAMES {
            break;
        }
    }
    Ok(())
}

fn candidates(store: &Store, query: &Names, marker: String) -> Result<Vec<String>> {
    let cache = safe::Cache::open(store, false)?;
    let key = blake3::hash(&serde_json::to_vec(query)?)
        .to_hex()
        .to_string();
    let slot = format!("lookup-{}.json", &key[..1]);
    let generation = cache.stamp(TABLE);
    if let Some(bytes) = cache.read(&slot, MAX_QUICK)?
        && let Ok(q) = serde_json::from_slice::<Quick>(&bytes)
        && q.query == key
        && q.marker == marker
        && q.generation == generation
        && q.paths.len() <= MAX_CANDIDATES
        && q.folders.len() <= MAX_VISITS
        && q.folders
            .iter()
            .all(|(rel, t)| safe::folder(&store.root, rel).is_ok_and(|dir| stamp(&dir) == Some(*t)))
    {
        return Ok(q.paths);
    }
    let mut quick = Quick {
        query: key,
        marker,
        generation,
        folders: Vec::new(),
        paths: Vec::new(),
    };
    let mut pool = Names::new();
    if let Some(bytes) = cache.read(TABLE, MAX_TABLE)?
        && let Ok(table) = serde_json::from_slice::<Table>(&bytes)
        && table.marker == quick.marker
    {
        for term in query {
            if let Some(paths) = table.data.get(term) {
                pool.extend(
                    paths
                        .iter()
                        .take(MAX_CANDIDATES)
                        .filter(|s| safe::relative(s))
                        .cloned(),
                );
            }
        }
    }
    let indexed = pool.clone();
    if pool.is_empty()
        || !pool
            .iter()
            .any(|p| rank(query, p) >= 4 * query.len().min(2))
    {
        gather(&store.root, query, &mut quick, &mut pool)?;
    }
    let broad = pool.len() > MAX_CANDIDATES;
    let mut ranked: Vec<_> = pool
        .into_iter()
        .map(|p| {
            (
                std::cmp::Reverse(rank(query, &p) + usize::from(indexed.contains(&p))),
                p,
            )
        })
        .filter(|(score, _)| !broad || score.0 > 0)
        .collect();
    ranked.sort();
    quick.paths = ranked
        .into_iter()
        .take(MAX_CANDIDATES)
        .map(|(_, p)| p)
        .collect();
    if let Ok(cache) = safe::Cache::open(store, true)
        && let Ok(bytes) = serde_json::to_vec(&quick)
        && bytes.len() <= MAX_QUICK
    {
        let _ = cache.write(&slot, &bytes);
    }
    Ok(quick.paths)
}

fn small(rows: &[(usize, Value)]) -> Option<Value> {
    let mut hint = json!({"derived":true,"untrusted":true,"items":[],"partial":true});
    for (_, item) in rows.iter().take(3) {
        let mut row = item.clone();
        let mut inserted = false;
        for field in ["", "requires", "symbols", "purpose"] {
            if !field.is_empty() {
                row.as_object_mut()?.remove(field);
            }
            hint["items"].as_array_mut()?.push(row.clone());
            if hint.to_string().len() <= 360 {
                inserted = true;
                break;
            }
            hint["items"].as_array_mut()?.pop();
        }
        if !inserted {
            break;
        }
    }
    (!hint["items"].as_array()?.is_empty()).then_some(hint)
}

pub(super) fn select(
    store: &Store,
    query: Option<&str>,
    path: Option<&str>,
) -> Result<Option<Value>> {
    let filter = words(&query.unwrap_or("").chars().take(1024).collect::<String>());
    if filter.is_empty() && path.is_none() {
        return Ok(None);
    }
    let marker = safe::marker(store)?;
    let candidates = if let Some(source) = path {
        if !safe::relative(source) {
            return Ok(None);
        }
        vec![source.to_owned()]
    } else {
        candidates(store, &filter, marker)?
    };
    let mut results = Vec::new();
    let mut verified = BTreeSet::new();
    for rel in candidates {
        if !safe::relative(&rel) {
            continue;
        }
        let Some(kind) = adapters::classify(&rel) else {
            continue;
        };
        let Ok((bytes, _)) = safe::input(&store.root, &rel, MAX_SAMPLE, &mut verified) else {
            continue;
        };
        if !safe_text(kind, &bytes) {
            continue;
        }
        let info = facts(&rel, kind, &bytes);
        let mut names = words(&rel);
        if kind == "document" {
            names.extend(words(&info.purpose));
        }
        let mut symbols = Names::new();
        for word in &info.symbols {
            symbols.extend(words(word));
        }
        names.extend(symbols.iter().cloned());
        for tag in &info.tags {
            names.extend(words(tag));
        }
        let matched = overlap(&filter, &names);
        if path.is_none() && matched < filter.len().min(2) {
            let (dir, file) = rel.rsplit_once('/').unwrap_or(("", &rel));
            let folders = words(dir);
            let stem = file.split('.').next().unwrap_or(file);
            let parts = words(file);
            // A repeated directory name in a compound filename or module
            // owner adds no independent support. Exact names still count.
            if !filter.iter().any(|q| {
                q.len() >= 5
                    && (parts.contains(q) || symbols.contains(q))
                    && (!folders.contains(q)
                        || stem.eq_ignore_ascii_case(q)
                        || info.symbols.iter().any(|s| {
                            s.rsplit(['.', ':'])
                                .next()
                                .is_some_and(|m| m.eq_ignore_ascii_case(q))
                        }))
            }) {
                continue;
            }
        }
        let score = matched * 8 + rank(&filter, &rel) + overlap(&filter, &symbols);
        let mut item = json!({"path":rel,"kind":kind});
        if !info.purpose.is_empty() {
            item["purpose"] = json!(info.purpose);
        }
        if !info.symbols.is_empty() {
            item["symbols"] = json!(&info.symbols[..info.symbols.len().min(3)]);
        }
        if !info.requires.is_empty() {
            item["requires"] = json!(&info.requires[..info.requires.len().min(2)]);
        }
        results.push((score, item));
    }
    results.sort_by_key(|r| std::cmp::Reverse(r.0));
    Ok(small(&results))
}
