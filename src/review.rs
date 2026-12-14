//! Offline review of the memory store: conflicts, duplicates, stale and dangling entries.
//!
//! Review files without modifying them. Search groups only conservative same-scope copies.
use crate::store::{Entry, Store};
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

const STOP: &[&str] = &[
    // English
    "a", "an", "the", "and", "or", "but", "if", "then", "else", "of", "to", "in", "on", "at", "by",
    "for", "with", "from", "into", "onto", "is", "are", "was", "were", "be", "been", "being", "it",
    "its", "this", "that", "these", "those", "as", "so", "do", "does", "did", "done", "has",
    "have", "had", "we", "you", "they", "i", "he", "she", "our", "your", "their", "us", "them",
    "my", "me", "will", "would", "should", "could", "can", "ca", "wo", "may", "might", "must",
    "also", "just", "only", "very", "more", "most", "less", "least", "than", "there", "here",
    "what", "which", "who", "when", "where", "why", "how", "all", "any", "each", "some", "such",
    "via", "per", "about", "after", "before", "up", "down", "out", "over", "under", "again", "now",
    "still", "s", "t", // German
    "der", "die", "das", "den", "dem", "des", "ein", "eine", "einen", "einem", "einer", "eines",
    "und", "oder", "aber", "wenn", "dann", "sonst", "von", "zu", "im", "am", "auf", "bei", "für",
    "mit", "aus", "ist", "sind", "war", "waren", "sein", "wird", "werden", "wurde", "es", "er",
    "sie", "wir", "ihr", "ich", "du", "man", "dies", "diese", "dieser", "dieses", "jede", "jeder",
    "jedes", "auch", "nur", "sehr", "mehr", "als", "wie", "was", "wer", "wo", "wann", "warum",
    "hat", "haben", "hatte", "kann", "können", "muss", "müssen", "soll", "sollen", "darf",
    "dürfen", "nach", "vor", "über", "unter", "um", "noch", "schon", "zum", "zur", "sich", "da",
    "jetzt", "immer", "always",
];

const NEGATIONS: &[&str] = &[
    "not", "no", "never", "none", "nothing", "nobody", "neither", "nor", "without", "nicht",
    "kein", "keine", "keinen", "keinem", "keiner", "keines", "nie", "niemals", "nichts", "ohne",
    "weder",
];

/// Pairs of words that state opposite facts about the same subject, English and German.
const OPPOSITES: &[(&str, &str)] = &[
    ("enable", "disable"),
    ("enabled", "disabled"),
    ("true", "false"),
    ("allow", "deny"),
    ("allowed", "forbidden"),
    ("allow", "forbid"),
    ("allowed", "denied"),
    ("increase", "decrease"),
    ("add", "remove"),
    ("required", "optional"),
    ("safe", "unsafe"),
    ("valid", "invalid"),
    ("works", "broken"),
    ("fixed", "broken"),
    ("use", "avoid"),
    ("client", "server"),
    ("include", "exclude"),
    ("visible", "hidden"),
    ("public", "private"),
    ("aktiviert", "deaktiviert"),
    ("aktivieren", "deaktivieren"),
    ("erlaubt", "verboten"),
    ("wahr", "falsch"),
    ("richtig", "falsch"),
    ("erhöhen", "verringern"),
    ("hinzufügen", "entfernen"),
    ("sicher", "unsicher"),
    ("gültig", "ungültig"),
    ("funktioniert", "kaputt"),
    ("behoben", "kaputt"),
    ("pflicht", "optional"),
    ("verwenden", "vermeiden"),
    ("benutzen", "vermeiden"),
    ("sichtbar", "unsichtbar"),
    ("öffentlich", "privat"),
    ("ja", "nein"),
];

const STALE_DAYS: i64 = 90;

fn is_number(w: &str) -> bool {
    let w = w.strip_prefix('-').unwrap_or(w);
    w.starts_with(|c: char| c.is_ascii_digit()) && w.chars().all(|c| c.is_ascii_digit() || c == '.')
}

