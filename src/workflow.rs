//! Offline task boundaries. A sync or finish always observes live sources.
//! Neither a cached fact nor a report authorizes a test or a project edit.
mod changes;
mod checks;
mod decisions;
mod reports;
mod state;

use crate::{Args, Store, intel};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

/// A fresh baseline, final closure and any check that could use evidence
/// require reading every script. Only intermediate maintenance for an
/// existing task without a regression configuration may trust settled stamps.
fn task_index(
    store: &Store,
    state: &state::State,
    task: &str,
    finish: bool,
) -> Result<intel::index::Index> {
    let active = state
        .tasks
        .get(task)
        .is_some_and(|s| !s.closed && s.started.is_some());
    let config = store.root.join(".braindead").join("tests.json");
    let absent = || {
        config
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    };
    if !finish && active && !state.files.contains_key(".braindead/tests.json") && absent() {
        let idx = intel::index::build(&store.root, &store.auxiliary("index")?, false)?;
        if idx.stats["check"] == "verify"
            || (idx.warnings.is_empty() && idx.stats["skipped"] == 0 && absent())
        {
            return Ok(idx);
        }
    }
    intel::scan(store, false)
}

fn require_verified(check: &Value, tests: Value) -> Value {
    // A configuration can appear between indexing and planning. Never
    // release even individual evidence rows from a provisional index.
    if check == "verify"
        || matches!(
            tests["reason"].as_str(),
            Some("no_changes" | "no_relevant_changes" | "no_test_config")
        ) && tests["status"] != "passed"
    {
        tests
    } else {
        json!({"status":"inconclusive","open":true,"reason":"verification_required"})
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    task: Option<String>,
    query: Option<String>,
    path: Option<String>,
    budget: Option<usize>,
    data: Option<Value>,
    report: Option<String>,
}

fn decision(mut data: Value) -> Result<Value> {
    if let Some(raw) = data.as_str() {
        ensure!(raw.len() <= 65536, "Maximum decision input is 64 KiB");
        data = serde_json::from_str(raw).context("Expected a JSON decision object")?;
    }
    ensure!(
        data.is_object() && serde_json::to_vec(&data)?.len() <= 65536,
        "Use one JSON decision object up to 64 KiB"
    );
    Ok(data)
}

fn brief(
    store: &Store,
    idx: &intel::index::Index,
    query: Option<String>,
    path: Option<String>,
    budget: usize,
) -> Result<Value> {
    let args = Args {
        query,
        path,
        ..Default::default()
    };
    let edges = intel::mapping::resolve(&store.root, &idx.files);
    // Reuse the task's verified index. Do not scan a second time for a brief.
    let mut result = intel::brief::run(store, idx, &edges, &args, budget, None)?;
    // Ordinary briefs suggest follow-up commands containing the full query.
    // A hook may have supplied a private prompt. Do not echo it.
    if let Some(object) = result.as_object_mut() {
        object.remove("next");
    }
    intel::estimate(result)
}

/// A dependent spec is a navigation hint. Only regression evidence can
/// discharge a test obligation.
fn candidates(store: &Store, idx: &intel::index::Index, paths: &[String]) -> Vec<String> {
    let edges = intel::mapping::resolve(&store.root, &idx.files);
    let impact = intel::graph::impact_index(&edges);
    let mut found = std::collections::BTreeSet::new();
    for path in paths.iter().take(16) {
        for item in impact(path, 3) {
            if item.path.to_ascii_lowercase().split(['/', '.']).any(|s| {
                matches!(
                    s,
                    "spec" | "specs" | "test" | "tests" | "playtest" | "playtests"
                )
            }) {
                found.insert(item.path);
                if found.len() == 3 {
                    return found.into_iter().collect();
                }
            }
        }
    }
    found.into_iter().collect()
}

fn regression_time(tests: &Value) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    if tests["status"] != "passed" {
        return None;
    }
    tests["tests"]
        .as_array()?
        .iter()
        .filter(|row| row["status"] == "passed" && row["evidence"] == "record")
        .filter_map(|row| {
            row["recorded"]
                .as_str()
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        })
        .max()
}

