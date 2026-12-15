//! Task brief from the current index and stored notes. No source body is returned.
//!
//! The budget is a hard ceiling, not a target. Weak evidence is left out
//! instead of padding the brief: a focused query yields the few notes and
//! files that actually match, with complete core statements, so the reader
//! rarely needs a follow-up lookup.
use super::{
    graph::{Edge, confidence_rank},
    index::{Index, Source},
    luau::Symbol,
};
use crate::{
    Args,
    recall::{self, generic},
    store::{Entry, Store},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Runtime and test adapters supply compact, already scoped observations.
/// Never put a raw transcript or a player identifier in these fields.
pub(super) struct Observation<'a> {
    pub reference: &'a str,
    pub status: &'a str,
    pub summary: &'a str,
}

/// Cut at a sentence end, else at a word end, so a kept statement stays whole.
/// Returns the text and whether anything was cut.
fn core(text: &str, bytes: usize) -> (String, bool) {
    let text = text.trim();
    if text.len() <= bytes {
        return (text.to_owned(), false);
    }
    let mut end = bytes.saturating_sub(3);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let head = &text[..end];
    let sentence = head
        .char_indices()
        .filter(|&(i, c)| {
            matches!(c, '.' | '!' | '?' | ';' | '\n')
                && text[i + c.len_utf8()..].starts_with(char::is_whitespace)
        })
        .map(|(i, c)| i + c.len_utf8())
        .next_back();
    let cut = match sentence {
        Some(i) if i * 2 >= end => i,
        _ => head
            .rfind(char::is_whitespace)
            .filter(|&i| i * 3 >= end * 2)
            .unwrap_or(end),
    };
    (format!("{}…", text[..cut].trim_end()), true)
}

fn clip(text: &str, bytes: usize) -> String {
    core(text, bytes).0
}

// Bytes kept back for the follow-up hints, returned before they are added.
const NEXT_RESERVE: usize = 180;

// Reserve the longest possible metadata first. Every insertion is measured
// after JSON escaping, so a quote, a control character or an emoji cannot
// make the final compact representation exceed the caller's byte limit.
struct Pack {
    body: Value,
    left: usize,
    reserve: usize,
    partial: bool,
}

impl Pack {
    fn new(budget: usize) -> Result<Self> {
        ensure!(
            (128..=16_000).contains(&budget),
            "Use a budget between 128 and 16000"
        );
        let body = json!({
            "budget":budget,"estimated_tokens":budget,"partial":false,
            "files":[],"memories":[],"tests":[],"graph":[],"warnings":[],"next":[]
        });
        let left = (budget * 3).saturating_sub(serde_json::to_vec(&body)?.len());
        let reserve = NEXT_RESERVE.min(left / 4);
        Ok(Self {
            left: left - reserve,
            reserve,
            body,
            partial: false,
        })
    }

    /// Push the full item, else its compact form. Returns whether one fit.
    fn push(&mut self, section: &str, full: Value, compact: Option<Value>) -> Result<bool> {
        let list = self.body[section]
            .as_array_mut()
            .context("Unknown brief section")?;
        for item in std::iter::once(full).chain(compact) {
            let cost = serde_json::to_vec(&item)?.len() + usize::from(!list.is_empty());
            if cost <= self.left {
                self.left -= cost;
                list.push(item);
                return Ok(true);
            }
            self.partial = true;
        }
        Ok(false)
    }

    fn finish(mut self, hints: Vec<String>) -> Result<Value> {
        self.left += self.reserve;
        self.body["partial"] = json!(self.partial);
        if self.partial {
            // Don't spend the rest of the response echoing a long user
            // query. A clipped query would silently change a follow-up.
            for hint in hints {
                if hint.len() <= NEXT_RESERVE {
                    self.push("next", json!(hint), None)?;
                }
            }
        }
        if self.body["next"].as_array().is_none_or(Vec::is_empty) {
            if self.partial {
                self.push("next", json!("increase budget or limit"), None)?;
            } else {
                self.body.as_object_mut().unwrap().remove("next");
            }
        }
        // The estimate itself can shrink by a digit at e.g. 1000 -> 999.
        loop {
            let estimate = serde_json::to_vec(&self.body)?.len().div_ceil(3);
            if self.body["estimated_tokens"] == estimate {
                break;
            }
            self.body["estimated_tokens"] = json!(estimate);
        }
        Ok(self.body)
    }
}

struct Query {
    terms: BTreeSet<String>,
    exact: String,
    words: Vec<Word>,
    has_identifier: bool,
    has_concept: bool,
    question: bool,
}

/// Compact search and task briefs use the same evidence check, evaluated
/// against the full note before paging or producing a clipped excerpt.
pub(crate) fn task_matcher(raw: &str) -> Result<impl Fn(&Entry) -> bool + use<>> {
    ensure!(raw.len() <= 1024, "Query too long");
    let task = Query::new(raw);
    Ok(move |e: &crate::store::Entry| {
        task.supported_by(&e.title, e.path.as_deref(), &e.tags, &e.kind, &e.text)
    })
}

struct Word {
    key: String,
    signals: BTreeSet<String>,
    identifier: bool,
}

fn broad(term: &str) -> bool {
    term.strip_prefix('@').is_some_and(recall::broad_concept)
}

impl Word {
    // A broad API tag such as DataStore is useful evidence, but many
    // unrelated notes can share it. A more specific name can stand alone.
    fn distinctive_id(&self) -> bool {
        self.identifier
            && (self.signals.len() == 1 || self.signals.iter().any(|s| s != &self.key && !broad(s)))
    }
}

impl Query {
    fn new(raw: &str) -> Self {
        // Keep phrase aliases, then let recall expand each identifier in
        // isolation. A known API stays intact even in a longer question.
        let exact = raw.trim().to_lowercase();
        let mut terms = recall::signals(&exact);
        // Count evidence per typed word. A single identifier can contribute
        // several fragments and aliases, but still only answers one part.
        let mut seen = HashSet::new();
        let mut words = Vec::new();
        for word in raw.split(|c: char| !c.is_alphanumeric()) {
            let key = word.to_lowercase();
            if !terms.contains(&key) || !seen.insert(key.clone()) {
                continue;
            }
            let identifier = word.chars().any(char::is_lowercase)
                && word.chars().skip(1).any(char::is_uppercase);
            let signals = recall::signals(word);
            terms.extend(signals.iter().cloned());
            words.push(Word {
                key,
                signals,
                identifier,
            });
        }
        Self {
            question: raw.contains('?')
                || exact.split_whitespace().next().is_some_and(|w| {
                    matches!(
                        w,
                        "wann"
                            | "wie"
                            | "wo"
                            | "warum"
                            | "wieso"
                            | "was"
                            | "welche"
                            | "when"
                            | "how"
                            | "where"
                            | "why"
                            | "what"
                            | "which"
                    )
                }),
            has_concept: terms.iter().any(|term| term.starts_with('@')),
            terms,
            exact,
            has_identifier: words.iter().any(|w| w.identifier),
            words,
        }
    }

    fn supported_by(
        &self,
        title: &str,
        path: Option<&str>,
        tags: &[String],
        kind: &str,
        text: &str,
    ) -> bool {
        if self.words.len() < 3 && !self.has_identifier {
            return true;
        }
        let mut signals = recall::signals(title);
        if let Some(path) = path {
            signals.extend(recall::signals(path));
        }
        for tag in tags {
            signals.extend(recall::signals(tag));
        }
        let anchored = self.terms.intersection(&signals).any(|s| !generic(s));
        // An explicitly named API in the title, path or tags is a focus in
        // its own right. For a body-only mention the query must lead with it.
        if self
            .words
            .iter()
            .any(|w| w.distinctive_id() && signals.contains(&w.key))
        {
            return true;
        }
        // A translation or a spaced identifier may have no literal overlap
        // at all. Preserve a specific concept in the heading in that case.
        // A literal and its own concept still count as just one word.
        let translated = !self.has_identifier
            && self
                .terms
                .intersection(&signals)
                .any(|s| s.starts_with('@') && !broad(s));
        // A spaced API (e.g. "collection service") can supply a concept
        // absent from every individual word.
        let phrase_match = self.terms.intersection(&signals).any(|s| {
            s.starts_with('@') && !broad(s) && self.words.iter().all(|w| !w.signals.contains(s))
        });
        signals.extend(recall::signals(kind));
        signals.extend(recall::signals(text));
        let first = &self.words[0];
        if self.words.len() == 1 {
            return signals.contains(&first.key)
                || self
                    .terms
                    .intersection(&signals)
                    .any(|s| s.starts_with('@') && !broad(s));
        }
        if self
            .words
            .iter()
            .find(|w| !generic(&w.key))
            .is_some_and(|w| w.distinctive_id() && signals.contains(&w.key))
        {
            return true;
        }
        if !self
            .terms
            .intersection(&signals)
            .any(|s| !generic(s) && !broad(s))
        {
            return false;
        }
        if self.words.len() == 2 {
            return true;
        }
        if translated
            && (self.question
                || phrase_match
                || self
                    .terms
                    .intersection(&signals)
                    .all(|s| s.starts_with('@')))
        {
            return true;
        }
        // Require independent support. In longer searches two incidental
        // body mentions alone are weaker than a match in the note metadata.
        let required = if anchored || self.words.len() == 3 {
            2
        } else {
            3
        };
        // Count literal words first. An alias cannot reuse the same signal
        // as a literal or another alias, regardless of query order.
        let mut used = HashSet::<&String>::new();
        let mut count = 0;
        for literal in [true, false] {
            for word in &self.words {
                if signals.contains(&word.key) != literal
                    || word.signals.is_disjoint(&signals)
                    || !literal && word.signals.iter().any(|s| used.contains(s))
                {
                    continue;
                }
                used.extend(word.signals.intersection(&signals));
                count += 1;
                if count == required {
                    return true;
                }
            }
        }
        // A regular plural can corroborate an independent literal anchor.
        // It must not count twice alongside its singular or an alias thereof.
        if anchored && count + 1 == required {
            for word in &self.words {
                if let Some(stem) = word.key.strip_suffix('s')
                    && stem.len() >= 4
                    && !stem.ends_with('s')
                    && !generic(stem)
                    && !signals.contains(&word.key)
                    && let Some(literal) = signals.get(stem)
                    && !used.contains(literal)
                    && !word.signals.iter().any(|s| used.contains(s))
                {
                    return true;
                }
            }
        }
        false
    }

    fn mentions(&self, name: &str) -> bool {
        let lower = name.to_lowercase();
        self.exact.match_indices(&lower).any(|(i, _)| {
            let free = |c: Option<char>| !c.is_some_and(|c| c.is_alphanumeric() || c == '_');
            free(self.exact[..i].chars().next_back())
                && free(self.exact[i + lower.len()..].chars().next())
        })
    }

    fn score(&self, text: &str) -> usize {
        self.score_field(text, false)
    }