fn stem(w: &str) -> String {
    if is_number(w) {
        return w.to_owned();
    }
    let mut s = w.to_owned();
    if s.chars().count() > 3 && s.ends_with('s') && !s.ends_with("ss") {
        s.pop();
    }
    for suffix in ["ing", "ed", "en", "e"] {
        if s.chars().count() > 5 && s.ends_with(suffix) {
            s.truncate(s.len() - suffix.len());
            break;
        }
    }
    s
}

/// Lowercased words with contractions expanded. Dots stay inside numbers and file names.
fn words(text: &str) -> Vec<String> {
    let lower = text
        .to_lowercase()
        .replace(['’', '`'], "'")
        .replace("n't", " not");
    let mut result = vec![];
    for part in lower.split(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '-'))) {
        let part = part.trim_matches('.');
        if part.starts_with('-') && is_number(part) {
            result.push(part.to_owned());
        } else {
            result.extend(
                part.split('-')
                    .map(|w| w.trim_matches('.'))
                    .filter(|w| !w.is_empty())
                    .map(str::to_owned),
            );
        }
    }
    result
}

/// Case, punctuation and whitespace insensitive form used for exact duplicates.
fn normalized(text: &str) -> String {
    words(text).join(" ")
}

fn sentences(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = vec![];
    let mut current = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let end = matches!(c, '!' | '?' | ';' | '\n')
            || (c == '.' && chars.get(i + 1).is_none_or(|n| n.is_whitespace()));
        if end {
            if !current.trim().is_empty() {
                out.push(current.trim().to_owned());
            }
            current.clear();
        } else {
            current.push(c);
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_owned());
    }
    out
}

struct Number {
    value: String,
    prev: Option<String>,
    next: Option<String>,
}

struct Clause {
    raw: String,
    content: BTreeSet<String>,
    negated: bool,
    numbers: Vec<Number>,
    /// First original word for each stem, so reasons read naturally.
    surface: HashMap<String, String>,
}

impl Clause {
    fn show(&self, stems: &[String]) -> Vec<String> {
        stems.iter().map(|s| self.word(s)).collect()
    }
    fn word(&self, stem: &str) -> String {
        self.surface
            .get(stem)
            .cloned()
            .unwrap_or_else(|| stem.to_owned())
    }
}

fn opposite_stems() -> Vec<(String, String)> {
    OPPOSITES.iter().map(|(a, b)| (stem(a), stem(b))).collect()
}

fn clause(raw: &str) -> Clause {
    let mut negations = 0;
    // Content and numbers in order, for number neighbours.
    let mut seq: Vec<String> = vec![];
    let mut surface = HashMap::new();
    for w in words(raw) {
        if NEGATIONS.contains(&w.as_str()) {
            negations += 1;
        } else if is_number(&w) || (!STOP.contains(&w.as_str()) && w.chars().count() > 1) {
            let s = stem(&w);
            surface.entry(s.clone()).or_insert(w);
            seq.push(s);
        }
    }
    let mut numbers = vec![];
    for (i, w) in seq.iter().enumerate() {
        if is_number(w) {
            let prev = seq[..i].iter().rev().find(|x| !is_number(x)).cloned();
            let next = seq[i + 1..].iter().find(|x| !is_number(x)).cloned();
            numbers.push(Number {
                value: w.clone(),
                prev,
                next,
            });
        }
    }
    Clause {
        raw: raw.chars().take(200).collect(),
        content: seq.into_iter().filter(|w| !is_number(w)).collect(),
        negated: negations % 2 == 1,
        numbers,
        surface,
    }
}

/// Shared subject words between two word sets, and the overlap relative to the smaller one.
fn overlap(a: &BTreeSet<String>, b: &BTreeSet<String>) -> (Vec<String>, f64) {
    let shared: Vec<String> = a.intersection(b).cloned().collect();
    let smaller = a.len().min(b.len());
    let ratio = if smaller == 0 {
        0.0
    } else {
        shared.len() as f64 / smaller as f64
    };
    (shared, ratio)
}

fn same_subject(shared: usize, ratio: f64) -> bool {
    (shared >= 2 && ratio >= 0.5) || (shared >= 1 && ratio >= 0.999)
}

