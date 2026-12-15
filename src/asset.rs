//! Local original asset storage.
//!
//! Originals are stored byte for byte under their SHA-256 (deduplicated) with
//! versions, variants, dependencies and per-record access. PNG, JPEG and WebP
//! are validated and indexed through `crate::visual`; every other format is
//! kept as an opaque original and never parsed beyond magic bytes or executed.
//! Responses never contain file bytes or internal storage paths.

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

use crate::library::{self, Access, Library};
use crate::store::Store;

const MIB: u64 = 1024 * 1024;
/// Largest original accepted for import.
const MAX_FILE: u64 = 512 * MIB;
/// Largest image decoded for validation, previews and similarity.
const MAX_IMAGE: u64 = 16 * MIB;
/// Total size of all stored originals.
const MAX_TOTAL: u64 = 8 * 1024 * MIB;
/// Largest metadata file of one asset (all versions included).
const MAX_META: u64 = MIB;
const MAX_RECORDS: usize = 20_000;
const MAX_VERSIONS: usize = 200;
const MAX_DEPENDENCIES: usize = 64;
const MAX_TAGS: usize = 32;
const MAX_KNOWN: usize = 1_000;
const MAX_TERMS: usize = 16;
const MAX_VARIANTS: usize = 20;
const DEFAULT_LIMIT: usize = 10;
const MAX_LIMIT: usize = 50;
const DEFAULT_BUDGET: usize = 1_500;
const MIN_BUDGET: usize = 50;
const MAX_BUDGET: usize = 20_000;
/// Minimum `visual::similarity` for a hit; weaker matches are not reported.
const MIN_SIMILARITY: f64 = 0.75;
const CHUNK: usize = 64 * 1024;
const HEAD: usize = 4096;
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
const IMAGE_FORMATS: [&str; 3] = ["png", "jpeg", "webp"];
const ACTIONS: &str = "import, search, get, restore, preview, similar, grant, history or activate";
const KINDS: [&str; 22] = [
    "image",
    "icon",
    "pet",
    "texture",
    "pbr",
    "material",
    "model",
    "mesh",
    "place",
    "animation",
    "audio",
    "video",
    "vfx",
    "prefab",
    "script",
    "kit",
    "map",
    "ui",
    "font",
    "archive",
    "document",
    "other",
];

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    action: String,
    id: Option<String>,
    query: Option<String>,
    path: Option<String>,
    scope: Option<String>,
    style: Option<String>,
    component: Option<String>,
    area: Option<String>,
    known: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
    budget: Option<usize>,
    data: Option<Value>,
}

