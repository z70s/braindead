//! Test obligation check for the agent workflow.
//!
//! [`check`] answers one question for a set of changed project paths: do the
//! changes need regression tests, and is there current, source-bound evidence
//! that those tests passed? It never runs a command, opens Studio or writes
//! anything. It reads only this project's declared tests, its accepted
//! regression baseline, the given index and this project's private regression
//! records written by `regress --run`.
//!
//! Evidence counts only when it is bound to the current snapshot digest from
//! [`crate::regression::plan`]: a regression record of the test with that
//! snapshot (recorded at or after `started` when given), or an accepted
//! baseline that still matches every changed path. Imported playtest reports
//! (`learn`) carry no snapshot and are only counted, never credited. Anything
//! uncertain, truncated or unrecognised keeps the result open.

use crate::intel::{graph, index::Index, mapping};
use crate::store::Store;
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, FixedOffset};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// Largest script read to confirm its indexed content; larger stays open.
const MAX_SCRIPT_BYTES: u64 = 16 * 1024 * 1024;
/// Tolerated lead of a record's own time over the time the store saved it.
const CLOCK_SLACK_SECONDS: i64 = 5;
/// Tests a run summary lists at most (the runner's own limit).
const SUMMARY_TESTS: usize = 32;
/// Most changed paths one check accepts.
const MAX_INPUT: usize = 4096;
/// Most scripts handed to the plan as explicit changes (its own limit).
const MAX_EXPLICIT: usize = 64;
/// Longest accepted path, matching the regression configuration.
const MAX_PATH_LEN: usize = 512;
/// Rows reported per list.
const MAX_ROWS: usize = 50;
/// Longest error text taken over from the plan.
const MAX_ERROR: usize = 240;
/// Tag and first line of `regress --run` records.
const RECORD_TAG: &str = "braindead-regression";
const TESTS_FILE: &str = ".braindead/tests.json";

/// Data formats that map to Roblox instances wherever they are stored.
const DATA_SUFFIXES: [&str; 6] = [
    ".rbxm",
    ".rbxmx",
    ".rbxl",
    ".rbxlx",
    ".model.json",
    ".meta.json",
];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Kind {
    /// Luau source.
    Script,
    /// Non-Luau file in a source root or an instance data file.
    Data,
    /// Root file that changes mapping or require resolution.
    Project,
    /// The regression test declaration.
    Config,
    /// Not part of the game: documentation, tooling, VCS internals.
    Ignored,
    /// Not a safe project-relative path.
    Invalid,
}

impl Kind {
    fn relevant(self) -> bool {
        matches!(
            self,
            Kind::Script | Kind::Data | Kind::Project | Kind::Config
        )
    }
}

fn is_script(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".luau") || lower.ends_with(".lua")
}

fn project_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".project.json")
        || matches!(
            lower.as_str(),
            "renium.project.jsonc" | ".luaurc" | "wally.toml" | "wally.lock"
        )
}

/// Normalises separators and a leading `./`; `None` for unsafe paths.
fn normalize(raw: &str) -> Option<String> {
    let mut path = raw.trim().replace('\\', "/");
    while let Some(rest) = path.strip_prefix("./") {
        path = rest.to_owned();
    }
    let safe = !path.is_empty()
        && path.len() <= MAX_PATH_LEN
        && !path.starts_with('/')
        && !path.contains([':', '*', '?', '"', '<', '>', '|'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|c| !matches!(c, "" | "." | "..") && c.trim_end_matches([' ', '.']) == c);
    safe.then_some(path)
}

fn classify(path: &str, roots: &BTreeSet<&str>) -> Kind {
    let first = path.split('/').next().unwrap_or_default();
    if first.eq_ignore_ascii_case(".git") {
        return Kind::Ignored;
    }
    if first.eq_ignore_ascii_case(".braindead") {
        return if path.eq_ignore_ascii_case(TESTS_FILE) {
            Kind::Config
        } else {
            // Notes and caches; linked memories reach the plan on their own.
            Kind::Ignored
        };
    }
    if path
        .split('/')
        .any(|c| c.eq_ignore_ascii_case(".git") || c.eq_ignore_ascii_case(".braindead"))
    {
        return Kind::Invalid;
    }
    if is_script(path) {
        return Kind::Script;
    }
    if !path.contains('/') && project_file(path) {
        return Kind::Project;
    }
    let lower = path.to_ascii_lowercase();
    if (path.contains('/') && roots.contains(first))
        || DATA_SUFFIXES.iter().any(|s| lower.ends_with(s))
    {
        return Kind::Data;
    }
    Kind::Ignored
}

fn is_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// How a changed script on disk relates to the index the snapshot is built from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Disk {
    /// The file content hashes to the indexed value.
    Current,
    /// Indexed, but the file is gone, unreadable or has other content.
    Stale,
    /// Present on disk but not indexed: no snapshot binds its content.
    Unindexed,
    /// Neither indexed nor present.
    Deleted,
}

/// Hash of a script exactly as the index computes it (UTF-8, CRLF as LF).
fn content_hash(file: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(file).ok()?;
    if !meta.is_file() || meta.len() > MAX_SCRIPT_BYTES {
        return None;
    }
    let text = String::from_utf8(fs::read(file).ok()?).ok()?;
    let text = if text.contains("\r\n") {
        text.replace("\r\n", "\n")
    } else {
        text
    };
    Some(blake3::hash(text.as_bytes()).to_hex().to_string())
}

