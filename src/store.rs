use anyhow::{Context, Result, bail, ensure};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use tempfile::NamedTempFile;

use crate::Args;

const SCOPES: [&str; 3] = ["project", "private", "global"];
pub const KINDS: [&str; 7] = [
    "decision",
    "fix",
    "playtest",
    "handoff",
    "task",
    "rule",
    "knowledge",
];
const MAX_FILE: u64 = 128 * 1024;
const MAX_LINKS: usize = 32;
pub(crate) const PROJECT_IGNORE: &[u8] = b".lock\n.tmp*\n/reports/\n";

fn zero(count: &u32) -> bool {
    *count == 0
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    schema: u8,
    pub id: String,
    pub scope: String,
    pub kind: String,
    pub title: String,
    pub text: String,
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
    created: String,
    pub updated: String,
    #[serde(default, skip_serializing_if = "zero")]
    pub helpful: u32,
    #[serde(default, skip_serializing_if = "zero")]
    pub unhelpful: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<String>,
}

fn validate_path(path: &str) -> Result<()> {
    ensure!(
        !path.is_empty()
            && path.len() <= 512
            && !path.contains([':', '\\'])
            && path.split('/').all(|c| !matches!(c, "" | "." | "..")
                && !c.eq_ignore_ascii_case(".git")
                && !c.eq_ignore_ascii_case(".braindead"))
            && Path::new(path)
                .components()
                .all(|c| matches!(c, Component::Normal(_))),
        "Use a project-relative file path without '..'"
    );
    Ok(())
}

fn file_digest(root: &Path, path: &str) -> Result<String> {
    validate_path(path)?;
    let source = root
        .join(path)
        .canonicalize()
        .context("Linked file unavailable")?;
    ensure!(
        source.starts_with(root) && source.is_file(),
        "Linked file must be inside this project"
    );
    // A symlink can resolve to metadata even if its own name looks like a script.
    let relative = source
        .strip_prefix(root)?
        .to_str()
        .context("Expected a UTF-8 path")?;
    let relative = relative.replace('\\', "/");
    validate_path(&relative)?;
    if let Some((parent, _)) = relative.rsplit_once('/') {
        crate::onboard::check_ancestors(root, parent)?;
    }
    let mut data = Vec::new();
    const MAX: u64 = 16 * 1024 * 1024;
    let file = File::open(source)?;
    crate::library::require_single_link(&file)?;
    file.take(MAX + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= MAX, "Linked file exceeds 16 MiB");
    let hash = match std::str::from_utf8(&data) {
        Ok(s) if s.contains("\r\n") => blake3::hash(s.replace("\r\n", "\n").as_bytes()),
        _ => blake3::hash(&data),
    };
    Ok(hash.to_hex().to_string())
}

pub(crate) fn scope_of(id: &str) -> Result<&'static str> {
    let (prefix, hex) = id.split_once('-').context("Expected a memory id")?;
    ensure!(
        hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid memory id"
    );
    match prefix {
        "p" => Ok("project"),
        "l" => Ok("private"),
        "g" => Ok("global"),
        _ => bail!("Invalid memory id"),
    }
}

fn check_string(value: &str, name: &str, max: usize, multiline: bool) -> Result<()> {
    ensure!(
        !value.trim().is_empty() && value.chars().count() <= max,
        "{name} must contain 1–{max} characters"
    );
    ensure!(
        !value
            .chars()
            .any(|c| c.is_control() && !(multiline && matches!(c, '\r' | '\n' | '\t'))),
        "Invalid control character in {name}"
    );
    Ok(())
}