    fn score_field(&self, text: &str, folder_only: bool) -> usize {
        if self.exact.is_empty() {
            return 0;
        }
        let lower = text.to_lowercase();
        let exact = usize::from(lower == self.exact) * 30;
        // Literal word/identifier signals are always substrings of an
        // ASCII candidate. Concept matches must still run full expansion.
        if exact == 0
            && !self.has_concept
            && text.is_ascii()
            && !self.terms.iter().any(|term| lower.contains(term))
        {
            return 0;
        }
        let fields = recall::signals(text);
        if folder_only && !self.exact.contains(['/', '\\']) {
            // A district or subsystem name alone would surface every file
            // below it, even for an unrelated task. Count typed terms, not
            // separate fragments of one identifier or its aliases.
            let terms = self.words.iter().filter(|w| !generic(&w.key));
            if terms.clone().nth(1).is_some()
                && !terms
                    .clone()
                    .any(|w| w.distinctive_id() && fields.contains(&w.key))
                && terms
                    .filter(|w| !w.signals.is_disjoint(&fields))
                    .nth(1)
                    .is_none()
            {
                return 0;
            }
        }
        let matched = self.terms.intersection(&fields);
        if exact == 0
            && self.words.len() > 1
            && matched
                .clone()
                .all(|w| generic(w) || self.has_identifier && broad(w))
        {
            return 0;
        }
        exact
            + matched
                .map(|w| if w.starts_with('@') { 2 } else { 7 })
                .sum::<usize>()
    }
}

/// Section sizes. The defaults keep a typical brief at a few hundred tokens;
/// an explicit limit asks for more.
struct Caps {
    memories: usize,
    tests: usize,
    files: usize,
    graph: usize,
    warnings: usize,
}

impl Caps {
    fn new(limit: Option<usize>) -> Self {
        match limit {
            None => Self {
                memories: 3,
                tests: 2,
                files: 2,
                graph: 1,
                warnings: 2,
            },
            Some(n) => Self {
                memories: n,
                tests: n,
                files: n,
                graph: n,
                warnings: n.min(4),
            },
        }
    }
}

// The best note may carry more text than later ones.
const NOTE_BYTES: [usize; 3] = [520, 420, 320];
const NOTE_COMPACT: usize = 150;
// A weaker hit than this is noise: one broad concept or a stray word.
const MIN_NOTE_SCORE: i64 = 50;
const MIN_FILE_SCORE: usize = 14;

fn is_test(path: &str) -> bool {
    path.to_ascii_lowercase().split(['/', '.']).any(|s| {
        matches!(
            s,
            "spec" | "specs" | "test" | "tests" | "playtest" | "playtests"
        )
    })
}

fn direction(action: &str) -> Option<&'static str> {
    match action {
        "FireServer" | "InvokeServer" | "OnServerEvent" | "OnServerInvoke" => {
            Some("client->server")
        }
        "FireClient" | "FireAllClients" | "InvokeClient" | "OnClientEvent" | "OnClientInvoke" => {
            Some("server->client")
        }
        _ => None,
    }
}

fn remote_score(q: &Query, r: &super::luau::Remote) -> usize {
    q.score(&r.name) + q.score(&r.action) + q.score(&r.class)
}

fn relevance<'a>(
    file: &'a Source,
    q: &Query,
    scores: &mut HashMap<&'a str, usize>,
    rule_answers_task: bool,
) -> usize {
    // Modules often repeat the same declarations, remote APIs and imports.
    // Keep a bounded, per-query cache of borrowed names, never file paths.
    let mut score = |name: &'a str| {
        if let Some(&v) = scores.get(name) {
            return v;
        }
        let value = q.score(name);
        if scores.len() < 16_384 {
            scores.insert(name, value);
        }
        value
    };
    let symbols = file.facts.symbols.iter().map(|s| score(&s.name)).max();
    let remotes = file
        .facts
        .remotes
        .iter()
        .map(|r| score(&r.name) + score(&r.action) + score(&r.class))
        .max();
    let imports = file.facts.requires.iter().map(|r| score(&r.expr)).max();
    let code = 4 * symbols.max(remotes).unwrap_or_default() + imports.unwrap_or_default();
    if q.words.len() > 1
        && let Some((dir, leaf)) = file.path.rsplit_once('/')
    {
        let leaf_match = score(leaf);
        if code == 0 && leaf_match == 0 {
            if rule_answers_task && !is_test(&file.path) && file.facts.diagnostics.is_empty() {
                return 0;
            }
            return 3 * q.score_field(&file.path, true);
        }
        // A folder name repeated in a module prefix and its method owner
        // still represents a single clue. Keep whole names and independent
        // member, import and remote evidence.
        let stem = leaf.split('.').next().unwrap_or(leaf);
        if leaf_match > 0
            && remotes.unwrap_or_default() == 0
            && imports.unwrap_or_default() == 0
            && !q.mentions(stem)
            && dir.split('/').any(|part| {
                q.words.iter().any(|w| {
                    !generic(&w.key)
                        && part.eq_ignore_ascii_case(&w.key)
                        && stem.to_lowercase().contains(&w.key)
                })
            })
            && q.score_field(&file.path, true) == 0
            && !file.facts.symbols.iter().any(|s| {
                let member = s.name.rsplit(['.', ':']).next().unwrap_or(&s.name);
                s.kind != "module" && member != stem && score(member) > 0
            })
        {
            return 0;
        }
    }
    3 * q.score(&file.path) + code
}

fn public(kind: &str) -> bool {
    !kind.starts_with("local")
}

/// How a file is shown. `Hit` matched the task, `Target` is the requested
/// path, `Neighbor` is only reachable over one graph edge.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Target,
    Hit,
    Neighbor,
    Diagnostic,
}

// A named method takes precedence over its module and siblings that
// matched only the module name. Compare Luau owners case-sensitively.
fn focus_members(symbols: &mut Vec<(usize, &Symbol)>, q: &Query) {
    let mut focused = HashSet::new();
    let mut owner_only = HashMap::new();
    for (_, symbol) in symbols.iter() {
        let name = symbol.name.as_str();
        let Some((owner, _)) = name.rsplit_once(['.', ':']) else {
            continue;
        };
        // Use the same full-name signals as score(). Parsing the member
        // alone can discard API fragments such as Receipt in ProcessReceipt.
        let full = recall::signals(name);
        let prefix = recall::signals(owner);
        let mut extra = full
            .intersection(&q.terms)
            .filter(|s| !prefix.contains(*s))
            .peekable();
        if q.mentions(name) {
            focused.insert(owner);
        } else if extra.peek().is_none() {
            owner_only.insert(name, owner);
        } else if extra.any(|s| !s.starts_with('@') && !generic(s)) {
            // Alias matches are worth keeping, but cannot hide other symbols.
            focused.insert(owner);
        }
    }
    symbols.retain(|(_, s)| {
        let name = s.name.as_str();
        !(s.kind == "module" && focused.contains(name)
            || owner_only
                .get(name)
                .is_some_and(|owner| focused.contains(owner)))
    });
}

// Only matched names carry lines. A file without a matching anchor gets no
// line, so nobody opens it at an arbitrary place.
fn code_row(
    file: &Source,
    q: &Query,
    role: Role,
    cap: usize,
    covered: &HashSet<(&str, &str)>,
) -> (Value, Value) {
    let facts = &file.facts;
    let mut row = json!({"path":file.path,"side":file.side});
    if is_test(&file.path) {
        row["test"] = json!(true);
    }
    if let Some(diag) = facts.diagnostics.first() {
        row["diagnostic"] = json!(clip(diag, 120));
    }
    if matches!(role, Role::Neighbor | Role::Diagnostic) {
        return (row.clone(), row);
    }
    let mut symbols: Vec<_> = facts
        .symbols
        .iter()
        .map(|s| (q.score(&s.name), s))
        .filter(|(score, _)| *score > 0)
        .collect();
    symbols.sort_by_key(|(score, s)| (std::cmp::Reverse(*score), !public(&s.kind), s.line));
    if role == Role::Hit && symbols.len() > 1 {
        focus_members(&mut symbols, q);
    }
    let mut remotes: Vec<_> = facts
        .remotes
        .iter()
        .map(|r| (remote_score(q, r), r))
        .filter(|(score, _)| *score > 0 || role == Role::Target)
        .collect();
    remotes.sort_by_key(|(score, r)| (std::cmp::Reverse(*score), r.line));
    let mut requires: Vec<_> = facts
        .requires
        .iter()
        .filter(|r| !covered.contains(&(file.path.as_str(), r.expr.as_str())))
        .map(|r| (q.score(&r.expr), r))
        .filter(|(score, _)| *score > 0)
        .collect();
    requires.sort_by_key(|(score, r)| (std::cmp::Reverse(*score), r.line));

    let best = symbols
        .first()
        .map(|(s, x)| (*s, x.line))
        .into_iter()
        .chain(remotes.first().map(|(s, x)| (*s, x.line)))
        .chain(requires.first().map(|(s, x)| (*s, x.line)))
        .filter(|(score, _)| *score > 0)
        .max_by_key(|&(score, line)| (score, std::cmp::Reverse(line)));
    if let Some((_, line)) = best {
        row["line"] = json!(line);
    }
    let short = row.clone();
    // Two branches on one line can produce the same anchor. Count each
    // displayed location once so repeats don't crowd out later matches.
    let mut seen = HashSet::new();
    // Without a matching name, name the file's own declarations instead.
    let shown: Vec<_> = if symbols.is_empty() {
        let n = if role == Role::Target { cap } else { 2 };
        facts
            .symbols
            .iter()
            .filter(|s| public(&s.kind))
            .filter(|s| seen.insert((&s.name, &s.kind, s.line)))
            .take(n)
            .collect()
    } else {
        symbols
            .iter()
            .map(|(_, s)| *s)
            .filter(|s| seen.insert((&s.name, &s.kind, s.line)))
            .take(cap)
            .collect()
    };
    if !shown.is_empty() {
        row["symbols"] = shown
            .iter()
            .map(|s| json!({"name":s.name,"kind":s.kind,"line":s.line}))
            .collect();
    }
    if !remotes.is_empty() {
        let mut seen = HashSet::new();
        row["remotes"] = remotes
            .iter()
            .filter(|(_, r)| seen.insert((&r.name, &r.action, r.line, r.dynamic)))
            .take(cap)
            .map(|(_, r)| {
                let mut item = json!({"name":r.name,"action":r.action,"line":r.line});
                if let Some(flow) = direction(&r.action) {
                    item["direction"] = json!(flow);
                }
                if r.dynamic {
                    item["dynamic"] = json!(true);
                }
                item
            })
            .collect();
    }
    if !requires.is_empty() {
        let mut seen = HashSet::new();
        row["requires"] = requires
            .iter()
            .filter(|(_, r)| seen.insert((&r.expr, r.line, r.dynamic)))
            .take(cap)
            .map(|(_, r)| {
                let mut item = json!({"name":r.expr,"line":r.line});
                if r.dynamic {
                    item["dynamic"] = json!(true);
                }
                item
            })
            .collect();
    }
    (row, short)
}

