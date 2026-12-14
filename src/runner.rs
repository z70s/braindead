//! Runs the regression tests that `regression::plan` selects, through Renium.
//!
//! Only the explicit CLI command `regress --run` calls [`run`]. Every Renium
//! invocation has the fixed form
//! `rbx --output-mode json test --until "shared.<check> == true" --timeout <n>`:
//! `<check>` and `<n>` are revalidated here, nothing else from the project,
//! memories or the plan reaches the command line, there is no `--push`, no
//! `--result`, no shell and no caller-supplied flag. A baseline is accepted
//! only when every selected test exited successfully with a positive `until`
//! confirmation, every result was recorded, and a fresh scan still yields the
//! planned digest. Each test result and the run summary are stored as private
//! `playtest` memories with a structured first line, `braindead-regression 1`.
//! No votes are cast and no raw Renium output is kept: stderr is read only to
//! map known Renium play-start failures onto fixed reason codes (see
//! [`play_start_diagnostic`]), then dropped.
use crate::{
    Args,
    intel::{self, mapping},
    playtest::{self, Evidence},
    regression,
    store::{Entry, Store},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};
use std::{
    io::{self, Read},
    path::Path,
    process::{Command, Stdio},
};

/// First line of every record. Records without it are ignored by [`results`].
pub const MARKER: &str = "braindead-regression 1";
const TAG: &str = "braindead-regression";
const MAX_REPORT: usize = 8 * 1024 * 1024;
// Renium's JSON error documents are a few hundred bytes; anything larger is not one.
const MAX_STDERR: usize = 64 * 1024;
const MAX_NAME: usize = 64;
const MAX_LISTED_PATHS: usize = 8;
const MAX_SUMMARY_TESTS: usize = 32;
const MAX_QUERY: usize = 256;
const MAX_LIMIT: usize = 100;
const NOT_PUSHED: &str = "regress --run never pushes. The checks ran against the place currently open in Studio; sync it with the project first.";

// Reserved words cannot follow `shared.` in Luau.
const LUAU_RESERVED: [&str; 21] = [
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local",
    "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

// Keys a record may carry. Repeated keys (`path`, `memory`, `reason`, ...) become arrays.
const KEYS: [&str; 22] = [
    "record",
    "run",
    "recorded",
    "test",
    "outcome",
    "reason",
    "exit",
    "check",
    "timeout",
    "config",
    "snapshot",
    "baseline",
    "path",
    "paths_total",
    "memory",
    "selected_by",
    "accepted",
    "accept",
    "passed",
    "failed",
    "not_run",
    "tests",
];
const LIST_KEYS: [&str; 5] = ["reason", "path", "memory", "selected_by", "tests"];

// ---------------------------------------------------------------------------
// Validation of plan rows
// ---------------------------------------------------------------------------

fn identifier(s: &str, first_underscore: bool) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || (first_underscore && c == '_'))
        && s.len() <= MAX_NAME
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn valid_check(s: &str) -> bool {
    identifier(s, true) && !LUAU_RESERVED.contains(&s)
}

fn valid_memory(s: &str) -> bool {
    s.len() == 18
        && s.starts_with("p-")
        && s[2..]
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

// Record values must stay on one line and never look like another key.
fn plain(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)
}

#[derive(Debug)]
struct Planned {
    id: String,
    check: String,
    timeout: u64,
    paths: Vec<String>,
    memories: Vec<String>,
    selected_by: Vec<String>,
}

impl Planned {
    fn expression(&self) -> String {
        format!("shared.{} == true", self.check)
    }
}

fn strings(row: &Value, key: &str) -> Result<Vec<String>> {
    row[key]
        .as_array()
        .with_context(|| format!("Plan row without {key}"))?
        .iter()
        .map(|v| v.as_str().map(str::to_owned).context("Expected a string"))
        .collect()
}

