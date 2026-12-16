//! Read only known Renium outcome fields. Never persist free-form report strings.
use crate::{
    Args,
    store::{Entry, Store},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

const MAX_REPORT: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Evidence {
    passed: bool,
    matched_wait: bool,
    failures: BTreeSet<&'static str>,
    lessons: BTreeSet<(&'static str, &'static str)>,
}

impl Evidence {
    fn error(&mut self, field: &'static str, error: &Value) {
        self.failures.insert(field);
        let Some(message) = error.as_str().or_else(|| error["message"].as_str()) else {
            return;
        };
        let message = message.to_ascii_lowercase();
        if message.contains("datastore")
            && (message.contains("throttl")
                || message.contains("queue")
                || message.contains("budget"))
        {
            self.lessons.insert((
                "DataStore request budget",
                "Check the request budget, coalesce frequent saves and retry transient throttling with bounded backoff. Verify that retries cannot duplicate a grant.",
            ));
        }
        if message.contains("studioaccesstoapisnotallowed")
            || (message.contains("datastore") && message.contains("studio access to api services"))
        {
            self.lessons.insert((
                "DataStore access in Studio",
                "Check whether Studio API access is disabled. Reproduce in a separate test experience with isolated data before changing settings.",
            ));
        }
        if message.contains("is not a valid member of")
            || (message.contains("infinite yield possible") && message.contains("waitforchild"))
        {
            self.lessons.insert((
                "Missing Roblox instance",
                "Check the instance path, spelling and replication side. For an expected replicated child, use a bounded WaitForChild and handle timeout explicitly.",
            ));
        }
    }

    fn errors(&mut self, field: &'static str, entries: &Value) -> Result<()> {
        for item in entries.as_array().context("Expected an array of errors")? {
            self.error(field, item);
        }
        Ok(())
    }

    fn side(&mut self, field: &'static str, side: &Value) -> Result<()> {
        if !side["error"].is_null() {
            self.error(field, &side["error"]);
        } else {
            self.errors(field, &side["entries"])?;
        }
        Ok(())
    }

    pub(crate) fn analyze(report: &Value) -> Result<Self> {
        ensure!(report.is_object(), "Expected a playtest JSON object");
        let mut evidence = Self::default();
        for field in [
            "ok",
            "passed",
            "serverReady",
            "playersReady",
            "stopped",
            "timedOut",
        ] {
            if let Some(flag) = report.get(field) {
                if field == "stopped" && flag.is_object() {
                    evidence.error(field, &flag["error"]);
                    continue;
                }
                let flag = flag.as_bool().context("Expected a boolean playtest flag")?;
                if flag == (field == "timedOut") {
                    evidence.failures.insert(field);
                } else if matches!(field, "ok" | "passed") {
                    evidence.passed = true;
                }
            }
        }
        for field in [
            "until",
            "clientUntil",
            "untilConsole",
            "result",
            "clientResult",
            "at",
            "shot",
        ] {
            let Some(check) = report.get(field) else {
                continue;
            };
            if check.as_bool() == Some(false)
                || check["ok"] == false
                || check["passed"] == false
                || check["matched"] == false
                || check["moved"] == false
                || check["timedOut"] == true
                || check["conditionMet"] == false
            {
                evidence.failures.insert(field);
            }
            if !check["error"].is_null() {
                evidence.error(field, &check["error"]);
            }
            if matches!(field, "until" | "clientUntil" | "untilConsole") {
                let expected = if field == "untilConsole" {
                    "matched"
                } else {
                    "ok"
                };
                ensure!(
                    check[expected] == true || evidence.failures.contains(field),
                    "Missing outcome for playtest wait"
                );
                evidence.matched_wait |= check[expected] == true;
            }
        }
        if !report["error"].is_null() {
            evidence.error("error", &report["error"]);
        }
        if let Some(errors) = report.get("errors") {
            evidence.errors("errors", errors)?;
        }
        if let Some(errors) = report.get("consoleErrors") {
            ensure!(errors.is_object(), "Invalid consoleErrors object");
            if !errors["error"].is_null() {
                evidence.error("consoleErrors", &errors["error"]);
            }
            if let Some(server) = errors.get("server") {
                evidence.side("server", server)?;
            }
            if let Some(clients) = errors.get("clients") {
                for client in clients
                    .as_array()
                    .context("Expected console clients array")?
                {
                    evidence.side("client", client)?;
                }
            }
        }
        for field in ["console", "clientConsole"] {
            if let Some(lines) = report[field].as_array() {
                for line in lines {
                    if ["type", "level"]
                        .iter()
                        .any(|key| matches!(line[*key].as_str(), Some("error" | "MessageError")))
                    {
                        evidence.error(field, line);
                    }
                }
            } else if !report[field]["error"].is_null() {
                evidence.error(field, &report[field]["error"]);
            }
        }
        ensure!(
            evidence.passed || !evidence.failures.is_empty(),
            "Missing playtest outcome"
        );
        Ok(evidence)
    }

    pub(crate) fn verification_check(&self) -> Result<()> {
        ensure!(self.failures.is_empty(), "the playtest reported a failure");
        ensure!(self.passed, "the playtest outcome was inconclusive");
        ensure!(
            self.matched_wait,
            "no successful --until, --client-until or --until-console check was reported"
        );
        Ok(())
    }

    fn verify(&self, store: &Store, before: &Entry) -> Result<()> {
        self.verification_check()?;
        store.feedback_if_current(before)?;
        Ok(())
    }

    pub(crate) fn outcome(&self) -> &'static str {
        if !self.failures.is_empty() {
            "failed"
        } else if self.passed {
            "passed"
        } else {
            "inconclusive"
        }
    }

    fn details(&self) -> String {
        let outcome = self.outcome();
        let fields = self.failures.iter().copied().collect::<Vec<_>>().join(", ");
        let mut details = if outcome == "inconclusive" {
            "No usable JSON outcome was available.".to_owned()
        } else if fields.is_empty() {
            "No failures reported. This does not verify unasserted behavior.".to_owned()
        } else {
            format!("Failure signals in {fields}.")
        };
        for (topic, _) in &self.lessons {
            details.push_str(&format!(" Possible cause: {topic}."));
        }
        details
    }

    /// Write only the private playtest summary. Inferred causes stay in its
    /// text; nothing reaches global or project memory.
    fn write_summary(&self, store: &Store, prefix: &str) -> Result<Value> {
        let outcome = self.outcome();
        store.write(
            &Args {
                kind: Some("playtest".into()),
                scope: Some("private".into()),
                title: Some(format!("Renium playtest {outcome}")),
                text: Some(format!("{prefix} {}", self.details())),
                tags: Some(format!("renium,playtest,{outcome}")),
                ..Default::default()
            },
            false,
        )
    }

    /// Private-only record for automatic report imports. Never writes global
    /// lessons, votes or baselines. `key` is a content digest of the report,
    /// so the summary text is deterministic: a retry after an interrupted
    /// import reuses the existing note through Store deduplication instead of
    /// creating a second one.
    pub(crate) fn save_private(&self, store: &Store, key: &str) -> Result<Value> {
        ensure!(
            store.ready(),
            "Run braindead init before importing playtests"
        );
        ensure!(
            (16..=64).contains(&key.len())
                && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "Invalid playtest report key"
        );
        let outcome = self.outcome();
        let summary = self.write_summary(store, &format!("Imported report {}.", &key[..16]))?;
        Ok(json!({"outcome":outcome,"summary":summary,"lessons":[]}))
    }

    fn save(&self, store: &Store) -> Result<Value> {
        let outcome = self.outcome();
        // Keep separate runs distinct even when Store deduplicates identical notes.
        let instant = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
        let summary = self.write_summary(store, &format!("Recorded {instant}."))?;
        let mut lessons = Vec::new();
        for (title, advice) in &self.lessons {
            lessons.push(store.write(
                &Args {
                    kind: Some("knowledge".into()),
                    scope: Some("global".into()),
                    title: Some(format!("Inferred: {title}")),
                    text: Some(format!(
                        "Inferred from a playtest error. Unverified. {advice}"
                    )),
                    tags: Some("renium,playtest,inferred".into()),
                    ..Default::default()
                },
                false,
            )?);
        }
        Ok(json!({"outcome":outcome,"summary":summary,"lessons":lessons}))
    }
}