fn disk_state(root: &Path, path: &str, indexed: Option<&str>) -> Disk {
    let file = root.join(path);
    match indexed {
        Some(hash) if content_hash(&file).as_deref() == Some(hash) => Disk::Current,
        Some(_) => Disk::Stale,
        None => match fs::symlink_metadata(&file) {
            Err(e) if e.kind() == ErrorKind::NotFound => Disk::Deleted,
            // Anything else, an unreadable entry included, may still exist.
            _ => Disk::Unindexed,
        },
    }
}

/// A `regress --run` test record.
struct Record {
    id: String,
    run: String,
    test: String,
    outcome: String,
    snapshot: String,
    recorded: DateTime<FixedOffset>,
}

/// A `regress --run` run summary, written after all of its test records.
struct RunSummary {
    snapshot: String,
    accepted: bool,
    tests: Vec<String>,
    recorded: DateTime<FixedOffset>,
}

enum Parsed {
    Test(Record),
    Run(String, RunSummary),
}

/// Parses a tagged record. `None` means damaged or tampered: a repeated key,
/// a missing or malformed field, a run tag that does not match, or a record
/// time later than the time the store saved it.
fn parse_record(
    id: &str,
    text: &str,
    tags: &[String],
    stored: Option<DateTime<FixedOffset>>,
) -> Option<Parsed> {
    let mut lines = text.lines();
    if lines.next()? != crate::runner::MARKER {
        return None;
    }
    let mut fields: HashMap<&str, &str> = HashMap::new();
    let mut listed = Vec::new();
    for line in lines {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "record" | "run" | "test" | "outcome" | "snapshot" | "recorded" | "accepted" => {
                if fields.insert(key, value).is_some() {
                    return None;
                }
            }
            "tests" => listed.push(value.to_owned()),
            _ => {}
        }
    }
    let run = *fields.get("run")?;
    let snapshot = *fields.get("snapshot")?;
    let recorded = DateTime::parse_from_rfc3339(fields.get("recorded")?).ok()?;
    let plausible =
        stored.is_some_and(|at| recorded <= at + chrono::Duration::seconds(CLOCK_SLACK_SECONDS));
    let run_tag = format!("run-{run}");
    if !is_hex(run, 16) || !is_hex(snapshot, 64) || !plausible || !tags.contains(&run_tag) {
        return None;
    }
    match *fields.get("record")? {
        "test" => Some(Parsed::Test(Record {
            id: id.to_owned(),
            run: run.to_owned(),
            test: (*fields.get("test")?).to_owned(),
            outcome: (*fields.get("outcome")?).to_owned(),
            snapshot: snapshot.to_owned(),
            recorded,
        })),
        "run" => Some(Parsed::Run(
            run.to_owned(),
            RunSummary {
                snapshot: snapshot.to_owned(),
                accepted: *fields.get("accepted")? == "true",
                tests: listed,
                recorded,
            },
        )),
        _ => None,
    }
}

/// Status of one test and the evidence that decided it.
struct Verdict {
    status: &'static str,
    evidence: &'static str,
    record: Option<String>,
    recorded: Option<DateTime<FixedOffset>>,
}

/// The private regression records of this project, grouped for lookup.
struct Evidence<'a> {
    tests: HashMap<String, Vec<Record>>,
    runs: HashMap<String, Vec<RunSummary>>,
    digest: &'a str,
    started: Option<DateTime<FixedOffset>>,
}

impl Evidence<'_> {
    /// A passing record counts only when its run finished with a summary on
    /// the same snapshot that lists the test (or lists the most it can).
    fn complete(&self, r: &Record) -> bool {
        self.runs.get(&r.run).is_some_and(|all| {
            all.iter().any(|s| {
                s.snapshot == r.snapshot
                    && s.recorded >= r.recorded
                    && (s.tests.len() >= SUMMARY_TESTS || s.tests.contains(&r.test))
            })
        })
    }

    /// Time of the newest accepted run on the current snapshot, if recorded.
    fn accepted_at(&self) -> Option<DateTime<FixedOffset>> {
        self.runs
            .values()
            .flatten()
            .filter(|s| s.accepted && s.snapshot == self.digest)
            .map(|s| s.recorded)
            .max()
    }

    fn judge(&self, id: &str, baseline: bool) -> Verdict {
        let list = self.tests.get(id).map(Vec::as_slice).unwrap_or_default();
        let newest = |r: &&Record| (r.recorded, r.id.clone());
        let bound = list
            .iter()
            .filter(|r| is_hex(self.digest, 64) && r.snapshot == self.digest)
            .max_by_key(newest);
        let since_start = |at: DateTime<FixedOffset>| self.started.is_none_or(|s| at >= s);
        let found = |status, evidence, r: &Record| Verdict {
            status,
            evidence,
            record: Some(r.id.clone()),
            recorded: Some(r.recorded),
        };
        let verdict = match bound {
            // The newest result on this exact content decides, whenever it ran.
            Some(r) if r.outcome == "failed" => found("failed", "record", r),
            Some(r) if r.outcome != "passed" => found("inconclusive", "record", r),
            Some(r) if self.complete(r) && since_start(r.recorded) => found("passed", "record", r),
            _ if baseline => Verdict {
                status: "passed",
                evidence: "baseline",
                record: None,
                recorded: self.accepted_at(),
            },
            Some(r) if !self.complete(r) => found("inconclusive", "incomplete_run", r),
            None if list.is_empty() => Verdict {
                status: "missing",
                evidence: "none",
                record: None,
                recorded: None,
            },
            _ => Verdict {
                status: "stale",
                evidence: "outdated",
                record: None,
                recorded: None,
            },
        };
        if verdict.status != "passed" {
            return verdict;
        }
        // A later failure on any content outranks an older success. Without
        // a known acceptance time every failure is treated as later.
        let later = list
            .iter()
            .filter(|r| r.outcome == "failed" && verdict.recorded.is_none_or(|at| r.recorded > at))
            .max_by_key(newest);
        match later {
            Some(r) => found("failed", "newer_failure", r),
            None => verdict,
        }
    }
}