impl Entry {
    // Keep the original revision string for conditional updates, but compare
    // instants across older notes with different offsets or fractional digits.
    pub(crate) fn updated_at(&self) -> Option<chrono::DateTime<chrono::FixedOffset>> {
        chrono::DateTime::parse_from_rfc3339(&self.updated).ok()
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.schema == 1 && scope_of(&self.id)? == self.scope,
            "Invalid schema or scope"
        );
        ensure!(
            KINDS.contains(&self.kind.as_str()),
            "Unknown kind. Choose {}",
            KINDS.join(", ")
        );
        check_string(&self.title, "title", 140, false)?;
        check_string(&self.text, "text", 8000, true)?;
        ensure!(self.tags.len() <= 16, "Use at most 16 tags");
        for tag in &self.tags {
            check_string(tag, "tag", 64, false)?;
        }
        ensure!(
            self.links.len() <= MAX_LINKS,
            "Use at most {MAX_LINKS} links per memory"
        );
        let mut seen = HashSet::new();
        for id in &self.links {
            ensure!(
                scope_of(id)? == self.scope && id != &self.id,
                "Invalid memory link"
            );
            ensure!(seen.insert(id), "Duplicate memory link");
        }
        ensure!(
            self.path.is_some() == self.digest.is_some(),
            "Linked file and fingerprint must appear together"
        );
        if let Some(path) = &self.path {
            ensure!(
                self.scope != "global",
                "Global memories cannot link to project files"
            );
            check_string(path, "path", 512, false)?;
            validate_path(path)?;
            ensure!(
                self.digest
                    .as_ref()
                    .is_some_and(|s| blake3::Hash::from_hex(s).is_ok()),
                "Invalid linked file fingerprint"
            );
        }
        for date in [&self.created, &self.updated] {
            chrono::DateTime::parse_from_rfc3339(date)?;
        }
        Ok(())
    }

    /// Compare the exact, CRLF-normalized snapshot used by the Luau reader.
    pub(crate) fn matches_source(&self, source: &str) -> bool {
        self.digest
            .as_deref()
            .is_some_and(|expected| blake3::hash(source.as_bytes()).to_hex().as_str() == expected)
    }

    pub fn status(&self, root: &Path) -> &'static str {
        match (&self.path, &self.digest) {
            (Some(p), Some(expected)) => match file_digest(root, p) {
                Ok(hash) if hash == *expected => "unchanged",
                Ok(_) => "changed",
                Err(_) => "unavailable",
            },
            _ => "unlinked",
        }
    }

    pub fn view(&self, root: &Path, max: usize) -> Value {
        let mut v = json!(self);
        v.as_object_mut().unwrap().remove("digest");
        // Keep the view stable even when optional fields are absent on disk.
        v["helpful"] = json!(self.helpful);
        v["unhelpful"] = json!(self.unhelpful);
        v["links"] = json!(self.links);
        v["source_status"] = json!(self.status(root));
        if self.text.chars().count() > max {
            v["text"] = json!(format!(
                "{}…",
                self.text.chars().take(max).collect::<String>()
            ));
            v["truncated"] = json!(true);
        }
        v
    }

    fn edit(&mut self, root: &Path, input: &Args) -> Result<()> {
        if let Some(title) = &input.title {
            self.title = title.trim().to_owned();
        }
        if let Some(text) = &input.text {
            self.text = text.trim().to_owned();
        }
        if let Some(kind) = &input.kind {
            self.kind = kind.clone();
        }
        if let Some(tags) = &input.tags {
            self.tags = tags
                .split(',')
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            self.tags.sort();
            self.tags.dedup();
        }
        if let Some(path) = &input.path {
            self.path = (!path.is_empty()).then(|| path.replace('\\', "/"));
            ensure!(
                self.scope != "global" || self.path.is_none(),
                "Global memories cannot link to project files"
            );
            self.digest = self
                .path
                .as_ref()
                .map(|p| file_digest(root, p))
                .transpose()?;
        }
        self.updated = now();
        self.validate()
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

pub struct Store {
    pub root: PathBuf,
    shared: PathBuf,
    local: PathBuf,
    ready: bool,
}

fn check_dir(dir: &Path) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(m) => ensure!(
            m.is_dir() && !m.is_symlink() && dir.canonicalize()? == dir,
            "Unsafe storage directory {}",
            dir.display()
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) struct MissingMemory(String);

impl std::fmt::Display for MissingMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Memory {} not found in the current store", self.0)
    }
}

impl std::error::Error for MissingMemory {}

#[derive(Debug)]
pub(crate) struct RevisionConflict;

impl std::fmt::Display for RevisionConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The memory changed during this edit. Reload before saving.")
    }
}

impl std::error::Error for RevisionConflict {}

fn read_error(id: &str, err: std::io::Error) -> anyhow::Error {
    if err.kind() == std::io::ErrorKind::NotFound {
        MissingMemory(id.to_owned()).into()
    } else {
        anyhow::Error::new(err).context(format!("Cannot read memory {id}"))
    }
}