fn same_value(a: &str, b: &str) -> bool {
    // Keep dotted versions literal and avoid rounding large IDs through f64.
    fn decimal(value: &str) -> (bool, &str, &str) {
        let digits = value.trim_start_matches('-');
        let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        let whole = whole.trim_start_matches('0');
        let fraction = fraction.trim_end_matches('0');
        let negative = value.starts_with('-') && !(whole.is_empty() && fraction.is_empty());
        (negative, whole, fraction)
    }
    a == b
        || (a.matches('.').count() <= 1 && b.matches('.').count() <= 1 && decimal(a) == decimal(b))
}

fn numbers_match(a: &Number, b: &Number) -> bool {
    let na: Vec<_> = [&a.prev, &a.next].into_iter().flatten().collect();
    let shared = na
        .iter()
        .any(|x| Some(*x) == b.prev.as_ref() || Some(*x) == b.next.as_ref());
    // Different units after the same key ("5 seconds" vs "5000 ms") are not a disagreement.
    let units_differ = a.prev == b.prev && a.next.is_some() && b.next.is_some() && a.next != b.next;
    shared && !units_differ
}

struct Signal {
    kind: &'static str,
    confidence: &'static str,
    reason: String,
    subject: Vec<String>,
    evidence: [String; 2],
}

fn compare(a: &Clause, b: &Clause, opposites: &[(String, String)]) -> Option<Signal> {
    let confidence = |ratio: f64| if ratio >= 0.8 { "high" } else { "medium" };
    // Opposite words; a negation on exactly one side turns them back into agreement.
    for (x, y) in opposites {
        for (p, q, flip) in [(a, b, false), (b, a, true)] {
            if p.content.contains(x)
                && !p.content.contains(y)
                && q.content.contains(y)
                && !q.content.contains(x)
            {
                let strip = |s: &BTreeSet<String>| -> BTreeSet<String> {
                    s.iter().filter(|w| *w != x && *w != y).cloned().collect()
                };
                let (shared, ratio) = overlap(&strip(&p.content), &strip(&q.content));
                if !same_subject(shared.len(), ratio) {
                    continue;
                }
                // "Do not disable X" agrees with "Enable X".
                if p.negated != q.negated {
                    return None;
                }
                {
                    let (first, second) = if flip {
                        (q.word(y), p.word(x))
                    } else {
                        (p.word(x), q.word(y))
                    };
                    let shared = p.show(&shared);
                    return Some(Signal {
                        kind: "opposite",
                        confidence: confidence(ratio),
                        reason: format!(
                            "Opposite statements about {}: '{first}' versus '{second}'",
                            shared.join(", ")
                        ),
                        subject: shared,
                        evidence: [a.raw.clone(), b.raw.clone()],
                    });
                }
            }
        }
    }
    let (shared, ratio) = overlap(&a.content, &b.content);
    if a.negated != b.negated && same_subject(shared.len(), ratio) {
        let (yes, no) = if a.negated {
            ("second", "first")
        } else {
            ("first", "second")
        };
        let shared = a.show(&shared);
        return Some(Signal {
            kind: "negation",
            confidence: confidence(ratio),
            reason: format!(
                "The {no} memory negates what the {yes} states about {}",
                shared.join(", ")
            ),
            subject: shared,
            evidence: [a.raw.clone(), b.raw.clone()],
        });
    }
    if a.negated == b.negated && !shared.is_empty() && ratio >= 0.5 {
        for x in &a.numbers {
            for y in &b.numbers {
                let agrees = |n: &Number, c: &Clause| {
                    c.numbers
                        .iter()
                        .any(|m| same_value(&m.value, &n.value) && numbers_match(m, n))
                };
                if numbers_match(x, y)
                    && !same_value(&x.value, &y.value)
                    && !agrees(x, b)
                    && !agrees(y, a)
                {
                    let key = [&x.prev, &x.next]
                        .into_iter()
                        .flatten()
                        .find(|k| Some(*k) == y.prev.as_ref() || Some(*k) == y.next.as_ref())
                        .map(|k| a.word(k))
                        .unwrap_or_default();
                    let shared = a.show(&shared);
                    return Some(Signal {
                        kind: "numeric",
                        confidence: confidence(ratio),
                        reason: format!(
                            "Different values for '{key}': {} versus {} (check units and versions)",
                            x.value, y.value
                        ),
                        subject: shared,
                        evidence: [a.raw.clone(), b.raw.clone()],
                    });
                }
            }
        }
    }
    None
}

