//! Resolve links against selected inventory entries. Never open a link target.
use super::{MAX_PATH, allowed, markdown};
use std::collections::BTreeMap;

pub(super) enum Outcome<'a> {
    Found(&'a str),
    Ignore,
    Issue(&'static str, String),
}

// Reversed component order gives a bounded range lookup for Obsidian's
// shortest unique paths, even when the vault contains many duplicate names.
fn key(path: &str) -> String {
    let mut reversed = String::new();
    for part in path.rsplit('/') {
        reversed.push_str(&part.to_lowercase());
        reversed.push('/');
    }
    reversed
}

fn decode(path: &str) -> Option<String> {
    let mut input = path.bytes();
    let mut bytes = Vec::new();
    while let Some(b) = input.next() {
        bytes.push(if b == b'%' {
            let high = char::from(input.next()?).to_digit(16)?;
            let low = char::from(input.next()?).to_digit(16)?;
            (high * 16 + low) as u8
        } else {
            b
        });
    }
    String::from_utf8(bytes).ok()
}

pub(super) struct Index<'a> {
    paths: BTreeMap<String, Vec<&'a str>>,
    titles: BTreeMap<String, Vec<&'a str>>,
    floor: usize,
}

impl<'a> Index<'a> {
    pub fn new(files: impl Iterator<Item = &'a String>, folder: &str) -> Self {
        let mut index = Self {
            paths: BTreeMap::new(),
            titles: BTreeMap::new(),
            floor: folder.split('/').filter(|p| !p.is_empty()).count(),
        };
        for path in files {
            index.paths.entry(key(path)).or_default().push(path);
            if markdown(path)
                && let Some((stem, _)) = path.rsplit_once('.')
            {
                index.paths.entry(key(stem)).or_default().push(path);
            }
        }
        index
    }

    pub fn add_title(&mut self, path: &'a str, title: &str) {
        if title.len() <= MAX_PATH && allowed(title) {
            self.titles
                .entry(title.to_lowercase())
                .or_default()
                .push(path);
        }
    }

    pub fn resolve(&self, from: &str, raw: &str, wiki: bool) -> Outcome<'a> {
        let raw = raw.split(['#', '?']).next().unwrap_or_default().trim();
        if raw.is_empty() {
            return Outcome::Ignore; // Local heading or block reference.
        }
        if raw.len() > MAX_PATH * 3 {
            return Outcome::Issue("invalid_link", String::new());
        }
        // In a wiki link a percent sign can be part of a literal file
        // name. Prefer that spelling when it exists in the inventory.
        let literal = wiki
            && raw.contains('%')
            && self
                .paths
                .range(key(raw)..)
                .next()
                .is_some_and(|(k, _)| k.starts_with(&key(raw)));
        let Some(path) = (if literal {
            Some(raw.to_owned())
        } else {
            decode(raw).or_else(|| wiki.then(|| raw.to_owned()))
        }) else {
            return Outcome::Issue("invalid_link", String::new());
        };
        if path.contains([':', '\\']) || path.starts_with('/') {
            return Outcome::Issue("external_link", String::new());
        }
        let short = wiki && !path.starts_with("./") && !path.starts_with("../");
        let mut parts = Vec::new();
        if !short && let Some((parent, _)) = from.rsplit_once('/') {
            parts.extend(parent.split('/'));
        }
        for part in path.split('/') {
            match part {
                "." if !short => {}
                ".." if !short && parts.len() > self.floor => {
                    parts.pop();
                }
                ".." => return Outcome::Issue("excluded_link", String::new()),
                name if allowed(name) => parts.push(name),
                _ => return Outcome::Issue("excluded_link", String::new()),
            }
        }
        let normalized = parts.join("/");
        if normalized.is_empty() || normalized.len() > MAX_PATH {
            return Outcome::Issue("invalid_link", String::new());
        }
        let lookup = key(&normalized);
        let exact = self.paths.get(&lookup);
        let mut candidates = self
            .paths
            .range(lookup.clone()..)
            .take_while(|(k, _)| k.starts_with(&lookup))
            .flat_map(|(_, paths)| paths.iter().copied());
        let (first, multiple) = if short && (exact.is_none() || !path.contains('/')) {
            (candidates.next(), candidates.next().is_some())
        } else {
            (
                exact.and_then(|v| v.first().copied()),
                exact.is_some_and(|v| v.len() > 1),
            )
        };
        // Only a bare wiki reference without any matching filename can
        // fall back to a frontmatter title. Never guess on a tie.
        let (first, multiple) = if first.is_none()
            && short
            && !path.contains('/')
            && let Some(matches) = self.titles.get(&path.to_lowercase())
        {
            (matches.first().copied(), matches.len() > 1)
        } else {
            (first, multiple)
        };
        match first {
            None => Outcome::Issue("missing_link", normalized),
            Some(_) if multiple => Outcome::Issue("ambiguous_link", normalized),
            Some(target) if target == from => Outcome::Ignore,
            Some(target) => Outcome::Found(target),
        }
    }
}
