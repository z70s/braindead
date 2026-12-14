//! Public CLI integration tests for the v0.9 Obsidian vault import.
//!
//! Every scenario drives the compiled `braindead` binary only through its public
//! `--root` / `--json` CLI with synthetic temporary vaults, isolated temporary
//! game roots and an isolated `BRAINDEAD_HOME`. No real vaults, Git writes,
//! Studio sessions or internal storage shortcuts are used.

use image::{ImageBuffer, ImageFormat, Rgba};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

struct Sandbox {
    home: TempDir,
}

struct Game {
    root: TempDir,
    home: PathBuf,
}

struct Vault {
    // Outer directory holds the vault plus files that lie outside the vault.
    outer: TempDir,
}

impl Sandbox {
    fn new() -> Self {
        Self {
            home: tempfile::tempdir().expect("isolated BRAINDEAD_HOME"),
        }
    }

    fn game(&self) -> Game {
        let game = Game {
            root: tempfile::tempdir().expect("isolated game root"),
            home: self.home.path().to_path_buf(),
        };
        let init = game.run(&["init"]);
        assert_eq!(init["ready"], true, "init failed: {init}");
        game
    }
}

impl Game {
    fn cli(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_braindead"))
            .env("BRAINDEAD_HOME", &self.home)
            .current_dir(self.root.path())
            .arg("--root")
            .arg(self.root.path())
            .arg("--json")
            .args(args)
            .output()
            .expect("spawn braindead CLI")
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = self.cli(args);
        assert!(
            out.status.success(),
            "CLI failed for {args:?}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        let parsed: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|err| {
            panic!(
                "expected JSON on stdout for {args:?}: {err}\nstdout: {}",
                String::from_utf8_lossy(&out.stdout)
            )
        });
        assert!(parsed.is_object(), "response must be an object: {parsed}");
        parsed
    }

    fn reject(&self, args: &[&str]) -> Value {
        let out = self.cli(args);
        assert!(
            !out.status.success(),
            "expected rejection for {args:?}, got:\n{}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            out.stdout.is_empty(),
            "rejection must not write stdout for {args:?}"
        );
        let err: Value = serde_json::from_slice(&out.stderr).unwrap_or_else(|e| {
            panic!(
                "expected JSON error on stderr for {args:?}: {e}\nstderr: {}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        assert!(err["code"].as_str().is_some_and(|s| !s.is_empty()), "{err}");
        assert!(
            err["message"].as_str().is_some_and(|s| !s.is_empty()),
            "{err}"
        );
        err
    }

    fn obsidian(&self, action: &str, vault: &str, extra: &[&str]) -> Value {
        let mut args = vec!["obsidian", "--action", action, "--path", vault];
        args.extend_from_slice(extra);
        let report = self.run(&args);
        assert_report_shape(&report, action);
        report
    }

    fn obsidian_folder(&self, action: &str, vault: &str, folder: &str, extra: &[&str]) -> Value {
        let data = json!({ "folder": folder }).to_string();
        let mut args = vec!["--data", data.as_str()];
        args.extend_from_slice(extra);
        self.obsidian(action, vault, &args)
    }

    // Keep the original mutation statuses. A later preview describes the
    // already-imported vault, so it cannot complete an import report.
    fn import_all(&self, vault: &str, extra: &[&str]) -> (Value, Vec<Value>, Vec<Value>) {
        let report = self.obsidian(
            "import",
            vault,
            &[extra, &["--limit", "100", "--budget", "16000"]].concat(),
        );
        assert_eq!(
            report["partial"], false,
            "fixture should fit one report: {report}"
        );
        let items = report["items"].as_array().unwrap().clone();
        let issues = report["issues"].as_array().unwrap().clone();
        (report, items, issues)
    }

    fn paged_preview(&self, vault: &str) -> (Value, Vec<Value>, Vec<Value>) {
        let first = self.obsidian("preview", vault, &["--limit", "9", "--budget", "16000"]);
        let mut items: Vec<Value> = first["items"].as_array().unwrap().clone();
        let mut issues: Vec<Value> = first["issues"].as_array().unwrap().clone();
        let mut next = first.get("next_offset").and_then(Value::as_u64);
        let mut guard = 0;
        while let Some(offset) = next {
            guard += 1;
            assert!(guard < 50, "paging does not terminate: {first}");
            assert_eq!(offset as usize, items.len() + issues.len());
            let off = offset.to_string();
            let page = self.obsidian(
                "preview",
                vault,
                &["--limit", "9", "--budget", "16000", "--offset", &off],
            );
            assert_eq!(page["summary"], first["summary"]);
            items.extend(page["items"].as_array().unwrap().iter().cloned());
            issues.extend(page["issues"].as_array().unwrap().iter().cloned());
            next = page.get("next_offset").and_then(Value::as_u64);
        }
        (first, items, issues)
    }

    fn memory(&self, id: &str) -> Value {
        self.run(&["get", "--id", id])
    }

    fn list_ids(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for scope in ["private", "project", "global"] {
            let mut offset = 0usize;
            loop {
                let off = offset.to_string();
                let listed =
                    self.run(&["list", "--scope", scope, "--limit", "50", "--offset", &off]);
                let page = listed["results"].as_array().expect("list results");
                for entry in page {
                    out.insert(entry["id"].as_str().unwrap().to_owned());
                }
                if page.len() < 50 {
                    break;
                }
                offset += 50;
            }
        }
        out
    }

    fn search_ids(&self, query: &str) -> BTreeSet<String> {
        let found = self.run(&["search", "--query", query, "--limit", "50"]);
        found["results"]
            .as_array()
            .expect("search results")
            .iter()
            .map(|e| e["id"].as_str().unwrap().to_owned())
            .collect()
    }

    fn asset_search_ids(&self, query: &str) -> BTreeSet<String> {
        let found = self.run(&["asset", "--action", "search", "--query", query]);
        found["items"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|i| i["id"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl Vault {
    fn new() -> Self {
        let v = Self {
            outer: tempfile::tempdir().expect("synthetic vault container"),
        };
        fs::create_dir_all(v.root()).unwrap();
        v
    }

    fn root(&self) -> PathBuf {
        self.outer.path().join("vault")
    }

    fn abs(&self) -> String {
        clean_abs_path(&self.root())
    }

    fn write(&self, rel: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let full = self.root().join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(&full, bytes).unwrap();
        full
    }

    fn write_outside(&self, rel: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let full = self.outer.path().join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(&full, bytes).unwrap();
        full
    }

    /// Path -> bytes for every file below the vault container, including
    /// hidden config, trash and outside files.
    fn snapshot(&self) -> BTreeMap<String, Vec<u8>> {
        fn walk(dir: &Path, base: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if entry.file_type().unwrap().is_dir() {
                    out.insert(format!("{rel}/"), Vec::new());
                    walk(&path, base, out);
                } else {
                    out.insert(rel, fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(self.outer.path(), self.outer.path(), &mut out);
        out
    }
}

// ---------------------------------------------------------------------------
// Fixtures and helpers
// ---------------------------------------------------------------------------

fn clean_abs_path(path: &Path) -> String {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let text = canonical.to_string_lossy();
    #[cfg(windows)]
    if let Some(stripped) = text.strip_prefix(r"\\?\")
        && stripped.as_bytes().get(1) == Some(&b':')
    {
        return stripped.to_owned();
    }
    text.into_owned()
}

fn make_png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let img = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_fn(width, height, |x, y| Rgba(pixel(x, y)));
    let mut bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .expect("encode PNG");
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    bytes
}

fn harbor_map_png() -> Vec<u8> {
    make_png(48, 32, |x, y| {
        let wave = ((x * 7 + y * 3) % 23) as u8;
        [20 + wave, (90 + y * 4) as u8, (160 + x * 2) as u8, 255]
    })
}

fn sunset_png() -> Vec<u8> {
    make_png(24, 24, |x, y| {
        [(200 + x) as u8, (60 + y * 3) as u8, 30, 255]
    })
}

const ALPHA: &str = "---\n\
title: Harbor Lighthouse Plan\n\
tags: [lighthouse, Navigation]\n\
aliases: [Beacon]\n\
---\n\
# Harbor Lighthouse Plan\n\n\
The zephyrquartz beacon rotates every 12 seconds. #harbor #navigation\n\n\
See [[Beta]] and [[Shared Notes/Same|the projects twin]] and [[Missing Target]] and [[Same]].\n\n\
![[harbor-map.png]]\n\
External escape: [[../../outside-secret]] and ![leak](../../outside-image.png)\n";

const BETA: &str = "# Beta\n\nBeta tidal schedule depends on [[Harbor Lighthouse Plan]]. #tides\n";

fn build_vault() -> Vault {
    let v = Vault::new();
    v.write("Projects/Alpha.md", ALPHA);
    v.write("Projects/Beta.md", BETA);
    v.write("Projects/assets/harbor-map.png", harbor_map_png());
    v.write(
        "Projects/Same.md",
        "# Same\n\nProjects twin about quokkaharbor dredging. #twin\n",
    );
    v.write(
        "Shared Notes/Same.md",
        "# Same\n\nShared twin about quokkaarchive indexes. #twin\n",
    );
    v.write(
        "Journal/2026-12-01.md",
        "---\ntags:\n  - journal\n  - Daily\n---\nJournal entry mentions [[Beta]].\n\n![[sunset.png]]\n",
    );
    v.write("Journal/sunset.png", sunset_png());
    // Filler notes: the brief must not dump the whole vault.
    for i in 0..30 {
        v.write(
            &format!("Archive/Filler {i:02}.md"),
            format!(
                "# Filler {i:02}\n\nUnrelated fillerword{i:02}marker about weather and gardening.\n"
            ),
        );
    }
    // Unlinked attachment must not be imported (only linked attachments).
    v.write(
        "Archive/unlinked-ghost.png",
        make_png(8, 8, |_, _| [1, 2, 3, 255]),
    );
    // Obsidian configuration, trash and other hidden content must be excluded.
    v.write(".obsidian/app.json", r#"{"configsecretmarker": true}"#);
    v.write(
        ".obsidian/workspace.md",
        "# Workspace\n\nconfigsecretmarker in markdown\n",
    );
    v.write(
        ".trash/Deleted Idea.md",
        "# Deleted Idea\n\ntrashsecretmarker\n",
    );
    v.write(".hidden/Hidden.md", "# Hidden\n\nhiddensecretmarker\n");
    // Files outside the vault root must never be imported.
    v.write_outside("outside-secret.md", "# Outside\n\noutsidesecretmarker\n");
    v.write_outside("outside-image.png", make_png(8, 8, |_, _| [9, 9, 9, 255]));
    v
}

const SECRET_MARKERS: &[&str] = &[
    "configsecretmarker",
    "trashsecretmarker",
    "hiddensecretmarker",
    "outsidesecretmarker",
];

fn assert_report_shape(report: &Value, action: &str) {
    assert_eq!(report["action"], action, "report action: {report}");
    assert!(report["scope"].is_string(), "report scope: {report}");
    let summary = &report["summary"];
    for key in [
        "notes",
        "attachments",
        "created",
        "updated",
        "unchanged",
        "conflicts",
        "issues",
    ] {
        assert!(
            summary[key].is_u64(),
            "summary.{key} must be a count: {report}"
        );
    }
    assert!(report["items"].is_array(), "items array: {report}");
    assert!(report["issues"].is_array(), "issues array: {report}");
    assert!(report["partial"].is_boolean(), "partial bool: {report}");
    for item in report["items"].as_array().unwrap() {
        let path = item["path"].as_str().expect("item path");
        assert!(
            !path.contains('\\') && !path.starts_with('/') && !path.contains(':'),
            "item paths are vault-relative with forward slashes: {item}"
        );
        assert!(
            matches!(item["kind"].as_str(), Some("note" | "attachment")),
            "item kind: {item}"
        );
        assert!(
            matches!(
                item["status"].as_str(),
                Some("create" | "update" | "unchanged" | "conflict")
            ),
            "item status: {item}"
        );
    }
    for issue in report["issues"].as_array().unwrap() {
        assert!(issue["path"].is_string(), "issue path: {issue}");
        assert!(
            issue["reason"].as_str().is_some_and(|s| !s.is_empty()),
            "{issue}"
        );
        assert!(issue["target"].is_string(), "issue target: {issue}");
    }
}

fn assert_no_leaks(value: &Value, vault: &Vault, game: &Game) {
    let text = value.to_string();
    let forbidden = [
        clean_abs_path(vault.outer.path()),
        clean_abs_path(game.root.path()),
        clean_abs_path(&game.home),
    ];
    for needle in forbidden {
        for variant in [
            needle.clone(),
            needle.replace('\\', "\\\\"),
            needle.replace('\\', "/"),
        ] {
            assert!(
                !text.contains(&variant),
                "response leaks an absolute path {variant}: {text}"
            );
        }
    }
    for marker in SECRET_MARKERS {
        assert!(
            !text.contains(marker),
            "response leaks excluded content {marker}: {text}"
        );
    }
}

fn item<'a>(items: &'a [Value], path: &str) -> &'a Value {
    items
        .iter()
        .find(|i| i["path"] == path)
        .unwrap_or_else(|| panic!("missing report item {path}: {items:?}"))
}

fn item_id(items: &[Value], path: &str) -> String {
    item(items, path)["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| panic!("item {path} must carry an id after import: {items:?}"))
        .to_owned()
}

fn paths(items: &[Value]) -> BTreeSet<String> {
    items
        .iter()
        .map(|i| i["path"].as_str().unwrap().to_owned())
        .collect()
}

fn tags_lower(memory: &Value) -> BTreeSet<String> {
    memory["tags"]
        .as_array()
        .expect("memory tags")
        .iter()
        .map(|t| t.as_str().unwrap().trim_start_matches('#').to_lowercase())
        .collect()
}

fn links(memory: &Value) -> BTreeSet<String> {
    memory["links"]
        .as_array()
        .map(|a| a.iter().map(|l| l.as_str().unwrap().to_owned()).collect())
        .unwrap_or_default()
}

fn status_count(items: &[Value], status: &str) -> usize {
    items.iter().filter(|i| i["status"] == status).count()
}

const NOTE_PATHS: &[&str] = &[
    "Projects/Alpha.md",
    "Projects/Beta.md",
    "Projects/Same.md",
    "Shared Notes/Same.md",
    "Journal/2026-12-01.md",
];

// ---------------------------------------------------------------------------
// Scenarios
// ---------------------------------------------------------------------------

#[test]
fn preview_plans_whole_vault_without_writing_anything() {
    let sandbox = Sandbox::new();
    let game = sandbox.game();
    let vault = build_vault();
    let before = vault.snapshot();
    let memories_before = game.list_ids();

    let (report, items, issues) = game.paged_preview(&vault.abs());
    assert_eq!(
        report["scope"], "private",
        "default scope is private: {report}"
    );
    assert_no_leaks(&report, &vault, &game);

    let planned = paths(&items);
    for p in NOTE_PATHS {
        assert!(planned.contains(*p), "preview must plan {p}: {planned:?}");
    }
    for i in 0..30 {
        assert!(planned.contains(&format!("Archive/Filler {i:02}.md")));
    }
    assert!(planned.contains("Projects/assets/harbor-map.png"));
    assert!(planned.contains("Journal/sunset.png"));
    assert!(
        !planned.contains("Archive/unlinked-ghost.png"),
        "only linked attachments are imported: {planned:?}"
    );
    for p in &planned {
        assert!(
            !p.starts_with(".obsidian") && !p.starts_with(".trash") && !p.starts_with(".hidden"),
            "config, trash and hidden content must be excluded: {p}"
        );
        assert!(
            !p.contains("outside"),
            "external paths must be excluded: {p}"
        );
    }
    assert!(
        items.iter().all(|i| i["status"] == "create"),
        "first preview plans only creations: {items:?}"
    );
    let summary = &report["summary"];
    assert_eq!(summary["notes"], 35, "{report}");
    assert_eq!(summary["attachments"], 2, "{report}");
    assert_eq!(
        summary["created"], 37,
        "preview counts planned creations: {report}"
    );
    assert_eq!(summary["conflicts"], 0);
    assert_eq!(summary["issues"].as_u64().unwrap() as usize, issues.len());

    // Preview never writes memories, assets or vault files.
    assert_eq!(
        game.list_ids(),
        memories_before,
        "preview must not create memories"
    );
    assert!(game.search_ids("zephyrquartz").is_empty());
    assert!(game.asset_search_ids("harbor-map").is_empty());
    assert_eq!(vault.snapshot(), before, "preview must not touch the vault");
}

#[test]
fn import_maps_paths_tags_frontmatter_links_and_reports_missing_and_ambiguous_targets() {
    let sandbox = Sandbox::new();
    let game = sandbox.game();
    let vault = build_vault();
    let before = vault.snapshot();

    let (report, items, issues) = game.import_all(&vault.abs(), &[]);
    assert_eq!(report["scope"], "private");
    assert_no_leaks(&report, &vault, &game);
    assert_eq!(report["summary"]["created"], 37, "{report}");
    assert!(items.iter().all(|i| i["status"] == "create"), "{items:?}");

    // Title from frontmatter, original markdown incl. frontmatter, private scope.
    let alpha_id = item_id(&items, "Projects/Alpha.md");
    let alpha = game.memory(&alpha_id);
    assert_eq!(
        alpha["scope"], "private",
        "imported notes default to private: {alpha}"
    );
    assert_eq!(alpha["title"], "Harbor Lighthouse Plan", "{alpha}");
    let text = alpha["text"].as_str().unwrap();
    assert!(text.contains("zephyrquartz beacon"), "{alpha}");
    assert!(
        text.contains("title: Harbor Lighthouse Plan"),
        "frontmatter kept: {alpha}"
    );
    let tags = tags_lower(&alpha);
    for t in ["lighthouse", "navigation", "harbor"] {
        assert!(
            tags.contains(t),
            "tag {t} from frontmatter/inline: {tags:?}"
        );
    }
    assert_eq!(
        tags.iter().filter(|t| *t == "navigation").count(),
        1,
        "tags are merged and deduplicated: {tags:?}"
    );
    assert!(
        json_contains(&alpha, "Projects/Alpha.md"),
        "memory keeps the vault-relative source path: {alpha}"
    );

    // Title falls back to the file name; YAML list tags.
    let journal = game.memory(&item_id(&items, "Journal/2026-12-01.md"));
    assert_eq!(journal["title"], "2026-12-01", "{journal}");
    let jtags = tags_lower(&journal);
    assert!(
        jtags.contains("journal") && jtags.contains("daily"),
        "{jtags:?}"
    );

    // Same-named notes in different folders stay distinct.
    let same_projects = item_id(&items, "Projects/Same.md");
    let same_shared = item_id(&items, "Shared Notes/Same.md");
    assert_ne!(
        same_projects, same_shared,
        "same-named notes must not merge"
    );
    assert!(
        game.memory(&same_projects)["text"]
            .as_str()
            .unwrap()
            .contains("quokkaharbor")
    );
    assert!(
        game.memory(&same_shared)["text"]
            .as_str()
            .unwrap()
            .contains("quokkaarchive")
    );

    // Resolved wiki links become memory links within the same scope.
    let beta_id = item_id(&items, "Projects/Beta.md");
    let alpha_links = links(&alpha);
    assert!(alpha_links.contains(&beta_id), "[[Beta]] link: {alpha}");
    assert!(
        alpha_links.contains(&same_shared),
        "path-qualified link: {alpha}"
    );
    assert!(
        !alpha_links.contains(&same_projects),
        "ambiguous [[Same]] must not be guessed: {alpha}"
    );
    let beta = game.memory(&beta_id);
    assert!(
        links(&beta).contains(&alpha_id),
        "link by frontmatter title: {beta}"
    );

    // Missing and ambiguous targets are reported, never invented.
    let alpha_issues: Vec<&Value> = issues
        .iter()
        .filter(|i| i["path"] == "Projects/Alpha.md")
        .collect();
    let missing = alpha_issues
        .iter()
        .find(|i| i["target"].as_str().unwrap().contains("Missing Target"))
        .unwrap_or_else(|| panic!("missing link must be reported: {issues:?}"));
    let ambiguous = alpha_issues
        .iter()
        .find(|i| i["target"] == "Same")
        .unwrap_or_else(|| panic!("ambiguous link must be reported: {issues:?}"));
    assert!(
        ambiguous["reason"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("ambig"),
        "{ambiguous}"
    );
    assert_ne!(missing["reason"], ambiguous["reason"], "distinct reasons");
    assert_eq!(
        alpha_issues
            .iter()
            .filter(|i| i["reason"] == "excluded_link" && i["target"] == "")
            .count(),
        2,
        "both external links should be excluded with redacted targets: {issues:?}"
    );
    for issue in &issues {
        let target = issue["target"].as_str().unwrap();
        assert!(
            !Path::new(target).is_absolute() && !target.contains(":\\"),
            "issues carry no absolute paths: {issue}"
        );
    }

    // Excluded and external content never reaches the store.
    for marker in SECRET_MARKERS {
        assert!(
            game.search_ids(marker).is_empty(),
            "{marker} must not be imported"
        );
    }
    assert_eq!(
        vault.snapshot(),
        before,
        "import must leave the source vault unchanged"
    );
}

#[test]
fn embedded_png_restores_byte_identical_after_source_vault_is_gone() {
    let sandbox = Sandbox::new();
    let game = sandbox.game();
    let vault = build_vault();
    let original = harbor_map_png();

    let (_, items, _) = game.import_all(&vault.abs(), &[]);
    let png_item = item(&items, "Projects/assets/harbor-map.png");
    assert_eq!(png_item["kind"], "attachment");
    let asset_id = item_id(&items, "Projects/assets/harbor-map.png");
    let alpha = game.memory(&item_id(&items, "Projects/Alpha.md"));
    assert!(
        json_contains(&alpha, &asset_id),
        "note must reference its attachment by asset ID: {alpha}"
    );

    let asset = game.run(&["asset", "--action", "get", "--id", &asset_id]);
    assert_eq!(
        asset["scope"], "private",
        "attachments follow the import scope: {asset}"
    );

    // Remove the whole source vault, then restore from Braindead storage.
    let outer = vault.outer.path().to_path_buf();
    drop(vault);
    assert!(!outer.exists(), "source vault must be gone");
    fs::create_dir_all(game.root.path().join("restored")).unwrap();
    game.run(&[
        "asset",
        "--action",
        "restore",
        "--id",
        &asset_id,
        "--path",
        "restored/harbor-map.png",
    ]);
    let restored = fs::read(game.root.path().join("restored/harbor-map.png")).unwrap();
    assert_eq!(restored, original, "restored PNG must be byte-identical");
    let decoded = image::load_from_memory(&restored).expect("restored PNG decodes");
    assert_eq!((decoded.width(), decoded.height()), (48, 32));
}

#[test]
fn repeated_import_is_idempotent_and_changes_are_conflict_aware() {
    let sandbox = Sandbox::new();
    let game = sandbox.game();
    let vault = build_vault();

    let (_, first, _) = game.import_all(&vault.abs(), &[]);
    let ids_after_first = game.list_ids();
    let assets_first = game.asset_search_ids("harbor-map");

    // Unchanged re-import: no duplicates, everything unchanged.
    let (again, second, _) = game.import_all(&vault.abs(), &[]);
    assert_eq!(again["summary"]["created"], 0, "{again}");
    assert_eq!(again["summary"]["updated"], 0, "{again}");
    assert_eq!(again["summary"]["unchanged"], 37, "{again}");
    assert_eq!(
        status_count(&second, "unchanged"),
        second.len(),
        "{second:?}"
    );
    for p in NOTE_PATHS {
        assert_eq!(item_id(&first, p), item_id(&second, p), "stable id for {p}");
    }
    assert_eq!(
        game.list_ids(),
        ids_after_first,
        "re-import must not duplicate memories"
    );
    assert_eq!(
        game.asset_search_ids("harbor-map"),
        assets_first,
        "no duplicate assets"
    );

    // Vault-only change updates the same memory in place.
    let beta_id = item_id(&first, "Projects/Beta.md");
    vault.write(
        "Projects/Beta.md",
        "# Beta\n\nRevised tidal schedule xylotide depends on [[Harbor Lighthouse Plan]]. #tides\n",
    );
    // Both sides changed: Braindead edit plus vault edit must surface a conflict.
    let alpha_id = item_id(&first, "Projects/Alpha.md");
    let alpha_rev = game.memory(&alpha_id)["updated"]
        .as_str()
        .unwrap()
        .to_owned();
    game.run(&[
        "update",
        "--id",
        &alpha_id,
        "--text",
        "Local Braindead edit keeps marigoldlocal notes.",
        "--revision",
        &alpha_rev,
    ]);
    vault.write(
        "Projects/Alpha.md",
        ALPHA.replace("12 seconds", "15 seconds"),
    );

    let preview = game.obsidian(
        "preview",
        &vault.abs(),
        &["--limit", "500", "--budget", "16000"],
    );
    let pitems = preview["items"].as_array().unwrap();
    assert_eq!(
        item(pitems, "Projects/Beta.md")["status"],
        "update",
        "{preview}"
    );
    assert_eq!(
        item(pitems, "Projects/Alpha.md")["status"],
        "conflict",
        "{preview}"
    );
    assert_eq!(preview["summary"]["conflicts"], 1, "{preview}");
    assert!(
        game.memory(&beta_id)["text"]
            .as_str()
            .unwrap()
            .contains("Beta tidal schedule"),
        "preview must not apply updates"
    );

    let (applied, third, _) = game.import_all(&vault.abs(), &[]);
    assert_eq!(applied["summary"]["updated"], 1, "{applied}");
    assert_eq!(applied["summary"]["conflicts"], 1, "{applied}");
    assert_eq!(applied["summary"]["created"], 0, "{applied}");
    assert_eq!(
        item_id(&third, "Projects/Beta.md"),
        beta_id,
        "update keeps id"
    );
    assert!(
        game.memory(&beta_id)["text"]
            .as_str()
            .unwrap()
            .contains("xylotide")
    );
    let alpha_now = game.memory(&alpha_id);
    let alpha_text = alpha_now["text"].as_str().unwrap();
    assert!(
        alpha_text.contains("marigoldlocal") && !alpha_text.contains("15 seconds"),
        "a conflict must never overwrite the local Braindead edit: {alpha_now}"
    );
    assert_eq!(
        game.list_ids(),
        ids_after_first,
        "no duplicates after changes"
    );
}

#[test]
fn folder_import_is_limited_to_the_selected_subtree() {
    let sandbox = Sandbox::new();
    let game = sandbox.game();
    let vault = build_vault();

    let preview = game.obsidian_folder(
        "preview",
        &vault.abs(),
        "Projects",
        &["--limit", "500", "--budget", "16000"],
    );
    let planned = paths(preview["items"].as_array().unwrap());
    assert_eq!(
        planned,
        BTreeSet::from(
            [
                "Projects/Alpha.md",
                "Projects/Beta.md",
                "Projects/Same.md",
                "Projects/assets/harbor-map.png",
            ]
            .map(str::to_owned)
        ),
        "folder paths stay vault-root relative and never leave the folder"
    );

    let report = game.obsidian_folder(
        "import",
        &vault.abs(),
        "Projects",
        &["--limit", "500", "--budget", "16000"],
    );
    assert_no_leaks(&report, &vault, &game);
    assert_eq!(report["summary"]["created"], 4, "{report}");
    assert!(
        game.search_ids("quokkaarchive").is_empty(),
        "outside folder not imported"
    );
    assert!(game.search_ids("fillerword07marker").is_empty());
    assert!(!game.search_ids("zephyrquartz").is_empty());

    // Escaping or absolute folders are rejected without writing.
    let ids = game.list_ids();
    for folder in ["../", "Projects/../../", ".obsidian"] {
        let data = json!({ "folder": folder }).to_string();
        let out = game.cli(&[
            "obsidian",
            "--action",
            "import",
            "--path",
            &vault.abs(),
            "--data",
            &data,
        ]);
        if out.status.success() {
            let r: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(
                r["summary"]["created"], 0,
                "folder {folder} must import nothing: {r}"
            );
        }
    }
    assert_eq!(game.list_ids(), ids);
}

#[test]
fn scope_isolation_rejections_and_project_opt_in() {
    let sandbox = Sandbox::new();
    let owner = sandbox.game();
    let other = sandbox.game();
    let vault = build_vault();

    owner.import_all(&vault.abs(), &[]);
    assert!(!owner.search_ids("zephyrquartz").is_empty());
    assert!(
        other.search_ids("zephyrquartz").is_empty(),
        "private imports never leak into another game sharing the home"
    );
    assert!(
        other.asset_search_ids("harbor-map").is_empty(),
        "private assets stay private"
    );

    // No global and no sharing scope; relative or missing vault paths are rejected.
    let ids = other.list_ids();
    other.reject(&[
        "obsidian",
        "--action",
        "import",
        "--path",
        &vault.abs(),
        "--scope",
        "global",
    ]);
    other.reject(&["obsidian", "--action", "import", "--path", "vault"]);
    let missing = clean_abs_path(vault.outer.path()) + "/does-not-exist";
    other.reject(&["obsidian", "--action", "import", "--path", &missing]);
    other.reject(&["obsidian", "--action", "sync", "--path", &vault.abs()]);
    assert_eq!(other.list_ids(), ids, "rejections write nothing");

    // Explicit project scope is separate from the private import ledger.
    let (proj, items, _) = other.import_all(&vault.abs(), &["--scope", "project"]);
    assert_eq!(proj["scope"], "project");
    let id = item_id(&items, "Projects/Alpha.md");
    assert_eq!(other.memory(&id)["scope"], "project");
    assert!(
        owner.search_ids("zephyrquartz").iter().all(|i| *i != id),
        "project memories of one game stay in that game"
    );
}

#[test]
fn report_paging_and_budget_stay_compact() {
    let sandbox = Sandbox::new();
    let game = sandbox.game();
    let vault = build_vault();

    let page = game.obsidian("preview", &vault.abs(), &["--limit", "3"]);
    assert!(
        page["items"].as_array().unwrap().len() + page["issues"].as_array().unwrap().len() <= 3
    );
    assert!(
        page["next_offset"].is_u64(),
        "more results need next_offset: {page}"
    );
    assert_eq!(page["summary"]["notes"], 35, "summary counts ignore paging");

    let tiny = game.obsidian("preview", &vault.abs(), &["--budget", "200"]);
    assert!(
        serde_json::to_vec(&tiny).unwrap().len() <= 200 * 3,
        "report respects its token budget: {tiny}"
    );
    assert!(
        tiny["partial"] == true || tiny["next_offset"].is_u64(),
        "{tiny}"
    );
    for bad in ["10", "20000"] {
        game.reject(&[
            "obsidian",
            "--action",
            "preview",
            "--path",
            &vault.abs(),
            "--budget",
            bad,
        ]);
    }
}

#[test]
fn brief_returns_relevant_imported_note_without_whole_vault() {
    let sandbox = Sandbox::new();
    let game = sandbox.game();
    let vault = build_vault();
    let (_, items, _) = game.import_all(&vault.abs(), &[]);
    let alpha_id = item_id(&items, "Projects/Alpha.md");

    let brief = game.run(&[
        "brief",
        "--query",
        "zephyrquartz lighthouse beacon",
        "--budget",
        "900",
    ]);
    let text = brief.to_string();
    assert!(
        json_contains(&brief, &alpha_id) || text.contains("Harbor Lighthouse Plan"),
        "brief must surface the relevant imported note: {brief}"
    );
    assert!(
        text.len() <= 900 * 4,
        "brief stays within budget: {} bytes",
        text.len()
    );
    let fillers = (0..30)
        .filter(|i| text.contains(&format!("fillerword{i:02}marker")))
        .count();
    assert!(
        fillers <= 2,
        "brief must not dump the vault ({fillers} filler notes): {brief}"
    );
    assert_no_leaks(&brief, &vault, &game);
}

fn json_contains(value: &Value, needle: &str) -> bool {
    match value {
        Value::String(s) => s.contains(needle),
        Value::Array(a) => a.iter().any(|v| json_contains(v, needle)),
        Value::Object(m) => m
            .iter()
            .any(|(k, v)| k.contains(needle) || json_contains(v, needle)),
        _ => false,
    }
}