/// Revalidates a selected plan row. The plan comes from project files, so
/// nothing in it is trusted: the expression is rebuilt from the check name.
fn planned(row: &Value) -> Result<Planned> {
    let id = row["id"].as_str().context("Plan row without id")?;
    ensure!(identifier(id, false), "Invalid test id in plan");
    let check = row["check"].as_str().context("Plan row without check")?;
    ensure!(valid_check(check), "Invalid check for test {id}");
    let timeout = row["timeout"]
        .as_u64()
        .context("Plan row without timeout")?;
    ensure!(
        (1..=u64::from(regression::MAX_TIMEOUT)).contains(&timeout),
        "Invalid timeout for test {id}"
    );
    let paths = strings(row, "paths")?;
    ensure!(
        !paths.is_empty() && paths.len() <= 64 && paths.iter().all(|p| plain(p)),
        "Invalid paths for test {id}"
    );
    let memories = strings(row, "memories")?;
    ensure!(
        memories.len() <= 32 && memories.iter().all(|m| valid_memory(m)),
        "Invalid memories for test {id}"
    );
    // Keep only the reason code (`impacted`, `config_changed`, ...), never the paths in it.
    let mut selected_by: Vec<String> = strings(row, "reasons")?
        .iter()
        .map(|r| r.split(':').next().unwrap_or_default().to_owned())
        .filter(|r| identifier(r, false))
        .collect();
    selected_by.sort();
    selected_by.dedup();
    Ok(Planned {
        id: id.to_owned(),
        check: check.to_owned(),
        timeout,
        paths,
        memories,
        selected_by,
    })
}

// ---------------------------------------------------------------------------
// One Renium test
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Outcome {
    passed: bool,
    launched: bool,
    exit: Option<i32>,
    reasons: Vec<&'static str>,
}

enum Report {
    Json(Value),
    Oversized,
    NotJson,
    ReadFailed,
}

/// Reads at most `cap` bytes and keeps draining the rest, so Renium can
/// always finish and stop Play instead of blocking on a full pipe.
fn capped(mut pipe: impl Read, cap: usize) -> Result<Vec<u8>, Report> {
    let mut data = Vec::new();
    let mut chunk = [0; 16384];
    let mut oversized = false;
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) if data.len() + n <= cap => data.extend_from_slice(&chunk[..n]),
            Ok(_) => oversized = true,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(Report::ReadFailed),
        }
    }
    if oversized {
        return Err(Report::Oversized);
    }
    Ok(data)
}

fn bounded(pipe: impl Read) -> Report {
    match capped(pipe, MAX_REPORT) {
        Ok(report) => serde_json::from_slice(&report).map_or(Report::NotJson, Report::Json),
        Err(failed) => failed,
    }
}

// Exact Renium 0.6.x wording, taken from real `rbx --output-mode json test`
// error documents. Each needle is matched only at a fixed place in the
// top-level `error` string, never anywhere in the output.
const START_NOT_STARTED: &str = "Studio did not start the play session after ";
const PREVIOUS_IN_PROGRESS: &str = " attempts: Studio refused the start: Failed to start the test because a previous one is still in progress.";
const START_TIMED_OUT: &str = "Timed out waiting for the play session to start; last status: ";
const BRIDGE_START_STOP: &str = "Bridge response timed out awaiting startStopPlay on port ";

/// Maps a Renium JSON error document (`{"error":"...","ok":false}`) onto a
/// fixed reason code when it is one of the known play-start failures:
///
/// * `play_start_previous_in_progress`: Studio refused to start Play because
///   it still considered an earlier play session in progress.
/// * `play_bridge_timeout`: the Studio bridge did not answer the
///   `startStopPlay` request, either as the whole error or as the last status
///   of a play session that never started.
/// * `play_start_timeout`: Renium received a Studio status but did not
///   confirm the transition to Play before its start deadline.
///
/// Everything else, other bridge timeouts, `until` timeouts and failures while
/// stopping Play included, gets no code. Only the returned constant is ever
/// kept; the message, which can name ports, process ids, places and runtime
/// ids, is not.
fn play_start_diagnostic(doc: &Value) -> Option<&'static str> {
    let doc = doc.as_object()?;
    if doc.get("ok") != Some(&Value::Bool(false)) {
        return None;
    }
    let error = doc.get("error")?.as_str()?;
    if let Some(rest) = error.strip_prefix(START_NOT_STARTED) {
        let attempts = rest.find(' ').map_or(rest, |end| &rest[..end]);
        return (!attempts.is_empty()
            && attempts.bytes().all(|b| b.is_ascii_digit())
            && rest[attempts.len()..].starts_with(PREVIOUS_IN_PROGRESS))
        .then_some("play_start_previous_in_progress");
    }
    let message = if let Some(status) = error.strip_prefix(START_TIMED_OUT) {
        if status.starts_with("{\"action\":\"status\"") {
            return Some("play_start_timeout");
        }
        status.strip_prefix("{\"error\":\"")?
    } else {
        error
    };
    message
        .starts_with(BRIDGE_START_STOP)
        .then_some("play_bridge_timeout")
}