fn lock(dir: &Path, existing: Option<&str>) -> Result<File> {
    if let Some(id) = existing {
        // A missing ID must not create storage. The actual read still happens
        // under the lock, so concurrent edits and deletions are respected.
        fs::symlink_metadata(dir.join(format!("{id}.json"))).map_err(|e| read_error(id, e))?;
    } else {
        fs::create_dir_all(dir)?;
    }
    check_dir(dir)?;
    let path = dir.join(".lock");
    ensure!(
        !path.is_symlink() && (!path.try_exists()? || path.is_file()),
        "Refusing unsafe lock file"
    );
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    file.lock()?;
    Ok(file)
}

impl Store {
    pub fn open(start: &Path, init: bool) -> Result<Self> {
        Self::open_in(
            start,
            init,
            std::env::var_os("BRAINDEAD_HOME").map(PathBuf::from),
        )
    }

    pub(crate) fn open_in(start: &Path, init: bool, local_home: Option<PathBuf>) -> Result<Self> {
        let start = start
            .canonicalize()
            .with_context(|| format!("Cannot open {}", start.display()))?;
        ensure!(start.is_dir(), "--root must be a directory");
        let mut root = start
            .ancestors()
            .find(|p| {
                p.join(".braindead").exists()
                    || p.join("renium.project.jsonc").is_file()
                    || (p.join("default.project.json").is_file()
                        && crate::onboard::nested_game_marker(p, "default.project.json"))
                    || p.join(".git").exists()
            })
            .unwrap_or(&start)
            .to_path_buf();
        // An explicitly selected Rojo game can use a custom marker such as
        // Harbor.project.json. Do not initialize the enclosing repository
        // when an onboarding choice points to that game.
        if let Some(game) = start
            .ancestors()
            .take_while(|path| *path != root)
            .find(|path| crate::onboard::game_marker(path))
        {
            root = game.to_path_buf();
        }
        let shared = root.join(".braindead");
        check_dir(&shared)?;
        // A shell may start anywhere, including a home directory with a
        // dotfiles repository. Only an initialized game opens project data.
        let ready = init || shared.is_dir();
        let home = if let Some(h) = local_home {
            h
        } else {
            ProjectDirs::from("dev", "Braindead", "Braindead")
                .context("No local data directory. Set BRAINDEAD_HOME")?
                .data_local_dir()
                .to_owned()
        };
        ensure!(
            home.is_absolute() && !home.components().any(|c| c == Component::ParentDir),
            "BRAINDEAD_HOME must be absolute without '..'"
        );
        // Resolve existing ancestors before creating anything private.
        let ancestor = home
            .ancestors()
            .find(|p| p.exists())
            .context("Local data directory unavailable")?;
        let local = ancestor.canonicalize()?.join(home.strip_prefix(ancestor)?);
        ensure!(
            !ready || !local.starts_with(&root),
            "Keep BRAINDEAD_HOME outside this project"
        );
        if init {
            fs::create_dir_all(&shared)?;
            let ignore = shared.join(".gitignore");
            if !ignore.try_exists()? {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(ignore)?
                    .write_all(PROJECT_IGNORE)?;
            }
            fs::create_dir_all(shared.join("entries"))?;
        }
        let store = Self {
            root,
            shared,
            local,
            ready,
        };
        store.check_layout()?;
        Ok(store)
    }

    fn check_layout(&self) -> Result<()> {
        for &scope in self.scopes() {
            let dir = self.dir(scope)?;
            ensure!(
                !self.ready || !self.root.starts_with(&dir),
                "Keep projects outside memory storage"
            );
            check_dir(&dir)?;
        }
        Ok(())
    }

    /// Validate the prospective initialized layout without creating memory,
    /// lock files, or a store that a caller could accidentally use for writes.
    pub(crate) fn check_setup(root: &Path) -> Result<()> {
        let mut store = Self::open(root, false)?;
        ensure!(
            root.is_absolute() && root.canonicalize()? == store.root,
            "Select the exact game root for setup"
        );
        crate::onboard::check_setup_root(&store)?;
        store.ready = true;
        store.check_layout()
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    pub(crate) fn local_home(&self) -> &Path {
        &self.local
    }

    /// Local project data outside both the game and durable memory directories.
    pub fn auxiliary(&self, purpose: &str) -> Result<PathBuf> {
        ensure!(self.ready, "Run braindead init before indexing this game");
        ensure!(
            matches!(
                purpose,
                "index" | "runtime" | "regression" | "workflow" | "reports"
            ),
            "Invalid storage area"
        );
        let project = blake3::hash(self.root.as_os_str().as_encoded_bytes());
        let path = self.local.join(format!("{purpose}-{project}"));
        ensure!(
            !self.root.starts_with(&path),
            "Keep projects outside local storage"
        );
        check_dir(&path)?;
        Ok(path)
    }

    fn scopes(&self) -> &'static [&'static str] {
        if self.ready() { &SCOPES } else { &["global"] }
    }