impl Input {
    fn present(&self) -> Vec<&'static str> {
        let fields = [
            ("id", self.id.is_some()),
            ("query", self.query.is_some()),
            ("path", self.path.is_some()),
            ("scope", self.scope.is_some()),
            ("style", self.style.is_some()),
            ("component", self.component.is_some()),
            ("area", self.area.is_some()),
            ("known", self.known.is_some()),
            ("offset", self.offset.is_some()),
            ("limit", self.limit.is_some()),
            ("budget", self.budget.is_some()),
            ("data", self.data.is_some()),
        ];
        fields.iter().filter(|f| f.1).map(|f| f.0).collect()
    }

    /// Fields that do not belong to the action are rejected instead of ignored.
    fn allow(&self, allowed: &[&str]) -> Result<()> {
        for field in self.present() {
            ensure!(
                allowed.contains(&field),
                "asset {} does not take {field}",
                self.action
            );
        }
        Ok(())
    }

    fn id(&self) -> Result<&str> {
        let id = self
            .id
            .as_deref()
            .with_context(|| format!("asset {} needs id", self.action))?;
        check_id(id)?;
        Ok(id)
    }

    fn path(&self) -> Result<&str> {
        self.path
            .as_deref()
            .with_context(|| format!("asset {} needs path", self.action))
    }

    /// Optional `data:{version}` for get, restore and preview.
    fn version(&self) -> Result<Option<u32>> {
        match &self.data {
            None => Ok(None),
            Some(v) => {
                ensure!(v.is_object(), "data must be an object");
                let d: VersionData = serde_json::from_value(v.clone())
                    .context("data takes only {\"version\":NUMBER}")?;
                Ok(Some(d.version))
            }
        }
    }

    fn known(&self) -> Result<HashSet<String>> {
        let mut set = HashSet::new();
        for part in self.known.as_deref().unwrap_or("").split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            ensure!(
                part.len() <= 128 && set.len() < MAX_KNOWN,
                "known takes up to {MAX_KNOWN} comma separated IDs"
            );
            set.insert(part.to_owned());
        }
        Ok(set)
    }

    fn limit(&self) -> Result<usize> {
        let limit = self.limit.unwrap_or(DEFAULT_LIMIT);
        ensure!(
            (1..=MAX_LIMIT).contains(&limit),
            "limit must be 1–{MAX_LIMIT}"
        );
        Ok(limit)
    }

    fn budget(&self) -> Result<usize> {
        let budget = self.budget.unwrap_or(DEFAULT_BUDGET);
        ensure!(
            (MIN_BUDGET..=MAX_BUDGET).contains(&budget),
            "budget must be {MIN_BUDGET}–{MAX_BUDGET} tokens"
        );
        Ok(budget)
    }

    fn filters(&self) -> Result<Filters> {
        if let Some(scope) = &self.scope {
            ensure!(
                matches!(scope.as_str(), "project" | "private" | "global"),
                "Choose scope project, private or global"
            );
        }
        Ok(Filters {
            scope: self.scope.clone(),
            style: self.style.clone(),
            area: self.area.as_deref().map(str::to_lowercase),
            component: self.component.as_deref().map(str::to_lowercase),
        })
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportData {
    name: Option<String>,
    kind: Option<String>,
    tags: Option<Vec<String>>,
    source: Option<String>,
    asset_id: Option<String>,
    dependencies: Option<Vec<String>>,
    variant_of: Option<String>,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VersionData {
    version: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    id: String,
    access: Access,
    name: String,
    kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    variant_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    area: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    component: Option<String>,
    active: u32,
    /// Set only on path-owned onboarding records. False means an explicit
    /// activation pinned the user's selection across later source updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    follow_source: Option<bool>,
    versions: Vec<Version>,
    created: String,
    updated: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Version {
    version: u32,
    sha256: String,
    size: u64,
    format: String,
    file_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    dependencies: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    visual: Option<Value>,
    added: String,
}

impl Record {
    fn validate(&self) -> Result<()> {
        check_id(&self.id)?;
        ensure!(
            !self.versions.is_empty() && self.versions.len() <= MAX_VERSIONS,
            "Asset {} has an invalid version list",
            self.id
        );
        let mut last = 0;
        for v in &self.versions {
            ensure!(v.version > last, "Asset {} has unordered versions", self.id);
            last = v.version;
            check_sha(&v.sha256)?;
            check_format(&v.format)?;
            ensure!(
                v.size > 0 && v.size <= MAX_FILE,
                "Asset {} has an invalid size",
                self.id
            );
            ensure!(v.dependencies.len() <= MAX_DEPENDENCIES);
            for d in &v.dependencies {
                check_id(d)?;
            }
        }
        ensure!(
            self.versions.iter().any(|v| v.version == self.active),
            "Asset {} activates a missing version",
            self.id
        );
        ensure!(KINDS.contains(&self.kind.as_str()), "Invalid asset kind");
        if let Some(v) = &self.variant_of {
            check_id(v)?;
        }
        Ok(())
    }

    fn version(&self, n: Option<u32>) -> Result<&Version> {
        let n = n.unwrap_or(self.active);
        self.versions
            .iter()
            .find(|v| v.version == n)
            .with_context(|| format!("Asset {} has no version {n}", self.id))
    }

    /// The active version; `validate` guarantees it exists.
    fn current(&self) -> &Version {
        self.versions
            .iter()
            .find(|v| v.version == self.active)
            .unwrap_or(&self.versions[self.versions.len() - 1])
    }
}

struct Filters {
    scope: Option<String>,
    style: Option<String>,
    area: Option<String>,
    component: Option<String>,
}

impl Filters {
    // Drop inaccessible relationships before applying *any* filters or
    // scoring, so a guessed ID cannot act as a cross-game membership test.
    fn accept(&self, store: &Store, lib: &Library, rec: &mut Record) -> bool {
        if !rec.access.visible(store) {
            return false;
        }
        if rec
            .style
            .as_ref()
            .is_some_and(|id| !crate::style::visible(store, lib, id).unwrap_or(false))
        {
            rec.style = None;
        }
        self.scope
            .as_deref()
            .is_none_or(|s| rec.access.scope() == s)
            && self
                .style
                .as_deref()
                .is_none_or(|s| rec.style.as_deref() == Some(s))
            && self
                .area
                .as_deref()
                .is_none_or(|a| rec.area.as_deref() == Some(a))
            && self
                .component
                .as_deref()
                .is_none_or(|c| rec.component.as_deref() == Some(c))
    }
}

struct Dirs {
    assets: PathBuf,
    blobs: PathBuf,
}

pub(crate) fn dispatch(store: &Store, args: Value) -> Result<Value> {
    ensure!(args.is_object(), "asset expects an object");
    let input: Input = serde_json::from_value(args).context("Invalid asset request")?;
    ensure!(
        matches!(
            input.action.as_str(),
            "import"
                | "search"
                | "get"
                | "restore"
                | "preview"
                | "similar"
                | "grant"
                | "history"
                | "activate"
        ),
        "Choose asset action {ACTIONS}"
    );
    let lib = Library::open(store)?;
    let dirs = Dirs {
        assets: lib.dir("assets")?,
        blobs: lib.dir("blobs")?,
    };
    match input.action.as_str() {
        "import" => import(store, &lib, &dirs, &input),
        "search" => search(store, &lib, &dirs, &input),
        "get" => get(store, &lib, &dirs, &input),
        "restore" => restore(store, &dirs, &input),
        "preview" => preview(store, &dirs, &input),
        "similar" => similar(store, &lib, &dirs, &input),
        "grant" => grant(store, &dirs, &input),
        "history" => history(store, &dirs, &input),
        "activate" => activate(store, &dirs, &input),
        _ => bail!("Choose asset action {ACTIONS}"),
    }
}

/// Whether `id` names an asset the current user may see (for style links).
pub(crate) fn visible(store: &Store, lib: &Library, id: &str) -> Result<bool> {
    if check_id(id).is_err() {
        return Ok(false);
    }
    let assets = lib.dir("assets")?;
    Ok(matches!(load(&assets, id), Ok(Some(r)) if r.access.visible(store)))
}

/// Read-only check for an import ledger. Preview must not create library
/// directories or a lock when a local library has been removed.
pub(crate) fn attachment_intact(
    store: &Store,
    scope: &str,
    id: &str,
    number: u32,
    bytes: &[u8],
) -> bool {
    let library = store.local_home().join("library");
    let assets = library.join("assets");
    let blobs = library.join("blobs");
    for path in [&library, &assets, &blobs] {
        if !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
            || !path.canonicalize().is_ok_and(|resolved| resolved == *path)
        {
            return false;
        }
    }
    let Ok(Some(record)) = load(&assets, id) else {
        return false;
    };
    record.access.owned(store)
        && record.access.scope() == scope
        && record.version(Some(number)).is_ok_and(|version| {
            version.size == bytes.len() as u64
                && version.sha256 == digest_hex(Sha256::new_with_prefix(bytes))
                && verify_original(&blobs, version).is_ok()
        })
}

/// A batch can include many never-before-seen paths. Build the recovery
/// lookup at most once per scan. Every match is still checked against the
/// current owner and source under the library lock.
#[derive(Default)]
pub(crate) struct OnboardSources {
    by_source: Option<BTreeMap<String, String>>,
}

impl OnboardSources {
    fn lookup(&mut self, store: &Store, assets: &Path, source: &str) -> Result<Option<Record>> {
        if self.by_source.is_none() {
            let mut ids = record_ids(assets)?;
            ids.sort();
            let mut by_source = BTreeMap::new();
            for id in ids.into_iter().take(MAX_RECORDS) {
                if let Ok(Some(record)) = load(assets, &id)
                    && record.access.owned(store)
                    && let Some(key) = record.source
                    && key.starts_with("onboard:")
                {
                    by_source.entry(key).or_insert(id);
                }
            }
            self.by_source = Some(by_source);
        }
        let Some(id) = self.by_source.as_ref().and_then(|m| m.get(source)) else {
            return Ok(None);
        };
        let record = load(assets, id)?.context("Missing onboarding source")?;
        ensure!(
            record.access.owned(store) && record.source.as_deref() == Some(source),
            "Onboarding source changed during import"
        );
        Ok(Some(record))
    }
}

/// Stores an attachment original (e.g. from an Obsidian vault) and returns
/// its asset ID and matching version, which can differ from the active one.
/// Opens the library itself, so callers must not hold one.
pub(crate) fn import_attachment(
    store: &Store,
    scope: &str,
    name: &str,
    bytes: &[u8],
    origin: &str,
) -> Result<(String, u32)> {
    ensure!(
        bytes.len() as u64 <= MAX_FILE,
        "Originals are limited to {} MiB",
        MAX_FILE / MIB
    );
    let file_name = clean(name, "file name", 255, false)?;
    ensure!(
        !file_name.contains(['/', '\\']),
        "Attachment names must not contain paths"
    );
    let stem = Path::new(&file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| clean(s, "name", 120, false))
        .transpose()?;
    let meta = Meta {
        name: stem,
        source: Some(clean(origin, "source", 500, false)?),
        ..Meta::default()
    };
    let lib = Library::open(store)?;
    let dirs = Dirs {
        assets: lib.dir("assets")?,
        blobs: lib.dir("blobs")?,
    };
    let staged = stage(&dirs.blobs, bytes)?;
    let out = store_original(store, &dirs, None, Some(scope), file_name, staged, meta)?;
    let id = out["id"]
        .as_str()
        .context("Attachment import returned no id")?;
    let version = out["version"]
        .as_u64()
        .context("Missing attachment version")?;
    Ok((id.to_owned(), u32::try_from(version)?))
}

/// One onboarding candidate: inert, already bounded bytes of a project file.
/// `source` is the deterministic origin that identifies the record later.
pub(crate) struct Onboard<'a> {
    pub(crate) source: &'a str,
    pub(crate) file_name: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) name: &'a str,
    pub(crate) tags: &'a [String],
    pub(crate) description: Option<&'a str>,
    pub(crate) bytes: &'a [u8],
    pub(crate) previous: Option<&'a str>,
}

/// A stored onboarding original: always owned by this game and private.
pub(crate) struct Onboarded {
    pub(crate) id: String,
    pub(crate) version: u32,
    /// Style the record carries from an explicit user decision, if visible.
    pub(crate) style: Option<String>,
    pub(crate) image: bool,
}

/// Stored format and base kind from magic bytes and extension, or `None`
/// when the content contradicts its extension. Never parses beyond the head.
pub(crate) fn detect(file_name: &str, bytes: &[u8]) -> Option<(String, &'static str)> {
    let format = sniff(&bytes[..bytes.len().min(HEAD)], &ext_of(file_name)).ok()?;
    let kind = kind_for(&format);
    Some((format, kind))
}

/// Imports or re-versions an onboarding original under the caller's library
/// lock. Reuses the record with the same `source` that this game owns
/// privately (the previous ID first). A matching record that is no longer
/// private, or content that fails validation, declines with `Ok(None)`.
/// User-managed metadata of an existing record is never replaced.
pub(crate) fn onboard_original(
    store: &Store,
    lib: &Library,
    req: &Onboard<'_>,
    sources: &mut OnboardSources,
) -> Result<Option<Onboarded>> {
    let source = clean(req.source, "source", 500, false)?;
    let file_name = clean(req.file_name, "file name", 255, false)?;
    ensure!(!file_name.contains(['/', '\\']), "Invalid file name");
    ensure!(
        !req.bytes.is_empty() && req.bytes.len() as u64 <= MAX_FILE,
        "Unsupported original size"
    );
    let kind = check_kind(req.kind)?;
    let Some((format, _)) = detect(&file_name, req.bytes) else {
        return Ok(None);
    };
    let image = IMAGE_FORMATS.contains(&format.as_str());
    if image && (req.bytes.len() as u64 > MAX_IMAGE || crate::visual::analyze(req.bytes).is_err()) {
        return Ok(None);
    }
    let dirs = Dirs {
        assets: lib.dir("assets")?,
        blobs: lib.dir("blobs")?,
    };
    let same_origin =
        |r: &Record| r.access.owned(store) && r.source.as_deref() == Some(source.as_str());
    let mut existing = req
        .previous
        .filter(|id| check_id(id).is_ok())
        .and_then(|id| load(&dirs.assets, id).ok().flatten())
        .filter(same_origin);
    if existing.is_none() {
        existing = sources.lookup(store, &dirs.assets, &source)?;
    }
    if existing
        .as_ref()
        .is_some_and(|r| r.access.scope() != "private" || r.follow_source.is_none())
    {
        // A public source label alone cannot grant an automatic right to
        // change a manually created or subsequently shared record.
        return Ok(None);
    }
    let meta = if existing.is_some() {
        Meta {
            onboarding: true,
            ..Meta::default()
        }
    } else {
        Meta {
            name: Some(clean(req.name, "name", 120, false)?),
            kind: Some(kind),
            tags: Some(clean_tags(req.tags)?),
            description: req
                .description
                .map(|d| clean(d, "description", 4000, true))
                .transpose()?,
            source: Some(source),
            onboarding: true,
            ..Meta::default()
        }
    };
    let staged = stage(&dirs.blobs, req.bytes)?;
    let out = store_original(
        store,
        &dirs,
        existing,
        Some("private"),
        file_name,
        staged,
        meta,
    )?;
    let id = out["id"]
        .as_str()
        .context("Onboarding import returned no id")?
        .to_owned();
    let version = u32::try_from(out["version"].as_u64().context("Missing version")?)?;
    let rec = visible_record(store, &dirs.assets, &id)?;
    ensure!(
        rec.access.owned(store) && rec.access.scope() == "private",
        "Onboarding produced a foreign record"
    );
    let style = rec
        .style
        .filter(|s| crate::style::visible(store, lib, s).unwrap_or(false));
    if let Some(paths) = &mut sources.by_source {
        paths.insert(req.source.to_owned(), id.clone());
    }
    Ok(Some(Onboarded {
        id,
        version,
        style,
        image,
    }))
}

/// Read a managed record's explicit style without importing the file again.
pub(crate) fn onboard_style(
    store: &Store,
    lib: &Library,
    id: &str,
    source: &str,
) -> Result<Option<String>> {
    let rec = visible_record(store, &lib.dir("assets")?, id)?;
    ensure!(
        rec.access.owned(store)
            && rec.access.scope() == "private"
            && rec.follow_source.is_some()
            && rec.source.as_deref() == Some(source),
        "Expected an owned onboarding record"
    );
    Ok(rec.style)
}

/// Palette (`#rrggbb`, share) of the active version of a visible image
/// asset; empty for other assets. Used for derived style suggestions.
pub(crate) fn palette(store: &Store, lib: &Library, id: &str) -> Result<Vec<(String, f64)>> {
    if check_id(id).is_err() {
        return Ok(Vec::new());
    }
    let assets = lib.dir("assets")?;
    let Some(rec) = load(&assets, id)
        .ok()
        .flatten()
        .filter(|r| r.access.visible(store))
    else {
        return Ok(Vec::new());
    };
    let Some(colors) = rec
        .current()
        .visual
        .as_ref()
        .and_then(|v| v["palette"].as_array())
    else {
        return Ok(Vec::new());
    };
    Ok(colors
        .iter()
        .filter_map(|c| {
            let hex = c["hex"].as_str()?;
            let share = c["share"].as_f64()?;
            let valid = hex.len() == 7
                && hex.starts_with('#')
                && hex[1..]
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            (valid && share.is_finite() && (0.0..=1.0).contains(&share))
                .then(|| (hex.to_owned(), share))
        })
        .take(16)
        .collect())
}

// ---------------------------------------------------------------- actions

fn import(store: &Store, lib: &Library, d: &Dirs, input: &Input) -> Result<Value> {
    input.allow(&["id", "path", "scope", "style", "area", "component", "data"])?;
    let path = input.path()?;
    let data: ImportData = match &input.data {
        None => ImportData::default(),
        Some(v) => {
            ensure!(v.is_object(), "data must be an object");
            serde_json::from_value(v.clone()).context(
                "Invalid import data; use name, kind, tags, source, asset_id, dependencies, variant_of, description",
            )?
        }
    };
    let existing = match &input.id {
        None => None,
        Some(_) => {
            ensure!(
                input.scope.is_none(),
                "A new version keeps the asset's scope; omit scope"
            );
            let id = input.id()?;
            let rec = visible_record(store, &d.assets, id)?;
            ensure!(
                rec.access.owned(store),
                "Only the owner can add versions to {id}"
            );
            Some(rec)
        }
    };
    let self_id = existing.as_ref().map(|r| r.id.as_str());

    // Validate all metadata before touching the store.
    let name = data
        .name
        .as_deref()
        .map(|n| clean(n, "name", 120, false))
        .transpose()?;
    let kind = data.kind.as_deref().map(check_kind).transpose()?;
    let tags = data.tags.as_deref().map(clean_tags).transpose()?;
    let description = data
        .description
        .as_deref()
        .map(|t| clean(t, "description", 4000, true))
        .transpose()?;
    let source = data
        .source
        .as_deref()
        .map(|t| clean(t, "source", 500, false))
        .transpose()?;
    let asset_id = data.asset_id.as_deref().map(roblox_id).transpose()?;
    let dependencies = data
        .dependencies
        .as_deref()
        .map(|ids| check_dependencies(store, d, ids, self_id))
        .transpose()?;
    let variant_of = data
        .variant_of
        .as_deref()
        .map(|v| check_variant(store, &d.assets, v, self_id))
        .transpose()?;
    let area = input.area.as_deref().map(|a| key(a, "area")).transpose()?;
    let component = input
        .component
        .as_deref()
        .map(|c| key(c, "component"))
        .transpose()?;
    let style = resolve_style(store, lib, input, area.as_deref(), component.as_deref())?;

    // Stage the original next to the blobs, then validate its content.
    let source_path = library::input_path(store, path)?;
    let len = fs::symlink_metadata(&source_path)
        .map_err(|e| io_err("Cannot read the file", e))?
        .len();
    ensure!(
        len <= MAX_FILE,
        "Originals are limited to {} MiB",
        MAX_FILE / MIB
    );
    let file_name = source_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| clean(n, "file name", 255, false))
        .transpose()?
        .unwrap_or_else(|| "original".to_owned());
    let file = File::open(&source_path).map_err(|e| io_err("Cannot read the file", e))?;
    library::require_single_link(&file)?;
    let staged = stage(&d.blobs, file)?;
    let meta = Meta {
        name,
        kind,
        tags,
        description,
        source,
        asset_id,
        dependencies,
        variant_of,
        area,
        component,
        style,
        onboarding: false,
    };
    store_original(
        store,
        d,
        existing,
        input.scope.as_deref(),
        file_name,
        staged,
        meta,
    )
}