struct Profile {
    title: Clause,
    clauses: Vec<Clause>,
    /// Stems of title and text, numbers included, for near duplicates.
    bag: BTreeSet<String>,
    norm: String,
    comparisons: [String; 2],
}

fn profile(e: &Entry) -> Profile {
    let clauses: Vec<Clause> = sentences(&e.text).iter().map(|s| clause(s)).collect();
    let title = clause(&e.title);
    let bag = clauses
        .iter()
        .chain([&title])
        .flat_map(|c| {
            c.content
                .iter()
                .cloned()
                .chain(c.numbers.iter().map(|n| n.value.clone()))
        })
        .collect();
    Profile {
        title,
        clauses,
        bag,
        norm: normalized(&e.text),
        // Word normalization drops Luau comparisons. A changed operator
        // rules out a copy without assuming the two expressions conflict.
        comparisons: [&e.title, &e.text].map(|s| {
            s.chars()
                .filter(|&c| matches!(c, '<' | '>' | '=' | '~'))
                .collect()
        }),
    }
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    let shared = a.intersection(b).count();
    let union = a.len() + b.len() - shared;
    if union == 0 {
        0.0
    } else {
        shared as f64 / union as f64
    }
}

fn conflict(a: &Profile, b: &Profile, opposites: &[(String, String)]) -> Option<Signal> {
    // Shared text and headings cannot establish a disagreement. Comparing
    // them against individual clauses can invent one, e.g. "Doors" vs
    // "Do not open doors" when both notes use that heading.
    if a.norm == b.norm {
        return compare(&a.title, &b.title, opposites);
    }
    let mut best: Option<Signal> = None;
    let titles_differ = a.title.raw != b.title.raw;
    for x in a.clauses.iter().chain(titles_differ.then_some(&a.title)) {
        for y in b.clauses.iter().chain(titles_differ.then_some(&b.title)) {
            // Every conflict requires at least one shared subject word.
            if x.content.is_disjoint(&y.content) {
                continue;
            }
            if let Some(s) = compare(x, y, opposites) {
                if s.confidence == "high" {
                    return Some(s);
                }
                best.get_or_insert(s);
            }
        }
    }
    best
}

/// Best entry to keep: most net helpful votes, then most links, then newest, then id.
fn keeper<'a>(members: &[&'a Entry]) -> &'a Entry {
    members
        .iter()
        .copied()
        .max_by(|a, b| {
            let score = |e: &Entry| e.helpful as i64 - e.unhelpful as i64;
            score(a)
                .cmp(&score(b))
                .then(a.links.len().cmp(&b.links.len()))
                .then_with(|| a.updated_at().cmp(&b.updated_at()))
                .then(b.id.cmp(&a.id))
        })
        .unwrap()
}

fn cluster_view(members: &[&Entry], exact: bool) -> Value {
    let keep = keeper(members);
    let scopes: BTreeSet<&str> = members.iter().map(|e| e.scope.as_str()).collect();
    let kinds: BTreeSet<&str> = members.iter().map(|e| e.kind.as_str()).collect();
    let advice = format!(
        "Keep {} if it is still accurate. Compare the originals, their tags, links and sources before changing either entry.",
        keep.id
    );
    json!({
        "match": if exact {"exact"} else {"near"},
        "ids": members.iter().map(|e| &e.id).collect::<Vec<_>>(),
        "titles": members.iter().map(|e| &e.title).collect::<Vec<_>>(),
        "scopes": scopes,
        "kinds": kinds,
        "keep": keep.id,
        "advice": advice,

    })
}