fn stale(note: &Value) -> bool {
    matches!(
        note["source_status"].as_str(),
        Some("changed" | "unavailable")
    )
}

// Fixes, rules and test evidence decide a task more often than background.
fn kind_weight(kind: &str) -> i64 {
    match kind {
        "fix" => 135,
        "rule" => 130,
        "playtest" => 125,
        "decision" => 110,
        "knowledge" => 100,
        _ => 90,
    }
}

fn rank(note: &Value) -> i64 {
    let score = note["score"].as_i64().unwrap_or(0).max(0);
    // Recall already folds in bounded observed feedback. Prefer equally
    // supported game-specific rules to a generic cross-project match.
    let local = if note["scope"] == "global" { 0 } else { 5 };
    let ranked = score * (kind_weight(note["kind"].as_str().unwrap_or_default()) + local) / 100;
    if stale(note) { ranked * 3 / 5 } else { ranked }
}

/// Returns a full row, a compact row and whether the text was cut.
fn memory_row(note: &Value, bytes: usize, query: &str) -> (Value, Value, bool) {
    let text = note["text"].as_str().unwrap_or_default();
    let (body, cut) = core(text, bytes);
    let cut = cut || note["truncated"] == true;
    let mut row = json!({"id":note["id"],"scope":note["scope"],"kind":note["kind"],"text":body});
    let title = note["title"].as_str().unwrap_or_default().trim();
    let shown = format!("{} {}", body, note["path"].as_str().unwrap_or_default());
    if !title.is_empty()
        && !title.eq_ignore_ascii_case(query)
        && !recall::signals(title).is_subset(&recall::signals(&shown))
    {
        row["title"] = json!(clip(title, 80));
    }
    if let Some(path) = note["path"].as_str() {
        row["path"] = json!(path);
    }
    if stale(note) {
        row["source_status"] = note["source_status"].clone();
    }
    let mut short = row.clone();
    short["text"] = json!(clip(text, NOTE_COMPACT));
    short.as_object_mut().unwrap().remove("title");
    if cut {
        row["truncated"] = json!(true);
    }
    if text.len() > NOTE_COMPACT || note["truncated"] == true {
        short["truncated"] = json!(true);
    }
    (row, short, cut)
}

// Only narrow the default indexed answer when one verified local rule
// covers the whole request. An explicit search can still inspect every hit.
fn narrow_advice(query: &Query, notes: &mut Vec<&Value>, edges: &[Edge]) -> bool {
    if notes.len() < 2
        || query.has_identifier
        || needs_index(query)
        || query.exact.contains([',', ';', '&', '+'])
        || query
            .exact
            .split_whitespace()
            .any(|w| matches!(w, "and" | "or" | "plus" | "both" | "und" | "oder" | "sowie"))
    {
        return false;
    }
    let words: Vec<_> = query.words.iter().filter(|w| !generic(&w.key)).collect();
    if words.len() < 3 {
        return false;
    }
    let best = notes.iter().copied().max_by_key(|n| rank(n)).unwrap();
    let Some(path) = best["path"].as_str() else {
        return false;
    };
    if best["scope"] == "global"
        || !matches!(best["kind"].as_str(), Some("rule" | "fix" | "decision"))
        || best["source_status"] != "unchanged"
        || best["truncated"] == true
        || best["unhelpful"].as_u64().unwrap_or(0) > best["helpful"].as_u64().unwrap_or(0)
    {
        return false;
    }
    let heading = |note: &Value| {
        let mut fields = recall::signals(note["title"].as_str().unwrap_or_default());
        fields.extend(recall::signals(note["path"].as_str().unwrap_or_default()));
        for tag in note["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            fields.extend(recall::signals(tag));
        }
        fields
    };
    let literal = |fields: &BTreeSet<String>, key: &str| {
        fields.contains(key)
            || key.len() >= 4
                && (fields.contains(&format!("{key}s"))
                    || key
                        .strip_suffix('s')
                        .is_some_and(|s| s.len() >= 4 && fields.contains(s)))
    };
    let mut support = heading(best);
    if words
        .iter()
        .filter(|w| literal(&support, &w.key))
        .nth(1)
        .is_none()
    {
        return false;
    }
    support.extend(recall::signals(best["text"].as_str().unwrap_or_default()));
    if !words.iter().all(|w| literal(&support, &w.key)) {
        return false;
    }
    // A competing complete answer, even through an alias, is ambiguous.
    // Never use the first match as proof that another one is wrong.
    for other in notes.iter().copied().filter(|n| n["id"] != best["id"]) {
        let mut fields = heading(other);
        fields.extend(recall::signals(other["text"].as_str().unwrap_or_default()));
        if words
            .iter()
            .all(|w| literal(&fields, &w.key) || !w.signals.is_disjoint(&fields))
        {
            return false;
        }
    }
    let related: HashSet<_> = edges
        .iter()
        .filter_map(|edge| {
            let to = edge.to.as_deref()?;
            if edge.from == path {
                Some(to)
            } else {
                (to == path).then_some(edge.from.as_str())
            }
        })
        .collect();
    notes.retain(|n| {
        rank(n) >= rank(best)
            || n["scope"] != best["scope"]
            || n["kind"] != best["kind"]
            || n["source_status"] != "unchanged"
            || n["truncated"] == true
            || n["helpful"].as_u64().unwrap_or(0) > 0
            || n["links"].as_array().is_some_and(|links| !links.is_empty())
            || best["links"]
                .as_array()
                .is_some_and(|links| links.contains(&n["id"]))
            || n["path"]
                .as_str()
                .is_none_or(|p| p == path || related.contains(p))
    });
    notes.len() == 1
}

/// When the shortlist is full, a body-only match can crowd out a second
/// issue in the same request. Keep the top result and every direct link.
/// Only give up a redundant slot for two new, explicit heading terms.
fn cover_topics(query: &Query, path: Option<&str>, strong: &mut [&Value], cap: usize) {
    if strong.len() <= cap || cap < 2 || query.words.len() < 3 {
        return;
    }
    let mut topics: Vec<_> = strong
        .iter()
        .map(|note| {
            let mut fields = recall::signals(note["title"].as_str().unwrap_or_default());
            for tag in note["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                fields.extend(recall::signals(tag));
            }
            query
                .words
                .iter()
                .map(|w| w.key.as_str())
                .filter(|k| !generic(k) && fields.contains(*k))
                .collect::<HashSet<_>>()
        })
        .collect();
    let mut covered: HashSet<_> = topics[..cap].iter().flatten().copied().collect();
    // Replace the lowest-ranked redundant note first. A topic that
    // already appears anywhere in the shortlist is not new.
    for i in (1..cap).rev() {
        if path.is_some() && strong[i]["path"].as_str() == path {
            continue;
        }
        if topics[i]
            .iter()
            .all(|t| topics[..i].iter().any(|earlier| earlier.contains(t)))
            && let Some(j) =
                (cap..strong.len()).find(|&j| topics[j].difference(&covered).nth(1).is_some())
        {
            covered.extend(&topics[j]);
            strong.swap(i, j);
            topics.swap(i, j);
        }
    }
}

/// Pick the notes worth reading. With a query only real matches count, and
/// a hit far below the best one is dropped. Returns the picks and whether
/// more strong notes exist than the cap allows.
fn select<'a>(
    notes: &[&'a Value],
    path: Option<&str>,
    query: Option<&Query>,
    cap: usize,
) -> (Vec<&'a Value>, bool) {
    let direct = |n: &Value| path.is_some() && n["path"].as_str() == path;
    let Some(query) = query else {
        return (notes.iter().copied().take(cap).collect(), notes.len() > cap);
    };
    let mut order = notes.to_vec();
    order.sort_by_key(|n| (!direct(n), std::cmp::Reverse(rank(n))));
    let best = order.iter().map(|n| rank(n)).max().unwrap_or(0);
    let mut strong: Vec<_> = order
        .into_iter()
        .filter(|n| {
            direct(n)
                || n["score"].as_i64().unwrap_or(0) >= MIN_NOTE_SCORE
                    && (rank(n) * 100 >= best * 40
                        || n["scope"] == "global" && rank(n) * 100 >= best * 15)
        })
        .collect();
    cover_topics(query, path, &mut strong, cap);
    // Follow one link from the best note when the target also matched.
    let mut picked: Vec<_> = strong.iter().copied().take(cap).collect();
    if let Some(top) = picked.first().copied()
        && picked.len() < cap
    {
        let links: Vec<_> = top["links"].as_array().into_iter().flatten().collect();
        if let Some(linked) = notes
            .iter()
            .find(|n| links.contains(&&n["id"]) && !picked.iter().any(|p| p["id"] == n["id"]))
        {
            picked.push(*linked);
        }
    }
    let more = strong.len() > cap;
    (picked, more)
}

// A file-qualified request or a question about callers needs the full index.
// Two independent literal heading terms are a minimum for the cheaper path.
// Do not use aliases, body-only matches or a score alone to infer intent.
fn needs_index(query: &Query) -> bool {
    query.words.len() < 2
        || query.exact.contains(['/', '\\', ':'])
        || query
            .exact
            .split_whitespace()
            .any(|token| token.trim_end_matches(['.', '?', '!']).contains('.'))
        || query.words.iter().any(|w| {
            matches!(
                w.key.as_str(),
                "graph"
                    | "impact"
                    | "require"
                    | "requires"
                    | "dependency"
                    | "dependencies"
                    | "caller"
                    | "callers"
                    | "imports"
                    | "references"
                    | "architecture"
                    | "test"
                    | "tests"
                    | "playtest"
                    | "runtime"
                    | "trace"
                    | "remote"
                    | "remotes"
                    | "diagnostic"
                    | "diagnostics"
                    | "code"
                    | "implementation"
                    | "definition"
                    | "functions"
                    | "symbols"
                    | "aufrufer"
                    | "abhängigkeiten"
                    | "abhängig"
                    | "verweise"
                    | "laufzeit"
                    | "implementierung"
            )
        })
}

fn heading_matches<'q>(q: &'q Query, entry: &Entry, path: &str) -> Option<HashSet<&'q str>> {
    let title = recall::signals(&entry.title);
    let path_terms = recall::signals(path);
    let mut matched = HashSet::new();
    for word in &q.words {
        let term = word.key.as_str();
        if !generic(term) && title.contains(term) && !matches!(term, "rule" | "fix" | "repair") {
            matched.insert(term);
        }
    }
    let minimum = if q.words.len() > 5 { 3 } else { 2 };
    (matched.len() >= minimum && matched.iter().any(|s| path_terms.contains(*s))).then_some(matched)
}