pub fn learn(store: &Store, report: Value) -> Result<Value> {
    ensure!(
        store.ready(),
        "Run braindead init before importing playtests"
    );
    Evidence::analyze(&report)?.save(store)
}

// Resolve before switching working directories. In particular, never let Windows
// pick up a game-local rbx.exe or a batch script with shell argument expansion.
pub(crate) fn renium(root: &Path) -> Result<PathBuf> {
    let path = env::var_os("PATH").context("PATH is missing")?;
    let name = if cfg!(windows) { "rbx.exe" } else { "rbx" };
    let repo = root
        .ancestors()
        .find(|p| p.join(".git").exists())
        .unwrap_or(root);
    for dir in env::split_paths(&path).filter(|dir| dir.is_absolute()) {
        if let Ok(exe) = dir.join(name).canonicalize()
            && exe.is_file()
            && !exe.starts_with(repo)
            && (!cfg!(windows)
                || exe
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")))
        {
            return Ok(exe);
        }
    }
    anyhow::bail!("Install a trusted rbx executable on PATH outside this game")
}

pub fn run(
    store: &Store,
    args: &[OsString],
    trace: bool,
    verify: Option<&str>,
) -> Result<ExitCode> {
    ensure!(
        store.ready(),
        "Run braindead init before recording playtests"
    );
    for arg in args {
        let arg = arg.to_string_lossy();
        let name = arg.split('=').next().unwrap_or_default();
        ensure!(
            !matches!(
                name,
                "--project" | "--place" | "--output-mode" | "--fields" | "--verify"
            ),
            "Only pass rbx test flags. Braindead selects the project and output mode."
        );
    }
    let collect = trace && !args.iter().any(|a| a == "--help" || a == "-h");
    if collect {
        ensure!(
            !args.iter().any(|arg| matches!(
                arg.to_string_lossy().split('=').next(),
                Some("--result" | "--client-result")
            )),
            "--trace supplies both result flags. Import your own report with braindead trace instead."
        );
    }
    let before = verify
        .map(|id| store.read(id))
        .transpose()
        .context("Cannot verify requested memory")?;
    if let Some(entry) = &before {
        ensure!(
            matches!(entry.status(&store.root), "unchanged" | "unlinked"),
            "Cannot verify a memory whose source changed or is unavailable. Recheck the file first."
        );
    }
    let mut command = Command::new(renium(&store.root)?);
    command
        .current_dir(&store.root)
        .args(["--output-mode", "json", "test"])
        .args(args);
    if collect {
        const EXPORT: &str =
            "return shared.BraindeadTrace and shared.BraindeadTrace.export() or nil";
        command.args(["--result", EXPORT, "--client-result", EXPORT]);
    }
    let mut child = command
        .stdout(Stdio::piped())
        .spawn()
        .context("Could not launch rbx test")?;
    let mut pipe = child.stdout.take().context("No Renium output pipe")?;
    let mut report = Vec::new();
    let mut output = io::stdout().lock();
    let mut chunk = [0; 16384];
    let mut broken = false;
    loop {
        let count = match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                drop(pipe);
                let _ = child.wait();
                return Err(e.into());
            }
        };
        // Keep draining even when the caller closes stdout, so Renium can stop Play.
        broken |= output.write_all(&chunk[..count]).is_err();
        if report.len() <= MAX_REPORT {
            report.extend_from_slice(&chunk[..count]);
        }
    }
    drop(output);
    let status = child.wait()?;
    if !args.iter().any(|arg| arg == "--help" || arg == "-h") {
        if collect {
            let capture = || -> Result<Value> {
                ensure!(report.len() <= MAX_REPORT, "Trace report exceeds 8 MiB");
                crate::runtime::ingest(
                    &store.auxiliary("runtime")?,
                    &serde_json::from_slice(&report)?,
                )
            };
            match capture() {
                Ok(summary) => eprintln!("braindead trace: {summary}"),
                Err(err) => eprintln!("braindead: could not import trace: {err}"),
            }
        }
        let mut evidence = if report.len() <= MAX_REPORT {
            serde_json::from_slice(&report)
                .ok()
                .and_then(|value| Evidence::analyze(&value).ok())
                .unwrap_or_default()
        } else {
            Evidence::default()
        };
        if !status.success() {
            evidence.failures.insert("process");
        }
        if let Err(err) = evidence.save(store) {
            eprintln!("braindead: could not record all playtest notes: {err}");
        }
        if let Some(entry) = before {
            match evidence.verify(store, &entry) {
                Ok(()) => eprintln!("braindead: recorded one helpful vote for {}", entry.id),
                Err(err) => eprintln!("braindead: no vote for {}: {err}", entry.id),
            }
        }
    } else if before.is_some() {
        eprintln!("braindead: no vote because help does not run a playtest");
    }
    if broken {
        eprintln!("braindead: output stream closed during playtest");
    }
    Ok(ExitCode::from(
        status
            .code()
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(1),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verification_requires_a_positive_wait_and_no_failures() {
        for report in [
            json!({"ok":true,"until":{"ok":true}}),
            json!({"ok":true,"clientUntil":{"ok":true}}),
            json!({"ok":true,"untilConsole":{"matched":true}}),
        ] {
            let mut evidence = Evidence::analyze(&report).unwrap();
            assert!(evidence.verification_check().is_ok());
            evidence.failures.insert("process");
            assert!(evidence.verification_check().is_err());
        }
        for report in [
            json!({"ok":true}),
            json!({"ok":true,"result":true}),
            json!({"ok":false,"until":{"ok":true}}),
            json!({"ok":true,"until":{"ok":true},"untilConsole":{"matched":false}}),
            json!({"ok":true,"clientUntil":{"ok":true},"errors":["unrelated failure"]}),
        ] {
            let evidence = Evidence::analyze(&report).unwrap();
            assert!(evidence.verification_check().is_err());
        }
        assert!(Evidence::default().verification_check().is_err());
    }

    fn template_error() -> Value {
        json!({"ok":false,"error":"DataStore request throttled: queue is full"})
    }

    #[test]
    fn manual_learn_still_records_global_lessons() -> Result<()> {
        let root = tempfile::tempdir()?;
        let home = tempfile::tempdir()?;
        let store = Store::open_in(root.path(), true, Some(home.path().to_owned()))?;
        let saved = learn(&store, template_error())?;
        assert_eq!(saved["outcome"], "failed");
        assert_eq!(saved["lessons"].as_array().map(Vec::len), Some(1));
        assert_eq!(store.all(Some("global"))?.0.len(), 1);
        assert_eq!(store.all(Some("private"))?.0.len(), 1);
        Ok(())
    }

    #[test]
    fn private_save_never_writes_global_or_project_notes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let home = tempfile::tempdir()?;
        let store = Store::open_in(root.path(), true, Some(home.path().to_owned()))?;
        let evidence = Evidence::analyze(&template_error())?;
        assert!(!evidence.lessons.is_empty());
        let key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let first = evidence.save_private(&store, key)?;
        assert_eq!(first["outcome"], "failed");
        assert_eq!(first["lessons"], json!([]));
        assert!(store.all(Some("global"))?.0.is_empty());
        assert!(store.all(Some("project"))?.0.is_empty());
        let (private, _) = store.all(Some("private"))?;
        assert_eq!(private.len(), 1);
        assert!(
            private[0]
                .text
                .contains("Possible cause: DataStore request budget.")
        );
        assert!(!private[0].text.contains("queue is full"));

        // A retry with the same report key reuses the note.
        let again = evidence.save_private(&store, key)?;
        assert_eq!(again["summary"]["id"], first["summary"]["id"]);
        assert_eq!(store.all(Some("private"))?.0.len(), 1);

        assert!(evidence.save_private(&store, "not-a-key").is_err());
        assert!(evidence.save_private(&store, "ABCDEF0123456789").is_err());
        Ok(())
    }
}
