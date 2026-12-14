//! Derived, disposable Luau index. Only the live directory walk, or the
//! component-by-component check in [`verified_source`], supplies paths to open.
use super::luau::{self, Facts};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs::{self, File, Metadata, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;

// Increment when parsing semantics or the serialized facts change.
// 2: remote facts gained fields.
// 4: require paths distinguish named children from Parent properties.
const SCHEMA: u32 = 4;
// The schema lives in the header, so the file name stays the same across
// versions. Keeping the 0.3 name means an upgrade rewrites one file in place
// instead of leaving one more file per version behind; nothing is deleted.
const CACHE_FILE: &str = "luau-v1.cache";
const MAGIC: &str = "braindead-luau";
const REJECT: &str = "Not an indexed Luau file in this game";
const MAX_PATH: usize = 4096;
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

/// One name rule for the walk and for targeted access.
fn portable(name: &str) -> bool {
    !name.is_empty() && !name.contains(['\\', ':', '/']) && !name.chars().any(char::is_control)
}

fn is_script(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lua") || ext.eq_ignore_ascii_case("luau"))
}

/// The exact text whose digest is stored as [`Source::hash`].
fn normalize(raw: String) -> String {
    if raw.contains("\r\n") {
        raw.replace("\r\n", "\n")
    } else {
        raw
    }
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
    Ok(folder.join(CACHE_FILE))
}

fn inside(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
        || (cfg!(any(windows, target_os = "macos"))
            && path
                .ancestors()
                .any(|p| p.as_os_str().eq_ignore_ascii_case(root.as_os_str())))
}

/// Opens without following a final link where the platform allows it and
/// checks that the handle is a regular, unlinked file.
fn open_regular(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: open a link itself, never its target.
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file() && !linked(&meta), "Not a regular file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // Without O_NOFOLLOW in std, compare the opened inode with the entry.
        let entry = fs::symlink_metadata(path)?;
        ensure!(
            !entry.is_symlink() && entry.dev() == meta.dev() && entry.ino() == meta.ino(),
            "File changed while opening"
        );
    }
    Ok(file)
}

fn bounded_read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = open_regular(path)?;
    let meta = file.metadata()?;
    ensure!(meta.len() <= limit, "File exceeds size limit");
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "File grew past size limit");
    Ok(bytes)
}

// A digest covers the exact serialized bytes, independent of the order in which
// a future deserializer iterates maps. The header also binds the cache to its root.
fn header(root: &Path, body: &[u8]) -> String {
    let project = blake3::hash(root.as_os_str().as_encoded_bytes());
    format!("{MAGIC} {SCHEMA} {project} {}", blake3::hash(body))
}

/// `Ok(None)` means a well-formed cache of another schema: replaced quietly.
fn load(file: &Path, root: &Path) -> Result<Option<HashMap<String, Source>>> {
    let bytes = bounded_read(file, MAX_CACHE)?;
    let newline = bytes
        .iter()
        .position(|&b| b == b'\n')
        .context("Missing header")?;
    let body = &bytes[newline + 1..];
    let mut fields = bytes[..newline].split(|&b| b == b' ');
    ensure!(
        fields.next() == Some(MAGIC.as_bytes()),
        "Not a Braindead Luau cache"
    );
    let schema = fields
        .next()
        .and_then(|s| std::str::from_utf8(s).ok()?.parse::<u32>().ok())
        .context("Invalid index version")?;
    if schema != SCHEMA {
        return Ok(None);
    }
    ensure!(
        bytes[..newline] == *header(root, body).as_bytes(),
        "Invalid index project or checksum"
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
    Ok(Some(previous))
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
        let source = normalize(String::from_utf8(bytes).context("Not UTF-8")?);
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
            if !portable(name) {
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
            let script = meta.is_file() && is_script(name);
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
    // A damaged cache is rewritten from the live scan. An entry that is not a
    // plain file (a folder, a link) is left alone and neither read nor written.
    let mut state = match fs::symlink_metadata(&cache) {
        Ok(meta) if meta.is_file() && !linked(&meta) => "rebuilt",
        Err(e) if e.kind() == ErrorKind::NotFound => "created",
        _ => "ignored",
    };
    if state == "ignored" {
        scan.warnings
            .push("Index cache entry is not a regular file; results are not cached".into());
    } else if state == "rebuilt" && !rebuild {
        match load(&cache, &root) {
            Ok(Some(previous)) => {
                scan.previous = previous;
                dirty = false;
                state = "loaded";
            }
            Ok(None) => state = "upgraded",
            Err(err) => {
                state = "recovered";
                scan.warnings
                    .push(format!("Rebuilding unreadable Luau cache: {err}"));
            }
        }
    }
    // Both full_moon and the AST visitor recurse. A nested Luau table can
    // exhaust the Windows main stack in debug builds. Share one worker
    // across the entire walk, including destruction of each parsed tree.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("luau-index".into())
            .stack_size(16 * 1024 * 1024)
            .spawn_scoped(scope, || scan.walk(&root, &root, 0))?
            .join()
            .map_err(|_| anyhow::anyhow!("Luau indexing worker panicked"))?
    })?;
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
    if state != "ignored" && (dirty || parsed > 0 || removed > 0) {
        match save(&cache, &root, &scan.files) {
            Ok(()) => written = true,
            Err(err) => scan
                .warnings
                .push(format!("Could not persist Luau cache: {err}")),
        }
    }
    let stats = json!({"schema":SCHEMA,"files":scan.files.len(),"parsed":parsed,"reused":scan.reused,
        "removed":removed,"skipped":scan.skipped,"bytes":scan.bytes,"cache":state,
        "cache_written":written});
    Ok(Index {
        files: scan.files,
        stats,
        warnings: scan.warnings,
    })
}