/// Keep the verdict and open codes even at the smallest budget. First drop
/// long tails, then reduce sections to their totals and evidence status.
fn fit(mut out: Value, budget: usize) -> Result<Value> {
    let room = budget * 3;
    if serde_json::to_vec(&out)?.len() <= room {
        return Ok(out);
    }
    out["partial"] = json!(true);
    if let Some(reports) = out["reports"].as_object_mut() {
        reports.remove("inbox_failures");
    }
    for (field, key, keep) in [
        ("catalog", "items", 0),
        ("observed", "items", 0),
        ("tests", "uncovered", 1),
        ("tests", "tests", 1),
        ("reports", "items", 1),
        ("changes", "items", 1),
        ("stale", "items", 1),
        ("tests", "uncovered", 0),
        ("tests", "tests", 0),
        ("reports", "items", 0),
        ("changes", "items", 0),
        ("stale", "items", 0),
    ] {
        if let Some(rows) = out[field][key].as_array()
            && rows.len() > keep
        {
            out[field][key].as_array_mut().unwrap().truncate(keep);
            out[field]["partial"] = json!(true);
            if serde_json::to_vec(&out)?.len() <= room {
                return Ok(out);
            }
        }
    }
    if let Some(obj) = out["tests"].as_object_mut() {
        obj.retain(|k, _| {
            matches!(
                k.as_str(),
                "status"
                    | "open"
                    | "reason"
                    | "recorded"
                    | "failed_report"
                    | "inbox_failure"
                    | "failure_count"
                    | "failure_overflow"
            )
        });
    }
    if serde_json::to_vec(&out)?.len() <= room {
        return Ok(out);
    }
    for key in ["changes", "stale", "reports"] {
        if let Some(obj) = out[key].as_object_mut() {
            obj.retain(|k, _| {
                matches!(
                    k.as_str(),
                    "total"
                        | "partial"
                        | "items"
                        | "imported"
                        | "duplicates"
                        | "invalid"
                        | "pending"
                )
            });
        }
    }
    out["catalog"] = json!({"total":out["catalog"]["total"]});
    out["tests"] = json!({"status":out["tests"]["status"]});
    if out.get("brief").is_some() && serde_json::to_vec(&out)?.len() > room {
        out["brief"] = json!({"partial":true});
    }
    for key in [
        "observed", "previous", "catalog", "reports", "brief", "stale", "changes",
    ] {
        if serde_json::to_vec(&out)?.len() <= room {
            break;
        }
        out.as_object_mut().unwrap().remove(key);
    }
    if serde_json::to_vec(&out)?.len() > room && out.get("decision").is_some() {
        out["decision"] = json!({"id":out["decision"]["id"]});
    }
    if serde_json::to_vec(&out)?.len() > room {
        out.as_object_mut().unwrap().remove("task");
    }
    ensure!(
        serde_json::to_vec(&out)?.len() <= room,
        "Increase the workflow budget"
    );
    Ok(out)
}