/// A small, unambiguous set of local rules can supply a first answer without
/// reading every script. Check each fingerprint on the exact bytes parsed.
/// Keep the ordinary recall result for the full brief if any check fails.
pub(super) fn memory_first(
    store: &Store,
    args: &Args,
    previous: &mut Option<Value>,
) -> Result<Option<Value>> {
    ensure!(
        matches!(args.detail.as_deref(), None | Some("full")),
        "Use --detail full to request an indexed brief"
    );
    if !store.ready()
        || args.path.is_some()
        || args.detail.is_some()
        || args.limit.is_some()
        || args.rebuild == Some(true)
        || args.known.is_some()
        || args.scope.as_deref() == Some("global")
        || args.style.is_some()
        || args.area.is_some()
        || args.component.is_some()
        || args
            .kind
            .as_deref()
            .is_some_and(|k| !matches!(k, "fix" | "rule" | "decision"))
    {
        return Ok(None);
    }
    let raw = args.query.as_deref().unwrap_or_default();
    ensure!(raw.len() <= 1024, "Query too long");
    let seed = raw.trim();
    let q = Query::new(seed);
    if needs_index(&q) {
        return Ok(None);
    }
    // A runtime store may hold failure evidence for this task. Leave
    // attribution and unreadable-trace warnings to the full implementation.
    if include_observations(args)
        && !store
            .auxiliary("runtime")
            .is_ok_and(|dir| matches!(dir.try_exists(), Ok(false)))
    {
        return Ok(None);
    }
    let budget = args.budget.unwrap_or(900);
    let mut pack = Pack::new(budget)?;
    let request = recall_args(args, seed, None, true);
    let mut entries = HashMap::new();
    let cap = Caps::new(None).memories;
    let result = recall::recall_with_focus(store, "search", &request, None, |e| {
        let accepted = q.supported_by(&e.title, e.path.as_deref(), &e.tags, &e.kind, &e.text);
        if accepted && entries.len() < cap {
            entries.insert(e.id.clone(), e.clone());
        }
        accepted
    })?;
    let result = previous.insert(result);
    let Some(rows) = result["results"].as_array() else {
        return Ok(None);
    };
    if rows.is_empty()
        || rows.len() > cap
        || !result["warnings"].as_array().is_some_and(Vec::is_empty)
    {
        return Ok(None);
    }
    let notes: Vec<_> = rows.iter().collect();
    let (selected, more) = select(&notes, None, Some(&q), cap);
    if more || selected.len() != notes.len() {
        return Ok(None);
    }
    let mut targets = Vec::new();
    let mut headings = Vec::new();
    let mut parent = None;
    for note in selected {
        let Some(entry) = note["id"].as_str().and_then(|id| entries.get(id)) else {
            return Ok(None);
        };
        let Some(path) = entry.path.as_deref() else {
            return Ok(None);
        };
        if !matches!(entry.scope.as_str(), "private" | "project")
            || !matches!(entry.kind.as_str(), "rule" | "fix" | "decision")
            || entry.unhelpful > entry.helpful
            || note["source_status"] != "unchanged"
            || is_test(path)
            || entry.text.len() > pack.left
        {
            return Ok(None);
        }
        let Some(matched) = heading_matches(&q, entry, path) else {
            return Ok(None);
        };
        let group = (path.rsplit_once('/').map(|(dir, _)| dir), &entry.scope);
        if parent.replace(group).is_some_and(|prior| prior != group)
            || headings.iter().any(|other: &HashSet<&str>| {
                other.is_subset(&matched) || matched.is_subset(other) || other.is_disjoint(&matched)
            })
        {
            return Ok(None);
        }
        headings.push(matched);
        targets.push((entry, path));
    }

    // The usual source, test and graph arrays remain present, but explicitly
    // signal that this is a first stage. An explicit limit always expands it.
    pack.body["mode"] = json!("memory");
    pack.left = (budget * 3).saturating_sub(serde_json::to_vec(&pack.body)?.len() + pack.reserve);
    pack.partial = true;
    for (entry, path) in targets {
        let Ok(source) = super::index::verified_source(&store.root, path) else {
            return Ok(None);
        };
        if !entry.matches_source(&source) {
            // The file changed between recall and the verified read.
            *previous = None;
            return Ok(None);
        }
        let facts = super::luau::parse(path, &source);
        if !facts.diagnostics.is_empty() || !facts.remotes.is_empty() {
            return Ok(None);
        }
        let mut row = json!({
            "id":entry.id,"kind":entry.kind,"scope":entry.scope,"path":path,
            "source_status":"unchanged","text":entry.text
        });
        let mut covered = q.terms.clone();
        covered.extend(recall::signals(path));
        if !recall::signals(&entry.title).is_subset(&covered) {
            row["title"] = json!(entry.title);
        }
        let mut methods = facts.symbols.iter().filter(|s| {
            if s.kind == "module" || !public(&s.kind) {
                return false;
            }
            let member = s.name.rsplit(['.', ':']).next().unwrap_or(&s.name);
            q.mentions(member)
                || recall::signals(member)
                    .intersection(&q.terms)
                    .any(|w| !generic(w) && !w.starts_with('@'))
        });
        if let Some(method) = methods.next() {
            if methods.next().is_some() {
                return Ok(None);
            }
            row["symbol"] = json!(method.name);
            row["line"] = json!(method.line);
        }
        if !pack.push("memories", row, None)? {
            return Ok(None);
        }
    }
    Ok(Some(
        pack.finish(vec!["repeat brief with --detail full".into()])?,
    ))
}

pub fn run(
    store: &Store,
    idx: &Index,
    edges: &[Edge],
    args: &Args,
    budget: usize,
    previous: Option<Value>,
) -> Result<Value> {
    with_observations(store, idx, edges, args, budget, &[], previous)
}

/// Runtime observations are private playtest evidence, even when supplied
/// separately from the memory search.
pub(super) fn include_observations(args: &Args) -> bool {
    matches!(args.scope.as_deref(), None | Some("private"))
        && matches!(args.kind.as_deref(), None | Some("playtest"))
}