/// Validated metadata of one import; `None` keeps the current value.
#[derive(Default)]
struct Meta {
    onboarding: bool,
    name: Option<String>,
    kind: Option<String>,
    tags: Option<Vec<String>>,
    description: Option<String>,
    source: Option<String>,
    asset_id: Option<String>,
    dependencies: Option<Vec<String>>,
    variant_of: Option<String>,
    area: Option<String>,
    component: Option<String>,
    style: Option<String>,
}

/// Validates a staged original, then creates a record or adds a version.
fn store_original(
    store: &Store,
    d: &Dirs,
    existing: Option<Record>,
    scope: Option<&str>,
    file_name: String,
    staged: Staged,
    meta: Meta,
) -> Result<Value> {
    let Meta {
        onboarding,
        name,
        kind,
        tags,
        description,
        source,
        asset_id,
        dependencies,
        variant_of,
        area,
        component,
        style,
    } = meta;
    let format = sniff(&staged.head, &ext_of(&file_name))?;
    let image = IMAGE_FORMATS.contains(&format.as_str());
    ensure!(
        !image || staged.size <= MAX_IMAGE,
        "Images are limited to {} MiB",
        MAX_IMAGE / MIB
    );
    let visual = match staged.bytes.as_deref() {
        Some(bytes) if image => {
            let analysis = crate::visual::analyze(bytes).context("The image failed validation")?;
            ensure!(analysis.is_object(), "Image analysis returned no object");
            Some(analysis)
        }
        _ => None,
    };
    let now = now();
    let (sha256, size) = (staged.sha256.clone(), staged.size);
    let new_version = |version: u32, dependencies: Vec<String>, visual: Option<Value>| Version {
        version,
        sha256: sha256.clone(),
        size,
        format: format.clone(),
        file_name: file_name.clone(),
        dependencies,
        visual,
        added: now.clone(),
    };

    let (mut rec, deduplicated) = match existing {
        Some(mut rec) => {
            match rec.versions.iter().position(|v| v.sha256 == sha256) {
                Some(i) => {
                    // Same bytes as an existing version: update metadata only.
                    if let Some(deps) = dependencies {
                        rec.versions[i].dependencies = deps;
                    }
                    if onboarding
                        && rec.follow_source == Some(true)
                        && rec.active != rec.versions[i].version
                    {
                        check_dependencies(store, d, &rec.versions[i].dependencies, Some(&rec.id))?;
                        rec.active = rec.versions[i].version;
                    }
                    (rec, true)
                }
                None => {
                    ensure!(
                        rec.versions.len() < MAX_VERSIONS,
                        "Asset {} already has {MAX_VERSIONS} versions",
                        rec.id
                    );
                    let next = rec
                        .versions
                        .last()
                        .context("Missing version")?
                        .version
                        .checked_add(1)
                        .context("Version number exhausted")?;
                    // A new version inherits dependencies unless data replaces them.
                    let deps = match dependencies {
                        Some(deps) => deps,
                        None => check_dependencies(
                            store,
                            d,
                            &rec.current().dependencies,
                            Some(&rec.id),
                        )?,
                    };
                    rec.versions.push(new_version(next, deps, visual));
                    if !onboarding || rec.follow_source != Some(false) {
                        rec.active = next;
                    }
                    if !onboarding && rec.follow_source.is_some() {
                        rec.follow_source = Some(false);
                    }
                    (rec, false)
                }
            }
        }
        None => {
            let access = Access::new(store, scope)?;
            // Deduplicate blobs for every import. Keep independently versioned
            // records for different managed paths, even for identical bytes.
            if !onboarding
                && let Some(same) = all_records(&d.assets)?.into_iter().find(|r| {
                    r.follow_source.is_none()
                        && r.access.scope() == access.scope()
                        && r.access.visible(store)
                        && r.access.owned(store)
                        && r.versions.iter().any(|v| v.sha256 == sha256)
                })
            {
                let version = same
                    .versions
                    .iter()
                    .rev()
                    .find(|v| v.sha256 == sha256)
                    .map_or(same.active, |v| v.version);
                // A matching metadata record alone cannot prove storage.
                let _ = commit(&d.blobs, staged)?;
                return Ok(json!({
                    "id": same.id,
                    "version": version,
                    "active": same.active,
                    "name": same.name,
                    "kind": same.kind,
                    "scope": same.access.scope(),
                    "deduplicated": true,
                    "note": "Identical original already stored; import with this id to change its metadata",
                }));
            }
            ensure!(
                count_records(&d.assets)? < MAX_RECORDS,
                "The asset library is full ({MAX_RECORDS} assets)"
            );
            let stem = Path::new(&file_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("asset")
                .to_owned();
            let id = unique_id(&d.assets)?;
            let rec = Record {
                id,
                access,
                name: stem,
                kind: kind_for(&format).to_owned(),
                tags: Vec::new(),
                description: None,
                source: None,
                asset_id: None,
                variant_of: None,
                style: None,
                area: None,
                component: None,
                active: 1,
                follow_source: onboarding.then_some(true),
                versions: vec![new_version(1, dependencies.unwrap_or_default(), visual)],
                created: now.clone(),
                updated: now.clone(),
            };
            (rec, false)
        }
    };

    if let Some(n) = name {
        rec.name = n;
    }
    if let Some(k) = kind {
        rec.kind = k;
    }
    if let Some(t) = tags {
        rec.tags = t;
    }
    if description.is_some() {
        rec.description = description;
    }
    if source.is_some() {
        if !onboarding && rec.source != source {
            rec.follow_source = None;
        }
        rec.source = source;
    }
    if asset_id.is_some() {
        rec.asset_id = asset_id;
    }
    if variant_of.is_some() {
        rec.variant_of = variant_of;
    }
    if area.is_some() {
        rec.area = area;
    }
    if component.is_some() {
        rec.component = component;
    }
    if style.is_some() {
        rec.style = style;
    }
    rec.updated = now;
    let (meta, target) = prepare_metadata(&d.assets, &rec)?;
    let inserted = commit(&d.blobs, staged)?;
    if let Err(err) = meta.persist(target) {
        // The library lock spans publish and rollback. Never remove an
        // original that already existed when this import began.
        if let Some(path) = inserted {
            fs::remove_file(path).context("Failed to roll back new original")?;
        }
        return Err(io_err("Cannot save asset metadata", err.error));
    }

    let v = rec
        .versions
        .iter()
        .rev()
        .find(|x| x.sha256 == sha256)
        .unwrap_or_else(|| rec.current());
    let mut out = json!({
        "id": rec.id,
        "version": v.version,
        "active": rec.active,
        "name": rec.name,
        "kind": rec.kind,
        "format": v.format,
        "size": v.size,
        "sha256": v.sha256,
        "scope": rec.access.scope(),
        "deduplicated": deduplicated,
    });
    if let Some(s) = &rec.style {
        out["style"] = json!(s);
    }
    if let Some(vis) = v.visual.as_ref().and_then(compact_visual) {
        out["visual"] = vis;
    }
    Ok(out)
}

fn search(store: &Store, lib: &Library, d: &Dirs, input: &Input) -> Result<Value> {
    input.allow(&[
        "query",
        "scope",
        "style",
        "area",
        "component",
        "known",
        "offset",
        "limit",
        "budget",
    ])?;
    let filters = input.filters()?;
    let known = input.known()?;
    let query = input.query.as_deref().unwrap_or("").trim();
    ensure!(
        query.chars().count() <= 500,
        "query is limited to 500 characters"
    );
    let terms: Vec<String> = {
        let mut seen = HashSet::new();
        terms(query)
            .into_iter()
            .filter(|t| seen.insert(t.clone()))
            .take(MAX_TERMS)
            .collect()
    };
    let mut skipped = 0usize;
    let mut hits: Vec<(f64, Record)> = Vec::new();
    for mut rec in all_records(&d.assets)? {
        if !filters.accept(store, lib, &mut rec) {
            continue;
        }
        let score = if query == rec.id {
            Some(100.0)
        } else if terms.is_empty() {
            Some(0.0)
        } else {
            score(&rec, &terms)
        };
        let Some(score) = score else { continue };
        if known.contains(&rec.id) {
            skipped += 1;
            continue;
        }
        hits.push((score, rec));
    }
    hits.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(Ordering::Equal)
            .then_with(|| b.1.updated.cmp(&a.1.updated))
            .then_with(|| a.1.id.cmp(&b.1.id))
    });
    let items = hits
        .into_iter()
        .map(|(score, rec)| {
            let mut item = summary(&rec);
            if !terms.is_empty() {
                item["score"] = json!((score * 10.0).round() / 10.0);
            }
            item
        })
        .collect();
    let mut extra = Map::new();
    if skipped > 0 {
        extra.insert("known_skipped".into(), json!(skipped));
    }
    page(items, input, extra)
}