fn age_days(e: &Entry) -> Option<i64> {
    let updated = e.updated_at()?;
    Some((chrono::Utc::now() - updated.with_timezone(&chrono::Utc)).num_days())
}

/// Review a list of entries. `root` is the project root used for source fingerprints.
pub fn report(entries: &[Entry], root: &Path, warnings: Vec<String>) -> Value {
    let opposites = opposite_stems();
    let profiles: Vec<Profile> = entries.iter().map(profile).collect();
    let mut conflicts = vec![];
    let mut clusters: Vec<Vec<usize>> = vec![];
    let mut similar = 0;
    for j in 0..entries.len() {
        let mut matches = vec![false; j];
        for i in 0..j {
            let (a, b) = (&entries[i], &entries[j]);
            let (pa, pb) = (&profiles[i], &profiles[j]);
            let likeness = jaccard(&pa.bag, &pb.bag);
            if likeness == 0.0 && pa.norm != pb.norm {
                continue;
            }
            if let Some(s) = conflict(pa, pb, &opposites) {
                let linked = a.links.contains(&b.id) || b.links.contains(&a.id);
                conflicts.push(json!({
                    "ids": [a.id, b.id],
                    "titles": [a.title, b.title],
                    "scopes": [a.scope, b.scope],
                    "type": s.kind,
                    "confidence": if linked {"low"} else {s.confidence},
                    "reason": s.reason,
                    "subject": s.subject,
                    "evidence": s.evidence,
                    "linked": linked,
                    "advice": if a.scope != b.scope {
                        "Verify each memory in its own scope. Both may apply in different contexts. Keep personal notes out of shared summaries."
                    } else if linked {
                        "These memories are linked, which may mean one supersedes the other. Confirm and update the outdated text."
                    } else {
                        "Check both against the current scripts and tests, then update or delete the outdated one, or link them when both hold in different situations."
                    },
                }));
            } else if a.scope == b.scope
                && pa.comparisons == pb.comparisons
                && ((!pa.norm.is_empty() && pa.norm == pb.norm)
                    || (likeness >= 0.8 && pa.bag.len().min(pb.bag.len()) >= 3))
            {
                matches[i] = true;
            } else if likeness >= 0.3 {
                similar += 1;
            }
        }
        // Similarity isn't transitive. A third, less specific note must
        // never pull a conflicting pair into the same group.
        if let Some(cluster) = clusters.iter_mut().find(|c| c.iter().all(|&i| matches[i])) {
            cluster.push(j);
        } else {
            clusters.push(vec![j]);
        }
    }
    let duplicates: Vec<Value> = clusters
        .iter()
        .filter(|m| m.len() > 1)
        .map(|m| {
            let exact = m.iter().all(|&i| profiles[i].norm == profiles[m[0]].norm);
            let members: Vec<&Entry> = m.iter().map(|&i| &entries[i]).collect();
            cluster_view(&members, exact)
        })
        .collect();
    let mut stale = vec![];
    for e in entries {
        let status = e.status(root);
        let old = age_days(e)
            .filter(|d| *d >= STALE_DAYS && matches!(e.kind.as_str(), "handoff" | "task"));
        let reason = match (status, old) {
            ("changed", _) => format!(
                "Linked file {} changed since this was saved",
                e.path.as_deref().unwrap_or("")
            ),
            ("unavailable", _) => {
                format!(
                    "Linked file {} is unavailable",
                    e.path.as_deref().unwrap_or("")
                )
            }
            (_, Some(days)) => format!("Open {} untouched for {days} days", e.kind),
            _ => continue,
        };
        stale.push(json!({"id": e.id, "title": e.title, "source_status": status, "reason": reason,
            "advice": "Verify the note. For linked sources, pass --path on update to refresh the fingerprint."}));
    }
    let present: HashSet<&str> = entries.iter().map(|e| e.id.as_str()).collect();
    let dangling: Vec<Value> = entries
        .iter()
        .flat_map(|e| {
            e.links
                .iter()
                .filter(|l| !present.contains(l.as_str()))
                .map(move |l| {
                    json!({"id": e.id, "missing": l,
                    "advice": format!("braindead unlink --id {} --other {l}", e.id)})
                })
        })
        .collect();
    // Dangling links are reported structurally; keep the remaining store warnings.
    let warnings: Vec<String> = warnings
        .into_iter()
        .filter(|w| !w.starts_with("Dangling link"))
        .collect();
    json!({
        "conflicts": conflicts,
        "duplicates": duplicates,
        "stale": stale,
        "dangling": dangling,
        "warnings": warnings,
        "summary": {
            "entries": entries.len(),
            "conflicts": conflicts.len(),
            "duplicate_clusters": duplicates.len(),
            "similar_pairs": similar,
            "stale": stale.len(),
            "dangling": dangling.len(),
        },
        "offline": true,
    })
}