    fn dir(&self, scope: &str) -> Result<PathBuf> {
        // Validate before touching a directory, including creating lock files.
        ensure!(
            self.ready() || !matches!(scope, "project" | "private"),
            "Run braindead init in your game directory to use {scope} memory"
        );
        Ok(match scope {
            "project" => self.shared.join("entries"),
            "private" => self.local.join(format!(
                "project-{}",
                blake3::hash(self.root.as_os_str().as_encoded_bytes()).to_hex()
            )),
            "global" => self.local.join("global"),
            _ => bail!("Choose scope project, private or global"),
        })
    }

    pub fn read(&self, id: &str) -> Result<Entry> {
        let scope = scope_of(id)?;
        let path = self.dir(scope)?.join(format!("{id}.json"));
        let meta = fs::symlink_metadata(&path).map_err(|e| read_error(id, e))?;
        ensure!(
            meta.is_file() && meta.len() <= MAX_FILE,
            "Unsafe or oversized entry {id}"
        );
        let bytes = fs::read(path).map_err(|e| read_error(id, e))?;
        let e: Entry = serde_json::from_slice(&bytes)?;
        ensure!(
            e.id == id && e.scope == scope,
            "Memory id or scope mismatch"
        );
        e.validate()?;
        Ok(e)
    }

    pub fn all(&self, scope: Option<&str>) -> Result<(Vec<Entry>, Vec<String>)> {
        let mut entries = vec![];
        let mut warnings = vec![];
        if let Some(s) = scope {
            self.dir(s)?;
        }
        for &s in self.scopes() {
            if scope.is_some_and(|selected| selected != s) {
                continue;
            }
            let dir = self.dir(s)?;
            if !dir.try_exists()? {
                continue;
            }
            for item in fs::read_dir(dir)? {
                let p = item?.path();
                if p.extension().is_none_or(|x| x != "json") {
                    continue;
                }
                let id = p.file_stem().unwrap_or_default().to_string_lossy();
                match scope_of(&id).and_then(|actual| {
                    ensure!(actual == s, "Wrong directory");
                    self.read(&id)
                }) {
                    Ok(e) => entries.push(e),
                    Err(err) => {
                        warnings.push(format!("Skipped {s}/{}.json: {err}", id.escape_debug()))
                    }
                }
            }
        }
        entries.sort_by_cached_key(|e| (std::cmp::Reverse(e.updated_at()), e.id.clone()));
        // All links stay in one scope, so a scoped scan has all possible targets.
        let present: HashSet<_> = entries.iter().map(|e| &e.id).collect();
        for e in &entries {
            for other in &e.links {
                if !present.contains(other) {
                    warnings.push(format!("Dangling link from {} to {other}", e.id));
                }
            }
        }
        Ok((entries, warnings))
    }

    pub fn write(&self, input: &Args, update: bool) -> Result<Value> {
        let scope = if update {
            let original = scope_of(input.id()?)?;
            ensure!(
                input.scope.as_deref().is_none_or(|s| s == original),
                "Updates cannot change memory scope"
            );
            original
        } else {
            // Reusable knowledge follows the developer. Evidence about a
            // particular file always stays with its game.
            let reusable = matches!(input.kind.as_deref(), Some("knowledge" | "rule" | "fix"))
                && input.path.as_deref().is_none_or(str::is_empty);
            input
                .scope
                .as_deref()
                .unwrap_or(if reusable { "global" } else { "project" })
        };
        let dir = self.dir(scope)?;
        let _lock = lock(&dir, if update { Some(input.id()?) } else { None })?;
        let mut e = if update {
            ensure!(
                input.title.is_some()
                    || input.text.is_some()
                    || input.tags.is_some()
                    || input.path.is_some()
                    || input.kind.is_some(),
                "Specify a field to update"
            );
            let current = self.read(input.id()?)?;
            ensure!(
                input
                    .expected_updated
                    .as_ref()
                    .is_none_or(|t| t == &current.updated),
                RevisionConflict
            );
            current
        } else {
            let prefix = match scope {
                "project" => "p",
                "private" => "l",
                _ => "g",
            };
            let id = format!(
                "{prefix}-{}",
                &uuid::Uuid::new_v4().simple().to_string()[..16]
            );
            Entry {
                schema: 1,
                id,
                scope: scope.into(),
                kind: String::new(),
                title: String::new(),
                text: String::new(),
                tags: vec![],
                path: None,
                digest: None,
                created: now(),
                updated: now(),
                helpful: 0,
                unhelpful: 0,
                links: Vec::new(),
            }
        };
        let voted = (e.helpful != 0 || e.unhelpful != 0).then(|| e.clone());
        e.edit(&self.root, input)?;
        // Votes describe the claim and supporting evidence. Retagging it
        // leaves both unchanged, even if the agent resends all fields.
        if voted.is_some_and(|old| {
            old.title != e.title
                || old.text != e.text
                || old.kind != e.kind
                || old.path != e.path
                || old.digest != e.digest
        }) {
            e.helpful = 0;
            e.unhelpful = 0;
        }
        if !update {
            let (existing, _) = self.all(Some(scope))?;
            if let Some(old) = existing.iter().find(|old| {
                old.title == e.title
                    && old.kind == e.kind
                    && old.text == e.text
                    && old.tags == e.tags
                    && old.path == e.path
                    && old.digest == e.digest
            }) {
                let mut v = old.view(&self.root, 500);
                v["duplicate"] = json!(true);
                return Ok(v);
            }
        }
        Self::persist(&dir, &e, update)?;
        Ok(e.view(&self.root, 500))
    }