fn get(store: &Store, lib: &Library, d: &Dirs, input: &Input) -> Result<Value> {
    input.allow(&["id", "known", "budget", "data", "query", "limit", "offset"])?;
    let id = input.id()?;
    let rec = visible_record(store, &d.assets, id)?;
    let ver = rec.version(input.version()?)?;
    let budget = input.budget()?;
    let variants = || -> Result<Vec<Value>> {
        Ok(all_records(&d.assets)?
            .into_iter()
            .filter(|r| r.variant_of.as_deref() == Some(id) && r.access.visible(store))
            .map(|r| json!({"id": r.id, "name": r.name}))
            .collect())
    };
    if let Some(query) = input.query.as_deref() {
        let mut extra = Map::new();
        extra.insert("id".into(), json!(id));
        let items = match query {
            "variants" => variants()?,
            "dependencies" => {
                let (deps, missing) = dependency_view(store, d, &ver.dependencies);
                if missing > 0 {
                    extra.insert("missing_dependencies".into(), json!(missing));
                }
                deps
            }
            _ => bail!("Use query dependencies or variants for a related asset page"),
        };
        return page(items, input, extra);
    }
    ensure!(
        input.limit.is_none() && input.offset.is_none(),
        "Use query dependencies or variants to page related assets"
    );
    if input.known()?.contains(id) && input.data.is_none() {
        return Ok(json!({"id":id,"known":true,"active":rec.active}));
    }
    let mut out = json!({
        "id": rec.id,
        "name": rec.name,
        "kind": rec.kind,
        "scope": rec.access.scope(),
        "active": rec.active,
        "versions": rec.versions.len(),
        "version": version_view(ver, rec.active),
        "created": rec.created,
        "updated": rec.updated,
    });
    if !rec.tags.is_empty() {
        out["tags"] = json!(rec.tags);
    }
    for (key, value) in [
        ("description", &rec.description),
        ("source", &rec.source),
        ("asset_id", &rec.asset_id),
        ("area", &rec.area),
        ("component", &rec.component),
    ] {
        if let Some(v) = value {
            out[key] = json!(v);
        }
    }
    if let Some(s) = &rec.style {
        // Only report styles the reader may open.
        if crate::style::visible(store, lib, s).unwrap_or(false) {
            out["style"] = json!(s);
        }
    }
    let (deps, missing) = dependency_view(store, d, &ver.dependencies);
    if !deps.is_empty() {
        out["dependencies"] = json!(deps);
    }
    if missing > 0 {
        out["missing_dependencies"] = json!(missing);
    }
    if let Some(parent) = &rec.variant_of {
        match load(&d.assets, parent) {
            Ok(Some(p)) if p.access.visible(store) => {
                out["variant_of"] = json!({"id": p.id, "name": p.name});
            }
            _ => out["variant_of_missing"] = json!(true),
        }
    }
    let mut variants = variants()?;
    if !variants.is_empty() {
        let more = variants.len().saturating_sub(MAX_VARIANTS);
        variants.truncate(MAX_VARIANTS);
        out["variants"] = json!(variants);
        if more > 0 {
            out["more_variants"] = json!(more);
            out["partial"] = json!(true);
            out["next_query"] = json!("variants");
        }
    }
    // Shrink oversized records instead of overflowing the caller's budget.
    let required = tokens(&out);
    if required > budget {
        out["partial"] = json!(true);
        out["required_budget"] = json!(required);
        if let Some(v) = out["version"].as_object_mut() {
            v.remove("visual");
        }
        if let Some(text) = rec.description.as_deref() {
            out["description"] = json!(truncate(text, 200));
        }
        if let Some(list) = out.get_mut("variants").and_then(Value::as_array_mut) {
            list.truncate(5);
        }
        if let Some(list) = out.get_mut("dependencies").and_then(Value::as_array_mut) {
            list.truncate(10);
        }
        if !ver.dependencies.is_empty() {
            out["next_query"] = json!("dependencies");
        }
    }
    if tokens(&out) > budget
        && let Some(o) = out.as_object_mut()
    {
        for key in ["description", "variants", "tags", "source", "created"] {
            o.remove(key);
        }
    }
    if tokens(&out) > budget {
        let mut compact = json!({"id":id,"partial":true,"required_budget":required});
        if let Some(next) = out.get("next_query") {
            compact["next_query"] = next.clone();
        }
        return Ok(compact);
    }
    Ok(out)
}

fn restore(store: &Store, d: &Dirs, input: &Input) -> Result<Value> {
    input.allow(&["id", "path", "data"])?;
    let id = input.id()?;
    let path = input.path()?;
    let rec = visible_record(store, &d.assets, id)?;
    let ver = rec.version(input.version()?)?;
    let out = library::output_path(store, path)?;
    let parent = out
        .parent()
        .context("Choose a file path inside the project")?;
    let blob = blob_path(&d.blobs, &ver.sha256)?;
    let failed = || {
        anyhow!(
            "The stored original of {id} version {} failed verification; nothing was written",
            ver.version
        )
    };
    let meta = original_metadata(&blob, ver.version)?;
    ensure!(meta.is_file() && meta.len() == ver.size, failed());
    let mut src = File::open(&blob).map_err(|_| failed())?;
    library::require_single_link(&src)?;
    let mut tmp = temp_in(parent)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    let mut size = 0u64;
    loop {
        let n = match src.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return Err(failed()),
        };
        if n == 0 {
            break;
        }
        size += n as u64;
        ensure!(size <= ver.size, failed());
        hasher.update(&buf[..n]);
        tmp.write_all(&buf[..n])
            .map_err(|e| io_err("Cannot write the restored file", e))?;
    }
    ensure!(
        size == ver.size && digest_hex(hasher) == ver.sha256,
        failed()
    );
    tmp.as_file()
        .sync_all()
        .map_err(|e| io_err("Cannot write the restored file", e))?;
    persist_new(tmp, &out, path)?;
    let (deps, missing) = dependency_view(store, d, &ver.dependencies);
    let mut res = json!({
        "id": rec.id,
        "version": ver.version,
        "path": path,
        "format": ver.format,
        "size": ver.size,
        "sha256": ver.sha256,
        "verified": true,
    });
    if !deps.is_empty() {
        res["dependencies"] = json!(deps);
        res["note"] = json!("Dependencies are not restored; restore each by id");
    }
    if missing > 0 {
        res["missing_dependencies"] = json!(missing);
    }
    Ok(res)
}

fn preview(store: &Store, d: &Dirs, input: &Input) -> Result<Value> {
    input.allow(&["id", "path", "data"])?;
    let id = input.id()?;
    let path = input.path()?;
    ensure!(
        ext_of(path) == "png",
        "A preview is written as PNG; choose a path ending in .png"
    );
    let rec = visible_record(store, &d.assets, id)?;
    let ver = rec.version(input.version()?)?;
    ensure!(
        ver.visual.is_some(),
        "Previews exist only for indexed PNG, JPEG and WebP assets"
    );
    let out = library::output_path(store, path)?;
    let parent = out
        .parent()
        .context("Choose a file path inside the project")?;
    let bytes = read_verified(&d.blobs, ver, id)?;
    let png = crate::visual::preview(&bytes).context("Preview generation failed")?;
    ensure!(png.starts_with(PNG_MAGIC), "Preview generation failed");
    let mut tmp = temp_in(parent)?;
    tmp.write_all(&png)
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|e| io_err("Cannot write the preview", e))?;
    persist_new(tmp, &out, path)?;
    Ok(json!({
        "id": rec.id,
        "version": ver.version,
        "path": path,
        "format": "png",
        "size": png.len(),
    }))
}

fn similar(store: &Store, lib: &Library, d: &Dirs, input: &Input) -> Result<Value> {
    input.allow(&[
        "id",
        "path",
        "scope",
        "style",
        "area",
        "component",
        "known",
        "offset",
        "limit",
        "budget",
    ])?;
    ensure!(
        input.id.is_some() != input.path.is_some(),
        "asset similar needs exactly one of id or path"
    );
    let filters = input.filters()?;
    let known = input.known()?;
    let (reference, self_id) = if input.id.is_some() {
        let id = input.id()?;
        let rec = visible_record(store, &d.assets, id)?;
        let visual = rec
            .current()
            .visual
            .clone()
            .context("similar works for indexed PNG, JPEG and WebP assets")?;
        (visual, Some(rec.id))
    } else {
        let path = input.path()?;
        let file = library::input_path(store, path)?;
        let bytes = read_bounded(&file, MAX_IMAGE, "Image")?;
        let format = sniff(&bytes[..bytes.len().min(HEAD)], &ext_of(path))?;
        ensure!(
            IMAGE_FORMATS.contains(&format.as_str()),
            "similar works for PNG, JPEG and WebP files"
        );
        let visual = crate::visual::analyze(&bytes).context("The image failed validation")?;
        (visual, None)
    };
    let mut skipped = 0usize;
    let mut hits: Vec<(f64, Record)> = Vec::new();
    for mut rec in all_records(&d.assets)? {
        if self_id.as_deref() == Some(rec.id.as_str()) || !filters.accept(store, lib, &mut rec) {
            continue;
        }
        let Some(visual) = rec.current().visual.as_ref() else {
            continue;
        };
        let score = crate::visual::similarity(&reference, visual);
        if !score.is_finite() || score < MIN_SIMILARITY {
            continue;
        }
        if known.contains(&rec.id) {
            skipped += 1;
            continue;
        }
        hits.push((score, rec));
    }
    hits.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.1.id.cmp(&b.1.id))
    });
    let items = hits
        .into_iter()
        .map(|(score, rec)| {
            let mut item = summary(&rec);
            item["similarity"] = json!((score * 1000.0).round() / 1000.0);
            item
        })
        .collect();
    let mut extra = Map::new();
    if skipped > 0 {
        extra.insert("known_skipped".into(), json!(skipped));
    }
    page(items, input, extra)
}

fn grant(store: &Store, d: &Dirs, input: &Input) -> Result<Value> {
    input.allow(&["id", "data"])?;
    let id = input.id()?;
    let data = input
        .data
        .as_ref()
        .context("asset grant needs data {\"project\":\"ABSOLUTE_PATH\"} or {\"global\":true}")?;
    ensure!(data.is_object(), "data must be an object");
    let mut rec = visible_record(store, &d.assets, id)?;
    ensure!(rec.access.owned(store), "Only the owner can grant {id}");
    ensure!(
        rec.access.scope() != "private",
        "Private assets cannot be granted; import the original again with scope project"
    );
    rec.access.grant(store, data)?;
    rec.updated = now();
    save(&d.assets, &rec)?;
    Ok(json!({"id": rec.id, "scope": rec.access.scope()}))
}