/// `braindead review [--scope ...]`: read-only analysis of the store.
pub fn analyze(store: &Store, scope: Option<&str>) -> Result<Value> {
    let (entries, warnings) = store.all(scope)?;
    Ok(report(&entries, &store.root, warnings))
}

// Keep operators, case, and evidence distinct. Never suppress a linked record:
// the same path can refer to multiple revisions of a script.
fn copies(entries: &[Entry]) -> Vec<Vec<&Entry>> {
    let mut groups = HashMap::new();
    for e in entries.iter().filter(|e| e.path.is_none()) {
        let key = (
            &e.scope,
            &e.kind,
            &e.title,
            e.text.trim_end_matches('.').trim_end(),
            &e.tags,
        );
        groups.entry(key).or_insert_with(Vec::new).push(e);
    }
    groups.into_values().filter(|g| g.len() > 1).collect()
}

pub fn unique(entries: &mut Vec<Entry>) -> usize {
    let before = entries.len();
    let mut hidden = HashSet::new();
    for group in copies(entries) {
        let keep = &keeper(&group).id;
        hidden.extend(group.iter().filter(|e| &e.id != keep).map(|e| e.id.clone()));
    }
    entries.retain(|e| !hidden.contains(&e.id));
    before - entries.len()
}

pub fn consolidate(store: &Store) -> Result<Value> {
    let (entries, warnings) = store.all(None)?;
    let groups = copies(&entries);
    let mut clusters: Vec<Value> = groups
        .iter()
        .filter(|m| m.len() > 1)
        .map(|m| {
            let mut v = cluster_view(m, true);
            v["hidden_in_recall"] = json!(m.len() - 1);
            v
        })
        .collect();
    clusters.sort_by(|a, b| a["keep"].as_str().cmp(&b["keep"].as_str()));
    let hidden: u64 = clusters
        .iter()
        .filter_map(|c| c["hidden_in_recall"].as_u64())
        .sum();
    Ok(json!({
        "strategy": "recall-dedup",


        "changed": 0,
        "clusters": clusters,
        "hidden_in_recall": hidden,
        "note": "Search and context group matching unlinked notes within one scope. List and get still expose every original. Review also finds similar entries.",
        "warnings": warnings,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, kind: &str, title: &str, text: &str) -> Entry {
        let scope = match &id[..1] {
            "p" => "project",
            "l" => "private",
            _ => "global",
        };
        serde_json::from_value(json!({
            "schema": 1, "id": id, "scope": scope, "kind": kind, "title": title, "text": text,
            "tags": [], "created": "2026-12-01T00:00:00Z", "updated": "2026-12-01T00:00:00Z"
        }))
        .unwrap()
    }

    fn id(n: u8) -> String {
        format!("p-{n:016x}")
    }

    fn review(texts: &[&str]) -> Value {
        let entries: Vec<Entry> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| entry(&id(i as u8 + 1), "knowledge", "note", t))
            .collect();
        report(&entries, Path::new("."), vec![])
    }

    fn kinds(v: &Value) -> Vec<String> {
        v["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["type"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn negation_english_and_german() {
        let v = review(&[
            "Streaming is enabled for the lobby map.",
            "Streaming is not enabled for the lobby map.",
        ]);
        assert_eq!(kinds(&v), ["negation"]);
        assert!(
            v["conflicts"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("enabled, lobby, map, streaming")
        );
        let v = review(&[
            "Der Server speichert Coins beim Verlassen.",
            "Der Server speichert keine Coins beim Verlassen.",
        ]);
        assert_eq!(kinds(&v), ["negation"]);
        let v = review(&[
            "Players don't keep coins after a reset.",
            "Players keep coins after a reset.",
        ]);
        assert_eq!(kinds(&v), ["negation"]);
    }

    #[test]
    fn numeric_disagreement_but_not_units() {
        let v = review(&[
            "Max players per server is 8.",
            "Max players per server is 12.",
        ]);
        assert_eq!(kinds(&v), ["numeric"]);
        assert!(
            v["conflicts"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("8 versus 12")
        );
        let v = review(&[
            "Autosave timeout is 5 seconds.",
            "Autosave timeout is 5000 ms.",
        ]);
        assert!(kinds(&v).is_empty());
        let v = review(&["Shop uses DataStore version 2.", "Pets have 4 slots."]);
        assert!(kinds(&v).is_empty());
    }

    #[test]
    fn numeric_conflicts_keep_signs_and_large_identifiers() {
        for texts in [
            ["Wind speed is 10.", "Wind speed is -10."],
            ["Asset id 9007199254740992", "Asset id 9007199254740993"],
        ] {
            let v = review(&texts);
            assert_eq!(kinds(&v), ["numeric"]);
            assert_eq!(v["summary"]["duplicate_clusters"], 0);
        }
        assert!(same_value("-01.20", "-1.2"));
        assert!(same_value("-0", "0.00"));
        assert!(!same_value("1.2.0", "1.2"));
    }

    #[test]
    fn changed_comparisons_are_not_copies() {
        let v = review(&["Enabled when zoom == 0.", "Enabled when zoom ~= 0."]);
        assert_eq!(v["summary"]["duplicate_clusters"], 0);
        assert!(kinds(&v).is_empty());
    }

    #[test]
    fn opposites_and_double_negation() {
        let v = review(&[
            "Enable StreamingEnabled on the race map.",
            "Disable StreamingEnabled on the race map.",
        ]);
        assert_eq!(kinds(&v), ["opposite"]);
        let v = review(&[
            "Die Kollision ist aktiviert im Lobby Level.",
            "Die Kollision ist deaktiviert im Lobby Level.",
        ]);
        assert_eq!(kinds(&v), ["opposite"]);
        let v = review(&[
            "Do not disable collisions on doors.",
            "Enable collisions on doors.",
        ]);
        assert!(kinds(&v).is_empty());
    }

    #[test]
    fn unrelated_and_similar_are_not_conflicts() {
        let v = review(&[
            "Coins are saved on leave.",
            "The lobby music is not looping.",
        ]);
        assert!(kinds(&v).is_empty());
        assert!(v["duplicates"].as_array().unwrap().is_empty());
    }

    #[test]
    fn duplicates_cluster_with_advice() {
        let v = review(&[
            "Save coins in ProfileStore on leave.",
            "save coins in profilestore, on leave",
            "Coins: save in ProfileStore on leave!",
            "Pets need a separate DataStore key.",
        ]);
        let d = v["duplicates"].as_array().unwrap();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0]["ids"].as_array().unwrap().len(), 3);
        assert_eq!(d[0]["match"], "near");
        assert!(d[0]["advice"].as_str().unwrap().starts_with("Keep"));
        assert!(kinds(&v).is_empty());
    }

    #[test]
    fn equal_bodies_do_not_hide_opposite_titles_or_conflict_with_themselves() {
        let body = "Enable gate in the lobby. Disable gate in the arena.";
        let entries = [
            entry(&id(1), "rule", "Enable gate", body),
            entry(&id(2), "rule", "Disable gate", body),
            entry(&id(3), "rule", "Enable gate!", body),
        ];
        let v = report(&entries, Path::new("."), vec![]);
        assert_eq!(kinds(&v), ["opposite", "opposite"]);
        assert_eq!(
            v["conflicts"][0]["evidence"],
            json!(["Enable gate", "Disable gate"])
        );
        assert_eq!(v["duplicates"][0]["ids"], json!([id(1), id(3)]));
    }

    #[test]
    fn repeated_heading_does_not_negate_the_body() {
        let entries = [
            entry(&id(1), "rule", "Doors", "Do not open doors."),
            entry(&id(2), "rule", "Doors", "Do not open doors automatically."),
        ];
        let v = report(&entries, Path::new("."), vec![]);
        assert!(kinds(&v).is_empty());
    }

    #[test]
    fn near_copy_cannot_bridge_two_conflicting_values() {
        let v = review(&[
            "Race map max players 12",
            "Race map max players",
            "Race map max players 8",
        ]);
        assert_eq!(kinds(&v), ["numeric"]);
        assert_eq!(v["conflicts"][0]["ids"], json!([id(1), id(3)]));
        assert_eq!(v["summary"]["duplicate_clusters"], 1);
        assert_eq!(v["duplicates"][0]["ids"], json!([id(1), id(2)]));
    }

    #[test]
    fn review_keeps_copies_in_separate_scopes() {
        let mut entries = vec![
            entry(&id(1), "rule", "Routing", "Keep routing local."),
            entry(
                "l-0000000000000002",
                "rule",
                "Routing",
                "Keep routing local.",
            ),
            entry(
                "g-0000000000000003",
                "rule",
                "Routing",
                "Keep routing local.",
            ),
            entry(&id(4), "rule", "Routing", "Keep routing local"),
        ];
        let v = report(&entries, Path::new("."), vec![]);
        assert_eq!(v["summary"]["duplicate_clusters"], 1);
        assert_eq!(v["duplicates"][0]["ids"], json!([id(1), id(4)]));
        assert_eq!(v["duplicates"][0]["scopes"], json!(["project"]));
        assert_eq!(unique(&mut entries), 1);

        entries[1].text = "Do not keep routing local.".into();
        let v = report(&entries, Path::new("."), vec![]);
        assert_eq!(v["conflicts"][0]["scopes"], json!(["project", "private"]));
        assert!(
            v["conflicts"][0]["advice"]
                .as_str()
                .unwrap()
                .contains("own scope")
        );
    }

    #[test]
    fn stale_after_ninety_full_days_only_for_tasks_and_handoffs() {
        let now = chrono::Utc::now();
        let mut entries = [
            entry(&id(1), "task", "Task", "Check pricing"),
            entry(&id(2), "handoff", "Next", "Verify shop"),
            entry(&id(3), "rule", "Rule", "Use receipts"),
            entry(&id(4), "task", "Newer", "Check lobby"),
        ];
        for e in &mut entries {
            e.updated = (now - chrono::Duration::days(90)).to_rfc3339();
        }
        entries[3].updated = (now - chrono::Duration::days(89)).to_rfc3339();
        let v = report(&entries, Path::new("."), vec![]);
        assert_eq!(v["summary"]["stale"], 2);
        assert_eq!(v["stale"][0]["id"], id(1));
        assert_eq!(v["stale"][1]["id"], id(2));
    }

    #[test]
    fn unique_keeps_first_exact_copy_per_kind() {
        let mut list = vec![
            entry(&id(1), "fix", "a", "Retry the receipt once."),
            entry(&id(2), "fix", "a", "Retry the receipt once"),
            entry(&id(3), "rule", "c", "Retry the receipt once."),
            entry(&id(4), "fix", "d", "Retry the receipt twice."),
        ];
        assert_eq!(unique(&mut list), 1);
        let ids: Vec<_> = list.iter().map(|e| e.id.clone()).collect();
        assert_eq!(ids, [id(1), id(3), id(4)]);
    }

    #[test]
    fn dangling_links_are_structured() {
        let mut a = entry(&id(1), "fix", "a", "One");
        a.links.push(id(9));
        let v = report(
            &[a],
            Path::new("."),
            vec![format!("Dangling link from {} to {}", id(1), id(9))],
        );
        assert_eq!(v["dangling"][0]["missing"], id(9));
        assert!(v["warnings"].as_array().unwrap().is_empty());
    }
}