/// Test status order: the first that applies decides the overall status.
const SEVERITY: [&str; 5] = ["failed", "missing", "stale", "inconclusive", "passed"];

fn worst<'a>(statuses: impl Iterator<Item = &'a str>) -> &'a str {
    statuses
        .min_by_key(|s| SEVERITY.iter().position(|x| x == s).unwrap_or(0))
        .unwrap_or("passed")
}

fn hint(status: &str, reason: &str) -> &'static str {
    match (status, reason) {
        ("not_required", _) => "No relevant changes. No regression tests are required.",
        (_, "not_initialized") => {
            "Run braindead init, then declare tests for the changed scripts in .braindead/tests.json."
        }
        (_, "no_test_config") => {
            "Declare regression tests covering the changed paths in .braindead/tests.json."
        }
        (_, "invalid_test_config") => {
            "Fix .braindead/tests.json, then check again. Nothing counts as tested until it loads."
        }
        (_, "uncovered") => {
            "Add or extend a test in .braindead/tests.json whose paths list or require the uncovered scripts."
        }
        (_, "removed_unverified") => {
            "Deleted scripts need current evidence from every declared test. Sync Studio, run the full suite with braindead regress --run, then check again."
        }
        (_, "index_stale" | "unindexed_scripts") => {
            "The index does not match the changed scripts. Rescan the project, then check again."
        }
        ("failed", _) => {
            "Fix the failing tests, sync Studio with the project, then run braindead regress --run."
        }
        ("missing" | "stale", _) => {
            "Sync Studio with the project, then run braindead regress --run to record current evidence."
        }
        ("passed", _) => "Current evidence covers every relevant change.",
        _ => {
            "The evidence is incomplete. Resolve the listed uncertainty, then run braindead regress --run again."
        }
    }
}

fn result(status: &str, reason: &str, extra: Value) -> Value {
    let mut out = json!({
        "status": status,
        "open": status != "passed" && status != "not_required",
        "reason": reason,
        "next": hint(status, reason),
    });
    if let (Some(obj), Value::Object(more)) = (out.as_object_mut(), extra) {
        obj.extend(more);
    }
    out
}

fn capped(items: impl IntoIterator<Item = String>) -> (Vec<String>, usize) {
    let all: Vec<String> = items.into_iter().collect();
    let total = all.len();
    (all.into_iter().take(MAX_ROWS).collect(), total)
}

