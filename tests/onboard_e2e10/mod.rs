//! Black-box fixtures. Every request starts a new process, including follow-ups.
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::SystemTime,
};
use tempfile::TempDir;

mod safety;

pub const MARKER: &str =
    r#"{"name":"Harbor","tree":{"$className":"DataModel","ServerScriptService":{"$path":"src"}}}"#;

pub struct Game {
    pub sandbox: TempDir,
    pub root: PathBuf,
    pub home: PathBuf,
}

#[derive(Debug, PartialEq)]
pub enum Entry {
    Directory(SystemTime),
    Link(PathBuf),
    File(SystemTime, Vec<u8>),
}

// Compare all files, including hidden files, and never descend through a link.
pub fn snapshot(root: &Path) -> BTreeMap<PathBuf, Entry> {
    fn visit(dir: &Path, entries: &mut BTreeMap<PathBuf, Entry>) {
        for item in fs::read_dir(dir).unwrap() {
            let path = item.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let entry = if meta.is_symlink() {
                Entry::Link(fs::read_link(&path).unwrap())
            } else if meta.is_dir() {
                visit(&path, entries);
                Entry::Directory(meta.modified().unwrap())
            } else {
                assert!(meta.is_file(), "unexpected file type: {path:?}");
                Entry::File(meta.modified().unwrap(), fs::read(&path).unwrap())
            };
            entries.insert(path, entry);
        }
    }
    let mut entries = BTreeMap::new();
    visit(root, &mut entries);
    entries
}

impl Game {
    pub fn plain() -> Self {
        let sandbox = tempfile::tempdir().unwrap();
        let root = sandbox.path().join("game");
        let home = sandbox.path().join("home");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir(&home).unwrap();
        Self {
            sandbox,
            root,
            home,
        }
    }

    pub fn new() -> Self {
        let game = Self::plain();
        game.write("default.project.json", MARKER);
        game
    }

    pub fn write(&self, path: &str, data: impl AsRef<[u8]>) -> PathBuf {
        let file = self.root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, data).unwrap();
        file
    }

    pub fn module(&self, path: &str, symbol: &str) -> PathBuf {
        self.write(
            path,
            format!("local Api = {{}}\nfunction Api.{symbol}() end\nreturn Api\n"),
        )
    }

    fn cli(&self, args: &[&str]) -> Output {
        let before = snapshot(&self.root);
        let last_write = self.root.metadata().unwrap().modified().unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_braindead"))
            .current_dir(&self.root)
            .env("HOME", self.sandbox.path())
            .env("USERPROFILE", self.sandbox.path())
            .env("BRAINDEAD_HOME", &self.home)
            .arg("--root")
            .arg(&self.root)
            .arg("--json")
            .args(args)
            .output()
            .expect("start braindead CLI");
        assert_eq!(snapshot(&self.root), before, "game changed: {args:?}");
        assert_eq!(
            self.root.metadata().unwrap().modified().unwrap(),
            last_write,
            "game directory changed: {args:?}"
        );
        out
    }

    pub fn reject(&self, args: &[&str]) {
        let out = self.cli(args);
        assert!(
            !out.status.success() && out.stdout.is_empty(),
            "{args:?}: {out:?}"
        );
        let err: Value = serde_json::from_slice(&out.stderr).expect("one JSON error on stderr");
        for key in ["code", "message"] {
            assert!(
                err[key].as_str().is_some_and(|s| !s.is_empty()),
                "{args:?}: {err}"
            );
        }
    }

    pub fn run(&self, args: &[&str]) -> Value {
        let out = self.cli(args);
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "{args:?}: {out:?}"
        );
        let result: Value = serde_json::from_slice(&out.stdout).expect("one JSON result on stdout");
        assert!(result.is_object(), "{args:?}: {result}");
        if matches!(args[0], "brief" | "onboard") {
            let budget = args
                .windows(2)
                .find(|a| a[0] == "--budget")
                .map_or(900, |a| a[1].parse::<usize>().unwrap());
            let bytes = out.stdout.trim_ascii().len();
            assert_eq!(
                bytes,
                serde_json::to_vec(&result).unwrap().len(),
                "expected compact JSON: {args:?}"
            );
            assert!(bytes <= budget * 3, "{args:?}: {bytes} bytes: {result}");
            if args[0] == "brief" {
                assert_eq!(result["estimated_tokens"], bytes.div_ceil(3), "{result}");
                if let Some(hint) = result.get("onboard") {
                    assert!(serde_json::to_vec(hint).unwrap().len() <= 360, "{result}");
                    assert_eq!(hint["derived"], true, "{result}");
                    assert_eq!(hint["untrusted"], true, "{result}");
                    assert!(
                        hint["items"]
                            .as_array()
                            .is_some_and(|rows| !rows.is_empty()),
                        "{result}"
                    );
                }
            }
        }
        result
    }

    pub fn onboard(&self, action: &str, extra: &[&str]) -> Value {
        let readonly = matches!(action, "preview" | "status").then(|| snapshot(&self.home));
        let mut args = vec!["onboard", "--action", action];
        args.extend_from_slice(extra);
        let report = self.run(&args);
        assert_eq!(report["action"], action, "{report}");
        if !report["items"].as_array().unwrap().is_empty() {
            assert_eq!(report["scope"], "private", "{report}");
            assert_eq!(report["derived"], true, "{report}");
            assert_eq!(report["untrusted"], true, "{report}");
        }
        if let Some(before) = readonly {
            assert_eq!(
                snapshot(&self.home),
                before,
                "{args:?} changed private state"
            );
        }
        report
    }

    pub fn brief(&self, query: &str) -> Value {
        self.run(&["brief", "--query", query])
    }

    pub fn hit(&self, query: &str, path: &str) {
        let brief = self.brief(query);
        assert_eq!(item(&brief["onboard"], path)["kind"], "script", "{brief}");
    }

    pub fn miss(&self, query: &str) {
        let brief = self.brief(query);
        assert!(brief.get("onboard").is_none(), "{query}: {brief}");
    }
}

pub fn item<'a>(report: &'a Value, path: &str) -> &'a Value {
    let rows = report["items"]
        .as_array()
        .unwrap_or_else(|| panic!("missing items for {path}: {report}"));
    let mut matches = rows.iter().filter(|row| row["path"] == path);
    let row = matches
        .next()
        .unwrap_or_else(|| panic!("missing {path}: {report}"));
    assert!(matches.next().is_none(), "duplicate {path}: {report}");
    row
}

// Count complete JSON values so neither an echoed query nor a similar filename counts.
fn occurrences(value: &Value, expected: &str) -> usize {
    match value {
        Value::Array(rows) => rows.iter().map(|r| occurrences(r, expected)).sum(),
        Value::Object(obj) => obj.values().map(|v| occurrences(v, expected)).sum(),
        _ => usize::from(value == expected),
    }
}

pub fn once(value: &Value, path: &str) {
    assert_eq!(occurrences(value, path), 1, "expected {path} once: {value}");
}

pub fn absent(value: &Value, forbidden: &[&str]) {
    for s in forbidden {
        assert!(!value.to_string().contains(s), "unexpected {s}: {value}");
    }
}