/// Renium can prefix its JSON error with a bracketed project notice.
/// Discard that line only. Never search arbitrary logs for error fragments.
fn stderr_diagnostic(stderr: &[u8]) -> Option<&'static str> {
    let text = std::str::from_utf8(stderr).ok()?;
    let json = match text.split_once('\n') {
        Some((notice, rest)) if notice.starts_with('[') && notice.contains("] ") => rest,
        _ => text,
    };
    serde_json::from_str::<Value>(json)
        .ok()
        .and_then(|doc| play_start_diagnostic(&doc))
}

/// Pure decision: a pass needs exit 0, a recognised report without failure
/// signals and a positive confirmation of exactly our `--until` wait.
/// A known play-start failure in the error document (stdout first, then
/// stderr) only adds a diagnostic code to a run that already failed with a
/// non-zero exit; it never decides whether a run passes.
fn classify(
    expected: &str,
    success: bool,
    exit: Option<i32>,
    report: Report,
    stderr: &[u8],
) -> Outcome {
    let mut out = Outcome {
        launched: true,
        exit,
        ..Default::default()
    };
    if !success {
        out.reasons.push("exit_nonzero");
    }
    let diagnostic = match &report {
        Report::Json(value) => play_start_diagnostic(value),
        _ => None,
    }
    .or_else(|| stderr_diagnostic(stderr));
    match report {
        Report::ReadFailed => out.reasons.push("read_failed"),
        Report::Oversized => out.reasons.push("report_oversized"),
        Report::NotJson => out.reasons.push("report_not_json"),
        Report::Json(value) => match Evidence::analyze(&value) {
            Err(_) => out.reasons.push("report_unrecognized"),
            Ok(evidence) => {
                if evidence.verification_check().is_err() {
                    out.reasons.push("verification_failed");
                }
                if value["until"]["ok"] != true {
                    out.reasons.push("until_not_confirmed");
                } else if value["until"]["condition"].as_str() != Some(expected) {
                    out.reasons.push("until_mismatch");
                }
                if ["clientUntil", "untilConsole", "result", "clientResult"]
                    .iter()
                    .any(|k| value.get(*k).is_some())
                {
                    out.reasons.push("report_unexpected_field");
                }
            }
        },
    }
    out.passed = out.reasons.is_empty();
    if !success && let Some(code) = diagnostic {
        out.reasons.push(code);
    }
    out
}

fn launch(exe: &Path, root: &Path, test: &Planned) -> Outcome {
    let child = Command::new(exe)
        .current_dir(root)
        .args(["--output-mode", "json", "test", "--until"])
        .arg(test.expression())
        .arg("--timeout")
        .arg(test.timeout.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // Raw Studio diagnostics can contain player identifiers and would
        // break the single-document error stream used by JSON clients, so
        // stderr is captured, reduced to a fixed code and dropped.
        .stderr(Stdio::piped())
        .spawn();
    let Ok(mut child) = child else {
        return Outcome {
            reasons: vec!["launch_failed"],
            ..Default::default()
        };
    };
    // Drain stderr concurrently so neither pipe can block Renium.
    let stderr = child
        .stderr
        .take()
        .map(|pipe| std::thread::spawn(move || capped(pipe, MAX_STDERR).unwrap_or_default()));
    let report = match child.stdout.take() {
        Some(pipe) => bounded(pipe),
        None => Report::ReadFailed,
    };
    // Never kill: Renium stops Play itself once its own --timeout expires.
    let status = child.wait();
    let stderr = stderr
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default();
    match status {
        Ok(status) => classify(
            &test.expression(),
            status.success(),
            status.code(),
            report,
            &stderr,
        ),
        Err(_) => classify(&test.expression(), false, None, report, &stderr),
    }
}

// ---------------------------------------------------------------------------
// Records
// ---------------------------------------------------------------------------

struct RunInfo<'a> {
    run: &'a str,
    config: &'a str,
    snapshot: &'a str,
    baseline: &'a str,
}