fn history(store: &Store, d: &Dirs, input: &Input) -> Result<Value> {
    input.allow(&["id", "offset", "limit", "budget"])?;
    let id = input.id()?;
    let rec = visible_record(store, &d.assets, id)?;
    let items = rec
        .versions
        .iter()
        .rev()
        .map(|v| {
            let mut item = json!({
                "version": v.version,
                "format": v.format,
                "size": v.size,
                "sha256": v.sha256,
                "file_name": v.file_name,
                "added": v.added,
            });
            if v.version == rec.active {
                item["active"] = json!(true);
            }
            if !v.dependencies.is_empty() {
                item["dependencies"] = json!(v.dependencies.len());
            }
            item
        })
        .collect();
    let mut extra = Map::new();
    extra.insert("id".into(), json!(rec.id));
    extra.insert("active".into(), json!(rec.active));
    page(items, input, extra)
}

fn activate(store: &Store, d: &Dirs, input: &Input) -> Result<Value> {
    input.allow(&["id", "data"])?;
    let id = input.id()?;
    let version = input
        .version()?
        .context("asset activate needs data {\"version\":NUMBER}")?;
    let mut rec = visible_record(store, &d.assets, id)?;
    ensure!(
        rec.access.owned(store),
        "Only the owner can activate versions of {id}"
    );
    let selected = rec.version(Some(version))?;
    verify_original(&d.blobs, selected)?;
    check_dependencies(store, d, &selected.dependencies, Some(id))?;
    let changed = rec.active != version;
    if changed || rec.follow_source == Some(true) {
        rec.active = version;
        if rec.follow_source.is_some() {
            rec.follow_source = Some(false);
        }
        rec.updated = now();
        save(&d.assets, &rec)?;
    }
    Ok(json!({"id": rec.id, "active": rec.active, "changed": changed}))
}

// ---------------------------------------------------------------- views

fn summary(rec: &Record) -> Value {
    let v = rec.current();
    let mut item = json!({
        "id": rec.id,
        "name": rec.name,
        "kind": rec.kind,
        "format": v.format,
        "version": rec.active,
    });
    if !rec.tags.is_empty() {
        item["tags"] = json!(rec.tags.iter().take(5).collect::<Vec<_>>());
    }
    if let Some(s) = &rec.style {
        item["style"] = json!(s);
    }
    item
}

fn version_view(v: &Version, active: u32) -> Value {
    let mut out = json!({
        "version": v.version,
        "format": v.format,
        "media": if v.visual.is_some() { "image" } else { "original" },
        "size": v.size,
        "sha256": v.sha256,
        "file_name": v.file_name,
        "added": v.added,
    });
    if v.version != active {
        out["active"] = json!(false);
    }
    if let Some(vis) = v.visual.as_ref().and_then(compact_visual) {
        out["visual"] = vis;
    }
    out
}

/// Visible dependencies by id; missing and invisible ones only as a count so
/// hidden IDs never leak.
fn dependency_view(store: &Store, d: &Dirs, ids: &[String]) -> (Vec<Value>, usize) {
    let mut shown = Vec::new();
    let mut missing = 0;
    for id in ids {
        match load(&d.assets, id) {
            Ok(Some(r))
                if r.access.visible(store) && verify_original(&d.blobs, r.current()).is_ok() =>
            {
                shown.push(json!({
                    "id": r.id,
                    "name": r.name,
                    "kind": r.kind,
                    "format": r.current().format,
                }))
            }
            _ => missing += 1,
        }
    }
    (shown, missing)
}

/// Keeps only small scalar facts from an analysis (no vectors, no encoded data).
fn compact_visual(v: &Value) -> Option<Value> {
    let obj = v.as_object()?;
    let mut out = Map::new();
    for (k, val) in obj {
        if out.len() >= 12 {
            break;
        }
        if k == "palette"
            && let Some(colors) = val.as_array()
        {
            let hex: Vec<&str> = colors
                .iter()
                .filter_map(|c| c["hex"].as_str())
                .filter(|h| h.len() <= 9)
                .take(8)
                .collect();
            if !hex.is_empty() {
                out.insert("palette".into(), json!(hex));
            }
            continue;
        }
        let small = match val {
            Value::Null => false,
            Value::Bool(_) | Value::Number(_) => true,
            Value::String(s) => s.chars().count() <= 64,
            Value::Array(_) | Value::Object(_) => tokens(val) <= 40,
        };
        if small {
            out.insert(k.clone(), val.clone());
        }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

fn page(items: Vec<Value>, input: &Input, out: Map<String, Value>) -> Result<Value> {
    let offset = input.offset.unwrap_or(0);
    let limit = input.limit()?;
    let budget = input.budget()?;
    let total = items.len();
    let mut kept: Vec<_> = items.into_iter().skip(offset).take(limit).collect();
    let mut result = Value::Object(out);
    result["total"] = json!(total);
    let mut compact = false;
    loop {
        let next = offset.saturating_add(kept.len());
        result["partial"] = json!(compact || next < total);
        if next < total {
            result["next_offset"] = json!(next);
        }
        result["items"] = Value::Array(kept);
        if tokens(&result) <= budget {
            return Ok(result);
        }
        kept = match result["items"].take() {
            Value::Array(values) => values,
            _ => unreachable!(),
        };
        if kept.len() > 1 {
            kept.pop();
        } else if !compact && let Some(item) = kept.first_mut() {
            // Return one actionable pointer when even a single full row
            // exceeds the requested budget. Use get to resolve it.
            *item = if let Some(id) = item.get("id") {
                json!({"id":id})
            } else {
                json!({"version":item["version"]})
            };
            compact = true;
        } else {
            bail!("Increase budget to fit the result page");
        }
    }
}

fn tokens(v: &Value) -> usize {
    serde_json::to_string(v).map_or(0, |s| (s.len() + 1).div_ceil(3))
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        let mut s: String = text.chars().take(max).collect();
        s.push('…');
        s
    }
}

// ---------------------------------------------------------------- relevance

fn terms(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Every query term must match some field; otherwise the asset is no hit.
fn score(rec: &Record, query: &[String]) -> Option<f64> {
    let v = rec.current();
    let mut meta = String::new();
    for s in [&rec.style, &rec.area, &rec.component]
        .into_iter()
        .flatten()
    {
        meta.push_str(s);
        meta.push(' ');
    }
    let fields: [(Vec<String>, f64); 8] = [
        (terms(&rec.name), 4.0),
        (rec.tags.iter().flat_map(|t| terms(t)).collect(), 3.0),
        (terms(&rec.kind), 3.0),
        (rec.asset_id.iter().cloned().collect(), 5.0),
        (terms(&v.format), 2.0),
        (terms(&v.file_name), 2.0),
        (terms(&meta), 1.5),
        (
            rec.description.as_deref().map(terms).unwrap_or_default(),
            1.0,
        ),
    ];
    let mut total = 0.0;
    for term in query {
        let mut best: f64 = 0.0;
        for (words, weight) in &fields {
            for word in words {
                let s = if word == term {
                    *weight
                } else if (term.chars().count() >= 3 && word.starts_with(term.as_str()))
                    || (word.chars().count() >= 4
                        && term.starts_with(word.as_str())
                        && term.chars().count() - word.chars().count() <= 2)
                {
                    weight * 0.5
                } else {
                    0.0
                };
                best = best.max(s);
            }
        }
        if best == 0.0 {
            return None;
        }
        total += best;
    }
    Some(total)
}

// ---------------------------------------------------------------- validation

fn check_id(id: &str) -> Result<()> {
    let hex = id
        .strip_prefix("asset-")
        .context("Expected an asset id like asset-0123456789abcdef")?;
    ensure!(
        hex.len() == 16 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "Invalid asset id"
    );
    Ok(())
}

fn check_sha(sha: &str) -> Result<()> {
    ensure!(
        sha.len() == 64 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "Invalid content hash"
    );
    Ok(())
}

fn check_format(format: &str) -> Result<()> {
    ensure!(
        !format.is_empty()
            && format.len() <= 10
            && format
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
        "Invalid format"
    );
    Ok(())
}

fn check_kind(kind: &str) -> Result<String> {
    let kind = kind.trim().to_lowercase();
    ensure!(
        KINDS.contains(&kind.as_str()),
        "Choose kind {}",
        KINDS.join(", ")
    );
    Ok(kind)
}

fn clean(value: &str, name: &str, max: usize, multiline: bool) -> Result<String> {
    let value = value.replace("\r\n", "\n");
    let value = value.trim();
    ensure!(
        !value.is_empty() && value.chars().count() <= max,
        "{name} must contain 1–{max} characters"
    );
    ensure!(
        !value
            .chars()
            .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\t'))),
        "Invalid control character in {name}"
    );
    Ok(value.to_owned())
}

/// Area and component keys, normalized like style keys.
fn key(value: &str, what: &str) -> Result<String> {
    let value = value.trim().to_lowercase();
    ensure!(
        !value.is_empty()
            && value.len() <= 64
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')),
        "{what} takes 1–64 characters a-z, 0-9, '_', '-' or '.'"
    );
    Ok(value)
}

fn clean_tags(tags: &[String]) -> Result<Vec<String>> {
    ensure!(tags.len() <= MAX_TAGS, "Use at most {MAX_TAGS} tags");
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let t = clean(t, "tag", 40, false)?.to_lowercase();
        if !out.contains(&t) {
            out.push(t);
        }
    }
    Ok(out)
}

/// Accepts `123`, `rbxassetid://123` and `...?id=123`; stores the digits.
fn roblox_id(value: &str) -> Result<String> {
    let v = value.trim();
    let digits = v
        .strip_prefix("rbxassetid://")
        .or_else(|| v.rsplit_once("id=").map(|(_, d)| d))
        .unwrap_or(v);
    ensure!(
        (1..=20).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()),
        "asset_id must be a Roblox asset id like rbxassetid://123"
    );
    Ok(digits.to_owned())
}

fn check_dependencies(
    store: &Store,
    d: &Dirs,
    ids: &[String],
    self_id: Option<&str>,
) -> Result<Vec<String>> {
    ensure!(
        ids.len() <= MAX_DEPENDENCIES,
        "Use at most {MAX_DEPENDENCIES} dependencies"
    );
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        let id = id.trim();
        check_id(id)?;
        ensure!(Some(id) != self_id, "An asset cannot depend on itself");
        if !out.iter().any(|o| o == id) {
            let dep = visible_record(store, &d.assets, id)
                .with_context(|| format!("Dependency {id} not found"))?;
            verify_original(&d.blobs, dep.current())
                .with_context(|| format!("Dependency {id} unavailable"))?;
            out.push(id.to_owned());
        }
    }
    Ok(out)
}