/// Reads one script by its exact relative path without scanning the project.
///
/// Accepts the paths a full [`build`] indexes, apart from its global scan
/// limits: `/`-separated, no empty, `.` or `..` part, no backslash, colon or
/// control character, no excluded folder at its depth, a `.lua`/`.luau`
/// regular file of at most 4 MiB in valid UTF-8. Each part must be listed
/// under exactly that name by its parent directory, so case variants, Windows
/// 8.3 short names, trailing dots or spaces and stream names never match, and
/// no part may be a symlink or junction. Path rejections share one message
/// and never echo the absolute path.
///
/// Returns the text with CRLF as LF and any BOM kept, so its blake3 hex digest
/// equals the [`Source::hash`] a scan would store for the same content.
pub fn verified_source(root: &Path, path: &str) -> Result<String> {
    let meta = fs::symlink_metadata(root)?;
    ensure!(
        meta.is_dir() && !linked(&meta),
        "Expected a real project directory"
    );
    let root = root.canonicalize()?;
    let parts: Vec<&str> = path.split('/').collect();
    ensure!(
        path.len() <= MAX_PATH
            && parts.len() <= MAX_DEPTH + 1
            && parts.last().is_some_and(|name| is_script(name))
            && parts.iter().enumerate().all(|(depth, name)| {
                portable(name) && *name != "." && *name != ".." && !excluded(name, depth)
            }),
        REJECT
    );
    let mut current = root;
    for (depth, name) in parts.iter().enumerate() {
        let last = depth + 1 == parts.len();
        current = listed(&current, name).context(REJECT)?;
        let meta = fs::symlink_metadata(&current).context(REJECT)?;
        ensure!(
            !linked(&meta) && if last { meta.is_file() } else { meta.is_dir() },
            REJECT
        );
        ensure!(current.canonicalize().is_ok_and(|p| p == current), REJECT);
    }
    let bytes = match bounded_read(&current, MAX_SOURCE) {
        Ok(bytes) => bytes,
        Err(_) if fs::symlink_metadata(&current).is_ok_and(|m| m.len() > MAX_SOURCE) => {
            anyhow::bail!("Source exceeds the 4 MiB limit")
        }
        Err(_) => anyhow::bail!(REJECT),
    };
    // A folder swapped for a link during the read changes the canonical path.
    ensure!(
        current.canonicalize().is_ok_and(|p| p == current),
        "Source moved or linked. Retry the request."
    );
    let raw = String::from_utf8(bytes)
        .ok()
        .context("Source is not UTF-8")?;
    Ok(normalize(raw))
}

