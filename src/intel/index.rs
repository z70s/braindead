//! Derived, disposable Luau index. Only the live directory walk supplies paths to open.
use super::luau::{self, Facts};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::{self, File, Metadata},
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;

// Increment when parsing semantics or the serialized facts change.
const SCHEMA: u32 = 1;
const MAX_SOURCE: u64 = 4 * 1024 * 1024;
const MAX_INPUT: u64 = 256 * 1024 * 1024;
const MAX_CACHE: u64 = 64 * 1024 * 1024;
const MAX_FILES: usize = 32_768;
const MAX_ENTRIES: usize = 250_000;
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    pub path: String,
    pub hash: String,
    pub side: String,
    pub facts: Facts,
}

#[derive(Debug)]
pub struct Index {
    pub files: Vec<Source>,
    pub stats: Value,
    pub warnings: Vec<String>,
}

fn linked(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT also identifies directory junctions.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn side(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    let stem = lower
        .rsplit_once('.')
        .map_or(lower.as_str(), |(stem, _)| stem);
    for part in stem.rsplit('/') {
        if part.ends_with(".server") {
            return "server";
        }
        if part.ends_with(".client") {
            return "client";
        }
        match part {
            "server" | "serverscriptservice" | "serverstorage" | "serverscripts" => return "server",
            "client"
            | "starterplayer"
            | "starterplayerscripts"
            | "startercharacterscripts"
            | "startergui"
            | "playerscripts"
            | "replicatedfirst"
            | "clientscripts" => return "client",
            "shared" | "replicatedstorage" => return "shared",
            _ => {}
        }
    }
    "unknown"
}

fn excluded(name: &str, depth: usize) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        ".git"
            | ".hg"
            | ".svn"
            | ".braindead"
            | ".renium"
            | ".cache"
            | ".idea"
            | ".vscode"
            | "node_modules"
            | "vendor"
            | "_index"
            | ".venv"
    ) || depth == 0
        && matches!(
            name.as_str(),
            "packages"
                | "serverpackages"
                | "devpackages"
                | "target"
                | "dist"
                | "build"
                | "coverage"
        )
}

fn cache_path(root: &Path, dir: &Path) -> Result<PathBuf> {
    ensure!(
        dir.is_absolute() && !dir.components().any(|c| c == Component::ParentDir),
        "Expected an absolute index cache directory without '..'"
    );
    // Validate each component before traversing it. Checking only the deepest
    // existing directory misses a junction with real subfolders below it.
    let mut ancestor = None;
    for path in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => break,
            Err(err) => return Err(err.into()),
        };
        // macOS exposes temporary directories through these system aliases.
        #[cfg(target_os = "macos")]
        if path != dir && (path == Path::new("/var") || path == Path::new("/tmp")) {
            continue;
        }
        ensure!(
            meta.is_dir() && !linked(&meta),
            "Unsafe index cache directory"
        );
        ancestor = Some(path);
    }
    let ancestor = ancestor.context("No index cache ancestor")?;
    let base = ancestor.canonicalize()?.join(dir.strip_prefix(ancestor)?);
    ensure!(
        !inside(&base, root),
        "Keep the index cache outside the project"
    );
    fs::create_dir_all(&base)?;
    let folder = base.canonicalize()?;
    ensure!(
        folder == base && !linked(&fs::symlink_metadata(&folder)?) && !inside(&folder, root),
        "Unsafe index cache directory"
    );
    let file = folder.join(format!("luau-v{SCHEMA}.cache"));
    match fs::symlink_metadata(&file) {
        Ok(meta) => ensure!(meta.is_file() && !linked(&meta), "Unsafe index cache file"),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(file)
}

fn inside(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
        || (cfg!(any(windows, target_os = "macos"))
            && path
                .ancestors()
                .any(|p| p.as_os_str().eq_ignore_ascii_case(root.as_os_str())))
}

fn bounded_read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = File::open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= limit,
        "File exceeds size limit or is not regular"
    );
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "File grew past size limit");
    Ok(bytes)
}

// A digest covers the exact serialized bytes, independent of the order in which
// a future deserializer iterates maps. The header also binds the cache to its root.
fn header(root: &Path, body: &[u8]) -> String {
    let project = blake3::hash(root.as_os_str().as_encoded_bytes());
    format!("braindead-luau {SCHEMA} {project} {}", blake3::hash(body))
}

