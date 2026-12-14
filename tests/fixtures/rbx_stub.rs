// BRAINDEAD TEST DOUBLE FOR rbx. This is not Renium and never talks to Studio.
// tests/regression.rs compiles it with rustc into a temporary bin directory and
// puts only that directory on PATH. It refuses to run without the marker
// variable, logs its arguments and working directory, and answers with a
// scripted JSON report chosen per check through BRAINDEAD_STUB_<check>:
// pass (default), fail, abort (no report, exit 3), unconfirmed (exit 0 but no
// `until`) or mismatch (exit 0, ok and `until.ok` true, but `until.condition`
// names a different check than the one that was asked for). BRAINDEAD_STUB_TOUCH names a file it appends to during the run.
use std::{env, fs::OpenOptions, io::Write, process::exit};

const RAW: &str = "STUB_RAW_SENTINEL_d41c";

fn main() {
    if env::var("BRAINDEAD_RBX_TEST_DOUBLE").as_deref() != Ok("1") {
        eprintln!("braindead rbx test double: refusing to run outside tests/regression.rs");
        exit(97);
    }
    let args: Vec<String> = env::args().skip(1).collect();
    let cwd = env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    if let Ok(log) = env::var("BRAINDEAD_STUB_LOG") {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .expect("stub log");
        writeln!(f, "{cwd}\u{1e}{}", args.join("\u{1f}")).expect("stub log write");
    }
    if let Ok(path) = env::var("BRAINDEAD_STUB_TOUCH") {
        let mut f = OpenOptions::new()
            .append(true)
            .open(path)
            .expect("touch target");
        writeln!(f, "\n-- changed by the rbx test double during the run").expect("touch");
    }
    let check = args
        .iter()
        .position(|a| a == "--until")
        .and_then(|i| args.get(i + 1))
        .and_then(|e| e.strip_prefix("shared."))
        .and_then(|e| e.strip_suffix(" == true"))
        .unwrap_or("")
        .to_owned();
    let mode = env::var(format!("BRAINDEAD_STUB_{check}")).unwrap_or_else(|_| "pass".into());
    match mode.as_str() {
        "pass" => {
            println!(
                r#"{{"ok":true,"until":{{"ok":true,"condition":"shared.{check} == true"}},"raw":"{RAW}"}}"#
            );
            exit(0)
        }
        "fail" => {
            println!(r#"{{"ok":false,"until":{{"ok":false,"timedOut":true}},"raw":"{RAW}"}}"#);
            exit(1)
        }
        "mismatch" => {
            println!(
                r#"{{"ok":true,"until":{{"ok":true,"condition":"shared.{check}Other == true"}},"raw":"{RAW}"}}"#
            );
            exit(0)
        }
        "unconfirmed" => {
            println!(r#"{{"ok":true,"raw":"{RAW}"}}"#);
            exit(0)
        }
        _ => {
            eprintln!("{RAW} aborted");
            exit(3)
        }
    }
}