fn check_variant(
    store: &Store,
    assets: &Path,
    parent: &str,
    self_id: Option<&str>,
) -> Result<String> {
    let parent = parent.trim();
    check_id(parent)?;
    let mut rec = visible_record(store, assets, parent)
        .with_context(|| format!("variant_of {parent} not found"))?;
    // Refuse cycles in the variant chain.
    for _ in 0..64 {
        ensure!(
            Some(rec.id.as_str()) != self_id,
            "variant_of would create a cycle"
        );
        match rec.variant_of.clone() {
            Some(next) => match load(assets, &next) {
                Ok(Some(r)) => rec = r,
                _ => break,
            },
            None => break,
        }
    }
    Ok(parent.to_owned())
}

fn resolve_style(
    store: &Store,
    lib: &Library,
    input: &Input,
    area: Option<&str>,
    component: Option<&str>,
) -> Result<Option<String>> {
    if let Some(style) = &input.style {
        let style = clean(style, "style", 128, false)?;
        ensure!(
            crate::style::visible(store, lib, &style)?,
            "Style {style} not found"
        );
        return Ok(Some(style));
    }
    if area.is_some() || component.is_some() {
        return crate::style::select(store, lib, area, component)
            .context("Choose a style explicitly with style");
    }
    Ok(None)
}

fn ext_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

/// Detects the stored format from magic bytes and the extension. Content
/// that contradicts an image or GLB extension is rejected.
fn sniff(head: &[u8], ext: &str) -> Result<String> {
    let riff = |tag: &[u8]| head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == tag;
    let plain_ext =
        !ext.is_empty() && ext.len() <= 10 && ext.bytes().all(|b| b.is_ascii_alphanumeric());
    let magic: Option<&str> = if head.starts_with(PNG_MAGIC) {
        Some("png")
    } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpeg")
    } else if riff(b"WEBP") {
        Some("webp")
    } else if head.starts_with(b"glTF") {
        Some("glb")
    } else if head.starts_with(b"Kaydara FBX Binary") {
        Some("fbx")
    } else if head.starts_with(b"<roblox!") {
        Some(if ext == "rbxl" { "rbxl" } else { "rbxm" })
    } else if head.starts_with(b"<roblox") {
        Some(if ext == "rbxlx" { "rbxlx" } else { "rbxmx" })
    } else if riff(b"WAVE") {
        Some("wav")
    } else if head.starts_with(b"OggS") {
        Some("ogg")
    } else if head.starts_with(b"fLaC") {
        Some("flac")
    } else if head.starts_with(b"ID3") {
        Some("mp3")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("gif")
    } else if head.starts_with(b"DDS ") {
        Some("dds")
    } else if head.starts_with(b"\xABKTX 20") {
        Some("ktx2")
    } else if head.starts_with(b"\xABKTX") {
        Some("ktx")
    } else if head.starts_with(b"%PDF") {
        Some("pdf")
    } else if head.starts_with(b"PK\x03\x04") {
        Some(if plain_ext { "" } else { "zip" })
    } else {
        None
    };
    let expected = match ext {
        "png" => Some("png"),
        "jpg" | "jpeg" => Some("jpeg"),
        "webp" => Some("webp"),
        "glb" => Some("glb"),
        _ => None,
    };
    if let Some(e) = expected {
        ensure!(
            magic == Some(e),
            "The file content does not match its .{ext} extension"
        );
    }
    let format = match magic {
        Some("") | None if plain_ext => ext.to_owned(),
        Some("") | None => "bin".to_owned(),
        Some(m) => m.to_owned(),
    };
    check_format(&format)?;
    Ok(format)
}

fn kind_for(format: &str) -> &'static str {
    match format {
        "png" | "jpeg" | "webp" | "gif" | "bmp" | "tga" | "tif" | "tiff" | "dds" | "ktx"
        | "ktx2" | "exr" | "hdr" | "psd" | "svg" => "image",
        "obj" | "mtl" | "fbx" | "glb" | "gltf" | "dae" | "stl" | "ply" | "blend" | "usd"
        | "usda" | "usdc" | "usdz" | "3ds" | "rbxm" | "rbxmx" | "mesh" => "model",
        "rbxl" | "rbxlx" => "place",
        "wav" | "ogg" | "mp3" | "flac" | "m4a" | "aac" => "audio",
        "mp4" | "webm" | "mov" | "avi" | "mkv" => "video",
        "luau" | "lua" => "script",
        "ttf" | "otf" | "woff" | "woff2" => "font",
        "anim" | "bvh" => "animation",
        "zip" | "7z" | "rar" | "tar" | "gz" => "archive",
        "pdf" | "md" | "markdown" | "txt" => "document",
        _ => "other",
    }
}

// ---------------------------------------------------------------- storage

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

fn io_err(what: &str, e: std::io::Error) -> anyhow::Error {
    // The error kind only: OS messages may carry internal paths.
    anyhow!("{what} ({})", e.kind())
}

fn temp_in(dir: &Path) -> Result<NamedTempFile> {
    tempfile::Builder::new()
        .prefix(".tmp-asset-")
        .tempfile_in(dir)
        .map_err(|e| io_err("Cannot create a temporary file", e))
}

fn persist_new(tmp: NamedTempFile, out: &Path, shown: &str) -> Result<()> {
    tmp.persist_noclobber(out).map_err(|e| {
        if e.error.kind() == ErrorKind::AlreadyExists {
            anyhow!("Refusing to overwrite {shown}")
        } else {
            io_err("Cannot write the file", e.error)
        }
    })?;
    Ok(())
}

fn read_bounded(path: &Path, max: u64, what: &str) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path).map_err(|e| io_err("Cannot read the file", e))?;
    ensure!(meta.is_file(), "{what} is not a regular file");
    ensure!(meta.len() <= max, "{what} exceeds {} MiB", max / MIB);
    let mut buf = Vec::new();
    let file = File::open(path).map_err(|e| io_err("Cannot read the file", e))?;
    library::require_single_link(&file)?;
    file.take(max + 1)
        .read_to_end(&mut buf)
        .map_err(|e| io_err("Cannot read the file", e))?;
    ensure!(buf.len() as u64 <= max, "{what} exceeds {} MiB", max / MIB);
    Ok(buf)
}

fn read_verified(blobs: &Path, ver: &Version, id: &str) -> Result<Vec<u8>> {
    let failed = || {
        anyhow!(
            "The stored original of {id} version {} failed verification",
            ver.version
        )
    };
    ensure!(
        ver.size <= MAX_IMAGE,
        "Images are limited to {} MiB",
        MAX_IMAGE / MIB
    );
    let bytes = read_bounded(&blob_path(blobs, &ver.sha256)?, ver.size, "Stored original")
        .map_err(|_| failed())?;
    ensure!(
        bytes.len() as u64 == ver.size && digest_hex(Sha256::new_with_prefix(&bytes)) == ver.sha256,
        failed()
    );
    Ok(bytes)
}

fn blob_path(blobs: &Path, sha: &str) -> Result<PathBuf> {
    check_sha(sha)?;
    Ok(blobs.join(sha))
}

fn digest_hex(state: Sha256) -> String {
    use std::fmt::Write as _;
    let mut result = String::with_capacity(64);
    for byte in state.finalize().iter() {
        write!(&mut result, "{byte:02x}").expect("writing to a String cannot fail");
    }
    result
}

fn original_metadata(path: &Path, version: u32) -> Result<fs::Metadata> {
    fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == ErrorKind::NotFound {
            anyhow!("Stored original for version {version} is missing. Reimport the matching file to recover it.")
        } else {
            io_err("Cannot inspect the stored original", error)
        }
    })
}

fn verify_original(blobs: &Path, version: &Version) -> Result<()> {
    let path = blob_path(blobs, &version.sha256)?;
    let meta = original_metadata(&path, version.version)?;
    ensure!(
        meta.is_file()
            && meta.len() == version.size
            && hash_file(&path, version.size)? == version.sha256,
        "Stored original failed verification"
    );
    Ok(())
}

fn hash_file(path: &Path, size: u64) -> Result<String> {
    let mut file = File::open(path).map_err(|e| io_err("Cannot read a stored original", e))?;
    library::require_single_link(&file)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    let mut read = 0u64;
    loop {
        let n = match file.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(io_err("Cannot read a stored original", e)),
        };
        if n == 0 {
            break;
        }
        read += n as u64;
        if read > size {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(if read == size {
        digest_hex(hasher)
    } else {
        String::new()
    })
}

/// Total bytes held by stored originals.
fn usage(blobs: &Path) -> Result<u64> {
    let mut total = 0u64;
    for entry in fs::read_dir(blobs).map_err(|e| io_err("Cannot read the asset store", e))? {
        let entry = entry.map_err(|e| io_err("Cannot read the asset store", e))?;
        let name = entry.file_name();
        if name.to_str().is_some_and(|n| check_sha(n).is_ok())
            && let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            total = total.saturating_add(meta.len());
        }
    }
    Ok(total)
}

struct Staged {
    tmp: NamedTempFile,
    sha256: String,
    size: u64,
    head: Vec<u8>,
    bytes: Option<Vec<u8>>,
}

/// Copies the source into a temporary file inside the blob directory while
/// hashing it; nothing becomes visible until `commit`.
fn stage(blobs: &Path, mut file: impl Read) -> Result<Staged> {
    let mut tmp = temp_in(blobs)?;
    let mut hasher = Sha256::new();
    let mut head = Vec::new();
    let mut bytes = Some(Vec::new());
    let mut size = 0u64;
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = match file.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(io_err("Cannot read the file", e)),
        };
        if n == 0 {
            break;
        }
        let chunk = &buf[..n];
        size += n as u64;
        ensure!(
            size <= MAX_FILE,
            "Originals are limited to {} MiB",
            MAX_FILE / MIB
        );
        hasher.update(chunk);
        if head.len() < HEAD {
            head.extend_from_slice(&chunk[..chunk.len().min(HEAD - head.len())]);
        }
        if size > MAX_IMAGE {
            bytes = None;
        } else if let Some(b) = bytes.as_mut() {
            b.extend_from_slice(chunk);
        }
        tmp.write_all(chunk)
            .map_err(|e| io_err("Cannot write the asset store", e))?;
    }
    ensure!(size > 0, "Refusing an empty file");
    tmp.as_file()
        .sync_all()
        .map_err(|e| io_err("Cannot write the asset store", e))?;
    Ok(Staged {
        tmp,
        sha256: digest_hex(hasher),
        size,
        head,
        bytes,
    })
}