/// The entry of `dir` listed under exactly `name`.
fn listed(dir: &Path, name: &str) -> Option<PathBuf> {
    // A cheap miss first. Existence alone never proves the spelling.
    fs::symlink_metadata(dir.join(name)).ok()?;
    let wanted = OsStr::new(name);
    fs::read_dir(dir)
        .ok()?
        .take(MAX_ENTRIES)
        .filter_map(Result::ok)
        .find(|item| item.file_name() == wanted)
        .map(|item| item.path())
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
        assert_eq!(index.stats["cache"], "created");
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
        assert_eq!(same.stats["cache"], "loaded");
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
        assert_eq!(rebuilt.stats["cache"], "recovered");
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
    fn older_schema_cache_is_replaced_in_place_and_other_files_stay() {
        let (_temp, root, cache) = game();
        script(&root, "Main.lua", b"return true");
        let file = cache_path(&root.canonicalize().unwrap(), &cache).unwrap();
        // A 0.3 cache: same name, schema 1, record shape that may no longer parse.
        fs::write(
            &file,
            b"braindead-luau 1 abc def\n{\"path\":\"Main.lua\"}\n",
        )
        .unwrap();
        let unrelated = cache.join("luau-v0.cache");
        fs::write(&unrelated, b"kept").unwrap();
        let upgraded = build(&root, &cache, false).unwrap();
        assert_eq!(upgraded.stats["cache"], "upgraded");
        assert_eq!(upgraded.stats["parsed"], 1);
        assert_eq!(upgraded.stats["cache_written"], true);
        assert!(upgraded.warnings.is_empty(), "{:?}", upgraded.warnings);
        let head = fs::read_to_string(&file).unwrap();
        assert!(head.starts_with(&format!("{MAGIC} {SCHEMA} ")));
        let loaded = build(&root, &cache, false).unwrap();
        assert_eq!(loaded.stats["cache"], "loaded");
        assert_eq!(loaded.stats["reused"], 1);
        assert_eq!(fs::read(&unrelated).unwrap(), b"kept");
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 2);
    }

    #[test]
    fn a_folder_in_place_of_the_cache_is_left_alone() {
        let (_temp, root, cache) = game();
        script(&root, "Main.lua", b"return true");
        let file = cache_path(&root.canonicalize().unwrap(), &cache).unwrap();
        fs::create_dir(&file).unwrap();
        fs::write(file.join("inside"), b"kept").unwrap();
        let index = build(&root, &cache, false).unwrap();
        assert_eq!(index.files.len(), 1);
        assert_eq!(index.stats["cache"], "ignored");
        assert_eq!(index.stats["cache_written"], false);
        assert!(!index.warnings.is_empty());
        assert_eq!(fs::read(file.join("inside")).unwrap(), b"kept");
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

    #[test]
    fn verified_source_matches_the_index_for_every_indexed_file() {
        let (_temp, root, cache) = game();
        for (path, data) in [
            ("src/server/Shop.server.luau", &b"return {}\r\n"[..]),
            (
                "src/shared/Bom.luau",
                "\u{feff}--!strict\nreturn 1\n".as_bytes(),
            ),
            ("src/packages/Nested.lua", b"return 2"),
            ("misc/Other.LUAU", b"-- a\r\n-- b\r\nreturn 3"),
            ("Empty.lua", b""),
            ("Big.luau", &vec![b'-'; MAX_SOURCE as usize]),
        ] {
            script(&root, path, data);
        }
        let index = build(&root, &cache, false).unwrap();
        assert_eq!(index.files.len(), 6);
        for file in &index.files {
            let text = verified_source(&root, &file.path).unwrap();
            assert!(!text.contains("\r\n"));
            assert_eq!(blake3::hash(text.as_bytes()).to_hex().as_str(), file.hash);
        }
        assert!(
            verified_source(&root, "src/shared/Bom.luau")
                .unwrap()
                .starts_with('\u{feff}')
        );
    }

    #[test]
    fn verified_source_rejects_everything_the_index_would_not_supply() {
        let (temp, root, cache) = game();
        script(&root, "src/server/Pricing.luau", b"return 1");
        script(&temp.path().join("outside"), "x.lua", b"return 0");
        for path in [
            "Packages/Dep.luau",
            "Packages/Nested/Dep.luau",
            "src/node_modules/Dep.lua",
            "src/VENDOR/Dep.lua",
            ".git/Hook.lua",
            ".braindead/Leak.luau",
            "src/.vscode/x.lua",
            "readme.md",
            "src/Folder.lua/Inner.lua",
        ] {
            script(&root, path, b"return {}");
        }
        script(&root, "not-text.lua", &[0xff, 0xfe]);
        File::create(root.join("large.luau"))
            .unwrap()
            .set_len(MAX_SOURCE + 1)
            .unwrap();
        let indexed: Vec<_> = build(&root, &cache, false)
            .unwrap()
            .files
            .into_iter()
            .map(|f| f.path)
            .collect();
        assert_eq!(
            indexed,
            ["src/Folder.lua/Inner.lua", "src/server/Pricing.luau"]
        );
        let absolute = root.join("src/server/Pricing.luau").display().to_string();
        let slashed = absolute.replace('\\', "/");
        let deep = "a/".repeat(MAX_DEPTH + 1) + "x.lua";
        let long = format!("{}.lua", "a".repeat(MAX_PATH));
        for path in [
            "",
            "/",
            "/src/server/Pricing.luau",
            "../outside/x.lua",
            "src/../../outside/x.lua",
            "src/server/../server/Pricing.luau",
            "./src/server/Pricing.luau",
            "src/./server/Pricing.luau",
            "src//server/Pricing.luau",
            "src/server/Pricing.luau/",
            "src\\server\\Pricing.luau",
            "src/server\\Pricing.luau",
            &absolute,
            &slashed,
            "C:src/server/Pricing.luau",
            "src/server/Pricing.luau:stream",
            "src/server/Pricing.luau::$DATA",
            "src/server/Pricing.luau.",
            "src/server/Pricing.luau ",
            "src/server/Pricing.luau\0",
            "src/server/Pricing.luau\n",
            "SRC/server/Pricing.luau",
            "src/server/pricing.luau",
            "src/server/Pricing.LUAU",
            "src/server/Missing.luau",
            "src/server",
            "src/Folder.lua",
            "Packages/Dep.luau",
            "Packages/Nested/Dep.luau",
            "PACKAGES/Dep.luau",
            "src/node_modules/Dep.lua",
            "src/VENDOR/Dep.lua",
            "src/vendor/Dep.lua",
            ".git/Hook.lua",
            ".braindead/Leak.luau",
            "src/.vscode/x.lua",
            "readme.md",
            &deep,
            &long,
        ] {
            let err = verified_source(&root, path).unwrap_err().to_string();
            assert_eq!(err, REJECT, "{path:?}");
        }
        let err = verified_source(&root, "not-text.lua")
            .unwrap_err()
            .to_string();
        assert!(err.contains("UTF-8"), "{err}");
        let err = verified_source(&root, "large.luau")
            .unwrap_err()
            .to_string();
        assert!(err.contains("4 MiB"), "{err}");
        assert!(verified_source(&root.join("missing"), "x.lua").is_err());
        assert_eq!(
            verified_source(&root, "src/Folder.lua/Inner.lua").unwrap(),
            "return {}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn verified_source_refuses_short_names_and_junctions_on_windows() {
        use std::process::Command;
        let (temp, root, _cache) = game();
        script(&root, "LongDirectoryName/LongScriptName.luau", b"return 1");
        assert!(verified_source(&root, "LongDirectoryName/LongScriptName.luau").is_ok());
        // 8.3 names exist only where the volume generates them.
        if root.join("LONGDI~1").exists() {
            for path in [
                "LONGDI~1/LongScriptName.luau",
                "LongDirectoryName/LONGSC~1.LUA",
            ] {
                assert_eq!(
                    verified_source(&root, path).unwrap_err().to_string(),
                    REJECT
                );
            }
        }
        let outside = temp.path().join("outside");
        script(&outside, "deep/Secret.lua", b"return 0");
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("Joined"))
            .arg(&outside)
            .output()
            .unwrap();
        assert!(status.status.success());
        for path in ["Joined/deep/Secret.lua", "Joined/deep/../deep/Secret.lua"] {
            assert_eq!(
                verified_source(&root, path).unwrap_err().to_string(),
                REJECT
            );
        }
        let (_t2, root2, _c2) = game();
        assert!(
            Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(root2.join("src"))
                .arg(&outside)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(verified_source(&root2, "src/deep/Secret.lua").is_err());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn verified_source_refuses_linked_folders_and_files_at_any_depth() {
        #[cfg(unix)]
        use std::os::unix::fs::{symlink as symlink_dir, symlink as symlink_file};
        #[cfg(windows)]
        use std::os::windows::fs::{symlink_dir, symlink_file};
        let (temp, root, _cache) = game();
        let outside = temp.path().join("outside");
        script(&outside, "deep/Secret.lua", b"return 0");
        fs::create_dir_all(root.join("src/server")).unwrap();
        let result = symlink_dir(&outside, root.join("src/server/link"));
        #[cfg(windows)]
        if result
            .as_ref()
            .is_err_and(|e| e.raw_os_error() == Some(1314))
        {
            return;
        }
        result.unwrap();
        symlink_file(outside.join("deep/Secret.lua"), root.join("src/Alias.lua")).unwrap();
        let real = temp.path().join("real");
        script(&real, "Inner.lua", b"return 1");
        symlink_dir(&real, root.join("top")).unwrap();
        for path in [
            "src/server/link/deep/Secret.lua",
            "src/Alias.lua",
            "top/Inner.lua",
        ] {
            assert_eq!(
                verified_source(&root, path).unwrap_err().to_string(),
                REJECT
            );
        }
        let redirect = temp.path().join("redirect");
        symlink_dir(&root, &redirect).unwrap();
        assert!(verified_source(&redirect, "src/Alias.lua").is_err());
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
