//! Derived, untrusted Luau metadata. Never save comments, expressions,
//! literal values, prompts or raw test output in the task catalog.
use super::state::State;
use crate::{
    Store,
    intel::index::{Index, Source},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Catalog = BTreeMap<String, Facts>;
const MAX_TASKS: usize = 256;
const MAX_FAILURES: usize = 256;
const ACTIVE_MICROS: i64 = 60 * 60 * 1_000_000;
const MAX_FOCUS: usize = 128;
const ROWS: usize = 8;

pub(super) fn relative(path: &str) -> bool {
    path == ".braindead/tests.json"
        || !path.is_empty()
            && path.len() <= 4096
            && !path.contains([':', '\\'])
            && !path.chars().any(char::is_control)
            && path.split('/').all(|c| {
                !matches!(c, "" | "." | "..")
                    && !c.eq_ignore_ascii_case(".git")
                    && !c.eq_ignore_ascii_case(".braindead")
            })
}

fn digest(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Facts {
    hash: String,
    side: String,
    symbols: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    first_public_line: Option<usize>,
    requires: usize,
    remotes: usize,
    diagnostics: usize,
}

impl From<&Source> for Facts {
    fn from(file: &Source) -> Self {
        Self {
            hash: file.hash.clone(),
            side: file.side.clone(),
            symbols: file.facts.symbols.len(),
            first_public_line: file
                .facts
                .symbols
                .iter()
                .find(|s| !s.kind.starts_with("local"))
                .map(|s| s.line),
            requires: file.facts.requires.len(),
            remotes: file.facts.remotes.len(),
            diagnostics: file.facts.diagnostics.len(),
        }
    }
}

#[derive(Deserialize, Serialize, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Origin {
    Inbox,
    Explicit,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Session {
    pub started: Option<String>,
    pub focus: BTreeSet<String>,
    pub closed: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub failures: BTreeMap<String, Origin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overflow_since: Option<String>,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    touched: i64,
    // Keep the stop-hook comparison independent of interim sync advisories.
    #[serde(default)]
    pub last_finish: BTreeSet<String>,
    // Historical categories only. An unfinished, still active task has
    // never attempted finish and must not show up as a previous handoff.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub last_open: Vec<String>,
    previous: bool,
    // Absent key = unchanged, null digest = new since this task began.
    before: BTreeMap<String, Option<String>>,
}

impl Session {
    pub fn fail(&mut self, id: &str, origin: Origin) {
        if self.failures.contains_key(id) {
            return;
        }
        if self.failures.len() >= MAX_FAILURES {
            self.overflow_since = Some(chrono::Utc::now().to_rfc3339());
        } else {
            self.failures.insert(id.to_owned(), origin);
        }
    }

    fn active(&self, now: i64) -> bool {
        self.running
            && !self.closed
            && self.started.is_some()
            && (0..ACTIVE_MICROS).contains(&now.saturating_sub(self.touched))
    }

    pub fn changed(&self) -> Vec<String> {
        self.before.keys().cloned().collect()
    }

    pub fn select(&mut self, paths: impl IntoIterator<Item = String>) -> Result<()> {
        self.focus.extend(paths.into_iter().filter(|p| relative(p)));
        ensure!(
            self.focus.len() <= MAX_FOCUS,
            "Use a separate task for additional focus paths"
        );
        Ok(())
    }

    pub fn changes(&self, files: &Catalog) -> Value {
        let items: Vec<_> = self
            .before
            .iter()
            .take(ROWS)
            .map(|(path, original)| {
                let change = if original.is_none() {
                    "added"
                } else if files.contains_key(path) {
                    "modified"
                } else {
                    "removed"
                };
                json!({"path":path,"change":change})
            })
            .collect();
        let basis = if self.previous {
            "previous"
        } else if self.started.is_some() {
            "task"
        } else {
            "missing"
        };
        json!({"basis":basis,"total":self.before.len(),"partial":items.len()<self.before.len(),"items":items})
    }

    pub fn summary(&self, files: &Catalog, first: bool) -> Value {
        let mut seen = BTreeSet::new();
        let items: Vec<_> = self
            .focus
            .iter()
            .chain(self.before.keys())
            .chain(files.iter().take_while(|_| self.focus.is_empty())
                .filter(|(_, f)| f.side != "data").map(|(p, _)| p))
            .filter(|p| seen.insert(*p))
            .filter_map(|p| files.get(p).map(|f| (p, f)))
            .take(3)
            .map(|(path, f)| {
                if f.side == "data" {
                    json!({"path":path,"kind":"data"})
                } else {
                    let mut row = json!({"path":path,"side":f.side,"symbols":f.symbols,"requires":f.requires,
                       "remotes":f.remotes,"diagnostics":f.diagnostics});
                    if let Some(line) = f.first_public_line {
                        row["line"] = json!(line);
                    }
                    row
                }
            })
            .collect();
        let scripts = files.values().filter(|f| f.side != "data").count();
        json!({"total":files.len(),"scripts":scripts,"first":first,"source":"index","trusted":false,"items":items})
    }
}

impl State {
    // Keep finished tasks first in line for eviction, then inactive ones.
    // A finish with an evicted key has no baseline and must stay open.
    fn make_room(&mut self, task: &str, now: i64) -> bool {
        if self.tasks.len() < MAX_TASKS || self.tasks.contains_key(task) {
            return false;
        }
        if let Some(key) = self
            .tasks
            .iter()
            .min_by_key(|(_, s)| (!s.closed, s.active(now), s.touched))
            .map(|(key, _)| key.clone())
        {
            self.tasks.remove(&key);
        }
        true
    }

    /// An earlier checkout may no longer match. Never promote these old
    /// categories into the current verdict or disclose the earlier task ID.
    pub fn previous(&self, current: &str) -> Option<Value> {
        let mut tasks = 0usize;
        let mut open = BTreeSet::<&str>::new();
        for (key, session) in &self.tasks {
            if key == current || session.closed || session.last_open.is_empty() {
                continue;
            }
            tasks += 1;
            open.extend(session.last_open.iter().map(String::as_str));
        }
        (tasks != 0).then(|| json!({"tasks":tasks,"open":open,"advisory":true,"current":false}))
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.tasks.len() <= MAX_TASKS
                && self.files.iter().all(|(p, f)| relative(p)
                    && digest(&f.hash)
                    && matches!(
                        f.side.as_str(),
                        "server" | "client" | "shared" | "unknown" | "data"
                    ))
                && self.tasks.iter().all(|(key, s)| digest(key)
                    && s.last_open.len() <= 13
                    && s.last_finish.len() <= 13
                    && s.last_open
                        .iter()
                        .chain(&s.last_finish)
                        .all(|code| matches!(
                            code.as_str(),
                            "missing_baseline"
                                | "index_incomplete"
                                | "memory_incomplete"
                                | "stale_sources"
                                | "tests_missing"
                                | "tests_stale"
                                | "tests_failed"
                                | "tests_inconclusive"
                                | "invalid_reports"
                                | "reports_pending"
                                | "reports_overflow"
                                | "playtest_failed"
                                | "failure_overflow"
                        ))
                    && s.failures.len() <= MAX_FAILURES
                    && s.overflow_since
                        .as_ref()
                        .is_none_or(|t| chrono::DateTime::parse_from_rfc3339(t).is_ok())
                    && s.failures
                        .keys()
                        .all(|id| crate::store::scope_of(id).is_ok_and(|scope| scope == "private"))
                    && s.focus.len() <= MAX_FOCUS
                    && s.focus.iter().all(|p| relative(p))
                    && s.started
                        .as_ref()
                        .is_none_or(|t| chrono::DateTime::parse_from_rfc3339(t).is_ok())
                    && s.before
                        .iter()
                        .all(|(p, old)| relative(p) && old.as_deref().is_none_or(digest))),
            "Invalid private workflow state"
        );
        Ok(())
    }

    /// Scan differences are observations about one checkout. They never
    /// identify which editor or agent made an edit.
    pub fn observe(
        &mut self,
        store: &Store,
        idx: &Index,
        task: &str,
        begin: bool,
        first: bool,
    ) -> Result<(bool, Value)> {
        let now = chrono::Utc::now().timestamp_micros();
        let mut out = json!({});
        if self.make_room(task, now) {
            out["task_evicted"] = json!(true);
        }
        let mut current: Catalog = idx
            .files
            .iter()
            .map(|f| (f.path.clone(), Facts::from(f)))
            .collect();
        let (extra, uncertain) = crate::regression::workflow_inputs(store, idx)?;
        for (path, hash) in extra {
            current.insert(
                path,
                Facts {
                    hash,
                    side: "data".into(),
                    ..Default::default()
                },
            );
        }
        let incomplete = uncertain
            || idx.stats["skipped"] != 0
            || idx.warnings.iter().any(|w| w.contains("scan limit"));
        // A missing file in an incomplete scan is not evidence of deletion.
        if incomplete {
            let absent: Vec<_> = self
                .files
                .keys()
                .filter(|p| !current.contains_key(*p))
                .cloned()
                .collect();
            for path in absent {
                if let Some(facts) = self.files.remove(&path) {
                    current.insert(path, facts);
                }
            }
        }
        let active = self.tasks.values().any(|s| s.active(now));
        let fresh = self.tasks.get(task).is_none_or(|s| begin && s.closed);
        // A parallel begin takes its own starting point. Changes observed
        // before it belong to the already active checkout interval.
        let parallel = begin && fresh && active;
        if fresh {
            self.tasks.insert(task.to_owned(), Session::default());
        }
        if !first {
            let mut changed = Vec::new();
            for (p, f) in &current {
                let old = self.files.get(p).map(|prior| &prior.hash);
                if old != Some(&f.hash) {
                    changed.push((p, old, Some(&f.hash)));
                }
            }
            for (p, f) in &self.files {
                if !current.contains_key(p) {
                    changed.push((p, Some(&f.hash), None));
                }
            }
            if parallel && !changed.is_empty() {
                let items: Vec<_> = changed
                    .iter()
                    .take(ROWS)
                    .map(|(path, old, new)| {
                        let change = if old.is_none() {
                            "added"
                        } else if new.is_none() {
                            "removed"
                        } else {
                            "modified"
                        };
                        json!({"path":path,"change":change})
                    })
                    .collect();
                out["observed"] = json!({"total":changed.len(),"items":items,
                    "partial":changed.len()>ROWS,"advisory":true,"basis":"previous"});
            }
            for (id, session) in &mut self.tasks {
                if id == task && parallel {
                    continue;
                }
                if id != task && session.closed {
                    if !changed.is_empty() {
                        // Another task changed the checkout. A later finish
                        // must not reuse this old completion as a fresh start.
                        session.started = None;
                        session.before.clear();
                    }
                    continue;
                }
                if session.closed && !changed.is_empty() {
                    *session = Session::default();
                    session.previous = true;
                } else if id == task && fresh && !changed.is_empty() {
                    session.previous = true;
                }
                for &(path, old, new) in &changed {
                    let original = session
                        .before
                        .entry(path.clone())
                        .or_insert_with(|| old.cloned());
                    if original.as_ref() == new {
                        session.before.remove(path);
                    }
                }
            }
        }
        self.files = current;
        let session = self.tasks.entry(task.to_owned()).or_default();
        session.touched = now;
        if begin {
            session.running = true;
            session.started.get_or_insert_with(|| {
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
            });
        }
        Ok((incomplete, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::{dispatch, state::Locked};

    #[test]
    fn failure_storage_is_bounded_and_overflow_cannot_be_reviewed_away() {
        let mut session = Session::default();
        for n in 0..=MAX_FAILURES {
            session.fail(&format!("l-{n:016x}"), Origin::Inbox);
        }
        assert_eq!(session.failures.len(), MAX_FAILURES);
        assert!(session.overflow_since.is_some());
        session.failures.clear();
        assert!(session.overflow_since.is_some());
    }

    #[test]
    fn abandoned_begins_and_a_full_task_table_do_not_hide_changes_or_prevent_progress() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("game");
        std::fs::create_dir(&root).unwrap();
        let store = Store::open_in(&root, true, Some(tmp.path().join("private"))).unwrap();
        let now = chrono::Utc::now();
        {
            let (guard, mut state) = Locked::load(&store).unwrap();
            for n in 0..MAX_TASKS {
                let key = blake3::hash(format!("old{n}").as_bytes()).to_string();
                state.tasks.insert(
                    key,
                    Session {
                        started: Some(now.to_rfc3339()),
                        running: true,
                        touched: now.timestamp_micros() - 2 * ACTIVE_MICROS + n as i64,
                        ..Session::default()
                    },
                );
            }
            guard.save(&state).unwrap();
        }
        std::fs::write(root.join("New.luau"), "return 1").unwrap();
        let fresh = dispatch(&store, "begin", json!({"task":"fresh"})).unwrap();
        assert_eq!(fresh["task_evicted"], true);
        assert_eq!(fresh["changes"]["total"], 1);
        let evicted = dispatch(&store, "finish", json!({"task":"old0"})).unwrap();
        assert_eq!(evicted["complete"], false);
        assert_eq!(evicted["open"], json!(["missing_baseline"]));
        let (_lock, state) = Locked::load(&store).unwrap();
        assert_eq!(state.tasks.len(), MAX_TASKS);
        assert!(
            state
                .tasks
                .contains_key(&blake3::hash(b"fresh").to_string())
        );
    }
}