/// Returns only newly published paths. Never replace unexpected bytes at
/// an existing address, even if another record points at this same hash.
fn commit(blobs: &Path, staged: Staged) -> Result<Option<PathBuf>> {
    let target = blob_path(blobs, &staged.sha256)?;
    match fs::symlink_metadata(&target) {
        Ok(m) => {
            ensure!(m.is_file(), "Unsafe asset storage entry");
            ensure!(
                m.len() == staged.size && hash_file(&target, staged.size)? == staged.sha256,
                "Existing original failed verification and was left untouched"
            );
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            ensure!(
                usage(blobs)?.saturating_add(staged.size) <= MAX_TOTAL,
                "The asset store is full ({} GiB)",
                MAX_TOTAL / 1024 / MIB
            );
            staged
                .tmp
                .persist_noclobber(&target)
                .map_err(|e| io_err("Cannot write the asset store", e.error))?;
            return Ok(Some(target));
        }
        Err(e) => return Err(io_err("Cannot read the asset store", e)),
    }
    Ok(None)
}

fn record_path(assets: &Path, id: &str) -> Result<PathBuf> {
    check_id(id)?;
    Ok(assets.join(format!("{id}.json")))
}

fn load(assets: &Path, id: &str) -> Result<Option<Record>> {
    let path = record_path(assets, id)?;
    let meta = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_err("Cannot read asset metadata", e)),
    };
    ensure!(
        meta.is_file() && meta.len() <= MAX_META,
        "Unsafe or oversized metadata for {id}"
    );
    let bytes = read_bounded(&path, MAX_META, "Asset metadata")?;
    let rec: Record =
        serde_json::from_slice(&bytes).map_err(|_| anyhow!("Damaged metadata for {id}"))?;
    ensure!(rec.id == id, "Damaged metadata for {id}");
    rec.validate()?;
    Ok(Some(rec))
}

/// Missing and invisible assets produce the same error.
fn visible_record(store: &Store, assets: &Path, id: &str) -> Result<Record> {
    match load(assets, id)? {
        Some(rec) if rec.access.visible(store) => Ok(rec),
        _ => bail!("Asset {id} not found"),
    }
}

fn save(assets: &Path, rec: &Record) -> Result<()> {
    let (tmp, target) = prepare_metadata(assets, rec)?;
    tmp.persist(target)
        .map_err(|e| io_err("Cannot save asset metadata", e.error))?;
    Ok(())
}

fn prepare_metadata(assets: &Path, rec: &Record) -> Result<(NamedTempFile, PathBuf)> {
    rec.validate()?;
    let bytes = serde_json::to_vec_pretty(rec)?;
    ensure!(
        bytes.len() as u64 <= MAX_META,
        "Asset metadata would exceed {} KiB; remove versions or text",
        MAX_META / 1024
    );
    let target = record_path(assets, &rec.id)?;
    if let Ok(m) = fs::symlink_metadata(&target) {
        ensure!(m.is_file(), "Unsafe asset storage entry");
    }
    let mut tmp = temp_in(assets)?;
    tmp.write_all(&bytes)
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|e| io_err("Cannot save asset metadata", e))?;
    Ok((tmp, target))
}

fn record_ids(assets: &Path) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for entry in fs::read_dir(assets).map_err(|e| io_err("Cannot read the asset store", e))? {
        let entry = entry.map_err(|e| io_err("Cannot read the asset store", e))?;
        if let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.strip_suffix(".json"))
            && check_id(id).is_ok()
        {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}

fn count_records(assets: &Path) -> Result<usize> {
    Ok(record_ids(assets)?.len())
}

/// All readable records; damaged entries are skipped rather than failing a search.
fn all_records(assets: &Path) -> Result<Vec<Record>> {
    let mut out = Vec::new();
    for id in record_ids(assets)?.into_iter().take(MAX_RECORDS) {
        if let Ok(Some(rec)) = load(assets, &id) {
            out.push(rec);
        }
    }
    Ok(out)
}