fn strings(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// Checks whether the changed `paths` need regression tests and whether
/// current evidence shows those tests passed. `started` is the RFC 3339
/// instant the task began; records before it do not count.
pub(super) fn check(
    store: &Store,
    idx: &Index,
    paths: &[String],
    started: Option<&str>,
) -> Result<Value> {
    let started = started
        .map(|s| DateTime::parse_from_rfc3339(s).context("Invalid start time, expected RFC 3339"))
        .transpose()?;
    ensure!(
        paths.len() <= MAX_INPUT,
        "List at most {MAX_INPUT} changed paths"
    );

    // Classify against the source roots the regression snapshot tracks.
    let roots: BTreeSet<&str> = idx
        .files
        .iter()
        .filter_map(|f| f.path.split_once('/').map(|(first, _)| first))
        .collect();
    let mut changed: BTreeMap<String, Kind> = BTreeMap::new();
    let mut invalid = 0usize;
    for raw in paths {
        match normalize(raw) {
            Some(p) => {
                let kind = classify(&p, &roots);
                if kind == Kind::Invalid {
                    invalid += 1;
                } else {
                    changed.insert(p, kind);
                }
            }
            None => invalid += 1,
        }
    }
    let relevant: Vec<(&String, Kind)> = changed
        .iter()
        .filter(|(_, k)| k.relevant())
        .map(|(p, k)| (p, *k))
        .collect();
    let ignored = changed.len() - relevant.len();
    let summary = json!({
        "total": paths.len(),
        "relevant": relevant.len(),
        "scripts": relevant.iter().filter(|(_, k)| *k == Kind::Script).count(),
        "ignored": ignored,
        "invalid": invalid,
    });

    if relevant.is_empty() && invalid == 0 {
        let reason = if paths.is_empty() {
            "no_changes"
        } else {
            "no_relevant_changes"
        };
        return Ok(result("not_required", reason, json!({"changed": summary})));
    }
    if !store.ready() {
        return Ok(result(
            "missing",
            "not_initialized",
            json!({"changed": summary}),
        ));
    }
    match fs::symlink_metadata(store.root.join(TESTS_FILE)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let (uncovered, total) = capped(
                relevant
                    .iter()
                    .filter(|(_, k)| *k == Kind::Script)
                    .map(|(p, _)| (*p).clone()),
            );
            return Ok(result(
                "missing",
                "no_test_config",
                json!({"changed": summary, "uncovered": uncovered, "uncovered_total": total}),
            ));
        }
        Err(e) => return Err(e.into()),
        Ok(_) => {}
    }

    // The plan revalidates configuration, memories and baseline. Scripts go in
    // as explicit changes so their dependent tests are selected even when the
    // working tree already matches the baseline.
    let scripts: Vec<&str> = relevant
        .iter()
        .filter(|(_, k)| *k == Kind::Script)
        .map(|(p, _)| p.as_str())
        .collect();
    let truncated = scripts.len() > MAX_EXPLICIT;
    let explicit = scripts
        .iter()
        .take(MAX_EXPLICIT)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    let edges = mapping::resolve(&store.root, &idx.files);
    let plan = match crate::regression::plan(
        store,
        idx,
        &edges,
        (!explicit.is_empty()).then_some(explicit.as_str()),
    ) {
        Ok(plan) => plan,
        Err(e) => {
            let error: String = format!("{e:#}").chars().take(MAX_ERROR).collect();
            return Ok(result(
                "missing",
                "invalid_test_config",
                json!({"changed": summary, "error": error}),
            ));
        }
    };

    let digest = plan["digest"].as_str().unwrap_or_default();
    let acceptable = plan["acceptable"] == true;
    let baseline = plan["baseline"].as_str().unwrap_or("invalid");
    let all = plan["all"] == true;
    let selected = plan["selected"].as_array().cloned().unwrap_or_default();
    let skipped = plan["skipped"].as_array().cloned().unwrap_or_default();
    let changed_rows = plan["changed"].as_array().cloned().unwrap_or_default();
    let changes_complete = plan["changed_total"].as_u64() == Some(changed_rows.len() as u64);
    // The accepted baseline matches the current snapshot when nothing but
    // the explicit paths is listed (an explicit row means its content equals
    // the baseline) and no test definition changed since.
    let baseline_current = baseline == "accepted"
        && acceptable
        && !all
        && changes_complete
        && changed_rows.iter().all(|r| r["change"] == "explicit")
        && selected.iter().all(|t| {
            strings(&t["reasons"])
                .iter()
                .all(|r| !matches!(*r, "new_test" | "config_changed"))
        });

    // The snapshot binds script content through the index hashes, so every
    // changed script must still hash to its indexed value on disk.
    let indexed: HashMap<&str, &str> = idx
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.hash.as_str()))
        .collect();
    // Data outside the indexed source roots is not part of the snapshot.
    let unbound: Vec<String> = relevant
        .iter()
        .filter(|(p, k)| {
            *k == Kind::Data
                && !p
                    .split_once('/')
                    .is_some_and(|(first, _)| roots.contains(first))
        })
        .map(|(p, _)| (*p).clone())
        .collect();

    // Coverage: a script is covered by a selected test that lists it, reaches
    // it through its dependencies, or was selected because of it.
    let impact = graph::impact_index(&edges);
    let mut uncovered = Vec::new();
    let mut mismatched = Vec::new();
    let mut unindexed = Vec::new();
    let mut deleted = Vec::new();
    let mut deleted_uncovered = Vec::new();
    for script in &scripts {
        let mut reached: BTreeSet<String> = impact(script, usize::MAX)
            .into_iter()
            .map(|i| i.path)
            .collect();
        reached.insert((*script).to_owned());
        let marker = format!(" by {script} depth ");
        let covered = selected.iter().any(|t| {
            strings(&t["paths"]).iter().any(|p| reached.contains(*p))
                || strings(&t["reasons"]).iter().any(|r| {
                    r.contains(&marker)
                        || *r == format!("changed:{script}")
                        || (r.starts_with("memory_path:") && r.ends_with(&format!(":{script}")))
                })
        });
        let state = disk_state(&store.root, script, indexed.get(script).copied());
        let path = (*script).to_owned();
        match state {
            Disk::Current | Disk::Stale => {
                if state == Disk::Stale {
                    mismatched.push(path.clone());
                }
                if !covered {
                    uncovered.push(path);
                }
            }
            Disk::Unindexed => unindexed.push(path),
            Disk::Deleted if covered => deleted.push(path),
            Disk::Deleted => deleted_uncovered.push(path),
        }
    }

    // Evidence from this project's private regression records only.
    let (entries, _) = store.all(Some("private"))?;
    let mut evidence = Evidence {
        tests: HashMap::new(),
        runs: HashMap::new(),
        digest,
        started,
    };
    let mut unverified_reports = 0usize;
    let mut damaged = 0usize;
    let mut damaged_current = 0usize;
    let current_line = format!("snapshot={digest}");
    for e in &entries {
        if e.kind != "playtest" {
            continue;
        }
        if !e.tags.iter().any(|t| t == RECORD_TAG) {
            // Imported reports carry no snapshot; they are counted, never credited.
            if started.is_none_or(|s| e.updated_at().is_some_and(|u| u >= s)) {
                unverified_reports += 1;
            }
            continue;
        }
        match parse_record(&e.id, &e.text, &e.tags, e.updated_at()) {
            Some(Parsed::Test(r)) => evidence.tests.entry(r.test.clone()).or_default().push(r),
            Some(Parsed::Run(run, s)) => evidence.runs.entry(run).or_default().push(s),
            None => {
                damaged += 1;
                if !digest.is_empty() && e.text.lines().any(|l| l == current_line) {
                    damaged_current += 1;
                }
            }
        }
    }

    let mut uncertain: Vec<&'static str> = Vec::new();
    if !mismatched.is_empty() {
        uncertain.push("index_stale");
    }
    if !unindexed.is_empty() {
        uncertain.push("unindexed_scripts");
    }
    if !unbound.is_empty() {
        uncertain.push("unbound_paths");
    }
    if damaged_current > 0 {
        uncertain.push("damaged_records");
    }
    if !acceptable || !is_hex(digest, 64) {
        uncertain.push("snapshot_uncertain");
    }
    if truncated {
        uncertain.push("too_many_scripts");
    }
    if invalid > 0 {
        uncertain.push("invalid_paths");
    }
    if !changes_complete {
        uncertain.push("changes_capped");
    }
    // An old baseline never vouches for content the snapshot cannot see, for
    // deleted scripts, or alongside any other doubt.
    let baseline_ok = baseline_current
        && uncertain.is_empty()
        && deleted.is_empty()
        && deleted_uncovered.is_empty();

    let mut tests = Vec::new();
    for t in &selected {
        let id = t["id"].as_str().unwrap_or_default();
        let v = evidence.judge(id, baseline_ok);
        tests.push(json!({
            "id": id, "status": v.status, "evidence": v.evidence,
            "record": v.record, "recorded": v.recorded.map(|at| at.to_rfc3339()),
        }));
    }
    // A deleted script nothing depends on any more is closed only by fresh
    // passing records of every declared test on the current snapshot.
    let full_suite = !deleted_uncovered.is_empty() && {
        let ids: Vec<&str> = selected
            .iter()
            .chain(&skipped)
            .filter_map(|t| t["id"].as_str())
            .collect();
        !ids.is_empty()
            && ids.iter().all(|id| {
                let v = evidence.judge(id, false);
                v.status == "passed" && v.evidence == "record"
            })
    };

    let tested = worst(tests.iter().filter_map(|t| t["status"].as_str()));
    let (status, reason) = if tested == "failed" {
        ("failed", "tests_failed")
    } else if !uncovered.is_empty() {
        ("missing", "uncovered")
    } else if !deleted_uncovered.is_empty() && !full_suite {
        ("missing", "removed_unverified")
    } else if tests.is_empty() && !baseline_ok && !full_suite {
        // Relevant changes, yet nothing selected vouches for them.
        (
            "inconclusive",
            uncertain.first().copied().unwrap_or("no_tests_selected"),
        )
    } else if tested != "passed" {
        (
            tested,
            match tested {
                "missing" => "evidence_missing",
                "stale" => "evidence_stale",
                _ => "evidence_inconclusive",
            },
        )
    } else if !uncertain.is_empty() {
        ("inconclusive", uncertain[0])
    } else if baseline_ok && tests.iter().all(|t| t["evidence"] == "baseline") {
        ("passed", "baseline_current")
    } else {
        ("passed", "records_current")
    };

    let (uncovered, uncovered_total) = capped(uncovered);
    let (removed, removed_total) = capped(deleted.iter().chain(&deleted_uncovered).cloned());
    let (unverified, unverified_total) =
        capped(mismatched.iter().chain(&unindexed).chain(&unbound).cloned());
    let tests_total = tests.len();
    let tests = &tests[..tests.len().min(MAX_ROWS)];
    Ok(result(
        status,
        reason,
        json!({
            "changed": summary,
            "uncovered": uncovered,
            "uncovered_total": uncovered_total,
            "unindexed": unindexed.len() + removed_total,
            "removed": removed,
            "removed_total": removed_total,
            "unverified_paths": unverified,
            "unverified_paths_total": unverified_total,
            "tests": tests,
            "tests_total": tests_total,
            "baseline": baseline,
            "snapshot": digest,
            "uncertain": uncertain,
            "unverified_reports": unverified_reports,
            "damaged_records": damaged,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Args;
    use crate::intel::index;
    use std::fs;
    use std::path::{Path, PathBuf};

    struct Game {
        _temp: tempfile::TempDir,
        root: PathBuf,
        store: Store,
    }

    const FILES: &[(&str, &str)] = &[
        ("src/A.luau", "local B = require(script.Parent.B)\nreturn B"),
        ("src/B.luau", "return 1"),
        ("src/Loose.luau", "return 2"),
        (
            "tests/ATest.luau",
            "local A = require(script.Parent.Parent.src.A)\nreturn A",
        ),
    ];

    impl Game {
        fn new(tests: bool) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("game");
            fs::create_dir_all(root.join(".braindead")).unwrap();
            for (path, data) in FILES {
                write(&root, path, data);
            }
            if tests {
                write(
                    &root,
                    TESTS_FILE,
                    &json!({"schema":1,"tests":[{"id":"a_chain",
                        "paths":["tests/ATest.luau"],"check":"AChainPassed","timeout":60}]})
                    .to_string(),
                );
            }
            let store = Store::open_in(&root, true, Some(temp.path().join("home"))).unwrap();
            Game {
                _temp: temp,
                root,
                store,
            }
        }

        fn idx(&self) -> Index {
            index::build(
                &self.store.root,
                &self.store.auxiliary("index").unwrap(),
                false,
            )
            .unwrap()
        }

        fn check(&self, paths: &[&str], started: Option<&str>) -> Value {
            self.check_with(&self.idx(), paths, started)
        }

        fn check_with(&self, idx: &Index, paths: &[&str], started: Option<&str>) -> Value {
            let paths: Vec<String> = paths.iter().map(|p| (*p).to_owned()).collect();
            check(&self.store, idx, &paths, started).unwrap()
        }

        fn accept(&self) {
            let digest = self.digest("src/A.luau");
            crate::regression::accept(&self.store, &self.idx(), &digest).unwrap();
        }

        fn digest(&self, explicit: &str) -> String {
            let idx = self.idx();
            let edges = mapping::resolve(&self.store.root, &idx.files);
            let plan = crate::regression::plan(&self.store, &idx, &edges, Some(explicit)).unwrap();
            plan["digest"].as_str().unwrap().to_owned()
        }

        /// A complete `regress --run` run of one test: its record and summary.
        fn record(&self, test: &str, outcome: &str, snapshot: &str, recorded: &str) {
            let run = self.record_only(test, outcome, snapshot, recorded);
            let text = format!(
                "{}\nrecord=run\nrun={run}\nrecorded={recorded}\nconfig={}\nsnapshot={snapshot}\nbaseline=none\noutcome={outcome}\naccepted=false\naccept=tests_failed\ntests={test}\n",
                crate::runner::MARKER,
                "0".repeat(64)
            );
            self.private(
                &text,
                &format!("{RECORD_TAG},regression,{outcome},run-{run},run-summary"),
            );
        }

        /// A test record whose run never wrote its summary. Returns the run id.
        fn record_only(&self, test: &str, outcome: &str, snapshot: &str, recorded: &str) -> String {
            static RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let run = format!(
                "{:016x}",
                RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            );
            let text = format!(
                "{}\nrecord=test\nrun={run}\nrecorded={recorded}\nconfig={}\nsnapshot={snapshot}\nbaseline=none\ntest={test}\noutcome={outcome}\n",
                crate::runner::MARKER,
                "0".repeat(64)
            );
            self.private(
                &text,
                &format!("{RECORD_TAG},regression,{outcome},run-{run}"),
            );
            run
        }

        fn private(&self, text: &str, tags: &str) {
            self.store
                .write(
                    &Args {
                        kind: Some("playtest".into()),
                        scope: Some("private".into()),
                        title: Some("Playtest".into()),
                        text: Some(text.into()),
                        tags: Some(tags.into()),
                        ..Default::default()
                    },
                    false,
                )
                .unwrap();
        }
    }

    fn write(root: &Path, rel: &str, data: &str) {
        let file = root.join(rel);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data).unwrap();
    }

    /// Record times; they must not lie after the real time the store saves them.
    const NOW: &str = "2026-01-01T00:00:00Z";
    const BEFORE: &str = "2025-12-31T23:00:00Z";
    const OLD: &str = "2025-01-01T00:00:00Z";

    #[test]
    fn no_or_irrelevant_changes_need_nothing() {
        let g = Game::new(false);
        let none = g.check(&[], None);
        assert_eq!(none["status"], "not_required");
        assert_eq!(none["open"], false);
        assert_eq!(none["reason"], "no_changes");
        let docs = g.check(&["README.md", "docs/guide.md", ".git/HEAD"], None);
        assert_eq!(docs["status"], "not_required");
        assert_eq!(docs["changed"]["ignored"], 3);
    }

    #[test]
    fn invalid_paths_stay_open_and_bad_start_time_is_rejected() {
        let g = Game::new(false);
        let out = g.check(&["../outside.luau"], None);
        assert_eq!(out["open"], true);
        assert_eq!(out["changed"]["invalid"], 1);
        let paths = vec!["src/A.luau".to_owned()];
        assert!(check(&g.store, &g.idx(), &paths, Some("yesterday")).is_err());
    }

    #[test]
    fn uninitialized_store_reports_missing_tests() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("game");
        fs::create_dir_all(&root).unwrap();
        let store = Store::open_in(&root, false, Some(temp.path().join("home"))).unwrap();
        let idx = Index {
            files: vec![],
            stats: json!({"skipped":0}),
            warnings: vec![],
        };
        let out = check(&store, &idx, &["src/A.luau".to_owned()], None).unwrap();
        assert_eq!(out["status"], "missing");
        assert_eq!(out["reason"], "not_initialized");
        assert_eq!(out["open"], true);
    }

    #[test]
    fn changes_without_test_configuration_are_missing() {
        let g = Game::new(false);
        let out = g.check(&["src/A.luau", "README.md"], None);
        assert_eq!(out["status"], "missing");
        assert_eq!(out["reason"], "no_test_config");
        assert_eq!(out["uncovered"], json!(["src/A.luau"]));
        assert_eq!(out["open"], true);
    }

    #[test]
    fn invalid_configuration_is_missing_and_open() {
        let g = Game::new(false);
        write(&g.root, TESTS_FILE, "{\"schema\":1,\"tests\":[]}");
        let out = g.check(&["src/A.luau"], None);
        assert_eq!(out["status"], "missing");
        assert_eq!(out["reason"], "invalid_test_config");
        assert!(out["error"].as_str().unwrap().contains("tests"));
    }

    #[test]
    fn covered_change_without_evidence_is_missing() {
        let g = Game::new(true);
        let out = g.check(&["src/B.luau"], None);
        assert_eq!(out["status"], "missing");
        assert_eq!(out["reason"], "evidence_missing");
        assert_eq!(out["uncovered_total"], 0);
        assert_eq!(out["tests"][0]["id"], "a_chain");
        assert_eq!(out["tests"][0]["status"], "missing");
    }

    #[test]
    fn script_no_test_reaches_is_uncovered() {
        let g = Game::new(true);
        let out = g.check(&["src/Loose.luau"], None);
        assert_eq!(out["status"], "missing");
        assert_eq!(out["reason"], "uncovered");
        assert_eq!(out["uncovered"], json!(["src/Loose.luau"]));
    }

    #[test]
    fn current_passing_record_passes_and_closes() {
        let g = Game::new(true);
        let digest = g.digest("src/A.luau");
        g.record("a_chain", "passed", &digest, NOW);
        let out = g.check(&["src/A.luau"], Some(BEFORE));
        assert_eq!(out["status"], "passed", "{out}");
        assert_eq!(out["open"], false);
        assert_eq!(out["reason"], "records_current");
        assert_eq!(out["tests"][0]["evidence"], "record");
    }

    #[test]
    fn failing_record_fails() {
        let g = Game::new(true);
        let digest = g.digest("src/A.luau");
        g.record("a_chain", "passed", &digest, OLD);
        g.record("a_chain", "failed", &digest, NOW);
        let out = g.check(&["src/A.luau"], None);
        assert_eq!(out["status"], "failed");
        assert_eq!(out["open"], true);
    }

    #[test]
    fn records_for_other_snapshots_or_before_start_are_stale() {
        let g = Game::new(true);
        g.record("a_chain", "passed", &"a".repeat(64), NOW);
        assert_eq!(g.check(&["src/A.luau"], None)["status"], "stale");

        let g = Game::new(true);
        let digest = g.digest("src/A.luau");
        g.record("a_chain", "passed", &digest, OLD);
        let out = g.check(&["src/A.luau"], Some(NOW));
        assert_eq!(out["status"], "stale");
        assert_eq!(out["reason"], "evidence_stale");
    }

    #[test]
    fn not_run_outcome_is_inconclusive() {
        let g = Game::new(true);
        let digest = g.digest("src/A.luau");
        g.record("a_chain", "not_run", &digest, NOW);
        let out = g.check(&["src/A.luau"], None);
        assert_eq!(out["status"], "inconclusive");
        assert_eq!(out["open"], true);
    }

    #[test]
    fn learn_imports_are_counted_but_never_credited() {
        let g = Game::new(true);
        g.private("Renium test passed.", "renium,playtest,passed");
        let out = g.check(&["src/A.luau"], None);
        assert_eq!(out["status"], "missing");
        assert_eq!(out["unverified_reports"], 1);
    }

    #[test]
    fn accepted_baseline_matching_the_tree_passes() {
        let g = Game::new(true);
        let digest = g.digest("src/A.luau");
        crate::regression::accept(&g.store, &g.idx(), &digest).unwrap();
        let out = g.check(&["src/A.luau"], Some(NOW));
        assert_eq!(out["status"], "passed", "{out}");
        assert_eq!(out["reason"], "baseline_current");
        assert_eq!(out["tests"][0]["evidence"], "baseline");

        // A later edit invalidates the baseline as evidence.
        write(&g.root, "src/B.luau", "return 3");
        let out = g.check(&["src/B.luau"], None);
        assert_eq!(out["status"], "missing");
        assert_eq!(out["open"], true);
    }

    #[test]
    fn data_and_config_changes_require_the_suite() {
        let g = Game::new(true);
        let out = g.check(&["src/Model.rbxm", ".braindead/tests.json"], None);
        assert_eq!(out["changed"]["relevant"], 2);
        assert_eq!(out["status"], "missing");
        assert_eq!(out["tests_total"], 1);
    }

    #[test]
    fn classification_rules() {
        let roots: BTreeSet<&str> = ["src"].into_iter().collect();
        assert_eq!(classify("src/A.luau", &roots), Kind::Script);
        assert_eq!(classify("src/data.json", &roots), Kind::Data);
        assert_eq!(classify("assets/Car.rbxm", &roots), Kind::Data);
        assert_eq!(classify("default.project.json", &roots), Kind::Project);
        assert_eq!(classify(".braindead/tests.json", &roots), Kind::Config);
        assert_eq!(
            classify(".braindead/entries/p-1.json", &roots),
            Kind::Ignored
        );
        assert_eq!(classify("scripts/build.py", &roots), Kind::Ignored);
        assert_eq!(classify("src/.git/x", &roots), Kind::Invalid);
        assert_eq!(normalize(".\\src\\A.luau").as_deref(), Some("src/A.luau"));
        assert_eq!(normalize("C:/x.luau"), None);
        assert_eq!(normalize("src/../x.luau"), None);
    }

    /// Evidence must match the full current revision: each case builds its
    /// own disposable game and never touches Studio or a real project.
    mod revision {
        use super::*;

        fn assert_open(out: &Value) {
            assert_eq!(out["open"], true, "{out}");
            assert_ne!(out["status"], "passed", "{out}");
            assert_ne!(out["status"], "not_required", "{out}");
        }

        #[test]
        fn baseline_never_passes_changed_content() {
            let g = Game::new(true);
            g.accept();
            write(
                &g.root,
                "src/A.luau",
                "local B = require(script.Parent.B)\nreturn B + 1",
            );
            let out = g.check(&["src/A.luau"], None);
            assert_open(&out);
            assert_eq!(out["reason"], "evidence_missing");
            assert_ne!(out["tests"][0]["evidence"], "baseline");
        }

        #[test]
        fn stale_index_cannot_carry_an_old_baseline_or_record() {
            let g = Game::new(true);
            g.accept();
            let old = g.idx();
            let digest = g.digest("src/A.luau");
            g.record("a_chain", "passed", &digest, NOW);
            // The file changes after the caller's index was built.
            write(&g.root, "src/A.luau", "return 42");
            let out = g.check_with(&old, &["src/A.luau"], Some(BEFORE));
            assert_open(&out);
            assert_eq!(out["status"], "inconclusive");
            assert_eq!(out["reason"], "index_stale");
            assert_eq!(out["unverified_paths"], json!(["src/A.luau"]));
            // CRLF alone is not a content change.
            let g = Game::new(true);
            g.accept();
            write(&g.root, "src/B.luau", "return 1\r\n");
            let crlf = g.idx();
            fs::write(g.root.join("src/B.luau"), "return 1\n").unwrap();
            assert_eq!(
                g.check_with(&crlf, &["src/B.luau"], None)["uncertain"],
                json!([])
            );
        }

        #[test]
        fn newer_failure_outranks_baseline_and_older_pass() {
            let g = Game::new(true);
            g.accept();
            g.record("a_chain", "failed", &"a".repeat(64), NOW);
            let out = g.check(&["src/A.luau"], None);
            assert_eq!(out["status"], "failed", "{out}");
            assert_eq!(out["tests"][0]["evidence"], "newer_failure");

            let g = Game::new(true);
            let digest = g.digest("src/A.luau");
            g.record("a_chain", "passed", &digest, OLD);
            g.record("a_chain", "failed", &"b".repeat(64), NOW);
            let out = g.check(&["src/A.luau"], None);
            assert_eq!(out["status"], "failed", "{out}");
            assert_eq!(out["tests"][0]["evidence"], "newer_failure");
        }

        #[test]
        fn failure_on_current_content_counts_even_before_start() {
            let g = Game::new(true);
            g.accept();
            let digest = g.digest("src/A.luau");
            g.record("a_chain", "failed", &digest, OLD);
            let out = g.check(&["src/A.luau"], Some(NOW));
            assert_eq!(out["status"], "failed", "{out}");
            assert_eq!(out["tests"][0]["evidence"], "record");
        }

        #[test]
        fn deleted_scripts_need_fresh_full_suite_evidence() {
            // Never indexed and absent: the baseline cannot vouch for it.
            let g = Game::new(true);
            g.accept();
            let out = g.check(&["src/Ghost.luau"], None);
            assert_open(&out);
            assert_eq!(out["status"], "missing");
            assert_eq!(out["reason"], "removed_unverified");
            assert_eq!(out["removed"], json!(["src/Ghost.luau"]));

            // Indexed and accepted, then deleted.
            fs::remove_file(g.root.join("src/Loose.luau")).unwrap();
            let out = g.check(&["src/Loose.luau"], Some(BEFORE));
            assert_open(&out);
            assert_eq!(out["reason"], "removed_unverified");
            let digest = g.digest("src/Loose.luau");
            // An old pass on the current snapshot is not new evidence.
            g.record("a_chain", "passed", &digest, OLD);
            assert_open(&g.check(&["src/Loose.luau"], Some(BEFORE)));
            g.record("a_chain", "passed", &digest, NOW);
            let out = g.check(&["src/Loose.luau"], Some(BEFORE));
            assert_eq!(out["status"], "passed", "{out}");
            assert_eq!(out["reason"], "records_current");
        }

        #[test]
        fn deleted_dependency_without_current_record_stays_open() {
            let g = Game::new(true);
            g.accept();
            fs::remove_file(g.root.join("src/B.luau")).unwrap();
            let out = g.check(&["src/B.luau"], None);
            assert_open(&out);
            assert_eq!(out["tests"][0]["id"], "a_chain");
            assert_ne!(out["tests"][0]["evidence"], "baseline");
        }

        #[test]
        fn unindexed_existing_script_stays_open() {
            let g = Game::new(true);
            g.accept();
            let old = g.idx();
            write(&g.root, "src/New.luau", "return 5");
            let out = g.check_with(&old, &["src/New.luau"], None);
            assert_open(&out);
            assert_eq!(out["status"], "inconclusive");
            assert_eq!(out["reason"], "unindexed_scripts");
            assert_eq!(out["unindexed"], 1);
        }

        #[test]
        fn data_outside_the_snapshot_is_not_vouched_for() {
            let g = Game::new(true);
            g.accept();
            let out = g.check(&["assets/Car.rbxm"], None);
            assert_open(&out);
            assert_eq!(out["reason"], "unbound_paths");
        }

        #[test]
        fn imported_or_partial_records_are_no_evidence() {
            // A learn import with a record body but without the record tag.
            let g = Game::new(true);
            let digest = g.digest("src/A.luau");
            let body = format!(
                "{}\nrecord=test\nrun=0123456789abcdef\nrecorded={NOW}\nsnapshot={digest}\ntest=a_chain\noutcome=passed\n",
                crate::runner::MARKER
            );
            g.private(&body, "renium,playtest,passed");
            let out = g.check(&["src/A.luau"], None);
            assert_eq!(out["status"], "missing", "{out}");
            assert_eq!(out["unverified_reports"], 1);

            // A run that never finished with a summary.
            let g = Game::new(true);
            let digest = g.digest("src/A.luau");
            g.record_only("a_chain", "passed", &digest, NOW);
            let out = g.check(&["src/A.luau"], None);
            assert_open(&out);
            assert_eq!(out["tests"][0]["evidence"], "incomplete_run");
        }

        #[test]
        fn damaged_or_timestamp_only_records_are_no_evidence() {
            let marker = crate::runner::MARKER;
            let g = Game::new(true);
            let digest = g.digest("src/A.luau");
            let tags = format!("{RECORD_TAG},regression,passed,run-0123456789abcdef");
            // Repeated outcome: tampered.
            g.private(
                &format!("{marker}\nrecord=test\nrun=0123456789abcdef\nrecorded={NOW}\nsnapshot={digest}\ntest=a_chain\noutcome=failed\noutcome=passed\n"),
                &tags,
            );
            // Only a time, no snapshot.
            g.private(
                &format!("{marker}\nrecord=test\nrun=0123456789abcdef\nrecorded={NOW}\ntest=a_chain\noutcome=passed\n"),
                &tags,
            );
            // Claims a time after it was stored.
            g.private(
                &format!("{marker}\nrecord=test\nrun=0123456789abcdef\nrecorded=2999-01-01T00:00:00Z\nsnapshot={digest}\ntest=a_chain\noutcome=passed\n"),
                &tags,
            );
            let out = g.check(&["src/A.luau"], None);
            assert_open(&out);
            assert_eq!(out["damaged_records"], 3, "{out}");
            assert_eq!(out["tests"][0]["status"], "missing");
            assert!(
                out["uncertain"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("damaged_records"))
            );
        }
    }
}