fn load(file: &Path, root: &Path) -> Result<HashMap<String, Source>> {
    let bytes = bounded_read(file, MAX_CACHE)?;
    let newline = bytes
        .iter()
        .position(|&b| b == b'\n')
        .context("Missing header")?;
    let body = &bytes[newline + 1..];
    ensure!(
        bytes[..newline] == *header(root, body).as_bytes(),
        "Invalid index version, project or checksum"
    );
    let mut previous = HashMap::new();
    for row in body.split(|&b| b == b'\n').filter(|row| !row.is_empty()) {
        ensure!(previous.len() < MAX_FILES, "Too many cache records");
        let source: Source = serde_json::from_slice(row)?;
        ensure!(
            previous.insert(source.path.clone(), source).is_none(),
            "Duplicate cache record"
        );
    }
    Ok(previous)
}

fn save(file: &Path, root: &Path, sources: &[Source]) -> Result<()> {
    let mut body = Vec::new();
    for source in sources {
        serde_json::to_writer(&mut body, source)?;
        body.push(b'\n');
        ensure!(
            body.len() as u64 + 256 <= MAX_CACHE,
            "Index exceeds cache size limit"
        );
    }
    let mut temp = NamedTempFile::new_in(file.parent().context("Missing cache parent")?)?;
    writeln!(temp, "{}", header(root, &body))?;
    temp.write_all(&body)?;
    temp.as_file().sync_all()?;
    temp.persist(file)?;
    Ok(())
}

#[derive(Default)]
struct Scan {
    previous: HashMap<String, Source>,
    files: Vec<Source>,
    warnings: Vec<String>,
    bytes: u64,
    scanned: usize,
    reused: usize,
    skipped: usize,
}

impl Scan {
    fn skip(&mut self, message: String) {
        self.skipped += 1;
        if self.skipped <= 64 {
            self.warnings.push(message);
        }
    }

    fn source(&mut self, path: &Path, name: String) -> Result<()> {
        let bytes = bounded_read(path, MAX_SOURCE.min(MAX_INPUT - self.bytes))?;
        self.bytes += bytes.len() as u64;
        let raw = String::from_utf8(bytes).context("Not UTF-8")?;
        let source = if raw.contains("\r\n") {
            raw.replace("\r\n", "\n")
        } else {
            raw
        };
        let hash = blake3::hash(source.as_bytes()).to_hex().to_string();
        let facts = if let Some(old) = self.previous.remove(&name).filter(|old| old.hash == hash) {
            self.reused += 1;
            old.facts
        } else {
            luau::parse(&name, source.trim_start_matches('\u{feff}'))
        };
        self.files.push(Source {
            side: side(&name).to_owned(),
            path: name,
            hash,
            facts,
        });
        Ok(())
    }

    fn walk(&mut self, root: &Path, dir: &Path, depth: usize) -> Result<()> {
        ensure!(depth <= MAX_DEPTH, "Directory depth limit");
        let items = fs::read_dir(dir)?;
        for item in items {
            if self.scanned >= MAX_ENTRIES
                || self.files.len() >= MAX_FILES
                || self.bytes >= MAX_INPUT
            {
                break;
            }
            self.scanned += 1;
            let path = match item {
                Ok(entry) => entry.path(),
                Err(err) => {
                    self.skip(format!("Unreadable directory entry: {err}"));
                    continue;
                }
            };
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                self.skip("Skipped non-UTF-8 path".into());
                continue;
            };
            if excluded(name, depth) {
                continue;
            }
            if name.contains(['\\', ':']) || name.chars().any(char::is_control) {
                self.skip("Skipped non-portable path".into());
                continue;
            }
            let relative = path
                .strip_prefix(root)?
                .to_string_lossy()
                .replace('\\', "/");
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(err) => {
                    self.skip(format!("{relative}: {err}"));
                    continue;
                }
            };
            if linked(&meta) {
                self.skip(format!("{relative}: linked path"));
                continue;
            }
            let script = meta.is_file()
                && path.extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("lua") || ext.eq_ignore_ascii_case("luau")
                });
            if !meta.is_dir() && !script {
                continue;
            }
            if !path.canonicalize().is_ok_and(|p| p == path) {
                self.skip(format!("{relative}: path changed or unavailable"));
                continue;
            }
            let result = if meta.is_dir() {
                self.walk(root, &path, depth + 1)
            } else {
                self.source(&path, relative.clone())
            };
            if let Err(err) = result {
                self.skip(format!("{relative}: {err}"));
            }
        }
        Ok(())
    }
}