pub(crate) fn dispatch(store: &Store, command: &str, args: Value) -> Result<Value> {
    ensure!(
        matches!(command, "begin" | "sync" | "finish"),
        "Unknown workflow command"
    );
    let request: Request = serde_json::from_value(args)?;
    let begin = command == "begin";
    let finish = command == "finish";
    ensure!(begin || request.query.is_none(), "Use a query with begin");
    ensure!(
        !begin || (request.data.is_none() && request.report.is_none()),
        "Pass decisions and reports to sync or finish"
    );
    let budget = request.budget.unwrap_or(900);
    ensure!(
        (128..=16_000).contains(&budget),
        "Use a budget between 128 and 16000"
    );
    let task = request.task.as_deref().unwrap_or("default");
    ensure!(
        (1..=128).contains(&task.len())
            && task
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-._:".contains(&c)),
        "Use a stable ASCII task ID, 1..128 characters"
    );
    ensure!(
        request.query.as_deref().is_none_or(|q| q.len() <= 1024),
        "Query too long"
    );
    let path = request.path.map(|p| p.replace('\\', "/"));
    ensure!(
        path.as_deref().is_none_or(changes::relative),
        "Use a project-relative file path"
    );
    let data = request.data.map(decision).transpose()?;
    if !store.ready() {
        let mut blocked = json!({
            "command":command,"task":task,"complete":false,"partial":true,
            "open":["init_required"],"next":"Select the intended game and authorize initialization first."
        });
        if finish {
            blocked["open_changed"] = json!(true);
        }
        return Ok(blocked);
    }
    ensure!(
        !store.root.starts_with(store.local_home()),
        "Keep game and local data separate"
    );

    // Never infer a different task from recency or from a prompt.
    let key = blake3::hash(task.as_bytes()).to_string();
    let (guard, mut state) = state::Locked::load(store)?;
    let idx = task_index(store, &state, &key, finish)?;
    let first = guard.first();
    let (incomplete, mut out) = state.observe(store, &idx, &key, begin, first)?;
    let session = state.tasks.get_mut(&key).context("Missing workflow task")?;
    session.select(path.clone())?;
    out["command"] = json!(command);
    out["task"] = json!(task);
    if begin {
        let focused = request
            .query
            .as_deref()
            .is_some_and(|q| !q.trim().is_empty());
        let indexed = path.filter(|p| idx.files.iter().any(|f| f.path == *p));
        let context = brief(
            store,
            &idx,
            request.query,
            indexed,
            (budget * 2 / 3).max(128),
        )?;
        if focused {
            session.select(
                ["files", "memories", "tests"]
                    .into_iter()
                    .flat_map(|key| context[key].as_array().into_iter().flatten())
                    .filter_map(|row| row["path"].as_str().map(str::to_owned)),
            )?;
        }
        out["brief"] = context;
        out["reports"] = json!({"checked":false,"pending":false,"notice":null,"invalid":0,"imported":0,"duplicates":0,
                                "items":[],"partial":false});
    } else {
        if let Some(data) = data {
            if let Some(review) = data.get("reviewed_failure") {
                let id = review.as_str().context("Specify the reviewed failure ID")?;
                ensure!(
                    data["confirmed"] == true && data.as_object().is_some_and(|o| o.len() == 2),
                    "Confirm the failure review with its ID only"
                );
                ensure!(
                    session.failures.remove(id).is_some(),
                    "Failure does not belong to this task"
                );
                out["reviewed_failure"] = json!(id);
            } else {
                out["decision"] = decisions::record(store, &data)?;
                if let Some(p) = data["path"].as_str() {
                    session.select([p.replace('\\', "/")])?;
                }
            }
        }
        out["reports"] = reports::ingest(store, request.report.as_deref())?;
    }

    // The inbox is shared by the game. Reading it first does not assign
    // responsibility, and later tasks do not inherit historical failures.
    if let Some(ids) = out["reports"]["inbox_failures"].as_array() {
        for (k, task) in &mut state.tasks {
            if k == &key || (!task.closed && task.started.is_some()) {
                for id in ids.iter().filter_map(Value::as_str) {
                    task.fail(id, changes::Origin::Inbox);
                }
            }
        }
    }
    let session = state.tasks.get_mut(&key).context("Missing workflow task")?;
    if out["reports"]["explicit"]["status"] == "failed"
        && let Some(id) = out["reports"]["explicit"]["id"].as_str()
    {
        session.fail(id, changes::Origin::Explicit);
    }

    let paths = session.changed();
    let mut selected = paths.clone();
    selected.extend(session.focus.iter().cloned());
    let mut stale = decisions::review(store, &selected, 8)?;
    stale["advisory"] = json!(selected.is_empty());
    let mut tests = if paths.len() > 4096 {
        json!({"open":true,"status":"inconclusive","reason":"too_many_changes"})
    } else {
        require_verified(
            &idx.stats["check"],
            checks::check(store, &idx, &paths, session.started.as_deref())?,
        )
    };
    tests["recorded"] = stale
        .as_object_mut()
        .unwrap()
        .remove("playtests")
        .unwrap_or(Value::Null);
    tests["configured"] = json!(state.files.contains_key(".braindead/tests.json"));
    if tests["reason"] == "no_test_config" {
        tests["candidates"] = json!(candidates(store, &idx, &paths));
    }
    let mut open = Vec::new();
    if session.started.is_none() {
        open.push("missing_baseline".to_owned());
    }
    if incomplete {
        open.push("index_incomplete".to_owned());
    }
    if stale["incomplete"] == true {
        open.push("memory_incomplete".to_owned());
    }
    if !selected.is_empty() && stale["total"] != 0 {
        open.push("stale_sources".to_owned());
    }
    if tests["open"] != false {
        open.push(format!(
            "tests_{}",
            tests["status"].as_str().unwrap_or("inconclusive")
        ));
    }
    if out["reports"]["invalid"].as_u64().unwrap_or(0) != 0 {
        open.push("invalid_reports".to_owned());
    }
    if !out["reports"]["notice"].is_null() {
        open.push("reports_overflow".to_owned());
    } else if out["reports"]["pending"] == true {
        open.push("reports_pending".to_owned());
    }
    // A report's import time says nothing about when or against which
    // revision it ran. Passing imports never discharge prior failures.
    if let Some(at) = regression_time(&tests) {
        session.failures.retain(|id, _| {
            store
                .read(id)
                .ok()
                .and_then(|e| e.updated_at())
                .is_none_or(|t| t >= at)
        });
        if session
            .overflow_since
            .as_ref()
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .is_some_and(|t| at > t)
        {
            session.overflow_since = None;
        }
    }
    if !session.failures.is_empty() {
        open.push("playtest_failed".to_owned());
        tests["failure_count"] = json!(session.failures.len());
        for (field, origin) in [
            ("failed_report", changes::Origin::Explicit),
            ("inbox_failure", changes::Origin::Inbox),
        ] {
            if let Some((id, _)) = session.failures.iter().find(|(_, kind)| **kind == origin) {
                tests[field] = json!(id);
            }
        }
    }
    if session.overflow_since.is_some() {
        open.push("failure_overflow".to_owned());
        tests["failure_overflow"] = json!(true);
    }
    if finish {
        let codes = open.iter().cloned().collect();
        out["open_changed"] = json!(session.last_finish != codes);
        session.last_finish = codes;
        session.running = false;
    }
    let complete = finish && open.is_empty();
    if finish || !open.is_empty() {
        session.closed = complete;
    }
    if finish || (!begin && !session.last_open.is_empty()) {
        session.last_open.clone_from(&open);
    }
    out["changes"] = session.changes(&state.files);
    out["catalog"] = session.summary(&state.files, first);
    out["catalog"]["check"] = idx.stats["check"].clone();
    if begin && let Some(previous) = state.previous(&key) {
        out["previous"] = previous;
    }
    out["stale"] = stale;
    out["tests"] = tests;
    out["complete"] = json!(complete);
    out["open"] = json!(open);
    out["partial"] = json!(
        incomplete
            || ["brief", "changes", "stale", "tests", "reports", "observed"]
                .iter()
                .any(|k| out[*k]["partial"] == true)
    );
    let response = fit(out, budget)?;
    guard.save(&state)?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn game() -> (tempfile::TempDir, Store) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("game");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/A.luau"), "return 1").unwrap();
        let store = Store::open_in(&root, true, Some(tmp.path().join("private"))).unwrap();
        (tmp, store)
    }

    #[test]
    fn stale_overview_is_advisory_for_other_tasks() {
        let (_tmp, s) = game();
        fs::write(s.root.join("src/B.luau"), "return 1").unwrap();
        let note = decisions::record(
            &s,
            &json!({
                "confirmed":true, "title":"Bridge", "text":"Use a drawbridge.", "path":"src/B.luau"
            }),
        )
        .unwrap();
        fs::write(s.root.join("src/B.luau"), "return 2").unwrap();
        let info = dispatch(&s, "begin", json!({})).unwrap();
        assert_eq!(info["stale"]["items"][0]["id"], note["id"]);
        assert_eq!(info["stale"]["advisory"], true);
        assert_eq!(info["tests"]["recorded"], 0);
        let clean = dispatch(&s, "finish", json!({"path":"src/A.luau"})).unwrap();
        assert_eq!(clean["stale"]["total"], 0);
        assert_eq!(clean["complete"], true);
        let focused = dispatch(&s, "begin", json!({"path":"src/B.luau"})).unwrap();
        assert_eq!(focused["open"], json!(["stale_sources"]));
        let blocked = dispatch(&s, "finish", json!({})).unwrap();
        assert_eq!(blocked["complete"], false);
    }

    #[test]
    fn only_intermediate_maintenance_without_tests_can_use_stamps() {
        let (_tmp, s) = game();
        let mode = |cmd| dispatch(&s, cmd, json!({})).unwrap()["catalog"]["check"].clone();
        assert_eq!(mode("begin"), "verify");
        // On unsupported volumes the index also upgrades warm checks.
        assert!(matches!(mode("sync").as_str(), Some("verify" | "fast")));
        assert_eq!(mode("finish"), "verify");
        assert_eq!(mode("begin"), "verify");
        fs::write(s.root.join(".braindead/tests.json"), "{}").unwrap();
        assert_eq!(mode("sync"), "verify");
        assert_eq!(mode("begin"), "verify");
        let claimed =
            json!({"status":"passed","reason":"records_current","tests":[{"status":"passed"}]});
        let guarded = require_verified(&json!("fast"), claimed.clone());
        assert_eq!(guarded["open"], true);
        assert_eq!(guarded["status"], "inconclusive");
        assert!(guarded.get("tests").is_none());
        assert_eq!(require_verified(&json!("verify"), claimed.clone()), claimed);
    }

    #[test]
    fn another_chat_gets_only_an_advisory_about_previous_open_finishes() {
        let (_tmp, s) = game();
        let prior = json!({"task":"earlier-private-task"});
        let other = json!({"task":"new-chat"});
        dispatch(&s, "begin", prior.clone()).unwrap();
        fs::write(s.root.join("src/A.luau"), "return 2").unwrap();
        let live = dispatch(&s, "begin", other.clone()).unwrap();
        assert!(live.get("previous").is_none());
        let old = dispatch(&s, "finish", prior.clone()).unwrap();
        assert_eq!(old["open"], json!(["tests_missing"]));
        let resumed = dispatch(&s, "begin", other.clone()).unwrap();
        assert_eq!(
            resumed["previous"],
            json!({
                "tasks":1, "open":["tests_missing"], "advisory":true, "current":false
            })
        );
        assert!(!resumed.to_string().contains("earlier-private-task"));
        assert_eq!(resumed["open"], json!([]));
        assert_eq!(dispatch(&s, "finish", other).unwrap()["complete"], true);
        fs::write(s.root.join("src/A.luau"), "return 1").unwrap();
        dispatch(&s, "sync", prior).unwrap();
        let cleared = dispatch(&s, "begin", json!({"task":"later"})).unwrap();
        assert!(cleared.get("previous").is_none());
    }

    #[test]
    fn prior_changes_survive_an_open_finish_and_repeated_begin() {
        let (_tmp, s) = game();
        dispatch(&s, "begin", json!({})).unwrap();
        assert_eq!(dispatch(&s, "finish", json!({})).unwrap()["complete"], true);
        fs::write(s.root.join("src/A.luau"), "return 42").unwrap();
        let reopened = dispatch(&s, "begin", json!({})).unwrap();
        assert_eq!(reopened["changes"]["basis"], "previous");
        assert_eq!(reopened["changes"]["total"], 1);
        let blocked = dispatch(&s, "finish", json!({})).unwrap();
        assert_eq!(blocked["complete"], false);
        assert_eq!(blocked["open_changed"], true);
        let retried = dispatch(&s, "begin", json!({})).unwrap();
        assert_eq!(retried["changes"], reopened["changes"]);
        dispatch(&s, "sync", json!({})).unwrap();
        assert_eq!(
            dispatch(&s, "finish", json!({})).unwrap()["open_changed"],
            false
        );
        fs::write(s.root.join("src/A.luau"), "return 1").unwrap();
        assert_eq!(
            dispatch(&s, "sync", json!({})).unwrap()["changes"]["total"],
            0
        );
        assert_eq!(
            dispatch(&s, "finish", json!({})).unwrap()["open_changed"],
            true
        );
        assert_eq!(
            dispatch(&s, "finish", json!({})).unwrap()["open_changed"],
            false
        );
    }

    #[test]
    fn a_previous_open_finish_does_not_hide_intervening_edits() {
        let (_tmp, s) = game();
        dispatch(&s, "begin", json!({})).unwrap();
        fs::write(s.root.join("src/A.luau"), "return 2").unwrap();
        assert_eq!(
            dispatch(&s, "finish", json!({})).unwrap()["complete"],
            false
        );
        fs::write(s.root.join("src/B.luau"), "return 3").unwrap();
        let next = dispatch(&s, "begin", json!({"task":"new"})).unwrap();
        assert_eq!(next["changes"]["basis"], "previous");
        assert_eq!(next["changes"]["items"][0]["path"], "src/B.luau");
        assert_eq!(next["open"], json!(["tests_missing"]));
        fs::write(s.root.join("src/C.luau"), "return 4").unwrap();
        let parallel = dispatch(&s, "begin", json!({"task":"parallel"})).unwrap();
        assert_eq!(parallel["observed"]["items"][0]["path"], "src/C.luau");
        assert_eq!(parallel["observed"]["advisory"], true);
        assert_eq!(parallel["changes"]["total"], 0);
    }

    #[test]
    fn deletions_and_changes_outside_luau_are_observed_without_a_sync() {
        let (_tmp, s) = game();
        fs::write(s.root.join("src/Boat.model.json"), "{}").unwrap();
        fs::write(s.root.join("default.project.json"), "{}").unwrap();
        dispatch(&s, "begin", json!({})).unwrap();
        fs::remove_file(s.root.join("src/Boat.model.json")).unwrap();
        fs::write(s.root.join("default.project.json"), r#"{"name":"Harbor"}"#).unwrap();
        fs::write(s.root.join(".braindead/tests.json"), "{}").unwrap();
        let out = dispatch(&s, "finish", json!({})).unwrap();
        assert_eq!(out["changes"]["total"], 3, "{out}");
        assert_eq!(out["changes"]["items"][2]["change"], "removed");
        assert_eq!(out["complete"], false);
        assert_eq!(out["tests"]["open"], true);
    }

    #[test]
    fn private_state_does_not_store_prompts_raw_task_ids_or_source() {
        let (_tmp, s) = game();
        fs::write(s.root.join("src/A.luau"), "return 'privateSourceMarker'").unwrap();
        let out = dispatch(
            &s,
            "begin",
            json!({
                "query":"privatePromptMarker","task":"opaqueUserTask"
            }),
        )
        .unwrap();
        assert!(!out.to_string().contains("privatePromptMarker"));
        let path = s.auxiliary("workflow").unwrap().join("state-v1.json");
        let state = fs::read_to_string(path).unwrap();
        for marker in [
            "privatePromptMarker",
            "opaqueUserTask",
            "privateSourceMarker",
        ] {
            assert!(!state.contains(marker));
        }
    }

    #[test]
    fn inbox_failures_warn_existing_tasks_without_blocking_future_tasks() {
        let (_tmp, s) = game();
        dispatch(&s, "begin", json!({})).unwrap();
        dispatch(&s, "begin", json!({"task":"peer"})).unwrap();
        let inbox = s.root.join(".braindead/reports");
        fs::create_dir_all(&inbox).unwrap();
        fs::write(
            inbox.join("failed.json"),
            r#"{"ok":false,"until":{"ok":false}}"#,
        )
        .unwrap();
        let first = dispatch(&s, "sync", json!({})).unwrap();
        assert_eq!(first["open"], json!(["playtest_failed"]));
        let id = &first["tests"]["inbox_failure"];
        assert!(id.is_string());
        fs::write(
            inbox.join("later.json"),
            r#"{"ok":true,"until":{"ok":true}}"#,
        )
        .unwrap();
        let peer = dispatch(&s, "finish", json!({"task":"peer"})).unwrap();
        assert_eq!(peer["reports"]["imported"], 1);
        assert_eq!(peer["tests"]["inbox_failure"], *id);
        assert_eq!(peer["complete"], false);
        assert!(
            dispatch(
                &s,
                "sync",
                json!({"task":"peer","data":{"confirmed":false,"reviewed_failure":id}})
            )
            .is_err()
        );
        assert!(dispatch(&s, "sync", json!({"task":"peer","data":{"confirmed":true,"reviewed_failure":"l-0000000000000000"}})).is_err());
        let reviewed = dispatch(
            &s,
            "finish",
            json!({"task":"peer","data":{"confirmed":true,"reviewed_failure":id}}),
        )
        .unwrap();
        assert_eq!(reviewed["reviewed_failure"], *id);
        assert_eq!(reviewed["complete"], true);
        let repeated = dispatch(&s, "finish", json!({})).unwrap();
        assert_eq!(repeated["complete"], false);
        assert_eq!(
            repeated["tests"]["inbox_failure"],
            first["tests"]["inbox_failure"]
        );
        dispatch(&s, "begin", json!({"task":"other"})).unwrap();
        let other = dispatch(&s, "finish", json!({"task":"other"})).unwrap();
        assert_eq!(other["complete"], true, "{other}");
    }

    #[test]
    fn one_review_clears_one_failure_even_when_items_were_truncated() {
        let (_tmp, s) = game();
        dispatch(&s, "begin", json!({})).unwrap();
        let inbox = s.root.join(".braindead/reports");
        fs::create_dir_all(&inbox).unwrap();
        for i in 0..7 {
            fs::write(
                inbox.join(format!("{i}.json")),
                json!({"ok":false,"until":{"ok":false},"durationMs":i}).to_string(),
            )
            .unwrap();
        }
        let mut current = dispatch(&s, "finish", json!({})).unwrap();
        assert_eq!(current["reports"]["partial"], true);
        let mut reviewed = std::collections::BTreeSet::new();
        for remaining in (1..=7).rev() {
            assert_eq!(current["complete"], false);
            assert_eq!(current["tests"]["failure_count"], remaining);
            let id = current["tests"]["inbox_failure"].as_str().unwrap();
            assert!(reviewed.insert(id.to_owned()));
            current = dispatch(
                &s,
                "finish",
                json!({"data":{"confirmed":true,"reviewed_failure":id}}),
            )
            .unwrap();
            assert_eq!(current["open_changed"], remaining == 1);
        }
        assert_eq!(current["complete"], true);
        assert_eq!(reviewed.len(), 7);
    }

    #[test]
    fn explicit_failures_are_task_bound_and_review_never_satisfies_a_test() {
        let (_tmp, s) = game();
        dispatch(&s, "begin", json!({})).unwrap();
        dispatch(&s, "begin", json!({"task":"peer"})).unwrap();
        fs::write(
            s.root.join("failed.json"),
            r#"{"ok":false,"until":{"ok":false}}"#,
        )
        .unwrap();
        fs::write(
            s.root.join("passed.json"),
            r#"{"ok":true,"until":{"ok":true}}"#,
        )
        .unwrap();
        let first = dispatch(&s, "sync", json!({"report":"failed.json"})).unwrap();
        let id = &first["tests"]["failed_report"];
        assert!(id.is_string());
        assert_eq!(
            dispatch(&s, "finish", json!({"task":"peer"})).unwrap()["complete"],
            true
        );
        let pass = dispatch(&s, "finish", json!({"report":"passed.json"})).unwrap();
        assert_eq!(pass["open"], json!(["playtest_failed"]));
        fs::write(s.root.join("src/A.luau"), "return 9").unwrap();
        dispatch(
            &s,
            "sync",
            json!({"data":{"confirmed":true,"reviewed_failure":id}}),
        )
        .unwrap();
        let blocked = dispatch(&s, "finish", json!({})).unwrap();
        assert_eq!(blocked["open"], json!(["tests_missing"]));
        assert_eq!(blocked["open_changed"], true);
        assert_eq!(blocked["complete"], false);
    }
}