    // The caller holds this scope's lock across read, mutation and replacement.
    fn persist(dir: &Path, e: &Entry, update: bool) -> Result<()> {
        let path = dir.join(format!("{}.json", e.id));
        let mut tmp = NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(tmp.as_file_mut(), e)?;
        writeln!(tmp)?;
        tmp.as_file().sync_all()?;
        if update {
            tmp.persist(path)?;
        } else {
            tmp.persist_noclobber(path)?;
        }
        Ok(())
    }

    pub fn feedback(&self, id: &str, vote: &str) -> Result<Value> {
        self.record_vote(id, vote, None)
    }

    pub fn feedback_if_current(&self, before: &Entry) -> Result<Value> {
        self.record_vote(&before.id, "helpful", Some(before))
    }

    fn record_vote(&self, id: &str, vote: &str, before: Option<&Entry>) -> Result<Value> {
        let dir = self.dir(scope_of(id)?)?;
        let _lock = lock(&dir, Some(id))?;
        let mut e = self.read(id)?;
        if let Some(old) = before {
            ensure!(
                old.updated == e.updated
                    && old.title == e.title
                    && old.text == e.text
                    && old.kind == e.kind
                    && old.path == e.path
                    && old.digest == e.digest
                    && matches!(e.status(&self.root), "unlinked" | "unchanged"),
                "Memory or linked source changed during the test. Verify again before rating."
            );
        }
        match vote {
            "helpful" => e.helpful = e.helpful.saturating_add(1),
            "unhelpful" => e.unhelpful = e.unhelpful.saturating_add(1),
            "reset" => (e.helpful, e.unhelpful) = (0, 0),
            _ => bail!("Choose helpful, unhelpful or reset"),
        }
        Self::persist(&dir, &e, true)?;
        Ok(e.view(&self.root, 500))
    }

    pub fn link(&self, id: &str, other: &str, remove: bool) -> Result<Value> {
        let scope = scope_of(id)?;
        ensure!(id != other, "A memory cannot link to itself");
        ensure!(
            scope_of(other)? == scope,
            "Links must stay within one scope"
        );
        let dir = self.dir(scope)?;
        let _lock = lock(&dir, Some(id))?;
        let mut e = self.read(id)?;
        let before = e.links.len();
        if remove {
            // Deleting a target must not prevent cleaning up its incoming links.
            e.links.retain(|target| target != other);
        } else {
            self.read(other)?;
            if !e.links.iter().any(|target| target == other) {
                ensure!(
                    before < MAX_LINKS,
                    "Use at most {MAX_LINKS} links per memory"
                );
                e.links.push(other.to_owned());
            }
        }
        if before != e.links.len() {
            Self::persist(&dir, &e, true)?;
        }
        Ok(e.view(&self.root, 500))
    }

    pub fn delete(&self, id: &str) -> Result<Value> {
        let dir = self.dir(scope_of(id)?)?;
        let _lock = lock(&dir, Some(id))?;
        self.read(id)?;
        fs::remove_file(dir.join(format!("{id}.json")))?;
        Ok(json!({"deleted":id}))
    }
}