pub fn build(root: &Path, cache_dir: &Path, rebuild: bool) -> Result<Index> {
    let meta = fs::symlink_metadata(root)?;
    ensure!(
        meta.is_dir() && !linked(&meta),
        "Expected a real project directory"
    );
    let root = root.canonicalize()?;
    let cache = cache_path(&root, cache_dir)?;
    let mut scan = Scan::default();
    let mut dirty = true;
    if !rebuild && cache.try_exists()? {
        match load(&cache, &root) {
            Ok(previous) => {
                scan.previous = previous;
                dirty = false;
            }
            Err(err) => scan
                .warnings
                .push(format!("Rebuilding unreadable Luau cache: {err}")),
        }
    }
    scan.walk(&root, &root, 0)?;
    if scan.scanned >= MAX_ENTRIES || scan.files.len() >= MAX_FILES || scan.bytes >= MAX_INPUT {
        scan.warnings
            .push("Project scan limit reached; results may be incomplete".into());
    }
    if scan.skipped > 64 {
        scan.warnings
            .push(format!("{} more paths skipped", scan.skipped - 64));
    }
    scan.files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let parsed = scan.files.len() - scan.reused;
    let removed = scan.previous.len();
    let mut written = false;
    if dirty || parsed > 0 || removed > 0 {
        match save(&cache, &root, &scan.files) {
            Ok(()) => written = true,
            Err(err) => scan
                .warnings
                .push(format!("Could not persist Luau cache: {err}")),
        }
    }
    let stats = json!({"schema":SCHEMA,"files":scan.files.len(),"parsed":parsed,"reused":scan.reused,
        "removed":removed,"skipped":scan.skipped,"bytes":scan.bytes,"cache_written":written});
    Ok(Index {
        files: scan.files,
        stats,
        warnings: scan.warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Test place");
        let cache = temp.path().join("home/game-key");
        fs::create_dir(&root).unwrap();
        (temp, root, cache)
    }

    fn script(root: &Path, relative: &str, data: &[u8]) {
        let file = root.join(relative);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data).unwrap();
    }

    #[test]
    fn scans_services_and_rojo_names_but_skips_dependencies() {
        let (_temp, root, cache) = game();
        let expected = [
            ("ServerScriptService/Shop/init.luau", "server"),
            ("StarterPlayer/StarterPlayerScripts/HUD.lua", "client"),
            ("Workspace/Jump.client.lua", "client"),
            ("misc/Other.LUAU", "unknown"),
            ("src/ReplicatedStorage/SharedData.luau", "shared"),
            ("src/client/Views/Menu.lua", "client"),
            ("src/server/Wallet.luau", "server"),
            ("src/shared/Test.server.luau", "server"),
        ];
        for (path, _) in expected {
            script(&root, path, b"return {}");
        }
        for path in [
            ".git/skip.lua",
            ".braindead/skip.luau",
            ".renium/cache.lua",
            "Packages/dep.luau",
            "src/VENDOR/skip.lua",
            "src/node_modules/skip.lua",
            "readme.md",
        ] {
            script(&root, path, b"ignored");
        }
        let index = build(&root, &cache, false).unwrap();
        let files = index
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.side.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(files, expected);
        assert!(index.warnings.is_empty());
        assert_eq!(index.stats["parsed"], expected.len());
        assert_eq!(index.stats["reused"], 0);
    }

    #[test]
    fn unchanged_files_reuse_facts_even_if_line_endings_change() {
        let (_temp, root, cache) = game();
        script(&root, "A.lua", b"-- RawSourceMarker8041\r\nreturn 1\r\n");
        script(&root, "B.luau", b"return 2");
        let initial = build(&root, &cache, false).unwrap();
        assert_eq!(initial.stats["cache_written"], true);
        let file = cache_path(&root.canonicalize().unwrap(), &cache).unwrap();
        assert!(
            !fs::read_to_string(file)
                .unwrap()
                .contains("RawSourceMarker8041")
        );
        script(&root, "A.lua", b"-- RawSourceMarker8041\nreturn 1\n");
        let same = build(&root, &cache, false).unwrap();
        assert_eq!(same.stats["reused"], 2);
        assert_eq!(same.stats["parsed"], 0);
        assert_eq!(same.stats["cache_written"], false);
        assert_eq!(same.files[0].hash, initial.files[0].hash);
        script(&root, "B.luau", b"return 3");
        let edit = build(&root, &cache, false).unwrap();
        assert_eq!(edit.stats["parsed"], 1);
        assert_eq!(edit.stats["reused"], 1);
        assert_eq!(edit.stats["removed"], 0);
        assert_ne!(edit.files[1].hash, same.files[1].hash);
        assert_eq!(build(&root, &cache, true).unwrap().stats["parsed"], 2);
    }

    #[test]
    fn renamed_scripts_reparse_with_new_side_and_deleted_scripts_disappear() {
        let (_temp, root, cache) = game();
        script(&root, "Ui.client.lua", b"return true");
        script(&root, "Old.lua", b"return nil");
        build(&root, &cache, false).unwrap();
        fs::rename(root.join("Ui.client.lua"), root.join("Ui.server.lua")).unwrap();
        fs::remove_file(root.join("Old.lua")).unwrap();
        let changed = build(&root, &cache, false).unwrap();
        assert_eq!(changed.stats["removed"], 2);
        assert_eq!(changed.stats["parsed"], 1);
        assert_eq!(changed.files[0].side, "server");
        assert_eq!(changed.files.len(), 1);
        let again = build(&root, &cache, false).unwrap();
        assert_eq!(again.stats["reused"], 1);
        assert_eq!(again.stats["removed"], 0);
    }

    #[test]
    fn corrupted_foreign_and_untrusted_cache_records_do_not_supply_paths() {
        let (temp, root, cache) = game();
        let normalized = root.canonicalize().unwrap();
        let file = cache_path(&normalized, &cache).unwrap();
        script(&root, "Main.lua", b"return true");
        fs::write(&file, b"broken").unwrap();
        let rebuilt = build(&root, &cache, false).unwrap();
        assert!(!rebuilt.warnings.is_empty());
        assert_eq!(rebuilt.stats["parsed"], 1);
        assert_eq!(build(&root, &cache, false).unwrap().stats["reused"], 1);
        let other = temp.path().join("Other Place");
        script(&other, "Main.lua", b"return true");
        let different = build(&other, &cache, false).unwrap();
        assert_eq!(different.stats["reused"], 0);
        assert_eq!(different.stats["parsed"], 1);
        script(temp.path(), "outside.lua", b"return false");
        let mut untrusted = rebuilt.files;
        untrusted[0].path = "../outside.lua".to_owned();
        save(&file, &normalized, &untrusted).unwrap();
        let clean = build(&root, &cache, false).unwrap();
        assert_eq!(clean.stats["removed"], 1);
        assert_eq!(clean.files[0].path, "Main.lua");
        assert_eq!(clean.files.len(), 1);
        assert_eq!(fs::read_dir(cache).unwrap().count(), 1);
    }

    #[test]
    fn rejects_internal_cache_before_writing_and_skips_invalid_scripts() {
        let (_temp, root, cache) = game();
        let internal = root.join("internal").join("index");
        assert!(build(&root, &internal, false).is_err());
        assert!(!root.join("internal").exists());
        script(&root, "not-text.lua", &[0xff, 0xff]);
        File::create(root.join("large.luau"))
            .unwrap()
            .set_len(MAX_SOURCE + 1)
            .unwrap();
        script(&root, "good.lua", b"return 1");
        let index = build(&root, &cache, false).unwrap();
        assert_eq!(index.stats["skipped"], 2);
        assert_eq!(index.files.len(), 1);
        assert_eq!(index.files[0].path, "good.lua");
        assert_eq!(index.warnings.len(), 2);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn ignores_linked_directories_and_rejects_redirected_cache() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink as symlink_dir;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_dir;
        let (temp, root, cache) = game();
        let outside = temp.path().join("outside");
        script(&outside, "foreign.lua", b"return 1");
        let result = symlink_dir(&outside, root.join("link"));
        #[cfg(windows)]
        if result
            .as_ref()
            .is_err_and(|e| e.raw_os_error() == Some(1314))
        {
            return;
        }
        result.unwrap();
        let found = build(&root, &cache, false).unwrap();
        assert!(found.files.is_empty());
        assert_eq!(found.stats["skipped"], 1);
        let redirect = temp.path().join("redirect");
        symlink_dir(&root, &redirect).unwrap();
        assert!(build(&root, &redirect.join("next"), false).is_err());
        assert!(!root.join("next").exists());
        fs::create_dir(outside.join("existing")).unwrap();
        let alias = temp.path().join("alias");
        symlink_dir(&outside, &alias).unwrap();
        assert!(build(&root, &alias.join("existing/cache"), false).is_err());
        assert!(!outside.join("existing/cache").exists());
    }
}