fn header(ctx: &RunInfo, record: &str) -> String {
    let instant = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
    format!(
        "{MARKER}\nrecord={record}\nrun={}\nrecorded={instant}\nconfig={}\nsnapshot={}\nbaseline={}\n",
        ctx.run, ctx.config, ctx.snapshot, ctx.baseline
    )
}

fn write(store: &Store, title: String, text: String, tags: String) -> Result<String> {
    let saved = store.write(
        &Args {
            kind: Some("playtest".into()),
            scope: Some("private".into()),
            title: Some(title),
            text: Some(text),
            tags: Some(tags),
            ..Default::default()
        },
        false,
    )?;
    saved["id"]
        .as_str()
        .map(str::to_owned)
        .context("Stored record without id")
}

fn test_text(ctx: &RunInfo, test: &Planned, outcome: &str, result: &Outcome) -> String {
    let mut text = header(ctx, "test");
    text.push_str(&format!(
        "test={}\noutcome={outcome}\ncheck={}\ntimeout={}\nexit={}\n",
        test.id,
        test.check,
        test.timeout,
        result.exit.map_or("none".to_owned(), |c| c.to_string())
    ));
    for reason in &result.reasons {
        text.push_str(&format!("reason={reason}\n"));
    }
    for reason in &test.selected_by {
        text.push_str(&format!("selected_by={reason}\n"));
    }
    for path in test.paths.iter().take(MAX_LISTED_PATHS) {
        text.push_str(&format!("path={path}\n"));
    }
    text.push_str(&format!("paths_total={}\n", test.paths.len()));
    for memory in &test.memories {
        text.push_str(&format!("memory={memory}\n"));
    }
    text
}

// ---------------------------------------------------------------------------
// Run
// ---------------------------------------------------------------------------