fn unique_id(assets: &Path) -> Result<String> {
    for _ in 0..16 {
        let id = format!("asset-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
        if fs::symlink_metadata(record_path(assets, &id)?).is_err() {
            return Ok(id);
        }
    }
    bail!("Cannot allocate an asset id")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Env {
        _dir: tempfile::TempDir,
        root: PathBuf,
        store: Store,
    }

    fn env() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("game");
        fs::create_dir_all(root.join("art")).unwrap();
        let store = Store::open_in(&root, true, Some(dir.path().join("home"))).unwrap();
        let root = store.root.clone();
        Env {
            _dir: dir,
            root,
            store,
        }
    }

    impl Env {
        fn run(&self, args: Value) -> Result<Value> {
            dispatch(&self.store, args)
        }
        fn file(&self, rel: &str, bytes: &[u8]) {
            fs::write(self.root.join(rel), bytes).unwrap();
        }
        fn import(&self, rel: &str, data: Value) -> Value {
            let mut args = json!({"action": "import", "path": rel});
            if data.as_object().is_some_and(|o| !o.is_empty()) {
                args["data"] = data;
            }
            self.run(args).unwrap()
        }
        fn dir(&self, name: &str) -> PathBuf {
            Library::open(&self.store).unwrap().dir(name).unwrap()
        }
    }

    fn png(seed: u8) -> Vec<u8> {
        let img = image::RgbImage::from_fn(32, 32, |x, y| {
            image::Rgb([seed.wrapping_add((x * 4) as u8), (y * 8) as u8, 128])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn id(v: &Value) -> String {
        v["id"].as_str().unwrap().to_owned()
    }

    fn len(v: &Value) -> usize {
        v["items"].as_array().unwrap().len()
    }

    #[test]
    fn imports_image_with_analysis_and_deduplicates() {
        let env = env();
        env.file("art/tree.png", &png(10));
        let a = env.import("art/tree.png", json!({"tags": ["Forest", "forest"]}));
        assert_eq!(a["kind"], "image");
        assert_eq!(a["format"], "png");
        assert_eq!(a["version"], 1);
        assert_eq!(a["deduplicated"], false);
        assert_eq!(a["scope"], "private");
        env.file("art/copy.png", &png(10));
        let b = env.import("art/copy.png", json!({}));
        assert_eq!(id(&b), id(&a));
        assert_eq!(b["deduplicated"], true);
        let got = env.run(json!({"action": "get", "id": id(&a)})).unwrap();
        assert_eq!(got["tags"], json!(["forest"]));
        assert_eq!(got["version"]["media"], "image");
        let text = got.to_string();
        assert!(!text.contains("blobs") && !text.contains(&*env.root.to_string_lossy()));
        assert_eq!(fs::read_dir(env.dir("blobs")).unwrap().count(), 1);
    }

    #[test]
    fn rejects_content_that_contradicts_image_extension() {
        let env = env();
        env.file("art/fake.png", b"not an image");
        let err = env
            .run(json!({"action": "import", "path": "art/fake.png"}))
            .unwrap_err();
        assert!(err.to_string().contains("does not match"));
        assert_eq!(fs::read_dir(env.dir("blobs")).unwrap().count(), 0);
        assert_eq!(fs::read_dir(env.dir("assets")).unwrap().count(), 0);
    }

    #[test]
    fn stores_originals_without_parsing_and_restores_exact_bytes() {
        let env = env();
        let script = b"print('never executed')\n";
        env.file("art/tool.luau", script);
        let mut glb = b"glTF".to_vec();
        glb.extend_from_slice(&[2, 0, 0, 0, 12, 0, 0, 0]);
        env.file("art/rock.glb", &glb);
        env.file("art/level.rbxl", b"<roblox!\x89\xff\r\n\x1a\n\0\0");
        let s = env.import("art/tool.luau", json!({}));
        assert_eq!(s["kind"], "script");
        let g = env.import("art/rock.glb", json!({"kind": "model"}));
        assert_eq!(g["format"], "glb");
        let p = env.import("art/level.rbxl", json!({}));
        assert_eq!(p["kind"], "place");
        let out = env
            .run(json!({"action": "restore", "id": id(&s), "path": "art/restored.luau"}))
            .unwrap();
        assert_eq!(out["verified"], true);
        assert_eq!(
            fs::read(env.root.join("art/restored.luau")).unwrap(),
            script
        );
        assert!(
            env.run(json!({"action": "restore", "id": id(&s), "path": "art/restored.luau"}))
                .is_err()
        );
        assert!(
            env.run(json!({"action": "restore", "id": id(&s), "path": "../outside.luau"}))
                .is_err()
        );
        assert!(!env.root.parent().unwrap().join("outside.luau").exists());
    }

    #[test]
    fn versions_activation_and_restore_by_version() {
        let env = env();
        env.file("art/a.lua", b"return 1");
        let a = env.import("art/a.lua", json!({"name": "Config"}));
        env.file("art/b.lua", b"return 2");
        let b = env
            .run(json!({"action": "import", "id": id(&a), "path": "art/b.lua"}))
            .unwrap();
        assert_eq!(b["version"], 2);
        assert_eq!(b["active"], 2);
        let h = env.run(json!({"action": "history", "id": id(&a)})).unwrap();
        assert_eq!(len(&h), 2);
        let act = env
            .run(json!({"action": "activate", "id": id(&a), "data": {"version": 1}}))
            .unwrap();
        assert_eq!(act["active"], 1);
        assert!(
            env.run(json!({"action": "activate", "id": id(&a), "data": {"version": 9}}))
                .is_err()
        );
        env.run(json!({"action": "restore", "id": id(&a), "path": "art/v2.lua", "data": {"version": 2}}))
            .unwrap();
        assert_eq!(fs::read(env.root.join("art/v2.lua")).unwrap(), b"return 2");
        env.run(json!({"action": "restore", "id": id(&a), "path": "art/v1.lua"}))
            .unwrap();
        assert_eq!(fs::read(env.root.join("art/v1.lua")).unwrap(), b"return 1");
        assert!(
            env.run(
                json!({"action": "import", "id": id(&a), "path": "art/b.lua", "scope": "global"})
            )
            .is_err()
        );
        // Same bytes again: no third version.
        let again = env
            .run(json!({"action": "import", "id": id(&a), "path": "art/b.lua"}))
            .unwrap();
        assert_eq!(again["deduplicated"], true);
        assert_eq!(again["version"], 2);
    }

    #[test]
    fn dependencies_and_variants_are_listed_individually() {
        let env = env();
        env.file("art/tex.png", &png(1));
        let tex = env.import("art/tex.png", json!({"kind": "pbr"}));
        env.file("art/mesh.obj", b"v 0 0 0\n");
        let mesh = env.import(
            "art/mesh.obj",
            json!({"dependencies": [id(&tex)], "asset_id": "rbxassetid://123"}),
        );
        env.file("art/mesh2.obj", b"v 1 1 1\n");
        let var = env.import("art/mesh2.obj", json!({"variant_of": id(&mesh)}));
        let got = env.run(json!({"action": "get", "id": id(&mesh)})).unwrap();
        assert_eq!(got["dependencies"][0]["id"], json!(id(&tex)));
        assert_eq!(got["asset_id"], "123");
        assert_eq!(got["variants"][0]["id"], json!(id(&var)));
        let v = env.run(json!({"action": "get", "id": id(&var)})).unwrap();
        assert_eq!(v["variant_of"]["id"], json!(id(&mesh)));
        let r = env
            .run(json!({"action": "restore", "id": id(&mesh), "path": "art/out.obj"}))
            .unwrap();
        assert_eq!(r["dependencies"][0]["id"], json!(id(&tex)));
        env.file("art/x.obj", b"v 2 2 2\n");
        assert!(
            env.run(json!({"action": "import", "path": "art/x.obj",
                "data": {"dependencies": ["asset-00000000000000ff"]}}))
                .is_err()
        );
        // A cycle through variant_of is refused.
        assert!(
            env.run(
                json!({"action": "import", "id": id(&mesh), "path": "art/x.obj",
                "data": {"variant_of": id(&var)}})
            )
            .is_err()
        );
        fs::remove_file(env.dir("assets").join(format!("{}.json", id(&tex)))).unwrap();
        let got = env.run(json!({"action": "get", "id": id(&mesh)})).unwrap();
        assert_eq!(got["missing_dependencies"], 1);
        assert!(!got.to_string().contains(&id(&tex)));
    }

    #[test]
    fn search_is_relevant_compact_and_respects_known_and_budget() {
        let env = env();
        env.file("art/oak.png", &png(3));
        let oak = env.import(
            "art/oak.png",
            json!({"name": "Oak tree", "tags": ["forest"]}),
        );
        env.file("art/door.lua", b"-- door");
        env.import("art/door.lua", json!({"name": "Door script"}));
        let r = env
            .run(json!({"action": "search", "query": "trees"}))
            .unwrap();
        assert_eq!(len(&r), 1);
        assert_eq!(r["items"][0]["id"], json!(id(&oak)));
        assert_eq!(r["partial"], false);
        let none = env
            .run(json!({"action": "search", "query": "spaceship"}))
            .unwrap();
        assert_eq!(len(&none), 0);
        let both = env
            .run(json!({"action": "search", "query": "oak door"}))
            .unwrap();
        assert_eq!(len(&both), 0);
        let known = env
            .run(json!({"action": "search", "query": "forest", "known": id(&oak)}))
            .unwrap();
        assert_eq!(len(&known), 0);
        assert_eq!(known["known_skipped"], 1);
        let all = env.run(json!({"action": "search", "limit": 1})).unwrap();
        assert_eq!(all["total"], 2);
        assert_eq!(all["partial"], true);
        assert_eq!(all["next_offset"], 1);
        let tight = env.run(json!({"action": "search", "budget": 50})).unwrap();
        assert_eq!(len(&tight), 1);
        assert_eq!(tight["partial"], true);
        let g = env
            .run(json!({"action": "get", "id": id(&oak), "known": id(&oak)}))
            .unwrap();
        assert_eq!(g["known"], true);
    }

    #[test]
    fn similar_by_id_and_path_and_preview() {
        let env = env();
        env.file("art/a.png", &png(50));
        let a = env.import("art/a.png", json!({}));
        env.file("art/b.png", &png(51));
        let b = env.import("art/b.png", json!({}));
        env.file("art/s.lua", b"x");
        env.import("art/s.lua", json!({}));
        let r = env.run(json!({"action": "similar", "id": id(&a)})).unwrap();
        let items = r["items"].as_array().unwrap();
        assert!(items.iter().all(|i| i["id"] != json!(id(&a))));
        assert_eq!(items[0]["id"], json!(id(&b)));
        let r = env
            .run(json!({"action": "similar", "path": "art/a.png"}))
            .unwrap();
        assert!(
            r["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["id"] == json!(id(&a)))
        );
        assert!(
            env.run(json!({"action": "similar", "id": id(&a), "path": "art/a.png"}))
                .is_err()
        );
        let p = env
            .run(json!({"action": "preview", "id": id(&a), "path": "art/a_preview.png"}))
            .unwrap();
        assert_eq!(p["format"], "png");
        assert!(
            fs::read(env.root.join("art/a_preview.png"))
                .unwrap()
                .starts_with(PNG_MAGIC)
        );
        assert!(
            env.run(json!({"action": "preview", "id": id(&a), "path": "art/p.jpg"}))
                .is_err()
        );
    }

    #[test]
    fn corrupted_original_is_never_restored() {
        let env = env();
        env.file("art/m.obj", b"v 0 0 0\n");
        let a = env.import("art/m.obj", json!({}));
        let sha = a["sha256"].as_str().unwrap().to_owned();
        fs::write(env.dir("blobs").join(&sha), b"v 9 9 9\n").unwrap();
        let err = env
            .run(json!({"action": "restore", "id": id(&a), "path": "art/out.obj"}))
            .unwrap_err();
        assert!(err.to_string().contains("verification"));
        assert!(!env.root.join("art/out.obj").exists());
        // Existing bytes are left untouched. Re-import after removal
        // restores a missing original under the same ID.
        assert!(
            env.run(json!({"action":"import","path":"art/m.obj"}))
                .is_err()
        );
        assert_eq!(fs::read(env.dir("blobs").join(&sha)).unwrap(), b"v 9 9 9\n");
        fs::remove_file(env.dir("blobs").join(&sha)).unwrap();
        env.import("art/m.obj", json!({}));
        env.run(json!({"action": "restore", "id": id(&a), "path": "art/out.obj"}))
            .unwrap();
        assert_eq!(
            fs::read(env.root.join("art/out.obj")).unwrap(),
            b"v 0 0 0\n"
        );
    }

    #[test]
    fn strict_inputs_ids_and_rights() {
        let env = env();
        assert!(
            env.run(json!({"action": "get", "id": "x", "bogus": 1}))
                .is_err()
        );
        assert!(env.run(json!({"action": "explode"})).is_err());
        assert!(
            env.run(json!({"action": "get", "id": "../../etc"}))
                .is_err()
        );
        assert!(env.run(json!({"action": "search", "path": "art"})).is_err());
        env.file("art/a.wav", b"RIFF\x04\0\0\0WAVE");
        let a = env.import("art/a.wav", json!({}));
        assert_eq!(a["kind"], "audio");
        let err = env
            .run(json!({"action": "grant", "id": id(&a), "data": {"global": true}}))
            .unwrap_err();
        assert!(err.to_string().contains("Private"));
        assert!(
            env.run(json!({"action": "import", "path": "art/a.wav", "data": {"kind": "weapon"}}))
                .is_err()
        );
        assert!(
            env.run(json!({"action": "import", "path": "art/a.wav", "style": "style-missing"}))
                .is_err()
        );
        let missing = env
            .run(json!({"action": "get", "id": "asset-00000000000000aa"}))
            .unwrap_err();
        assert!(missing.to_string().contains("not found"));
    }

    #[test]
    fn project_scope_import() {
        let env = env();
        env.file("art/kit.zip", b"PK\x03\x04rest");
        let a = env
            .run(json!({"action": "import", "path": "art/kit.zip", "scope": "project", "data": {"kind": "kit"}}))
            .unwrap();
        assert_eq!(a["scope"], "project");
        assert_eq!(a["format"], "zip");
        let lib = Library::open(&env.store).unwrap();
        assert!(visible(&env.store, &lib, &id(&a)).unwrap());
        assert!(!visible(&env.store, &lib, "../x").unwrap());
    }

    #[test]
    fn style_is_explicit_or_selected_by_area() {
        let env = env();
        let saved = crate::style::dispatch(
            &env.store,
            json!({"action": "save", "area": "hud", "data": {"name": "Hud", "active": true}}),
        )
        .unwrap();
        let style = saved["id"].as_str().unwrap().to_owned();
        env.file("art/icon.png", &png(7));
        let auto = env
            .run(json!({"action": "import", "path": "art/icon.png", "area": "HUD"}))
            .unwrap();
        assert_eq!(auto["style"], json!(style));
        let got = env.run(json!({"action": "get", "id": id(&auto)})).unwrap();
        assert_eq!(got["style"], json!(style));
        assert_eq!(got["area"], "hud");
        let filtered = env
            .run(json!({"action": "search", "style": style}))
            .unwrap();
        assert_eq!(len(&filtered), 1);
        env.file("art/none.lua", b"-- x");
        let none = env
            .run(json!({"action": "import", "path": "art/none.lua", "area": "shop"}))
            .unwrap();
        assert!(none.get("style").is_none());
        env.file("art/e.lua", b"-- e");
        let explicit = env
            .run(json!({"action": "import", "path": "art/e.lua", "style": style}))
            .unwrap();
        assert_eq!(explicit["style"], json!(style));
        assert!(
            env.run(json!({"action": "import", "path": "art/e.lua", "area": "main menu"}))
                .is_err()
        );
    }

    #[test]
    fn attachments_are_stored_once_per_scope() {
        let env = env();
        let a = import_attachment(&env.store, "private", "note.md", b"# Title\n", "obsidian:x")
            .unwrap();
        let b = import_attachment(&env.store, "private", "note.md", b"# Title\n", "obsidian:x")
            .unwrap();
        assert_eq!(a, b);
        assert_eq!(a.1, 1);
        let got = env.run(json!({"action": "get", "id": a.0})).unwrap();
        assert_eq!(got["kind"], "document");
        assert_eq!(got["source"], "obsidian:x");
        assert!(import_attachment(&env.store, "private", "../x.md", b"x", "o").is_err());
        assert!(import_attachment(&env.store, "global", "x.md", b"x", "o").is_err());
    }

    #[test]
    fn sniff_and_kinds() {
        assert_eq!(sniff(b"<roblox xmlns", "rbxmx").unwrap(), "rbxmx");
        assert_eq!(sniff(b"Kaydara FBX Binary  \0", "fbx").unwrap(), "fbx");
        assert_eq!(sniff(b"anything", "").unwrap(), "bin");
        assert!(sniff(b"\x89PNG\r\n\x1a\n", "jpg").is_err());
        assert_eq!(kind_for("rbxl"), "place");
        assert_eq!(
            roblox_id("https://www.roblox.com/asset/?id=42").unwrap(),
            "42"
        );
        assert!(roblox_id("abc").is_err());
    }
}