pub(super) fn with_observations(
    store: &Store,
    idx: &Index,
    edges: &[Edge],
    args: &Args,
    budget: usize,
    observations: &[Observation<'_>],
    previous: Option<Value>,
) -> Result<Value> {
    compose(
        idx,
        edges,
        args,
        budget,
        observations,
        |command, query, relevance| {
            if let Some(memories) = previous {
                return Ok(memories);
            }
            recall::recall_with_focus(store, command, query, query.path.as_deref(), |e| {
                relevance.is_none_or(|q| {
                    q.supported_by(&e.title, e.path.as_deref(), &e.tags, &e.kind, &e.text)
                })
            })
        },
    )
}

fn recall_args(args: &Args, seed: &str, path: Option<&str>, focused: bool) -> Args {
    Args {
        query: Some(seed.to_owned()),
        path: path.map(str::to_owned),
        scope: args.scope.clone(),
        kind: args.kind.clone(),
        known: args.known.clone(),
        limit: Some(
            args.limit
                .unwrap_or_default()
                .max(if focused { 16 } else { 8 }),
        ),
        ..Default::default()
    }
}

fn validate_options(args: &Args) -> Result<()> {
    ensure!(
        matches!(args.detail.as_deref(), None | Some("full")),
        "Use --detail full to request an indexed brief"
    );
    if let Some(limit) = args.limit {
        ensure!((1..=50).contains(&limit), "Use a limit between 1 and 50");
    }
    if let Some(kind) = args.kind.as_deref() {
        ensure!(crate::store::KINDS.contains(&kind), "Unknown memory kind");
    }
    Ok(())
}

/// A pre-init script or an original file can provide a private hint without
/// a Luau index. Never substitute arbitrary global notes for that exact file.
pub(super) fn discovery(args: &Args) -> Result<Value> {
    validate_options(args)?;
    ensure!(
        args.query.as_deref().unwrap_or_default().len() <= 1024,
        "Query too long"
    );
    recall::known_ids(args)?;
    let mut pack = Pack::new(args.budget.unwrap_or(900))?;
    pack.partial = true;
    pack.finish(vec!["onboard --action preview".into()])
}

fn compose(
    idx: &Index,
    edges: &[Edge],
    args: &Args,
    budget: usize,
    observations: &[Observation<'_>],
    retrieve: impl FnOnce(&str, &Args, Option<&Query>) -> Result<Value>,
) -> Result<Value> {
    let mut pack = Pack::new(budget)?;
    validate_options(args)?;
    let caps = Caps::new(args.limit);
    let path = args.path.as_ref().map(|p| p.replace('\\', "/"));
    let path = path.as_deref();
    if let Some(p) = path {
        ensure!(
            idx.files.iter().any(|f| f.path == p),
            "Not an indexed Luau file in this game"
        );
    }
    let query = args.query.as_deref().unwrap_or_default().trim();
    ensure!(query.len() <= 1024, "Query too long");
    let seed = if query.is_empty() {
        path.and_then(|p| p.rsplit('/').next())
            .and_then(|p| p.split('.').next())
            .unwrap_or_default()
    } else {
        query
    };
    let q = Query::new(seed);
    // A focused task searches: only matching notes, no pinned background.
    let focused = seed.chars().any(char::is_alphanumeric);
    let recall_args = recall_args(args, seed, path, focused);
    // A filename seed helps rank related notes. It isn't a question whose
    // individual words all need to be independently supported.
    let note_query = (focused && !query.is_empty()).then_some(&q);
    let memories = retrieve(
        if focused { "search" } else { "context" },
        &recall_args,
        note_query,
    )?;
    let notes: Vec<_> = memories["results"]
        .as_array()
        .context("No recall results")?
        .iter()
        .filter(|m| args.scope.as_deref().is_none_or(|s| m["scope"] == s))
        .filter(|m| args.kind.as_deref().is_none_or(|k| m["kind"] == k))
        .collect();
    let (playtests, mut advice): (Vec<&Value>, Vec<&Value>) =
        notes.iter().copied().partition(|m| m["kind"] == "playtest");
    let focus = focused.then_some(&q);
    let rule_answers_task = path.is_none()
        && args.detail.is_none()
        && args.limit.is_none()
        && args.known.is_none()
        && playtests.is_empty()
        && narrow_advice(&q, &mut advice, edges);
    let (advice, more_advice) = select(&advice, path, focus, caps.memories);
    let (playtests, more_tests) = select(&playtests, path, focus, caps.tests);
    let mut partial = more_advice || more_tests;

    // Files: the requested path, then real matches, then one hop.
    let anchors: HashSet<&str> = advice
        .iter()
        .chain(&playtests)
        .filter_map(|m| m["path"].as_str())
        .collect();
    let mut code_scores = HashMap::new();
    let mut hits: Vec<(usize, &Source)> = idx
        .files
        .iter()
        .filter(|f| Some(f.path.as_str()) != path)
        .filter_map(|f| {
            let score = if focused {
                let evidence = relevance(f, &q, &mut code_scores, rule_answers_task);
                let linked = anchors.contains(f.path.as_str());
                // A note already supplies the path. Don't use it to create
                // an otherwise unrelated file hit with arbitrary declarations.
                if linked
                    && evidence == 0
                    && args.limit.is_none()
                    && path.is_none()
                    && f.facts.diagnostics.is_empty()
                    && !is_test(&f.path)
                {
                    return None;
                }
                evidence + usize::from(linked) * MIN_FILE_SCORE
            } else {
                usize::from(path.is_none() && !f.facts.diagnostics.is_empty())
            };
            (score > 0).then_some((score, f))
        })
        .collect();
    let best = hits
        .iter()
        .map(|(score, _)| *score)
        .max()
        .unwrap_or_default();
    let mut chosen: Vec<(Role, &Source)> = path
        .and_then(|p| idx.files.iter().find(|f| f.path == p))
        .map(|f| (Role::Target, f))
        .into_iter()
        .collect();
    hits.retain(|(score, _)| !focused || *score >= MIN_FILE_SCORE && score * 100 >= best * 35);
    let room = caps.files.saturating_sub(chosen.len());
    let more_files = hits.len() > room;
    partial |= more_files;
    // Keep the same deterministic tie-breaking without sorting thousands of
    // interchangeable modules when only the first two are displayed.
    let order = |a: &(usize, &Source), b: &(usize, &Source)| {
        b.0.cmp(&a.0)
            .then_with(|| is_test(&b.1.path).cmp(&is_test(&a.1.path)))
            .then_with(|| a.1.path.cmp(&b.1.path))
    };
    if more_files {
        hits.select_nth_unstable_by(room, order);
        hits.truncate(room);
    }
    hits.sort_unstable_by(order);
    let role = if focused { Role::Hit } else { Role::Diagnostic };
    chosen.extend(hits.into_iter().map(|(_, f)| (role, f)));

    // Edges are deduplicated and kept only when they explain the task.
    let target = |p: &str| Some(p) == path;
    let mut seen = HashSet::new();
    let mut links: Vec<&Edge> = Vec::new();
    {
        let selected: HashSet<_> = chosen.iter().map(|(_, file)| file.path.as_str()).collect();
        let mut candidates: Vec<_> = edges
            .iter()
            .filter_map(|e| {
                let from = selected.contains(e.from.as_str());
                let to = e.to.as_deref().is_some_and(|t| selected.contains(t));
                if !from && !to {
                    return None;
                }
                let score = q.score(&e.name);
                let both = from && to;
                // A single loose mention of a module does not justify
                // expanding one of its callers in a task with linked notes.
                if args.limit.is_none()
                    && path.is_none()
                    && !anchors.is_empty()
                    && !both
                    && e.kind == "require"
                    && e.confidence == super::graph::RESOLVED
                    && score <= 7
                    && !q.mentions(&e.name)
                    && e.to.as_deref().is_none_or(|target| {
                        let filename = target.rsplit('/').next().unwrap_or(target);
                        !q.mentions(filename.split('.').next().unwrap_or(filename))
                    })
                {
                    return None;
                }
                (score > 0 || both || target(&e.from) || e.to.as_deref().is_some_and(target))
                    .then_some((score, both, e))
            })
            .collect();
        // On ties, explain how the selected files connect. The graph then
        // carries the import instead of repeating it in a file row.
        candidates.sort_by_key(|&(score, both, e)| {
            (
                std::cmp::Reverse(score),
                confidence_rank(&e.confidence),
                !both,
                e.from.as_str(),
                e.line,
            )
        });
        for (_, _, e) in candidates {
            if seen.insert((&e.from, &e.to, &e.kind, &e.name)) {
                links.push(e);
            }
        }
    }
    partial |= links.len() > caps.graph;
    links.truncate(caps.graph);
    if chosen.len() < caps.files && !links.is_empty() {
        let neighbors = || {
            links
                .iter()
                .flat_map(|edge| std::iter::once(edge.from.as_str()).chain(edge.to.as_deref()))
        };
        let mut wanted: HashSet<_> = neighbors().collect();
        for &(_, file) in &chosen {
            wanted.remove(file.path.as_str());
        }
        let mut available = HashMap::new();
        for file in &idx.files {
            if wanted.is_empty() {
                break;
            }
            if wanted.remove(file.path.as_str()) {
                available.insert(file.path.as_str(), file);
            }
        }
        for path in neighbors() {
            if chosen.len() >= caps.files {
                break;
            }
            if let Some(file) = available.remove(path) {
                chosen.push((Role::Neighbor, file));
            }
        }
    }
    let covered: HashSet<(&str, &str)> = links
        .iter()
        .filter(|e| e.to.is_some())
        .map(|e| (e.from.as_str(), e.name.as_str()))
        .collect();

    let mut warnings: Vec<&str> = Vec::new();
    for w in idx.warnings.iter().map(String::as_str).chain(
        memories["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str),
    ) {
        if !warnings.contains(&w) {
            warnings.push(w);
        }
    }
    partial |= warnings.len() > caps.warnings;

    // Failed runs first: they are what a task must fix.
    let mut runs: Vec<_> = if include_observations(args) {
        observations.iter().collect()
    } else {
        Vec::new()
    };
    runs.sort_by_key(|o| {
        !matches!(
            o.status.to_ascii_lowercase().as_str(),
            "failed" | "fail" | "error" | "errored" | "crashed" | "timeout"
        )
    });
    partial |= runs.len() + playtests.len() > caps.tests;

    // Build rows, then fill in two rounds so a tight budget still sees the
    // best item of every section before the second-best of any.
    let cap = (budget / 250).clamp(2, 6);
    let mut hints = Vec::new();
    if let Some(note) = playtests.get(caps.tests.saturating_sub(runs.len()))
        && let Some(id) = note["id"].as_str()
    {
        hints.push(format!("get --id {id}"));
    }
    type Rows<'a> = Vec<(&'a str, Vec<(Value, Option<Value>)>)>;
    let mut rows: Rows<'_> = Vec::new();
    rows.push((
        "warnings",
        warnings
            .iter()
            .take(caps.warnings)
            .map(|w| (json!(clip(w, 120)), None))
            .collect(),
    ));
    let mut evidence = Vec::new();
    for o in runs.iter().take(caps.tests) {
        let (summary, cut) = core(o.summary, 180);
        partial |= cut;
        evidence.push((
            json!({"ref":o.reference,"status":o.status,"summary":summary}),
            None,
        ));
    }
    let mut note_rows = |list: &[&Value], room: usize| {
        let mut out = Vec::new();
        for (i, note) in list.iter().take(room).enumerate() {
            let (full, short, cut) = memory_row(note, NOTE_BYTES[i.min(2)], query);
            if cut && let Some(id) = note["id"].as_str() {
                partial = true;
                if hints.len() < 2 {
                    hints.push(format!("get --id {id}"));
                }
            }
            out.push((full, Some(short)));
        }
        out
    };
    let mut advice_rows = note_rows(&advice, caps.memories);
    evidence.extend(note_rows(
        &playtests,
        caps.tests.saturating_sub(evidence.len()),
    ));
    let mut file_rows = Vec::new();
    for (role, file) in &chosen {
        let (full, short) = code_row(file, &q, *role, cap, &covered);
        // Put a single useful code location on the note that already
        // names this file. Keep explicit source requests, diagnostics,
        // tests, remote evidence and multiple distinct matches intact.
        if args.limit.is_none()
            && path.is_none()
            && *role == Role::Hit
            && anchors.contains(file.path.as_str())
            && ["diagnostic", "test", "remotes", "requires"]
                .iter()
                .all(|k| full.get(*k).is_none())
            && let Some((note, compact)) = advice_rows
                .iter_mut()
                .chain(&mut evidence)
                .find(|(n, _)| n["path"] == file.path)
        {
            let mut independent = full["symbols"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|s| {
                    let name = s["name"].as_str().unwrap_or_default();
                    let member = name.rsplit(['.', ':']).next().unwrap_or(name);
                    s["kind"] != "module" && q.score(member) > 0
                });
            let symbol = independent.next();
            if independent.next().is_none() {
                for row in std::iter::once(note).chain(compact.iter_mut()) {
                    if let Some(s) = symbol {
                        row["symbol"] = s["name"].clone();
                        row["line"] = s["line"].clone();
                    } else if let Some(line) = full.get("line") {
                        row["line"] = line.clone();
                    }
                }
                continue;
            }
        }
        file_rows.push((full, Some(short)));
    }
    rows.push(("memories", advice_rows));
    rows.push(("tests", evidence));
    rows.push(("files", file_rows));
    rows.push((
        "graph",
        links
            .iter()
            .map(|e| {
                let mut row =
                    json!({"from":e.from,"to":e.to,"kind":e.kind,"name":e.name,"line":e.line});
                if e.to.is_none() {
                    row.as_object_mut().unwrap().remove("to");
                }
                if e.confidence != super::graph::RESOLVED {
                    row["confidence"] = json!(e.confidence);
                }
                (row, None)
            })
            .collect(),
    ));
    pack.partial = partial;
    for round in 0..2 {
        for (section, items) in &mut rows {
            let range = if round == 0 { 0..1 } else { 1..items.len() };
            for i in range {
                if let Some((full, short)) = items.get_mut(i) {
                    pack.push(section, full.take(), short.take())?;
                }
            }
        }
    }
    // The tight-budget fallback can shorten an otherwise complete note.
    // Point at that precise record rather than suggesting a broad retry.
    for section in ["memories", "tests"] {
        for row in pack.body[section].as_array().into_iter().flatten() {
            if hints.len() < 2
                && row["truncated"] == true
                && let Some(id) = row["id"].as_str()
            {
                let hint = format!("get --id {id}");
                if !hints.contains(&hint) {
                    hints.push(hint);
                }
            }
        }
    }
    let scope = args
        .scope
        .as_deref()
        .map_or_else(String::new, |s| format!(" --scope {s}"));
    if focused && (more_advice || more_tests) {
        let kind = args
            .kind
            .as_deref()
            .map_or_else(String::new, |k| format!(" --kind {k}"));
        hints.push(format!("search --query {}{scope}{kind}", json!(seed)));
    }
    if focused && more_files {
        hints.push(format!("code --query {}{scope}", json!(seed)));
    }
    pack.finish(hints)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> Source {
        Source {
            path: path.into(),
            hash: "intentionally omitted".into(),
            side: "shared".into(),
            facts: Default::default(),
        }
    }

    fn facts(file: &mut Source, value: Value) {
        file.facts = serde_json::from_value(value).unwrap();
    }

    fn check_bytes(value: &Value, budget: usize) {
        let bytes = serde_json::to_vec(value).unwrap().len();
        assert!(
            bytes <= budget * 3,
            "{bytes} exceeds the budget of {budget} x 3"
        );
        assert_eq!(value["estimated_tokens"], bytes.div_ceil(3));
    }

    fn empty() -> Index {
        Index {
            files: vec![],
            stats: json!({}),
            warnings: vec![],
        }
    }

    fn ask(query: &str) -> Args {
        Args {
            query: Some(query.into()),
            ..Default::default()
        }
    }

    fn ids(list: &Value) -> Vec<&str> {
        list.as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["id"].as_str())
            .collect()
    }

    #[test]
    fn narrow_only_dominated_rules_without_extra_evidence() {
        let query = Query::new("Bamboo garden timers");
        let main = json!({
            "id":"a","kind":"rule","scope":"project","score":300,"title":"Bamboo garden timers",
            "path":"src/Timer.luau","source_status":"unchanged"
        });
        let other = json!({
            "id":"b","kind":"rule","scope":"project","score":220,"title":"Bamboo garden shade",
            "path":"src/Shade.luau","source_status":"unchanged"
        });
        let mut notes = vec![&other, &main];
        assert!(narrow_advice(&query, &mut notes, &[]));
        assert_eq!(notes, vec![&main]);
        for (key, value) in [
            ("helpful", json!(1)),
            ("kind", json!("decision")),
            ("scope", json!("private")),
            ("score", json!(300)),
            ("source_status", json!("changed")),
            ("path", json!("src/Timer.luau")),
            ("text", json!("These timers need a longer delay.")),
            ("links", json!(["a"])),
        ] {
            let mut second = other.clone();
            second[key] = value;
            let mut both = vec![&main, &second];
            assert!(!narrow_advice(&query, &mut both, &[]), "{key}");
            assert_eq!(both.len(), 2);
        }
        let mut both = vec![&main, &other];
        let multi = Query::new("Bamboo garden and timers");
        assert!(!narrow_advice(&multi, &mut both, &[]));
        let edge = Edge {
            from: "src/Shade.luau".into(),
            to: Some("src/Timer.luau".into()),
            kind: "require".into(),
            name: "script.Parent.Timer".into(),
            line: 2,
            confidence: "exact".into(),
        };
        assert!(!narrow_advice(&query, &mut both, &[edge]));
        assert_eq!(both.len(), 2);
    }

    #[test]
    fn compact_json_respects_budget_after_escaping_and_unicode() {
        assert!(Pack::new(127).is_err());
        assert!(Pack::new(16001).is_err());
        let text = "🧪\n\t\"Spielstand\"\\Münzen".repeat(30);
        for budget in [128, 129, 150, 299, 500, 900, 999, 1000, 16000] {
            let mut output = Pack::new(budget).unwrap();
            for _ in 0..80 {
                output
                    .push(
                        "memories",
                        json!({"text":text}),
                        Some(json!({"text":clip(&text,31)})),
                    )
                    .unwrap();
            }
            let result = output.finish(vec!["get --id x".into()]).unwrap();
            check_bytes(&result, budget);
            assert_eq!(result["partial"], true);
            assert!(result["next"].is_array());
        }
    }

    #[test]
    fn capped_brief_keeps_independent_topics_and_complete_query_hints() {
        let query = "profile handoff retries after a server move and inventory capacity checks";
        let response = compose(&empty(), &[], &ask(query), 900, &[], |_, _, _| {
            Ok(json!({"results":[
                {"id":"a","kind":"rule","scope":"project","score":500,"title":"Profile handoff"},
                {"id":"b","kind":"rule","scope":"project","score":450,"title":"Profile handoff context"},
                {"id":"c","kind":"rule","scope":"project","score":420,"title":"Server retries"},
                {"id":"d","kind":"rule","scope":"project","score":390,"title":"Inventory capacity","source_status":"changed"},
                {"id":"e","kind":"rule","scope":"project","score":5,"title":"Move checks"}
            ]}))
        }).unwrap();
        assert_eq!(ids(&response["memories"]), ["a", "d", "c"]);
        assert_eq!(response["memories"][1]["source_status"], "changed");
        assert_eq!(
            response["next"],
            json!([format!("search --query \"{query}\"")])
        );
        check_bytes(&response, 900);
    }

    #[test]
    fn topic_coverage_preserves_direct_links_and_single_term_matches() {
        let query = Query::new("cash balance gift receipt");
        let notes = [
            json!({"title":"Cash balance"}),
            json!({"title":"Balance","path":"src/Cash.luau"}),
            json!({"title":"Receipt"}),
            json!({"tags":["gift","receipt"]}),
        ];
        let mut order = notes.each_ref();
        cover_topics(&query, Some("src/Cash.luau"), &mut order, 2);
        assert_eq!(order, notes.each_ref());
        cover_topics(&query, None, &mut order[..3], 2);
        assert_eq!(order, notes.each_ref());
        cover_topics(&query, None, &mut order, 2);
        assert_eq!(order[1], &notes[3]);
        let mut order = [&notes[0], &notes[1], &notes[3], &notes[2]];
        let original = order;
        cover_topics(&query, None, &mut order, 3);
        assert_eq!(order, original);
        let mut pack = Pack::new(128).unwrap();
        pack.partial = true;
        let result = pack.finish(vec!["huge".repeat(80)]).unwrap();
        assert_eq!(result["next"], json!(["increase budget or limit"]));
        check_bytes(&result, 128);
    }

    #[test]
    fn core_keeps_whole_sentences_and_words() {
        let text = "Grant the item before saving. Then acknowledge the receipt only after the write succeeded.";
        assert_eq!(core(text, 200), (text.to_owned(), false));
        let (cut, more) = core(text, 60);
        assert!(more);
        assert_eq!(cut, "Grant the item before saving.…");
        let (cut, _) = core("alpha beta gamma delta epsilon", 20);
        assert_eq!(cut, "alpha beta gamma…");
        assert!(core("ääääääää", 7).0.len() <= 7);
    }

    #[test]
    fn focused_query_searches_and_drops_weak_background() {
        let mut command = String::new();
        let result = compose(&empty(), &[], &ask("receipt retry"), 900, &[], |c, q, _| {
            command = c.to_owned();
            assert_eq!(q.query.as_deref(), Some("receipt retry"));
            Ok(json!({"results":[
                {"id":"k-1","kind":"knowledge","scope":"global","score":400,"title":"ProcessReceipt","text":"ProcessReceipt must return PurchaseGranted only after the save succeeded."},
                {"id":"f-2","kind":"fix","scope":"project","score":330,"title":"Retry","text":"Retry UpdateAsync three times with backoff before NotProcessedYet."},
                {"id":"d-3","kind":"decision","scope":"project","score":60,"title":"Colors","text":"Shop buttons are green."},
                {"id":"h-4","kind":"handoff","scope":"project","score":0,"text":"Continue the lobby."}
            ],"warnings":[]}))
        })
        .unwrap();
        assert_eq!(command, "search");
        // A fix outranks equally strong background knowledge.
        assert_eq!(ids(&result["memories"]), ["f-2", "k-1"]);
        assert!(!result.to_string().contains("green"));
        assert!(!result.to_string().contains("lobby"));
        assert_eq!(result["partial"], false);
        assert!(result.get("next").is_none());
        // The title already appears in the text and adds nothing.
        assert!(result["memories"][1].get("title").is_none());
        check_bytes(&result, 900);
        assert!(result["estimated_tokens"].as_u64().unwrap() < 200);
    }

    impl Query {
        fn supports(&self, note: &Value) -> bool {
            let tags: Vec<_> = note["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            self.supported_by(
                note["title"].as_str().unwrap_or_default(),
                note["path"].as_str(),
                &tags,
                note["kind"].as_str().unwrap_or_default(),
                note["text"].as_str().unwrap_or_default(),
            )
        }
    }

    #[test]
    fn long_queries_require_more_than_one_topic_or_incidental_body_mentions() {
        let note = json!({
            "id":"p-1","kind":"fix","scope":"project","score":700,
            "title":"Vehicle tuning","tags":["speed","TuneAxle"],
            "text":"Lower speed for carts. The inspector reads wheel values through ReadWheelStats."
        });
        for (query, keep) in [
            ("speed", true),
            ("wheel values", true),
            ("ReadWheelStats pressure threshold calibration", true),
            ("Check ReadWheelStats pressure threshold calibration", true),
            ("pressure threshold calibration TuneAxle", true),
            ("vehicle speed handling changes", true),
            ("texture compression download speed", false),
            ("racing lap records wheel ReadWheelStats", false),
            ("texture compression download speed speed", false),
        ] {
            assert_eq!(Query::new(query).supports(&note), keep, "{query}");
        }
    }

    #[test]
    fn specific_translations_survive_without_literal_overlap() {
        let note = json!({"title":"Set up a countdown","text":"Use GetServerTimeNow."});
        assert!(Query::new("Wann endet die Rundenzeit genau").supports(&note));
        assert!(Query::new("Wann endet der Countdown genau").supports(&note));
        let generic = json!({"title":"ScreenGui","text":"Menu layout"});
        assert!(
            !Query::new("Benutzeroberfläche in mehrere Sprachen übersetzen").supports(&generic)
        );
    }

    #[test]
    fn aliases_cannot_reuse_one_match_for_several_query_words() {
        let note = json!({"title":"Speed calibration","text":"Tune the wheel radius."});
        for query in [
            "download speed Geschwindigkeit",
            "Geschwindigkeit download speed",
            "download speeds speed",
        ] {
            assert!(!Query::new(query).supports(&note), "{query}");
        }
        assert!(Query::new("wheel Geschwindigkeit speed").supports(&note));
        let note = json!({"title":"Seasonal weather","text":"Snow makes roads slippery."});
        assert!(
            !Query::new("roads Schnee Schneefall snowfall wind").supports(&json!({
                "title":"Holidays","text":"Snow makes roads slippery."
            }))
        );
        assert!(Query::new("roads Schnee wind").supports(&note));
    }

    #[test]
    fn api_search_does_not_promote_a_fragment_or_a_broad_tag() {
        let note = json!({"title":"Read alignment","text":"Inspect one wheel."});
        assert!(!Query::new("ReadWheelStats").supports(&note));
        let note =
            json!({"title":"Profile migration","tags":["DataStore"],"text":"Copy saved data."});
        assert!(!Query::new("asset refresh DataStore quota").supports(&note));
        assert!(Query::new("profile refresh DataStore quota").supports(&note));
        assert!(!Query::new("SetAsync").supports(&note));
        assert!(Query::new("DataStore").supports(&note));
        let api = Query::new("FireServer timeout server");
        assert!(!api.supports(&json!({"title":"Server","tags":["RemoteEvent"]})));
        assert_eq!(api.score("src/server/Backend.luau"), 0);
        assert_eq!(api.score("FireClient"), 0);
        assert!(api.score("FireServer") > 0);
        assert!(
            !Query::new("Gegenstände laden ReadWheelStats").supports(&json!({
                "title":"Inventory items","text":"List all collectibles."
            }))
        );
    }

    #[test]
    fn kinds_and_spaced_identifiers_supply_evidence() {
        assert!(Query::new("clamp quantity fix").supports(
            &json!({"kind":"fix","title":"Inventory","text":"Clamp negative stack counts."})
        ));
        assert!(
            Query::new("Mehrspieler Checkout testen")
                .supports(&json!({"kind":"playtest","title":"Checkout","text":"Timed out."}))
        );
        assert!(
            Query::new("collection service folder setup")
                .supports(&json!({"title":"CollectionService","text":"Bind folder hierarchies."}))
        );
    }

    #[test]
    fn no_hits_give_an_almost_empty_brief() {
        let mut f = file("src/server/Lobby.lua");
        facts(
            &mut f,
            json!({"symbols":[{"name":"Lobby","kind":"module","line":1,"end_line":9}],
                   "remotes":[],"requires":[],"diagnostics":[]}),
        );
        let idx = Index {
            files: vec![f],
            ..empty()
        };
        let result = compose(
            &idx,
            &[],
            &ask("pathfinding stairs"),
            900,
            &[],
            |_, _, _| Ok(json!({"results":[]})),
        )
        .unwrap();
        for section in ["files", "memories", "tests", "graph", "warnings"] {
            assert_eq!(result[section], json!([]), "{section}");
        }
        assert!(result["estimated_tokens"].as_u64().unwrap() < 40);
    }

    #[test]
    fn long_notes_keep_their_core_and_point_to_the_full_text() {
        let long = format!(
            "Never trust the client price. {}",
            "The server recomputes every total from the catalog. ".repeat(20)
        );
        let result = compose(&empty(), &[], &ask("price"), 900, &[], |_, _, _| {
            Ok(json!({"results":[
                {"id":"r-1","kind":"rule","scope":"project","score":300,"title":"Price","text":long}
            ]}))
        })
        .unwrap();
        let text = result["memories"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("Never trust the client price."));
        assert!(text.ends_with(".…"));
        assert_eq!(result["memories"][0]["truncated"], true);
        assert_eq!(result["partial"], true);
        assert_eq!(result["next"], json!(["get --id r-1"]));
        check_bytes(&result, 900);
    }

    #[test]
    fn compact_brief_respects_scope_and_keeps_stale_warnings_and_links() {
        let args = Args {
            query: Some("Shop".into()),
            scope: Some("project".into()),
            ..Default::default()
        };
        let result = compose(&empty(), &[], &args, 900, &[], |_, q, _| {
            assert_eq!(q.scope.as_deref(), Some("project"));
            Ok(json!({"results":[
                {"id":"p-1","kind":"fix","scope":"project","score":180,"title":"Shop","text":"Retry on timeout","source_status":"changed","links":["p-2"]},
                {"id":"p-2","kind":"decision","scope":"project","score":20,"title":"Policy","text":"Three attempts"},
                {"id":"l-3","kind":"playtest","scope":"private","score":200,"text":"Hidden"},
                {"id":"p-4","kind":"playtest","scope":"project","score":100,"text":"Retry passed"}
            ],"warnings":["1 note could not be read"]}))
        })
        .unwrap();
        assert_eq!(result["memories"][0]["source_status"], "changed");
        assert_eq!(result["memories"][1]["id"], "p-2");
        assert_eq!(result["tests"][0]["id"], "p-4");
        assert_eq!(result["warnings"], json!(["1 note could not be read"]));
        assert!(!result.to_string().contains("Hidden"));
        check_bytes(&result, 900);
    }

    #[test]
    fn kind_is_applied_before_recall_and_before_following_links() {
        for (command, query) in [("context", ""), ("search", "checkout")] {
            let args = Args {
                kind: Some("fix".into()),
                scope: Some("project".into()),
                limit: Some(1),
                ..ask(query)
            };
            let result = compose(&empty(), &[], &args, 900, &[], |actual, input, _| {
                assert_eq!(actual, command);
                assert_eq!(input.kind.as_deref(), Some("fix"));
                assert_eq!(input.scope.as_deref(), Some("project"));
                Ok(json!({"results":[
                    {"id":"p-1","kind":"decision","scope":"project","score":610,"text":"Other kind"},
                    {"id":"l-2","kind":"fix","scope":"private","score":600,"text":"Other scope"},
                    {"id":"p-3","kind":"fix","scope":"project","score":400,"text":"First fix","links":["p-1"]},
                    {"id":"p-4","kind":"fix","scope":"project","score":360,"text":"Second fix"},
                    {"id":"p-5","kind":"playtest","scope":"project","score":500,"text":"A test"}
                ]}))
            }).unwrap();
            assert_eq!(ids(&result["memories"]), ["p-3"]);
            assert_eq!(result["tests"], json!([]));
            if command == "search" {
                assert_eq!(
                    result["next"],
                    json!(["search --query \"checkout\" --scope project --kind fix"])
                );
            }
            check_bytes(&result, 900);
        }
    }

    #[test]
    fn observations_displacing_a_playtest_point_to_the_omitted_note() {
        let observations = ["run-1", "run-2"].map(|reference| Observation {
            reference,
            status: "failed",
            summary: "Checkout timed out",
        });
        let result = compose(&empty(), &[], &ask("checkout"), 900, &observations, |_, _, _| {
            Ok(json!({"results":[
                {"id":"p-test","kind":"playtest","scope":"project","score":300,"text":"Checkout passed"}
            ]}))
        }).unwrap();
        assert_eq!(result["tests"].as_array().unwrap().len(), 2);
        assert_eq!(result["partial"], true);
        assert_eq!(result["next"], json!(["get --id p-test"]));
        check_bytes(&result, 900);
    }

    #[test]
    fn private_observations_obey_scope_kind_and_budget() {
        let observations = [Observation {
            reference: "runtime:run-1",
            status: "failed",
            summary: "Private trace",
        }];
        for (scope, kind, visible) in [
            (None, None, true),
            (None, Some("playtest"), true),
            (Some("private"), None, true),
            (Some("private"), Some("playtest"), true),
            (Some("private"), Some("fix"), false),
            (None, Some("decision"), false),
            (Some("project"), Some("playtest"), false),
            (Some("global"), Some("playtest"), false),
            (Some("project"), None, false),
        ] {
            let args = Args {
                kind: kind.map(str::to_owned),
                scope: scope.map(str::to_owned),
                ..Default::default()
            };
            for budget in [128, 900] {
                let result = compose(&empty(), &[], &args, budget, &observations, |_, _, _| {
                    Ok(json!({"results":[
                        {"id":"p-test","kind":"playtest","scope":"project","text":"Shared result"},
                        {"id":"l-test","kind":"playtest","scope":"private","text":"Local result"}
                    ]}))
                })
                .unwrap();
                check_bytes(&result, budget);
                assert_eq!(
                    result.to_string().contains("Private trace"),
                    visible,
                    "{scope:?} {kind:?}"
                );
                if budget == 900 && scope == Some("project") {
                    assert_eq!(ids(&result["tests"]), ["p-test"]);
                }
                if budget == 900 && scope == Some("private") && kind == Some("playtest") {
                    assert_eq!(ids(&result["tests"]), ["l-test"]);
                }
                if !visible && scope != Some("project") {
                    assert_eq!(result["tests"], json!([]));
                }
            }
        }
    }

    #[test]
    fn without_a_task_uses_context_and_lists_only_diagnostics() {
        let mut broken = file("src/server/Broken.lua");
        broken.facts.diagnostics = vec!["Parse error near 'end'".into()];
        let idx = Index {
            files: vec![file("src/a.lua"), broken, file("src/b.lua")],
            ..empty()
        };
        let mut command = String::new();
        let result = compose(&idx, &[], &Args::default(), 900, &[], |c, _, _| {
            command = c.to_owned();
            Ok(json!({"results":[
                {"id":"h-1","kind":"handoff","scope":"project","text":"Next: wire the shop UI."}
            ]}))
        })
        .unwrap();
        assert_eq!(command, "context");
        assert_eq!(ids(&result["memories"]), ["h-1"]);
        let files = result["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["diagnostic"], "Parse error near 'end'");
        assert!(files[0].get("line").is_none());
    }

    #[test]
    fn weak_files_are_dropped_and_matches_carry_only_matching_names() {
        let mut shop = file("src/server/ShopService.lua");
        facts(
            &mut shop,
            json!({"symbols":[{"name":"ShopService","kind":"module","line":1,"end_line":90},
                              {"name":"Grant","kind":"function","line":20,"end_line":30},
                              {"name":"helper","kind":"local_function","line":40,"end_line":44},
                              {"name":"PurchaseItem","kind":"function","line":50,"end_line":70}],
                   "remotes":[],"requires":[{"expr":"script.Parent.Util","line":2,"dynamic":false}],
                   "diagnostics":[]}),
        );
        let mut util = file("src/shared/Util.lua");
        facts(
            &mut util,
            json!({"symbols":[{"name":"format","kind":"function","line":3,"end_line":5}],
                   "remotes":[],"requires":[],"diagnostics":[]}),
        );
        let mut far = file("src/client/Inventory.lua");
        facts(
            &mut far,
            json!({"symbols":[],"remotes":[],
                   "requires":[{"expr":"Shared.PurchaseHelpers","line":4,"dynamic":false}],
                   "diagnostics":[]}),
        );
        let edges = vec![Edge {
            from: shop.path.clone(),
            to: Some(util.path.clone()),
            kind: "require".into(),
            name: "script.Parent.Util".into(),
            line: 2,
            confidence: "resolved".into(),
        }];
        let idx = Index {
            files: vec![shop, util, far],
            ..empty()
        };
        let result = compose(&idx, &edges, &ask("PurchaseItem"), 900, &[], |_, _, _| {
            Ok(json!({"results":[]}))
        })
        .unwrap();
        let files = result["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "{result}");
        assert_eq!(files[0]["line"], 50);
        assert_eq!(
            files[0]["symbols"],
            json!([{"name":"PurchaseItem","kind":"function","line":50}])
        );
        // The require edge does not match the task and is not shown.
        assert_eq!(result["graph"], json!([]));
        assert!(!result.to_string().contains("helper"));
    }

    #[test]
    fn repeated_anchors_do_not_displace_distinct_locations_or_actions() {
        let mut f = file("src/Pickup.client.luau");
        let symbol = json!({"name":"Pickup","kind":"function","line":1,"end_line":1});
        let remote = json!({"name":"Pickup","action":"FireServer","class":"RemoteEvent","line":2,"dynamic":false});
        let import = json!({"expr":"script.Parent.Pickup","line":4,"dynamic":false});
        facts(
            &mut f,
            json!({
                "symbols":[symbol, symbol, {"name":"Pickup","kind":"function","line":5,"end_line":5}],
                "remotes":[remote, remote,
                    {"name":"Pickup","action":"OnClientEvent","class":"RemoteEvent","line":2,"dynamic":false},
                    {"name":"Pickup","action":"FireServer","class":"RemoteEvent","line":3,"dynamic":false}],
                "requires":[import, import, {"expr":"script.Parent.Pickup","line":6,"dynamic":false}],
                "diagnostics":[]
            }),
        );
        let (row, _) = code_row(&f, &Query::new("Pickup"), Role::Hit, 3, &HashSet::new());
        assert_eq!(row["symbols"][1]["line"], 5);
        assert_eq!(row["remotes"][1]["action"], "OnClientEvent");
        assert_eq!(row["remotes"][2]["line"], 3);
        assert_eq!(row["requires"][1]["line"], 6);
        let (row, _) = code_row(&f, &Query::new(""), Role::Hit, 3, &HashSet::new());
        assert_eq!(row["symbols"][1]["line"], 5);
    }

    fn ledger_row(query: &str, role: Role) -> Value {
        let mut f = file("src/shared/Ledger.luau");
        for (line, name) in [
            (1, "Ledger"),
            (5, "Ledger.new"),
            (12, "Ledger:Clear"),
            (20, "Ledger:Reset"),
            (33, "Ledger.Flush"),
            (44, "Clock:Reset"),
            (50, "resetAll"),
            (55, "Ledger.ProcessReceipt"),
            (60, "Ledger.Purchase"),
            (70, "ledger.new"),
        ] {
            f.facts.symbols.push(Symbol {
                name: name.into(),
                kind: if line == 1 { "module" } else { "function" }.into(),
                line,
                end_line: line,
            });
        }
        let (row, short) = code_row(&f, &Query::new(query), role, 12, &HashSet::new());
        assert_eq!(row["line"], short["line"]);
        row
    }

    fn names(row: &Value) -> Vec<&str> {
        row["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn member_focus_only_drops_matches_explained_by_the_owner() {
        let row = ledger_row("ledger reset flush", Role::Hit);
        let shown = names(&row);
        assert_eq!(shown[0], "Ledger:Reset", "{row}");
        assert_eq!(row["line"], 20);
        for kept in ["Ledger.Flush", "Clock:Reset", "resetAll", "ledger.new"] {
            assert!(shown.contains(&kept), "{row}");
        }
        for dropped in ["Ledger", "Ledger.new", "Ledger:Clear"] {
            assert!(!shown.contains(&dropped), "{row}");
        }
        // Keep both a CamelCase API fragment and a synonym for receipt.
        let row = ledger_row("ledger reset receipt", Role::Hit);
        for kept in ["Ledger:Reset", "Ledger.ProcessReceipt", "Ledger.Purchase"] {
            assert!(names(&row).contains(&kept), "{row}");
        }
    }

    #[test]
    fn member_focus_respects_explicit_names_module_and_path_requests() {
        let row = ledger_row("Ledger.new", Role::Hit);
        assert_eq!(row["line"], 5);
        let row = ledger_row("fix Ledger.new reset", Role::Hit);
        assert!(names(&row).contains(&"Ledger.new"));
        assert!(names(&row).contains(&"Ledger:Reset"));
        assert!(!names(&row).contains(&"Ledger:Clear"));
        for (query, role) in [
            ("Ledger", Role::Hit),
            ("ledger new", Role::Hit),
            ("ledger reset", Role::Target),
        ] {
            let row = ledger_row(query, role);
            for kept in ["Ledger", "Ledger.new", "Ledger:Clear", "Ledger:Reset"] {
                assert!(names(&row).contains(&kept), "{query}: {row}");
            }
        }
    }

    #[test]
    fn path_notes_survive_the_query_cutoff_without_bypassing_filters() {
        let game = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        std::fs::write(game.path().join("default.project.json"), "{}").unwrap();
        let store = Store::open_in(game.path(), true, Some(home.path().into())).unwrap();
        let mut idx = empty();
        let mut save = |i: usize, scope: &str, kind: &str, text: &str| {
            let path = format!("module{i}/init.luau");
            let source = game.path().join(&path);
            if !source.exists() {
                std::fs::create_dir(source.parent().unwrap()).unwrap();
                std::fs::write(source, "return {}").unwrap();
                idx.files.push(file(&path));
            }
            let args = Args {
                scope: Some(scope.into()),
                kind: Some(kind.into()),
                title: Some(format!("Module {i}")),
                text: Some(text.into()),
                path: Some(path),
                ..Default::default()
            };
            store.write(&args, false).unwrap()["id"].clone()
        };
        let target = save(0, "project", "fix", "Round totals down");
        save(0, "private", "fix", "Checkout private");
        save(0, "project", "rule", "Checkout rule");
        for i in 1..18 {
            save(i, "project", "fix", "Checkout validation");
        }
        for query in ["Checkout", "init", "Checkout validation max quantity"] {
            let args = Args {
                path: Some("module0\\init.luau".into()),
                scope: Some("project".into()),
                kind: Some("fix".into()),
                ..ask(query)
            };
            let result = run(&store, &idx, &[], &args, 900, None).unwrap();
            let notes = result["memories"].as_array().unwrap();
            assert_eq!(notes[0]["id"], target);
            assert_eq!(notes.iter().filter(|n| n["id"] == target).count(), 1);
            assert!(
                notes
                    .iter()
                    .all(|n| n["scope"] == "project" && n["kind"] == "fix")
            );
            check_bytes(&result, 900);
        }
    }

    #[test]
    fn tied_edges_prefer_links_between_hits_without_hiding_other_callers() {
        let module = |path, source| Source {
            facts: crate::intel::luau::parse(path, source),
            ..file(path)
        };
        let import = "return require(script.Parent.Ledger)";
        let idx = Index {
            files: vec![
                module("src/Admin.luau", import),
                module("src/LedgerView.luau", import),
                module("src/Ledger.luau", "return {}"),
            ],
            ..empty()
        };
        let edges = crate::intel::graph::resolve(&idx.files);
        let brief = |limit| {
            let args = Args {
                limit,
                ..ask("ledger view")
            };
            compose(&idx, &edges, &args, 900, &[], |_, _, _| {
                Ok(json!({"results":[]}))
            })
            .unwrap()
        };
        let result = brief(None);
        assert_eq!(result["graph"][0]["from"], "src/LedgerView.luau");
        assert_eq!(result["graph"][0]["line"], 1);
        assert_eq!(result["files"][0]["path"], "src/LedgerView.luau");
        assert!(result["files"][0].get("requires").is_none());
        assert_eq!(result["partial"], true);
        assert_eq!(result["next"], json!(["increase budget or limit"]));
        let expanded = brief(Some(2));
        assert_eq!(expanded["graph"][1]["from"], "src/Admin.luau");
        assert_eq!(expanded["partial"], false);
    }

    #[test]
    fn path_brief_shows_dependencies_once_without_noise() {
        let mut shop = file("src/server/Shop.lua");
        facts(
            &mut shop,
            json!({"symbols":[{"name":"Shop","kind":"module","line":1,"end_line":40}],
                   "remotes":[],"requires":[{"expr":"script.Parent.Util","line":2,"dynamic":false}],
                   "diagnostics":[]}),
        );
        let edge = Edge {
            from: shop.path.clone(),
            to: Some("src/server/Util.lua".into()),
            kind: "require".into(),
            name: "script.Parent.Util".into(),
            line: 2,
            confidence: "resolved".into(),
        };
        let edges = vec![edge.clone(), edge];
        let idx = Index {
            files: vec![
                shop,
                file("src/server/Util.lua"),
                file("src/server/Other.lua"),
            ],
            ..empty()
        };
        let args = Args {
            path: Some("src\\server\\Shop.lua".into()),
            ..Default::default()
        };
        let result = compose(&idx, &edges, &args, 900, &[], |c, q, _| {
            assert_eq!(c, "search");
            assert_eq!(q.query.as_deref(), Some("Shop"));
            Ok(json!({"results":[
                {"id":"r-1","kind":"rule","scope":"project","score":20,"path":"src/server/Shop.lua","text":"Validate prices on the server."},
                {"id":"k-2","kind":"knowledge","scope":"project","score":30,"text":"Unrelated shop colors."}
            ]}))
        })
        .unwrap();
        assert_eq!(ids(&result["memories"]), ["r-1"]);
        let files = result["files"].as_array().unwrap();
        assert_eq!(files[0]["path"], "src/server/Shop.lua");
        assert!(files[0].get("requires").is_none(), "graph already shows it");
        assert_eq!(files[1]["path"], "src/server/Util.lua");
        assert!(files[1].get("line").is_none());
        assert_eq!(files.len(), 2);
        let graph = result["graph"].as_array().unwrap();
        assert_eq!(graph.len(), 1);
        assert!(graph[0].get("confidence").is_none());
    }

    #[test]
    fn remote_and_declaration_anchors_include_one_hop_and_runtime_evidence() {
        let mut f = file("src/client/UI.lua");
        facts(
            &mut f,
            json!({
                "symbols":[{"name":"Shop","kind":"module","line":2,"end_line":12},
                           {"name":"Offer","kind":"exported_type","line":3,"end_line":3}],
                "remotes":[{"name":"Purchase","action":"InvokeServer","class":"RemoteFunction","line":8,"dynamic":false}],
                "requires":[],"diagnostics":[]
            }),
        );
        let edges = vec![Edge {
            from: f.path.clone(),
            to: Some("server/Backend.lua".into()),
            kind: "remote".into(),
            name: "Purchase".into(),
            line: 8,
            confidence: "inferred".into(),
        }];
        let idx = Index {
            files: vec![f, file("server/Backend.lua"), file("Other.lua")],
            ..empty()
        };
        let evidence = [
            Observation {
                reference: "run-41",
                status: "passed",
                summary: "Lobby loaded",
            },
            Observation {
                reference: "run-42",
                status: "failed",
                summary: "Checkout timed out",
            },
        ];
        let result = compose(&idx, &edges, &ask("Purchase"), 900, &evidence, |_, _, _| {
            Ok(json!({"results":[]}))
        })
        .unwrap();
        let files = result["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0]["line"], 8);
        assert_eq!(files[0]["symbols"][1]["kind"], "exported_type");
        assert_eq!(files[0]["remotes"][0]["direction"], "client->server");
        assert_eq!(files[1]["path"], "server/Backend.lua");
        assert_eq!(result["graph"][0]["confidence"], "inferred");
        assert_eq!(result["tests"][0]["ref"], "run-42");
        assert_eq!(result["tests"][1]["ref"], "run-41");
        assert!(!result.to_string().contains("intentionally omitted"));
        assert_eq!(direction("OnClientEvent"), Some("server->client"));
        assert_eq!(direction("new"), None);
        check_bytes(&result, 900);
    }

    #[test]
    fn tight_budget_keeps_the_best_of_each_section_first() {
        let long = "Acknowledge the receipt only after the profile write succeeded. ".repeat(8);
        let mut f = file("src/server/Receipts.lua");
        facts(
            &mut f,
            json!({"symbols":[{"name":"ProcessReceipt","kind":"function","line":12,"end_line":40}],
                   "remotes":[],"requires":[],"diagnostics":[]}),
        );
        let idx = Index {
            files: vec![f],
            ..empty()
        };
        let result = compose(&idx, &[], &ask("ProcessReceipt"), 200, &[], |_, _, _| {
            Ok(json!({"results":[
                {"id":"f-1","kind":"fix","scope":"project","score":300,"text":long},
                {"id":"f-2","kind":"fix","scope":"project","score":280,"text":long}
            ]}))
        })
        .unwrap();
        check_bytes(&result, 200);
        assert_eq!(result["memories"][0]["id"], "f-1");
        assert_eq!(result["files"][0]["path"], "src/server/Receipts.lua");
        assert_eq!(result["partial"], true);
    }
}