/// Plans, runs every selected test once and accepts the baseline only after a
/// full, recorded pass on an unchanged snapshot. Called only by `regress --run`.
pub fn run(store: &Store, changed: Option<&str>) -> Result<Value> {
    ensure!(
        store.ready(),
        "Run braindead init before running regressions"
    );
    let idx = intel::scan(store, false)?;
    let edges = mapping::resolve(&store.root, &idx.files);
    let plan = regression::plan(store, &idx, &edges, changed)?;
    let digest = plan["digest"].as_str().unwrap_or_default().to_owned();
    let config = plan["config_digest"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    ensure!(
        is_hex64(&digest) && is_hex64(&config),
        "Plan without digests"
    );
    let baseline = match plan["baseline"].as_str() {
        Some(b @ ("none" | "accepted" | "invalid")) => b,
        _ => bail!("Plan with unknown baseline state"),
    };
    // Validate every row before the first launch, so a bad plan runs nothing.
    let tests = plan["selected"]
        .as_array()
        .context("Plan without selection")?
        .iter()
        .map(planned)
        .collect::<Result<Vec<_>>>()?;
    let acceptable = plan["acceptable"] == true;
    let mut warnings: Vec<String> = plan["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| w.as_str().map(str::to_owned))
        .collect();
    // Nothing ran. Keep the last proven baseline and do not manufacture
    // positive evidence for an empty selection.
    if tests.is_empty() {
        return Ok(json!({
            "passed":null,"accepted":false,"accept":"no_tests","run":null,
            "digest":digest,"config_digest":config,"baseline":baseline,
            "selected":0,"skipped":plan["skipped"].as_array().map_or(0, Vec::len),
            "results":[],"summary":null,"warnings":warnings,
        }));
    }
    let exe = playtest::renium(&store.root)?;
    warnings.push(NOT_PUSHED.to_owned());
    let run_id = uuid::Uuid::new_v4().simple().to_string()[..16].to_owned();
    let ctx = RunInfo {
        run: &run_id,
        config: &config,
        snapshot: &digest,
        baseline,
    };

    let mut results = Vec::new();
    let mut recorded_all = true;
    let mut stop = false;
    let (mut passed_n, mut failed_n, mut not_run_n) = (0, 0, 0);
    for test in &tests {
        let result = if stop {
            Outcome {
                reasons: vec!["not_run_after_launch_failure"],
                ..Default::default()
            }
        } else {
            launch(&exe, &store.root, test)
        };
        let outcome = if result.passed {
            passed_n += 1;
            "passed"
        } else if result.launched {
            failed_n += 1;
            "failed"
        } else {
            not_run_n += 1;
            "not_run"
        };
        // A missing or broken rbx would fail every remaining test the same way.
        stop |= !result.launched;
        let record = match write(
            store,
            format!("Regression {} {outcome}", test.id),
            test_text(&ctx, test, outcome, &result),
            format!("{TAG},regression,{outcome},run-{run_id}"),
        ) {
            Ok(id) => Some(id),
            Err(e) => {
                recorded_all = false;
                warnings.push(format!("Could not record result of {}: {e}", test.id));
                None
            }
        };
        results.push(json!({
            "id":test.id,"outcome":outcome,"passed":result.passed,"exit":result.exit,
            "reasons":result.reasons,"timeout":test.timeout,"expression":test.expression(),
            "memories":test.memories,"record":record,
        }));
    }
    let passed = failed_n == 0 && not_run_n == 0;

    // Accept only after everything passed and was recorded, on a fresh scan.
    let accept_state: &str = if !passed {
        "tests_failed"
    } else if !recorded_all {
        "records_incomplete"
    } else if !acceptable {
        warnings.push("The snapshot is uncertain, so the baseline was not accepted.".into());
        "snapshot_uncertain"
    } else {
        match regression::accept(store, &idx, &digest) {
            Ok(()) => "accepted",
            Err(e) => {
                warnings.push(format!("Baseline not accepted: {e}"));
                "reverify_failed"
            }
        }
    };
    let accepted = accept_state == "accepted";

    let mut text = header(&ctx, "run");
    text.push_str(&format!(
        "outcome={}\npassed={passed_n}\nfailed={failed_n}\nnot_run={not_run_n}\naccepted={accepted}\naccept={accept_state}\n",
        if passed { "passed" } else { "failed" }
    ));
    for test in tests.iter().take(MAX_SUMMARY_TESTS) {
        text.push_str(&format!("tests={}\n", test.id));
    }
    let outcome = if passed { "passed" } else { "failed" };
    let summary = match write(
        store,
        format!("Regression run {outcome}, {} tests", tests.len()),
        text,
        format!("{TAG},regression,{outcome},run-{run_id},run-summary"),
    ) {
        Ok(id) => Some(id),
        Err(e) => {
            warnings.push(format!("Could not record the run summary: {e}"));
            None
        }
    };
    Ok(json!({
        "passed":passed,"accepted":accepted,"accept":accept_state,"run":run_id,
        "digest":digest,"config_digest":config,"baseline":baseline,
        "selected":tests.len(),"skipped":plan["skipped"].as_array().map_or(0, Vec::len),
        "results":results,"summary":summary,"warnings":warnings,
    }))
}

// ---------------------------------------------------------------------------
// Results
// ---------------------------------------------------------------------------

/// Parses a record body into known fields. Returns `None` for other memories.
fn parse(text: &str) -> Option<Value> {
    let mut lines = text.lines();
    if lines.next()? != MARKER {
        return None;
    }
    let mut out = Map::new();
    for line in lines {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !KEYS.contains(&key) {
            continue;
        }
        if LIST_KEYS.contains(&key) {
            out.entry(key)
                .or_insert_with(|| json!([]))
                .as_array_mut()?
                .push(json!(value));
        } else {
            out.insert(key.to_owned(), json!(value));
        }
    }
    out.contains_key("record").then_some(Value::Object(out))
}

fn is_record(e: &Entry) -> bool {
    e.scope == "private" && e.kind == "playtest" && e.tags.iter().any(|t| t == TAG)
}

/// Lists recorded regression results, newest first. `query` matches the
/// title, tags and record text case-insensitively, all terms required.
pub fn results(store: &Store, query: Option<&str>, limit: usize, offset: usize) -> Result<Value> {
    ensure!((1..=MAX_LIMIT).contains(&limit), "Use limit 1..{MAX_LIMIT}");
    let query = query.unwrap_or_default();
    ensure!(query.len() <= MAX_QUERY, "Query too long");
    if !store.ready() {
        return Ok(json!({"results":[],"total":0,"warnings":["Run braindead init first"]}));
    }
    let terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .take(16)
        .collect();
    let (entries, warnings) = store.all(Some("private"))?;
    let rows: Vec<_> = entries
        .iter()
        .filter(|e| is_record(e))
        .filter_map(|e| parse(&e.text).map(|fields| (e, fields)))
        .filter(|(e, fields)| {
            // Match values only, so `failed` does not hit the `failed=0` counter of a passed run.
            let mut hay = format!("{}\n{}", e.title, e.tags.join("\n"));
            for value in fields.as_object().into_iter().flat_map(|o| o.values()) {
                match value {
                    Value::Array(items) => items
                        .iter()
                        .filter_map(Value::as_str)
                        .for_each(|s| hay.extend(["\n", s])),
                    other => hay.extend(["\n", other.as_str().unwrap_or_default()]),
                }
            }
            let hay = hay.to_lowercase();
            terms.iter().all(|t| hay.contains(t.as_str()))
        })
        .collect();
    let total = rows.len();
    let page: Vec<_> = rows
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(e, fields)| json!({"id":e.id,"updated":e.updated,"title":e.title,"fields":fields}))
        .collect();
    Ok(json!({"results":page,"total":total,"offset":offset,"limit":limit,"warnings":warnings}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> Value {
        json!({"id":"parcel_shop","check":"ParcelShopTestsPassed","timeout":120,
            "paths":["tests/ShopService.spec.luau"],"memories":["p-0000000000000f1c"],
            "expression":"os.exit()","reasons":["impacted:tests/A.luau by src/B.luau depth 3 (resolved)","config_changed"]})
    }

    #[test]
    fn plan_rows_are_revalidated_and_the_expression_is_rebuilt() {
        let t = planned(&row()).unwrap();
        assert_eq!(t.expression(), "shared.ParcelShopTestsPassed == true");
        assert_eq!(t.selected_by, ["config_changed", "impacted"]);
        for (key, bad) in [
            ("check", json!("x == true or os")),
            ("check", json!("end")),
            ("check", json!("A.B")),
            ("id", json!("1abc")),
            ("timeout", json!(0)),
            ("timeout", json!(901)),
            ("timeout", json!("120")),
            ("memories", json!(["g-0000000000000f1c"])),
            ("paths", json!([])),
            ("paths", json!(["a\nrecord=run"])),
        ] {
            let mut r = row();
            r[key] = bad;
            assert!(planned(&r).is_err(), "{key} should be rejected");
        }
    }

    #[test]
    fn classification_needs_exit_zero_and_our_positive_until() {
        let ok =
            || Report::Json(json!({"ok":true,"until":{"ok":true,"condition":"shared.OK == true"}}));
        assert!(!classify("shared.Other == true", true, Some(0), ok(), b"").passed);
        assert!(
            !classify(
                "shared.OK == true",
                true,
                Some(0),
                Report::Json(json!({"ok":true,"until":{"ok":true}})),
                b""
            )
            .passed
        );
        assert!(classify("shared.OK == true", true, Some(0), ok(), b"").passed);
        assert_eq!(
            classify("shared.OK == true", false, Some(1), ok(), b"").reasons,
            ["exit_nonzero"]
        );
        assert!(!classify("shared.OK == true", true, Some(0), Report::NotJson, b"").passed);
        assert!(!classify("shared.OK == true", true, Some(0), Report::Oversized, b"").passed);
        assert!(!classify("shared.OK == true", true, Some(0), Report::ReadFailed, b"").passed);
        for report in [
            json!({"ok":true}),
            json!({"ok":true,"untilConsole":{"matched":true}}),
            json!({"ok":true,"until":{"ok":true},"clientUntil":{"ok":true}}),
            json!({"ok":true,"until":{"ok":false,"timedOut":true}}),
            json!({"ok":true,"until":{"ok":true},"errors":["boom"]}),
            json!({"ok":false,"until":{"ok":true}}),
            json!("text"),
        ] {
            assert!(
                !classify(
                    "shared.OK == true",
                    true,
                    Some(0),
                    Report::Json(report.clone()),
                    b""
                )
                .passed,
                "{report}"
            );
        }
    }

    #[test]
    fn bounded_reads_drain_large_output() {
        let big = vec![b' '; MAX_REPORT + 10];
        assert!(matches!(bounded(&big[..]), Report::Oversized));
        assert!(matches!(bounded(&b"{\"ok\":true}"[..]), Report::Json(_)));
        assert!(matches!(bounded(&b"not json"[..]), Report::NotJson));
    }

    #[test]
    fn records_parse_back_into_known_fields() {
        let text = format!(
            "{MARKER}\nrecord=test\nrun=abc\ntest=t\noutcome=failed\nreason=exit_nonzero\nreason=until_not_confirmed\npath=a.luau\nunknown=x\n"
        );
        let v = parse(&text).unwrap();
        assert_eq!(v["reason"], json!(["exit_nonzero", "until_not_confirmed"]));
        assert_eq!(v["outcome"], "failed");
        assert!(v.get("unknown").is_none());
        assert!(parse("Recorded today. braindead-regression 1").is_none());
    }

    // Shapes of real `rbx --output-mode json test` error documents; the port,
    // pid, place and runtime id stand in for the identifiers Renium prints.
    const BUSY: &str = r#"{"error":"Studio did not start the play session after 3 attempts: Studio refused the start: Failed to start the test because a previous one is still in progress.. Check the Edit window for a dialog, or run rbx status","ok":false}"#;
    const BRIDGE: &str = r#"{"error":"Bridge response timed out awaiting startStopPlay on port 8781 after 2.0s","ok":false}"#;
    const BRIDGE_START: &str = r#"{"error":"Timed out waiting for the play session to start; last status: {\"error\":\"Bridge response timed out awaiting startStopPlay on port 8781 after 1.1s\"}, connected bridges: [{\"pid\":28056,\"placeName\":\"Secret.rbxlx\",\"runtimeId\":\"2655458b-9460-40ec-b66c-88b93dab9cf6\"}]","ok":false}"#;

    fn diag(doc: &str) -> Option<&'static str> {
        play_start_diagnostic(&serde_json::from_str(doc).unwrap())
    }

    #[test]
    fn known_play_start_failures_get_fixed_codes() {
        let prefixed = format!("[warning] project files changed\r\n{BRIDGE}\r\n");
        assert_eq!(
            stderr_diagnostic(prefixed.as_bytes()),
            Some("play_bridge_timeout")
        );
        assert_eq!(diag(BUSY), Some("play_start_previous_in_progress"));
        assert_eq!(diag(BRIDGE), Some("play_bridge_timeout"));
        assert_eq!(diag(BRIDGE_START), Some("play_bridge_timeout"));
        // The usual case: nothing on stdout, the error document on stderr.
        for (doc, code) in [
            (BUSY, "play_start_previous_in_progress"),
            (BRIDGE, "play_bridge_timeout"),
            (BRIDGE_START, "play_bridge_timeout"),
        ] {
            let stderr = format!("{doc}\r\n");
            let out = classify(
                "shared.OK == true",
                false,
                Some(1),
                Report::NotJson,
                stderr.as_bytes(),
            );
            assert!(!out.passed && out.launched);
            assert_eq!(out.reasons, ["exit_nonzero", "report_not_json", code]);
            // The same document on stdout is recognised as well, once.
            let out = classify(
                "shared.OK == true",
                false,
                Some(1),
                Report::Json(serde_json::from_str(doc).unwrap()),
                stderr.as_bytes(),
            );
            assert!(!out.passed);
            assert_eq!(out.reasons.last(), Some(&code));
            assert_eq!(out.reasons.iter().filter(|r| **r == code).count(), 1);
        }
    }

    #[test]
    fn generic_timeouts_and_other_errors_get_no_play_start_code() {
        for doc in [
            // Other bridge requests time out too; they say nothing about Play.
            r#"{"error":"Bridge response timed out awaiting executeLuau on port 8781 after 2.0s","ok":false}"#,
            r#"{"error":"Bridge response timed out awaiting getStudioChangeState on port 8781 after 2.0s","ok":false}"#,
            r#"{"error":"Bridge response timed out before sending startStopPlay","ok":false}"#,
            // A play session that never started for another reason.
            r#"{"error":"Timed out waiting for the play session to start; last status: {\"error\":\"Bridge response timed out awaiting executeLuau on port 8781 after 1.1s\"}","ok":false}"#,
            r#"{"error":"Timed out waiting for the play session to start; last status: {\"playing\":false} Bridge response timed out awaiting startStopPlay on port 1","ok":false}"#,
            // Stopping, not starting, timed out.
            r#"{"error":"Studio did not finish stopping after the plugin stop request; last status: {\"error\":\"Bridge response timed out awaiting startStopPlay on port 8781 after 2.0s\"}","ok":false}"#,
            r#"{"ok":false,"stopped":{"error":"Studio did not finish stopping after the plugin stop request; last status: {\"error\":\"Bridge response timed out awaiting startStopPlay on port 8781 after 2.0s\"}"}}"#,
            // Studio refused for a different reason, or the attempts are not a count.
            r#"{"error":"Studio did not start the play session after 3 attempts: Studio refused the start: Place is not saved","ok":false}"#,
            r#"{"error":"Studio did not start the play session after x attempts: Studio refused the start: Failed to start the test because a previous one is still in progress.","ok":false}"#,
            // The phrase in a quoted log line or the wrong place.
            r#"{"error":"Script error: a previous one is still in progress","ok":false}"#,
            r#"{"error":"Lua: Bridge response timed out awaiting startStopPlay on port 1","ok":false}"#,
            r#"{"message":"Bridge response timed out awaiting startStopPlay on port 1","ok":false}"#,
            // An until timeout is a test result, not a start failure.
            r#"{"ok":false,"until":{"ok":false,"timedOut":true}}"#,
            r#"{"error":"Bridge response timed out awaiting startStopPlay on port 1","ok":true}"#,
            r#"{"error":"Bridge response timed out awaiting startStopPlay on port 1"}"#,
            r#"["Bridge response timed out awaiting startStopPlay on port 1"]"#,
        ] {
            assert_eq!(diag(doc), None, "{doc}");
            let out = classify(
                "shared.OK == true",
                false,
                Some(1),
                Report::NotJson,
                doc.as_bytes(),
            );
            assert_eq!(out.reasons, ["exit_nonzero", "report_not_json"], "{doc}");
        }
        // Plain text, several documents, or an oversized stream are not one document.
        for stderr in [
            "error: Bridge response timed out awaiting startStopPlay on port 1".to_owned(),
            format!("{BRIDGE}\n{BUSY}"),
            format!("warning\n{BUSY}"),
        ] {
            assert_eq!(stderr_diagnostic(stderr.as_bytes()), None, "{stderr}");
        }
    }

    #[test]
    fn diagnostics_never_change_whether_a_test_passes() {
        let ok =
            || Report::Json(json!({"ok":true,"until":{"ok":true,"condition":"shared.OK == true"}}));
        // A pass stays a pass without a code, whatever stderr says.
        let out = classify("shared.OK == true", true, Some(0), ok(), BUSY.as_bytes());
        assert!(out.passed && out.reasons.is_empty());
        // Exit 0 without confirmation fails as before, without a start code.
        let out = classify(
            "shared.OK == true",
            true,
            Some(0),
            Report::Json(json!({"ok":true})),
            BRIDGE.as_bytes(),
        );
        assert!(!out.passed);
        assert_eq!(out.reasons, ["verification_failed", "until_not_confirmed"]);
        // A failed exit with a positive report still fails; the code only explains it.
        let out = classify("shared.OK == true", false, Some(1), ok(), BUSY.as_bytes());
        assert!(!out.passed);
        assert_eq!(
            out.reasons,
            ["exit_nonzero", "play_start_previous_in_progress"]
        );
        // Oversized stderr yields nothing.
        let big = vec![b' '; MAX_STDERR + 1];
        assert!(capped(&big[..], MAX_STDERR).is_err());
    }
}
